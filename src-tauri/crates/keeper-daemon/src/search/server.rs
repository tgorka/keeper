//! One domain's side of what is fetched for the search index: the ways the file
//! may have come here meanwhile, [`Files::get`], what its failures mean, and
//! the end of the domain.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use keeper_core::hq::Hq;
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::local::LocalRefusal;
use keeper_files_api::rows::Lifecycle;
use keeper_ports::{LinkState, ReplicaError, ReplicaState, Source, CREDENTIAL_REFUSED};
use keeper_search::Entry;
use tokio::sync::{mpsc::UnboundedSender, watch};

use super::fetch::{Brought, Drive, Fetching};
use super::lock;
use crate::desktop::Shell;

/// The files the server refused, each by itself: they are not asked for again
/// until their row changes, whatever binding asks. It is the memory of this
/// process, and of the credential they were refused to: another may be granted
/// what that one was not.
#[derive(Default)]
pub(super) struct Refused {
    token: String,
    /// The revision each was refused at, by its domain and its entry.
    files: HashMap<Key, String>,
    /// How often each came to nothing by what may be its own fault.
    doubts: HashMap<Key, u8>,
}

/// A file by its domain and its entry.
type Key = (String, String);

/// So often a file may come to nothing by what may be its own fault, before it
/// is taken for refused.
const DOUBTS: u8 = 5;

/// The files of a domain on its server.
pub(super) struct OnServer {
    domain: String,
    source: Source,
    hq: Arc<Hq>,
    shell: Arc<dyn Shell>,
    common: Arc<Fetching>,
    #[cfg(feature = "native-kce")]
    pub(super) snapshot: Option<Arc<keeper_core::hq::kce::Snapshot>>,
    /// Opened for the first file, and then kept.
    opened: Mutex<Option<Arc<Opened>>>,
    /// Tells the index of a file whose bytes were here already.
    here: UnboundedSender<String>,
}

struct Opened {
    files: Files,
    layout: Layout,
}

impl OnServer {
    #[cfg_attr(not(feature = "native-kce"), allow(unused_variables))]
    pub(super) fn new(
        server: &str,
        source: &Source,
        hq: &Arc<Hq>,
        shell: &Arc<dyn Shell>,
        common: &Arc<Fetching>,
        here: UnboundedSender<String>,
    ) -> Self {
        Self {
            domain: source.database.clone(),
            source: source.clone(),
            hq: Arc::clone(hq),
            shell: Arc::clone(shell),
            common: Arc::clone(common),
            #[cfg(feature = "native-kce")]
            snapshot: keeper_core::hq::kce::Snapshot::of(server, source).map(Arc::new),
            opened: Mutex::default(),
            here,
        }
    }

    fn link(&self) -> LinkState {
        self.source.replica.state().link
    }

    /// Whether the context engine has the text, or will in a moment. A snapshot
    /// that is not there and not on its way promises nothing: an engine follows
    /// one domain, and this may be another.
    #[cfg(feature = "native-kce")]
    fn lent(&self, entry: &Entry) -> Option<Brought> {
        use keeper_core::hq::kce::{Held, Lease};
        let snapshot = self.snapshot.as_ref()?;
        match snapshot.read(&entry.id, &entry.content_id) {
            Held::Here(_) => Some(Brought::Settled { heard: false }),
            Held::Soon => Some(Brought::Awaited),
            Held::No => (snapshot.lease() == Lease::Renewing).then_some(Brought::Awaited),
        }
    }

    #[cfg(not(feature = "native-kce"))]
    fn lent(&self, _: &Entry) -> Option<Brought> {
        None
    }

    /// The domain's files with their transfer; `None` while it is not linked.
    fn opened(&self) -> Option<Arc<Opened>> {
        let mut opened = lock(&self.opened);
        if opened.is_none() {
            let (_, state) = self.hq.files_state(&self.domain)?;
            match self.shell.open_files_to_fetch(&self.hq, &self.domain) {
                Ok(files) => {
                    let layout = Layout::under(&state);
                    *opened = Some(Arc::new(Opened { files, layout }));
                }
                Err(error) => {
                    tracing::debug!(domain = %self.domain, %error, "search: nothing can be fetched yet");
                }
            }
        }
        opened.clone()
    }

    fn token(&self) -> Option<String> {
        Some(self.hq.domain_link(&self.domain)?.token)
    }

    fn key(&self, entry: &Entry) -> Key {
        (self.domain.clone(), entry.id.clone())
    }

