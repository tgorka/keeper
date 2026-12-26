//! What a live page still owes its server, on this device's disk (story keeperbook 4.1).
//!
//! An edit of a live file is a commit in the replica's outbox, which a killed process does not
//! lose. The commit alone is not enough: it is a Yjs delta against one opening of the file. The
//! server closes a file nobody is present on after five minutes, and then refuses the delta
//! (`sync.row_missing`). So while a session owes the server something it keeps, beside the
//! domain's cache, its whole document, the text both sides last agreed on, and the commits that
//! wait. The next session on the file ([`crate::Files::join_live`]) puts it back, exactly once:
//!
//! - the same opening still stands: the document is merged into it, which a CRDT does once however
//!   often it is asked;
//! - another opening: what this device changed is merged as text onto what the file says now, also
//!   when the server took every commit. It takes a delta of an opening that is gone whenever the
//!   file has a row, and the new document has no place for it.
//!
//! The text of a page is in it, so it is never logged and has no `Debug`. It goes with the
//! domain's other files state when the person leaves the domain.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use keeper_files_api::live_file::LiveTextSplice;

use crate::live_editor::{apply_splices_to_str, diff_texts, splices_of_ops, Sent};
use crate::{FilesError, Layout};

/// One live file's unsent work.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LiveDraft {
    pub entry_id: String,
    /// Who wrote it: nobody else's session takes it over.
    pub actor: String,
    /// Which opening of the file it was written in.
    pub opened_at_ms: i64,
    pub opened_by_actor: String,
    /// The text the server and this device last agreed on.
    pub synced_text: String,
    /// The edits on their way, oldest first: the text after one is the ground of the next. Some
    /// may have arrived before the opening ended.
    #[serde(default)]
    pub sent: Vec<DraftStep>,
    /// The text as the person left it.
    pub text: String,
    /// The whole Yjs-v1 document, hex.
    pub crdt: String,
    /// The outbox commits that carried it, as far as they had not arrived.
    pub commits: Vec<String>,
}

/// One edit on its way ([`Sent`]), as what it changed.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DraftStep {
    commit: String,
    client: u64,
    clock: u32,
    splices: Vec<LiveTextSplice>,
}

impl LiveDraft {
    pub(crate) fn steps_of(synced: &str, sent: &[Sent]) -> Vec<DraftStep> {
        let mut before = synced;
        sent.iter()
            .map(|sent| {
                let splices = splices_of_ops(&diff_texts(false, before, &sent.text));
                before = &sent.text;
                DraftStep {
                    commit: sent.commit.clone(),
                    client: sent.client,
                    clock: sent.clock,
                    splices,
                }
            })
            .collect()
    }

    /// The edits that were on their way, each with the text after it.
    pub(crate) fn sent(&self) -> Vec<Sent> {
        let mut sent: Vec<Sent> = Vec::new();
        for step in &self.sent {
            let before = sent.last().map_or(&self.synced_text, |sent| &sent.text);
            let Ok(text) = apply_splices_to_str(before, &step.splices) else {
                break;
            };
            sent.push(Sent {
                commit: step.commit.clone(),
                client: step.client,
                clock: step.clock,
                text,
            });
        }
        sent
    }
}

/// A draft taken by this process ([`LiveDrafts::alone`]).
pub(crate) struct DraftHold(#[allow(dead_code)] Option<std::fs::File>);

/// Another process brings the draft home.
pub(crate) struct HeldElsewhere;

/// How many places there are beside a file's own. One is used where somebody else's draft, or one
/// that cannot be read, is at the file's own; more only where that happens again.
const PLACES: usize = 8;

/// The drafts of one domain on this device.
#[derive(Clone)]
pub(crate) struct LiveDrafts {
    dir: PathBuf,
}

impl LiveDrafts {
    pub(crate) fn of(layout: &Layout) -> Self {
        Self {
            dir: dir_of(layout),
        }
    }

    /// An entry id comes from the server, so it is no part of a path.
    fn path(&self, entry_id: &str) -> PathBuf {
        self.dir
            .join(format!("{:x}.json", Sha256::digest(entry_id.as_bytes())))
    }

    /// Where a draft of `actor` for `entry_id` may be: at the file's own place, which every keeper
    /// knows, and beside it, where that one is taken by a draft that must stay.
    fn places(&self, entry_id: &str, actor: &str) -> impl Iterator<Item = PathBuf> + '_ {
        let beside = Sha256::digest(format!("{entry_id}\0{actor}").as_bytes());
        std::iter::once(self.path(entry_id))
            .chain((1..=PLACES).map(move |n| self.dir.join(format!("{beside:x}-{n}.json"))))
    }

    /// The drafts of `actor` for `entry_id`, each with its place. One that cannot be read, or is
    /// somebody else's, stays where it is.
    pub(crate) fn of_actor(&self, entry_id: &str, actor: &str) -> Vec<(PathBuf, LiveDraft)> {
        self.places(entry_id, actor)
            .filter_map(|path| read(&path).map(|draft| (path, draft)))
            .filter(|(_, draft)| draft.entry_id == entry_id && draft.actor == actor)
            .collect()
    }

    /// A place where a new draft of `actor` for `entry_id` takes the place of nothing.
    pub(crate) fn free_place(&self, entry_id: &str, actor: &str) -> Option<PathBuf> {
        self.places(entry_id, actor)
            .find(|path| matches!(path.try_exists(), Ok(false)))
    }

    /// Take the draft of `entry_id` for this process alone, as long as the answer is held: a second
    /// keeper on the same folder, which Linux has where no session bus tells them of each other,
    /// would bring its words home as well. The system lets go of it when the process ends, however
    /// it ends. `Err`: another process has it, and did not let go within `wait`.
    pub(crate) fn alone(
        &self,
        entry_id: &str,
        actor: &str,
        wait: Duration,
    ) -> Result<DraftHold, HeldElsewhere> {
        // Nothing to bring: nothing to take. Elsewhere keeper is one process.
        let nothing = !self
            .places(entry_id, actor)
            .any(|path| !matches!(path.try_exists(), Ok(false)));
        if !cfg!(any(target_os = "linux", target_os = "macos")) || nothing {
            return Ok(DraftHold(None));
        }
        let path = self.path(entry_id).with_extension("lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path);
        let Ok(file) = file else {
            return Ok(DraftHold(None));
        };
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(DraftHold(Some(file))),
                Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(HeldElsewhere),
                // A disk that locks nothing: as before there was a lock.
                Err(std::fs::TryLockError::Error(error)) => {
                    tracing::warn!(%error, "files: a live draft could not be locked");
                    return Ok(DraftHold(None));
                }
            }
        }
    }

    pub(crate) fn all(&self) -> Vec<LiveDraft> {
        let Ok(items) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        items
            .flatten()
            .map(|item| item.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| read(&path))
            .collect()
    }

    /// Keep `draft` at `path`, whole or not at all, and on the disk when this returns.
    pub(crate) fn save(&self, path: &Path, draft: &LiveDraft) -> Result<(), FilesError> {
        use std::io::Write as _;
        let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
        std::fs::create_dir_all(&self.dir).map_err(fail)?;
        let staging = path.with_extension("tmp");
        let bytes = serde_json::to_vec(draft)
            .map_err(|_| FilesError::Storage("live draft: not written".to_owned()))?;
        let mut file = std::fs::File::create(&staging).map_err(fail)?;
        file.write_all(&bytes).map_err(fail)?;
        file.sync_all().map_err(fail)?;
        drop(file);
        std::fs::rename(&staging, path).map_err(fail)?;
        #[cfg(unix)]
        std::fs::File::open(&self.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(fail)?;
        Ok(())
    }

    pub(crate) fn remove(path: &Path) {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "files: a delivered live draft could not be removed");
            }
            _ => {}
        }
    }
}

