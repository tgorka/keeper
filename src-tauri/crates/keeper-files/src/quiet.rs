//! One file brought to this device for what reads every file of a drive, as the
//! search index does, and not because somebody opened it (JS/AD-2, E05-REQ-19).
//!
//! It is [`Files::get`] with what its caller cannot ask a person: whether the
//! file is still wanted as its row is now, what a failure means for the files
//! after it, which files were refused already, and the end of the domain while
//! one was on its way.
//!
//! Nobody opened what it brings, so nobody misses it: once no file has those
//! bytes any more, as when the note was written anew, [`Files::tidy`] lets them
//! go. What a person or an agent opened is theirs and stays.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use keeper_files_api::local::LocalRefusal;
use keeper_files_api::rows::{Entry, Lifecycle};
use keeper_ports::{LinkState, ReplicaError, CREDENTIAL_REFUSED};
use serde_json::json;

use crate::{Files, FilesError, Target};

/// A file by its domain and its entry.
type Key = (String, String);

/// So often a file may come to nothing by what may be its own fault, before it
/// is taken for refused.
const DOUBTS: u8 = 5;

/// How long a body stays that no file has any more: the rows may come back in a
/// moment, as when the replica is filled anew.
const UNNAMED: i64 = 60 * 60 * 1000;

/// So many bodies go at a time, a few hundredths of a second.
const GOING: usize = 32;

/// The files a server refused, each by itself: they are not asked for again
/// until their row changes. It is the memory of whoever keeps it, and of the
/// credential they were refused to: another may be granted what that one was
/// not.
#[derive(Default)]
pub struct Refusals(Mutex<Refused>);

#[derive(Default)]
struct Refused {
    token: String,
    /// The revision each was refused at.
    files: HashMap<Key, String>,
    /// How often each came to nothing by what may be its own fault.
    doubts: HashMap<Key, u8>,
}

impl Refusals {
    /// What is remembered of the credential `token`.
    fn of(&self, token: &str) -> MutexGuard<'_, Refused> {
        let mut refused = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if refused.token != token {
            *refused = Refused {
                token: token.to_owned(),
                ..Refused::default()
            };
        }
        refused
    }
}

/// The bytes a file is wanted for.
#[derive(Clone, Copy, Debug)]
pub struct Sought<'a> {
    pub entry: &'a str,
    pub content_id: &'a str,
    pub size: u64,
}

/// What became of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It was fetched into the cache.
    Fetched,
    /// Its bytes were here already, and nobody was told of them.
    Here,
    /// Its row says otherwise by now, or it was refused before: the server was
    /// not asked.
    NotWanted,
    /// The server refuses this file, or gave it up for broken.
    Refused,
    /// The server or its store does not answer, or something else is wrong that
    /// may be over later.
    Away,
    /// The domain was left.
    Left,
}

impl Files {
    /// Brings what `sought` names into the cache, asked with the credential
    /// `token`, as long as `wanted` says so of its row as it is now. `link`
    /// answers how the domain's link stands. Blocking.
    ///
    /// # Errors
    ///
    /// This device's own rows or disk cannot be read.
    pub fn bring(
        &self,
        sought: Sought<'_>,
        wanted: impl FnOnce(&Entry) -> bool,
        token: &str,
        refusals: &Refusals,
        link: impl FnOnce() -> LinkState,
    ) -> Result<Outcome, FilesError> {
        // Of a row that says other bytes the caller asks again by itself.
        let row = self.entry(sought.entry)?.filter(|row| {
            row.lifecycle == Lifecycle::Live
                && row.content_id.as_deref() == Some(sought.content_id)
                && wanted(row)
        });
        let Some(row) = row else {
            return Ok(Outcome::NotWanted);
        };
        let key = (self.at().domain.clone(), sought.entry.to_owned());
        if refusals.of(token).files.get(&key) == Some(&row.revision) {
            return Ok(Outcome::NotWanted);
        }
        // Another file of the same bytes was fetched, and only that one told.
        let held = self.held_bytes(sought.entry, sought.content_id, sought.size)?;
        if held.is_some() {
            return Ok(Outcome::Here);
        }
        // Written down before it is here: whoever opens it meanwhile takes it.
        self.local_store().set_brought(sought.content_id)?;
        let target = Target::Entry(sought.entry.to_owned());
        let got = self.obtain(&target, &mut |_| {}, &|_| {});
        if !self.is_there() {
            self.clear_away(sought.content_id);
            return Ok(Outcome::Left);
        }
        let error = match got {
            Ok(got) => {
                refusals.of(token).doubts.remove(&key);
                // Somebody else fetched it in the same moment: it is theirs.
                if !got.fetched {
                    self.now_theirs(sought.content_id);
                }
                return Ok(Outcome::Fetched);
            }
            Err(error) => error,
        };
        // What came of it in part goes as the body would. A body that is here all
        // the same is somebody's: a labelled file's never counts as held.
        let there = self.cache().path(sought.content_id)?.is_file();
        if there {
            self.now_theirs(sought.content_id);
        }
        // Its path is the person's: never in a log.
        tracing::debug!(entry = %sought.entry, "files: a file was not fetched");
        Ok(match after(&error, link()) {
            After::Refused => {
                refusals.of(token).files.insert(key, row.revision);
                Outcome::Refused
            }
            After::Doubt => {
                let mut refused = refusals.of(token);
                let doubts = refused.doubts.entry(key.clone()).or_default();
                *doubts += 1;
                if *doubts < DOUBTS {
                    return Ok(Outcome::Away);
                }
                refused.doubts.remove(&key);
                refused.files.insert(key, row.revision);
                Outcome::Refused
            }
            After::Away => Outcome::Away,
            After::Over => Outcome::Left,
        })
    }

