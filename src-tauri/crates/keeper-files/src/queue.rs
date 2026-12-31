//! The puts waiting for their commit, kept in one device-local JSON file
//! beside the replica (never in it), rewritten whole and renamed into
//! place, so a quit process loses none. Each keeps the request id it was
//! given when it was queued: sending it again is answered from the
//! server's receipt, never applied twice.

use std::path::{Path, PathBuf};

use keeper_ports::transfer::{PlacementPlan, StagedPut, UploadTarget};
use serde::{Deserialize, Serialize};

use crate::local::laid_by::LaidBy;
use crate::FilesError;

/// What a waiting put writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PendingOp {
    /// A new file `entry_id` named `name` in folder `parent_id`.
    Create {
        entry_id: String,
        parent_id: String,
        name: String,
    },
    /// New bytes for file `entry_id` at `expected_revision`.
    Replace {
        entry_id: String,
        expected_revision: String,
        /// Its folder and name when the put was planned: a conflict copy
        /// lands beside it.
        parent_id: String,
        name: String,
    },
}

impl PendingOp {
    pub(crate) fn upload_target(&self) -> UploadTarget<'_> {
        match self {
            Self::Create {
                parent_id, name, ..
            } => UploadTarget::Create { parent_id, name },
            Self::Replace { entry_id, .. } => UploadTarget::Replace { entry_id },
        }
    }
}

/// Older queues used a path here (or null once ready to name). A placement
/// record is distinct: its source may no longer exist and must never be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PendingBody {
    Source(PathBuf),
    Placement {
        plan: PlacementPlan,
        bytes_sent: u64,
        parts_sent: u32,
        parts_skipped: u32,
    },
}

impl PendingBody {
    pub(crate) fn after_stage(stage: StagedPut) -> (String, u64, Option<Self>) {
        let upload = stage.upload;
        let body = stage.placement.map(|plan| Self::Placement {
            plan,
            bytes_sent: upload.bytes_sent,
            parts_sent: upload.parts_sent,
            parts_skipped: upload.parts_skipped,
        });
        (upload.content_id, upload.size, body)
    }
}

/// A waiting `Create` whose name is already held on the server by an entry
/// this replica has not received yet (a short race or a replica hole): it
/// waits quietly here instead of minting repeated conflict copies. An older
/// keeper passes this by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnseenHolder {
    /// The live entry id reported in the server's conflict receipt (`detail.entity_id`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_id: Option<String>,
    /// When this device first observed the unseen holder (or last re-probed when `holder_id` is absent), in epoch ms.
    pub since_ms: i64,
    /// Snapshot of non-live rows at `(parent_id, fold)` when `holder_id` is `None`,
    /// so only newly arrived non-live rows trigger an early re-probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_live_mark: Option<String>,
}

/// One put waiting for its commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub request_id: String,
    pub drive: String,
    pub op: PendingOp,
    pub content_id: String,
    pub size: u64,
    pub mtime_ms: Option<i64>,
    /// `None` only once ready for command submission.
    pub body: Option<PendingBody>,
    /// The entry this put is a conflict copy of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    /// The conflict copy takes the original's own name and folder: the
    /// original was deleted elsewhere, and a change beats a delete (119.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recreates: bool,
    /// What the server last answered when it refused this conflict copy or
    /// re-created file (119.3), or why its file's mark was not taken away. It stays in the queue and is sent again by
    /// every flush: the person's bytes are never settled away, and the
    /// card names the path while it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// Keeper's own editor wrote these bytes ([`crate::editor`]). A put that
    /// does not say so, an older keeper's too, takes the mark of the person's
    /// own writing off its file before it sends anything.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub written: bool,
    /// The server took these bytes, and the mark that they are the person's
    /// own may stand over them: nothing is sent any more, and the put is let
    /// go of only once that mark is off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub landed: bool,
    /// The domain that queued this put, when written with membership tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The membership generation (`departures` count) of this domain when this put was queued.
    /// `None` only on queues written before membership generations existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<i64>,
    /// Set durably when a departing domain in a shared layout observes an unstamped put whose
    /// ownership is ambiguous across domains. Permanently prevents any remaining domain from
    /// adopting, sending, deleting, or restamping it after one domain's ownership rows go away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_owner: bool,
    /// Refused without a decision, and asked again later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Again>,
    /// A person typed these bytes in keeper's own window, over whosever text:
    /// `written` says only that all of it is theirs. Nothing passes them in
    /// silence. An older keeper passes this by.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed: bool,
    /// A `Create` the server answered with a name conflict whose live holder
    /// this replica has not received yet: it waits quietly here until that
    /// entry arrives rather than minting conflict copies in a loop. An older
    /// keeper passes this by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unseen_holder: Option<UnseenHolder>,
}

impl Pending {
    /// The entry the put writes.
    #[must_use]
    pub fn entry_id(&self) -> &str {
        match &self.op {
            PendingOp::Create { entry_id, .. } | PendingOp::Replace { entry_id, .. } => entry_id,
        }
    }

    /// The folder and name the put was planned under.
    #[must_use]
    pub fn place(&self) -> (&str, &str) {
        match &self.op {
            PendingOp::Create {
                parent_id, name, ..
            }
            | PendingOp::Replace {
                parent_id, name, ..
            } => (parent_id, name),
        }
    }

    /// Whether `self` and `other` represent the same logical queued state (ignoring the `domain`
    /// and `membership` stamps added on persistence). Used as a Compare-And-Swap guard in
    /// [`Queue::settle`] so a flusher holding a stale `Source` snapshot cannot delete or overwrite
    /// an entry another flusher already advanced (for example to `Placement` or `None`).
    pub(crate) fn same_state(&self, other: &Self) -> bool {
        self.request_id == other.request_id
            && self.drive == other.drive
            && self.op == other.op
            && self.content_id == other.content_id
            && self.size == other.size
            && self.mtime_ms == other.mtime_ms
            && self.body == other.body
            && self.conflict_of == other.conflict_of
            && self.recreates == other.recreates
            && self.refused == other.refused
            && self.written == other.written
            && self.landed == other.landed
            && self.ambiguous_owner == other.ambiguous_owner
            && self.again == other.again
            && self.typed == other.typed
            && self.unseen_holder == other.unseen_holder
    }

    /// Whether there are words in it that a person typed in keeper.
    pub(crate) fn is_typed(&self) -> bool {
        self.typed || self.written
    }

    /// What it is noted by where a stop left its bytes nowhere else
    /// ([`crate::local::LocalStore::last_copies`]).
    pub(crate) fn as_copy(&self) -> crate::local::held::LastCopy {
        (self.entry_id().to_owned(), self.content_id.clone())
    }

    /// Whether nothing of it can have been accepted: refused for good under
    /// its last request, and not sent since.
    pub(crate) fn is_refused_for_good(&self) -> bool {
        self.again.as_ref().is_some_and(|again| again.unsent)
    }
}

/// The pause after the first refusal that decided nothing; it doubles with each.
const FIRST_PAUSE_MS: i64 = 60_000;
/// The longest pause.
const LONGEST_PAUSE_MS: i64 = 60 * 60_000;
/// From this many refusals on, or this long after the first, the person hears.
pub(crate) const TOLD_AFTER: u32 = 3;
const TOLD_AFTER_MS: i64 = 10 * 60_000;

/// Whether trouble that came `times` times since `since_ms` is no passing one.
pub(crate) fn lasts(times: u32, since_ms: i64, now_ms: i64) -> bool {
    times >= TOLD_AFTER || now_ms.saturating_sub(since_ms) >= TOLD_AFTER_MS
}

/// A waiting put the server refused without deciding about it (a validator of
/// its own that failed, a code keeper does not know): it is asked again after
/// a pause. An older keeper passes this by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Again {
    /// The server's word.
    pub code: String,
    /// How often it was refused so, and since when (epoch ms).
    pub times: u32,
    pub since_ms: i64,
    /// Not asked again before this (epoch ms).
    pub at_ms: i64,
    /// Its request is a new one that never went out: nothing of this put can
    /// have been accepted. Taken off before the request goes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsent: bool,
}

impl Again {
    /// After one more refusal at `now_ms`, `before` being what came of the
    /// earlier ones. The put gets a new request with it.
    pub(crate) fn after(before: Option<&Self>, code: String, now_ms: i64) -> Self {
        let earlier = before.map_or(0, |again| again.times);
        let pause = (FIRST_PAUSE_MS << earlier.min(6)).min(LONGEST_PAUSE_MS);
        Self {
            code,
            times: earlier.saturating_add(1),
            since_ms: before.map_or(now_ms, |again| again.since_ms),
            at_ms: now_ms.saturating_add(pause),
            unsent: true,
        }
    }

    /// Whether its pause still lasts. A clock put back does not stretch it.
    pub(crate) fn pauses(&self, now_ms: i64) -> bool {
        (1..=LONGEST_PAUSE_MS).contains(&self.at_ms.saturating_sub(now_ms))
    }

    /// Whether the person is to hear of it by now.
    pub(crate) fn lasts(&self, now_ms: i64) -> bool {
        lasts(self.times, self.since_ms, now_ms)
    }
}

/// Whether `file`'s open descriptor still refers to the live directory entry at `path` on Unix.
#[cfg(unix)]
pub(crate) fn same_inode(file: &std::fs::File, path: &std::path::Path) -> bool {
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
pub(crate) fn same_inode(_file: &std::fs::File, _path: &std::path::Path) -> bool {
    true
}

/// Unlink an unused companion `.lock` file only while holding its exclusive non-blocking lock on
/// the verified live inode and confirming `guard_path` does not exist.
pub(crate) fn try_remove_unused_lock(lock_path: &std::path::Path, guard_path: &std::path::Path) {
    let Ok(file) = std::fs::OpenOptions::new().write(true).open(lock_path) else {
        return;
    };
    if file.try_lock().is_ok() && same_inode(&file, lock_path) && !guard_path.exists() {
        let _ = std::fs::remove_file(lock_path);
    }
    drop(file);
}

/// Exclusive cross-process file lock for serializing queue read-modify-writes and domain
/// departure/rejoin purges. The lock file itself is never unlinked so its inode stays stable.
pub(crate) struct QueueLock(#[allow(dead_code)] Option<std::fs::File>);

#[cfg(test)]
type FindCurrentHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
static FIND_CURRENT_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, FindCurrentHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Test-only one-shot guard firing inside `Queue::find_current()` after the initial unlocked
/// `load_raw()` observes an unstamped entry and before acquiring `files-queue.json.lock`.
#[cfg(test)]
pub(crate) struct FindCurrentHookGuard(PathBuf);

#[cfg(test)]
impl FindCurrentHookGuard {
    pub(crate) fn on(queue_file: &std::path::Path, hook: impl FnOnce() + Send + 'static) -> Self {
        let key = std::fs::canonicalize(queue_file).unwrap_or_else(|_| queue_file.to_path_buf());
        FIND_CURRENT_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), Box::new(hook));
        Self(key)
    }
}

