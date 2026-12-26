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
//! Texts are merged only over a ground that is known to have been both sides'. Where it is not, the
//! draft's whole text goes beside the file as a conflict copy ([`Files::place_copies`]): nobody can
//! see that 100 and 200 became 2100, but a person can read two versions.
//!
//! The text of a page is in it, so it is never logged and has no `Debug`. It goes with the
//! domain's other files state when the person leaves the domain.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use keeper_files_api::live_file::LiveTextSplice;

use crate::live_editor::{apply_splices_to_str, diff_texts, splices_of_ops, Sent};
use crate::local::LocalStore;
use crate::queue::{Pending, PendingBody, PendingOp};
use crate::{Files, FilesError, Layout, Membership};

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
    /// `synced_text` was read from the server's own document, so it is the common ground. A keeper
    /// that does not say so may have called a refused edit agreed.
    #[serde(default)]
    pub ground_is_sure: bool,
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
    /// The membership generation (`departures` count) of this domain when this draft was written.
    /// `None` only on legacy drafts from before generations existed, or while `membership_unverified`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<i64>,
    /// Set when the draft was written without knowing which membership generation held the domain
    /// (for example after `held_again` while the store could not be read). Ineligible for recovery
    /// until overwritten once validated against the current generation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub membership_unverified: bool,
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

    /// The text is the one both sides had: whatever was written was taken back.
    pub(crate) fn changes_nothing(&self) -> bool {
        self.ground_is_sure && self.text == self.synced_text
    }

    /// Whether this draft belongs to `current_departures` and may be recovered.
    pub(crate) fn belongs_to(&self, current_departures: i64) -> bool {
        crate::membership_matches(
            self.membership,
            self.membership_unverified,
            current_departures,
        )
    }

    /// Whether this draft is provably from an earlier (departed) generation and may be purged.
    pub(crate) fn is_stale(&self, current_departures: i64) -> bool {
        crate::membership_is_stale(self.membership, current_departures)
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

/// Exclusive OS-enforced lock over one session's or recovered draft file (`<draft>.lock`).
/// While held, no other process or session will adopt, overwrite, or unlink this draft.
/// Automatically released by the OS if the holding process exits or crashes.
pub(crate) struct OwnedDraft {
    path: PathBuf,
    #[allow(dead_code)]
    lock: Option<std::fs::File>,
}

impl OwnedDraft {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Remove only the draft JSON file while keeping this handle's lock intact (for example when
    /// a post-write check discovers the domain was left).
    pub(crate) fn remove_file_only(&self) {
        LiveDrafts::remove(&self.path);
    }

    /// Remove the draft JSON file and then its companion lock file while holding the lock.
    pub(crate) fn remove(self) {
        LiveDrafts::remove(&self.path);
        LiveDrafts::remove(&draft_lock_path(&self.path));
        drop(self.lock);
    }
}

fn draft_lock_path(path: &Path) -> PathBuf {
    path.with_added_extension("lock")
}

/// Remove an orphan per-draft `.json.lock` file only if nobody holds it and its `.json` file is
/// gone. Never touches entry-level `<entry_hex>.lock` files.
fn try_remove_unused_lock(lock_path: &Path, json_path: &Path) {
    let Ok(file) = std::fs::OpenOptions::new().write(true).open(lock_path) else {
        return;
    };
    if file.try_lock().is_ok() && !json_path.exists() {
        LiveDrafts::remove(lock_path);
    }
}

/// Outcome of persisting a live draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavedDraft {
    /// Stamped with a verified membership generation; eligible for recovery.
    Verified,
    /// Store could not be read while membership was unknown; kept on disk as ineligible until a
    /// later check proves continuity (`departures == 0`) and rewrites it verified.
    Unverified,
}

#[derive(Clone)]
enum DraftMembership {
    /// Confirmed held at this exact departure generation.
    Known(Membership),
    /// `held_again` could not read the store yet; continuity is not proven. May promote to
    /// `Known(0)` only if the store becomes readable with `departures == 0` and `left` unset;
    /// any `departures > 0` or `left` set transitions permanently to `Departed`.
    Unknown,
    /// Confirmed departed, or continuity disproven by a departure while `Unknown`.
    Departed,
}