    /// What is remembered of the credential `token`.
    fn refused(&self, token: &str) -> MutexGuard<'_, Refused> {
        let mut refused = lock(&self.common.refused);
        if refused.token != token {
            *refused = Refused {
                token: token.to_owned(),
                ..Refused::default()
            };
        }
        refused
    }

    fn fetch(&self, opened: &Opened, entry: &Entry) -> Result<Brought, FilesError> {
        let files = &opened.files;
        // Of a row that says other bytes the index asks again by itself, and one
        // that is a note no more is let be.
        let row = files.entry(&entry.id)?.filter(|row| {
            let now = Entry {
                name: row.name.clone(),
                media_type: row.media_type.clone(),
                ..entry.clone()
            };
            row.lifecycle == Lifecycle::Live
                && row.content_id.as_ref() == Some(&entry.content_id)
                && now.is_note()
        });
        let Some(row) = row else {
            return Ok(Brought::Settled { heard: false });
        };
        let Some(token) = self.token() else {
            return Ok(Brought::Away);
        };
        let key = self.key(entry);
        if self.refused(&token).files.get(&key) == Some(&row.revision) {
            return Ok(Brought::Settled { heard: false });
        }
        let held = files.held_bytes(&entry.id, &entry.content_id, entry.size)?;
        if held.is_some() {
            // Another file of the same bytes was fetched, and only that one told.
            let _ = self.here.send(entry.id.clone());
            return Ok(Brought::Settled { heard: false });
        }
        let got = files.get(&Target::Entry(entry.id.clone()), &mut |_| {});
        if !opened.is_there() {
            opened.clean(&entry.content_id);
            return Ok(Brought::Over);
        }
        let error = match got {
            Ok(_) => {
                self.refused(&token).doubts.remove(&key);
                return Ok(Brought::Settled { heard: true });
            }
            Err(error) => error,
        };
        // Its path is the person's: never in a log.
        tracing::debug!(entry = %entry.id, "search: a file was not fetched");
        Ok(match after(&error, self.link()) {
            After::Refused => {
                self.refused(&token).files.insert(key, row.revision);
                Brought::Settled { heard: true }
            }
            After::Doubt => {
                let mut refused = self.refused(&token);
                let doubts = refused.doubts.entry(key.clone()).or_default();
                *doubts += 1;
                if *doubts < DOUBTS {
                    return Ok(Brought::Away);
                }
                refused.doubts.remove(&key);
                refused.files.insert(key, row.revision);
                Brought::Settled { heard: true }
            }
            After::Away => Brought::Away,
            After::Over => Brought::Over,
        })
    }
}

impl Drive for OnServer {
    fn domain(&self) -> &str {
        &self.domain
    }

    fn states(&self) -> watch::Receiver<ReplicaState> {
        self.source.replica.watch()
    }

    fn place(&self) -> Option<PathBuf> {
        let (_, state) = self.hq.files_state(&self.domain)?;
        Some(Layout::under(&state).cache_dir)
    }

    fn bring(&self, entry: &Entry) -> Brought {
        // Let go by its owner, refused, or removed: the next binding says what
        // is fetched from then on.
        if matches!(self.link(), LinkState::Refused | LinkState::Closed) || self.hq.removed() {
            return Brought::Over;
        }
        if let Some(lent) = self.lent(entry) {
            return lent;
        }
        let Some(opened) = self.opened() else {
            return Brought::Away;
        };
        self.fetch(&opened, entry).unwrap_or(Brought::Away)
    }
}

/// What a failure says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    /// This file is refused.
    Refused,
    /// This file is broken on the server, or its store has a bad hour.
    Doubt,
    /// Nothing of this file.
    Away,
    /// The domain was left.
    Over,
}

fn after(error: &FilesError, link: LinkState) -> After {
    match error {
        FilesError::Labelled(_)
        | FilesError::NotFound(_)
        | FilesError::NotAFile(_)
        | FilesError::NotAFolder(_)
        | FilesError::PathRefused(_)
        | FilesError::NameRefused(_)
        | FilesError::Row(_)
        | FilesError::Refused { .. } => After::Refused,
        FilesError::Local(LocalRefusal::Left { .. }) => After::Over,
        FilesError::Replica(ReplicaError::Remote {
            code,
            retryable: false,
            ..
        }) => match code.as_str() {
            // A file that is forbidden and a credential that is not good any
            // more are refused in the same words. The link tells: the server
            // closes that of the second.
            CREDENTIAL_REFUSED if link == LinkState::Connected => After::Refused,
            // The store's refusal of a body, whatever for, and a body that is
            // not what the row says.
            "files.download_refused" | "files.hash_mismatch" => After::Doubt,
            // An answer that is not the files contract's, as a proxy's.
            "files.unexpected_status" => After::Away,
            code if code.starts_with("files.") => After::Refused,
            _ => After::Away,
        },
        _ => After::Away,
    }
}

