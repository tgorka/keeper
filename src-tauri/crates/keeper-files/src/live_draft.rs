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
use crate::local::laid_by::LaidBy;
use crate::local::LocalStore;
use crate::queue::{Pending, PendingBody, PendingOp};
use crate::{Files, FilesError, Layout, Membership};

/// Lock-free index of `.json` live drafts under a layout, matching both filenames and parsed
/// `entry_id` fields (including legacy actor-hashed `<actor_hex>-<n>.json` drafts).
#[derive(Default)]
pub(crate) struct DraftIndex {
    names: HashSet<OsString>,
    entry_ids: HashSet<String>,
}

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
    /// The domain that wrote this draft, used to isolate domains sharing a CLI state directory.
    /// `None` only on legacy drafts written before domain stamping existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The membership generation (`departures` count) of this domain when this draft was written.
    /// `None` only on legacy drafts from before generations existed, or while `membership_unverified`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<i64>,
    /// Set when the draft was written without knowing which membership generation held the domain
    /// (for example after `held_again` while the store could not be read). Ineligible for recovery
    /// until overwritten once validated against the current generation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub membership_unverified: bool,
    /// Set durably when a departing domain in a shared layout observes an unstamped draft whose
    /// ownership is ambiguous across domains. Permanently prevents any remaining domain from
    /// adopting, sending, or deleting it after the departing domain's ownership rows are removed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_owner: bool,
}