/// A draft taken by this process ([`LiveDrafts::alone`]).
pub(crate) struct DraftHold(#[allow(dead_code)] Option<std::fs::File>);

/// Another process brings the draft home.
pub(crate) struct HeldElsewhere;

/// The ending of a draft whose words go beside the file ([`Files::place_copies`]).
const ASIDE: &str = "copy";
/// The ending of those words as a file, while they wait to be sent.
const WORDS: &str = "words";

/// The drafts of one domain on this device.
#[derive(Clone)]
pub(crate) struct LiveDrafts {
    dir: PathBuf,
    store: Arc<LocalStore>,
    membership: Arc<Mutex<DraftMembership>>,
}

impl LiveDrafts {
    pub(crate) fn of(files: &Files) -> Self {
        Self::new(&files.layout, &files.local, files.membership.clone())
    }

    pub(crate) fn new(layout: &Layout, store: &Arc<LocalStore>, membership: Membership) -> Self {
        Self {
            dir: dir_of(layout),
            store: Arc::clone(store),
            membership: Arc::new(Mutex::new(DraftMembership::Known(membership))),
        }
    }

    fn mark_departed(&self) {
        let mut guard = self
            .membership
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = DraftMembership::Departed;
    }

    /// Resolve the current membership state. When `Unknown`, probes the store:
    /// - `departures == 0` and held -> proves no departure ever occurred; promotes to `Known(0)`.
    /// - `departures > 0` or `left` set -> continuity cannot be established; transitions to
    ///   `Departed` so an unverified session can never adopt a rejoined generation.
    /// - store unreadable -> remains `Unknown`.
    fn resolve_membership(&self) -> DraftMembership {
        let snapshot = {
            self.membership
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        };
        match snapshot {
            DraftMembership::Known(m) => DraftMembership::Known(m),
            DraftMembership::Departed => DraftMembership::Departed,
            DraftMembership::Unknown => {
                let next = match Membership::now(&self.store) {
                    Ok(m) if m.departures() == 0 => match m.is_held() {
                        Ok(true) => DraftMembership::Known(m),
                        Ok(false) => DraftMembership::Departed,
                        Err(_) => DraftMembership::Unknown,
                    },
                    Ok(_) => DraftMembership::Departed,
                    Err(_) => DraftMembership::Unknown,
                };
                if !matches!(next, DraftMembership::Unknown) {
                    let mut guard = self
                        .membership
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if matches!(*guard, DraftMembership::Unknown) {
                        *guard = next.clone();
                    }
                }
                next
            }
        }
    }

    /// Whether this handle's membership is still `Unknown` after probing the store right now.
    pub(crate) fn still_unknown(&self) -> bool {
        matches!(self.resolve_membership(), DraftMembership::Unknown)
    }

    /// The person left the domain since this began, here or in another process, or a departure
    /// occurred while this handle's membership was unknown: nothing of it is written any more.
    /// A store that cannot be read says nothing of the kind.
    pub(crate) fn left(&self) -> bool {
        match self.resolve_membership() {
            DraftMembership::Departed => true,
            DraftMembership::Unknown => false,
            DraftMembership::Known(membership) => {
                if matches!(membership.is_held(), Ok(false)) {
                    self.mark_departed();
                    true
                } else {
                    false
                }
            }
        }
    }

    /// The domain is held again, and what is open in it goes on.
    pub(crate) fn held_again(&mut self) {
        let next = match Membership::now(&self.store) {
            Ok(m) => match m.is_held() {
                Ok(true) => DraftMembership::Known(m),
                Ok(false) => DraftMembership::Departed,
                Err(_) => DraftMembership::Unknown,
            },
            Err(_) => DraftMembership::Unknown,
        };
        self.membership = Arc::new(Mutex::new(next));
    }

    /// An entry id comes from the server, so it is no part of a path.
    fn path(&self, entry_id: &str) -> PathBuf {
        self.dir
            .join(format!("{:x}.json", Sha256::digest(entry_id.as_bytes())))
    }

    /// A fresh pathname for one session's own draft of `entry_id`: two concurrent writers or
    /// processes never pick the same pathname and never overwrite or unlink each other's draft.
    pub(crate) fn new_place(&self, entry_id: &str) -> PathBuf {
        self.dir.join(format!(
            "{:x}-{}.json",
            Sha256::digest(entry_id.as_bytes()),
            ulid::Ulid::new()
        ))
    }

    /// Allocate a fresh session-unique draft pathname and hold an exclusive OS lock on its
    /// companion `.lock` file so no other session can adopt, overwrite, or unlink this draft
    /// while this session is alive.
    pub(crate) fn claim_new_place(&self, entry_id: &str) -> Result<OwnedDraft, FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
        std::fs::create_dir_all(&self.dir).map_err(fail)?;
        let path = self.new_place(entry_id);
        let lock_path = draft_lock_path(&path);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(fail)?;
        match file.try_lock() {
            Ok(()) => Ok(OwnedDraft {
                path,
                lock: Some(file),
            }),
            Err(std::fs::TryLockError::Error(error))
                if error.kind() == std::io::ErrorKind::Unsupported =>
            {
                tracing::warn!(%error, "files: live draft lock unsupported on this volume");
                Ok(OwnedDraft { path, lock: None })
            }
            Err(std::fs::TryLockError::WouldBlock) => Err(FilesError::Storage(
                "live draft: newly generated draft path was locked".into(),
            )),
            Err(std::fs::TryLockError::Error(error)) => Err(fail(error)),
        }
    }

    /// Attempt to claim exclusive ownership of an existing candidate draft file without blocking.
    /// Returns `None` if an active writer currently holds its lock or if the file disappeared.
    pub(crate) fn try_claim(&self, path: &Path) -> Option<OwnedDraft> {
        let lock_path = draft_lock_path(path);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .ok()?;
        let lock = match file.try_lock() {
            Ok(()) => Some(file),
            Err(std::fs::TryLockError::WouldBlock) => return None,
            Err(std::fs::TryLockError::Error(error))
                if error.kind() == std::io::ErrorKind::Unsupported =>
            {
                None
            }
            Err(std::fs::TryLockError::Error(error)) => {
                tracing::warn!(%error, "files: a live draft could not be locked");
                return None;
            }
        };
        if !path.is_file() {
            Self::remove(&lock_path);
            drop(lock);
            return None;
        }
        Some(OwnedDraft {
            path: path.to_path_buf(),
            lock,
        })
    }

    /// Every existing `.json` draft file on disk that may belong to `(entry_id, actor)`: both
    /// session-unique `<entry_hex>-<ulid>.json` files and legacy `<entry_hex>.json` /
    /// `<actor_hex>-<n>.json` files.
    fn candidates(&self, entry_id: &str, actor: &str) -> Vec<PathBuf> {
        let entry_hex = format!("{:x}", Sha256::digest(entry_id.as_bytes()));
        let entry_prefix = format!("{entry_hex}-");
        let actor_prefix = format!(
            "{:x}-",
            Sha256::digest(format!("{entry_id}\0{actor}").as_bytes())
        );
        self.with_ending("json")
            .into_iter()
            .filter(|path| {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| {
                        stem == entry_hex
                            || stem.starts_with(&entry_prefix)
                            || stem.starts_with(&actor_prefix)
                    })
            })
            .collect()
    }

    /// Claim and read every unlocked draft of `actor` for `entry_id` belonging to the current
    /// membership generation, newest first. Active drafts locked by another live session are
    /// skipped untouched; stale drafts from departed generations are purged.
    pub(crate) fn of_actor_claimed(
        &self,
        entry_id: &str,
        actor: &str,
    ) -> Vec<(OwnedDraft, LiveDraft)> {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return Vec::new();
        };
        let current = membership.departures();
        let mut found: Vec<(OwnedDraft, LiveDraft)> = self
            .candidates(entry_id, actor)
            .into_iter()
            .filter_map(|path| {
                let owned = self.try_claim(&path)?;
                let draft = read(owned.path())?;
                if draft.is_stale(current) {
                    owned.remove();
                    return None;
                }
                (draft.entry_id == entry_id && draft.actor == actor && draft.belongs_to(current))
                    .then_some((owned, draft))
            })
            .collect();
        if found.len() > 1 {
            found.sort_by_key(|(owned, _)| std::cmp::Reverse(crate::put::mtime_ms(owned.path())));
        }
        found
    }

    /// Non-locking check whether any recoverable draft of `(entry_id, actor)` exists on disk
    /// (including one actively locked by another live session).
    pub(crate) fn has_actor_draft(&self, entry_id: &str, actor: &str) -> bool {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return false;
        };
        let current = membership.departures();
        self.candidates(entry_id, actor).into_iter().any(|path| {
            read(&path).is_some_and(|draft| {
                draft.entry_id == entry_id && draft.actor == actor && draft.belongs_to(current)
            })
        })
    }

    /// Set aside an exclusively claimed draft (`owned`) as a conflict copy and remove its lock.
    pub(crate) fn set_aside_owned(
        &self,
        owned: OwnedDraft,
        draft: &LiveDraft,
    ) -> Result<PathBuf, FilesError> {
        let aside = self.set_aside_path(owned.path(), draft)?;
        Self::remove(&draft_lock_path(owned.path()));
        drop(owned.lock);
        Ok(aside)
    }

    /// The words of `draft`, which lies at `path`, go beside the file. Decided for good: from here
    /// on it is no draft that anybody merges, and it lies under the id of its copy.
    pub(crate) fn set_aside_path(
        &self,
        path: &Path,
        draft: &LiveDraft,
    ) -> Result<PathBuf, FilesError> {
        let aside = self.dir.join(copy_id(draft)).with_extension(ASIDE);
        std::fs::rename(path, &aside).map_err(|error| FilesError::storage("live draft", &error))?;
        Ok(aside)
    }

    fn with_ending(&self, ending: &str) -> Vec<PathBuf> {
        let Ok(items) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        items
            .flatten()
            .map(|item| item.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == ending))
            .collect()
    }

    /// The names of the drafts' files under `layout`, for whoever only looks without opening the
    /// store or taking a lock. [`LiveDrafts::has_entry_in`] finds an entry's drafts in them.
    pub(crate) fn draft_names_in(layout: &Layout) -> Result<HashSet<OsString>, FilesError> {
        let failed = |error: std::io::Error| FilesError::storage("live drafts", &error);
        match std::fs::read_dir(dir_of(layout)) {
            Ok(found) => found
                .map(|item| item.map(|item| item.file_name()).map_err(failed))
                .collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(HashSet::new()),
            Err(error) => Err(failed(error)),
        }
    }

    /// Whether `names` contains any `.json` draft file belonging to `entry_id` (either a
    /// session-unique `<entry_hex>-<ulid>.json` or a legacy `<entry_hex>.json`).
    pub(crate) fn has_entry_in(names: &HashSet<OsString>, entry_id: &str) -> bool {
        let entry_hex = format!("{:x}", Sha256::digest(entry_id.as_bytes()));
        let prefix = format!("{entry_hex}-");
        names.iter().any(|name| {
            let path = Path::new(name);
            path.extension().is_some_and(|ext| ext == "json")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem == entry_hex || stem.starts_with(&prefix))
        })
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
        if !cfg!(any(target_os = "linux", target_os = "macos"))
            || self.candidates(entry_id, actor).is_empty()
        {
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
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return Vec::new();
        };
        let current = membership.departures();
        self.with_ending("json")
            .into_iter()
            .filter_map(|path| {
                let draft = read(&path)?;
                if draft.is_stale(current) {
                    Self::remove(&path);
                    try_remove_unused_lock(&draft_lock_path(&path), &path);
                    return None;
                }
                draft.belongs_to(current).then_some(draft)
            })
            .collect()
    }

    /// Purge drafts and conflict copies from earlier departure generations, orphan unlocked
    /// `.json.lock` files, plus orphaned `.words` files that belong to neither a `.copy` nor any
    /// queued put. If reading the queue fails, `.words` cleanup is skipped so live `.words` files
    /// are never accidentally deleted.
    pub(crate) fn purge_stale(&self, queue: &crate::queue::Queue) {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return;
        };
        let current = membership.departures();
        for path in self.with_ending("json") {
            if read(&path).is_some_and(|draft| draft.is_stale(current)) {
                Self::remove(&path);
            }
        }
        for path in self.with_ending(ASIDE) {
            if read(&path).is_some_and(|draft| draft.is_stale(current)) {
                Self::remove(&path.with_extension(WORDS));
                Self::remove(&path);
            }
        }
        for path in self.with_ending("lock") {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".json.lock") {
                continue;
            }
            let json = path.with_extension("");
            if !json.exists() {
                try_remove_unused_lock(&path, &json);
            }
        }
        let words = self.with_ending(WORDS);
        if !words.is_empty() {
            match queue.load_raw() {
                Ok(entries) => {
                    let queued_paths: std::collections::HashSet<PathBuf> = entries
                        .into_iter()
                        .filter_map(|pending| match pending.body {
                            Some(PendingBody::Source(path)) => Some(path),
                            _ => None,
                        })
                        .collect();
                    for path in words {
                        if !path.with_extension(ASIDE).exists() && !queued_paths.contains(&path) {
                            Self::remove(&path);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "files: skipping orphan words cleanup because the queue could not be read"
                    );
                }
            }
        }
    }

    /// Keep `draft` at `owned`, whole or not at all, and on the disk when this returns.
    /// Stamps the current membership generation without holding a SQLite transaction across disk
    /// `sync_all`. If membership cannot be read while `Unknown`, writes the draft marked
    /// unverified and returns [`SavedDraft::Unverified`] so callers keep retrying validation.
    pub(crate) fn save(
        &self,
        owned: &OwnedDraft,
        draft: &LiveDraft,
    ) -> Result<SavedDraft, FilesError> {
        let mut stamped = draft.clone();
        let state = self.resolve_membership();
        let (known, outcome) = match state {
            DraftMembership::Departed => {
                return Err(FilesError::Storage(
                    "live draft: the domain was left".into(),
                ));
            }
            DraftMembership::Known(membership) => match membership.is_held() {
                Ok(false) => {
                    self.mark_departed();
                    return Err(FilesError::Storage(
                        "live draft: the domain was left".into(),
                    ));
                }
                Ok(true) | Err(_) => {
                    stamped.membership = Some(membership.departures());
                    stamped.membership_unverified = false;
                    (Some(membership), SavedDraft::Verified)
                }
            },
            DraftMembership::Unknown => {
                stamped.membership = None;
                stamped.membership_unverified = true;
                (None, SavedDraft::Unverified)
            }
        };
        let bytes = serde_json::to_vec(&stamped)
            .map_err(|_| FilesError::Storage("live draft: not written".to_owned()))?;
        write_whole(&self.dir, owned.path(), &bytes)?;
        if let Some(membership) = &known {
            if matches!(membership.is_held(), Ok(false)) {
                owned.remove_file_only();
                self.mark_departed();
                return Err(FilesError::Storage(
                    "live draft: the domain was left".into(),
                ));
            }
        }
        Ok(outcome)
    }

    /// Write conflict-copy `.words` bytes only while membership is confirmed held.
    fn write_words(&self, path: &Path, bytes: &[u8]) -> Result<(), FilesError> {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return Err(FilesError::Storage(
                "live draft: the domain was left".into(),
            ));
        };
        if !membership.is_held()? {
            self.mark_departed();
            return Err(FilesError::Storage(
                "live draft: the domain was left".into(),
            ));
        }
        write_whole(&self.dir, path, bytes)?;
        if matches!(membership.is_held(), Ok(false)) {
            Self::remove(path);
            self.mark_departed();
            return Err(FilesError::Storage(
                "live draft: the domain was left".into(),
            ));
        }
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