    /// Deletes the bodies [`Files::bring`] put into the cache that no live file
    /// of the domain has had for an hour, unless somebody opened one meanwhile
    /// or it waits to be sent; how many. To be asked now and then, as long as
    /// `goes_on` says so: a body is only marked the first time. Whoever is
    /// reading one reads on. Blocking.
    ///
    /// # Errors
    ///
    /// This device's own rows cannot be read. Nothing is deleted that they were
    /// not asked about.
    pub fn tidy(&self, goes_on: &dyn Fn() -> bool) -> Result<usize, FilesError> {
        // A replica that is not linked may be one that was never filled.
        if !self.is_there() || self.source.replica.state().link != LinkState::Connected {
            return Ok(0);
        }
        let (local, now) = (self.local_store(), self.now());
        let queued = self.pending()?;
        let queued: HashSet<String> = queued.into_iter().map(|put| put.content_id).collect();
        let (mut marked, mut going) = (Vec::new(), Vec::new());
        for (content_id, since) in local.brought()? {
            if !goes_on() {
                return Ok(0);
            }
            if queued.contains(&content_id) || self.is_named(&content_id)? {
                if since.is_some() {
                    marked.push((content_id, None));
                }
                continue;
            }
            // A clock that was set back counts from now.
            match since.filter(|since| *since <= now) {
                None => marked.push((content_id, Some(now))),
                Some(since) if now - since >= UNNAMED => going.push((content_id, since)),
                Some(_) => {}
            }
        }
        if !marked.is_empty() {
            local.set_unnamed_since(&marked)?;
        }
        let mut gone = 0;
        for some in going.chunks(GOING) {
            if !goes_on() {
                break;
            }
            gone += local.let_go(some, |content_id| self.delete_body(content_id))?;
        }
        Ok(gone)
    }

    /// Whether the cached body `content_id`, and what came of it in part, is no
    /// more here.
    fn delete_body(&self, content_id: &str) -> bool {
        let Ok(body) = self.cache().path(content_id) else {
            return true;
        };
        [body.with_extension("part"), body].iter().all(|file| {
            match std::fs::remove_file(file) {
                Ok(()) => true,
                // It never came, or somebody emptied the cache.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => {
                    // It is tried again the next time, and holds up no other.
                    tracing::warn!(%error, "files: a body nothing needs is still here");
                    false
                }
            }
        })
    }

    /// Whether a live file of the domain has the bytes `content_id`.
    fn is_named(&self, content_id: &str) -> Result<bool, FilesError> {
        let named = self.source.replica.query(
            "SELECT id FROM files_entries WHERE domain = ? AND content_id = ? \
             AND lifecycle = 'live' LIMIT 1",
            &[json!(self.at().domain), json!(content_id)],
        )?;
        Ok(!named.is_empty())
    }

    /// Whether the domain's files state is the one that was opened, and the
    /// person has not left the domain.
    fn is_there(&self) -> bool {
        self.layout.local_db.is_file() && matches!(self.local_store().left(), Ok(None))
    }

    /// The domain's files were deleted while one was on its way, and
    /// [`Files::get`] makes the cache's directory where there is none: the
    /// body goes, and every directory above it that is empty now, up to the
    /// server's.
    fn clear_away(&self, content_id: &str) {
        let Ok(body) = self.cache().path(content_id) else {
            return;
        };
        let mut part = body.clone().into_os_string();
        part.push(".part");
        for file in [body.as_path(), Path::new(&part)] {
            if let Err(error) = std::fs::remove_file(file) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "files: a file of a domain that went is still here");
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::PathBuf;

    use keeper_ports::{Opener as _, ReplicaSpec, Source};

    use super::*;
    use crate::Layout;

    /// The files state of `state`, opened, with the body `content` where
    /// [`Files::get`] puts one, however the directory went meanwhile.
    fn opened(state: &Path) -> Files {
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
        Files::new("https://hq.example/", source, None, &layout).expect("opens")
    }

    fn put(opened: &Files, content: &str) -> PathBuf {
        let body = opened.cache().path(content).expect("a key");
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
        crate::local::leave(&there.layout, "https://hq.example/", "alpha").expect("left");
        assert!(!there.is_there());
        put(&there, &one);
        there.clear_away(&one);
        assert!(!there.layout.cache_dir.exists());
        assert!(crate::local::has_left(
            &there.layout,
            "https://hq.example/",
            "alpha"
        ));

        // Every copy of the server's deleted: no directory of it comes back.
        std::fs::remove_dir_all(&server).expect("forgotten");
        assert!(!there.is_there());
        put(&there, &one);
        there.clear_away(&one);
        assert!(!server.exists());
        assert!(dir.path().join("servers").exists());

        // Somebody else's file in the same place stays.
        put(&there, &one);
        let other = put(&there, &two);
        there.clear_away(&one);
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