/// One edit on its way ([`Sent`]), as what it changed.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct DraftStep {
    pub(crate) commit: String,
    pub(crate) client: u64,
    pub(crate) clock: u32,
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

    /// Whether it holds something that the server may not have.
    pub(crate) fn holds_unsent(&self) -> bool {
        !self.ground_is_sure
            || self.text != self.synced_text
            || !(self.sent.is_empty() && self.commits.is_empty())
    }

    /// Whether this draft is provably from an earlier (departed) generation and may be purged.
    pub(crate) fn is_stale(&self, current_departures: i64) -> bool {
        crate::membership_is_stale(self.membership, current_departures)
    }

    /// This draft over its first `arrived` steps, or as many of them as can be laid over its
    /// ground: each is made over the text of the one before, so those after them stay as they are.
    /// It names no commit any more of which `there` (given how many steps applied) says that it
    /// arrived. `None`: not one step.
    pub(crate) fn over_the_first(
        &self,
        arrived: usize,
        there: impl Fn(usize, &String) -> bool,
    ) -> Option<Self> {
        let mut ground = None;
        let mut known = 0;
        for step in self.sent.iter().take(arrived) {
            let before = ground.as_ref().unwrap_or(&self.synced_text);
            let Ok(text) = apply_splices_to_str(before, &step.splices) else {
                break;
            };
            ground = Some(text);
            known += 1;
        }
        let ground = ground?;
        let commits = self.commits.iter().filter(|commit| !there(known, commit));
        Some(Self {
            synced_text: ground,
            sent: self.sent[known..].to_vec(),
            commits: commits.cloned().collect(),
            ..self.clone()
        })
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

/// Outcome of inspecting one live draft file on disk without overwriting or
/// silently treating a damaged, symlinked, or sealed file as absent.
pub(crate) enum DraftRead {
    /// Confirmed absent on disk (no `.kseal` companion and reachable real parent).
    Absent,
    /// Parsed into a readable [`LiveDraft`].
    Open(Box<LiveDraft>),
    /// Damaged JSON, unreadable file, symlink, non-regular file, unreadable or
    /// symlinked folder, or a `.kseal` companion stands here. Must be preserved
    /// untouched byte-for-byte.
    Unreadable,
}

/// Unlocked drafts claimed for one `(entry_id, actor)` pair together with the
/// count of unreadable/sealed candidate files left untouched on disk.
#[derive(Default)]
pub(crate) struct ClaimedDrafts {
    pub drafts: Vec<(OwnedDraft, LiveDraft)>,
    pub unreadable: usize,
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
    /// a post-write check discovers the domain was left). Never unlinks an unreadable, damaged,
    /// symlinked, or `.kseal`-companioned draft.
    pub(crate) fn remove_file_only(&self) {
        if matches!(read_state(&self.path), DraftRead::Unreadable) {
            tracing::warn!(
                "files: preserving unreadable live draft untouched instead of removing it"
            );
            return;
        }
        LiveDrafts::remove(&self.path);
    }

    /// Remove only the companion lock file while holding it and drop the lock, leaving the draft
    /// file itself untouched (for example when preserving an unreadable draft byte-for-byte).
    pub(crate) fn release_lock_only(self) {
        LiveDrafts::remove(&draft_lock_path(&self.path));
        drop(self.lock);
    }

    /// Remove the draft JSON file and then its companion lock file while holding the lock.
    /// If the draft file on disk is unreadable, damaged, symlinked, or has a `.kseal` companion,
    /// releases only the `.lock` file and preserves the draft untouched byte-for-byte.
    pub(crate) fn remove(self) {
        if matches!(read_state(&self.path), DraftRead::Unreadable) {
            tracing::warn!(
                "files: preserving unreadable live draft untouched and releasing its lock only"
            );
            self.release_lock_only();
            return;
        }
        LiveDrafts::remove(&self.path);
        LiveDrafts::remove(&draft_lock_path(&self.path));
        drop(self.lock);
    }
}

fn draft_lock_path(path: &Path) -> PathBuf {
    path.with_added_extension("lock")
}

const MAX_LOCK_RETRIES: usize = 8;

/// Whether `file`'s open descriptor still refers to the live directory entry at `path` on Unix.
#[cfg(unix)]
fn same_inode(file: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let Ok(fd_meta) = file.metadata() else {
        return false;
    };
    let Ok(path_meta) = std::fs::metadata(path) else {
        return false;
    };
    fd_meta.dev() == path_meta.dev() && fd_meta.ino() == path_meta.ino()
}

#[cfg(not(unix))]
fn same_inode(_file: &std::fs::File, _path: &Path) -> bool {
    true
}

enum DraftLockAttempt {
    Locked(Option<std::fs::File>),
    WouldBlock,
    Missing,
}

/// Acquire a non-blocking exclusive `flock` on `lock_path` and verify on Unix that the locked fd's
/// `(dev, ino)` still matches the live directory entry at `lock_path`. If another process unlinked
/// or replaced `lock_path` between `open` and `try_lock`, drops the unlinked fd and retries.
fn try_lock_live_inode(lock_path: &Path, create: bool) -> Result<DraftLockAttempt, std::io::Error> {
    try_lock_live_inode_with(lock_path, create, |_| {})
}

fn try_lock_live_inode_with(
    lock_path: &Path,
    create: bool,
    mut after_open: impl FnMut(usize),
) -> Result<DraftLockAttempt, std::io::Error> {
    for attempt in 0..MAX_LOCK_RETRIES {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true);
        if create {
            opts.create(true).truncate(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            if create {
                opts.mode(0o600);
            }
            opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
        }
        let file = match opts.open(lock_path) {
            Ok(file) => file,
            Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(DraftLockAttempt::Missing);
            }
            Err(error) => return Err(error),
        };
        after_open(attempt);
        match file.try_lock() {
            Ok(()) => {
                if same_inode(&file, lock_path) {
                    return Ok(DraftLockAttempt::Locked(Some(file)));
                }
                // Another process unlinked or replaced `lock_path` between `open` and `try_lock`.
                // Drop this unlinked descriptor and re-acquire against the live path inode.
                drop(file);
            }
            Err(std::fs::TryLockError::WouldBlock) => return Ok(DraftLockAttempt::WouldBlock),
            Err(std::fs::TryLockError::Error(error))
                if error.kind() == std::io::ErrorKind::Unsupported =>
            {
                tracing::warn!(%error, "files: live draft lock unsupported on this volume");
                return Ok(DraftLockAttempt::Locked(None));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Err(std::io::Error::other(
        "live draft lock path changed repeatedly",
    ))
}

/// Remove an orphan per-draft `.json.lock` file only if nobody holds it (verified live inode) and
/// its `.json` file (and any `.kseal` companion) is gone. Never touches entry-level
/// `<entry_hex>.lock` files and never re-walks a symlinked `live-drafts/` folder.
#[cfg(unix)]
fn try_remove_unused_lock(lock_path: &Path, json_path: &Path) {
    use keeper_ports::sealed::{open_folder, LinkedFolder};
    use rustix::fs::{fstat, openat, statat, unlinkat, AtFlags, Mode, OFlags};
    use rustix::io::Errno;

    let (Some(dir), Some(lock_name), Some(json_name)) = (
        lock_path.parent(),
        lock_path.file_name(),
        json_path.file_name(),
    ) else {
        return;
    };
    let Ok(Some(dir_fd)) = open_folder(dir, LinkedFolder::Refused) else {
        return;
    };
    for _ in 0..MAX_LOCK_RETRIES {
        let Ok(fd) = openat(
            &dir_fd,
            lock_name,
            OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            return;
        };
        let file = std::fs::File::from(fd);
        match file.try_lock() {
            Ok(()) => {
                let (Ok(fd_st), Ok(path_st)) = (
                    fstat(&file),
                    statat(&dir_fd, lock_name, AtFlags::SYMLINK_NOFOLLOW),
                ) else {
                    return;
                };
                if fd_st.st_dev != path_st.st_dev || fd_st.st_ino != path_st.st_ino {
                    drop(file);
                    continue;
                }
                let json_absent = matches!(
                    statat(&dir_fd, json_name, AtFlags::SYMLINK_NOFOLLOW),
                    Err(Errno::NOENT)
                );
                if json_absent && matches!(has_sealed_companion_in(&dir_fd, json_name), Ok(false)) {
                    let _ = unlinkat(&dir_fd, lock_name, AtFlags::empty());
                }
                drop(file);
                return;
            }
            Err(std::fs::TryLockError::WouldBlock) => return,
            Err(std::fs::TryLockError::Error(error))
                if error.kind() == std::io::ErrorKind::Unsupported =>
            {
                let json_absent = matches!(
                    statat(&dir_fd, json_name, AtFlags::SYMLINK_NOFOLLOW),
                    Err(Errno::NOENT)
                );
                if json_absent && matches!(has_sealed_companion_in(&dir_fd, json_name), Ok(false)) {
                    let _ = unlinkat(&dir_fd, lock_name, AtFlags::empty());
                }
                return;
            }
            Err(std::fs::TryLockError::Error(_)) => return,
        }
    }
}

#[cfg(not(unix))]
fn try_remove_unused_lock(lock_path: &Path, json_path: &Path) {
    if let Ok(DraftLockAttempt::Locked(lock)) = try_lock_live_inode(lock_path, false) {
        if !json_path.exists() && matches!(has_sealed_companion(json_path), Ok(false)) {
            LiveDrafts::remove(lock_path);
        }
        drop(lock);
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

/// Result of checking membership continuity during [`LiveDrafts::held_again`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RebindContinuity {
    /// Positive `Ok(true)` continuity confirmed against the current generation.
    Confirmed,
    /// Confirmed left or superseded by a departure.
    Departed,
    /// Store could not be read: defer installing a different replica while preserving the
    /// existing source and original membership generation.
    Deferred,
}

#[derive(Clone)]
enum DraftMembership {
    /// Confirmed held at this exact departure generation.
    Known(Membership),
    /// Membership was not yet read when this handle started; continuity is not proven. May promote
    /// to `Known(0)` only if the store becomes readable with `departures == 0` and `left` unset;
    /// any `departures > 0` or `left` set transitions permanently to `Departed`.
    #[cfg_attr(not(test), allow(dead_code))]
    Unknown,
    /// Confirmed departed, or continuity disproven by a departure while `Unknown`.
    Departed,
}

/// A draft taken by this process ([`LiveDrafts::alone`]).
pub(crate) struct DraftHold(#[allow(dead_code)] Option<std::fs::File>);

/// Another process brings the draft home.
pub(crate) struct HeldElsewhere;

/// The ending of a draft whose words go beside the file ([`Files::place_copies`]).
const ASIDE: &str = crate::LIVE_COPY_ENDING;
/// The ending of those words as a file, while they wait to be sent.
const WORDS: &str = "words";

/// The drafts of one domain on this device.
#[derive(Clone)]
pub(crate) struct LiveDrafts {
    dir: PathBuf,
    store: Arc<LocalStore>,
    membership: Arc<Mutex<DraftMembership>>,
}

/// Outcome of setting aside an exclusively claimed live draft as a conflict copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetAside {
    /// Draft moved atomically to its deterministic `.copy` destination.
    Moved,
    /// Deterministic `.copy` destination already exists: both draft and destination remain
    /// preserved untouched.
    DestinationOccupied,
}

/// Outcome of atomically staging a conflict copy's `.words` file without clobbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordsStaged {
    /// Newly created by this staging call.
    Created,
    /// Already existed on disk with exact matching bytes.
    Reused,
    /// Already existed on disk with differing bytes (or unreadable): preserved untouched.
    Mismatch,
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

    #[cfg(test)]
    pub(crate) fn new_unknown(layout: &Layout, store: &Arc<LocalStore>) -> Self {
        Self {
            dir: dir_of(layout),
            store: Arc::clone(store),
            membership: Arc::new(Mutex::new(DraftMembership::Unknown)),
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

    /// The domain's replica was reopened on this device (`LiveSession::move_to` /
    /// `LiveRegistry::hold`). Requires positive `Ok(true)` continuity before returning
    /// [`RebindContinuity::Confirmed`]:
    /// - `Departed` stays `Departed` permanently (never resurrects departed edits).
    /// - `Unknown` promotes to `Known(0)` only if `departures == 0` and `is_held() == Ok(true)`;
    ///   any `departures > 0` or `is_held() == Ok(false)` transitions permanently to `Departed`;
    ///   read errors stay `Unknown` and return [`RebindContinuity::Deferred`].
    /// - `Known(g)` returns [`RebindContinuity::Confirmed`] only when `is_held() == Ok(true)`;
    ///   `Ok(false)` transitions permanently to `Departed`; read errors keep `Known(g)` intact
    ///   and return [`RebindContinuity::Deferred`] so callers do not install a different replica.
    pub(crate) fn held_again(&mut self) -> RebindContinuity {
        let current_state = {
            self.membership
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        };
        let (next, continuity) = match current_state {
            DraftMembership::Departed => (DraftMembership::Departed, RebindContinuity::Departed),
            DraftMembership::Unknown => match Membership::now(&self.store) {
                Ok(m) if m.departures() == 0 => match m.is_held() {
                    Ok(true) => (DraftMembership::Known(m), RebindContinuity::Confirmed),
                    Ok(false) => (DraftMembership::Departed, RebindContinuity::Departed),
                    Err(_) => (DraftMembership::Unknown, RebindContinuity::Deferred),
                },
                Ok(_) => (DraftMembership::Departed, RebindContinuity::Departed),
                Err(_) => (DraftMembership::Unknown, RebindContinuity::Deferred),
            },
            DraftMembership::Known(previous) => match previous.is_held() {
                Ok(true) => (
                    DraftMembership::Known(previous),
                    RebindContinuity::Confirmed,
                ),
                Ok(false) => (DraftMembership::Departed, RebindContinuity::Departed),
                Err(_) => (DraftMembership::Known(previous), RebindContinuity::Deferred),
            },
        };
        let mut guard = self
            .membership
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = next;
        continuity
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
    /// companion `.lock` file (verified against the live directory entry inode) so no other
    /// session can adopt, overwrite, or unlink this draft while this session is alive.
    pub(crate) fn claim_new_place(&self, entry_id: &str) -> Result<OwnedDraft, FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
        let path = self.new_place(entry_id);
        let lock_path = draft_lock_path(&path);
        for attempt in 0..2 {
            ensure_real_dir(&self.dir).map_err(fail)?;
            match try_lock_live_inode(&lock_path, true) {
                Ok(DraftLockAttempt::Locked(lock)) => return Ok(OwnedDraft { path, lock }),
                Ok(DraftLockAttempt::WouldBlock | DraftLockAttempt::Missing) => {
                    return Err(FilesError::Storage(
                        "live draft: newly generated draft path was locked".into(),
                    ));
                }
                Err(error) if attempt == 0 && error.kind() == std::io::ErrorKind::NotFound => {
                    // A concurrent purge may have removed the empty `live-drafts/` directory
                    // right after `ensure_real_dir`; recreate once and retry.
                }
                Err(error) => return Err(fail(error)),
            }
        }
        Err(FilesError::Storage(
            "live draft: could not create draft lock".into(),
        ))
    }

    /// Attempt to claim exclusive ownership of an existing candidate draft file without blocking,
    /// verifying that the locked fd refers to the live lock file inode. Returns `None` if an
    /// active writer currently holds its lock or if the file disappeared or is not a regular file.
    pub(crate) fn try_claim(&self, path: &Path) -> Option<OwnedDraft> {
        let lock_path = draft_lock_path(path);
        let lock = match try_lock_live_inode(&lock_path, true) {
            Ok(DraftLockAttempt::Locked(lock)) => lock,
            Ok(DraftLockAttempt::WouldBlock | DraftLockAttempt::Missing) => return None,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft could not be locked");
                return None;
            }
        };
        let is_regular = std::fs::symlink_metadata(path)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.file_type().is_file());
        if !is_regular {
            Self::remove(&lock_path);
            drop(lock);
            return None;
        }
        Some(OwnedDraft {
            path: path.to_path_buf(),
            lock,
        })
    }

    fn standalone_sealed_candidates(
        &self,
        entry_id: &str,
        actor: &str,
        plain: &[PathBuf],
    ) -> usize {
        let Ok(items) = std::fs::read_dir(&self.dir) else {
            return 0;
        };
        let entry_hex = format!("{:x}", Sha256::digest(entry_id.as_bytes()));
        let entry_prefix = format!("{entry_hex}-");
        let actor_prefix = format!(
            "{:x}-",
            Sha256::digest(format!("{entry_id}\0{actor}").as_bytes())
        );
        let mut count = 0usize;
        for item in items.flatten() {
            let os_name = item.file_name();
            let Some(name) = os_name.to_str() else {
                continue;
            };
            let Some(plain_name) = strip_sealed_ending(name) else {
                continue;
            };
            let plain_path = Path::new(plain_name);
            let is_json = plain_path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| keeper_paths::names::same_entry_folded(ext, "json"));
            if !is_json {
                continue;
            }
            let matches_entry = plain_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| {
                    stem == entry_hex
                        || stem.starts_with(&entry_prefix)
                        || stem.starts_with(&actor_prefix)
                });
            if !matches_entry {
                continue;
            }
            let already_counted = plain.iter().any(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| keeper_paths::names::same_entry_folded(n, plain_name))
            });
            if !already_counted {
                count += 1;
            }
        }
        count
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

    fn queue_file(&self) -> PathBuf {
        self.dir.with_file_name("files-queue.json")
    }

    fn is_shared(&self) -> bool {
        let state_dir = self
            .dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        crate::local::is_shared_layout(&Layout::under(state_dir), &self.store)
    }

    /// Classify `path` for `domain` (with `current` departures), taking `files-queue.json.lock`
    /// whenever `draft.domain.is_none()` so classification and stale deletion serialize atomically
    /// with concurrent `fence_left()` / `leave()` quarantine marking.
    ///
    /// Returns `Some(draft)` only when `draft` is exclusively owned by `domain` and live
    /// (`belongs_to(current)`). If `draft` is exclusively owned and stale, removes it safely
    /// under `files-queue.json.lock` and returns `None`.
    fn inspect_and_prune_stale(
        &self,
        path: &Path,
        domain: &str,
        current: i64,
        is_copy: bool,
        draft: LiveDraft,
    ) -> Option<LiveDraft> {
        if draft.ambiguous_owner {
            return None;
        }
        if let Some(d) = draft.domain.as_deref() {
            if d != domain {
                return None;
            }
            if draft.is_stale(current) {
                self.try_remove_stale_under_queue_lock(path, domain, current, is_copy);
                return None;
            }
            return draft.belongs_to(current).then_some(draft);
        }
        // Unstamped draft (`domain: None`): acquire `files-queue.json.lock`, re-read fresh from
        // disk, and evaluate ownership + staleness atomically against concurrent departure fencing.
        let _lock = crate::queue::lock_queue_file(&self.queue_file()).ok()?;
        let fresh = read(path)?;
        let is_shared = fresh.domain.is_none() && self.is_shared();
        if !self.draft_owned_by_us(&fresh, domain, is_shared) {
            return None;
        }
        if fresh.is_stale(current) {
            self.clear_stale(path, &fresh, is_copy);
            return None;
        }
        fresh.belongs_to(current).then_some(fresh)
    }

    /// Revalidate ownership and staleness of `path` while holding `files-queue.json.lock` before
    /// deleting it, strictly keeping `files-queue.json.lock` outside per-draft `.json.lock`.
    fn try_remove_stale_under_queue_lock(
        &self,
        path: &Path,
        domain: &str,
        current: i64,
        is_copy: bool,
    ) {
        let Ok(_lock) = crate::queue::lock_queue_file(&self.queue_file()) else {
            return;
        };
        let Some(fresh) = read(path) else {
            return;
        };
        let is_shared = fresh.domain.is_none() && self.is_shared();
        if !self.draft_owned_by_us(&fresh, domain, is_shared) || !fresh.is_stale(current) {
            return;
        }
        self.clear_stale(path, &fresh, is_copy);
    }

    /// Take the draft at `path`, of an earlier membership, out of the way of this one: laid by when
    /// it holds something unsent, and else deleted. One that could not be laid by stays.
    fn clear_stale(&self, path: &Path, draft: &LiveDraft, is_copy: bool) {
        if is_copy || draft.holds_unsent() {
            if let Err(error) = self.lay_by(path) {
                tracing::warn!(%error, "files: a draft from before a departure was not laid by");
                return;
            }
        } else {
            Self::remove(path);
        }
        if !is_copy {
            try_remove_unused_lock(&draft_lock_path(path), path);
        }
    }

    fn lay_by(&self, path: &Path) -> Result<(), FilesError> {
        self.store.clear_ended_whole()?;
        let state = self.dir.parent().unwrap_or(Path::new(""));
        let _ = LaidBy::of_store(&Layout::under(state), &self.store).take_draft(path)?;
        Ok(())
    }

    fn draft_owned_by_us(&self, draft: &LiveDraft, domain: &str, is_shared: bool) -> bool {
        if draft.ambiguous_owner {
            return false;
        }
        match draft.domain.as_deref() {
            Some(d) => d == domain,
            None => {
                let Some(state_dir) = self.dir.parent() else {
                    return !is_shared;
                };
                crate::local::classify_unstamped(
                    state_dir,
                    &self.store,
                    is_shared,
                    None,
                    &draft.entry_id,
                    None,
                ) == crate::local::LegacyOwnership::Mine
            }
        }
    }

    /// Claim and read every unlocked draft of `actor` for `entry_id` belonging to this domain and
    /// current membership generation, newest first. Active drafts locked by another live session
    /// are skipped untouched; stale drafts of this domain from departed generations are purged;
    /// unreadable, symlinked, or sealed drafts are left untouched byte-for-byte and counted in
    /// [`ClaimedDrafts::unreadable`].
    pub(crate) fn of_actor_claimed(&self, entry_id: &str, actor: &str) -> ClaimedDrafts {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return ClaimedDrafts::default();
        };
        match check_parent(&self.dir) {
            Ok(false) => return ClaimedDrafts::default(),
            Ok(true) => {}
            Err(error) => {
                tracing::warn!(%error, "files: live drafts folder could not be opened");
                return ClaimedDrafts {
                    drafts: Vec::new(),
                    unreadable: 1,
                };
            }
        }
        let domain = membership.domain();
        let current = membership.departures();
        let candidates = self.candidates(entry_id, actor);
        let mut unreadable = self.standalone_sealed_candidates(entry_id, actor, &candidates);
        if candidates.is_empty() {
            return ClaimedDrafts {
                drafts: Vec::new(),
                unreadable,
            };
        }
        // Inspect candidates before creating any `.json.lock` so damaged, symlinked, or sealed
        // files stay completely untouched on disk without orphan locks.
        let mut readable_paths = Vec::with_capacity(candidates.len());
        let mut has_unstamped = false;
        for path in candidates {
            match read_state(&path) {
                DraftRead::Absent => {}
                DraftRead::Unreadable => unreadable += 1,
                DraftRead::Open(draft) => {
                    if draft.domain.is_none() && !draft.ambiguous_owner {
                        has_unstamped = true;
                    }
                    readable_paths.push(path);
                }
            }
        }
        if readable_paths.is_empty() {
            return ClaimedDrafts {
                drafts: Vec::new(),
                unreadable,
            };
        }
        // Acquire `files-queue.json.lock` ONCE up front whenever any candidate is unstamped so
        // lock order stays strictly `files-queue.json.lock -> per-draft .json.lock` across ALL
        // candidates (never acquiring `files-queue.json.lock` while holding an earlier draft lock).
        let _queue_lock = if has_unstamped {
            let Ok(lock) = crate::queue::lock_queue_file(&self.queue_file()) else {
                return ClaimedDrafts {
                    drafts: Vec::new(),
                    unreadable,
                };
            };
            Some(lock)
        } else {
            None
        };
        let mut shared: Option<bool> = None;
        let mut found: Vec<(OwnedDraft, LiveDraft)> = Vec::new();
        for path in readable_paths {
            let Some(owned) = self.try_claim(&path) else {
                continue;
            };
            let draft = match read_state(owned.path()) {
                DraftRead::Open(draft) => *draft,
                DraftRead::Unreadable => {
                    unreadable += 1;
                    owned.release_lock_only();
                    continue;
                }
                DraftRead::Absent => {
                    owned.release_lock_only();
                    continue;
                }
            };
            if draft.domain.is_none() && _queue_lock.is_none() {
                // Never acquire `files-queue.json.lock` while earlier `OwnedDraft` locks may
                // already be held.
                continue;
            }
            let is_shared = if draft.domain.is_none() {
                *shared.get_or_insert_with(|| self.is_shared())
            } else {
                false
            };
            if !self.draft_owned_by_us(&draft, domain, is_shared) {
                continue;
            }
            if draft.is_stale(current) {
                // The next purge takes it out of the way.
                owned.release_lock_only();
                continue;
            }
            if draft.entry_id == entry_id && draft.actor == actor && draft.belongs_to(current) {
                found.push((owned, draft));
            }
        }
        if found.len() > 1 {
            found.sort_by_key(|(owned, _)| std::cmp::Reverse(crate::put::mtime_ms(owned.path())));
        }
        ClaimedDrafts {
            drafts: found,
            unreadable,
        }
    }

    /// Non-locking check whether any recoverable draft of `(entry_id, actor)` exists on disk
    /// (including one actively locked by another live session).
    pub(crate) fn has_actor_draft(&self, entry_id: &str, actor: &str) -> bool {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return false;
        };
        let domain = membership.domain();
        let current = membership.departures();
        self.candidates(entry_id, actor).into_iter().any(|path| {
            let Some(draft) = read(&path) else {
                return false;
            };
            if draft.ambiguous_owner {
                return false;
            }
            let draft = if draft.domain.is_none() {
                let Ok(_lock) = crate::queue::lock_queue_file(&self.queue_file()) else {
                    return false;
                };
                let Some(fresh) = read(&path) else {
                    return false;
                };
                let is_shared = fresh.domain.is_none() && self.is_shared();
                if !self.draft_owned_by_us(&fresh, domain, is_shared) {
                    return false;
                }
                fresh
            } else {
                if !self.draft_owned_by_us(&draft, domain, false) {
                    return false;
                }
                draft
            };
            draft.entry_id == entry_id && draft.actor == actor && draft.belongs_to(current)
        })
    }

    /// Set aside an exclusively claimed draft (`owned`) as a conflict copy and remove its lock.
    /// Serializes with copy normalization/pruning under `files-queue.json.lock` and uses atomic
    /// no-clobber publication so an existing destination (such as a quarantined `.copy`) is never
    /// overwritten. Returns [`SetAside::DestinationOccupied`] when the deterministic destination
    /// already exists, preserving both files untouched so callers can continue settling unrelated
    /// drafts.
    pub(crate) fn set_aside_owned(
        &self,
        owned: OwnedDraft,
        draft: &LiveDraft,
    ) -> Result<SetAside, FilesError> {
        let _queue_lock = crate::queue::lock_queue_file(&self.queue_file())?;
        if matches!(self.resolve_membership(), DraftMembership::Departed) {
            return Err(FilesError::Storage(
                "live draft: the domain was left".to_owned(),
            ));
        }
        let aside = self.copy_path_for(draft);
        if !Self::rename_no_replace(owned.path(), &aside)? {
            return Ok(SetAside::DestinationOccupied);
        }
        crate::local::sync_dir(&self.dir)?;
        Self::remove(&draft_lock_path(owned.path()));
        drop(owned.lock);
        Ok(SetAside::Moved)
    }

    /// Destination path for a set-aside conflict copy of `draft`.
    fn copy_path_for(&self, draft: &LiveDraft) -> PathBuf {
        self.dir.join(copy_id(draft)).with_extension(ASIDE)
    }

    /// Atomically move `from` to `to` without ever overwriting an existing destination.
    /// Uses kernel `RENAME_NOREPLACE` (`crate::put::rename_no_clobber`), falling back only to
    /// atomic `hard_link` + `unlink` where `RENAME_NOREPLACE` is unsupported, and failing closed
    /// when neither atomic primitive is available (never check-then-rename). Returns `Ok(true)` if
    /// moved (or already at `to`), or `Ok(false)` if `to` already exists (leaving both files
    /// untouched).
    fn rename_no_replace(from: &Path, to: &Path) -> Result<bool, FilesError> {
        if from == to {
            return Ok(true);
        }
        let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
        match crate::put::rename_no_clobber(from, to) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                // Atomic fallback where `RENAME_NOREPLACE` is unsupported: hard_link refuses an
                // existing target atomically in the kernel; any unsupported error fails closed.
                match std::fs::hard_link(from, to) {
                    Ok(()) => {
                        match std::fs::remove_file(from) {
                            Ok(()) => {}
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                            Err(err) => return Err(fail(err)),
                        }
                        Ok(true)
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
                    Err(err) => Err(fail(err)),
                }
            }
            Err(error) => Err(fail(error)),
        }
    }

    /// The words of `draft`, which lies at `path`, go beside the file. Decided for good: from here
    /// on it is no draft that anybody merges, and it lies under the id of its copy. Never
    /// overwrites an existing destination file (such as a quarantined `.copy`).
    #[cfg(test)]
    pub(crate) fn set_aside_path(
        &self,
        path: &Path,
        draft: &LiveDraft,
    ) -> Result<PathBuf, FilesError> {
        let aside = self.copy_path_for(draft);
        if !Self::rename_no_replace(path, &aside)? {
            return Err(FilesError::Storage(
                "live draft: conflict copy destination already exists".to_owned(),
            ));
        }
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

    /// Lock-free index of the drafts under `layout`, for whoever only looks without opening the
    /// store or taking a lock. [`LiveDrafts::has_entry_in`] finds an entry's drafts in it across
    /// session-unique `<entry_hex>-<ulid>.json`, legacy `<entry_hex>.json`, and legacy
    /// actor-hashed `<actor_hex>-<n>.json` filenames.
    pub(crate) fn draft_names_in(layout: &Layout) -> Result<DraftIndex, FilesError> {
        #[derive(Deserialize)]
        struct EntryIdOnly {
            entry_id: String,
        }
        let failed = |error: std::io::Error| FilesError::storage("live drafts", &error);
        let dir = dir_of(layout);
        let found = match std::fs::read_dir(&dir) {
            Ok(found) => found,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(DraftIndex::default());
            }
            Err(error) => return Err(failed(error)),
        };
        let mut names = HashSet::new();
        let mut entry_ids = HashSet::new();
        for item in found {
            let item = item.map_err(failed)?;
            let file_name = item.file_name();
            let path = item.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                if let Ok(bytes) = std::fs::read(&path) {
                    if let Ok(parsed) = serde_json::from_slice::<EntryIdOnly>(&bytes) {
                        entry_ids.insert(parsed.entry_id);
                    }
                }
            }
            names.insert(file_name);
        }
        Ok(DraftIndex { names, entry_ids })
    }

    /// Whether `index` contains any `.json` draft file belonging to `entry_id` (session-unique
    /// `<entry_hex>-<ulid>.json`, legacy `<entry_hex>.json`, or legacy `<actor_hex>-<n>.json`).
    pub(crate) fn has_entry_in(index: &DraftIndex, entry_id: &str) -> bool {
        if index.names.is_empty() {
            return false;
        }
        if index.entry_ids.contains(entry_id) {
            return true;
        }
        let entry_hex = format!("{:x}", Sha256::digest(entry_id.as_bytes()));
        let prefix = format!("{entry_hex}-");
        index.names.iter().any(|name| {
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
        let start = Instant::now();
        loop {
            match try_lock_live_inode(&path, true) {
                Ok(DraftLockAttempt::Locked(file)) => return Ok(DraftHold(file)),
                Ok(DraftLockAttempt::WouldBlock) if start.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(DraftLockAttempt::WouldBlock) => return Err(HeldElsewhere),
                Ok(DraftLockAttempt::Missing) => return Ok(DraftHold(None)),
                Err(error) => {
                    tracing::warn!(%error, "files: a live draft could not be locked");
                    return Ok(DraftHold(None));
                }
            }
        }
    }

    /// The drafts that no pass of `actor`'s brings home: those that do not read, and those of
    /// another person. One of another domain is for that domain to judge.
    fn never_sent(&self, actor: &str) -> Vec<PathBuf> {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return Vec::new();
        };
        let mut left = self.with_ending("json");
        left.retain(|path| match read_state(path) {
            DraftRead::Absent => false,
            DraftRead::Unreadable => true,
            DraftRead::Open(draft) => {
                let is_ours = draft.domain.as_deref() == Some(membership.domain());
                draft.ambiguous_owner
                    || (is_ours
                        && (draft.actor != actor || !draft.belongs_to(membership.departures())))
            }
        });
        left
    }

    pub(crate) fn all(&self) -> Vec<LiveDraft> {
        self.all_with_hook(|_| {})
    }

    fn all_with_hook(&self, mut after_read: impl FnMut(&Path)) -> Vec<LiveDraft> {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return Vec::new();
        };
        let domain = membership.domain();
        let current = membership.departures();
        self.with_ending("json")
            .into_iter()
            .filter_map(|path| {
                let draft = read(&path)?;
                after_read(&path);
                self.inspect_and_prune_stale(&path, domain, current, false, draft)
            })
            .collect()
    }

    /// Purge drafts and conflict copies belonging to this domain from earlier departure
    /// generations, orphan unlocked `.json.lock` files, plus orphaned `.words` files that belong
    /// to neither a `.copy` nor any queued put. Serializes destructive classification and removal
    /// under `files-queue.json.lock` against concurrent departure fencing so newly quarantined
    /// `ambiguous_owner` drafts and `.copy` files are never deleted.
    pub(crate) fn purge_stale(&self, queue: &crate::queue::Queue) {
        self.purge_stale_with_hook(queue, || {});
    }

    fn purge_stale_with_hook(&self, queue: &crate::queue::Queue, before_queue_lock: impl FnOnce()) {
        let DraftMembership::Known(_) = self.resolve_membership() else {
            return;
        };
        // Fast path: nothing under `live-drafts/` to inspect or purge.
        let has_any = std::fs::read_dir(&self.dir)
            .ok()
            .and_then(|mut read| read.next())
            .is_some();
        if !has_any {
            return;
        }
        before_queue_lock();
        let Ok(_lock) = crate::queue::lock_queue_file(&self.queue_file()) else {
            return;
        };
        self.purge_stale_locked(queue);
    }

    /// Like [`Self::purge_stale`], when the caller already holds `files-queue.json.lock`.
    pub(crate) fn purge_stale_locked(&self, queue: &crate::queue::Queue) {
        let DraftMembership::Known(membership) = self.resolve_membership() else {
            return;
        };
        let domain = membership.domain();
        let current = membership.departures();
        let mut shared: Option<bool> = None;
        let mut is_ours_and_stale = |draft: &LiveDraft| {
            if !draft.is_stale(current) {
                return false;
            }
            let is_shared = if draft.domain.is_none() {
                *shared.get_or_insert_with(|| self.is_shared())
            } else {
                false
            };
            self.draft_owned_by_us(draft, domain, is_shared)
        };
        for (ending, is_copy) in [("json", false), (ASIDE, true)] {
            for path in self.with_ending(ending) {
                if let Some(draft) = read(&path).filter(|draft| is_ours_and_stale(draft)) {
                    self.clear_stale(&path, &draft, is_copy);
                }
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
            let state = self.dir.parent().unwrap_or(Path::new(""));
            let layout = Layout::under(state);
            let laid_by = LaidBy::of_store(&layout, &self.store);
            match queue.load_raw() {
                Ok(entries) => {
                    let queued_paths: std::collections::HashSet<PathBuf> = entries
                        .into_iter()
                        .filter_map(|pending| match pending.body {
                            Some(PendingBody::Source(path)) => {
                                Some(crate::local::laid_by::abs_or_self(&path))
                            }
                            _ => None,
                        })
                        .collect();
                    for path in words {
                        let abs = crate::local::laid_by::abs_or_self(&path);
                        if !path.with_extension(ASIDE).exists()
                            && !queued_paths.contains(&abs)
                            && !laid_by.holds_words(&path)
                        {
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
    ///
    /// If `owned.path()` has become unreadable on disk (damaged bytes, symlink, or a `.kseal`
    /// companion), preserves that file byte-for-byte untouched, allocates a fresh draft path
    /// beside it, writes the new draft there, and updates `owned` to point at the new path.
    pub(crate) fn save(
        &self,
        owned: &mut OwnedDraft,
        draft: &LiveDraft,
    ) -> Result<SavedDraft, FilesError> {
        let mut stamped = draft.clone();
        stamped.domain = Some(self.store.domain().to_owned());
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
        match read_state(owned.path()) {
            DraftRead::Absent | DraftRead::Open(_) => {
                write_whole(&self.dir, owned.path(), &bytes)?;
            }
            DraftRead::Unreadable => {
                tracing::warn!(
                    "files: preserving unreadable live draft untouched and saving beside it"
                );
                let next = self.claim_new_place(&draft.entry_id)?;
                if let Err(error) = write_whole(&self.dir, next.path(), &bytes) {
                    next.remove();
                    return Err(error);
                }
                let preserved = std::mem::replace(owned, next);
                preserved.release_lock_only();
            }
        }
        if let Some(membership) = &known {
            if matches!(membership.is_held(), Ok(false)) {
                // Whoever laid the domain's drafts by may have been here before this one was written.
                if draft.holds_unsent() {
                    if let Err(error) = crate::queue::lock_queue_file(&self.queue_file())
                        .and_then(|_lock| self.lay_by(owned.path()))
                    {
                        tracing::warn!(%error, "files: a draft of a left domain was not laid by");
                    }
                } else {
                    owned.remove_file_only();
                }
                self.mark_departed();
                return Err(FilesError::Storage(
                    "live draft: the domain was left".into(),
                ));
            }
        }
        Ok(outcome)
    }

    /// Atomically stage conflict-copy `.words` bytes without clobbering an existing file.
    /// Creates `path` via atomic no-clobber publication when absent, reuses `path` ONLY when its
    /// existing bytes match `bytes` exactly, and returns [`WordsStaged::Mismatch`] (leaving
    /// `path` untouched) if `path` holds differing bytes or cannot be read.
    fn write_words(&self, path: &Path, bytes: &[u8]) -> Result<WordsStaged, FilesError> {
        use std::io::Write as _;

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
        let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
        let staging = path.with_added_extension(format!("{}.tmp", ulid::Ulid::new()));
        let write_staging = || -> Result<(), FilesError> {
            ensure_real_dir(&self.dir).map_err(fail)?;
            let mut file = match open_staging_file(&staging) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    ensure_real_dir(&self.dir).map_err(fail)?;
                    open_staging_file(&staging).map_err(fail)?
                }
                Err(error) => return Err(fail(error)),
            };
            file.write_all(bytes).map_err(fail)?;
            file.sync_all().map_err(fail)
        };
        if let Err(error) = write_staging() {
            let _ = std::fs::remove_file(&staging);
            return Err(error);
        }
        let published = match Self::rename_no_replace(&staging, path) {
            Ok(published) => published,
            Err(error) => {
                let _ = std::fs::remove_file(&staging);
                return Err(error);
            }
        };
        if !published {
            let _ = std::fs::remove_file(&staging);
            return match std::fs::read(path) {
                Ok(existing) if existing == bytes => Ok(WordsStaged::Reused),
                _ => Ok(WordsStaged::Mismatch),
            };
        }
        crate::local::sync_dir(&self.dir)?;
        if matches!(membership.is_held(), Ok(false)) {
            if std::fs::read(path).ok().as_deref() == Some(bytes) {
                Self::remove(path);
            }
            self.mark_departed();
            return Err(FilesError::Storage(
                "live draft: the domain was left".into(),
            ));
        }
        Ok(WordsStaged::Created)
    }

    pub(crate) fn remove(path: &Path) {
        #[cfg(unix)]
        {
            use keeper_ports::sealed::{open_folder, LinkedFolder};
            use rustix::fs::{unlinkat, AtFlags};
            use rustix::io::Errno;

            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                return;
            };
            match open_folder(dir, LinkedFolder::Refused) {
                Ok(Some(dir_fd)) => match unlinkat(&dir_fd, name, AtFlags::empty()) {
                    Ok(()) | Err(Errno::NOENT) => {}
                    Err(error) => {
                        tracing::warn!(%error, "files: a delivered live draft could not be removed");
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "files: live drafts folder could not be opened for removal");
                }
            }
        }
        #[cfg(not(unix))]
        {
            if let Some(dir) = path.parent() {
                if !matches!(check_parent(dir), Ok(true)) {
                    return;
                }
            }
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    tracing::warn!(%error, "files: a delivered live draft could not be removed");
                }
                _ => {}
            }
        }
    }
}

#[cfg(any(not(unix), test))]
fn append_ending(path: &Path, ending: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(ending);
    PathBuf::from(os)
}

fn strip_sealed_ending(name: &str) -> Option<&str> {
    let (at, _) = name.rmatch_indices('.').next()?;
    let (stem, end) = name.split_at(at);
    keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING).then_some(stem)
}