/// `bytes` at `path` in `dir`, whole or not at all, and on the disk when this returns.
fn write_whole(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), FilesError> {
    use std::io::Write as _;
    let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
    std::fs::create_dir_all(dir).map_err(fail)?;
    let staging = path.with_extension("tmp");
    let mut file = std::fs::File::create(&staging).map_err(fail)?;
    file.write_all(bytes).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    drop(file);
    std::fs::rename(&staging, path).map_err(fail)?;
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(fail)?;
    Ok(())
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
        items.flatten().any(|item| {
            let path = item.path();
            path.extension()
                .is_some_and(|ext| ext == "json" || ext == ASIDE)
        })
    })
}

/// The id of the copy that is made of `draft`, and of the copy's entry in the drive: the same
/// whenever it is asked for, so what is begun twice is one.
fn copy_id(draft: &LiveDraft) -> String {
    let mut hash = Sha256::new();
    for part in [
        &draft.entry_id,
        &draft.actor,
        &draft.opened_by_actor,
        &draft.text,
    ] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    let mut random = [0; 16];
    random[6..].copy_from_slice(&hash.finalize()[..10]);
    let at = u64::try_from(draft.opened_at_ms).unwrap_or_default();
    ulid::Ulid::from_parts(at, u128::from_be_bytes(random)).to_string()
}