#[cfg(test)]
impl Drop for FindCurrentHookGuard {
    fn drop(&mut self) {
        FIND_CURRENT_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

#[cfg(test)]
fn fire_find_current_hook(queue_file: &std::path::Path) {
    let key = std::fs::canonicalize(queue_file).unwrap_or_else(|_| queue_file.to_path_buf());
    let hook = FIND_CURRENT_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&key);
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
static CLAIM_LEGACY_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, FindCurrentHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Test-only one-shot guard firing right before `Queue::claim_legacy_put()` acquires
/// `files-queue.json.lock`.
#[cfg(test)]
pub(crate) struct ClaimLegacyHookGuard(PathBuf);

#[cfg(test)]
impl ClaimLegacyHookGuard {
    pub(crate) fn on(queue_file: &std::path::Path, hook: impl FnOnce() + Send + 'static) -> Self {
        let key = std::fs::canonicalize(queue_file).unwrap_or_else(|_| queue_file.to_path_buf());
        CLAIM_LEGACY_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), Box::new(hook));
        Self(key)
    }
}

#[cfg(test)]
impl Drop for ClaimLegacyHookGuard {
    fn drop(&mut self) {
        CLAIM_LEGACY_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

#[cfg(test)]
fn fire_claim_legacy_hook(queue_file: &std::path::Path) {
    let key = std::fs::canonicalize(queue_file).unwrap_or_else(|_| queue_file.to_path_buf());
    let hook = CLAIM_LEGACY_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&key);
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
static AFTER_CLAIM_LEGACY_HOOKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, FindCurrentHook>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Test-only one-shot guard firing right after `Queue::claim_legacy_put()` commits and releases
/// `files-queue.json.lock`.
#[cfg(test)]
pub(crate) struct AfterClaimLegacyHookGuard(PathBuf);

#[cfg(test)]
impl AfterClaimLegacyHookGuard {
    pub(crate) fn on(queue_file: &std::path::Path, hook: impl FnOnce() + Send + 'static) -> Self {
        let key = std::fs::canonicalize(queue_file).unwrap_or_else(|_| queue_file.to_path_buf());
        AFTER_CLAIM_LEGACY_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), Box::new(hook));
        Self(key)
    }
}

#[cfg(test)]
impl Drop for AfterClaimLegacyHookGuard {
    fn drop(&mut self) {
        AFTER_CLAIM_LEGACY_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

#[cfg(test)]
fn fire_after_claim_legacy_hook(queue_file: &std::path::Path) {
    let key = std::fs::canonicalize(queue_file).unwrap_or_else(|_| queue_file.to_path_buf());
    let hook = AFTER_CLAIM_LEGACY_HOOKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&key);
    if let Some(hook) = hook {
        hook();
    }
}

/// Exclusive cross-process file lock for serializing staging, handoff recovery, and destructive
/// settlement of one queued `request_id`. Always acquired OUTSIDE [`QueueLock`].
pub(crate) struct RequestLock {
    path: PathBuf,
    file: Option<std::fs::File>,
}

impl RequestLock {
    /// Remove the per-request lock file while holding its verified exclusive lock, after the
    /// request has been removed from `files-queue.json` and its handoff has been released.
    pub(crate) fn remove(self) {
        let _ = std::fs::remove_file(&self.path);
        drop(self.file);
    }
}

const MAX_REQUEST_LOCK_RETRIES: usize = 16;

/// Acquire the exclusive cross-process lifecycle lock beside `queue_file`.
pub(crate) fn lock_queue_file(queue_file: &std::path::Path) -> Result<QueueLock, FilesError> {
    let fail = |error: std::io::Error| FilesError::storage("queue lock", &error);
    if let Some(dir) = queue_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(queue_file.with_added_extension("lock"))
        .map_err(fail)?;
    match file.lock() {
        Ok(()) => Ok(QueueLock(Some(file))),
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            tracing::warn!(%error, "files: queue lock unsupported on this volume");
            Ok(QueueLock(None))
        }
        Err(error) => Err(fail(error)),
    }
}

/// Where `file` lies now, if it is not there any more and the app's data has another path since. An
/// iPhone gives an app another one with an update, and a build with another signature may take
/// keeper's own data into a folder of its own. So each folder that has the name of one keeper is in
/// now, the one of its `state` or `tmp` and `Library` beside it, is looked for under that one.
///
/// The queue is read all the time, also while the disk of a person's file is away and does not answer.
/// So names are compared first, then keeper's own side is asked, and the old folder last.
fn moved_with_the_app(file: &Path, state: &Path, tmp: &Path) -> Option<PathBuf> {
    let library = tmp.with_file_name("Library");
    for new in state.ancestors().chain([tmp, library.as_path()]) {
        let Some(name) = new.file_name() else {
            continue;
        };
        for old in file.ancestors().skip(1) {
            if old == new || old.file_name() != Some(name) {
                continue;
            }
            let now = new.join(file.strip_prefix(old).ok()?);
            // One that cannot be asked about is not gone.
            if now.is_file() && matches!(old.try_exists(), Ok(false)) {
                return Some(now);
            }
        }
    }
    None
}

/// The queue's file.
#[derive(Debug, Clone)]
pub struct Queue {
    file: PathBuf,
    membership: Option<crate::Membership>,
}