fn is_sealed_entry(name: &str) -> bool {
    strip_sealed_ending(name).is_some()
}

fn is_sealed_companion(entry_name: &str, plain_name: &str) -> bool {
    strip_sealed_ending(entry_name)
        .is_some_and(|stem| keeper_paths::names::same_entry_folded(stem, plain_name))
}

#[cfg(unix)]
fn check_parent(parent: &Path) -> std::io::Result<bool> {
    use keeper_ports::sealed::{open_folder, LinkedFolder};
    open_folder(parent, LinkedFolder::Refused).map(|fd| fd.is_some())
}

#[cfg(not(unix))]
fn check_parent(parent: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(parent) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "live drafts folder is a symbolic link",
        )),
        Ok(meta) if meta.is_dir() => {
            let _ = std::fs::read_dir(parent)?;
            Ok(true)
        }
        Ok(_) => Err(std::io::Error::other(
            "live drafts folder is not a directory",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut cur = parent.parent();
            while let Some(path) = cur {
                match std::fs::symlink_metadata(path) {
                    Ok(meta) if meta.file_type().is_symlink() => match std::fs::metadata(path) {
                        Ok(target) if target.is_dir() => {
                            let _ = std::fs::read_dir(path)?;
                            return Ok(false);
                        }
                        Ok(_) => {
                            return Err(std::io::Error::other(
                                "live drafts ancestor is not a directory",
                            ));
                        }
                        Err(_) => {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                "live drafts ancestor is a broken symbolic link",
                            ));
                        }
                    },
                    Ok(meta) if meta.is_dir() => {
                        let _ = std::fs::read_dir(path)?;
                        return Ok(false);
                    }
                    Ok(_) => {
                        return Err(std::io::Error::other(
                            "live drafts ancestor is not a directory",
                        ));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        cur = path.parent();
                    }
                    Err(err) => return Err(err),
                }
            }
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn ensure_real_dir(dir: &Path) -> std::io::Result<()> {
    use keeper_ports::sealed::{make_folder, LinkedFolder};
    make_folder(dir, LinkedFolder::Refused).map(|_| ())
}

#[cfg(not(unix))]
fn ensure_real_dir(dir: &Path) -> std::io::Result<()> {
    if !check_parent(dir)? {
        std::fs::create_dir_all(dir)?;
        let _ = check_parent(dir)?;
    }
    Ok(())
}

fn open_staging_file(staging: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
    }
    opts.open(staging)
}

#[cfg(not(unix))]
fn open_readonly_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).open(path)
}

#[cfg(unix)]
fn has_sealed_companion_in(
    dir_fd: &std::os::fd::OwnedFd,
    plain_name: &std::ffi::OsStr,
) -> std::io::Result<bool> {
    use rustix::fs::{statat, AtFlags, Dir};
    use rustix::io::Errno;

    let mut sealed = plain_name.to_os_string();
    sealed.push(keeper_ports::sealed::SEALED_ENDING);
    match statat(dir_fd, sealed.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Ok(true),
        Err(Errno::NOENT) => {}
        Err(errno) => return Err(std::io::Error::from(errno)),
    }
    let Some(plain_str) = plain_name.to_str() else {
        return Ok(false);
    };
    for entry in Dir::read_from(dir_fd)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_ok_and(|name| is_sealed_companion(name, plain_str))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(unix))]
fn has_sealed_companion(path: &Path) -> std::io::Result<bool> {
    let sealed = append_ending(path, keeper_ports::sealed::SEALED_ENDING);
    match std::fs::symlink_metadata(&sealed) {
        Ok(_) => return Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let (Some(parent), Some(plain_name)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return Ok(false);
    };
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| is_sealed_companion(name, plain_name))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `bytes` at `path` in `dir`, whole or not at all, and on the disk when this returns.
/// On Unix, holds one verified directory descriptor (`O_NOFOLLOW | O_DIRECTORY`) across
/// pre-publish verification, `openat(CREATE | EXCL | NOFOLLOW)`, `renameat`, and `sync_all`.
#[cfg(unix)]
fn write_whole(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), FilesError> {
    use std::io::Write as _;

    use keeper_ports::sealed::{make_folder, LinkedFolder};
    use rustix::fs::{openat, renameat, statat, unlinkat, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
    let fail_errno = |errno: Errno| fail(std::io::Error::from(errno));
    let Some(target_name) = path.file_name() else {
        return Err(FilesError::Storage(
            "live draft: target has no file name".to_owned(),
        ));
    };
    // Unique per write so concurrent or interrupted writers never collide on one `.tmp` pathname.
    let staging = path.with_added_extension(format!("{}.tmp", ulid::Ulid::new()));
    let Some(staging_name) = staging.file_name() else {
        return Err(FilesError::Storage(
            "live draft: staging path has no file name".to_owned(),
        ));
    };
    let mut dir_fd = make_folder(dir, LinkedFolder::Refused).map_err(fail)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::RUSR | Mode::WUSR;
    let file_fd = match openat(&dir_fd, staging_name, flags, mode) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => {
            dir_fd = make_folder(dir, LinkedFolder::Refused).map_err(fail)?;
            openat(&dir_fd, staging_name, flags, mode).map_err(fail_errno)?
        }
        Err(errno) => return Err(fail_errno(errno)),
    };
    let mut file = std::fs::File::from(file_fd);
    let write_res = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(fail);
    if let Err(error) = write_res {
        let _ = unlinkat(&dir_fd, staging_name, AtFlags::empty());
        return Err(error);
    }
    drop(file);
    let target_safe = match has_sealed_companion_in(&dir_fd, target_name) {
        Ok(true) => Err(FilesError::Storage(
            "live draft: a sealed companion stands here".to_owned(),
        )),
        Err(error) => Err(fail(error)),
        Ok(false) => match statat(&dir_fd, target_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile => Err(
                FilesError::Storage("live draft: target is not a regular file".to_owned()),
            ),
            Ok(_) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(fail_errno(errno)),
        },
    };
    if let Err(error) = target_safe {
        let _ = unlinkat(&dir_fd, staging_name, AtFlags::empty());
        return Err(error);
    }
    if let Err(errno) = renameat(&dir_fd, staging_name, &dir_fd, target_name) {
        let _ = unlinkat(&dir_fd, staging_name, AtFlags::empty());
        return Err(fail_errno(errno));
    }
    std::fs::File::from(dir_fd).sync_all().map_err(fail)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_whole(dir: &Path, path: &Path, bytes: &[u8]) -> Result<(), FilesError> {
    use std::io::Write as _;
    let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
    if has_sealed_companion(path).map_err(fail)? {
        return Err(FilesError::Storage(
            "live draft: a sealed companion stands here".to_owned(),
        ));
    }
    // Unique per write so concurrent or interrupted writers never collide on one `.tmp` pathname.
    let staging = path.with_added_extension(format!("{}.tmp", ulid::Ulid::new()));
    let write_staging = || -> Result<(), FilesError> {
        ensure_real_dir(dir).map_err(fail)?;
        let mut file = match open_staging_file(&staging) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ensure_real_dir(dir).map_err(fail)?;
                open_staging_file(&staging).map_err(fail)?
            }
            Err(error) => return Err(fail(error)),
        };
        file.write_all(bytes).map_err(fail)?;
        file.sync_all().map_err(fail)?;
        Ok(())
    };
    if let Err(error) = write_staging() {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&staging, path) {
        let _ = std::fs::remove_file(&staging);
        return Err(fail(error));
    }
    Ok(())
}

/// Inspect one draft file on disk, distinguishing absent from unreadable,
/// symlinked, or sealed files so damaged drafts are never overwritten.
pub(crate) fn read_state(path: &Path) -> DraftRead {
    use std::io::Read as _;

    let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) else {
        return DraftRead::Unreadable;
    };
    #[cfg(unix)]
    let mut file = {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        use rustix::fs::{fstat, openat, statat, AtFlags, FileType, Mode, OFlags};
        use rustix::io::Errno;

        let dir_fd = match open_folder(parent, LinkedFolder::Refused) {
            Ok(Some(fd)) => fd,
            Ok(None) => return DraftRead::Absent,
            Err(error) => {
                tracing::warn!(%error, "files: live drafts folder could not be opened");
                return DraftRead::Unreadable;
            }
        };
        match has_sealed_companion_in(&dir_fd, file_name) {
            Ok(true) => {
                tracing::warn!("files: a sealed live draft stands on this device");
                return DraftRead::Unreadable;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, "files: a live draft folder could not be checked");
                return DraftRead::Unreadable;
            }
        }
        let lstat = match statat(&dir_fd, file_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => return DraftRead::Absent,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft could not be inspected");
                return DraftRead::Unreadable;
            }
        };
        if FileType::from_raw_mode(lstat.st_mode) != FileType::RegularFile {
            tracing::warn!("files: a live draft is not a regular file; it stays on this device");
            return DraftRead::Unreadable;
        }
        let fd = match openat(
            &dir_fd,
            file_name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return DraftRead::Absent,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft could not be read");
                return DraftRead::Unreadable;
            }
        };
        let fst = match fstat(&fd) {
            Ok(st) => st,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft metadata could not be read");
                return DraftRead::Unreadable;
            }
        };
        if FileType::from_raw_mode(fst.st_mode) != FileType::RegularFile
            || fst.st_dev != lstat.st_dev
            || fst.st_ino != lstat.st_ino
        {
            tracing::warn!("files: a live draft changed while opening; it stays on this device");
            return DraftRead::Unreadable;
        }
        std::fs::File::from(fd)
    };
    #[cfg(not(unix))]
    let mut file = {
        let _ = file_name;
        match check_parent(parent) {
            Ok(false) => return DraftRead::Absent,
            Ok(true) => {}
            Err(error) => {
                tracing::warn!(%error, "files: live drafts folder could not be opened");
                return DraftRead::Unreadable;
            }
        }
        match has_sealed_companion(path) {
            Ok(true) => {
                tracing::warn!("files: a sealed live draft stands on this device");
                return DraftRead::Unreadable;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, "files: a live draft folder could not be checked");
                return DraftRead::Unreadable;
            }
        }
        let lmeta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return DraftRead::Absent,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft could not be inspected");
                return DraftRead::Unreadable;
            }
        };
        if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
            tracing::warn!("files: a live draft is not a regular file; it stays on this device");
            return DraftRead::Unreadable;
        }
        let file = match open_readonly_nofollow(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return DraftRead::Absent,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft could not be read");
                return DraftRead::Unreadable;
            }
        };
        let fmeta = match file.metadata() {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(%error, "files: a live draft metadata could not be read");
                return DraftRead::Unreadable;
            }
        };
        if !fmeta.file_type().is_file() {
            tracing::warn!("files: a live draft is not a regular file; it stays on this device");
            return DraftRead::Unreadable;
        }
        file
    };
    let mut bytes = Vec::new();
    if let Err(error) = file.read_to_end(&mut bytes) {
        tracing::warn!(%error, "files: a live draft could not be read");
        return DraftRead::Unreadable;
    }
    match serde_json::from_slice::<LiveDraft>(&bytes) {
        Ok(draft) => DraftRead::Open(Box::new(draft)),
        Err(_) => {
            // Never serde's own words: they may quote the page.
            tracing::warn!("files: a live draft is not readable; it stays on this device");
            DraftRead::Unreadable
        }
    }
}