/// Whether another queued create already uses `copy`'s `(parent_id, folded name)`.
fn name_taken_in(copy: &Pending, queue: &[Pending]) -> bool {
    let PendingOp::Create {
        parent_id, name, ..
    } = &copy.op
    else {
        return false;
    };
    let fold = keeper_files_api::names::fold(name);
    queue.iter().any(|other| match &other.op {
        PendingOp::Create {
            parent_id: at,
            name: other_name,
            ..
        } => at == parent_id && keeper_files_api::names::fold(other_name) == fold,
        _ => false,
    })
}

/// The first request that puts a copy into the drive: sent once more after a kill, it is answered
/// as it was.
fn first_request(copy: &str) -> String {
    let id = ulid::Ulid::from_string(copy).unwrap_or_default();
    ulid::Ulid::from_parts(id.timestamp_ms(), !id.random()).to_string()
}

impl Files {
    /// Put the words that were set aside beside their files, as the conflict copies of this person:
    /// each once, however often this is begun. The words lie under the copy's own id, and go only
    /// when the drive has it: not because its request was dropped, moved or refused. Answers how
    /// many wait outside the queue, for a file this device does not know yet, a folder whose files
    /// stay here, or a disk. Takes the queue's lock.
    pub(crate) fn place_copies(&self) -> Result<usize, FilesError> {
        let drafts = LiveDrafts::of(self);
        let current = self.membership.departures();
        let raw_aside = drafts.with_ending(ASIDE);
        if raw_aside.is_empty() {
            return Ok(0);
        }
        let mut aside = Vec::with_capacity(raw_aside.len());
        for mut path in raw_aside {
            if let Some(draft) = read(&path) {
                if draft.is_stale(current) {
                    LiveDrafts::remove(&path.with_extension(WORDS));
                    LiveDrafts::remove(&path);
                    continue;
                }
                if !draft.belongs_to(current) {
                    continue;
                }
                let stem = path.file_stem().and_then(|stem| stem.to_str());
                if stem.is_none_or(|stem| ulid::Ulid::from_string(stem).is_err()) {
                    // Under a name that is no copy's: it gets its own.
                    path = drafts.set_aside_path(&path, &draft)?;
                }
            }
            aside.push(path);
        }
        if aside.is_empty() {
            return Ok(0);
        }
        let _queue_guard = self.lock_queue();
        // Phase 1 (outside `files-queue.json.lock`): prepare copies and write `.words` files so
        // the cross-process lifecycle lock is never held across SQLite reads or `sync_all`.
        let mut seen_queue = self.queue.load()?;
        let mut staged: Vec<(PathBuf, Pending)> = Vec::new();
        let mut waiting = 0;
        for path in &aside {
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if seen_queue.iter().any(|one| one.entry_id() == id) {
                continue;
            }
            if self.entry(id)?.is_some() {
                // The draft last: killed between the two, it is found here once more.
                LiveDrafts::remove(&path.with_extension(WORDS));
                LiveDrafts::remove(path);
                continue;
            }
            match self.copy_of(&drafts, path, id, &seen_queue) {
                Ok(Some(copy)) => {
                    seen_queue.push(copy.clone());
                    staged.push((path.clone(), copy));
                }
                Ok(None) => waiting += 1,
                Err(error) => {
                    tracing::warn!(%error, "files: the words of a live draft were not put beside its file");
                    waiting += 1;
                }
            }
        }
        if staged.is_empty() {
            return Ok(waiting);
        }
        // Phase 2 (inside `files-queue.json.lock`): re-read the queue, deduplicate by entry id,
        // resolve any rare name collision from a concurrent process, and publish once.
        self.queue.mutate(|queue| {
            let before = queue.len();
            for (path, mut copy) in staged {
                if queue.iter().any(|one| one.entry_id() == copy.entry_id()) {
                    continue;
                }
                if name_taken_in(&copy, queue) {
                    let id = copy.entry_id().to_owned();
                    match self.copy_of(&drafts, &path, &id, queue) {
                        Ok(Some(renamed)) => copy = renamed,
                        Ok(None) => {
                            waiting += 1;
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "files: the words of a live draft were not put beside its file");
                            waiting += 1;
                            continue;
                        }
                    }
                }
                queue.push(copy);
            }
            // Once, however many there are.
            Ok((queue.len() > before, waiting))
        })
    }

    /// The put that brings the words at `path` into the drive as the entry `id`. `None`: not now.
    fn copy_of(
        &self,
        drafts: &LiveDrafts,
        path: &Path,
        id: &str,
        queue: &[Pending],
    ) -> Result<Option<Pending>, FilesError> {
        let current = self.membership.departures();
        let Some(draft) = read(path)
            .filter(|draft| draft.actor == self.source.actor && draft.belongs_to(current))
        else {
            return Ok(None);
        };
        let Some(original) = self.entry(&draft.entry_id)? else {
            return Ok(None);
        };
        let (drive, _) = self.path_of(&original)?;
        let content_id = crate::live_editor::sha256_content_id(&draft.text);
        // As a put of these words into the file that was refused, since it is another by now: where
        // that is gone, it comes back with them.
        let refused = Pending {
            request_id: String::new(),
            drive,
            op: PendingOp::Replace {
                entry_id: draft.entry_id.clone(),
                expected_revision: String::new(),
                parent_id: original.parent_id.clone(),
                name: original.name.clone(),
            },
            content_id,
            size: draft.text.len() as u64,
            mtime_ms: crate::put::mtime_ms(path),
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: None,
            membership: None,
        };
        let mut copy = self.conflict_copy_among(&refused, queue)?;
        copy.request_id = first_request(id);
        if let PendingOp::Create { entry_id, .. } = &mut copy.op {
            id.clone_into(entry_id);
        }
        if self.goes_into_temp(&copy)? {
            return Ok(None);
        }
        let words = path.with_extension(WORDS);
        drafts.write_words(&words, draft.text.as_bytes())?;
        copy.body = Some(PendingBody::Source(words));
        Ok(Some(copy))
    }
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
            ground_is_sure: true,
            sent: Vec::new(),
            text: "one\ntwo\n".to_owned(),
            crdt: "00".to_owned(),
            commits: vec!["c1".to_owned()],
            membership: Some(0),
            membership_unverified: false,
        }
    }

    fn drafts_of(layout: &Layout) -> LiveDrafts {
        let store = LocalStore::open(&layout.local_db, "https://hq.example/", "alpha");
        let store = Arc::new(store.expect("a store"));
        let membership = Membership::now(&store).expect("held");
        LiveDrafts::new(layout, &store, membership)
    }

    /// The domain is left: nothing of it is written any more, not even once its mark is off, and
    /// nothing of what was being written stays.
    #[test]
    fn nothing_is_written_of_a_domain_that_was_left() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let mut drafts = drafts_of(&layout);
        let place = drafts.claim_new_place("e").expect("claim");
        assert_eq!(
            drafts.save(&place, &draft("e")).expect("saved"),
            SavedDraft::Verified
        );
        crate::local::leave(&layout, "https://hq.example/", "alpha").expect("left");
        assert!(drafts.save(&place, &draft("e")).is_err());
        crate::local::clear_left(&layout, "https://hq.example/", "alpha").expect("cleared");
        assert!(drafts.save(&place, &draft("e")).is_err());
        assert!(!any_kept(&layout));
        drafts.held_again();
        assert_eq!(
            drafts.save(&place, &draft("e")).expect("saved"),
            SavedDraft::Verified
        );
        assert!(any_kept(&layout));
    }

    /// Unknown (`held_again` while store unreadable):
    /// - At `departures == 0`, once readable it proves continuity and promotes to `Verified(Some(0))`.
    /// - At `departures > 0`, once readable it REFUSES to adopt continuity and transitions to `Departed`.
    #[test]
    fn a_domain_held_again_is_asked_for_until_it_is_known() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let mut drafts = drafts_of(&layout);
        let at = "https://hq.example/";
        let store = rusqlite::Connection::open(&layout.local_db).expect("the store");
        let rename = |from: &str, to: &str| {
            let sql = format!("ALTER TABLE {from} RENAME TO {to}");
            store.execute_batch(&sql).expect("renamed");
        };

        // Case 1: departures == 0, store unreadable at held_again -> Unverified, then promotes to Verified(Some(0)).
        rename("meta", "away");
        drafts.held_again();
        let place = drafts.claim_new_place("e").expect("claim");
        assert_eq!(
            drafts.save(&place, &draft("e")).expect("saved unverified"),
            SavedDraft::Unverified
        );
        let written = read(place.path()).expect("written");
        assert!(written.membership_unverified && written.membership.is_none());
        rename("away", "meta");
        // Still ineligible until overwritten with the verified generation.
        let fresh = drafts_of(&layout);
        assert!(!fresh.has_actor_draft("e", "ana"));
        // Now `drafts` proves continuity (`departures == 0`) and rewrites verified.
        assert_eq!(
            drafts.save(&place, &draft("e")).expect("promoted"),
            SavedDraft::Verified
        );
        let promoted = read(place.path()).expect("promoted draft");
        assert!(!promoted.membership_unverified && promoted.membership == Some(0));
        assert!(!drafts.left());
        // Release active lock so `fresh` can claim it.
        let place_path = place.path().to_path_buf();
        drop(place);
        assert_eq!(fresh.of_actor_claimed("e", "ana").len(), 1);

        // Case 2: domain left & rejoined (`departures == 1`) while `drafts` becomes Unknown ->
        // once store is readable, `drafts` MUST refuse to adopt generation 1.
        crate::local::leave(&layout, at, "alpha").expect("left");
        crate::local::clear_left(&layout, at, "alpha").expect("cleared");
        assert!(!place_path.exists());
        rename("meta", "away");
        drafts.held_again();
        let place2 = drafts.claim_new_place("e").expect("claim 2");
        assert_eq!(
            drafts.save(&place2, &draft("e")).expect("saved unverified"),
            SavedDraft::Unverified
        );
        rename("away", "meta");
        assert!(drafts.left(), "unknown handle must refuse departures > 0");
        assert!(drafts.save(&place2, &draft("e")).is_err());
        place2.remove();

        // Case 3: `held_again` while store IS readable at departures == 1 establishes Known(1),
        // and a later leave + clear_left stops it.
        drafts.held_again();
        let place3 = drafts.claim_new_place("e").expect("claim 3");
        assert_eq!(
            drafts.save(&place3, &draft("e")).expect("saved gen 1"),
            SavedDraft::Verified
        );
        crate::local::leave(&layout, at, "alpha").expect("left again");
        crate::local::clear_left(&layout, at, "alpha").expect("cleared again");
        assert!(drafts.left() && drafts.save(&place3, &draft("e")).is_err());
    }

    #[test]
    fn a_draft_is_kept_replaced_and_removed_under_no_path_of_the_servers() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);
        assert!(!any_kept(&layout));
        assert!(drafts.all().is_empty());

        let hostile = "../../escape";
        let place = drafts.claim_new_place(hostile).expect("claim");
        let place_path = place.path().to_path_buf();
        drafts.save(&place, &draft(hostile)).expect("saved");
        assert!(any_kept(&layout));
        assert!(!dir.path().join("escape.json").exists());
        // While `place` holds the OS lock, `of_actor_claimed` skips it.
        assert!(drafts.of_actor_claimed(hostile, "ana").is_empty());
        assert!(drafts.has_actor_draft(hostile, "ana"));
        drop(place);
        let claimed = drafts.of_actor_claimed(hostile, "ana");
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].0.path(), place_path);
        assert!(claimed[0].1 == draft(hostile));
        assert!(drafts.of_actor_claimed(hostile, "ben").is_empty());

        let mut next = draft(hostile);
        next.text.push_str("three\n");
        drafts.save(&claimed[0].0, &next).expect("replaced");
        assert_eq!(drafts.all().len(), 1);
        drop(claimed);
        let claimed2 = drafts.of_actor_claimed(hostile, "ana");
        assert_eq!(claimed2.len(), 1);
        assert!(claimed2[0].1 == next);

        claimed2.into_iter().next().expect("one").0.remove();
        LiveDrafts::remove(&place_path);
        assert!(!any_kept(&layout));
    }

    #[test]
    fn a_draft_that_does_not_read_stays_where_it_is() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(dir.path());
        let drafts = drafts_of(&layout);
        let path = drafts.path("e");
        std::fs::create_dir_all(&drafts.dir).expect("dir");
        std::fs::write(&path, b"{\"entry_id\":").expect("damaged");
        assert!(drafts.of_actor_claimed("e", "ana").is_empty());
        assert!(path.is_file());
        // A new one goes beside it, and is found there once released.
        let beside = drafts.claim_new_place("e").expect("claim");
        let beside_path = beside.path().to_path_buf();
        assert!(beside_path != path);
        drafts.save(&beside, &draft("e")).expect("saved");
        drop(beside);
        let found = drafts.of_actor_claimed("e", "ana");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0.path(), beside_path);
        assert!(found[0].1 == draft("e"));
        assert_eq!(std::fs::read(&path).expect("there"), b"{\"entry_id\":");
    }

    /// Process A loses access to the store after Process B leaves (e.g. `meta` unreadable or
    /// locked): even if A's fallback writes to disk, its draft carries generation 0 and is
    /// rejected and purged once the domain rejoins at generation 1.
    #[test]
    fn a_draft_written_after_departure_while_store_is_unreadable_is_purged() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let old_drafts = drafts_of(&layout);
        let place = old_drafts.claim_new_place("e").expect("claim");
        let place_path = place.path().to_path_buf();
        crate::local::leave(&layout, at, "alpha").expect("left");
        let conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
        conn.execute_batch("ALTER TABLE meta RENAME TO away")
            .expect("hide meta");
        // Fallback writes with old_drafts's generation (0).
        old_drafts.save(&place, &draft("e")).expect("fallback");
        let written = read(&place_path).expect("written");
        assert_eq!(written.membership, Some(0));
        drop(place);
        conn.execute_batch("ALTER TABLE away RENAME TO meta")
            .expect("restore meta");
        // Even without clear_left deleting it first, a rejoined generation-1 handle rejects and
        // purges the generation-0 draft.
        let store = Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("store"));
        let _ = store.clear_left().expect("clear");
        let rejoined = LiveDrafts::new(&layout, &store, Membership::now(&store).expect("gen 1"));
        assert!(rejoined.of_actor_claimed("e", "ana").is_empty());
        assert!(rejoined.all().is_empty());
        assert!(
            !place_path.exists(),
            "stale generation-0 draft was not purged"
        );
    }

    /// When `leave()` fails mid-cleanup (e.g. `remove_dir_all` returns permission denied),
    /// `purge_pending` stays recorded in SQLite so the next `clear_left` / rejoin completes the
    /// filesystem purge before clearing the departure marker.
    #[cfg(unix)]
    #[test]
    fn a_failed_leave_cleanup_is_finished_on_rejoin() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let drafts = drafts_of(&layout);
        let place = drafts.claim_new_place("e").expect("claim");
        let place_path = place.path().to_path_buf();
        drafts.save(&place, &draft("e")).expect("saved");
        drop(place);
        std::fs::create_dir_all(&layout.plans_dir).expect("plans");
        let stuck = layout.plans_dir.join("part.plan");
        std::fs::write(&stuck, b"plan").expect("write plan");
        // Make `plans_dir` non-writable so `leave()` fails inside `remove_tree(&plans_dir)`
        // AFTER `mark_left_and_purge` has already committed.
        std::fs::set_permissions(&layout.plans_dir, std::fs::Permissions::from_mode(0o500))
            .expect("chmod 500");
        let failed = crate::local::leave(&layout, at, "alpha");
        std::fs::set_permissions(&layout.plans_dir, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700");
        assert!(
            failed.is_err(),
            "leave should fail when plans_dir cannot be removed"
        );
        assert!(place_path.exists(), "draft survived failed leave cleanup");
        assert!(stuck.exists(), "plan survived failed leave cleanup");
        // Rejoin finishes the pending purge and clears both the stale draft and the plan.
        crate::local::clear_left(&layout, at, "alpha").expect("rejoin finishes purge");
        assert!(!place_path.exists(), "stale draft was not purged on rejoin");
        assert!(!stuck.exists(), "stale plan was not purged on rejoin");
    }

    /// Blocker 1 (re-check): A delayed `leave()` whose `purge_pending` was already completed by
    /// rejoin (and followed by new generation-1 saves) MUST NOT delete the newly saved work.
    #[test]
    fn delayed_departure_purge_never_deletes_rejoined_work() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let drafts0 = drafts_of(&layout);
        let old_place = drafts0.claim_new_place("e").expect("claim 0");
        let old_path = old_place.path().to_path_buf();
        drafts0.save(&old_place, &draft("e")).expect("save gen 0");
        drop(old_place);

        // Process A commits `mark_left_and_purge` (generation 1) and is delayed before purging.
        let store_a = LocalStore::open(&layout.local_db, at, "alpha").expect("store a");
        let gen_a = store_a.mark_left_and_purge().expect("mark left");
        assert_eq!(gen_a, 1);

        // Process B rejoins: completes purge 1, clears `left`, and saves NEW generation-1 work.
        crate::local::clear_left(&layout, at, "alpha").expect("rejoin b");
        assert!(!old_path.exists(), "gen 0 draft purged on rejoin");
        let drafts1 = drafts_of(&layout);
        let new_place = drafts1.claim_new_place("e").expect("claim 1");
        let new_path = new_place.path().to_path_buf();
        drafts1.save(&new_place, &draft("e")).expect("save gen 1");
        let queue1 = crate::queue::Queue::new(layout.queue_file.clone()).of(Membership::now(
            &Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("s")),
        )
        .expect("m1"));
        let entry1 = Pending {
            request_id: "01GEN1REQUEST0000000000000".to_owned(),
            drive: "main".to_owned(),
            op: PendingOp::Create {
                entry_id: "01GEN1ENTRY000000000000000".to_owned(),
                parent_id: "root".to_owned(),
                name: "fresh.txt".to_owned(),
            },
            content_id: "sha256:fresh".to_owned(),
            size: 5,
            mtime_ms: None,
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: None,
            membership: None,
        };
        queue1.save(std::slice::from_ref(&entry1)).expect("save q1");

        // Delayed Process A wakes up and attempts to complete its generation-1 purge.
        let purged = crate::local::complete_pending_purge(&layout, &store_a, gen_a)
            .expect("delayed purge check");
        assert!(!purged, "delayed departure must not purge after rejoin");
        assert!(
            new_path.exists(),
            "gen 1 draft was deleted by delayed leave"
        );
        assert_eq!(
            queue1.load().expect("load q1").len(),
            1,
            "gen 1 queue entry was deleted by delayed leave"
        );
        drop(new_place);
    }

    /// Blocker 2 (re-check): `purge_layout` never unlinks `files-queue.json.lock`, so its inode
    /// stays identical across departure and rejoin.
    #[cfg(unix)]
    #[test]
    fn queue_lock_inode_stays_stable_across_leave_and_rejoin() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let _ = drafts_of(&layout);
        let lock_path = layout.queue_file.with_added_extension("lock");
        let guard = crate::queue::lock_queue_file(&layout.queue_file).expect("lock");
        let ino_before = std::fs::metadata(&lock_path).expect("meta before").ino();
        drop(guard);

        crate::local::leave(&layout, at, "alpha").expect("leave");
        assert!(lock_path.is_file(), "lock file must not be unlinked");
        let ino_after_leave = std::fs::metadata(&lock_path)
            .expect("meta after leave")
            .ino();
        assert_eq!(ino_before, ino_after_leave);

        crate::local::clear_left(&layout, at, "alpha").expect("rejoin");
        let ino_after_rejoin = std::fs::metadata(&lock_path)
            .expect("meta after rejoin")
            .ino();
        assert_eq!(ino_before, ino_after_rejoin);
    }

    /// Item 7: If reading the queue fails during `purge_stale`, orphan `.words` cleanup is skipped
    /// rather than deleting live `.words` files.
    #[test]
    fn orphan_words_cleanup_is_skipped_when_queue_cannot_be_read() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);
        std::fs::create_dir_all(&drafts.dir).expect("drafts dir");
        let words = drafts.dir.join("01LIVEWORDS000000000000000.words");
        std::fs::write(&words, b"live words waiting in queue").expect("write words");
        // Corrupt the queue file so `load_raw()` returns an error.
        std::fs::write(&layout.queue_file, b"{not valid json").expect("corrupt queue");
        let queue = crate::queue::Queue::new(layout.queue_file.clone());
        drafts.purge_stale(&queue);
        assert!(
            words.exists(),
            "live .words file was deleted when queue read failed"
        );
    }

    /// An in-flight rejoin finishing generation 1 must not clear a fresh `left` / `purge_pending`
    /// committed concurrently by a generation-2 `leave()`.
    #[test]
    fn clear_left_if_generation_preserves_concurrent_newer_leave() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let store = LocalStore::open(&layout.local_db, at, "alpha").expect("store");
        let g1 = store.mark_left_and_purge().expect("leave 1");
        assert_eq!(g1, 1);
        store.clear_purge_pending(g1).expect("purge 1 cleared");
        // Concurrent newer leave commits generation 2 right before rejoin clears `left`.
        let g2 = store.mark_left_and_purge().expect("leave 2");
        assert_eq!(g2, 2);
        assert!(
            !store
                .clear_left_if_generation(g1)
                .expect("conditional clear"),
            "older rejoin must not clear newer leave's marker"
        );
        assert!(store.left().expect("left").is_some());
        assert_eq!(store.purge_pending().expect("purge"), Some(2));
    }
}
