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
        if !self.is_there()
            || self.source.replica.state().link != LinkState::Connected
            || !self.all_lists_whole()?
        {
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
            if !self.all_lists_whole()? {
                return Ok(0);
            }
            local.set_unnamed_since(&marked)?;
        }
        let mut gone = 0;
        for some in going.chunks(GOING) {
            if !goes_on() || !self.all_lists_whole()? {
                break;
            }
            gone += local.let_go(some, |content_id| self.delete_body(content_id))?;
        }
        Ok(gone)
    }

    /// Whether the domain's head and every person drive's file list are whole
    /// here. Because `brought` is keyed only by `content_id` (not per drive),
    /// `tidy` fails closed whenever any person drive lacks its whole list so a
    /// cached body still referenced by that drive is never deleted.
    fn all_lists_whole(&self) -> Result<bool, FilesError> {
        let head = self
            .source
            .replica
            .granted("files_head", crate::DOMAIN_VARIABLE)?;
        if !head.iter().any(|domain| domain == &self.at.domain) {
            return Ok(false);
        }
        for drive in self.person_drives()? {
            if self.awaits_file_list(&drive.name)? {
                return Ok(false);
            }
        }
        Ok(true)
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
    pub(crate) fn clear_away(&self, content_id: &str) {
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
    use std::sync::Arc;

    use keeper_ports::{Opener as _, ReplicaSpec, Source};

    use super::*;
    use crate::Layout;

    /// The files state of `state`, opened, with the body `content` where
    /// [`Files::get`] puts one, however the directory went meanwhile.
    fn opened(state: &Path) -> Files {
        let layout = Layout::under(state);
        Files::new("https://hq.example/", looked_up(), None, &layout).expect("opens")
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
        assert!(is_left(&there.refuse_late_body(&one)));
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
        assert!(is_left(&there.refuse_late_body(&one)));
        assert!(!server.exists());
        assert!(dir.path().join("servers").exists());

        // Somebody else's file in the same place stays.
        put(&there, &one);
        let other = put(&there, &two);
        assert!(is_left(&there.refuse_late_body(&one)));
        assert!(other.exists());
    }

    /// The domain `alpha` over `state`, as whoever looks it up holds it.
    fn looked_up() -> Source {
        let opener = keeper_testkit::FakeOpener::default();
        let spec = ReplicaSpec {
            database: "alpha".to_owned(),
            path: "none".into(),
            client_id: None,
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        Source {
            database: "alpha".to_owned(),
            replica: opener.open(spec).expect("a replica"),
            actor: "ana".to_owned(),
            client: "ana.1".to_owned(),
        }
    }

    /// Whoever looked the domain up before it was left and opens its files after
    /// that has not joined it again: it is refused, the mark stays, and no
    /// directory comes back.
    #[test]
    fn an_opening_that_comes_late_is_no_rejoin() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let state = dir.path().join("ana.files");
        put(&opened(&state), &format!("sha256:{}", "1".repeat(64)));
        let (source, layout) = (looked_up(), Layout::under(&state));
        crate::local::leave(&layout, AT, "alpha").expect("left");

        let late = Files::new(AT, source, None, &layout);
        assert!(is_left(&late), "it is told that the domain was left");
        assert!(crate::local::has_left(&layout, AT, "alpha"));
        assert!(!layout.cache_dir.exists());

        // The server lists it again.
        crate::local::clear_left(&layout, AT, "alpha").expect("joined again");
        assert!(opened(&state).is_there());
    }

    /// The departure falls between the opener's look whether the domain is held and the directory
    /// it makes: what it made goes again. The domain's other files state stays the departure's.
    #[test]
    fn a_departure_in_the_middle_of_an_opening_leaves_no_directory() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let state = dir.path().join("ana.files");
        opened(&state);
        let layout = Layout::under(&state);
        let left = layout.clone();
        crate::meanwhile::NEXT.set(Some(Box::new(move || {
            crate::local::leave(&left, AT, "alpha").expect("left");
        })));

        let late = Files::new(AT, looked_up(), None, &layout);
        assert!(crate::meanwhile::NEXT.take().is_none(), "it was left");
        assert!(is_left(&late));
        assert!(crate::local::has_left(&layout, AT, "alpha"));
        assert!(!layout.cache_dir.exists());
    }

    /// Of a domain whose files were never opened nothing is made at the departure, not even a mark:
    /// its name would stay on the disk.
    #[test]
    fn leaving_a_domain_whose_files_were_never_opened_makes_nothing() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let layout = Layout::under(&dir.path().join("ana.files"));
        for leave in [crate::local::leave, crate::local::fence_left] {
            leave(&layout, AT, "alpha").expect("nothing to do");
            crate::local::sweep(&layout, AT, "alpha").expect("nothing to do");
        }
        let here = std::fs::read_dir(dir.path()).expect("the directory");
        assert_eq!(here.count(), 0);
    }

    /// What a person wrote may wait in more places than the queue: a draft, and bytes that were
    /// staged and not queued yet.
    #[test]
    fn a_state_with_any_file_of_a_persons_may_hold_what_waits() {
        let dir = tempfile::tempdir().expect("a directory");
        let there = opened(&dir.path().join("ana.files"));
        assert!(crate::local::nothing_waits(&there.layout), "just opened");
        let queue = there.layout.queue_file.clone();
        let draft = there.layout.live_drafts_dir().join("page.json");
        let staged = there.stage_bytes(b"not queued yet").expect("staged");
        assert!(!crate::local::nothing_waits(&there.layout));
        std::fs::remove_file(&staged).expect("gone");
        assert!(crate::local::nothing_waits(&there.layout));
        for file in [&queue, &draft] {
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("made");
            std::fs::write(file, "[]").expect("written");
            assert!(!crate::local::nothing_waits(&there.layout));
            std::fs::remove_file(file).expect("gone");
        }
        assert!(crate::local::nothing_waits(&there.layout));
    }

    /// Where two domains share their files state, a body that comes after one was left may be the
    /// other's, put there to be sent: it stays.
    #[test]
    fn a_late_body_that_another_domain_shares_stays() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let state = dir.path().join("shared");
        let there = opened(&state);
        let beta = Source {
            database: "beta".to_owned(),
            ..looked_up()
        };
        let beta = Files::new(AT, beta, None, &there.layout).expect("opens");
        beta.local_store().pin("notes", "e1", 1).expect("a row");
        crate::local::fence_left(&there.layout, AT, "alpha").expect("left");

        let staged = beta.stage_bytes(b"waits to be sent").expect("staged");
        let hex = staged.file_name().and_then(|name| name.to_str());
        let content = format!("sha256:{}", hex.expect("a name"));
        assert!(is_left(&there.refuse_late_body(&content)));
        assert!(is_left(&Files::new(AT, looked_up(), None, &there.layout)));
        assert_eq!(std::fs::read(&staged).expect("here"), b"waits to be sent");
    }

    /// The person is let in again between the look whether the domain was left and the deletion:
    /// what they put there since is theirs.
    #[test]
    fn a_sweep_that_a_rejoin_overtook_deletes_nothing() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let state = dir.path().join("ana.files");
        let there = opened(&state);
        crate::local::leave(&there.layout, AT, "alpha").expect("left");
        let late = format!("sha256:{}", "1".repeat(64));
        put(&there, &late);
        let again = state.clone();
        crate::meanwhile::NEXT.set(Some(Box::new(move || {
            crate::local::clear_left(&Layout::under(&again), AT, "alpha").expect("joined again");
            opened(&again).stage_bytes(b"waits").expect("staged");
        })));

        assert!(is_left(&there.refuse_late_body(&late)), "ask again");
        assert!(crate::meanwhile::NEXT.take().is_none(), "it was overtaken");
        let staged = opened(&state).stage_bytes(b"waits").expect("as it is");
        assert!(there.layout.cache_dir.exists() && staged.exists());
        assert!(there.cache().path(&late).expect("a key").exists());
        assert!(!crate::local::has_left(&there.layout, AT, "alpha"));
    }

    /// A store that cannot be read says nothing of a departure: the body, which may be a member's,
    /// is refused and stays. Of a domain that was left it goes with the next sweep, which nobody
    /// has to open the domain for.
    #[test]
    fn what_a_store_that_could_not_be_read_left_goes_with_the_next_sweep() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let there = opened(&dir.path().join("ana.files"));
        let content = format!("sha256:{}", "1".repeat(64));
        let rename = |from: &str, to: &str| {
            let db = rusqlite::Connection::open(&there.layout.local_db).expect("the store");
            db.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))
                .expect("renamed");
        };
        crate::local::sweep(&there.layout, AT, "alpha").expect("a member's");
        assert!(
            there.layout.cache_dir.exists(),
            "nothing of a member's goes"
        );

        crate::local::leave(&there.layout, AT, "alpha").expect("left");
        let body = put(&there, &content);
        rename("meta", "away");
        let refused = there.refuse_late_body(&content);
        assert!(matches!(refused, Err(FilesError::Storage(_))));
        assert!(body.exists());

        rename("away", "meta");
        crate::local::sweep(&there.layout, AT, "alpha").expect("swept");
        assert!(!there.layout.cache_dir.exists());
        assert!(crate::local::has_left(&there.layout, AT, "alpha"));
    }

    /// The time of a search that is over does not keep a late body here.
    #[test]
    fn a_late_body_goes_when_the_time_is_over() {
        const AT: &str = "https://hq.example/";
        let dir = tempfile::tempdir().expect("a directory");
        let there = opened(&dir.path().join("ana.files"));
        let content = format!("sha256:{}", "1".repeat(64));
        crate::local::leave(&there.layout, AT, "alpha").expect("left");
        put(&there, &content);
        let refused =
            keeper_private::with_deadline(std::time::Instant::now(), Arc::default(), || {
                assert!(keeper_private::deadline_over());
                there.refuse_late_body(&content)
            });
        assert!(is_left(&refused));
        assert!(!there.layout.cache_dir.exists());
    }

    fn is_left<T>(answer: &Result<T, FilesError>) -> bool {
        matches!(answer, Err(FilesError::Local(LocalRefusal::Left { .. })))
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