fn read(path: &Path) -> Option<LiveDraft> {
    match read_state(path) {
        DraftRead::Open(draft) => Some(*draft),
        DraftRead::Absent | DraftRead::Unreadable => None,
    }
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
                || item.file_name().to_str().is_some_and(is_sealed_entry)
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

/// Compute every `.copy` path (both colliding sources and occupied deterministic destinations)
/// that participates in a destination collision across `drafts`. Independent of `read_dir` order.
fn collided_copy_paths(drafts: &LiveDrafts) -> std::collections::HashSet<PathBuf> {
    let raw = drafts.with_ending(ASIDE);
    let existing: std::collections::HashSet<&Path> = raw.iter().map(PathBuf::as_path).collect();
    let mut by_dest: std::collections::HashMap<PathBuf, Vec<PathBuf>> =
        std::collections::HashMap::new();
    for path in &raw {
        let Some(draft) = read(path) else {
            continue;
        };
        let dest = drafts.copy_path_for(&draft);
        if *path != dest {
            by_dest.entry(dest).or_default().push(path.clone());
        }
    }
    let mut collided = std::collections::HashSet::new();
    for (dest, sources) in by_dest {
        let occupied = existing.contains(dest.as_path())
            || !matches!(
                std::fs::symlink_metadata(&dest),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            );
        if occupied || sources.len() > 1 {
            collided.insert(dest);
            collided.extend(sources);
        }
    }
    collided
}

/// Whether `copy_path`'s companion `.words` file is absent or matches `draft.text` byte-for-byte.
/// Fails closed on any non-`NotFound` read error or content mismatch.
fn words_match_draft(copy_path: &Path, draft: &LiveDraft) -> bool {
    let words_path = copy_path.with_extension(WORDS);
    match std::fs::read(&words_path) {
        Ok(bytes) => bytes == draft.text.as_bytes(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn names_of(paths: &[PathBuf]) -> HashSet<OsString> {
    let names = paths.iter().filter_map(|path| path.file_name());
    names.map(OsString::from).collect()
}

struct AsideSnapshot {
    path: PathBuf,
    original_entry_id: String,
    size: u64,
    content_id: String,
}

struct StagedCopy {
    path: PathBuf,
    copy: Pending,
    original_entry_id: String,
    words_path: PathBuf,
    staged_bytes: Vec<u8>,
    created_words: bool,
}

impl Files {
    /// Put the words that were set aside beside their files, as the conflict copies of this person:
    /// each once, however often this is begun. The words lie under the copy's own id, and go only
    /// when the drive has it: not because its request was dropped, moved or refused. Answers how
    /// many wait outside the queue, for a file this device does not know yet, a folder whose files
    /// stay here, or a disk. Takes the queue's lock.
    pub(crate) fn place_copies(&self) -> Result<usize, FilesError> {
        self.place_copies_with_hooks(|_| {}, || {})
    }

    /// These copies stay where they are ([`crate::LayoutLocks::left_alone`]), and no others.
    fn leaves_alone(&self, copies: &[PathBuf]) {
        self.left_alone().copies = names_of(copies);
    }

    /// [`Self::leaves_alone`], of the drafts themselves.
    pub(crate) fn leaves_drafts_alone(&self, drafts: &LiveDrafts) {
        let left = drafts.never_sent(&self.source.actor);
        self.left_alone().drafts = names_of(&left);
    }

    fn left_alone(&self) -> std::sync::MutexGuard<'_, crate::LeftAlone> {
        let left = self.locks.left_alone.lock();
        left.unwrap_or_else(PoisonError::into_inner)
    }

    fn place_copies_with_hooks(
        &self,
        mut before_phase1_remove: impl FnMut(&Path),
        before_phase2: impl FnOnce(),
    ) -> Result<usize, FilesError> {
        let drafts = LiveDrafts::of(self);
        let domain = self.membership.domain();
        let current = self.membership.departures();
        let raw_aside = drafts.with_ending(ASIDE);
        if raw_aside.is_empty() {
            self.leaves_alone(&[]);
            return Ok(0);
        }
        // Pre-scan all `.copy` files before normalizing or publishing anything so EVERY colliding
        // source AND occupied deterministic destination is excluded regardless of directory order.
        let mut collided = collided_copy_paths(&drafts);
        let mut aside: Vec<AsideSnapshot> = Vec::with_capacity(raw_aside.len());
        // Those that stay where they are whatever this pass does, and not those that it could not
        // judge now, or that are for the pass of another domain.
        let mut left = Vec::new();
        for path in raw_aside {
            if collided.contains(&path) {
                left.push(path);
                continue;
            }
            let Some(draft) = read(&path) else {
                left.push(path);
                continue;
            };
            let is_ours = draft.ambiguous_owner || draft.domain.as_deref() == Some(domain);
            let is_theirs = |draft: &LiveDraft| draft.actor != self.source.actor;
            let stem = path.file_stem().and_then(|stem| stem.to_str());
            let needs_rename = stem.is_none_or(|stem| ulid::Ulid::from_string(stem).is_err());
            if needs_rename {
                // Keep non-ULID classification + destination check + atomic no-clobber publish
                // under `files-queue.json.lock` so an existing or quarantined destination `.copy`
                // is NEVER overwritten.
                let Ok(_lock) = crate::queue::lock_queue_file(&drafts.queue_file()) else {
                    continue;
                };
                let Some(fresh) = read(&path) else {
                    continue;
                };
                let is_shared = fresh.domain.is_none() && drafts.is_shared();
                if !drafts.draft_owned_by_us(&fresh, domain, is_shared) {
                    if is_ours {
                        left.push(path);
                    }
                    continue;
                }
                if fresh.is_stale(current) {
                    drafts.clear_stale(&path, &fresh, true);
                    continue;
                }
                if !fresh.belongs_to(current) {
                    left.push(path);
                    continue;
                }
                if !words_match_draft(&path, &fresh) {
                    // Legacy source has mismatched or unreadable companion `.words`: preserve both
                    // files untouched and skip normalization & publication so reopen orphan
                    // cleanup cannot delete unrecovered `.words` bytes.
                    left.push(path);
                    continue;
                }
                let dest = drafts.copy_path_for(&fresh);
                if collided.contains(&dest) || !LiveDrafts::rename_no_replace(&path, &dest)? {
                    // Destination already exists (possibly quarantined, identical, or differing):
                    // preserve both files untouched and exclude BOTH from publication/cleanup.
                    left.extend([path.clone(), dest.clone()]);
                    collided.insert(path);
                    collided.insert(dest);
                    continue;
                }
                if is_theirs(&fresh) {
                    left.push(dest.clone());
                }
                aside.push(AsideSnapshot {
                    path: dest,
                    original_entry_id: fresh.entry_id,
                    size: fresh.text.len() as u64,
                    content_id: crate::live_editor::sha256_content_id(&fresh.text),
                });
                continue;
            }
            let Some(draft) = drafts.inspect_and_prune_stale(&path, domain, current, true, draft)
            else {
                if is_ours {
                    left.push(path);
                }
                continue;
            };
            if is_theirs(&draft) {
                left.push(path.clone());
            }
            aside.push(AsideSnapshot {
                path,
                original_entry_id: draft.entry_id,
                size: draft.text.len() as u64,
                content_id: crate::live_editor::sha256_content_id(&draft.text),
            });
        }
        // Drop any destination that collided mid-loop after it was already scanned.
        aside.retain(|snapshot| !collided.contains(&snapshot.path));
        self.leaves_alone(&left);
        if aside.is_empty() {
            return Ok(0);
        }
        let _queue_guard = self.lock_queue();
        // Phase 1 (outside `files-queue.json.lock`): prepare copies and write `.words` files so
        // the cross-process lifecycle lock is never held across SQLite reads or `sync_all`.
        let mut seen_queue = self.queue.load()?;
        let mut landed: Vec<(&AsideSnapshot, String)> = Vec::new();
        let mut staged: Vec<StagedCopy> = Vec::new();
        let mut waiting = 0;
        for snapshot in &aside {
            let path = &snapshot.path;
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if seen_queue.iter().any(|one| one.entry_id() == id) {
                continue;
            }
            if self.entry(id)?.is_some() {
                landed.push((snapshot, id.to_owned()));
                continue;
            }
            match self.copy_of(&drafts, path, id, &seen_queue, false) {
                Ok(Some(item)) => {
                    seen_queue.push(item.copy.clone());
                    staged.push(item);
                }
                Ok(None) => waiting += 1,
                Err(error) => {
                    tracing::warn!(%error, "files: the words of a live draft were not put beside its file");
                    waiting += 1;
                }
            }
        }
        // Clean up landed copies in a single locked pass so collision detection is O(N) instead of
        // O(N^2) across large batches.
        if !landed.is_empty() {
            for (snapshot, _) in &landed {
                before_phase1_remove(&snapshot.path);
            }
            let _lock = crate::queue::lock_queue_file(&drafts.queue_file())?;
            let collided_now = collided_copy_paths(&drafts);
            if matches!(self.membership.is_held(), Ok(true)) {
                for (snapshot, id) in landed {
                    let path = &snapshot.path;
                    if !collided_now.contains(path)
                        && read(path).is_some_and(|fresh| {
                            let is_shared = fresh.domain.is_none() && drafts.is_shared();
                            drafts.draft_owned_by_us(&fresh, domain, is_shared)
                                && fresh.actor == self.source.actor
                                && fresh.belongs_to(current)
                                && copy_id(&fresh) == id
                                && fresh.entry_id == snapshot.original_entry_id
                                && fresh.text.len() as u64 == snapshot.size
                                && crate::live_editor::sha256_content_id(&fresh.text)
                                    == snapshot.content_id
                                && words_match_draft(path, &fresh)
                        })
                    {
                        LiveDrafts::remove(&path.with_extension(WORDS));
                        LiveDrafts::remove(path);
                    }
                }
            }
        }
        if staged.is_empty() {
            return Ok(waiting);
        }
        before_phase2();
        // Phase 2 (inside `files-queue.json.lock`): re-read the queue, revalidate EVERY staged
        // `.copy` under the lock (collisions, membership, ownership, quarantine, deterministic id,
        // content identity, AND `.words` bytes), resolve any name collision from a concurrent
        // process, and publish once.
        self.queue.mutate(|queue| {
            let raw_queue = self.queue.load_raw().unwrap_or_default();
            let collided_now = collided_copy_paths(&drafts);
            let cleanup_unused_words = |words_path: &Path,
                                        created_words: bool,
                                        staged_bytes: &[u8],
                                        queue: &[Pending]| {
                if !created_words {
                    return;
                }
                let referenced_in_mine = queue.iter().any(|one| {
                    matches!(&one.body, Some(PendingBody::Source(p)) if p == words_path)
                });
                let referenced_in_raw = raw_queue.iter().any(|one| {
                    matches!(&one.body, Some(PendingBody::Source(p)) if p == words_path)
                });
                if referenced_in_mine || referenced_in_raw {
                    return;
                }
                // Never delete a `.words` file whose bytes no longer match what we staged.
                if std::fs::read(words_path).ok().as_deref() == Some(staged_bytes) {
                    LiveDrafts::remove(words_path);
                }
            };
            let before = queue.len();
            for mut item in staged {
                if queue.iter().any(|one| one.entry_id() == item.copy.entry_id()) {
                    continue;
                }
                let valid = !collided_now.contains(&item.path)
                    && read(&item.path).is_some_and(|fresh| {
                        let is_shared = fresh.domain.is_none() && drafts.is_shared();
                        drafts.draft_owned_by_us(&fresh, domain, is_shared)
                            && fresh.actor == self.source.actor
                            && fresh.belongs_to(current)
                            && copy_id(&fresh) == item.copy.entry_id()
                            && fresh.entry_id == item.original_entry_id
                            && fresh.text.len() as u64 == item.copy.size
                            && crate::live_editor::sha256_content_id(&fresh.text)
                                == item.copy.content_id
                            && std::fs::read(&item.words_path).ok().as_deref()
                                == Some(fresh.text.as_bytes())
                    });
                if !valid {
                    cleanup_unused_words(
                        &item.words_path,
                        item.created_words,
                        &item.staged_bytes,
                        queue,
                    );
                    continue;
                }
                if name_taken_in(&item.copy, queue) {
                    let id = item.copy.entry_id().to_owned();
                    match self.copy_of(&drafts, &item.path, &id, queue, true) {
                        Ok(Some(renamed)) => item = renamed,
                        Ok(None) => {
                            cleanup_unused_words(
                                &item.words_path,
                                item.created_words,
                                &item.staged_bytes,
                                queue,
                            );
                            waiting += 1;
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "files: the words of a live draft were not put beside its file");
                            cleanup_unused_words(
                                &item.words_path,
                                item.created_words,
                                &item.staged_bytes,
                                queue,
                            );
                            waiting += 1;
                            continue;
                        }
                    }
                }
                queue.push(item.copy);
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
        queue_locked: bool,
    ) -> Result<Option<StagedCopy>, FilesError> {
        let domain = self.membership.domain();
        let current = self.membership.departures();
        let Some(draft) = read(path).and_then(|draft| {
            if draft.ambiguous_owner {
                return None;
            }
            let draft = if draft.domain.is_none() {
                let _lock = if queue_locked {
                    None
                } else {
                    Some(crate::queue::lock_queue_file(&drafts.queue_file()).ok()?)
                };
                let fresh = read(path)?;
                let is_shared = fresh.domain.is_none() && drafts.is_shared();
                if !drafts.draft_owned_by_us(&fresh, domain, is_shared) {
                    return None;
                }
                fresh
            } else {
                if !drafts.draft_owned_by_us(&draft, domain, false) {
                    return None;
                }
                draft
            };
            (draft.actor == self.source.actor && draft.belongs_to(current) && copy_id(&draft) == id)
                .then_some(draft)
        }) else {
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
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        };
        let mut copy = match self.plan_conflict_copy_among(&refused, None, queue)? {
            crate::put::ConflictPlan::Put(copy) => *copy,
            crate::put::ConflictPlan::AlreadyCopied { .. } => return Ok(None),
        };
        copy.request_id = first_request(id);
        if let PendingOp::Create { entry_id, .. } = &mut copy.op {
            id.clone_into(entry_id);
        }
        if self.goes_into_temp(&copy)? {
            return Ok(None);
        }
        let words = path.with_extension(WORDS);
        let staged_bytes = draft.text.as_bytes().to_vec();
        let created_words = match drafts.write_words(&words, &staged_bytes)? {
            WordsStaged::Created => true,
            WordsStaged::Reused => false,
            WordsStaged::Mismatch => return Ok(None),
        };
        copy.body = Some(PendingBody::Source(words.clone()));
        Ok(Some(StagedCopy {
            path: path.to_path_buf(),
            copy,
            original_entry_id: draft.entry_id,
            words_path: words,
            staged_bytes,
            created_words,
        }))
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
            domain: Some("alpha".to_owned()),
            membership: Some(0),
            membership_unverified: false,
            ambiguous_owner: false,
        }
    }

    fn drafts_of(layout: &Layout) -> LiveDrafts {
        let store = LocalStore::open(&layout.local_db, "https://hq.example/", "alpha");
        let store = Arc::new(store.expect("a store"));
        let membership = Membership::now(&store).expect("held");
        LiveDrafts::new(layout, &store, membership)
    }

    /// If `over_the_first` stops early on a damaged step (`0 < known < arrived`), it passes the
    /// applied count `known` so commits belonging to unapplied steps stay in the draft.
    #[test]
    fn over_the_first_stopping_early_keeps_unapplied_commits() {
        let mut d = draft("e-1");
        d.synced_text = "ab".to_owned();
        d.text = "abxy".to_owned();
        d.commits = vec!["c1".to_owned(), "c2".to_owned()];
        d.sent = vec![
            DraftStep {
                commit: "c1".to_owned(),
                client: 1,
                clock: 1,
                splices: vec![LiveTextSplice {
                    from: 2,
                    to: 2,
                    insert: "x".to_owned(),
                }],
            },
            DraftStep {
                commit: "c2".to_owned(),
                client: 1,
                clock: 2,
                splices: vec![LiveTextSplice {
                    from: 99,
                    to: 99,
                    insert: "y".to_owned(),
                }],
            },
        ];
        let trimmed = d
            .over_the_first(2, |applied, commit| {
                d.sent[..applied].iter().any(|step| step.commit == *commit)
            })
            .expect("first step applied");
        assert_eq!(trimmed.synced_text, "abx");
        assert_eq!(trimmed.sent.len(), 1);
        assert_eq!(trimmed.sent[0].commit, "c2");
        assert_eq!(trimmed.commits, vec!["c2".to_owned()]);
    }

    /// The domain is left: nothing of it is written any more by the departed handle, not even once
    /// its mark is off or `held_again()` is called on that handle; what was already unsent before
    /// leaving is laid by while left and returned under a new generation-1 filename on rejoin,
    /// while a synced draft goes for good.
    #[test]
    fn nothing_is_written_of_a_domain_that_was_left() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let mut drafts = drafts_of(&layout);
        let mut place = drafts.claim_new_place("e").expect("claim");
        let old_path = place.path().to_path_buf();
        assert_eq!(
            drafts.save(&mut place, &draft("e")).expect("saved"),
            SavedDraft::Verified
        );
        // Also a synced draft with no unsent changes: it must NOT be laid by.
        let mut synced = draft("synced");
        synced.text = synced.synced_text.clone();
        synced.commits.clear();
        let mut synced_place = drafts.claim_new_place("synced").expect("claim synced");
        assert_eq!(
            drafts
                .save(&mut synced_place, &synced)
                .expect("saved synced"),
            SavedDraft::Verified
        );
        drop(synced_place);

        crate::local::leave(&layout, "https://hq.example/", "alpha").expect("left");
        assert!(drafts.save(&mut place, &draft("e")).is_err());
        assert!(
            !any_kept(&layout),
            "nothing stays in live-drafts while the domain is left"
        );
        assert_eq!(
            crate::local::waiting_of_left(&layout, "https://hq.example/", "alpha"),
            1,
            "only the unsent draft is laid by"
        );

        crate::local::clear_left(&layout, "https://hq.example/", "alpha").expect("cleared");
        assert!(!old_path.exists(), "returned under a new generation-1 name");
        let after_rejoin: Vec<_> = drafts_of(&layout).all();
        assert_eq!(after_rejoin.len(), 1);
        assert_eq!(after_rejoin[0].entry_id, "e");
        assert_eq!(after_rejoin[0].membership, Some(1));
        assert!(drafts.save(&mut place, &draft("e")).is_err());
        // Rebinding a departed handle must never resurrect it into generation 1 or add a draft.
        drafts.held_again();
        assert!(drafts.left());
        assert!(drafts.save(&mut place, &draft("e")).is_err());
        assert_eq!(drafts_of(&layout).all().len(), 1);
        // A fresh handle opened after rejoin owns generation 1 and writes cleanly.
        let fresh = drafts_of(&layout);
        let mut fresh_place = fresh.claim_new_place("e2").expect("claim fresh");
        assert_eq!(
            fresh
                .save(&mut fresh_place, &draft("e2"))
                .expect("saved gen 1"),
            SavedDraft::Verified
        );
        assert_eq!(fresh.all().len(), 2);
    }

    /// Unsent live drafts and conflict copies (`.copy` + `.words`) survive `leave` + `clear_left`
    /// while synced drafts go, and repeated leave/rejoin cycles keep the filename bounded.
    #[test]
    fn unsent_draft_and_conflict_copy_survive_leave_and_rejoin_while_synced_draft_goes() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let drafts = drafts_of(&layout);

        // 1. Unsent `.json` draft
        let mut unsent_place = drafts.claim_new_place("unsent").expect("claim unsent");
        drafts
            .save(&mut unsent_place, &draft("unsent"))
            .expect("save unsent");
        drop(unsent_place);

        // 2. Synced `.json` draft (must be removed, not laid by)
        let mut synced = draft("clean");
        synced.text = synced.synced_text.clone();
        synced.commits.clear();
        let mut synced_place = drafts.claim_new_place("clean").expect("claim clean");
        drafts.save(&mut synced_place, &synced).expect("save clean");
        drop(synced_place);

        // 3. Conflict copy (`.copy` + `.words`)
        let copy_path = layout.live_drafts_dir().join("aside-01.copy");
        let words_path = copy_path.with_extension(WORDS);
        let mut copy_draft = draft("conflict-entry");
        copy_draft.domain = Some("alpha".to_owned());
        copy_draft.membership = Some(0);
        std::fs::write(
            &copy_path,
            serde_json::to_vec(&copy_draft).expect("copy json"),
        )
        .expect("write copy");
        std::fs::write(&words_path, b"conflict words").expect("write words");

        // Leave: live-drafts is emptied, unsent draft + conflict copy are laid by (count == 2).
        crate::local::leave(&layout, at, "alpha").expect("leave");
        assert!(!any_kept(&layout));
        assert!(!copy_path.exists() && !words_path.exists());
        assert_eq!(crate::local::waiting_of_left(&layout, at, "alpha"), 2);

        // Rejoin: both unsent draft and conflict copy (+ `.words`) come back; synced draft stays gone.
        crate::local::clear_left(&layout, at, "alpha").expect("rejoin");
        assert_eq!(crate::local::waiting_of_left(&layout, at, "alpha"), 0);
        let back = drafts_of(&layout).all();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].entry_id, "unsent");
        assert_eq!(back[0].membership, Some(1));
        assert!(copy_path.is_file(), "conflict copy returned");
        assert_eq!(
            std::fs::read(&words_path).expect("words returned"),
            b"conflict words"
        );
        let returned_copy = read(&copy_path).expect("read returned copy");
        assert_eq!(returned_copy.membership, Some(1));

        // 10 repeated leave/rejoin cycles keep filename length bounded and exactly 1 json draft.
        let mut max_name_len = 0usize;
        for _ in 0..10 {
            crate::local::leave(&layout, at, "alpha").expect("repeat leave");
            assert_eq!(crate::local::waiting_of_left(&layout, at, "alpha"), 2);
            crate::local::clear_left(&layout, at, "alpha").expect("repeat rejoin");
            let jsons: Vec<_> = std::fs::read_dir(layout.live_drafts_dir())
                .expect("dir")
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
                .collect();
            assert_eq!(jsons.len(), 1);
            max_name_len = max_name_len.max(jsons[0].file_name().len());
        }
        assert!(
            max_name_len < 120,
            "draft filename grew across repeated leave/rejoin: {max_name_len}"
        );
    }

    /// Continuity rules for `Unknown`, `Known(g)`, and `Departed` across `resolve_membership` and
    /// `held_again`:
    /// - `Unknown` at `departures == 0` promotes to `Known(0)` once readable.
    /// - `Unknown` at `departures > 0` transitions permanently to `Departed` (also on `held_again`).
    /// - `Known(0)` after leave + rejoin (`departures == 1`) transitions permanently to `Departed`
    ///   on `held_again` (never adopting generation 1).
    /// - `Departed` stays `Departed` permanently even across repeated `held_again` calls.
    #[test]
    fn a_domain_held_again_is_asked_for_until_it_is_known() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let local_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("local store"));
        let conn = rusqlite::Connection::open(&layout.local_db).expect("the store");
        let rename = |from: &str, to: &str| {
            let sql = format!("ALTER TABLE {from} RENAME TO {to}");
            conn.execute_batch(&sql).expect("renamed");
        };

        // Case 1: Unknown at departures == 0 while store unreadable -> writes Unverified, then
        // once readable proves continuity and promotes to Verified(Some(0)).
        rename("meta", "away");
        let mut unknown0 = LiveDrafts::new_unknown(&layout, &local_store);
        assert!(unknown0.still_unknown());
        let mut place = unknown0.claim_new_place("e").expect("claim");
        assert_eq!(
            unknown0
                .save(&mut place, &draft("e"))
                .expect("saved unverified"),
            SavedDraft::Unverified
        );
        let written = read(place.path()).expect("written");
        assert!(written.membership_unverified && written.membership.is_none());
        assert_eq!(written.domain.as_deref(), Some("alpha"));
        rename("away", "meta");
        // Still ineligible until overwritten with the verified generation.
        let fresh = drafts_of(&layout);
        assert!(!fresh.has_actor_draft("e", "ana"));
        // `held_again` at departures == 0 promotes Unknown -> Known(0).
        unknown0.held_again();
        assert!(!unknown0.still_unknown() && !unknown0.left());
        assert_eq!(
            unknown0.save(&mut place, &draft("e")).expect("promoted"),
            SavedDraft::Verified
        );
        let promoted = read(place.path()).expect("promoted draft");
        assert!(!promoted.membership_unverified && promoted.membership == Some(0));
        let place_path = place.path().to_path_buf();
        drop(place);
        assert_eq!(fresh.of_actor_claimed("e", "ana").drafts.len(), 1);

        // Case 2: Known(0) handle when domain is left & rejoined (`departures == 1`) -> `held_again`
        // transitions it permanently to `Departed`, never adopting generation 1.
        crate::local::leave(&layout, at, "alpha").expect("left");
        crate::local::clear_left(&layout, at, "alpha").expect("cleared");
        assert!(!place_path.exists());
        unknown0.held_again();
        assert!(unknown0.left(), "Known(0) must depart after leave+rejoin");
        let mut dead_place = unknown0.claim_new_place("e").expect("claim dead");
        assert!(unknown0.save(&mut dead_place, &draft("e")).is_err());
        dead_place.remove();
        // Repeated `held_again` on `Departed` stays `Departed`.
        unknown0.held_again();
        assert!(unknown0.left());

        // Case 3: Unknown handle while `departures == 1` -> once readable, `held_again` refuses
        // continuity and transitions permanently to `Departed`.
        rename("meta", "away");
        let mut unknown1 = LiveDrafts::new_unknown(&layout, &local_store);
        let mut place2 = unknown1.claim_new_place("e").expect("claim 2");
        assert_eq!(
            unknown1
                .save(&mut place2, &draft("e"))
                .expect("saved unverified"),
            SavedDraft::Unverified
        );
        rename("away", "meta");
        unknown1.held_again();
        assert!(unknown1.left(), "Unknown handle must refuse departures > 0");
        assert!(unknown1.save(&mut place2, &draft("e")).is_err());
        place2.remove();
    }

    /// Blocker 1 (re-check #2): Reproduces the Unix open -> unlink -> try_lock interleaving on a
    /// draft lock file. Verifies that `try_lock_live_inode_with` detects the unlinked inode,
    /// retries against the live directory entry, and blocks a concurrent second locker.
    #[cfg(unix)]
    #[test]
    fn draft_lock_retries_when_unlinked_between_open_and_try_lock() {
        let dir = tempfile::tempdir().expect("dir");
        let lock_path = dir.path().join("entry-01ULID.json.lock");
        let mut attempts = 0usize;
        let locked = try_lock_live_inode_with(&lock_path, true, |attempt| {
            attempts = attempt + 1;
            if attempt == 0 {
                // Simulate Process B (`purge_stale`) locking and unlinking `lock_path` right
                // after Writer A opened it and before Writer A called `try_lock()`.
                let b = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&lock_path)
                    .expect("process B opens");
                b.try_lock().expect("process B locks before A");
                std::fs::remove_file(&lock_path).expect("process B unlinks");
                drop(b);
            }
        })
        .expect("lock succeeds on retry");

        assert_eq!(
            attempts, 2,
            "must retry once after detecting unlinked inode"
        );
        let DraftLockAttempt::Locked(Some(held)) = locked else {
            panic!("expected verified live lock");
        };
        assert!(same_inode(&held, &lock_path));
        // Recovery C opening the same pathname must see A's live lock (`WouldBlock`).
        let second = try_lock_live_inode(&lock_path, true).expect("second attempt");
        assert!(
            matches!(second, DraftLockAttempt::WouldBlock),
            "second locker stole the lock on the same pathname"
        );
        drop(held);
    }

    /// Blocker 2 (re-check #2): In a shared CLI layout (`alpha` + `beta`), upgrading a legacy
    /// `30232adf5` `left` marker for `alpha` (no `departures`, no `purge_pending`) bumps `alpha`'s
    /// generation to `1` and purges ONLY `alpha`'s legacy queue/draft entries, preserving `beta`'s
    /// stamped and unstamped queue entries, drafts, shared `cache/`, and shared `plans/`.
    #[test]
    fn shared_layout_legacy_left_upgrade_preserves_other_domain_state() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";

        // Set up shared `LocalStore` rows for `beta` + a sibling `beta.sqlite` replica with a
        // `files_entries` row for beta's legacy entry.
        let alpha_store = LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store");
        let beta_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
        beta_store
            .pin("main", "beta-legacy-entry", 1)
            .expect("beta pin");
        let beta_replica = rusqlite::Connection::open(state.join("beta.sqlite")).expect("beta db");
        beta_replica
            .execute_batch("CREATE TABLE files_entries (id TEXT PRIMARY KEY);")
            .expect("schema");
        beta_replica
            .execute(
                "INSERT INTO files_entries (id) VALUES (?1)",
                rusqlite::params!["beta-legacy-draft-entry"],
            )
            .expect("seed beta entry");
        drop(beta_replica);
        // Seed `alpha.sqlite` with `alpha`'s own entries so `alpha` has positive ownership
        // evidence in this shared layout (Blocker 2 requires positive ownership for unstamped
        // entries in shared layouts).
        let alpha_replica =
            rusqlite::Connection::open(state.join("alpha.sqlite")).expect("alpha db");
        alpha_replica
            .execute_batch("CREATE TABLE files_entries (id TEXT PRIMARY KEY);")
            .expect("alpha schema");
        alpha_replica
            .execute(
                "INSERT INTO files_entries (id) VALUES (?1), (?2)",
                rusqlite::params!["alpha-entry", "alpha-draft-entry"],
            )
            .expect("seed alpha entries");
        drop(alpha_replica);

        // Create shared cache body and shared upload plan.
        std::fs::create_dir_all(&layout.cache_dir).expect("cache dir");
        let cached_body = layout.cache_dir.join("shared-body");
        std::fs::write(&cached_body, b"beta cached bytes").expect("cache");
        std::fs::create_dir_all(&layout.plans_dir).expect("plans dir");
        let shared_plan = layout.plans_dir.join("beta.plan");
        std::fs::write(&shared_plan, b"beta plan").expect("plan");

        // Seed `files-queue.json` with:
        // 1. alpha's legacy unstamped put (domain: None, membership: None)
        // 2. beta's stamped put (domain: Some("beta"), membership: Some(0))
        // 3. beta's legacy unstamped put (domain: None, membership: None, entry pinned by beta)
        let make_pending =
            |req: &str, entry: &str, name: &str, domain: Option<&str>, generation: Option<i64>| {
                Pending {
                    request_id: req.to_owned(),
                    drive: "main".to_owned(),
                    op: PendingOp::Create {
                        entry_id: entry.to_owned(),
                        parent_id: "root".to_owned(),
                        name: name.to_owned(),
                    },
                    content_id: format!("sha256:{req}"),
                    size: 4,
                    mtime_ms: None,
                    body: None,
                    conflict_of: None,
                    recreates: false,
                    refused: None,
                    written: false,
                    landed: false,
                    domain: domain.map(str::to_owned),
                    membership: generation,
                    ambiguous_owner: false,
                    again: None,
                    typed: false,
                    unseen_holder: None,
                }
            };
        let seeded_queue = vec![
            make_pending("req-alpha-legacy", "alpha-entry", "alpha.txt", None, None),
            make_pending(
                "req-beta-stamped",
                "beta-stamped-entry",
                "beta-stamped.txt",
                Some("beta"),
                Some(0),
            ),
            make_pending(
                "req-beta-legacy",
                "beta-legacy-entry",
                "beta-legacy.txt",
                None,
                None,
            ),
        ];
        std::fs::write(
            &layout.queue_file,
            serde_json::to_vec(&seeded_queue).expect("encode queue"),
        )
        .expect("write queue");

        // Seed `live-drafts/` with:
        // 1. alpha's legacy unstamped draft
        // 2. beta's stamped draft
        // 3. beta's legacy unstamped draft (entry present in `beta.sqlite`)
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
        let mut alpha_draft = draft("alpha-draft-entry");
        alpha_draft.domain = None;
        alpha_draft.membership = None;
        let alpha_draft_path = drafts_dir.join("alpha-legacy.json");
        std::fs::write(
            &alpha_draft_path,
            serde_json::to_vec(&alpha_draft).expect("encode alpha draft"),
        )
        .expect("write alpha draft");

        let mut beta_stamped_draft = draft("beta-stamped-draft-entry");
        beta_stamped_draft.domain = Some("beta".to_owned());
        beta_stamped_draft.membership = Some(0);
        let beta_stamped_path = drafts_dir.join("beta-stamped.json");
        std::fs::write(
            &beta_stamped_path,
            serde_json::to_vec(&beta_stamped_draft).expect("encode beta stamped"),
        )
        .expect("write beta stamped");

        let mut beta_legacy_draft = draft("beta-legacy-draft-entry");
        beta_legacy_draft.domain = None;
        beta_legacy_draft.membership = None;
        let beta_legacy_path = drafts_dir.join("beta-legacy.json");
        std::fs::write(
            &beta_legacy_path,
            serde_json::to_vec(&beta_legacy_draft).expect("encode beta legacy"),
        )
        .expect("write beta legacy");

        // Plant exact `30232adf5` legacy `left` marker for `alpha` (no departures, no purge_pending).
        drop(alpha_store);
        let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![format!("left:{at}:alpha"), "alpha"],
        )
        .expect("set legacy left");
        drop(conn);

        // Alpha rejoins: must bump alpha's departures to 1 and purge ONLY alpha's legacy state.
        crate::local::clear_left(&layout, at, "alpha").expect("alpha rejoin");

        assert!(!crate::local::has_left(&layout, at, "alpha"));
        let alpha_after = LocalStore::open(&layout.local_db, at, "alpha").expect("alpha after");
        assert_eq!(alpha_after.departures().expect("departures"), 1);

        // Shared cache and plans are untouched.
        assert!(cached_body.is_file(), "beta shared cache body was wiped");
        assert!(shared_plan.is_file(), "beta shared plan was wiped");

        // Queue: alpha's legacy entry is restamped for alpha's rejoined gen 1 (not lost);
        // BOTH of beta's entries survive untouched!
        let remaining_q = crate::queue::Queue::new(layout.queue_file.clone())
            .load_raw()
            .expect("raw queue");
        let req_ids: Vec<&str> = remaining_q.iter().map(|p| p.request_id.as_str()).collect();
        let alpha_back = remaining_q
            .iter()
            .find(|p| p.request_id == "req-alpha-legacy")
            .expect("alpha's unsent legacy put survives rejoin");
        assert_eq!(alpha_back.domain.as_deref(), Some("alpha"));
        assert_eq!(alpha_back.membership, Some(1));
        assert!(
            req_ids.contains(&"req-beta-stamped"),
            "beta stamped queue lost: {req_ids:?}"
        );
        assert!(
            req_ids.contains(&"req-beta-legacy"),
            "beta legacy queue lost: {req_ids:?}"
        );

        // Drafts: alpha's legacy draft moved to a new gen-1 name; BOTH of beta's drafts survive!
        assert!(
            !alpha_draft_path.exists(),
            "alpha legacy draft moved off old path"
        );
        let alpha_after_drafts = drafts_of(&layout).all();
        assert_eq!(alpha_after_drafts.len(), 1);
        assert_eq!(alpha_after_drafts[0].entry_id, "alpha-draft-entry");
        assert_eq!(alpha_after_drafts[0].membership, Some(1));
        assert!(beta_stamped_path.exists(), "beta stamped draft was deleted");
        assert!(beta_legacy_path.exists(), "beta legacy draft was deleted");
    }

    #[test]
    fn a_draft_is_kept_replaced_and_removed_under_no_path_of_the_servers() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);
        assert!(!any_kept(&layout));
        assert!(drafts.all().is_empty());

        let hostile = "../../escape";
        let mut place = drafts.claim_new_place(hostile).expect("claim");
        let place_path = place.path().to_path_buf();
        drafts.save(&mut place, &draft(hostile)).expect("saved");
        assert!(any_kept(&layout));
        assert!(!dir.path().join("escape.json").exists());
        // While `place` holds the OS lock, `of_actor_claimed` skips it.
        assert!(drafts.of_actor_claimed(hostile, "ana").drafts.is_empty());
        assert!(drafts.has_actor_draft(hostile, "ana"));
        drop(place);
        let mut claimed = drafts.of_actor_claimed(hostile, "ana").drafts;
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].0.path(), place_path);
        assert!(claimed[0].1 == draft(hostile));
        assert!(drafts.of_actor_claimed(hostile, "ben").drafts.is_empty());

        let mut next = draft(hostile);
        next.text.push_str("three\n");
        drafts.save(&mut claimed[0].0, &next).expect("replaced");
        assert_eq!(drafts.all().len(), 1);
        drop(claimed);
        let claimed2 = drafts.of_actor_claimed(hostile, "ana").drafts;
        assert_eq!(claimed2.len(), 1);
        assert!(claimed2[0].1 == next);

        claimed2.into_iter().next().expect("one").0.remove();
        LiveDrafts::remove(&place_path);
        assert!(!any_kept(&layout));
    }

    /// Whoever asks what waits hears of copies on their way to the drive, and not of those that
    /// keeper leaves where they are: they are there after the next start too.
    #[test]
    fn a_copy_that_keeper_leaves_alone_waits_for_nothing() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};

        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let server = FilesServer::new("alpha");
        let _ = server.create_drive("owner", "notes");
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units("alpha", "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let source = replica.source("alpha");
        let files = Files::new("https://hq.example/", source, None, &layout).expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        let drafts = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts).expect("drafts dir");
        let puts = |name: &str, text: &[u8]| std::fs::write(drafts.join(name), text);
        let copy = |draft: &LiveDraft, name: &str| {
            let text = serde_json::to_vec(draft).expect("json");
            puts(&format!("{name}.{ASIDE}"), &text).expect("a copy");
        };
        let owed = || layout.live_draft_count().expect("counted");

        // It waits for its file, which this device does not know yet.
        let ours = draft("e-ours");
        copy(&ours, &copy_id(&ours));
        let theirs = LiveDraft {
            actor: "ben".to_owned(),
            ..draft("e-theirs")
        };
        copy(&theirs, &copy_id(&theirs));
        let twice = draft("e-twice");
        copy(&twice, &copy_id(&twice));
        copy(&twice, "an-older-name");
        puts("damaged.copy", b"{").expect("damaged");
        assert_eq!(owed(), 5, "before anybody looked");
        files.place_copies().expect("looked");
        assert_eq!(owed(), 1);

        std::fs::remove_file(drafts.join("an-older-name.copy")).expect("somebody chose");
        assert_eq!(owed(), 1, "nobody looked since");
        files.place_copies().expect("looked");
        assert_eq!(owed(), 2, "the one that is left goes to the drive");
        puts("two.json.kseal", b"sealed").expect("a sealed draft");
        puts("three.copy.kseal", b"sealed").expect("a sealed copy");
        puts("four.words", b"words").expect("no draft");
        assert_eq!(owed(), 4);

        // So it is with a draft that was not set aside.
        puts("damaged.json", b"{").expect("damaged");
        let text = serde_json::to_vec(&theirs).expect("json");
        puts("theirs.json", &text).expect("another person's");
        assert_eq!(owed(), 6, "before anybody looked");
        files.settle_live_drafts().expect("looked");
        assert_eq!(owed(), 4);
        files.place_copies().expect("looked");
        assert_eq!(owed(), 4, "of each the last look stands");
        let text = serde_json::to_vec(&ours).expect("json");
        puts("damaged.json", &text).expect("somebody mended it");
        let mut left = LiveDrafts::of(&files).never_sent("ana");
        assert_eq!(left.pop(), Some(drafts.join("theirs.json")));
        assert!(left.is_empty());
    }

    #[test]
    fn a_draft_that_does_not_read_stays_where_it_is() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(dir.path());
        let drafts = drafts_of(&layout);
        let path = drafts.path("e");
        std::fs::create_dir_all(&drafts.dir).expect("dir");
        std::fs::write(&path, b"{\"entry_id\":").expect("damaged");
        let before = drafts.of_actor_claimed("e", "ana");
        assert!(before.drafts.is_empty());
        assert_eq!(before.unreadable, 1);
        assert!(path.is_file());
        // A new one goes beside it, and is found there once released.
        let mut beside = drafts.claim_new_place("e").expect("claim");
        let beside_path = beside.path().to_path_buf();
        assert!(beside_path != path);
        drafts.save(&mut beside, &draft("e")).expect("saved");
        drop(beside);
        let found = drafts.of_actor_claimed("e", "ana");
        assert_eq!(found.drafts.len(), 1);
        assert_eq!(found.unreadable, 1);
        assert_eq!(found.drafts[0].0.path(), beside_path);
        assert!(found.drafts[0].1 == draft("e"));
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
        let mut place = old_drafts.claim_new_place("e").expect("claim");
        let place_path = place.path().to_path_buf();
        crate::local::leave(&layout, at, "alpha").expect("left");
        let conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
        conn.execute_batch("ALTER TABLE meta RENAME TO away")
            .expect("hide meta");
        // Fallback writes with old_drafts's generation (0).
        old_drafts.save(&mut place, &draft("e")).expect("fallback");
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
        assert!(rejoined.of_actor_claimed("e", "ana").drafts.is_empty());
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
        let mut place = drafts.claim_new_place("e").expect("claim");
        let place_path = place.path().to_path_buf();
        drafts.save(&mut place, &draft("e")).expect("saved");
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
        let mut old_place = drafts0.claim_new_place("e").expect("claim 0");
        let old_path = old_place.path().to_path_buf();
        drafts0
            .save(&mut old_place, &draft("e"))
            .expect("save gen 0");
        drop(old_place);

        // Process A commits `mark_left_and_purge` (generation 1) and is delayed before purging.
        let store_a = LocalStore::open(&layout.local_db, at, "alpha").expect("store a");
        let gen_a = store_a.mark_left_and_purge().expect("mark left");
        assert_eq!(gen_a, 1);

        // Process B rejoins: completes purge 1, clears `left`, and saves NEW generation-1 work.
        crate::local::clear_left(&layout, at, "alpha").expect("rejoin b");
        assert!(!old_path.exists(), "gen 0 draft purged on rejoin");
        let drafts1 = drafts_of(&layout);
        let mut new_place = drafts1.claim_new_place("e").expect("claim 1");
        let new_path = new_place.path().to_path_buf();
        drafts1
            .save(&mut new_place, &draft("e"))
            .expect("save gen 1");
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
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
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

    /// Blocker 2 (re-check #3): In a shared CLI layout, `fence_left` purges the departing
    /// domain's unstamped legacy puts while its local ownership evidence still exists, AND even
    /// if a pre-fix binary left an unstamped put behind with no ownership evidence, sibling `beta`
    /// never adopts, sends, deletes, or restamps it.
    #[test]
    fn fence_left_purges_alpha_unstamped_put_and_beta_never_adopts_ambiguous_put() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica marker");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica marker");

        let alpha_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
        let beta_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
        alpha_store.pin("main", "e-alpha-1", 1).expect("alpha pin");
        beta_store.pin("main", "e-beta-1", 1).expect("beta pin");

        let make_put = |req: &str, entry: &str, parent: &str| Pending {
            request_id: req.to_owned(),
            drive: "main".to_owned(),
            op: PendingOp::Create {
                entry_id: entry.to_owned(),
                parent_id: parent.to_owned(),
                name: format!("{entry}.txt"),
            },
            content_id: format!("sha256:{req}"),
            size: 4,
            mtime_ms: None,
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: None,
            membership: None,
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        };
        let alpha_owned = make_put("req-alpha-owned", "e-alpha-1", "root-a");
        let alpha_orphan = make_put("req-alpha-orphan", "e-orphan-1", "root-orphan");
        let beta_owned = make_put("req-beta-owned", "e-beta-1", "root-b");
        crate::queue::Queue::new(layout.queue_file.clone())
            .save(&[
                alpha_owned.clone(),
                alpha_orphan.clone(),
                beta_owned.clone(),
            ])
            .expect("seed legacy unstamped queue");

        // `fence_left` purges `alpha`'s positively owned unstamped entry while leaving `beta`'s
        // entry and the ambiguous entry (no ownership row) untouched.
        crate::local::fence_left(&layout, at, "alpha").expect("fence_left alpha");
        assert!(
            layout.queue_file.is_file(),
            "shared queue file must stay for beta"
        );
        let raw_after_fence = crate::queue::Queue::new(layout.queue_file.clone())
            .load_raw()
            .expect("raw after fence");
        assert!(
            !raw_after_fence
                .iter()
                .any(|p| p.request_id == alpha_owned.request_id),
            "fence_left must purge alpha's positively owned unstamped put"
        );
        assert!(
            raw_after_fence
                .iter()
                .any(|p| p.request_id == beta_owned.request_id),
            "fence_left must preserve beta's put"
        );
        assert!(
            raw_after_fence
                .iter()
                .any(|p| p.request_id == alpha_orphan.request_id),
            "fence_left must not delete an ambiguous unstamped entry with no ownership evidence"
        );

        // Now remove `alpha.sqlite` (as CLI does) and let `beta` load & mutate the queue:
        // `beta` MUST load ONLY `beta_owned` and MUST NOT adopt, send, delete, or restamp
        // `alpha_orphan`.
        std::fs::remove_file(state.join("alpha.sqlite")).expect("remove alpha replica");
        let beta_q = crate::queue::Queue::new(layout.queue_file.clone())
            .of(Membership::now(&beta_store).expect("beta membership"));
        let beta_loaded = beta_q.load().expect("beta load");
        assert_eq!(beta_loaded.len(), 1);
        assert_eq!(beta_loaded[0].request_id, beta_owned.request_id);

        let beta_new = make_put("req-beta-new", "e-beta-2", "root-b");
        beta_q
            .mutate(|mine| {
                mine.push(beta_new.clone());
                Ok((true, ()))
            })
            .expect("beta mutate");
        let raw_after_beta = crate::queue::Queue::new(layout.queue_file.clone())
            .load_raw()
            .expect("raw after beta");
        let orphan = raw_after_beta
            .iter()
            .find(|p| p.request_id == alpha_orphan.request_id)
            .expect("ambiguous entry must stay untouched on disk");
        assert_eq!(
            orphan.domain, None,
            "beta must never restamp an ambiguous unstamped entry"
        );
    }

    /// Blocker 2 (re-check #3, direction b): In a shared layout, `alpha`'s legacy rejoin MUST NOT
    /// delete (or recover) a sibling's unstamped draft that has no discoverable ownership row.
    #[test]
    fn shared_layout_legacy_rejoin_preserves_sibling_unstamped_draft_with_no_ownership_row() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica marker");

        // Seed legacy `left` marker for `alpha` (`departures == 0`, no `purge_pending`), and a
        // row for `beta` so `files.sqlite` is shared.
        let alpha_store = LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store");
        drop(alpha_store);
        let beta_store = LocalStore::open(&layout.local_db, at, "beta").expect("beta store");
        beta_store.pin("main", "e-beta-other", 1).expect("beta pin");
        drop(beta_store);
        let conn = rusqlite::Connection::open(&layout.local_db).expect("raw sqlite");
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            rusqlite::params![format!("left:{at}:alpha"), "alpha"],
        )
        .expect("legacy left marker");
        drop(conn);

        // Write a sibling's unstamped draft with NO ownership row in `files.sqlite` or `beta.sqlite`,
        // plus a stamped departed `alpha` draft.
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
        let sibling_draft_path =
            drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-sibling-no-row")));
        let mut sibling_draft = draft("e-sibling-no-row");
        sibling_draft.domain = None;
        sibling_draft.membership = None;
        std::fs::write(
            &sibling_draft_path,
            serde_json::to_vec(&sibling_draft).expect("json"),
        )
        .expect("write sibling draft");

        let alpha_draft_path =
            drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-alpha-stamped")));
        let mut alpha_draft = draft("e-alpha-stamped");
        alpha_draft.domain = Some("alpha".to_owned());
        alpha_draft.membership = Some(0);
        std::fs::write(
            &alpha_draft_path,
            serde_json::to_vec(&alpha_draft).expect("json"),
        )
        .expect("write alpha draft");

        // `alpha` rejoins from legacy `left`: `departures` bumps to 1, `alpha`'s own stamped draft
        // returns under a gen-1 filename, and the sibling's ambiguous unstamped draft stays
        // untouched on disk and is never recovered by `alpha`.
        crate::local::clear_left(&layout, at, "alpha").expect("alpha legacy rejoin");
        assert!(
            !alpha_draft_path.exists(),
            "alpha's own departed draft moved off old path"
        );
        assert!(
            sibling_draft_path.exists(),
            "alpha's legacy rejoin must NOT delete a sibling's unstamped draft with no ownership row"
        );
        let alpha_drafts = drafts_of(&layout);
        let loaded = alpha_drafts.all();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].entry_id, "e-alpha-stamped");
        assert_eq!(loaded[0].membership, Some(1));
        assert!(
            loaded.iter().all(|d| d.entry_id != "e-sibling-no-row"),
            "alpha must not adopt an ambiguous unstamped draft"
        );
        assert!(
            sibling_draft_path.exists(),
            "reading drafts must keep ambiguous sibling draft untouched"
        );
    }

    /// Blocker 3 (re-check #3): When `alpha`'s `leave()` fails mid-cleanup leaving
    /// `purge_pending = Some(1)`, and `beta` subsequently opens the layout and queues stamped
    /// work + drafts, `alpha`'s rejoin MUST revalidate layout sharing under `files-queue.json.lock`
    /// and purge ONLY `alpha`'s departed work while keeping `beta`'s stamped queue, drafts, cache,
    /// and plans intact.
    #[cfg(unix)]
    #[test]
    fn failed_leave_purge_pending_revalidates_shared_layout_and_preserves_sibling_work() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";

        // `alpha` writes stamped gen-0 queue + draft + plan, then `leave()` fails on `plans_dir`,
        // leaving `purge_pending = Some(1)` committed in `files.sqlite`.
        let alpha_store0 =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store 0"));
        let alpha_m0 = Membership::now(&alpha_store0).expect("alpha m0");
        let alpha_q0 = crate::queue::Queue::new(layout.queue_file.clone()).of(alpha_m0.clone());
        let alpha_entry = Pending {
            request_id: "req-alpha-gen0".to_owned(),
            drive: "main".to_owned(),
            op: PendingOp::Create {
                entry_id: "e-alpha-gen0".to_owned(),
                parent_id: "root-a".to_owned(),
                name: "old.txt".to_owned(),
            },
            content_id: "sha256:alpha0".to_owned(),
            size: 3,
            mtime_ms: None,
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: None,
            membership: None,
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        };
        alpha_q0
            .save(std::slice::from_ref(&alpha_entry))
            .expect("alpha save gen 0");
        let alpha_drafts0 = LiveDrafts::new(&layout, &alpha_store0, alpha_m0);
        let mut alpha_place = alpha_drafts0
            .claim_new_place("e-alpha-gen0")
            .expect("claim");
        let alpha_draft_path = alpha_place.path().to_path_buf();
        alpha_drafts0
            .save(&mut alpha_place, &draft("e-alpha-gen0"))
            .expect("save alpha draft");
        drop(alpha_place);

        std::fs::create_dir_all(&layout.plans_dir).expect("plans dir");
        let plan_file = layout.plans_dir.join("shared.plan");
        std::fs::write(&plan_file, b"plan").expect("write plan");
        std::fs::set_permissions(&layout.plans_dir, std::fs::Permissions::from_mode(0o500))
            .expect("chmod 500");
        let failed = crate::local::leave(&layout, at, "alpha");
        std::fs::set_permissions(&layout.plans_dir, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700");
        assert!(
            failed.is_err(),
            "leave must fail when plans_dir is unwritable"
        );
        assert_eq!(alpha_store0.purge_pending().expect("pending"), Some(1));

        // Now sibling `beta` opens the layout and writes stamped work + a stamped draft.
        let beta_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
        let beta_m = Membership::now(&beta_store).expect("beta m");
        let beta_q = crate::queue::Queue::new(layout.queue_file.clone()).of(beta_m.clone());
        let beta_entry = Pending {
            request_id: "req-beta-live".to_owned(),
            drive: "main".to_owned(),
            op: PendingOp::Create {
                entry_id: "e-beta-live".to_owned(),
                parent_id: "root-b".to_owned(),
                name: "keep.txt".to_owned(),
            },
            content_id: "sha256:beta0".to_owned(),
            size: 4,
            mtime_ms: None,
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: None,
            membership: None,
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        };
        beta_q
            .save(std::slice::from_ref(&beta_entry))
            .expect("beta save");
        let beta_drafts = LiveDrafts::new(&layout, &beta_store, beta_m);
        let mut beta_place = beta_drafts
            .claim_new_place("e-beta-live")
            .expect("beta claim");
        let beta_draft_path = beta_place.path().to_path_buf();
        beta_drafts
            .save(&mut beta_place, &draft("e-beta-live"))
            .expect("save beta draft");
        drop(beta_place);

        // `alpha` rejoins (`finish_rejoin` runs with `purge_pending == Some(1)`): MUST NOT run
        // whole-directory `purge_layout` because `beta` now shares the layout!
        crate::local::clear_left(&layout, at, "alpha").expect("alpha rejoin");
        assert_eq!(alpha_store0.purge_pending().expect("cleared"), None);
        assert_eq!(alpha_store0.left().expect("left cleared"), None);
        assert!(
            !alpha_draft_path.exists(),
            "alpha's departed draft must be purged"
        );
        assert!(
            beta_draft_path.exists(),
            "beta's stamped draft must survive alpha's pending purge"
        );
        assert!(
            plan_file.exists(),
            "shared plans dir must survive when layout became shared"
        );
        let beta_loaded = beta_q.load().expect("beta queue after alpha rejoin");
        assert_eq!(
            beta_loaded.len(),
            1,
            "beta's stamped queue entry must survive alpha's pending purge"
        );
        assert_eq!(beta_loaded[0].request_id, beta_entry.request_id);
        let alpha_m1 = Membership::now(&alpha_store0).expect("alpha m1");
        let alpha_q1 = crate::queue::Queue::new(layout.queue_file.clone()).of(alpha_m1);
        let alpha_loaded = alpha_q1.load().expect("alpha queue");
        assert_eq!(
            alpha_loaded.len(),
            1,
            "alpha's unsent pre-departure queue entry returns stamped for gen 1"
        );
        assert_eq!(alpha_loaded[0].request_id, alpha_entry.request_id);
        assert_eq!(alpha_loaded[0].membership, Some(1));
    }

    /// Soon #2: `Waiting` (`LiveDrafts::draft_names_in` / `has_entry_in`) recognizes legacy
    /// actor-hashed `<actor_hex>-<n>.json` draft filenames as well as entry-hashed ones.
    #[test]
    fn draft_names_in_recognizes_legacy_actor_hash_draft_filenames() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("drafts dir");

        let entry_id = "01ACTORHASHLEGACY000000000";
        let actor = "person-a";
        let actor_hex = format!(
            "{:x}",
            Sha256::digest(format!("{entry_id}\0{actor}").as_bytes())
        );
        let legacy_path = drafts_dir.join(format!("{actor_hex}-0.json"));
        std::fs::write(
            &legacy_path,
            serde_json::to_vec(&draft(entry_id)).expect("json"),
        )
        .expect("write legacy actor-hash draft");

        let index = LiveDrafts::draft_names_in(&layout).expect("index");
        assert!(
            LiveDrafts::has_entry_in(&index, entry_id),
            "Waiting must recognize legacy <actor_hex>-<n>.json draft"
        );
        assert!(!LiveDrafts::has_entry_in(
            &index,
            "01OTHERENTRY00000000000000"
        ));
    }

    /// Blocker 1 (re-check #5): When another process holds an ambiguous unstamped draft's
    /// `.json.lock` during `fence_left`, `mark_draft_ambiguous` MUST fail with a retryable error
    /// so `fence_pending` and `beta`'s ownership rows are retained until the lock is released and
    /// retry durably writes `ambiguous_owner = true`.
    #[cfg(unix)]
    #[test]
    fn busy_draft_lock_during_fence_left_retains_ownership_rows_until_retry_marks_ambiguous() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

        let alpha_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
        let beta_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
        alpha_store
            .pin("main", "e-shared-busy", 1)
            .expect("alpha pin");
        beta_store
            .pin("main", "e-shared-busy", 1)
            .expect("beta pin");

        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
        let draft_path = drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-shared-busy")));
        let mut ambig = draft("e-shared-busy");
        ambig.domain = None;
        ambig.membership = None;
        std::fs::write(&draft_path, serde_json::to_vec(&ambig).expect("json"))
            .expect("write draft");

        // Hold an exclusive flock on the ambiguous draft's `.json.lock` while `beta` fences.
        let lock_path = draft_lock_path(&draft_path);
        let held_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .expect("open lock");
        held_lock.lock().expect("lock draft");

        let first = crate::local::fence_left(&layout, at, "beta");
        assert!(
            first.is_err(),
            "fence_left must return retryable error when ambiguous draft lock is busy"
        );
        assert!(crate::local::has_left(&layout, at, "beta"));
        assert_eq!(beta_store.fence_pending().expect("fence_pending"), Some(1));
        assert_eq!(
            beta_store.pins("main").expect("beta pins").len(),
            1,
            "beta's ownership rows must stay intact until ambiguity marking succeeds"
        );

        // Even after the lock releases (before retry), `alpha` still cannot adopt the draft
        // because `beta`'s ownership row was preserved.
        drop(held_lock);
        let alpha_drafts = LiveDrafts::new(
            &layout,
            &alpha_store,
            Membership::now(&alpha_store).expect("alpha m"),
        );
        assert!(
            alpha_drafts.all().is_empty(),
            "alpha must not adopt ambiguous draft while beta's fence is pending"
        );

        // Retry completes ambiguity marking and drops `beta`'s ownership rows cleanly.
        assert!(
            crate::local::complete_pending_fence(&layout, &beta_store, 1).expect("retry fence")
        );
        assert_eq!(beta_store.fence_pending().expect("cleared"), None);
        assert!(beta_store
            .pins("main")
            .expect("beta pins cleared")
            .is_empty());
        let marked = read(&draft_path).expect("read marked draft");
        assert!(
            marked.ambiguous_owner,
            "retry must durably mark ambiguous_owner = true"
        );
        std::fs::remove_file(state.join("beta.sqlite")).expect("remove beta replica");
        assert!(
            alpha_drafts.all().is_empty(),
            "alpha must never adopt ambiguous draft after beta's ownership rows are removed"
        );
    }

    /// Blocker 2 (re-check #5): When an ambiguous unstamped draft is temporarily unreadable
    /// (`chmod 000`) during `fence_left`, cleanup MUST fail and retain `fence_pending` and
    /// `beta`'s ownership rows until permissions return and retry durably marks it ambiguous.
    #[cfg(unix)]
    #[test]
    fn unreadable_ambiguous_draft_during_fence_left_retains_ownership_rows_until_retry() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

        let alpha_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
        let beta_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
        alpha_store
            .pin("main", "e-shared-unreadable", 1)
            .expect("alpha pin");
        beta_store
            .pin("main", "e-shared-unreadable", 1)
            .expect("beta pin");

        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
        let draft_path =
            drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-shared-unreadable")));
        let mut ambig = draft("e-shared-unreadable");
        ambig.domain = None;
        ambig.membership = None;
        std::fs::write(&draft_path, serde_json::to_vec(&ambig).expect("json"))
            .expect("write draft");
        std::fs::set_permissions(&draft_path, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        let first = crate::local::fence_left(&layout, at, "beta");
        std::fs::set_permissions(&draft_path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 600");
        assert!(
            first.is_err(),
            "fence_left must fail when an ambiguous draft cannot be read"
        );
        assert!(crate::local::has_left(&layout, at, "beta"));
        assert_eq!(beta_store.fence_pending().expect("fence_pending"), Some(1));
        assert_eq!(
            beta_store.pins("main").expect("beta pins").len(),
            1,
            "beta's ownership rows must stay intact until unreadable draft is processed"
        );

        let alpha_drafts = LiveDrafts::new(
            &layout,
            &alpha_store,
            Membership::now(&alpha_store).expect("alpha m"),
        );
        assert!(
            alpha_drafts.all().is_empty(),
            "alpha must not adopt draft before beta's retry finishes"
        );

        assert!(
            crate::local::complete_pending_fence(&layout, &beta_store, 1).expect("retry fence")
        );
        assert_eq!(beta_store.fence_pending().expect("cleared"), None);
        assert!(beta_store
            .pins("main")
            .expect("beta pins cleared")
            .is_empty());
        let marked = read(&draft_path).expect("read marked draft");
        assert!(
            marked.ambiguous_owner,
            "retry must durably mark ambiguous_owner = true"
        );
        std::fs::remove_file(state.join("beta.sqlite")).expect("remove beta replica");
        assert!(
            alpha_drafts.all().is_empty(),
            "alpha must never adopt ambiguous draft after retry"
        );
    }

    /// Blocker 1 (re-check #6): Temporarily truncated/malformed `.json` and `.copy` headers MUST
    /// cause BOTH `fence_left` and full `leave` to fail closed (retaining pending markers and
    /// ownership rows) until valid JSON is restored and retry marks them `ambiguous_owner = true`.
    #[test]
    fn malformed_json_and_copy_drafts_fail_fence_left_and_leave_until_restored() {
        for use_full_leave in [false, true] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let alpha_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
            let beta_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
            for entry_id in ["e-malformed-json", "e-malformed-copy"] {
                alpha_store.pin("main", entry_id, 1).expect("alpha pin");
                beta_store.pin("main", entry_id, 1).expect("beta pin");
            }

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let json_path =
                drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-malformed-json")));
            let copy_path = drafts_dir.join("01MALFORMEDCOPY00000000000.copy");

            let mut valid_json = draft("e-malformed-json");
            valid_json.domain = None;
            valid_json.membership = None;
            let valid_json_bytes = serde_json::to_vec(&valid_json).expect("encode json");

            let mut valid_copy = draft("e-malformed-copy");
            valid_copy.domain = None;
            valid_copy.membership = None;
            let valid_copy_bytes = serde_json::to_vec(&valid_copy).expect("encode copy");

            // Truncate BOTH `.json` and `.copy` before departure.
            std::fs::write(&json_path, b"{truncated").expect("truncate json");
            std::fs::write(&copy_path, b"{truncated").expect("truncate copy");

            let first = if use_full_leave {
                crate::local::leave(&layout, at, "beta")
            } else {
                crate::local::fence_left(&layout, at, "beta")
            };
            assert!(
                first.is_err(),
                "departure (full_leave={use_full_leave}) must fail on malformed draft headers"
            );
            assert!(crate::local::has_left(&layout, at, "beta"));
            assert_eq!(
                beta_store.pins("main").expect("beta pins").len(),
                2,
                "beta's ownership rows must stay intact while draft headers are malformed"
            );

            // Restore ONLY `.json`, keeping `.copy` malformed -> retry MUST still fail!
            std::fs::write(&json_path, &valid_json_bytes).expect("restore json");
            let retry_one = if use_full_leave {
                crate::local::complete_pending_purge(&layout, &beta_store, 1)
            } else {
                crate::local::complete_pending_fence(&layout, &beta_store, 1)
            };
            assert!(
                retry_one.is_err(),
                "departure (full_leave={use_full_leave}) must also fail on malformed .copy header"
            );
            assert_eq!(
                beta_store.pins("main").expect("beta pins still kept").len(),
                2
            );

            // Restore `.copy` too -> retry succeeds, marks BOTH ambiguous, and drops beta rows.
            std::fs::write(&copy_path, &valid_copy_bytes).expect("restore copy");
            let retry_two = if use_full_leave {
                crate::local::complete_pending_purge(&layout, &beta_store, 1)
            } else {
                crate::local::complete_pending_fence(&layout, &beta_store, 1)
            };
            assert!(retry_two.expect("retry succeeds"));
            assert!(beta_store
                .pins("main")
                .expect("beta pins dropped")
                .is_empty());
            assert!(
                read(&json_path).expect("read json").ambiguous_owner,
                "json draft must be marked ambiguous_owner"
            );
            assert!(
                read(&copy_path).expect("read copy").ambiguous_owner,
                "copy draft must be marked ambiguous_owner"
            );
            std::fs::remove_file(state.join("beta.sqlite")).expect("remove beta replica");
            let alpha_drafts = LiveDrafts::new(
                &layout,
                &alpha_store,
                Membership::now(&alpha_store).expect("alpha m"),
            );
            assert!(
                alpha_drafts.all().is_empty(),
                "alpha must never claim quarantined json draft"
            );
        }
    }

    /// Blocker 2 (re-check #6): When directory `sync_all` fails AFTER renaming an ambiguity
    /// marker (either on `live-drafts/` or on the queue directory), retries MUST keep failing and
    /// retain ownership rows until directory sync succeeds, even though the files on disk are
    /// already marked `ambiguous_owner = true`.
    #[test]
    fn retry_after_failed_dir_sync_still_fails_and_retains_rows_until_dir_sync_restored() {
        for (use_full_leave, fail_queue_dir) in [(false, false), (true, true)] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let alpha_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
            let beta_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
            alpha_store
                .pin("main", "e-sync-ambig", 1)
                .expect("alpha pin");
            beta_store.pin("main", "e-sync-ambig", 1).expect("beta pin");

            let queued = Pending {
                request_id: "req-sync-ambig".to_owned(),
                drive: "main".to_owned(),
                op: PendingOp::Replace {
                    entry_id: "e-sync-ambig".to_owned(),
                    expected_revision: "1".to_owned(),
                    parent_id: "root".to_owned(),
                    name: "sync.txt".to_owned(),
                },
                content_id: "sha256:sync".to_owned(),
                size: 4,
                mtime_ms: None,
                body: None,
                conflict_of: None,
                recreates: false,
                refused: None,
                written: false,
                landed: false,
                domain: None,
                membership: None,
                ambiguous_owner: false,
                again: None,
                typed: false,
                unseen_holder: None,
            };
            crate::queue::Queue::new(layout.queue_file.clone())
                .save(std::slice::from_ref(&queued))
                .expect("seed queue");

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let draft_path = drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-sync-ambig")));
            let mut ambig = draft("e-sync-ambig");
            ambig.domain = None;
            ambig.membership = None;
            std::fs::write(&draft_path, serde_json::to_vec(&ambig).expect("json"))
                .expect("write draft");

            let fail_target = if fail_queue_dir {
                state.clone()
            } else {
                drafts_dir.clone()
            };
            let guard = crate::local::FailDirSyncGuard::on(&fail_target);

            let first = if use_full_leave {
                crate::local::leave(&layout, at, "beta")
            } else {
                crate::local::fence_left(&layout, at, "beta")
            };
            assert!(
                first.is_err(),
                "initial departure must fail when dir fsync fails"
            );
            assert_eq!(beta_store.pins("main").expect("beta pins").len(), 1);
            // Confirm the ambiguity marker was already renamed before dir sync failed!
            if fail_queue_dir {
                let raw_q = crate::queue::Queue::new(layout.queue_file.clone())
                    .load_raw()
                    .expect("raw queue");
                assert!(raw_q[0].ambiguous_owner, "queue marker already renamed");
            } else {
                assert!(
                    read(&draft_path).expect("draft").ambiguous_owner,
                    "draft marker already renamed"
                );
            }

            // Retry while directory sync STILL fails: MUST NOT skip dir sync or drop ownership rows!
            let retry_while_failing = if use_full_leave {
                crate::local::complete_pending_purge(&layout, &beta_store, 1)
            } else {
                crate::local::complete_pending_fence(&layout, &beta_store, 1)
            };
            assert!(
                retry_while_failing.is_err(),
                "retry must keep failing while directory fsync fails (full_leave={use_full_leave}, queue_dir={fail_queue_dir})"
            );
            assert_eq!(
                beta_store
                    .pins("main")
                    .expect("beta pins kept on retry")
                    .len(),
                1
            );

            // Restore directory sync -> retry now succeeds and drops beta's ownership rows.
            drop(guard);
            let retry_ok = if use_full_leave {
                crate::local::complete_pending_purge(&layout, &beta_store, 1)
            } else {
                crate::local::complete_pending_fence(&layout, &beta_store, 1)
            };
            assert!(retry_ok.expect("retry after restore"));
            assert!(beta_store
                .pins("main")
                .expect("beta pins dropped")
                .is_empty());
        }
    }

    /// Blocker 3 (re-check #6): When Alpha (at `departures >= 1`) reads an unstamped draft or
    /// starts `purge_stale()` concurrently with Beta running `fence_left()` (which quarantines the
    /// `.json` and `.copy` with `ambiguous_owner = true` and drops Beta's ownership rows), Alpha
    /// MUST revalidate under `files-queue.json.lock` and NEVER delete the newly quarantined files.
    #[test]
    fn concurrent_all_and_purge_stale_never_delete_drafts_quarantined_by_fence_left() {
        let setup = |dir: &tempfile::TempDir| {
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            // Advance `alpha` to `departures == 1` (previously left and rejoined), so any
            // unstamped (`membership: None`) entry owned exclusively by `alpha` would look stale.
            crate::local::leave(&layout, at, "alpha").expect("alpha leave");
            crate::local::clear_left(&layout, at, "alpha").expect("alpha rejoin");

            let alpha_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
            let beta_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
            assert_eq!(alpha_store.departures().expect("alpha gen"), 1);
            for entry_id in ["e-race-json", "e-race-copy"] {
                alpha_store.pin("main", entry_id, 1).expect("alpha pin");
                beta_store.pin("main", entry_id, 1).expect("beta pin");
            }

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let json_path = drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-race-json")));
            let mut j = draft("e-race-json");
            j.domain = None;
            j.membership = None;
            std::fs::write(&json_path, serde_json::to_vec(&j).expect("json")).expect("write json");

            let copy_path = drafts_dir.join("01RACECOPY0000000000000000.copy");
            let words_path = copy_path.with_extension(WORDS);
            let mut c = draft("e-race-copy");
            c.domain = None;
            c.membership = None;
            std::fs::write(&copy_path, serde_json::to_vec(&c).expect("copy")).expect("write copy");
            std::fs::write(&words_path, b"quarantined copy words").expect("write words");

            let alpha_m = Membership::now(&alpha_store).expect("alpha m");
            let alpha_drafts = LiveDrafts::new(&layout, &alpha_store, alpha_m.clone());
            let alpha_queue = crate::queue::Queue::new(layout.queue_file.clone()).of(alpha_m);
            (
                layout,
                at,
                alpha_drafts,
                alpha_queue,
                json_path,
                copy_path,
                words_path,
            )
        };

        // Interleaving A: Alpha reads `json_path` in `all()`, pauses before ownership lookup while
        // Beta runs `fence_left()` (stamps `ambiguous_owner = true` and drops Beta's rows), then
        // Alpha resumes.
        {
            let dir = tempfile::tempdir().expect("dir a");
            let (layout, at, alpha_drafts, _q, json_path, copy_path, words_path) = setup(&dir);
            let mut fenced = false;
            let found = alpha_drafts.all_with_hook(|_| {
                if !fenced {
                    fenced = true;
                    crate::local::fence_left(&layout, at, "beta").expect("beta fence");
                }
            });
            assert!(fenced);
            assert!(found.is_empty());
            assert!(
                json_path.exists(),
                "concurrent all() must NOT delete a draft quarantined by fence_left"
            );
            assert!(read(&json_path).expect("read json").ambiguous_owner);
            assert!(copy_path.exists());
            assert!(words_path.exists());
        }

        // Interleaving B: Alpha enters `purge_stale()`, pauses before acquiring
        // `files-queue.json.lock` while Beta runs `fence_left()` (quarantining `.json` and `.copy`
        // and dropping Beta's rows), then Alpha resumes under `files-queue.json.lock`.
        {
            let dir = tempfile::tempdir().expect("dir b");
            let (layout, at, alpha_drafts, alpha_queue, json_path, copy_path, words_path) =
                setup(&dir);
            alpha_drafts.purge_stale_with_hook(&alpha_queue, || {
                crate::local::fence_left(&layout, at, "beta").expect("beta fence");
            });
            assert!(
                json_path.exists(),
                "concurrent purge_stale() must NOT delete a quarantined .json draft"
            );
            assert!(read(&json_path).expect("read json").ambiguous_owner);
            assert!(
                copy_path.exists(),
                "concurrent purge_stale() must NOT delete a quarantined .copy draft"
            );
            assert!(read(&copy_path).expect("read copy").ambiguous_owner);
            assert!(
                words_path.exists(),
                "concurrent purge_stale() must keep quarantined .copy's .words"
            );
        }

        // Interleaving C: Alpha at `departures == 0` (live, non-stale!) reads an unstamped draft
        // in `all()`, pauses right after `read(&path)` while Beta runs `fence_left()` (stamping
        // `ambiguous_owner = true` and dropping Beta's rows), then Alpha resumes — Alpha MUST
        // revalidate under `files-queue.json.lock` and MUST NOT adopt the quarantined draft!
        {
            let dir = tempfile::tempdir().expect("dir c");
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let alpha_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
            let beta_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
            alpha_store
                .pin("main", "e-race-adopt", 1)
                .expect("alpha pin");
            beta_store.pin("main", "e-race-adopt", 1).expect("beta pin");

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let json_path = drafts_dir.join(format!("{:x}.json", Sha256::digest(b"e-race-adopt")));
            let mut j = draft("e-race-adopt");
            j.domain = None;
            j.membership = None;
            std::fs::write(&json_path, serde_json::to_vec(&j).expect("json")).expect("write json");

            let alpha_drafts = LiveDrafts::new(
                &layout,
                &alpha_store,
                Membership::now(&alpha_store).expect("alpha m"),
            );
            let mut fenced = false;
            let found = alpha_drafts.all_with_hook(|_| {
                if !fenced {
                    fenced = true;
                    crate::local::fence_left(&layout, at, "beta").expect("beta fence");
                }
            });
            assert!(fenced);
            assert!(
                found.is_empty(),
                "concurrent live all() must NOT adopt a draft quarantined by fence_left"
            );
            assert!(json_path.exists());
            assert!(read(&json_path).expect("read json").ambiguous_owner);
        }
    }

    /// Blocker 2 (re-check #7): If Beta gains evidence for an unstamped `.copy` and completes
    /// `fence_left()` between Phase 1 staging and Phase 2 `Queue::mutate` publication (or right
    /// before destructive removal when `self.entry(id)?.is_some()`), Alpha MUST revalidate under
    /// `files-queue.json.lock`, preserve the quarantined `.copy`, clean up unused staged `.words`,
    /// and NEVER publish a put into `files-queue.json`.
    #[test]
    fn concurrent_fence_left_prevents_conflict_copy_publication_and_destructive_removal() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        // Interleaving A: Phase 1 stages `.copy` + `.words`, pauses before Phase 2 `Queue::mutate`
        // while Beta gains evidence and runs `fence_left()` (quarantining `.copy`).
        {
            let dir = tempfile::tempdir().expect("dir a");
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let orig_id = server.create_file(
                "owner",
                &root,
                "page.md",
                &format!("sha256:{}", "1".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let alpha_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
            let beta_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
            alpha_store.pin("notes", &orig_id, 1).expect("alpha pin");

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let mut copy_draft = draft(&orig_id);
            copy_draft.domain = None;
            copy_draft.membership = None;
            let ulid_name = copy_id(&copy_draft);
            let copy_path = drafts_dir.join(format!("{ulid_name}.{ASIDE}"));
            let words_path = copy_path.with_extension(WORDS);
            std::fs::write(&copy_path, serde_json::to_vec(&copy_draft).expect("json"))
                .expect("write copy");
            assert!(!words_path.exists());

            let waiting = files
                .place_copies_with_hooks(
                    |_| {},
                    || {
                        // Phase 1 just staged `.words` and released `files-queue.json.lock`.
                        assert!(words_path.is_file(), "phase 1 staged .words");
                        beta_store
                            .pin("notes", &orig_id, 1)
                            .expect("beta gains evidence");
                        crate::local::fence_left(&layout, at, "beta").expect("beta fence");
                    },
                )
                .expect("place_copies completes cleanly");
            assert_eq!(waiting, 0);
            assert!(
                copy_path.is_file(),
                "quarantined .copy must remain preserved on disk"
            );
            assert!(
                read(&copy_path).expect("read copy").ambiguous_owner,
                ".copy must remain marked ambiguous_owner = true"
            );
            assert!(
                !words_path.exists(),
                "unused staged .words must be cleaned up when Phase 2 skips publication"
            );
            let raw_queue = crate::queue::Queue::new(layout.queue_file.clone())
                .load_raw()
                .expect("raw queue");
            assert!(
                raw_queue.is_empty(),
                "no put may be published into files-queue.json for a quarantined .copy"
            );
        }

        // Interleaving B: `self.entry(id)?.is_some()` branch in Phase 1 pauses before destructive
        // removal of a genuine landed copy (`copy_id(&copy_draft) == id` and matching `.words`)
        // while Beta gains evidence and runs `fence_left()`, quarantining the `.copy`.
        {
            let dir = tempfile::tempdir().expect("dir b");
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let orig_id = server.create_file(
                "owner",
                &root,
                "page.md",
                &format!("sha256:{}", "2".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let alpha_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
            let beta_store =
                Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
            alpha_store.pin("notes", &orig_id, 1).expect("alpha pin");

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let mut copy_draft = draft(&orig_id);
            copy_draft.domain = None;
            copy_draft.membership = None;
            let landed_copy_id = copy_id(&copy_draft);
            let cid = crate::live_editor::sha256_content_id(&copy_draft.text);
            server.add_object(&cid);
            let copy_path = drafts_dir.join(format!("{landed_copy_id}.{ASIDE}"));
            let words_path = copy_path.with_extension(WORDS);
            std::fs::write(&copy_path, serde_json::to_vec(&copy_draft).expect("json"))
                .expect("write genuine copy");
            // Land the genuine conflict copy under its real deterministic `copy_id`.
            files.place_copies().expect("stage genuine copy");
            let mut queued = crate::queue::Queue::new(layout.queue_file.clone())
                .load_raw()
                .expect("raw queue");
            assert_eq!(queued.len(), 1);
            queued[0].body = None;
            crate::queue::Queue::new(layout.queue_file.clone())
                .save(queued.iter())
                .expect("mark body uploaded");
            files.flush().expect("land genuine copy");
            replica.pull();

            // Restore the genuine unstamped `.copy` and matching `.words` (kill before unlink).
            std::fs::write(&copy_path, serde_json::to_vec(&copy_draft).expect("json"))
                .expect("restore copy");
            std::fs::write(&words_path, copy_draft.text.as_bytes()).expect("restore words");

            let mut hooked = false;
            files
                .place_copies_with_hooks(
                    |_| {
                        hooked = true;
                        beta_store
                            .pin("notes", &orig_id, 1)
                            .expect("beta gains evidence");
                        crate::local::fence_left(&layout, at, "beta").expect("beta fence");
                    },
                    || {},
                )
                .expect("place_copies completes");
            assert!(hooked, "must enter phase 1 destructive-removal guard");
            assert!(
                copy_path.is_file(),
                "quarantined .copy must NOT be deleted by phase 1 cleanup"
            );
            assert!(read(&copy_path).expect("read copy").ambiguous_owner);
            assert!(
                words_path.is_file(),
                "quarantined .copy's .words must stay intact when removal is aborted"
            );
        }
    }

    /// Soon #2 (re-check #7): `of_actor_claimed()` with mixed stamped + unstamped candidates
    /// acquires `files-queue.json.lock` ONCE up front before claiming any per-draft `.json.lock`,
    /// preserving strict `files-queue.json.lock -> draft.lock` order without deadlock.
    #[test]
    fn of_actor_claimed_mixed_stamped_and_unstamped_preserves_lock_order() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

        let alpha_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
        let beta_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "beta").expect("beta store"));
        alpha_store.pin("main", "e-mixed", 1).expect("alpha pin");

        let alpha_drafts = LiveDrafts::new(
            &layout,
            &alpha_store,
            Membership::now(&alpha_store).expect("alpha m"),
        );
        // Candidate 1: stamped modern draft under session ULID filename.
        let mut stamped_place = alpha_drafts.claim_new_place("e-mixed").expect("claim");
        alpha_drafts
            .save(&mut stamped_place, &draft("e-mixed"))
            .expect("save stamped");
        drop(stamped_place);
        // Candidate 2: legacy unstamped draft under hash-only filename.
        let legacy_path = layout
            .live_drafts_dir()
            .join(format!("{:x}.json", Sha256::digest(b"e-mixed")));
        let mut unstamped = draft("e-mixed");
        unstamped.domain = None;
        unstamped.membership = None;
        std::fs::write(&legacy_path, serde_json::to_vec(&unstamped).expect("json"))
            .expect("write legacy");

        // Concurrently run `fence_left("beta")` while claiming both candidates.
        beta_store.pin("main", "e-mixed", 1).expect("beta pin");
        std::thread::scope(|scope| {
            let fencer = scope.spawn(|| {
                crate::local::fence_left(&layout, at, "beta").expect("beta fence");
            });
            let claimed = alpha_drafts.of_actor_claimed("e-mixed", "ana");
            fencer.join().expect("fencer");
            // Stamped draft belongs strictly to Alpha; legacy unstamped is either claimed before
            // Beta's fence or skipped as ambiguous afterwards — never deadlocked!
            assert!(
                claimed
                    .drafts
                    .iter()
                    .any(|(_, d)| d.domain.as_deref() == Some("alpha")),
                "stamped draft must be claimed cleanly"
            );
            drop(claimed);
        });
        assert!(read(&legacy_path).expect("read legacy").ambiguous_owner);
    }

    /// Blocker 3 (re-check #8): Normalizing a non-ULID `.copy` whose deterministic destination
    /// already exists (e.g. a quarantined `.copy`) MUST NEVER overwrite the destination, MUST
    /// preserve both files untouched, and MUST publish nothing to `files-queue.json`.
    #[test]
    fn non_ulid_copy_never_overwrites_quarantined_destination() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

        let server = FilesServer::new("alpha");
        let root = server.create_drive("owner", "notes");
        let orig_id = server.create_file(
            "owner",
            &root,
            "page.md",
            &format!("sha256:{}", "1".repeat(64)),
            4,
        );
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units("alpha", "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let files = Files::new(at, replica.source("alpha"), None, &layout)
            .expect("files")
            .with_receipt_wait(Duration::from_millis(500));
        files.subscribe_drives().expect("drives");
        replica.pull();

        let alpha_store =
            Arc::new(LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"));
        alpha_store.pin("notes", &orig_id, 1).expect("alpha pin");

        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
        let mut copy_draft = draft(&orig_id);
        copy_draft.domain = None;
        copy_draft.membership = None;
        let ulid_name = copy_id(&copy_draft);
        let dest_path = drafts_dir.join(format!("{ulid_name}.{ASIDE}"));
        let legacy_path = drafts_dir.join("legacy.copy");

        let mut quarantined = copy_draft.clone();
        quarantined.ambiguous_owner = true;
        std::fs::write(&dest_path, serde_json::to_vec(&quarantined).expect("json"))
            .expect("write quarantined destination");
        std::fs::write(&legacy_path, serde_json::to_vec(&copy_draft).expect("json"))
            .expect("write legacy source");

        files.place_copies().expect("place_copies");

        let fresh_dest = read(&dest_path).expect("destination preserved");
        assert!(
            fresh_dest.ambiguous_owner,
            "quarantined destination must never be overwritten"
        );
        assert!(
            legacy_path.is_file(),
            "non-ULID source file must stay preserved when destination exists"
        );
        assert!(
            files.pending().expect("pending").is_empty(),
            "nothing may be published when destination is quarantined"
        );

        // `set_aside_path` itself also refuses to overwrite an existing destination.
        let drafts = LiveDrafts::of(&files);
        assert!(
            drafts.set_aside_path(&legacy_path, &copy_draft).is_err(),
            "set_aside_path must refuse to overwrite existing destination"
        );
        assert!(read(&dest_path).expect("dest intact").ambiguous_owner);
        assert!(legacy_path.is_file());
    }

    /// Blocker 4 (re-check #8) & Blocker 2 (re-check #9): If a `.copy` file's content OR its
    /// `.words` file changes before Phase 1's locked removal (`self.entry(id)?.is_some()`), Phase
    /// 1 MUST verify durable `copy_id` identity AND `.words` content and preserve both `.copy` and
    /// `.words` across Pass 1, Pass 2, and Pass 3 — while a genuine copy (including one whose
    /// server entry was deleted/tombstoned after landing) still cleans up properly.
    #[test]
    fn changed_copy_content_before_phase1_removal_is_preserved() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        let setup_landed_copy = |dir: &tempfile::TempDir, delete_after_landing: bool| {
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let orig_id = server.create_file(
                "owner",
                &root,
                "page.md",
                &format!("sha256:{}", "2".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let copy_draft = draft(&orig_id);
            let landed_id = copy_id(&copy_draft);
            let cid = crate::live_editor::sha256_content_id(&copy_draft.text);
            server.add_object(&cid);

            // Land the genuine conflict copy under its real deterministic `copy_id`!
            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let copy_path = drafts_dir.join(format!("{landed_id}.{ASIDE}"));
            let words_path = copy_path.with_extension(WORDS);
            std::fs::write(&copy_path, serde_json::to_vec(&copy_draft).expect("json"))
                .expect("write genuine copy");
            files.place_copies().expect("stage genuine copy");
            let mut queued = crate::queue::Queue::new(layout.queue_file.clone())
                .load_raw()
                .expect("raw queue");
            assert_eq!(queued.len(), 1);
            queued[0].body = None;
            crate::queue::Queue::new(layout.queue_file.clone())
                .save(queued.iter())
                .expect("mark body uploaded");
            let flushed = files.flush().expect("land genuine copy");
            assert_eq!(flushed.len(), 1);
            replica.pull();
            if delete_after_landing {
                server.delete_entry("owner", &landed_id);
                replica.pull();
            }
            // Restore `.copy` + `.words` to simulate crash after landing and before unlink.
            std::fs::write(&copy_path, serde_json::to_vec(&copy_draft).expect("json"))
                .expect("restore copy");
            std::fs::write(&words_path, copy_draft.text.as_bytes()).expect("restore words");
            (files, copy_draft, copy_path, words_path)
        };

        // Case 1: `.copy` content replaced before Phase 1 removal -> survives Pass 1, Pass 2, Pass 3!
        {
            let dir = tempfile::tempdir().expect("dir 1");
            let (files, mut copy_draft, copy_path, words_path) = setup_landed_copy(&dir, false);
            let mut hooked = false;
            files
                .place_copies_with_hooks(
                    |_| {
                        hooked = true;
                        copy_draft.text = "different unsaved words".to_owned();
                        std::fs::write(
                            &copy_path,
                            serde_json::to_vec(&copy_draft).expect("serialize replacement"),
                        )
                        .expect("replace copy");
                    },
                    || {},
                )
                .expect("pass 1");
            assert!(hooked);
            for pass in 1..=3 {
                if pass > 1 {
                    files.place_copies().expect("repeated recovery pass");
                }
                assert!(
                    copy_path.is_file(),
                    "replacement .copy must survive recovery pass {pass}"
                );
                assert_eq!(
                    read(&copy_path).expect("read replacement").text,
                    "different unsaved words"
                );
                assert!(
                    words_path.is_file(),
                    ".words must survive recovery pass {pass}"
                );
            }
        }

        // Case 2: `.words` content modified while `.copy` stays unchanged -> survives Pass 1..3!
        {
            let dir = tempfile::tempdir().expect("dir 2");
            let (files, _copy_draft, copy_path, words_path) = setup_landed_copy(&dir, false);
            std::fs::write(&words_path, b"different words bytes on disk").expect("tamper words");
            for pass in 1..=3 {
                files.place_copies().expect("pass with mismatched words");
                assert!(
                    copy_path.is_file(),
                    ".copy must survive when .words content mismatches (pass {pass})"
                );
                assert!(
                    words_path.is_file(),
                    "mismatched .words must survive recovery pass {pass}"
                );
            }
        }

        // Case 3: Genuine copy whose server entry was tombstoned (deleted after landing) STILL
        // cleans up both `.copy` and `.words` cleanly!
        {
            let dir = tempfile::tempdir().expect("dir 3");
            let (files, _copy_draft, copy_path, words_path) = setup_landed_copy(&dir, true);
            files
                .place_copies()
                .expect("clean up genuine tombstoned copy");
            assert!(
                !copy_path.exists(),
                "genuine tombstoned copy must still clean up .copy"
            );
            assert!(
                !words_path.exists(),
                "genuine tombstoned copy must still clean up .words"
            );
        }
    }

    /// Blocker 3 (re-check #9): When a non-ULID `.copy` targets an already-occupied deterministic
    /// `<id>.copy` (whether the destination has identical content, differing content, or is
    /// quarantined, and regardless of directory enumeration order), BOTH the colliding source AND
    /// the occupied destination MUST be excluded from publication and destructive cleanup across
    /// both Pass 1 and Pass 2.
    #[test]
    fn occupied_deterministic_destination_blocks_both_source_and_destination() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        for (legacy_name, differing_dest) in [
            ("00-legacy.copy", false),
            ("zz-legacy.copy", false),
            ("00-legacy.copy", true),
            ("zz-legacy.copy", true),
        ] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let orig_id = server.create_file(
                "owner",
                &root,
                "page.md",
                &format!("sha256:{}", "3".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");

            let source_draft = draft(&orig_id);
            let ulid_name = copy_id(&source_draft);
            let dest_path = drafts_dir.join(format!("{ulid_name}.{ASIDE}"));
            let legacy_path = drafts_dir.join(legacy_name);

            let mut dest_draft = source_draft.clone();
            if differing_dest {
                dest_draft.text = "differing eligible destination text\n".to_owned();
            }
            std::fs::write(&dest_path, serde_json::to_vec(&dest_draft).expect("json"))
                .expect("write eligible destination");
            std::fs::write(
                &legacy_path,
                serde_json::to_vec(&source_draft).expect("json"),
            )
            .expect("write legacy source");

            for pass in 1..=2 {
                files.place_copies().expect("place_copies");
                assert!(
                    files.pending().expect("pending").is_empty(),
                    "neither source nor occupied destination may be published (legacy={legacy_name}, differing={differing_dest}, pass={pass})"
                );
                assert!(
                    legacy_path.is_file() && dest_path.is_file(),
                    "both colliding files must stay preserved (legacy={legacy_name}, differing={differing_dest}, pass={pass})"
                );
                assert_eq!(
                    read(&dest_path).expect("dest readable").text,
                    dest_draft.text,
                    "destination content must remain untouched"
                );
                assert_eq!(
                    read(&legacy_path).expect("source readable").text,
                    source_draft.text,
                    "source content must remain untouched"
                );
            }
        }
    }

    /// Soon #2 (re-check #9): `set_aside_owned` serializes under `files-queue.json.lock` and uses
    /// atomic no-clobber publication so an existing destination `.copy` is never overwritten and
    /// both files remain preserved.
    #[test]
    fn set_aside_owned_preserves_existing_destination_under_queue_lock() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);
        let d = draft("e-set-aside");
        let mut place = drafts.claim_new_place("e-set-aside").expect("claim");
        drafts.save(&mut place, &d).expect("save");
        let src_path = place.path().to_path_buf();

        let dest = drafts.copy_path_for(&d);
        let mut quarantined = d.clone();
        quarantined.ambiguous_owner = true;
        std::fs::write(&dest, serde_json::to_vec(&quarantined).expect("json"))
            .expect("seed existing dest");

        assert_eq!(
            drafts.set_aside_owned(place, &d).expect("returns occupied"),
            SetAside::DestinationOccupied,
            "set_aside_owned must report occupied when destination already exists"
        );
        assert!(read(&dest).expect("dest preserved").ambiguous_owner);
        assert!(src_path.is_file(), "source draft stays preserved");
    }

    /// Blockers 1 & 2 (re-check #10): Mismatched `.words` bytes are never overwritten, never
    /// published mismatched, and never deleted on Phase 2 abort; matching staged `.words` IS
    /// cleaned up on Phase 2 collision abort; and changing `<id>.copy` content before landing
    /// never publishes the changed text under the previous deterministic ID.
    #[test]
    fn words_no_clobber_phase2_verification_and_stale_id_rejection() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        let setup = |dir: &tempfile::TempDir| {
            let state = dir.path().join("state");
            let layout = Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let orig_id = server.create_file(
                "owner",
                &root,
                "page.md",
                &format!("sha256:{}", "2".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let copy_draft = draft(&orig_id);
            let landed_id = copy_id(&copy_draft);
            let drafts_dir = layout.live_drafts_dir();
            std::fs::create_dir_all(&drafts_dir).expect("drafts dir");
            let copy_path = drafts_dir.join(format!("{landed_id}.{ASIDE}"));
            let words_path = copy_path.with_extension(WORDS);
            std::fs::write(&copy_path, serde_json::to_vec(&copy_draft).expect("json"))
                .expect("write genuine copy");
            (
                files, drafts_dir, copy_draft, landed_id, copy_path, words_path,
            )
        };

        // Case 1: Pre-existing different `.words` bytes on an unlanded `.copy` are NEVER
        // overwritten and nothing is published.
        {
            let dir = tempfile::tempdir().expect("dir 1");
            let (files, _drafts_dir, _copy_draft, _id, _copy_path, words_path) = setup(&dir);
            std::fs::write(&words_path, b"other unrecovered bytes").expect("seed words");
            files.place_copies().expect("place");
            assert!(files.pending().expect("pending").is_empty());
            assert_eq!(
                std::fs::read_to_string(&words_path).expect("read words"),
                "other unrecovered bytes"
            );
        }

        // Case 2: `.words` replaced with different bytes AND collision appears between Phase 1 and
        // Phase 2 -> nothing published AND modified `.words` bytes are preserved untouched.
        {
            let dir = tempfile::tempdir().expect("dir 2");
            let (files, drafts_dir, _copy_draft, _id, copy_path, words_path) = setup(&dir);
            files
                .place_copies_with_hooks(
                    |_| panic!("not landed"),
                    || {
                        assert!(words_path.is_file());
                        std::fs::write(&words_path, b"other unrecovered bytes").expect("replace");
                        std::fs::copy(&copy_path, drafts_dir.join("legacy.copy"))
                            .expect("collision");
                    },
                )
                .expect("place");
            assert!(files.pending().expect("pending").is_empty());
            assert_eq!(
                std::fs::read_to_string(&words_path).ok().as_deref(),
                Some("other unrecovered bytes")
            );
        }

        // Case 3: `.words` changed between Phase 1 and Phase 2 (no collision) -> Phase 2 rejects
        // mismatched publication AND preserves the changed `.words` bytes.
        {
            let dir = tempfile::tempdir().expect("dir 3");
            let (files, _drafts_dir, _copy_draft, _id, _copy_path, words_path) = setup(&dir);
            files
                .place_copies_with_hooks(
                    |_| panic!("not landed"),
                    || {
                        std::fs::write(&words_path, b"different bytes").expect("changed");
                    },
                )
                .expect("place");
            assert!(
                files.pending().expect("pending").is_empty(),
                "must never publish mismatched .words source"
            );
            assert_eq!(
                std::fs::read_to_string(&words_path).ok().as_deref(),
                Some("different bytes")
            );
        }

        // Case 4: Collision appears between Phase 1 and Phase 2 while `.words` still holds the
        // exact staged bytes -> nothing published, both `.copy` files preserved, unused `.words`
        // cleaned up.
        {
            let dir = tempfile::tempdir().expect("dir 4");
            let (files, drafts_dir, _copy_draft, _id, copy_path, words_path) = setup(&dir);
            files
                .place_copies_with_hooks(
                    |_| panic!("not landed"),
                    || {
                        std::fs::copy(&copy_path, drafts_dir.join("legacy.copy"))
                            .expect("collision");
                    },
                )
                .expect("place");
            assert!(files.pending().expect("pending").is_empty());
            assert!(copy_path.is_file() && drafts_dir.join("legacy.copy").is_file());
            assert!(!words_path.exists());
        }

        // Case 5 (Blocker 2): Changing `<id>.copy` content before landing MUST NOT publish the
        // changed text under the previous deterministic `id` / `request_id`.
        {
            let dir = tempfile::tempdir().expect("dir 5");
            let (files, _drafts_dir, copy_draft, landed_id, copy_path, words_path) = setup(&dir);
            let mut changed = copy_draft.clone();
            changed.text = "different text".to_owned();
            assert_ne!(copy_id(&changed), landed_id);
            std::fs::write(&copy_path, serde_json::to_vec(&changed).expect("serialize"))
                .expect("write changed");
            files.place_copies().expect("place");
            assert!(
                files.pending().expect("pending").is_empty(),
                "changed .copy must never be queued under prior deterministic id"
            );
            assert!(copy_path.is_file());
            assert!(!words_path.exists());
        }
    }

    /// Blocker 3 (re-check #10): Two identical session drafts for a deleted page colliding on the
    /// same deterministic `.copy` destination MUST NOT abort `settle_live_drafts()` or block
    /// unrelated recoverable copies for other pages from being queued.
    #[test]
    fn duplicate_draft_destination_collision_does_not_block_unrelated_recovery() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        let dir = tempfile::tempdir().expect("tmp");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

        let server = FilesServer::new("alpha");
        let root = server.create_drive("owner", "notes");
        let orig_id = server.create_file(
            "owner",
            &root,
            "page.md",
            &format!("sha256:{}", "2".repeat(64)),
            4,
        );
        let second_id = server.create_file(
            "owner",
            &root,
            "second.md",
            &format!("sha256:{}", "2".repeat(64)),
            4,
        );
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units("alpha", "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let files = Files::new(at, replica.source("alpha"), None, &layout)
            .expect("files")
            .with_receipt_wait(Duration::from_millis(500));
        files.subscribe_drives().expect("drives");
        replica.pull();

        let copy_draft = draft(&orig_id);
        let drafts = LiveDrafts::of(&files);
        let copy_path = drafts.copy_path_for(&copy_draft);

        // Two identical session drafts for `orig_id`.
        let mut place1 = drafts.claim_new_place(&orig_id).expect("claim 1");
        drafts.save(&mut place1, &copy_draft).expect("save 1");
        drop(place1);
        let mut place2 = drafts.claim_new_place(&orig_id).expect("claim 2");
        drafts.save(&mut place2, &copy_draft).expect("save 2");
        drop(place2);

        // Unrelated recoverable conflict copy for `second_id`.
        let mut other = draft(&second_id);
        other.text = "separate conflict".to_owned();
        let other_id = copy_id(&other);
        let other_path = drafts.copy_path_for(&other);
        std::fs::write(
            &other_path,
            serde_json::to_vec(&other).expect("serialize other"),
        )
        .expect("write other");

        server.delete_entry("owner", &orig_id);
        replica.pull();

        let attempts = (0..3)
            .map(|_| files.settle_live_drafts().expect("settle succeeds"))
            .collect::<Vec<_>>();
        assert_eq!(
            attempts,
            vec![1, 1, 1],
            "each sweep must deduplicate entry_ids and count the single occupied draft once"
        );
        assert!(copy_path.is_file(), "first draft set aside cleanly");
        let queued = files.pending().expect("pending");
        assert!(
            queued.iter().any(|item| item.entry_id() == other_id),
            "unrelated conflict copy must still be queued despite duplicate drafts on deleted page"
        );
    }

    /// Blocker 1 (re-check #11): A legacy non-ULID `.copy` whose companion `.words` file holds
    /// different unrecovered bytes MUST NOT be normalized or published, so reopening `Files`
    /// (orphan `.words` cleanup) preserves both the legacy `.copy` and its `.words` bytes intact.
    #[test]
    fn legacy_copy_with_mismatched_words_survives_settle_and_reopen() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        let dir = tempfile::tempdir().expect("temp");
        let layout = Layout::under(dir.path());
        let at = "https://hq.example/";
        let server = FilesServer::new("alpha");
        let root = server.create_drive("owner", "notes");
        let orig = server.create_file(
            "owner",
            &root,
            "page.md",
            &format!("sha256:{}", "2".repeat(64)),
            4,
        );
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units("alpha", "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let open = || {
            Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500))
        };
        let files = open();
        files.subscribe_drives().expect("drives");
        replica.pull();

        let folder = layout.live_drafts_dir();
        std::fs::create_dir_all(&folder).expect("mkdir");
        let legacy = folder.join("legacy.0.copy");
        let words = legacy.with_extension(WORDS);
        let copy_draft = draft(&orig);
        std::fs::write(&legacy, serde_json::to_vec(&copy_draft).expect("serialize")).expect("copy");
        std::fs::write(&words, b"other unrecovered bytes").expect("words");

        files.settle_live_drafts().expect("settle");
        let pending_before = files.pending().expect("pending").len();
        assert!(legacy.is_file(), "legacy .copy must stay in place");
        assert_eq!(pending_before, 0, "mismatched legacy .copy must not queue");
        assert_eq!(
            std::fs::read_to_string(&words).ok().as_deref(),
            Some("other unrecovered bytes")
        );

        drop(files);
        let reopened = open();
        assert_eq!(reopened.pending().expect("pending after reopen").len(), 0);
        assert!(
            legacy.is_file(),
            "legacy .copy must survive reopen without being orphaned"
        );
        assert_eq!(
            std::fs::read_to_string(&words).ok().as_deref(),
            Some("other unrecovered bytes"),
            "mismatched legacy .words must survive reopen orphan cleanup"
        );
    }

    /// E01-REQ-22: If a session's own draft file becomes damaged on disk between saves, the next
    /// save preserves the damaged bytes untouched byte-for-byte, writes the new draft beside it at
    /// a fresh ULID path, updates the session handle, and leaves no orphan lock on the damaged
    /// file.
    #[test]
    fn in_session_damaged_live_draft_survives_byte_for_byte_beside_new_save() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);

        let mut place = drafts.claim_new_place("e-corrupt").expect("claim");
        let damaged_path = place.path().to_path_buf();
        let damaged_lock = draft_lock_path(&damaged_path);
        drafts
            .save(&mut place, &draft("e-corrupt"))
            .expect("first save");

        let damaged_bytes = b"{\"entry_id\":\"e-corrupt\",\"text\":\"half-written".to_vec();
        std::fs::write(&damaged_path, &damaged_bytes).expect("corrupt file in place");
        assert!(matches!(read_state(&damaged_path), DraftRead::Unreadable));

        let mut v2 = draft("e-corrupt");
        v2.text = "fresh words after corruption\n".to_owned();
        drafts
            .save(&mut place, &v2)
            .expect("second save writes beside damaged file");

        let beside_path = place.path().to_path_buf();
        assert_ne!(
            beside_path, damaged_path,
            "second save must move to a fresh path beside the damaged file"
        );
        assert_eq!(
            std::fs::read(&damaged_path).expect("damaged file still present"),
            damaged_bytes,
            "damaged live draft must survive byte-for-byte"
        );
        assert!(
            !damaged_lock.exists(),
            "old lock on preserved damaged draft must be released cleanly"
        );
        assert_eq!(
            read(&beside_path).expect("new draft readable").text,
            "fresh words after corruption\n"
        );

        drop(place);
        let claimed = drafts.of_actor_claimed("e-corrupt", "ana");
        assert_eq!(claimed.drafts.len(), 1);
        assert_eq!(claimed.unreadable, 1);
        assert_eq!(claimed.drafts[0].0.path(), beside_path);
        assert_eq!(claimed.drafts[0].1.text, "fresh words after corruption\n");
        assert!(
            !damaged_lock.exists(),
            "claiming readable drafts must not create an orphan lock on a damaged draft"
        );
    }

    /// E01-REQ-22 + pre-1.8 sealed seam: A `.kseal` companion (in any case, e.g. `.kseal` or
    /// `.KSEAL`) causes `read_state` to return `DraftRead::Unreadable`, `any_kept` to return
    /// `true`, `of_actor_claimed` to count it as unreadable, and `save` to preserve it untouched
    /// while writing new work beside it.
    #[test]
    fn sealed_kseal_companion_in_any_case_is_preserved_beside_new_save() {
        for ending in [keeper_ports::sealed::SEALED_ENDING, ".KSEAL"] {
            let dir = tempfile::tempdir().expect("dir");
            let layout = Layout::under(&dir.path().join("state"));
            let drafts = drafts_of(&layout);

            // Case A: standalone `.json.kseal` with no plain `.json` sibling.
            std::fs::create_dir_all(&drafts.dir).expect("mkdir");
            let plain_standalone = drafts.path("e-sealed");
            let sealed_standalone = append_ending(&plain_standalone, ending);
            let sealed_bytes = b"sealed-ciphertext-placeholder";
            std::fs::write(&sealed_standalone, sealed_bytes).expect("write standalone sealed");

            assert!(any_kept(&layout), "any_kept must see {ending} drafts");
            assert!(matches!(
                read_state(&plain_standalone),
                DraftRead::Unreadable
            ));
            let claimed_only_sealed = drafts.of_actor_claimed("e-sealed", "ana");
            assert!(claimed_only_sealed.drafts.is_empty());
            assert_eq!(claimed_only_sealed.unreadable, 1);

            // Case B: active `OwnedDraft` whose path gets a `.kseal` companion before save.
            let mut place = drafts.claim_new_place("e-sealed").expect("claim");
            let orig_path = place.path().to_path_buf();
            let companion = append_ending(&orig_path, ending);
            std::fs::write(&companion, sealed_bytes).expect("write companion");

            let mut next = draft("e-sealed");
            next.text = "new plain draft beside sealed\n".to_owned();
            drafts
                .save(&mut place, &next)
                .expect("save writes beside sealed companion");
            assert_ne!(place.path(), orig_path);
            assert_eq!(
                std::fs::read(&companion).expect("companion intact"),
                sealed_bytes
            );
            assert_eq!(
                std::fs::read(&sealed_standalone).expect("standalone intact"),
                sealed_bytes
            );

            drop(place);
            let claimed = drafts.of_actor_claimed("e-sealed", "ana");
            assert_eq!(claimed.drafts.len(), 1);
            assert_eq!(claimed.unreadable, 2);
            assert_eq!(claimed.drafts[0].1.text, "new plain draft beside sealed\n");
        }
    }

    /// E01-REQ-22 + symlink safety: On Unix, a symlinked draft file is preserved untouched and new
    /// saves land beside it, a symlinked `live-drafts/` directory fails closed, and newly saved
    /// drafts are written with `0600` mode.
    #[cfg(unix)]
    #[test]
    fn symlinked_draft_and_folder_fail_closed_and_files_use_0600() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        // Case 1: Symlinked draft file at `owned.path()` -> treated as Unreadable, target untouched.
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);
        let outside = dir.path().join("outside-secret.txt");
        std::fs::write(&outside, b"outside data").expect("write outside");

        let mut place = drafts.claim_new_place("e-link").expect("claim");
        let link_path = place.path().to_path_buf();
        symlink(&outside, &link_path).expect("symlink draft");
        assert!(matches!(read_state(&link_path), DraftRead::Unreadable));

        drafts
            .save(&mut place, &draft("e-link"))
            .expect("save beside symlink");
        assert_ne!(place.path(), link_path);
        assert_eq!(
            std::fs::read(&outside).expect("outside untouched"),
            b"outside data"
        );
        let mode = std::fs::symlink_metadata(place.path())
            .expect("saved meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "live draft must be written 0600");

        // Case 2: Symlinked `live-drafts/` directory -> fails closed on read and write.
        let dir2 = tempfile::tempdir().expect("dir 2");
        let layout2 = Layout::under(&dir2.path().join("state"));
        let drafts2 = drafts_of(&layout2);
        let decoy = dir2.path().join("decoy-dir");
        std::fs::create_dir_all(&decoy).expect("mkdir decoy");
        std::fs::create_dir_all(drafts2.dir.parent().expect("parent")).expect("mkdir files");
        symlink(&decoy, &drafts2.dir).expect("symlink live-drafts");

        assert!(matches!(
            read_state(&drafts2.path("e-dirlink")),
            DraftRead::Unreadable
        ));
        let claimed = drafts2.of_actor_claimed("e-dirlink", "ana");
        assert!(claimed.drafts.is_empty());
        assert_eq!(claimed.unreadable, 1);
        assert!(
            drafts2.claim_new_place("e-dirlink").is_err(),
            "claim_new_place must refuse symlinked live-drafts directory"
        );
        assert!(
            std::fs::read_dir(&decoy)
                .expect("read decoy")
                .next()
                .is_none(),
            "nothing may be written through symlinked live-drafts"
        );
    }

    /// Bloker 1 (E01-REQ-22): `OwnedDraft::remove` (called when server arrivals complete, on
    /// domain departure, or on save error cleanup) must NEVER unlink a damaged or `.kseal`/`.KSEAL`
    /// protected draft file — it releases only `.lock` and preserves the draft byte-for-byte.
    #[test]
    fn owned_draft_remove_preserves_damaged_and_kseal_draft_byte_for_byte() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let drafts = drafts_of(&layout);

        // Case 1: Draft becomes damaged in place, then session removes it (e.g. server arrival).
        let mut place_damaged = drafts.claim_new_place("e-arrived-corrupt").expect("claim");
        let damaged_path = place_damaged.path().to_path_buf();
        let damaged_lock = draft_lock_path(&damaged_path);
        drafts
            .save(&mut place_damaged, &draft("e-arrived-corrupt"))
            .expect("save");
        let damaged_bytes = b"{\"entry_id\":\"e-arrived-corrupt\",\"text\":\"truncated".to_vec();
        std::fs::write(&damaged_path, &damaged_bytes).expect("corrupt");
        place_damaged.remove();
        assert_eq!(
            std::fs::read(&damaged_path).expect("damaged file survives remove"),
            damaged_bytes
        );
        assert!(!damaged_lock.exists(), "lock released cleanly");

        // Case 2: `.KSEAL` companion appears beside draft, then session removes it.
        let mut place_sealed = drafts.claim_new_place("e-arrived-sealed").expect("claim");
        let plain_path = place_sealed.path().to_path_buf();
        let sealed_lock = draft_lock_path(&plain_path);
        drafts
            .save(&mut place_sealed, &draft("e-arrived-sealed"))
            .expect("save");
        let plain_bytes = std::fs::read(&plain_path).expect("plain bytes");
        let companion = append_ending(&plain_path, ".KSEAL");
        let sealed_bytes = b"sealed-ciphertext-bytes".to_vec();
        std::fs::write(&companion, &sealed_bytes).expect("write .KSEAL");
        place_sealed.remove();
        assert_eq!(
            std::fs::read(&plain_path).expect("plain file survives beside .KSEAL"),
            plain_bytes
        );
        assert_eq!(
            std::fs::read(&companion).expect(".KSEAL survives remove"),
            sealed_bytes
        );
        assert!(!sealed_lock.exists(), "lock released cleanly");
    }

    /// Bloker 2 (E01-REQ-22): Single-domain departure cleanup (`local::leave`) must NEVER delete
    /// standalone `.kseal`/`.KSEAL` drafts, drafts with a `.KSEAL` companion, or truncated JSON
    /// drafts that contain only header fields (`{"domain":"alpha","membership":0}`).
    #[test]
    fn departure_cleanup_preserves_kseal_and_partial_live_drafts() {
        // Case A: Standalone `.kseal` and `.KSEAL` survive single-domain leave.
        for ending in [keeper_ports::sealed::SEALED_ENDING, ".KSEAL"] {
            let dir = tempfile::tempdir().expect("dir");
            let layout = Layout::under(&dir.path().join("state"));
            let _ = drafts_of(&layout);
            let folder = layout.live_drafts_dir();
            std::fs::create_dir_all(&folder).expect("mkdir");
            std::fs::create_dir_all(&layout.cache_dir).expect("mkdir cache");
            std::fs::create_dir_all(&layout.plans_dir).expect("mkdir plans");
            std::fs::write(layout.cache_dir.join("cached"), b"cache").expect("write cache");
            std::fs::write(layout.plans_dir.join("plan"), b"plan").expect("write plan");
            let sealed_path = folder.join(format!("deadbeef.json{ending}"));
            let sealed_bytes = b"sealed-standalone";
            std::fs::write(&sealed_path, sealed_bytes).expect("write sealed");

            crate::local::leave(&layout, "https://hq.example/", "alpha").expect("leave ok");
            assert_eq!(
                std::fs::read(&sealed_path).expect("standalone sealed draft survives leave"),
                sealed_bytes
            );
            assert!(
                !layout.cache_dir.exists(),
                "standalone {ending} must not block single-domain cache/ cleanup"
            );
            assert!(
                !layout.plans_dir.exists(),
                "standalone {ending} must not block single-domain plans/ cleanup"
            );
        }

        // Case B: Partial JSON containing only header fields (`domain`, `membership`) is
        // rejected as unreadable (never mistaken for a complete LiveDraft and never deleted).
        let dir = tempfile::tempdir().expect("dir partial");
        let layout = Layout::under(&dir.path().join("state"));
        let _ = drafts_of(&layout);
        let folder = layout.live_drafts_dir();
        std::fs::create_dir_all(&folder).expect("mkdir");
        let partial_path = folder.join("partial.json");
        let partial_bytes = br#"{"domain":"alpha","membership":0}"#;
        std::fs::write(&partial_path, partial_bytes).expect("write partial");
        assert!(
            crate::local::leave(&layout, "https://hq.example/", "alpha").is_err(),
            "leave must fail closed on partial/truncated LiveDraft"
        );
        assert_eq!(
            std::fs::read(&partial_path).expect("partial draft survives untouched"),
            partial_bytes
        );

        // Case C: Valid JSON with a `.KSEAL` companion beside it is NOT deleted by leave.
        let dir2 = tempfile::tempdir().expect("dir companion");
        let layout2 = Layout::under(&dir2.path().join("state"));
        let drafts2 = drafts_of(&layout2);
        let mut place = drafts2.claim_new_place("e-companion-leave").expect("claim");
        let plain = place.path().to_path_buf();
        drafts2
            .save(&mut place, &draft("e-companion-leave"))
            .expect("save");
        drop(place);
        let companion = append_ending(&plain, ".KSEAL");
        std::fs::write(&companion, b"sealed-twin").expect("write companion");
        assert!(
            crate::local::leave(&layout2, "https://hq.example/", "alpha").is_err(),
            "leave must fail closed when a .KSEAL companion stands beside a draft"
        );
        assert!(plain.is_file(), "plain draft preserved beside .KSEAL");
        assert_eq!(
            std::fs::read(&companion).expect("companion intact"),
            b"sealed-twin"
        );
    }
}