fn read(path: &Path) -> Option<LiveDraft> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(%error, "files: a live draft could not be read");
            return None;
        }
    };
    let draft = serde_json::from_slice(&bytes).ok();
    if draft.is_none() {
        // Never serde's own words: they may quote the page.
        tracing::warn!("files: a live draft is not readable; it stays on this device");
    }
    draft
}

/// Where the drafts of the domain whose files state `layout` names are kept.
pub(crate) fn dir_of(layout: &Layout) -> PathBuf {
    layout.live_drafts_dir()
}

/// Whether the domain whose files state is `layout` keeps a draft: one look at a folder, so it
/// can be asked at every tick.
#[must_use]
pub fn any_kept(layout: &Layout) -> bool {
    std::fs::read_dir(dir_of(layout)).is_ok_and(|items| {
        items
            .flatten()
            .any(|item| item.path().extension().is_some_and(|ext| ext == "json"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(entry_id: &str) -> LiveDraft {
        LiveDraft {
            entry_id: entry_id.to_owned(),
            actor: "ana".to_owned(),
            opened_at_ms: 1,
            opened_by_actor: "ana".to_owned(),
            synced_text: "one\n".to_owned(),
            sent: Vec::new(),
            text: "one\ntwo\n".to_owned(),
            crdt: "00".to_owned(),
            commits: vec!["c1".to_owned()],
        }
    }

    #[test]
    fn a_draft_is_kept_replaced_and_removed_under_no_path_of_the_servers() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = LiveDrafts::of(&layout);
        assert!(!any_kept(&layout));
        assert!(drafts.all().is_empty());

        let hostile = "../../escape";
        let place = drafts.free_place(hostile, "ana").expect("free");
        drafts.save(&place, &draft(hostile)).expect("saved");
        assert!(any_kept(&layout));
        assert!(!dir.path().join("escape.json").exists());
        assert!(drafts.of_actor(hostile, "ana") == vec![(place.clone(), draft(hostile))]);
        assert!(drafts.of_actor(hostile, "ben").is_empty());

        let mut next = draft(hostile);
        next.text.push_str("three\n");
        drafts.save(&place, &next).expect("replaced");
        assert_eq!(drafts.all().len(), 1);
        assert!(drafts.of_actor(hostile, "ana") == vec![(place.clone(), next)]);

        LiveDrafts::remove(&place);
        LiveDrafts::remove(&place);
        assert!(!any_kept(&layout));
    }

    #[test]
    fn a_draft_that_does_not_read_stays_where_it_is() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(dir.path());
        let drafts = LiveDrafts::of(&layout);
        let path = drafts.path("e");
        drafts.save(&path, &draft("e")).expect("saved");
        std::fs::write(&path, b"{\"entry_id\":").expect("damaged");
        assert!(drafts.of_actor("e", "ana").is_empty());
        assert!(path.is_file());
        // A new one goes beside it, and is found there.
        let beside = drafts.free_place("e", "ana").expect("free");
        assert!(beside != path);
        drafts.save(&beside, &draft("e")).expect("saved");
        assert!(drafts.of_actor("e", "ana") == vec![(beside, draft("e"))]);
        assert_eq!(std::fs::read(&path).expect("there"), b"{\"entry_id\":");
    }
}