impl Queue {
    #[must_use]
    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            membership: None,
        }
    }

    /// Written only as long as the domain is held: what waited when it was left is laid by, and goes
    /// out when the domain is joined again ([`crate::local::clear_left`]).
    #[must_use]
    pub(crate) fn of(mut self, membership: crate::Membership) -> Self {
        self.membership = Some(membership);
        self
    }

    fn acquire_lock(&self) -> Result<QueueLock, FilesError> {
        lock_queue_file(&self.file)
    }

    /// Cross-process lock file path for one queued `request_id`.
    pub(crate) fn request_lock_path(&self, request_id: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        self.file
            .with_added_extension(format!("{:x}.lock", Sha256::digest(request_id.as_bytes())))
    }

    /// Acquire the exclusive cross-process lock for `request_id`, verifying on Unix that the
    /// locked descriptor refers to the live directory entry inode. Must be acquired OUTSIDE
    /// [`QueueLock`].
    pub(crate) fn lock_request(&self, request_id: &str) -> Result<RequestLock, FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("request lock", &error);
        if let Some(dir) = self.file.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let path = self.request_lock_path(request_id);
        for _ in 0..MAX_REQUEST_LOCK_RETRIES {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map_err(fail)?;
            match file.lock() {
                Ok(()) => {
                    if same_inode(&file, &path) {
                        return Ok(RequestLock {
                            path,
                            file: Some(file),
                        });
                    }
                    drop(file);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                    tracing::warn!(%error, "files: request lock unsupported on this volume");
                    return Ok(RequestLock { path, file: None });
                }
                Err(error) => return Err(fail(error)),
            }
        }
        Err(FilesError::Storage(
            "request lock: could not stabilize lock file inode".into(),
        ))
    }

    /// Non-blocking version of [`Self::lock_request`]: returns `Ok(Some(lock))` if the exclusive
    /// per-request lock on the verified live inode was acquired immediately, or `Ok(None)` if
    /// another flusher currently holds it. Safe to call while holding [`QueueLock`] because it
    /// never blocks.
    pub(crate) fn try_lock_request(
        &self,
        request_id: &str,
    ) -> Result<Option<RequestLock>, FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("request lock", &error);
        if let Some(dir) = self.file.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let path = self.request_lock_path(request_id);
        for _ in 0..MAX_REQUEST_LOCK_RETRIES {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map_err(fail)?;
            match file.try_lock() {
                Ok(()) => {
                    if same_inode(&file, &path) {
                        return Ok(Some(RequestLock {
                            path,
                            file: Some(file),
                        }));
                    }
                    drop(file);
                }
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(error))
                    if error.kind() == std::io::ErrorKind::Unsupported =>
                {
                    tracing::warn!(%error, "files: request lock unsupported on this volume");
                    return Ok(Some(RequestLock { path, file: None }));
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(fail(error)),
            }
        }
        Ok(None)
    }

    /// Re-read the live queue entry for `request_id` (filtered by this queue's domain and
    /// membership generation). Used under [`RequestLock`] to revalidate state before staging or
    /// settlement. Whenever unstamped entries are present, acquires `files-queue.json.lock`,
    /// rereads from disk, and classifies ownership under that lock.
    pub(crate) fn find_current(&self, request_id: &str) -> Result<Option<Pending>, FilesError> {
        let list = self.load_with_hook(|| {
            #[cfg(test)]
            fire_find_current_hook(&self.file);
        })?;
        Ok(list
            .into_iter()
            .find(|pending| pending.request_id == request_id))
    }

    /// Like [`Self::find_current`], when the caller already holds [`QueueLock`]
    /// (`files-queue.json.lock`).
    #[allow(dead_code)]
    pub(crate) fn find_current_locked(
        &self,
        request_id: &str,
    ) -> Result<Option<Pending>, FilesError> {
        Ok(self
            .load_locked()?
            .into_iter()
            .find(|pending| pending.request_id == request_id))
    }

    /// Kept beside the queue, including offline, and isolated from other requests
    /// for the same bytes or target. A queue field is never a pathname component.
    pub(crate) fn handoff(&self, request_id: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        self.file.with_added_extension(format!(
            "{:x}.handoff",
            Sha256::digest(request_id.as_bytes())
        ))
    }

    pub(crate) fn release_handoff(path: &std::path::Path) -> Result<(), FilesError> {
        match std::fs::remove_file(path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    let parent = path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(std::path::Path::new("."));
                    #[cfg(test)]
                    crate::folder::seam::synced(parent);
                    std::fs::File::open(parent)
                        .and_then(|dir| dir.sync_all())
                        .map_err(|e| FilesError::storage("release staged handoff", &e))?;
                }
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(FilesError::storage("release staged handoff", &e)),
        }
    }

    /// Every entry stored in the queue file without membership filtering.
    pub(crate) fn load_raw(&self) -> Result<Vec<Pending>, FilesError> {
        let mut all: Vec<Pending> = match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| FilesError::Storage(format!("queue: {error}")))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(FilesError::storage("queue", &error)),
        };
        // A body is named by its whole path, and what is not found there is over, with the only bytes
        // of a save that no drive's folder has. Whether what is found elsewhere has the bytes that
        // were queued is asked before they go.
        let state = self.file.parent().unwrap_or(Path::new(""));
        for pending in &mut all {
            if let Some(PendingBody::Source(file)) = &mut pending.body {
                if let Some(now) = moved_with_the_app(file, state, &std::env::temp_dir()) {
                    *file = now;
                }
            }
        }
        Ok(all)
    }

    /// Every entry stored in the queue file without membership filtering, refusing symlinks.
    pub(crate) fn load_raw_nofollow(&self) -> Result<Vec<Pending>, FilesError> {
        let Some(bytes) = crate::local::laid_by::read_nofollow_optional(&self.file)? else {
            return Ok(Vec::new());
        };
        let mut all: Vec<Pending> = serde_json::from_slice(&bytes)
            .map_err(|error| FilesError::Storage(format!("queue: {error}")))?;
        let state = self.file.parent().unwrap_or(Path::new(""));
        for pending in &mut all {
            if let Some(PendingBody::Source(file)) = &mut pending.body {
                if let Some(now) = moved_with_the_app(file, state, &std::env::temp_dir()) {
                    *file = now;
                }
            }
        }
        Ok(all)
    }

    /// Every entry stored in the queue file without taking locks, creating files, or following
    /// symlinks at the queue file itself. Read-only, for close checks
    /// ([`crate::Layout::waiting_file_requests`]).
    pub(crate) fn load_readonly_contained(&self) -> Result<Vec<Pending>, FilesError> {
        let Some(bytes) = read_file_contained_optional(&self.file)
            .map_err(|error| FilesError::storage("queue", &error))?
        else {
            return Ok(Vec::new());
        };
        let mut all: Vec<Pending> = serde_json::from_slice(&bytes)
            .map_err(|error| FilesError::Storage(format!("queue: {error}")))?;
        let state = self.file.parent().unwrap_or(Path::new(""));
        for pending in &mut all {
            if let Some(PendingBody::Source(file)) = &mut pending.body {
                if let Some(now) = moved_with_the_app(file, state, &std::env::temp_dir()) {
                    *file = now;
                }
            }
        }
        Ok(all)
    }

    fn layout_for_check(&self) -> crate::Layout {
        let state_dir = self
            .file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        crate::Layout::under(state_dir)
    }

    fn entry_owned_by(
        &self,
        pending: &Pending,
        store: &crate::local::LocalStore,
        is_shared: bool,
    ) -> bool {
        if pending.ambiguous_owner {
            return false;
        }
        match pending.domain.as_deref() {
            Some(entry_domain) => entry_domain == store.domain(),
            None => {
                let Some(state_dir) = self.file.parent() else {
                    return !is_shared;
                };
                crate::local::classify_unstamped(
                    state_dir,
                    store,
                    is_shared,
                    Some(&pending.request_id),
                    pending.entry_id(),
                    Some(pending.place().0),
                ) == crate::local::LegacyOwnership::Mine
            }
        }
    }

    fn filter_loaded(&self, all: Vec<Pending>) -> Vec<Pending> {
        let Some(membership) = &self.membership else {
            return all;
        };
        let current = membership.departures();
        let has_unstamped = all
            .iter()
            .any(|pending| pending.domain.is_none() && !pending.ambiguous_owner);
        let is_shared = has_unstamped
            && crate::local::is_shared_layout(&self.layout_for_check(), membership.local());
        all.into_iter()
            .filter(|pending| {
                self.entry_owned_by(pending, membership.local(), is_shared)
                    && crate::membership_matches(pending.membership, false, current)
            })
            .collect()
    }

    /// Every waiting put of this domain and membership generation, oldest first.
    /// In shared layouts, unstamped (`domain: None`) entries without positive ownership evidence
    /// for this domain are skipped untouched. Whenever any unstamped entry requires ownership
    /// classification, acquires `files-queue.json.lock`, rereads from disk, and classifies
    /// atomically against concurrent departure fencing.
    pub fn load(&self) -> Result<Vec<Pending>, FilesError> {
        self.load_with_hook(|| {})
    }

    /// Like [`Self::load`], when the caller already holds [`QueueLock`] (`files-queue.json.lock`).
    pub(crate) fn load_locked(&self) -> Result<Vec<Pending>, FilesError> {
        let all = self.load_raw()?;
        Ok(self.filter_loaded(all))
    }

    fn load_with_hook(
        &self,
        before_unstamped_lock: impl FnOnce(),
    ) -> Result<Vec<Pending>, FilesError> {
        let all = self.load_raw()?;
        if self.membership.is_none() {
            return Ok(all);
        }
        let has_unclassified_unstamped = all
            .iter()
            .any(|pending| pending.domain.is_none() && !pending.ambiguous_owner);
        if has_unclassified_unstamped {
            before_unstamped_lock();
            let _lock = lock_queue_file(&self.file)?;
            return self.load_locked();
        }
        Ok(self.filter_loaded(all))
    }

    /// Lay by what waits of `store`'s domain (when `stale_before` is `Some(generation)`, only
    /// entries from before `generation`; when `None`, every entry owned by `store.domain()` while
    /// the domain is still marked left), with the bytes in the cache, which goes next. The caller
    /// holds [`QueueLock`], and the domain has this queue to itself. The puts themselves are taken
    /// out by [`Self::purge_domain_entries_locked`].
    pub(crate) fn lay_by_locked(
        &self,
        store: &crate::local::LocalStore,
        stale_before: Option<i64>,
    ) -> Result<(), FilesError> {
        let mut waiting = self.load_raw()?;
        waiting.retain(|put| {
            !put.ambiguous_owner
                && put.domain.as_deref().is_none_or(|d| d == store.domain())
                && stale_before
                    .is_none_or(|generation| crate::membership_is_stale(put.membership, generation))
        });
        if !waiting.is_empty() {
            store.clear_ended_whole()?;
        }
        LaidBy::of_store(&self.layout_for_check(), store).take_puts(&waiting, false)
    }

    /// Lay by the puts of an earlier membership that are found in the queue of this one: somebody
    /// late wrote them. The cache is this membership's, so their bytes are copied out of it.
    fn lay_stale_by(&self, stale: &[Pending]) -> Result<(), FilesError> {
        if stale.is_empty() {
            return Ok(());
        }
        self.membership.as_ref().map_or(Ok(()), |membership| {
            membership.local().clear_ended_whole()?;
            LaidBy::of_store(&self.layout_for_check(), membership.local()).take_puts(stale, true)
        })
    }

    /// Purge entries owned by `store.domain()` while the caller already holds [`QueueLock`].
    /// They are laid by first.
    /// When `stale_before` is `Some(generation)`, removes only entries with
    /// `membership_is_stale(entry.membership, generation)`; when `None` (during `fence_left`),
    /// removes all entries positively owned by `store.domain()`.
    ///
    /// When `mark_ambiguous` is `true`, any unstamped entry in a shared layout whose ownership is
    /// [`crate::local::LegacyOwnership::Ambiguous`] is durably stamped `ambiguous_owner = true`
    /// before this domain's ownership evidence is deleted, so no remaining sibling can adopt it
    /// afterwards. When `remove_if_empty` is `true` (confirmed unshared single-domain departure),
    /// unlinks `files-queue.json` if nothing remains.
    pub(crate) fn purge_domain_entries_locked(
        &self,
        store: &crate::local::LocalStore,
        is_shared: bool,
        stale_before: Option<i64>,
        mark_ambiguous: bool,
        remove_if_empty: bool,
        drafts_dir: &std::path::Path,
    ) -> Result<usize, FilesError> {
        let raw = self.load_raw()?;
        if raw.is_empty() {
            if remove_if_empty && !is_shared {
                match std::fs::remove_file(&self.file) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(FilesError::storage("queue", &error)),
                }
            }
            return Ok(0);
        }
        let state_dir = self.file.parent();
        let mut keep = Vec::with_capacity(raw.len());
        let mut removed = Vec::new();
        let mut marked_ambiguous = false;
        for mut entry in raw {
            if entry.ambiguous_owner {
                keep.push(entry);
                continue;
            }
            let ownership = match entry.domain.as_deref() {
                Some(entry_domain) if entry_domain == store.domain() => {
                    crate::local::LegacyOwnership::Mine
                }
                Some(_) => crate::local::LegacyOwnership::Other,
                None => match state_dir {
                    Some(dir) => crate::local::classify_unstamped(
                        dir,
                        store,
                        is_shared,
                        Some(&entry.request_id),
                        entry.entry_id(),
                        Some(entry.place().0),
                    ),
                    None if !is_shared => crate::local::LegacyOwnership::Mine,
                    None => crate::local::LegacyOwnership::Ambiguous,
                },
            };
            match ownership {
                crate::local::LegacyOwnership::Mine => {
                    let should_remove = match stale_before {
                        Some(generation) => {
                            crate::membership_is_stale(entry.membership, generation)
                        }
                        None => true,
                    };
                    if should_remove {
                        removed.push(entry);
                    } else {
                        keep.push(entry);
                    }
                }
                crate::local::LegacyOwnership::Ambiguous => {
                    if mark_ambiguous {
                        entry.ambiguous_owner = true;
                        marked_ambiguous = true;
                    }
                    keep.push(entry);
                }
                crate::local::LegacyOwnership::Other => {
                    keep.push(entry);
                }
            }
        }
        if removed.is_empty() && !marked_ambiguous {
            return Ok(0);
        }
        if !removed.is_empty() {
            store.clear_ended_whole()?;
        }
        LaidBy::of_store(&self.layout_for_check(), store).take_puts(&removed, is_shared)?;
        if keep.is_empty() && !is_shared {
            match std::fs::remove_file(&self.file) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(FilesError::storage("queue", &error)),
            }
        } else {
            self.write_atomic(keep.iter(), None)?;
        }
        let count = removed.len();
        self.cleanup_stale(&removed, drafts_dir);
        Ok(count)
    }

    /// Remove any entries belonging to an earlier departure generation of this domain (along with
    /// their handoffs and any `.words` files under `drafts_dir`). Fast no-op when none are stale.
    pub(crate) fn purge_stale(&self, drafts_dir: &std::path::Path) -> Result<usize, FilesError> {
        let Some(membership) = &self.membership else {
            return Ok(0);
        };
        let raw = self.load_raw()?;
        if raw.is_empty() {
            return Ok(0);
        }
        let current = membership.departures();
        let has_unstamped = raw.iter().any(|pending| pending.domain.is_none());
        let is_shared = has_unstamped
            && crate::local::is_shared_layout(&self.layout_for_check(), membership.local());
        let has_stale = raw.iter().any(|pending| {
            self.entry_owned_by(pending, membership.local(), is_shared)
                && crate::membership_is_stale(pending.membership, current)
        });
        if !has_stale {
            return Ok(0);
        }
        let _lock = self.acquire_lock()?;
        self.purge_stale_locked(drafts_dir)
    }

    /// Like [`Self::purge_stale`], when the caller already holds [`QueueLock`].
    pub(crate) fn purge_stale_locked(
        &self,
        drafts_dir: &std::path::Path,
    ) -> Result<usize, FilesError> {
        let Some(membership) = &self.membership else {
            return Ok(0);
        };
        let raw = self.load_raw()?;
        if raw.is_empty() {
            return Ok(0);
        }
        let is_shared =
            crate::local::is_shared_layout(&self.layout_for_check(), membership.local());
        let (other_domains, newer, stale, mine) = self.partition_for(raw, membership, is_shared);
        if stale.is_empty() {
            return Ok(0);
        }
        self.lay_stale_by(&stale)?;
        let combined: Vec<Pending> = other_domains.into_iter().chain(newer).chain(mine).collect();
        if combined.is_empty() && !is_shared {
            match std::fs::remove_file(&self.file) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(FilesError::storage("queue", &error)),
            }
        } else {
            self.write_atomic(combined.iter(), None)?;
        }
        let removed = stale.len();
        self.cleanup_stale(&stale, drafts_dir);
        Ok(removed)
    }

    /// Atomically verify membership (`is_held()`) and exclusive ownership of `request_id` under
    /// `files-queue.json.lock`, durably stamping `domain` and `membership` onto disk (with
    /// directory fsync) before returning the claimed [`Pending`]. Returns `Ok(None)` if the entry
    /// is missing, quarantined (`ambiguous_owner == true`), stale, or owned by another domain.
    pub(crate) fn claim_legacy_put(&self, request_id: &str) -> Result<Option<Pending>, FilesError> {
        #[cfg(test)]
        fire_claim_legacy_hook(&self.file);
        let domain = self.membership.as_ref().map(|m| m.domain().to_owned());
        let current = self.membership.as_ref().map(crate::Membership::departures);
        let claimed = self.mutate(|mine| {
            let Some(entry) = mine.iter_mut().find(|p| p.request_id == request_id) else {
                return Ok((false, None));
            };
            let needs_stamp =
                domain.is_some() && (entry.domain.is_none() || entry.membership.is_none());
            if needs_stamp {
                entry.domain.clone_from(&domain);
                entry.membership = current;
            }
            Ok((needs_stamp, Some(entry.clone())))
        })?;
        #[cfg(test)]
        if claimed.is_some() {
            fire_after_claim_legacy_hook(&self.file);
        }
        Ok(claimed)
    }

    /// Replace the queue with `pending`, durably.
    ///
    /// # Errors
    /// [`FilesError::Storage`], also when the domain was left since this began.
    pub fn save<'a>(
        &self,
        pending: impl IntoIterator<Item = &'a Pending>,
    ) -> Result<(), FilesError> {
        let items: Vec<Pending> = pending.into_iter().cloned().collect();
        self.mutate(|mine| {
            *mine = items;
            Ok((true, ()))
        })
    }

    /// Read, modify, and durably write this domain's queue under an exclusive cross-process file
    /// lock, without holding any SQLite transaction across disk `sync_all`.
    ///
    /// `edit` receives the current generation's waiting puts for this domain and returns
    /// `(changed, value)`. Stale entries from earlier departure generations are purged; entries
    /// of other domains, ambiguous unstamped entries in shared layouts, or newer generations are
    /// preserved untouched.
    pub(crate) fn mutate<T>(
        &self,
        edit: impl FnOnce(&mut Vec<Pending>) -> Result<(bool, T), FilesError>,
    ) -> Result<T, FilesError> {
        let _lock = self.acquire_lock()?;
        if let Some(membership) = &self.membership {
            if !membership.is_held()? {
                return Err(FilesError::Storage("queue: the domain was left".into()));
            }
        }
        let raw = self.load_raw()?;
        let (other_domains, newer, stale, mut mine) = match &self.membership {
            Some(membership) => {
                let has_unstamped = raw.iter().any(|pending| pending.domain.is_none());
                let is_shared = has_unstamped
                    && crate::local::is_shared_layout(&self.layout_for_check(), membership.local());
                self.partition_for(raw, membership, is_shared)
            }
            None => (Vec::new(), Vec::new(), Vec::new(), raw),
        };
        let (changed, out) = edit(&mut mine)?;
        if !changed && stale.is_empty() {
            return Ok(out);
        }
        if let Some(membership) = &self.membership {
            let domain = membership.domain();
            let current = membership.departures();
            for entry in &mut mine {
                entry.domain = Some(domain.to_owned());
                entry.membership = Some(current);
            }
        }
        self.lay_stale_by(&stale)?;
        let combined: Vec<Pending> = other_domains.into_iter().chain(newer).chain(mine).collect();
        self.write_atomic(combined.iter(), self.membership.as_ref())?;
        if !stale.is_empty() {
            let drafts_dir = self.file.with_file_name("live-drafts");
            self.cleanup_stale(&stale, &drafts_dir);
        }
        Ok(out)
    }

    fn partition_for(
        &self,
        raw: Vec<Pending>,
        membership: &crate::Membership,
        is_shared: bool,
    ) -> (Vec<Pending>, Vec<Pending>, Vec<Pending>, Vec<Pending>) {
        let current = membership.departures();
        let mut other_domains = Vec::new();
        let mut newer = Vec::new();
        let mut stale = Vec::new();
        let mut mine = Vec::new();
        for entry in raw {
            if !self.entry_owned_by(&entry, membership.local(), is_shared) {
                other_domains.push(entry);
            } else if crate::membership_is_stale(entry.membership, current) {
                stale.push(entry);
            } else if crate::membership_matches(entry.membership, false, current) {
                mine.push(entry);
            } else {
                // Newer generation than `current`: leave untouched.
                newer.push(entry);
            }
        }
        (other_domains, newer, stale, mine)
    }

    fn cleanup_stale(&self, stale: &[Pending], drafts_dir: &std::path::Path) {
        let abs_drafts = crate::local::laid_by::abs_or_self(drafts_dir);
        for entry in stale {
            let handoff = self.handoff(&entry.request_id);
            let _ = Self::release_handoff(&handoff);
            try_remove_unused_lock(&self.request_lock_path(&entry.request_id), &handoff);
            // Unlanded puts' `.words` sources are handled exclusively by `LaidBy::take_puts`
            // (`take_no_clobber`): never unlink a `.words` file that `take_no_clobber` preserved
            // on collision or that still belongs to an active `.copy`.
            if entry.landed {
                if let Some(PendingBody::Source(path)) = &entry.body {
                    let abs_path = crate::local::laid_by::abs_or_self(path);
                    if abs_path.starts_with(&abs_drafts) && !path.with_extension("copy").exists() {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }

    pub(crate) fn write_atomic<'a>(
        &self,
        pending: impl IntoIterator<Item = &'a Pending>,
        membership: Option<&crate::Membership>,
    ) -> Result<(), FilesError> {
        let fail = |error: std::io::Error| FilesError::storage("queue", &error);
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        // Unique per write so two writers can never collide on one fixed `.tmp` pathname.
        let staging = self
            .file
            .with_added_extension(format!("{}.json.tmp", ulid::Ulid::new()));
        let write_staging = || -> Result<(), FilesError> {
            use serde::Serializer as _;
            use std::io::{BufWriter, Write as _};
            let mut file = BufWriter::new(std::fs::File::create(&staging).map_err(fail)?);
            serde_json::Serializer::pretty(&mut file)
                .collect_seq(pending)
                .map_err(|error| FilesError::Storage(format!("queue: {error}")))?;
            file.flush().map_err(fail)?;
            file.get_ref().sync_all().map_err(fail)?;
            Ok(())
        };
        if let Err(error) = write_staging() {
            let _ = std::fs::remove_file(&staging);
            return Err(error);
        }
        // Re-check membership with a fast read-only query right before publishing, without
        // having held a SQLite transaction across `sync_all`.
        if let Some(membership) = membership {
            if !membership.is_held()? {
                let _ = std::fs::remove_file(&staging);
                return Err(FilesError::Storage("queue: the domain was left".into()));
            }
        }
        if let Err(error) = std::fs::rename(&staging, &self.file) {
            let _ = std::fs::remove_file(&staging);
            return Err(fail(error));
        }
        let dir = self
            .file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        crate::local::sync_dir(dir)?;
        Ok(())
    }

    /// Compare-and-swap the queued put matching `expected` with `next` (`None` removes it),
    /// re-reading the queue inside the exclusive lock so concurrent updates from other processes
    /// are never lost or clobbered.
    ///
    /// Returns `Ok(true)` if an entry matching `expected` (same `request_id` and same logical
    /// state) was found and settled. Returns `Ok(false)` if `expected` was already removed,
    /// replaced, or advanced to a different state (for example `Source` -> `Placement`) by another
    /// flusher: `next` is NOT appended or written, the live entry and its handoff stay untouched,
    /// and any unused handoff created for a newly minted replacement `request_id` is cleaned up.
    pub fn settle(&self, expected: &Pending, next: Option<&Pending>) -> Result<bool, FilesError> {
        let settled = self.mutate(|all| {
            if let Some(index) = all
                .iter()
                .position(|pending| pending.request_id == expected.request_id)
            {
                if !all[index].same_state(expected) {
                    return Ok((false, false));
                }
                match next {
                    Some(replacement) => all[index] = replacement.clone(),
                    None => {
                        all.remove(index);
                    }
                }
                Ok((true, true))
            } else {
                Ok((false, false))
            }
        })?;
        if !settled {
            if let Some(replacement) = next {
                if replacement.request_id != expected.request_id {
                    let _ = Self::release_handoff(&self.handoff(&replacement.request_id));
                }
            }
        }
        Ok(settled)
    }
}

/// Read `path` strictly read-only without following a symlink at its final component or creating
/// any file or directory. Returns `Ok(None)` when the parent directory or file truly does not
/// exist; symlinks above the parent directory (such as `/var` -> `/private/var` on macOS) are
/// allowed, while a dangling symlink on the parent or a symlink/non-regular file at `path` fails
/// closed.
#[cfg(unix)]
fn read_file_contained_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read as _;

    use keeper_ports::sealed::{open_folder, LinkedFolder};
    use rustix::fs::{fstat, openat, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let Some(file_name) = path.file_name() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no file name",
        ));
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let Some(dir_fd) = open_folder(parent, LinkedFolder::Followed)? else {
        return Ok(None);
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(&dir_fd, file_name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => {
            if fstat(&dir_fd)?.st_nlink == 0 {
                return Err(std::io::Error::from(Errno::NOENT));
            }
            return Ok(None);
        }
        Err(errno) => return Err(std::io::Error::from(errno)),
    };
    let stat = fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut file = std::fs::File::from(fd);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_file_contained_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read as _;

    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut file = std::fs::OpenOptions::new().read(true).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;

    fn pending(request_id: &str, name: &str) -> Pending {
        Pending {
            request_id: request_id.to_owned(),
            drive: "main".to_owned(),
            op: PendingOp::Create {
                entry_id: format!("e-{request_id}"),
                parent_id: "root".to_owned(),
                name: name.to_owned(),
            },
            content_id: format!("sha256:{request_id}"),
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
        }
    }

    /// An iPhone's folders: the app's own, and the one a signed app shares with its extension.
    struct Phone(tempfile::TempDir);

    impl Phone {
        const DATA: &'static str = "Library/Application Support/keeper";

        fn at(&self, container: &str, place: &str) -> PathBuf {
            self.0.path().join(container).join(place)
        }

        fn state(&self, container: &str) -> PathBuf {
            let data = self.at(container, Self::DATA);
            data.join("hq/servers/one/alpha/ana.files")
        }

        fn has(&self, container: &str, place: &str) -> PathBuf {
            let file = self.at(container, place);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("folders");
            std::fs::write(&file, place).expect("a body");
            file
        }

        fn renamed(&self, from: &str, to: &str) {
            let to = self.0.path().join(to);
            std::fs::create_dir_all(to.parent().expect("a folder")).expect("folders");
            std::fs::rename(self.0.path().join(from), to).expect("renamed");
        }
    }

    #[test]
    fn a_waiting_body_is_found_again_wherever_an_iphone_has_put_the_apps_data() {
        let cached = format!(
            "{}/hq/servers/one/alpha/ana.files/cache/sha256/ab",
            Phone::DATA
        );
        let picked = format!("{}/picked/01J/photo.jpg", Phone::DATA);
        // The dialog's copy of a photo and of a document, as an older keeper queued them.
        let (photo, document) = ("Library/Caches/photo.jpg", "tmp/keeper-Inbox/a.pdf");

        // An update: both folders have another name.
        let phone = Phone(tempfile::tempdir().expect("a phone"));
        let ours = [
            phone.has("group/G1", &cached),
            phone.has("group/G1", &picked),
        ];
        let left = [phone.has("app/A1", photo), phone.has("app/A1", document)];
        for file in ours.iter().chain(&left) {
            let now =
                moved_with_the_app(file, &phone.state("group/G1"), &phone.at("app/A1", "tmp"));
            assert_eq!(now, None, "it lies where it was");
        }
        phone.renamed("group/G1", "group/G2");
        phone.renamed("app/A1", "app/A2");
        let now = |file: &Path| {
            moved_with_the_app(file, &phone.state("group/G2"), &phone.at("app/A2", "tmp"))
        };
        assert_eq!(now(&ours[0]), Some(phone.at("group/G2", &cached)));
        assert_eq!(now(&ours[1]), Some(phone.at("group/G2", &picked)));
        assert_eq!(now(&left[0]), Some(phone.at("app/A2", photo)));
        assert_eq!(now(&left[1]), Some(phone.at("app/A2", document)));
        assert_eq!(now(&phone.at("app/A1", "tmp/keeper-Inbox/gone.pdf")), None);

        // Another signature: keeper's data goes from the app's own folder into the shared one.
        let phone = Phone(tempfile::tempdir().expect("a phone"));
        let ours = [phone.has("app/A1", &cached), phone.has("app/A1", &picked)];
        phone.renamed(
            &format!("app/A1/{}", Phone::DATA),
            &format!("group/G1/{}", Phone::DATA),
        );
        let now = |file: &Path| {
            moved_with_the_app(file, &phone.state("group/G1"), &phone.at("app/A1", "tmp"))
        };
        assert_eq!(now(&ours[0]), Some(phone.at("group/G1", &cached)));
        assert_eq!(now(&ours[1]), Some(phone.at("group/G1", &picked)));
    }

    #[test]
    fn a_file_that_is_gone_is_not_looked_for_while_its_folder_is_there() {
        // A person's file on a computer that was deleted, and one of the same name in keeper's data.
        let home = Phone(tempfile::tempdir().expect("a home"));
        let state = home
            .0
            .path()
            .join("ana/.local/share/keeper/one/alpha/ana.files");
        home.has("ana/.local/share/keeper/one/notes", "a.md");
        let gone = home.has("disk/keeper/one/notes", "a.md");
        std::fs::remove_file(&gone).expect("deleted");
        assert_eq!(moved_with_the_app(&gone, &state, Path::new("/tmp")), None);
    }

    /// Permission denied is what a disk says that is there and not to be read.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_asked_about_is_not_gone() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = Phone(tempfile::tempdir().expect("a home"));
        let state = home.at("ana", "keeper/one/alpha/ana.files");
        home.has("ana", "keeper/one/notes/a.md");
        let file = home.has("disk", "keeper/one/notes/a.md");
        let mode = |mode| {
            let disk = home.0.path().join("disk");
            std::fs::set_permissions(disk, std::fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o000);
        let is_closed = file.try_exists().is_err();
        let now = moved_with_the_app(&file, &state, Path::new("/tmp"));
        mode(0o755);
        // Root may read all the same, and then there is nothing to try.
        assert!(!is_closed || now.is_none(), "{now:?}");
    }

    #[test]
    fn the_queue_tells_where_a_moved_body_lies_now() {
        // Not below `tmp`, or that would be one of its own folders.
        let tests = std::env::current_exe().expect("this test");
        let tests = tests.parent().expect("its folder");
        let phone = Phone(tempfile::tempdir_in(tests).expect("a phone"));
        let cached = format!(
            "{}/hq/servers/one/alpha/ana.files/cache/sha256/ab",
            Phone::DATA
        );
        let mut put = pending("r1", "photo.jpg");
        put.body = Some(PendingBody::Source(phone.has("group/G1", &cached)));
        let mut gone = pending("r2", "gone.jpg");
        gone.body = Some(PendingBody::Source(phone.at("group/G1", "tmp/gone.jpg")));
        // A document that the system had laid in the app's own `tmp`.
        let inbox = tempfile::tempdir().expect("an inbox");
        std::fs::write(inbox.path().join("a.pdf"), "a").expect("a document");
        let tmp = std::env::temp_dir();
        let laid = inbox.path().strip_prefix(tmp.parent().expect("a parent"));
        let laid = laid.expect("below tmp").join("a.pdf");
        let mut document = pending("r3", "a.pdf");
        document.body = Some(PendingBody::Source(
            phone.0.path().join("app/A1").join(laid),
        ));
        let puts = [put, gone, document];
        let queue = |container| Queue::new(phone.state(container).join("files-queue.json"));
        queue("group/G1")
            .write_atomic(&puts, None)
            .expect("written");
        let now = queue("group/G1").load_raw().expect("queue");
        assert_eq!(now[..2], puts[..2], "they lie where they were");
        phone.renamed("group/G1", "group/G2");
        let now = queue("group/G2").load_raw().expect("queue");
        assert_eq!(
            now[0].body,
            Some(PendingBody::Source(phone.at("group/G2", &cached)))
        );
        assert_eq!(now[1], puts[1], "what is nowhere keeps the path it had");
        assert_eq!(
            now[2].body,
            Some(PendingBody::Source(inbox.path().join("a.pdf")))
        );
    }

    /// A put as keeper kept it before a refusal had a place in it.
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct OlderPending {
        request_id: String,
        drive: String,
        op: PendingOp,
        content_id: String,
        size: u64,
        mtime_ms: Option<i64>,
        body: Option<PendingBody>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conflict_of: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        recreates: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        written: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        landed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        domain: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        membership: Option<i64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ambiguous_owner: bool,
    }

    /// An older keeper reads what this one keeps, all it knows of it, and this
    /// one reads the older one's, where nothing is refused.
    #[test]
    fn a_queue_goes_from_an_older_keeper_to_this_one_and_back() {
        let dir = tempfile::tempdir().expect("dir");
        let queue = Queue::new(dir.path().join("files-queue.json"));
        let mut put = pending("r", "a.txt");
        put.again = Some(Again::after(None, "sync.validator_error".into(), 7));
        put.unseen_holder = Some(UnseenHolder {
            holder_id: Some("01J00000000000000000000009".to_owned()),
            since_ms: 42,
            non_live_mark: None,
        });
        queue.save([&put]).expect("saved");
        let bytes = std::fs::read(&queue.file).expect("queue");
        let older: Vec<OlderPending> = serde_json::from_slice(&bytes).expect("an older keeper");
        assert_eq!(older[0].request_id, "r");
        assert_eq!(older[0].op, put.op);

        std::fs::write(&queue.file, serde_json::to_vec(&older).expect("json")).expect("queue");
        let mut kept = queue.load().expect("an older queue");
        assert_eq!(
            kept.pop().expect("the put"),
            Pending {
                again: None,
                unseen_holder: None,
                ..put
            }
        );
        assert!(kept.is_empty());
    }

    #[test]
    fn what_is_refused_again_pauses_longer_up_to_an_hour() {
        let mut again = Again::after(None, "first".into(), 0);
        assert_eq!((again.times, again.since_ms, again.at_ms), (1, 0, 60_000));
        assert!(again.pauses(59_999) && !again.pauses(60_000));
        assert!(!again.pauses(-LONGEST_PAUSE_MS), "a clock put back");
        for minutes in [2, 4, 8, 16, 32, 60, 60, 60] {
            let now = again.at_ms;
            again = Again::after(Some(&again), "again".into(), now);
            assert_eq!(again.at_ms - now, minutes * 60_000);
            assert_eq!(again.since_ms, 0);
        }
        again.times = u32::MAX;
        again = Again::after(Some(&again), "again".into(), 0);
        assert_eq!(again.at_ms, LONGEST_PAUSE_MS);
    }

    #[test]
    fn trouble_lasts_from_the_third_time_or_the_tenth_minute() {
        assert!(!lasts(2, 0, TOLD_AFTER_MS - 1));
        assert!(lasts(3, 0, 0));
        assert!(lasts(1, 0, TOLD_AFTER_MS));
    }

    /// Concurrent read-modify-write updates through distinct `Queue` handles (standing in for
    /// separate processes) serialize on the queue lock and never lose an entry.
    #[test]
    fn concurrent_queue_updates_lose_no_entry() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("files-queue.json");
        const WORKERS: usize = 6;
        const ITEMS: usize = 4;
        let barrier = Arc::new(Barrier::new(WORKERS));
        std::thread::scope(|scope| {
            for worker in 0..WORKERS {
                let file = file.clone();
                let barrier = Arc::clone(&barrier);
                scope.spawn(move || {
                    let queue = Queue::new(file);
                    barrier.wait();
                    for item in 0..ITEMS {
                        let req = format!("w{worker}-i{item}");
                        let entry = pending(&req, &format!("{req}.txt"));
                        queue
                            .mutate(|all| {
                                all.push(entry.clone());
                                Ok((true, ()))
                            })
                            .expect("push");
                        if item == 0 {
                            assert!(queue.settle(&entry, None).expect("remove first"));
                        } else if item == 1 {
                            let mut updated = entry.clone();
                            updated.refused = Some("marked".to_owned());
                            assert!(queue.settle(&entry, Some(&updated)).expect("update second"));
                        }
                    }
                });
            }
        });
        let loaded = Queue::new(file).load().expect("load");
        assert_eq!(loaded.len(), WORKERS * (ITEMS - 1));
        for worker in 0..WORKERS {
            assert!(!loaded
                .iter()
                .any(|entry| entry.request_id == format!("w{worker}-i0")));
            let second = loaded
                .iter()
                .find(|entry| entry.request_id == format!("w{worker}-i1"))
                .expect("second kept");
            assert_eq!(second.refused.as_deref(), Some("marked"));
            for item in 2..ITEMS {
                assert!(
                    loaded
                        .iter()
                        .any(|entry| entry.request_id == format!("w{worker}-i{item}")),
                    "lost w{worker}-i{item}"
                );
            }
        }
    }

    /// Blocker 6: Two concurrent flushers load the same request `R`, both construct a conflict
    /// replacement (`R1` and `R2`), and both call `settle(R, Some(Ri))`. Exactly one wins; the
    /// losing flusher gets `Ok(false)`, does not append a duplicate, and has its unused handoff
    /// cleaned up.
    #[test]
    fn concurrent_flushers_settling_same_request_create_only_one_replacement() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("files-queue.json");
        let base = Queue::new(file.clone());
        let original = pending("req-orig", "doc.txt");
        base.save(std::slice::from_ref(&original)).expect("seed");

        let r1 = pending("req-copy-1", "doc (conflict 1).txt");
        let r2 = pending("req-copy-2", "doc (conflict 2).txt");
        let h1 = base.handoff(&r1.request_id);
        let h2 = base.handoff(&r2.request_id);
        std::fs::write(&h1, b"handoff-1").expect("h1");
        std::fs::write(&h2, b"handoff-2").expect("h2");

        let barrier = Arc::new(Barrier::new(2));
        let (won1, won2) = std::thread::scope(|scope| {
            let f1 = file.clone();
            let b1 = Arc::clone(&barrier);
            let o1 = original.clone();
            let c1 = r1.clone();
            let t1 = scope.spawn(move || {
                let q = Queue::new(f1);
                b1.wait();
                q.settle(&o1, Some(&c1)).expect("settle 1")
            });
            let f2 = file.clone();
            let b2 = Arc::clone(&barrier);
            let o2 = original.clone();
            let c2 = r2.clone();
            let t2 = scope.spawn(move || {
                let q = Queue::new(f2);
                b2.wait();
                q.settle(&o2, Some(&c2)).expect("settle 2")
            });
            (t1.join().expect("t1"), t2.join().expect("t2"))
        });

        assert_ne!(won1, won2, "exactly one flusher must win settlement");
        let loaded = base.load().expect("load");
        assert_eq!(
            loaded.len(),
            1,
            "must contain only one replacement: {loaded:?}"
        );
        if won1 {
            assert_eq!(loaded[0].request_id, "req-copy-1");
            assert!(h1.exists(), "winner handoff kept");
            assert!(!h2.exists(), "loser unused handoff cleaned up");
        } else {
            assert_eq!(loaded[0].request_id, "req-copy-2");
            assert!(h2.exists(), "winner handoff kept");
            assert!(!h1.exists(), "loser unused handoff cleaned up");
        }
    }

    /// Blocker 2: Interleaving queue publishes with `leave()` and `clear_left()` never races on
    /// the lock inode or staging temp filename and never leaks pre-departure entries after rejoin.
    #[cfg(unix)]
    #[test]
    fn queue_publish_interleaved_with_leave_and_rejoin_never_races_on_lock_or_tmp() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let layout = crate::Layout::under(&dir.path().join("state"));
        let at = "https://hq.example/";
        let store0 = std::sync::Arc::new(
            crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("store"),
        );
        let m0 = crate::Membership::now(&store0).expect("m0");
        let q0 = Queue::new(layout.queue_file.clone()).of(m0);
        q0.save(std::slice::from_ref(&pending("gen0-seed", "seed.txt")))
            .expect("seed");
        let lock_path = layout.queue_file.with_added_extension("lock");
        let initial_ino = std::fs::metadata(&lock_path).expect("lock meta").ino();

        let barrier = Arc::new(Barrier::new(3));
        std::thread::scope(|scope| {
            for worker in 0..2 {
                let q = q0.clone();
                let b = Arc::clone(&barrier);
                scope.spawn(move || {
                    b.wait();
                    for i in 0..10 {
                        let entry = pending(&format!("gen0-w{worker}-{i}"), "old.txt");
                        let _ = q.mutate(|all| {
                            all.push(entry);
                            Ok((true, ()))
                        });
                    }
                });
            }
            let l = layout.clone();
            let b = Arc::clone(&barrier);
            scope.spawn(move || {
                b.wait();
                crate::local::leave(&l, at, "alpha").expect("leave");
                crate::local::clear_left(&l, at, "alpha").expect("rejoin");
            });
        });

        assert_eq!(
            std::fs::metadata(&lock_path)
                .expect("lock meta after")
                .ino(),
            initial_ino,
            "queue lock inode changed during concurrent leave/rejoin"
        );
        let store1 = std::sync::Arc::new(
            crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("store1"),
        );
        let m1 = crate::Membership::now(&store1).expect("m1");
        assert!(m1.departures() >= 1);
        let q1 = Queue::new(layout.queue_file.clone()).of(m1.clone());
        let loaded = q1.load().expect("load gen 1");
        // Story 1.7: puts accepted before `leave()` survive into the rejoined generation, restamped
        // and without duplicates; a departed handle (`q0`) still cannot write after rejoin.
        assert!(
            loaded.iter().any(|p| p.request_id == "gen0-seed"),
            "pre-departure waiting put must survive rejoin: {loaded:?}"
        );
        let ids: std::collections::HashSet<&str> =
            loaded.iter().map(|p| p.request_id.as_str()).collect();
        assert_eq!(ids.len(), loaded.len(), "duplicate entries after rejoin");
        assert!(
            loaded
                .iter()
                .all(|p| p.membership == Some(m1.departures())
                    && p.domain.as_deref() == Some("alpha")),
            "returned entries must be stamped for the new generation: {loaded:?}"
        );
        assert!(
            q0.mutate(|all| {
                all.push(pending("after-rejoin-departed", "late.txt"));
                Ok((true, ()))
            })
            .is_err(),
            "departed gen-0 queue handle must still refuse writes after rejoin"
        );
        // No leftover `.json.tmp` staging files after concurrent mutations.
        let leftover_tmp: Vec<_> = std::fs::read_dir(layout.queue_file.parent().expect("dir"))
            .expect("read_dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmp.is_empty(),
            "leftover tmp files: {leftover_tmp:?}"
        );
    }

    /// Blocker 4 (re-check #2): Flusher B holds a stale `Source` snapshot of request `R` while
    /// Flusher A advances `R` in the queue to `Placement`. Flusher B's stale `settle(R, None)`
    /// (e.g. `SourceGone`) MUST return `Ok(false)` and leave Flusher A's `Placement` entry and
    /// handoff completely intact.
    #[test]
    fn stale_source_settle_cannot_wipe_staged_placement_or_handoff() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("files-queue.json");
        let queue = Queue::new(file);

        let mut source_snapshot = pending("req-staged", "big.bin");
        source_snapshot.body = Some(PendingBody::Source(dir.path().join("big.bin")));
        queue
            .save(std::slice::from_ref(&source_snapshot))
            .expect("seed source");
        let handoff = queue.handoff(&source_snapshot.request_id);
        std::fs::write(&handoff, b"active-handoff").expect("write handoff");

        // Flusher A advances R from `Source` to `Placement`.
        let mut placed = source_snapshot.clone();
        placed.body = Some(PendingBody::Placement {
            plan: PlacementPlan {
                plan_id: "plan-1".to_owned(),
                part_bytes: 1024,
                parts: Vec::new(),
                presence_unconfirmed: false,
            },
            bytes_sent: 1024,
            parts_sent: 1,
            parts_skipped: 0,
        });
        assert!(
            queue
                .settle(&source_snapshot, Some(&placed))
                .expect("flusher A advances to placement"),
            "flusher A must advance R"
        );

        // Flusher B still holds `source_snapshot` (stale `Source` state) and attempts to drop R
        // (`SourceGone`) or overwrite it with a stale mutation.
        assert!(
            !queue
                .settle(&source_snapshot, None)
                .expect("stale drop returns Ok(false)"),
            "stale Source drop must not delete Flusher A's Placement"
        );
        let mut stale_refused = source_snapshot.clone();
        stale_refused.refused = Some("stale".to_owned());
        assert!(
            !queue
                .settle(&source_snapshot, Some(&stale_refused))
                .expect("stale overwrite returns Ok(false)"),
            "stale Source update must not clobber Flusher A's Placement"
        );

        let live = queue.load().expect("load live");
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].body, placed.body, "Placement record was lost");
        assert!(live[0].refused.is_none());
        assert!(handoff.exists(), "handoff must remain intact");
    }

    /// Blocker 4 (re-check #3): Per-request `flock` serializes two concurrent holders on the same
    /// `request_id` and re-acquires the live inode if the previous holder unlinks the lock file
    /// after settling the request.
    #[cfg(unix)]
    #[test]
    fn request_lock_serializes_holders_and_recovers_after_unlink() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().expect("dir");
        let queue = Queue::new(dir.path().join("files-queue.json"));
        let req_id = "req-concurrent-1";

        let first = queue.lock_request(req_id).expect("first lock");
        let entered = Arc::new(AtomicBool::new(false));
        let entered_child = Arc::clone(&entered);
        let q_child = queue.clone();
        let handle = std::thread::spawn(move || {
            let second = q_child.lock_request(req_id).expect("second lock");
            entered_child.store(true, Ordering::SeqCst);
            let live_path = q_child.request_lock_path(req_id);
            assert!(
                same_inode(second.file.as_ref().expect("fd"), &live_path),
                "second holder must verify it holds the live pathname inode after unlink"
            );
            second.remove();
        });

        // Give the waiter time to block on `flock`.
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(
            !entered.load(Ordering::SeqCst),
            "second holder must stay blocked while first holds RequestLock"
        );
        // Unlink and release first lock (as `commit()` does when settling a request to `None`).
        first.remove();
        handle.join().expect("second thread");
        assert!(entered.load(Ordering::SeqCst));
        assert!(
            !queue.request_lock_path(req_id).exists(),
            "settled lock file cleaned up"
        );
    }

    /// Blocker 1 (re-check #7): If Alpha begins flushing an unstamped legacy put, reads the queue
    /// in `find_current()` without holding `files-queue.json.lock`, and Beta gains ownership
    /// evidence and completes `fence_left()` or `leave()` before Alpha classifies the snapshot,
    /// Alpha MUST acquire `files-queue.json.lock`, reread from disk, observe
    /// `ambiguous_owner = true`, and NEVER submit the put to the server.
    #[test]
    fn quarantined_legacy_put_cannot_bypass_find_current_or_reach_server() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        for use_full_leave in [false, true] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = crate::Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = crate::Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            // Initially ONLY Alpha has ownership evidence for `e-race-put`.
            let alpha_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"),
            );
            let beta_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "beta").expect("beta store"),
            );
            alpha_store
                .pin("notes", "e-race-put", 1)
                .expect("alpha pin");

            // Seed an unstamped (`domain: None, membership: None`) body-less put ready to submit.
            let content_id = format!("sha256:{}", "a".repeat(64));
            server.add_object(&content_id);
            let unstamped = Pending {
                request_id: "req-race-legacy".to_owned(),
                drive: "notes".to_owned(),
                op: PendingOp::Create {
                    entry_id: "e-race-put".to_owned(),
                    parent_id: root.clone(),
                    name: "raced.txt".to_owned(),
                },
                content_id,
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
            Queue::new(layout.queue_file.clone())
                .save(std::slice::from_ref(&unstamped))
                .expect("seed queue");

            // Pause inside `find_current()` after initial `load_raw()` sees the unstamped entry
            // and before acquiring `files-queue.json.lock`: Beta gains evidence and departs!
            let hook_layout = layout.clone();
            let hook_beta = Arc::clone(&beta_store);
            let _hook = FindCurrentHookGuard::on(&layout.queue_file, move || {
                hook_beta
                    .pin("notes", "e-race-put", 1)
                    .expect("beta gains evidence");
                if use_full_leave {
                    crate::local::leave(&hook_layout, at, "beta").expect("beta leave");
                } else {
                    crate::local::fence_left(&hook_layout, at, "beta").expect("beta fence");
                }
            });

            let reports = files.flush().expect("flush completes held without sending");
            assert_eq!(reports.len(), 1);
            assert!(
                reports[0].held,
                "put quarantined during find_current must be held (full_leave={use_full_leave})"
            );
            assert!(
                server
                    .entries()
                    .into_iter()
                    .all(|entry| entry.id != "e-race-put"),
                "quarantined legacy put must NEVER reach the server (full_leave={use_full_leave})"
            );

            // Persisted queue entry stays quarantined and Beta's ownership rows are gone.
            let raw = Queue::new(layout.queue_file.clone())
                .load_raw()
                .expect("load_raw");
            assert_eq!(raw.len(), 1);
            assert!(raw[0].ambiguous_owner, "queue entry stays quarantined");
            assert!(beta_store.pins("notes").expect("beta pins").is_empty());

            // Request lock cleaned up; `load_with_hook` and `find_current_locked` under held lock
            // also observe the quarantine without deadlocking.
            let alpha_q = Queue::new(layout.queue_file.clone())
                .of(crate::Membership::now(&alpha_store).expect("alpha m"));
            assert!(
                !alpha_q.request_lock_path("req-race-legacy").exists(),
                "held request lock must be cleaned up"
            );
            let _held = lock_queue_file(&layout.queue_file).expect("hold queue lock");
            assert!(
                alpha_q
                    .find_current_locked("req-race-legacy")
                    .expect("find_current_locked")
                    .is_none(),
                "find_current_locked under held queue lock skips quarantined entry"
            );
            drop(_held);
        }

        // Also verify `load_with_hook` itself re-reads under `files-queue.json.lock` when a
        // concurrent `fence_left()` quarantines an unstamped entry mid-load.
        let dir = tempfile::tempdir().expect("dir load");
        let state = dir.path().join("state");
        let layout = crate::Layout::under(&state);
        let at = "https://hq.example/";
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
        std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");
        let alpha_store = Arc::new(
            crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"),
        );
        let beta_store = Arc::new(
            crate::local::LocalStore::open(&layout.local_db, at, "beta").expect("beta store"),
        );
        alpha_store
            .pin("notes", "e-load-race", 1)
            .expect("alpha pin");
        let unstamped = pending("req-load-race", "load.txt");
        let mut unstamped = unstamped;
        if let PendingOp::Create { entry_id, .. } = &mut unstamped.op {
            *entry_id = "e-load-race".to_owned();
        }
        unstamped.drive = "notes".to_owned();
        Queue::new(layout.queue_file.clone())
            .save(std::slice::from_ref(&unstamped))
            .expect("seed");
        let alpha_q = Queue::new(layout.queue_file.clone())
            .of(crate::Membership::now(&alpha_store).expect("alpha m"));
        let loaded = alpha_q
            .load_with_hook(|| {
                beta_store.pin("notes", "e-load-race", 1).expect("beta pin");
                crate::local::fence_left(&layout, at, "beta").expect("beta fence");
            })
            .expect("load_with_hook");
        assert!(
            loaded.is_empty(),
            "load() must reread under queue lock and reject newly quarantined unstamped put"
        );
    }

    /// Blocker 1 (re-check #8): Atomic `claim_legacy_put()` before `send()` eliminates the TOCTOU
    /// window permanently under both `fence_left()` and full `leave()`:
    /// - If Beta quarantines before `claim_legacy_put()` acquires `files-queue.json.lock`, Alpha
    ///   observes `ambiguous_owner == true` and submits 0 puts to the server.
    /// - If Beta fences/leaves after `claim_legacy_put()` commits, the entry is already durably
    ///   stamped `domain = Some("alpha")` on disk, so Beta never quarantines it and no quarantined
    ///   put ever reaches the server.
    #[test]
    fn atomic_claim_legacy_put_eliminates_send_toctou_under_fence_and_leave() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        for (use_full_leave, fence_before_claim) in
            [(false, true), (true, true), (false, false), (true, false)]
        {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = crate::Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = crate::Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let alpha_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"),
            );
            let beta_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "beta").expect("beta store"),
            );
            let entry_id = "01J0000000000000000000KB02";
            let req_id = "01J0000000000000000000KB03";
            alpha_store.pin("notes", entry_id, 1).expect("alpha pin");

            let content_id = format!("sha256:{}", "a".repeat(64));
            server.add_object(&content_id);
            let unstamped = Pending {
                request_id: req_id.to_owned(),
                drive: "notes".to_owned(),
                op: PendingOp::Create {
                    entry_id: entry_id.to_owned(),
                    parent_id: root.clone(),
                    name: "raced.txt".to_owned(),
                },
                content_id,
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
            Queue::new(layout.queue_file.clone())
                .save(std::slice::from_ref(&unstamped))
                .expect("seed queue");

            let hook_layout = layout.clone();
            let hook_beta = Arc::clone(&beta_store);
            let run_beta_depart = move || {
                hook_beta
                    .pin("notes", entry_id, 1)
                    .expect("beta gains evidence");
                if use_full_leave {
                    crate::local::leave(&hook_layout, at, "beta").expect("beta leave");
                } else {
                    crate::local::fence_left(&hook_layout, at, "beta").expect("beta fence");
                }
            };
            let (_before, _after) = if fence_before_claim {
                (
                    Some(ClaimLegacyHookGuard::on(
                        &layout.queue_file,
                        run_beta_depart,
                    )),
                    None,
                )
            } else {
                (
                    None,
                    Some(AfterClaimLegacyHookGuard::on(
                        &layout.queue_file,
                        run_beta_depart,
                    )),
                )
            };

            let calls_before = replica.requests();
            let reports = files.flush().expect("flush completes");
            assert_eq!(reports.len(), 1);
            assert!(beta_store.pins("notes").expect("beta pins").is_empty());

            let raw = Queue::new(layout.queue_file.clone())
                .load_raw()
                .expect("load_raw");
            let on_server = server.entries().iter().any(|e| e.id == entry_id);
            if fence_before_claim {
                assert!(reports[0].held);
                assert!(!on_server, "quarantined put must NEVER reach server");
                assert_eq!(
                    replica.requests(),
                    calls_before,
                    "0 RPC requests when quarantined before claim"
                );
                assert_eq!(raw.len(), 1);
                assert!(raw[0].ambiguous_owner);
            } else {
                // Alpha's atomic claim stamped `domain = Some("alpha")` before Beta departed, so
                // Beta did NOT quarantine it and Alpha cleanly accepted & settled its own put.
                assert!(!reports[0].held);
                assert!(on_server);
                assert!(raw.is_empty());
            }
            assert!(
                !Queue::new(layout.queue_file.clone())
                    .request_lock_path(req_id)
                    .exists(),
                "request lock must never leak"
            );
        }
    }

    /// Soon #1 (re-check #8): Departure (`leave()` or `fence_left()`) completing while `send()` is
    /// in flight (causing post-`Accepted` settlement to fail with departure) MUST remove the
    /// per-request `.lock` file instead of leaving an orphan lock behind.
    #[test]
    fn departure_during_send_cleans_up_request_lock() {
        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        for use_full_leave in [false, true] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = crate::Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = crate::Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let entry_id = "01J0000000000000000000KB12";
            let req_id = "01J0000000000000000000KB13";
            let alpha_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"),
            );
            alpha_store.pin("notes", entry_id, 1).expect("alpha pin");

            let content_id = format!("sha256:{}", "b".repeat(64));
            let queued = Pending {
                request_id: req_id.to_owned(),
                drive: "notes".to_owned(),
                op: PendingOp::Create {
                    entry_id: entry_id.to_owned(),
                    parent_id: root.clone(),
                    name: "send-depart.txt".to_owned(),
                },
                content_id,
                size: 4,
                mtime_ms: None,
                body: None,
                conflict_of: None,
                recreates: false,
                refused: None,
                written: false,
                landed: false,
                domain: Some("alpha".to_owned()),
                membership: Some(0),
                ambiguous_owner: false,
                again: None,
                typed: false,
                unseen_holder: None,
            };
            Queue::new(layout.queue_file.clone())
                .save(std::slice::from_ref(&queued))
                .expect("seed queue");

            let lo = layout.clone();
            server.set_objects(move |_| {
                if use_full_leave {
                    crate::local::leave(&lo, at, "alpha").expect("leave during send");
                } else {
                    crate::local::fence_left(&lo, at, "alpha").expect("fence during send");
                }
                true
            });

            let result = files.flush();
            assert!(
                result.is_err(),
                "flush must fail once domain departed during send (full_leave={use_full_leave})"
            );
            assert!(crate::local::has_left(&layout, at, "alpha"));
            let queue = Queue::new(layout.queue_file.clone());
            assert!(queue.load_raw().expect("read").is_empty());
            assert!(
                !queue.request_lock_path(req_id).exists(),
                "orphan request lock after send departure (full_leave={use_full_leave})"
            );
        }
    }

    /// Blocker 1 (re-check #9): If Beta gains ownership evidence and runs `fence_left()` or
    /// `leave()` between `find_current()` and `settle_landed()` on an unstamped landed
    /// replacement, atomic `claim_legacy_put()` MUST observe `ambiguous_owner = true` BEFORE
    /// `settle_landed()` runs, NEVER call `unmark_for()`, and remove the request lock cleanly.
    #[test]
    fn quarantined_landed_put_never_calls_unmark_for_and_cleans_lock() {
        use keeper_accounts_api::Role;
        use keeper_ports::written::{MarkStays, WrittenMarks};
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        struct CountingMarks(Arc<AtomicUsize>);
        impl WrittenMarks for CountingMarks {
            fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        for use_full_leave in [false, true] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = crate::Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let entry_id = server.create_file(
                "owner",
                &root,
                "marked.md",
                &format!("sha256:{}", "c".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let unmark_calls = Arc::new(AtomicUsize::new(0));
            let files = crate::Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_marks(Arc::new(CountingMarks(Arc::clone(&unmark_calls))))
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let alpha_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "alpha").expect("alpha store"),
            );
            let beta_store = Arc::new(
                crate::local::LocalStore::open(&layout.local_db, at, "beta").expect("beta store"),
            );
            alpha_store.pin("notes", &entry_id, 1).expect("alpha pin");

            let req_id = "01J0000000000000000000KB21";
            let landed_unstamped = Pending {
                request_id: req_id.to_owned(),
                drive: "notes".to_owned(),
                op: PendingOp::Replace {
                    entry_id: entry_id.clone(),
                    expected_revision: "1".to_owned(),
                    parent_id: root.clone(),
                    name: "marked.md".to_owned(),
                },
                content_id: format!("sha256:{}", "d".repeat(64)),
                size: 4,
                mtime_ms: None,
                body: None,
                conflict_of: None,
                recreates: false,
                refused: None,
                written: false,
                landed: true,
                domain: None,
                membership: None,
                ambiguous_owner: false,
                again: None,
                typed: false,
                unseen_holder: None,
            };
            Queue::new(layout.queue_file.clone())
                .save(std::slice::from_ref(&landed_unstamped))
                .expect("seed landed queue");

            // Fire right after `find_current()` succeeded and before `claim_legacy_put()` in the
            // `if pending.landed` branch acquires `files-queue.json.lock`.
            let hook_layout = layout.clone();
            let hook_beta = Arc::clone(&beta_store);
            let hook_entry = entry_id.clone();
            let _hook = ClaimLegacyHookGuard::on(&layout.queue_file, move || {
                hook_beta
                    .pin("notes", &hook_entry, 1)
                    .expect("beta gains evidence");
                if use_full_leave {
                    crate::local::leave(&hook_layout, at, "beta").expect("beta leave");
                } else {
                    crate::local::fence_left(&hook_layout, at, "beta").expect("beta fence");
                }
            });

            let reports = files.flush().expect("flush completes held");
            assert_eq!(reports.len(), 1);
            assert!(
                reports[0].held,
                "quarantined landed put must be held (full_leave={use_full_leave})"
            );
            assert_eq!(
                unmark_calls.load(Ordering::SeqCst),
                0,
                "unmark_for MUST NOT be called for a quarantined landed put (full_leave={use_full_leave})"
            );
            let queue = Queue::new(layout.queue_file.clone());
            let raw = queue.load_raw().expect("load_raw");
            assert_eq!(raw.len(), 1);
            assert!(raw[0].ambiguous_owner);
            assert!(beta_store.pins("notes").expect("beta pins").is_empty());
            assert!(
                !queue.request_lock_path(req_id).exists(),
                "request lock must be cleaned up (full_leave={use_full_leave})"
            );
        }
    }

    /// Soon #1 (re-check #9): Departure (`leave()` or `fence_left()`) completing during
    /// `unmark_for()` before returning `Unmarked::Waiting` MUST fail closed and clean up BOTH the
    /// handoff AND the per-request `.lock` file instead of leaving an orphan lock behind.
    #[test]
    fn departure_during_unmark_waiting_cleans_up_request_lock() {
        use keeper_accounts_api::Role;
        use keeper_ports::written::{MarkStays, WrittenMarks};
        use keeper_ports::Replica as _;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use std::time::Duration;

        struct DepartThenWait {
            layout: crate::Layout,
            use_full_leave: bool,
        }
        impl WrittenMarks for DepartThenWait {
            fn take_away(&self, _entry_id: &str) -> Result<(), MarkStays> {
                if self.use_full_leave {
                    crate::local::leave(&self.layout, "https://hq.example/", "alpha")
                        .expect("leave during unmark");
                } else {
                    crate::local::fence_left(&self.layout, "https://hq.example/", "alpha")
                        .expect("fence during unmark");
                }
                Err(MarkStays::Waiting)
            }
        }

        for use_full_leave in [false, true] {
            let dir = tempfile::tempdir().expect("dir");
            let state = dir.path().join("state");
            let layout = crate::Layout::under(&state);
            let at = "https://hq.example/";
            std::fs::create_dir_all(&state).expect("state dir");
            std::fs::write(state.join("alpha.sqlite"), b"").expect("alpha replica");
            std::fs::write(state.join("beta.sqlite"), b"").expect("beta replica");

            let server = FilesServer::new("alpha");
            let root = server.create_drive("owner", "notes");
            let entry_id = server.create_file(
                "owner",
                &root,
                "wait-unmark.md",
                &format!("sha256:{}", "e".repeat(64)),
                4,
            );
            let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
            for unit in crate::units("alpha", "ana", "ana.1") {
                replica.subscribe(unit).expect("subscribe");
            }
            replica.pull();

            let files = crate::Files::new(at, replica.source("alpha"), None, &layout)
                .expect("files")
                .with_marks(Arc::new(DepartThenWait {
                    layout: layout.clone(),
                    use_full_leave,
                }))
                .with_receipt_wait(Duration::from_millis(500));
            files.subscribe_drives().expect("drives");
            replica.pull();

            let req_id = "01J0000000000000000000KB22";
            let queued = Pending {
                request_id: req_id.to_owned(),
                drive: "notes".to_owned(),
                op: PendingOp::Replace {
                    entry_id,
                    expected_revision: "1".to_owned(),
                    parent_id: root.clone(),
                    name: "wait-unmark.md".to_owned(),
                },
                content_id: format!("sha256:{}", "f".repeat(64)),
                size: 4,
                mtime_ms: None,
                body: None,
                conflict_of: None,
                recreates: false,
                refused: None,
                written: false,
                landed: false,
                domain: Some("alpha".to_owned()),
                membership: Some(0),
                ambiguous_owner: false,
                again: None,
                typed: false,
                unseen_holder: None,
            };
            let queue = Queue::new(layout.queue_file.clone());
            queue.save(std::slice::from_ref(&queued)).expect("seed");
            let handoff = queue.handoff(req_id);
            std::fs::write(&handoff, b"{}").expect("seed handoff");

            let result = files.flush();
            assert!(
                result.is_err(),
                "flush must fail closed after departure during unmark_for (full_leave={use_full_leave})"
            );
            assert!(
                !queue.request_lock_path(req_id).exists(),
                "request lock must be cleaned up on Unmarked::Waiting after departure (full_leave={use_full_leave})"
            );
            assert!(
                !handoff.exists(),
                "handoff must be cleaned up on Unmarked::Waiting after departure (full_leave={use_full_leave})"
            );
        }
    }
}