impl Opened {
    /// Whether the domain's files state is the one that was opened, and the
    /// person has not left the domain.
    fn is_there(&self) -> bool {
        self.layout.local_db.is_file() && matches!(self.files.local_store().left(), Ok(None))
    }

    /// The domain's files were deleted while one was on its way, and
    /// [`Files::get`] makes the cache's directory where there is none: the
    /// body goes, and every directory above it that is empty now, up to the
    /// server's.
    fn clean(&self, content_id: &str) {
        let Ok(body) = self.files.cache().path(content_id) else {
            return;
        };
        let mut part = body.clone().into_os_string();
        part.push(".part");
        for file in [body.as_path(), Path::new(&part)] {
            if let Err(error) = std::fs::remove_file(file) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "search: a file of a domain that went is still here");
                }
            }
        }
        // The bodies', the cache's, the state's, the domain's, the server's.
        for above in body.ancestors().skip(1).take(5) {
            if std::fs::remove_dir(above).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_ports::{Opener as _, ReplicaSpec};

    use super::*;

    /// The files state of `state`, opened, with the body `content` where
    /// [`Files::get`] puts one, however the directory went meanwhile.
    fn opened(state: &Path) -> Opened {
        let opener = keeper_testkit::FakeOpener::default();
        let spec = ReplicaSpec {
            database: "alpha".to_owned(),
            path: "none".into(),
            client_id: None,
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let source = Source {
            database: "alpha".to_owned(),
            replica: opener.open(spec).expect("a replica"),
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        };
        let layout = Layout::under(state);
        let files = Files::new("https://hq.example/", source, None, &layout).expect("opens");
        Opened { files, layout }
    }

    fn put(opened: &Opened, content: &str) -> PathBuf {
        let body = opened.files.cache().path(content).expect("a key");
        std::fs::create_dir_all(body.parent().expect("a directory")).expect("made anew");
        std::fs::write(&body, "a note").expect("written");
        body
    }

    /// The deletion of a domain's files wins over a transfer that ends after it:
    /// what that wrote goes, and nothing else does.
    #[test]
    fn what_was_written_after_the_deletion_is_deleted() {
        let dir = tempfile::tempdir().expect("a directory");
        let server = dir.path().join("servers/hq.example");
        let state = server.join("alpha/ana.files");
        let [one, two] = ["1", "2"].map(|n| format!("sha256:{}", n.repeat(64)));
        let there = opened(&state);
        assert!(there.is_there());

        // Left: the mark that says so stays.
        put(&there, &one);
        keeper_files::local::leave(&there.layout, "https://hq.example/", "alpha").expect("left");
        assert!(!there.is_there());
        put(&there, &one);
        there.clean(&one);
        assert!(!there.layout.cache_dir.exists());
        assert!(keeper_files::local::has_left(
            &there.layout,
            "https://hq.example/",
            "alpha"
        ));

        // Every copy of the server's deleted: no directory of it comes back.
        std::fs::remove_dir_all(&server).expect("forgotten");
        assert!(!there.is_there());
        put(&there, &one);
        there.clean(&one);
        assert!(!server.exists());
        assert!(dir.path().join("servers").exists());

        // Somebody else's file in the same place stays.
        put(&there, &one);
        let other = put(&there, &two);
        there.clean(&one);
        assert!(other.exists());
    }

    /// A failure is the file's own, or the server's, or may be either.
    #[test]
    fn a_failure_is_the_files_own_or_the_servers() {
        let remote = |code: &str, retryable: bool| {
            FilesError::Replica(ReplicaError::Remote {
                code: code.to_owned(),
                message: String::new(),
                retryable,
            })
        };
        let (live, none) = (LinkState::Connected, String::new);
        for (error, link, says) in [
            (FilesError::Labelled(none()), live, After::Refused),
            (remote("files.not_found", false), live, After::Refused),
            (remote(CREDENTIAL_REFUSED, false), live, After::Refused),
            (
                remote(CREDENTIAL_REFUSED, false),
                LinkState::Offline,
                After::Away,
            ),
            (remote("files.hash_mismatch", false), live, After::Doubt),
            (remote("files.download_refused", false), live, After::Doubt),
            (remote("files.download_refused", true), live, After::Away),
            (remote("files.unexpected_status", false), live, After::Away),
            (
                remote(keeper_replica::transfer::FOREIGN, false),
                live,
                After::Away,
            ),
            (remote("too_many_requests", false), live, After::Away),
            (FilesError::Offline(none()), live, After::Away),
            (FilesError::Storage(none()), live, After::Away),
            (
                FilesError::Local(LocalRefusal::Left { domain: none() }),
                live,
                After::Over,
            ),
        ] {
            assert_eq!(after(&error, link), says, "{error:?} {link:?}");
        }
    }
}
