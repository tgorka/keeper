//! Pinned, cached, placeholder (story 119.1): what of a drive this device
//! holds as real files, and when it lets them go.
//!
//! A drive may have a folder on this device (device-local, [`Files::set_folder`]).
//! A file is **virtual** there until it is materialized: decision 1 (DF/OQ-12)
//! puts no file at all at a virtual path, so `grep -r`, `du` and an indexer
//! read nothing and fetch nothing (NFR-E119-3); a listing comes from the
//! manifest with the true size and content id. **Materialize** fetches through
//! 116.4's grant and 115.3's ranged transfer into a `.keeper.<ulid>.tmp` beside
//! the destination, resumable from what is on disk, and publishes by
//! `rename(2)` only once the whole body hashes to its content id. A **pin**
//! (a row of `pins`, never the manifest) keeps a file or a folder's files here
//! and fetches what arrives under it.
//!
//! **Release** ports `keeper-sync`'s guard order and budgets (moved to
//! `keeper-folder`): the pin is checked first and again just before the
//! delete, then the bytes by hash (`Modified`), then whether a process holds
//! the file (`Open`, `OpenUnknown`: decision 2's macOS policy (R2); phones and
//! Windows keep (R1)), then the
//! server's word that its manifest names the content and its store holds it
//! (`UnprovenOnRemote`); the file is unlinked, never truncated, so a reader of
//! the old inode keeps its bytes. The clocks are `keeper-folder`'s
//! `release_due_at`: a fetched file one TTL after its last use, a file written
//! here one TTL after the server accepted the change naming its content id,
//! never before. A pass is triggered inside `keeper-files`: the success edge
//! ([`Files::on_round`]), a person's request, or the drive's schedule, under
//! the drive's device-local release mode; no task row is read or written.
//!
//! Leaving a domain ([`leave`], called on 114.5's "left" observation) deletes
//! the cache, the waiting puts and this device's rows of the domain, and every
//! later call refuses with one sentence; materialized files stay in their
//! folders as plain files.

pub(crate) mod boot;
pub(crate) mod held;
pub(crate) mod laid_by;
pub mod store;

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use keeper_files_api::local::{
    admit, parse_slot, read_setting, slot_due, write_setting, Declined, FileState, LocalRefusal,
    LocalState, ModeRefusal, PinSource, ReleaseGate, ReleaseMode, Trigger,
};
use keeper_files_api::recording::{DOCUMENT, MANIFEST};
use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_folder::exclude::PatternSet;
pub use keeper_folder::platform::{dev_ino_matches_u32, dev_u32, OpenFileState};
#[cfg(target_os = "linux")]
pub use keeper_folder::platform::{
    probe_open_file_state as proc_open_file_state, snapshot_open_probe as proc_snapshot_open_probe,
};
use keeper_folder::release::{
    release_due_at, MaterializedRow, RELEASE_BUDGET_BYTES, RELEASE_BUDGET_OBJECTS,
};
use keeper_folder::volume::{self, VolumeStatus};
use keeper_ports::transfer::{DownloadReference, Progress};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::folder::{DirHandle, Marker};
use crate::live_tree::{LiveTree, Named};
use crate::queue::PendingOp;
use crate::tree::{Folders, Listed};
use crate::{Files, FilesError, Layout, Target};

pub use store::{DriveRow, FolderBinding, LocalStore, MarkCleanup, PendingRow, Row, Seen};

/// Per-drive post-stop state lazily cached across a pin sweep, keyed by each entry's
/// resolved drive (not the pin's originating drive) so cross-drive moves respect the
/// destination drive's post-stop state.
struct SweepDriveState {
    unwalked: bool,
    held_rows: HashSet<String>,
}

struct SweepCache<'a> {
    files: &'a Files,
    by_drive: std::collections::HashMap<String, SweepDriveState>,
}

impl<'a> SweepCache<'a> {
    fn new(files: &'a Files) -> Self {
        Self {
            files,
            by_drive: std::collections::HashMap::new(),
        }
    }

    fn state(&mut self, drive: &str) -> Result<&SweepDriveState, FilesError> {
        if !self.by_drive.contains_key(drive) {
            let state = SweepDriveState {
                unwalked: self.files.local.is_unwalked(drive)?,
                held_rows: self.files.local.held_rows(drive)?,
            };
            self.by_drive.insert(drive.to_owned(), state);
        }
        self.by_drive
            .get(drive)
            .ok_or_else(|| FilesError::Row(format!("sweep cache missing {drive}")))
    }

    fn invalidate(&mut self, drive: &str) {
        self.by_drive.remove(drive);
    }
}

/// The release window a drive has when none is set: `keeper-sync`'s default.
pub const DEFAULT_RELEASE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// The drive key of the domain-wide release setting.
pub const DOMAIN_WIDE: &str = "";

/// Bytes between two progress writes of a fetch in flight.
const PROGRESS_STEP: u64 = 1 << 20;

/// What a call reads the time from (epoch ms).
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
/// The free bytes of the volume holding a path.
pub type SpaceProbe = Arc<dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync>;
/// Whether a process holds a file open.
pub type OpenProbe = Arc<dyn Fn(&Path) -> OpenFileState + Send + Sync>;
/// Builds one snapshot open-file probe for a whole `release()` sweep.
pub type OpenPassProbe = Arc<dyn Fn() -> OpenProbe + Send + Sync>;

/// The device's clock, disk and process probes; each replaceable in tests.
#[derive(Clone)]
pub struct Probes {
    pub clock: Clock,
    pub space: SpaceProbe,
    pub open: OpenProbe,
    /// Optional per-sweep snapshot factory used by `release()` instead of calling `open` per file.
    pub open_pass: Option<OpenPassProbe>,
    /// This device's offset from UTC, for a schedule's slot.
    pub utc_offset_minutes: i32,
}

/// Default per-file open probe; when `Probes::open` still points to this exact
/// `Arc` (`ArcInner` gives a unique address while this static lives) and
/// `open_pass` is `None`, Linux `release()` sweeps upgrade to a single
/// per-sweep `/proc` snapshot instead of walking `/proc` per file.
static DEFAULT_OPEN_PROBE: LazyLock<OpenProbe> =
    LazyLock::new(|| Arc::new(keeper_folder::platform::probe_open_file_state));

impl Default for Probes {
    fn default() -> Self {
        Self {
            clock: Arc::new(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
                    .unwrap_or_default()
            }),
            space: Arc::new(|path: &Path| fs4::available_space(path)),
            open: Arc::clone(&DEFAULT_OPEN_PROBE),
            open_pass: None,
            utc_offset_minutes: 0,
        }
    }
}

/// What a materialize did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Materialized {
    pub entry: Listed,
    /// The file in the drive's folder.
    pub file: PathBuf,
    /// Whether a transfer ran (`false`: the bytes were already there).
    pub fetched: bool,
    pub bytes_fetched: u64,
}

/// What a pin did: the pin, and what of it came here now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pinned {
    pub entry: Listed,
    pub arrived: Vec<String>,
    pub refused: Vec<LocalRefusal>,
    /// Fetches that failed for another reason (offline, the store), by path;
    /// the next round tries again.
    pub failed: Vec<(String, String)>,
    /// Labelled entries (ruling 56) the pin covers and this device neither
    /// pinned nor fetched, by path: their `sources` is not empty here, or the
    /// server refused their bytes as labelled.
    pub left_out: Vec<String>,
}

impl Pinned {
    fn of(entry: Listed) -> Self {
        Self {
            entry,
            arrived: Vec::new(),
            refused: Vec::new(),
            failed: Vec::new(),
            left_out: Vec::new(),
        }
    }
}

/// A drive's pin rules and size floor, compiled once.
pub(crate) struct RuleSet {
    set: Option<PatternSet>,
    floor: Option<u64>,
    reach: Reach,
}

/// All that pins files of one drive.
pub(crate) struct DrivePins {
    pub(crate) entries: HashSet<String>,
    pub(crate) rules: RuleSet,
}

/// Where in a drive a file that a rule pins can be. It leaves out only what no
/// rule can match: whatever a rule says that is not told here is everywhere.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reach {
    /// Anywhere: every folder is looked through.
    everywhere: bool,
    /// The folders some rules are anchored below, name by name. A rule matches
    /// names as they are written, capitals and all.
    below: Vec<Vec<String>>,
    /// The names some rules give, of a file in any folder.
    named: Vec<String>,
}

impl Reach {
    fn of(rules: &[String], floor: Option<u64>) -> Self {
        let plain = crate::moved::is_plain;
        let mut reach = Self {
            everywhere: floor.is_some(),
            ..Self::default()
        };
        // As they are compiled (`keeper_folder::exclude`): trimmed, a blank one is
        // none, and `**/name` and `name` are one.
        for rule in rules.iter().map(|rule| rule.trim()) {
            if rule.is_empty() {
                continue;
            }
            let anywhere = rule.strip_prefix("**/").unwrap_or(rule);
            if !anywhere.contains('/') {
                if !plain(anywhere) {
                    reach.everywhere = true;
                } else if !reach.named.iter().any(|named| named == anywhere) {
                    reach.named.push(anywhere.to_owned());
                }
                continue;
            }
            let mut names: Vec<&str> = rule.split('/').collect();
            names.pop();
            let folders: Vec<String> = names
                .into_iter()
                .take_while(|name| plain(name))
                .map(str::to_owned)
                .collect();
            match folders.is_empty() {
                true => reach.everywhere = true,
                false => reach.below.push(folders),
            }
        }
        reach
    }

    /// Whether the folder at `path` holds, at any depth, what an anchored rule
    /// can match.
    fn leads_through(&self, path: &str) -> bool {
        self.everywhere
            || self.below.iter().any(|folders| {
                let mut names = path.split('/').zip(folders);
                names.all(|(name, folder)| name == folder)
            })
    }
}

impl RuleSet {
    pub(crate) fn is_empty(&self) -> bool {
        self.set.is_none() && self.floor.is_none()
    }

    /// Whether a file at `path` of `size` bytes is pinned by a rule: its path
    /// matches one, or it is smaller than the floor.
    pub(crate) fn source_of(&self, path: &str, size: Option<u64>) -> PinSource {
        let by_path = self
            .set
            .as_ref()
            .is_some_and(|set| set.matches(Path::new(path)));
        let by_size = matches!((self.floor, size), (Some(floor), Some(size)) if size < floor);
        if by_path || by_size {
            PinSource::Rule
        } else {
            PinSource::None
        }
    }
}

/// What a release pass did on one drive.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DriveRelease {
    pub drive: String,
    /// Why the pass did not run, and its sentence.
    pub declined: Option<Declined>,
    pub sentence: Option<String>,
    pub released: Vec<String>,
    pub refused: Vec<LocalRefusal>,
    /// The pass stopped at a budget; the rest wait for the next one.
    pub budget_stopped: bool,
}

/// What [`Files::on_round`] did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoundReport {
    pub pins: Vec<Pinned>,
    pub edge: Vec<DriveRelease>,
    pub scheduled: Vec<DriveRelease>,
}

/// A drive's card (UX-DR-E119-6): its folder, mode, what it holds here, and
/// (`held`) what the drive's folder has to check since the system stopped and
/// what came back.
#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DriveCardVm {
    pub domain: String,
    pub drive: String,
    pub folder: Option<String>,
    pub mode: Option<ReleaseMode>,
    pub mode_sentence: Option<String>,
    pub materialized: u32,
    #[ts(type = "number")]
    pub materialized_bytes: u64,
    pub pinned: u32,
    pub warning: Option<String>,
    pub error: Option<String>,
    /// What write-back is doing in the drive's folder (119.2): filled in by
    /// the shell from the domain's [`crate::writeback::WriteBack`] cards.
    pub write_back: Option<crate::writeback::WriteBackVm>,
    // What the drive's folder has to check since the system stopped, and what came back.
    #[ts(optional = nullable)]
    pub held: Option<crate::after_stop::HeldVm>,
    /// Damaged live drafts linked to files in this drive that keeper cannot read (story 0.9).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(
        optional,
        as = "Option<Vec<crate::unreadable_drafts::UnreadableDraftVm>>"
    )]
    pub unreadable_drafts: Vec<crate::unreadable_drafts::UnreadableDraftVm>,
}

fn local(refusal: LocalRefusal) -> FilesError {
    FilesError::Local(refusal)
}

/// Work begun under a folder since chosen again: what it found is not
/// recorded against the new one.
fn chosen_again(drive: &str) -> FilesError {
    FilesError::PathRefused(format!("the folder of {drive} was chosen again"))
}

/// Why a drive's folder is not its bound folder now (119.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unbound {
    /// The folder, or the volume it is bound to, is not here.
    Gone,
    /// It is here, and the system does not let keeper open it.
    Shut,
    /// It did not open, and nobody can say whether it is here: a disk that was pulled out may
    /// answer so.
    Unopened,
    /// A folder is at the path, but not the one chosen: its marker is
    /// missing, another generation's, or unreadable.
    Foreign,
}

/// A drive's folder proven to be its bound folder: the generation it is
/// bound at, and the handle the proof was read through.
pub(crate) struct Bound {
    pub(crate) generation: String,
    pub(crate) dir: DirHandle,
}

fn io(what: &str) -> impl Fn(std::io::Error) -> FilesError + '_ {
    move |error| FilesError::storage(what, &error)
}

/// The content id of the file at `path` (`sha256:<hex>`), read in steps;
/// `None` when nothing is there.
pub(crate) fn content_at(path: &Path) -> Result<Option<String>, FilesError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FilesError::storage("read", &error)),
    };
    content_of(file).map(Some)
}

fn content_of(file: File) -> Result<String, FilesError> {
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = reader.read(&mut buffer).map_err(io("read"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// The content id of the regular file `name` in `dir`, opened through the
/// handle and never through a link; `None` when nothing is there. A link
/// or anything but a regular file there is not keeper's: `path` is refused
/// as [`LocalRefusal::Modified`].
fn content_in(dir: &DirHandle, name: &OsStr, path: &str) -> Result<Option<String>, FilesError> {
    let file = match dir.open_file(name) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if crate::folder::through_link(&error) => return Err(not_ours(path)),
        Err(error) => return Err(FilesError::storage("read", &error)),
    };
    if !file.metadata().map_err(io("read"))?.is_file() {
        return Err(not_ours(path));
    }
    content_of(file).map(Some)
}

/// The length of the regular file `name` in `dir`, never through a link.
fn len_in(dir: &DirHandle, name: &str) -> Option<u64> {
    dir.file(OsStr::new(name))
        .ok()
        .flatten()
        .map(|(_, sample)| sample.size)
}

fn not_ours(path: &str) -> FilesError {
    local(LocalRefusal::Modified {
        path: path.to_owned(),
    })
}

/// Remove `row`'s download in flight (its temp file and partial download)
/// from `dir`, the folder that holds the file, through the handle.
fn discard_tmp(dir: &DirHandle, row: Option<&Row>) {
    if let Some(tmp) = row.and_then(|row| row.fetch_tmp.as_ref()) {
        let _ = dir.remove_file(OsStr::new(&format!("{tmp}.part")));
        let _ = dir.remove_file(OsStr::new(tmp));
    }
}

/// `error` from a byte grant: the server's refusal of a labelled entry's
/// bytes (ruling 56) as [`FilesError::Labelled`] naming `path`, any other as
/// itself.
pub(crate) fn labelled_or(error: keeper_ports::ReplicaError, path: &str) -> FilesError {
    match error {
        keeper_ports::ReplicaError::Remote { code, .. } if code == keeper_ports::LABELLED => {
            FilesError::Labelled(path.to_owned())
        }
        other => FilesError::Replica(other),
    }
}

/// Read labelled entry ids for `domain` directly from its replica without
/// opening any local store or filesystem state.
pub(crate) fn query_labelled_entries(
    source: &keeper_ports::Source,
    domain: &str,
) -> Result<HashSet<String>, FilesError> {
    let rows = match source.replica.query(
        "SELECT id, sources FROM files_entry_sources WHERE domain = ?",
        &[serde_json::json!(domain)],
    ) {
        Ok(rows) => rows,
        Err(error) if crate::graph::absent_table(&error) => return Ok(HashSet::new()),
        Err(error) => return Err(FilesError::from(error)),
    };
    Ok(rows
        .iter()
        .filter(|row| row.get("sources").is_some_and(non_empty_sources))
        .filter_map(|row| row.get("id").and_then(|id| id.as_str()).map(str::to_owned))
        .collect())
}

/// Whether a `sources` cell holds a non-empty array (as JSON or as its text).
fn non_empty_sources(cell: &serde_json::Value) -> bool {
    match cell {
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::String(text) => serde_json::from_str::<serde_json::Value>(text)
            .map_or(true, |parsed| non_empty_sources(&parsed)),
        serde_json::Value::Null => false,
        _ => true,
    }
}

fn file_len(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|metadata| metadata.len())
}

/// The device and inode of the folder at `path` (never through a link
/// there); `None` where it is not a folder or the platform has none.
#[cfg(unix)]
fn dir_id_at(path: &Path) -> Option<store::FolderId> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::symlink_metadata(path).ok()?;
    let dev = held::dev_of_metadata(path, &meta);
    meta.is_dir().then(|| (dev, meta.ino()))
}

#[cfg(not(unix))]
fn dir_id_at(_path: &Path) -> Option<store::FolderId> {
    None
}

/// The nearest directory at or above `path` that exists (a volume to ask).
fn existing_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors().find(|candidate| candidate.is_dir())
}

#[cfg(all(test, feature = "module"))]
static FAIL_SYNC_DIRS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Test-only guard injecting a deterministic `sync_dir` failure for `dir` until dropped.
#[cfg(all(test, feature = "module"))]
pub(crate) struct FailDirSyncGuard(PathBuf);

#[cfg(all(test, feature = "module"))]
impl FailDirSyncGuard {
    pub(crate) fn on(dir: &Path) -> Self {
        let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        FAIL_SYNC_DIRS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone());
        Self(key)
    }
}

#[cfg(all(test, feature = "module"))]
impl Drop for FailDirSyncGuard {
    fn drop(&mut self) {
        FAIL_SYNC_DIRS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// Durably fsync directory `dir` so renames/unlinks inside it survive power loss.
pub(crate) fn sync_dir(dir: &Path) -> Result<(), FilesError> {
    #[cfg(all(test, feature = "module"))]
    {
        let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if FAIL_SYNC_DIRS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key)
        {
            return Err(FilesError::storage(
                "sync dir",
                &std::io::Error::other("injected directory sync_all failure"),
            ));
        }
    }
    #[cfg(unix)]
    {
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|error| FilesError::storage("sync dir", &error))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Fsync `dir` when it exists; `Ok(())` only if `dir` does not exist (`NotFound`).
/// Propagates permission or other metadata I/O errors instead of treating them as absence.
pub(crate) fn sync_dir_if_exists(dir: &Path) -> Result<(), FilesError> {
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => sync_dir(dir),
        Ok(_) => Err(FilesError::Storage(format!(
            "sync dir: {} is not a directory",
            dir.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(FilesError::storage("sync dir", &error)),
    }
}

/// Delete leftover staging/handoff files beside `layout.queue_file` for a confirmed single-domain
/// departure, preserving `files-queue.json.lock` (and any active per-request `.lock` file) so
/// cross-process `flock` inodes stay stable. A late `.handoff` whose put is already in `laid-by/`
/// is moved into `laid-by/` rather than deleted (failing closed on lookup error).
fn purge_single_domain_queue_sidecars(
    layout: &Layout,
    store: &LocalStore,
) -> Result<(), FilesError> {
    remove_file(&layout.queue_file.with_added_extension("tmp"))?;
    if let (Some(dir), Some(name)) = (
        layout.queue_file.parent(),
        layout.queue_file.file_name().and_then(|name| name.to_str()),
    ) {
        let prefix = format!("{name}.");
        let main_lock = format!("{name}.lock");
        let laid = laid_by::LaidBy::of_store(layout, store);
        if let Ok(read) = std::fs::read_dir(dir) {
            for item in read.flatten() {
                let file = item.file_name();
                let file = file.to_string_lossy();
                if !file.starts_with(&prefix) {
                    continue;
                }
                if file.ends_with(".handoff") {
                    if laid.has_put_for_handoff(&item.path())? {
                        laid.take_handoff(&item.path())?;
                    } else {
                        remove_file(&item.path())?;
                    }
                } else if file.ends_with(".json.tmp") || file.ends_with(".tmp") {
                    remove_file(&item.path())?;
                } else if file.ends_with(".lock") && file != main_lock {
                    crate::queue::try_remove_unused_lock(&item.path(), &layout.queue_file);
                }
            }
        }
    }
    Ok(())
}

/// Ownership classification of a legacy unstamped (`domain: None`) queue entry or live draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyOwnership {
    /// Confirmed to belong to the current domain (either in a confirmed single-domain layout, or
    /// by positive ownership evidence for this domain with confirmed absence of other-domain
    /// ownership in a shared layout).
    Mine,
    /// Confirmed to belong to another domain sharing this layout.
    Other,
    /// Shared layout (or lookup error) without unambiguous positive ownership evidence: MUST NOT
    /// be loaded, sent, deleted, or restamped.
    Ambiguous,
}

/// Complete the filesystem purge for departure generation `expected` under the cross-process
/// queue/lifecycle lock, only if `purge_pending == Some(expected)`, `departures == expected`, and
/// `left` is still set. Revalidates under the lock whether another domain now shares `layout`,
/// never blind-wipes drafts or queue entries stamped for another domain, and deletes this domain's
/// local ownership rows ONLY after cleanup and ambiguity marking succeed.
pub(crate) fn complete_pending_purge(
    layout: &Layout,
    store: &LocalStore,
    expected: i64,
) -> Result<bool, FilesError> {
    let _lock = crate::queue::lock_queue_file(&layout.queue_file)?;
    if store.purge_pending()? == Some(expected)
        && store.departures()? == expected
        && store.left()?.is_some()
    {
        purge_for_departure_locked(layout, store, expected)?;
        store.finish_purge_rows(expected)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Complete a shared-layout domain-scoped `fence_left` cleanup for generation `expected` under
/// `files-queue.json.lock` while `store`'s local ownership rows are still present. Marks any
/// ambiguous unstamped entries/drafts durably as `ambiguous_owner = true` before calling
/// [`LocalStore::finish_fence_rows`] to drop this domain's local ownership rows.
pub(crate) fn complete_pending_fence(
    layout: &Layout,
    store: &LocalStore,
    expected: i64,
) -> Result<bool, FilesError> {
    let _lock = crate::queue::lock_queue_file(&layout.queue_file)?;
    if store.fence_pending()? == Some(expected)
        && store.departures()? == expected
        && store.left()?.is_some()
    {
        fence_cleanup_locked(layout, store, expected)?;
        store.finish_fence_rows(expected)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Fields inspected during domain cleanup once a live draft or `.copy` file has been
/// validated as a complete, readable `LiveDraft` with no `.kseal` companion.
struct DraftCleanupInfo {
    entry_id: String,
    domain: Option<String>,
    membership: Option<i64>,
    ambiguous_owner: bool,
    /// It holds something that the server may not have.
    unsent: bool,
}

enum DraftCleanupRead {
    Present(DraftCleanupInfo),
    Missing,
    Unreadable,
}

fn strip_sealed_ending(name: &str) -> Option<&str> {
    let (at, _) = name.rmatch_indices('.').next()?;
    let (stem, end) = name.split_at(at);
    keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING).then_some(stem)
}

fn is_sealed_entry(name: &str) -> bool {
    strip_sealed_ending(name).is_some()
}

fn has_sealed_companion(path: &Path) -> std::io::Result<bool> {
    let mut sealed = path.as_os_str().to_os_string();
    sealed.push(keeper_ports::sealed::SEALED_ENDING);
    match std::fs::symlink_metadata(Path::new(&sealed)) {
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
        if entry.file_name().to_str().is_some_and(|name| {
            strip_sealed_ending(name)
                .is_some_and(|stem| keeper_paths::names::same_entry_folded(stem, plain_name))
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(feature = "module")]
fn read_draft_for_cleanup(path: &Path) -> DraftCleanupRead {
    match crate::live_draft::read_state(path) {
        crate::live_draft::DraftRead::Absent => DraftCleanupRead::Missing,
        crate::live_draft::DraftRead::Unreadable => DraftCleanupRead::Unreadable,
        crate::live_draft::DraftRead::Open(draft) => DraftCleanupRead::Present(DraftCleanupInfo {
            unsent: draft.holds_unsent(),
            entry_id: draft.entry_id,
            domain: draft.domain,
            membership: draft.membership,
            ambiguous_owner: draft.ambiguous_owner,
        }),
    }
}

/// Complete `LiveDraft` validation mirror used when `keeper-files` is built without the
/// `module` feature: requires every mandatory `LiveDraft` field so truncated/partial JSON
/// is never mistaken for a valid draft and never deleted during departure cleanup.
#[cfg(not(feature = "module"))]
fn read_draft_for_cleanup(path: &Path) -> DraftCleanupRead {
    #[derive(serde::Deserialize)]
    struct CompleteDraftStep {
        #[allow(dead_code)]
        commit: String,
        #[allow(dead_code)]
        client: u64,
        #[allow(dead_code)]
        clock: u32,
        #[allow(dead_code)]
        splices: Vec<keeper_files_api::live_file::LiveTextSplice>,
    }

    #[derive(serde::Deserialize)]
    struct CompleteLiveDraft {
        entry_id: String,
        #[allow(dead_code)]
        actor: String,
        #[allow(dead_code)]
        opened_at_ms: i64,
        #[allow(dead_code)]
        opened_by_actor: String,
        synced_text: String,
        #[serde(default)]
        ground_is_sure: bool,
        #[serde(default)]
        sent: Vec<CompleteDraftStep>,
        text: String,
        #[allow(dead_code)]
        crdt: String,
        commits: Vec<String>,
        #[serde(default)]
        domain: Option<String>,
        #[serde(default)]
        membership: Option<i64>,
        #[serde(default)]
        #[allow(dead_code)]
        membership_unverified: bool,
        #[serde(default)]
        ambiguous_owner: bool,
    }

    match has_sealed_companion(path) {
        Ok(true) | Err(_) => return DraftCleanupRead::Unreadable,
        Ok(false) => {}
    }
    let lmeta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DraftCleanupRead::Missing;
        }
        Err(_) => return DraftCleanupRead::Unreadable,
    };
    if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
        return DraftCleanupRead::Unreadable;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        opts.custom_flags(flags.bits().cast_signed());
    }
    let mut file = match opts.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DraftCleanupRead::Missing;
        }
        Err(_) => return DraftCleanupRead::Unreadable,
    };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return DraftCleanupRead::Unreadable;
    }
    match serde_json::from_slice::<CompleteLiveDraft>(&bytes) {
        Ok(draft) => DraftCleanupRead::Present(DraftCleanupInfo {
            unsent: !draft.ground_is_sure
                || draft.text != draft.synced_text
                || !(draft.sent.is_empty() && draft.commits.is_empty()),
            entry_id: draft.entry_id,
            domain: draft.domain,
            membership: draft.membership,
            ambiguous_owner: draft.ambiguous_owner,
        }),
        Err(_) => DraftCleanupRead::Unreadable,
    }
}

/// Whether `db_path`'s `_syncular_units` proves it is solely a replica of `domain` (e.g. a
/// per-client test replica like `tab-1.sqlite` whose only subscribed units belong to `domain`).
fn replica_belongs_solely_to_domain(db_path: &Path, domain: &str) -> bool {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(200));
    let Ok(mut stmt) = conn.prepare("SELECT scopes FROM _syncular_units") else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
        return false;
    };
    let prefix = format!("{domain}/");
    let mut saw_own = false;
    for row in rows {
        let Ok(raw) = row else {
            return false;
        };
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&raw)
        else {
            return false;
        };
        for (key, value) in &map {
            let Some(text) = value.as_str() else {
                continue;
            };
            match key.as_str() {
                "dir" => {
                    if text == domain {
                        saw_own = true;
                    } else {
                        return false;
                    }
                }
                "files_drive" | "files_live" => {
                    if text.starts_with(&prefix) {
                        saw_own = true;
                    } else {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }
    saw_own
}

/// Partition sibling `.sqlite` replica files beside `state_dir` into `(own_replicas, other_replicas)`.
/// Returns `Err` if `state_dir` cannot be read so callers treat unreadable directories conservatively.
fn split_domain_replicas(
    state_dir: &Path,
    domain: &str,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), FilesError> {
    let own_name = format!("{domain}.sqlite");
    let read = match std::fs::read_dir(state_dir) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), Vec::new()));
        }
        Err(error) => return Err(FilesError::storage("state dir", &error)),
    };
    let mut own = Vec::new();
    let mut other = Vec::new();
    for entry in read {
        let entry = entry.map_err(|error| FilesError::storage("state dir", &error))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".sqlite")
            || name == "files.sqlite"
            || name.ends_with(".blob-access.sqlite")
        {
            continue;
        }
        if name == own_name || replica_belongs_solely_to_domain(&path, domain) {
            own.push(path);
        } else {
            other.push(path);
        }
    }
    Ok((own, other))
}

fn replica_has_entry(db_path: &Path, entry_id: &str) -> Result<bool, FilesError> {
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| FilesError::Storage(format!("replica: {error}")))?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    let has_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'files_entries')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| FilesError::Storage(format!("replica: {error}")))?;
    if !has_table {
        return Ok(false);
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM files_entries WHERE id = ?1)",
        rusqlite::params![entry_id],
        |row| row.get(0),
    )
    .map_err(|error| FilesError::Storage(format!("replica: {error}")))
}

fn any_replica_has_entry(replicas: &[PathBuf], entry_id: &str) -> Result<bool, FilesError> {
    for replica in replicas {
        if replica_has_entry(replica, entry_id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `layout` is (or may be) shared with another domain besides `store.domain()`.
/// Returns `true` conservatively on any SQLite, directory, queue, or draft read failure so a
/// single-domain purge never runs when sibling work might exist.
pub(crate) fn is_shared_layout(layout: &Layout, store: &LocalStore) -> bool {
    let domain = store.domain();
    if !matches!(store.has_other_domain(), Ok(false)) {
        return true;
    }
    if let Some(state_dir) = layout.local_db.parent() {
        match split_domain_replicas(state_dir, domain) {
            Ok((_, other)) if !other.is_empty() => return true,
            Err(_) => return true,
            Ok(_) => {}
        }
    }
    match crate::queue::Queue::new(layout.queue_file.clone()).load_raw() {
        Ok(entries) => {
            if entries
                .iter()
                .any(|entry| entry.domain.as_deref().is_some_and(|d| d != domain))
            {
                return true;
            }
        }
        Err(_) => return true,
    }
    let drafts_dir = layout.live_drafts_dir();
    match std::fs::read_dir(&drafts_dir) {
        Ok(read) => {
            for item in read {
                let Ok(item) = item else {
                    return true;
                };
                let path = item.path();
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(is_sealed_entry)
                {
                    // Standalone `.kseal`/`.KSEAL` files are preserved unconditionally by
                    // `purge_domain_drafts`, without making a single-domain layout look shared
                    // and blocking `cache/`/`plans/` cleanup.
                    continue;
                }
                if !path
                    .extension()
                    .is_some_and(|ext| ext == "json" || ext == "copy")
                {
                    continue;
                }
                match read_draft_for_cleanup(&path) {
                    DraftCleanupRead::Present(info)
                        if info.domain.as_deref().is_some_and(|d| d != domain) =>
                    {
                        return true;
                    }
                    DraftCleanupRead::Present(_) | DraftCleanupRead::Missing => {}
                    DraftCleanupRead::Unreadable => return true,
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return true,
    }
    false
}

/// Classify a legacy unstamped (`domain: None`) queue entry or draft in `state_dir`.
///
/// In a confirmed single-domain layout (`!is_shared`), unstamped entries belong to `store.domain()`.
/// In a shared layout (or whenever any lookup fails), positive ownership evidence for `store.domain()`
/// AND confirmed absence of other-domain ownership is required; missing evidence or lookup errors
/// return [`LegacyOwnership::Ambiguous`] so ambiguous sibling records are never sent, deleted, or
/// restamped.
pub(crate) fn classify_unstamped(
    state_dir: &Path,
    store: &LocalStore,
    is_shared: bool,
    request_id: Option<&str>,
    entry_id: &str,
    parent_id: Option<&str>,
) -> LegacyOwnership {
    if !is_shared {
        return LegacyOwnership::Mine;
    }
    let Ok((own_replicas, other_replicas)) = split_domain_replicas(state_dir, store.domain())
    else {
        return LegacyOwnership::Ambiguous;
    };
    if let Some(req) = request_id {
        let (Ok(own), Ok(other)) = (
            store.own_domain_owns_request(req),
            store.other_domain_owns_request(req),
        ) else {
            return LegacyOwnership::Ambiguous;
        };
        match (own, other) {
            (true, false) => return LegacyOwnership::Mine,
            (false, true) => return LegacyOwnership::Other,
            (true, true) => return LegacyOwnership::Ambiguous,
            (false, false) => {}
        }
    }
    for id in std::iter::once(entry_id).chain(parent_id) {
        let (Ok(own_store), Ok(other_store), Ok(own_rep), Ok(other_rep)) = (
            store.own_domain_owns_id(id),
            store.other_domain_owns_id(id),
            any_replica_has_entry(&own_replicas, id),
            any_replica_has_entry(&other_replicas, id),
        ) else {
            return LegacyOwnership::Ambiguous;
        };
        let own = own_store || own_rep;
        let other = other_store || other_rep;
        match (own, other) {
            (true, false) => return LegacyOwnership::Mine,
            (false, true) => return LegacyOwnership::Other,
            (true, true) => return LegacyOwnership::Ambiguous,
            (false, false) => {}
        }
    }
    LegacyOwnership::Ambiguous
}

/// Durably stamp `"ambiguous_owner": true` on an unstamped draft or `.copy` JSON file so no
/// remaining domain can adopt it after the departing domain's ownership evidence is removed.
///
/// Returns a retryable [`FilesError::Storage`] on lock contention (`WouldBlock`), inode mismatch,
/// unreadable JSON, or directory sync failure so callers retain `fence_pending` / `purge_pending`
/// and local ownership rows until the marker is durably persisted.
fn mark_draft_ambiguous(path: &Path, is_json: bool) -> Result<(), FilesError> {
    use std::io::Write as _;
    let fail = |error: std::io::Error| FilesError::storage("live draft", &error);
    if has_sealed_companion(path).map_err(fail)? {
        return Err(FilesError::Storage(
            "live draft: sealed companion stands beside ambiguous draft".to_owned(),
        ));
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(fail(error)),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(FilesError::Storage(
            "live draft: ambiguous draft is not a regular file".to_owned(),
        ));
    }
    let _lock = if is_json {
        let lock_path = path.with_added_extension("lock");
        let mut acquired = None;
        for _ in 0..4 {
            let mut opts = std::fs::OpenOptions::new();
            opts.create(true).truncate(false).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600)
                    .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
            }
            let file = opts.open(&lock_path).map_err(fail)?;
            match file.try_lock() {
                Ok(()) if crate::queue::same_inode(&file, &lock_path) => {
                    acquired = Some(Some(file));
                    break;
                }
                Ok(()) => {
                    drop(file);
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(FilesError::Storage(
                        "live draft: busy while marking ambiguous owner".to_owned(),
                    ));
                }
                Err(std::fs::TryLockError::Error(error))
                    if error.kind() == std::io::ErrorKind::Unsupported =>
                {
                    acquired = Some(None);
                    break;
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(fail(error)),
            }
        }
        match acquired {
            Some(lock) => lock,
            None => {
                return Err(FilesError::Storage(
                    "live draft: lock inode unstable while marking ambiguous owner".to_owned(),
                ));
            }
        }
    } else {
        None
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(fail(error)),
    };
    let serde_json::Value::Object(mut obj) = serde_json::from_slice::<serde_json::Value>(&bytes)
        .map_err(|_| FilesError::Storage("live draft: unreadable ambiguous draft".to_owned()))?
    else {
        return Err(FilesError::Storage(
            "live draft: ambiguous draft is not a JSON object".to_owned(),
        ));
    };
    if obj
        .get("ambiguous_owner")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        return Ok(());
    }
    obj.insert("ambiguous_owner".to_owned(), serde_json::Value::Bool(true));
    let encoded = serde_json::to_vec(&serde_json::Value::Object(obj))
        .map_err(|_| FilesError::Storage("live draft: encode ambiguous marker".to_owned()))?;
    let staging = path.with_added_extension(format!("{}.tmp", ulid::Ulid::new()));
    let write_res = (|| -> Result<(), FilesError> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
        }
        let mut out = opts.open(&staging).map_err(fail)?;
        out.write_all(&encoded).map_err(fail)?;
        out.sync_all().map_err(fail)?;
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&staging, path) {
        let _ = std::fs::remove_file(&staging);
        return Err(fail(error));
    }
    if let Some(dir) = path.parent() {
        sync_dir(dir)?;
    }
    Ok(())
}

/// Whether `tmp_path` (`<draft>.json.<ulid>.tmp` or similar) appears to belong to an active
/// writer holding `<draft>.json.lock` or a draft stamped for another domain.
fn tmp_protected_by_other_or_lock(tmp_path: &Path, departing_domain: &str) -> bool {
    let Some(name) = tmp_path.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    let Some(dir) = tmp_path.parent() else {
        return true;
    };
    if let Some(idx) = name.find(".json.") {
        let json_name = &name[..idx + ".json".len()];
        let json_path = dir.join(json_name);
        let lock_path = json_path.with_added_extension("lock");
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&lock_path) {
            if matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
                return true;
            }
        }
        if let DraftCleanupRead::Present(info) = read_draft_for_cleanup(&json_path) {
            if info
                .domain
                .as_deref()
                .is_some_and(|d| d != departing_domain)
            {
                return true;
            }
        }
    }
    false
}

/// Scoped cleanup of `layout.live_drafts_dir()` for `store.domain()`. Never blind-wipes drafts
/// stamped for another domain, never deletes `ambiguous_owner` drafts, and never removes an
/// active writer's locked `.tmp` file.
///
/// When `stale_before` is `Some(generation)`, deletes only entries with
/// `membership_is_stale(membership, generation)`. When `mark_ambiguous` is `true`, durably
/// stamps `"ambiguous_owner": true` on ambiguous unstamped drafts before returning. When
/// `clean_orphans` is `true` (confirmed single-domain departure), also removes orphaned unlocked
/// `.tmp` / `.words` / subdirectories and tries `remove_dir` if empty.
fn purge_domain_drafts(
    layout: &Layout,
    store: &LocalStore,
    is_shared: bool,
    stale_before: Option<i64>,
    mark_ambiguous: bool,
    clean_orphans: bool,
) -> Result<(), FilesError> {
    let drafts_dir = layout.live_drafts_dir();
    let read = match std::fs::read_dir(&drafts_dir) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(FilesError::storage("live drafts", &error)),
    };
    let domain = store.domain();
    let state_dir = layout.local_db.parent().unwrap_or_else(|| Path::new("."));
    let mut kept_any = false;
    let mut words_files = Vec::new();
    for item in read {
        let item = item.map_err(|error| FilesError::storage("live drafts", &error))?;
        let path = item.path();
        if path.is_dir() {
            if clean_orphans && !is_shared {
                remove_tree(&path)?;
            } else {
                kept_any = true;
            }
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str());
        if ext == Some("lock") {
            kept_any = true;
            continue;
        }
        if ext == Some("tmp") {
            if clean_orphans && !is_shared && !tmp_protected_by_other_or_lock(&path, domain) {
                remove_file(&path)?;
            } else {
                kept_any = true;
            }
            continue;
        }
        if ext == Some("words") {
            words_files.push(path);
            continue;
        }
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_sealed_entry)
        {
            // Never remove sealed `.kseal`/`.KSEAL` drafts as unknown files.
            kept_any = true;
            continue;
        }
        let is_json = ext == Some("json");
        let is_copy = ext == Some("copy");
        if !is_json && !is_copy {
            if clean_orphans && !is_shared {
                remove_file(&path)?;
            } else {
                kept_any = true;
            }
            continue;
        }
        let info = match read_draft_for_cleanup(&path) {
            DraftCleanupRead::Present(info) => info,
            DraftCleanupRead::Missing => continue,
            DraftCleanupRead::Unreadable => {
                return Err(FilesError::Storage(
                    "live draft: unreadable draft during departure cleanup".to_owned(),
                ));
            }
        };
        if info.ambiguous_owner {
            kept_any = true;
            continue;
        }
        let ownership = match info.domain.as_deref() {
            Some(d) if d == domain => LegacyOwnership::Mine,
            Some(_) => LegacyOwnership::Other,
            None => classify_unstamped(state_dir, store, is_shared, None, &info.entry_id, None),
        };
        match ownership {
            LegacyOwnership::Mine => {
                let stale = match stale_before {
                    Some(generation) => crate::membership_is_stale(info.membership, generation),
                    None => true,
                };
                if !stale {
                    kept_any = true;
                    continue;
                }
                // What the server may not have is on no other device: it is laid by.
                if is_copy || info.unsent {
                    if !laid_by::LaidBy::of_store(layout, store).take_draft(&path)? {
                        kept_any = true;
                    }
                } else {
                    remove_file(&path)?;
                }
                if is_json {
                    crate::queue::try_remove_unused_lock(&path.with_added_extension("lock"), &path);
                }
            }
            LegacyOwnership::Ambiguous => {
                if mark_ambiguous {
                    mark_draft_ambiguous(&path, is_json)?;
                }
                kept_any = true;
            }
            LegacyOwnership::Other => {
                kept_any = true;
            }
        }
    }
    if clean_orphans && !is_shared && !words_files.is_empty() {
        let laid_by = laid_by::LaidBy::of_store(layout, store);
        if let Ok(entries) = crate::queue::Queue::new(layout.queue_file.clone()).load_raw() {
            let queued_paths: std::collections::HashSet<PathBuf> = entries
                .into_iter()
                .filter_map(|pending| match pending.body {
                    Some(crate::queue::PendingBody::Source(path)) => {
                        Some(laid_by::abs_or_self(&path))
                    }
                    _ => None,
                })
                .collect();
            for path in words_files {
                let abs = laid_by::abs_or_self(&path);
                if !path.with_extension("copy").exists() && !queued_paths.contains(&abs) {
                    if laid_by.holds_words(&path) {
                        if !laid_by.take_words_no_clobber(&path)? {
                            kept_any = true;
                        }
                    } else {
                        remove_file(&path)?;
                    }
                } else {
                    kept_any = true;
                }
            }
        } else {
            kept_any = true;
        }
    } else if !words_files.is_empty() {
        kept_any = true;
    }
    if clean_orphans && !kept_any {
        match std::fs::remove_dir(&drafts_dir) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                ) => {}
            Err(error) => return Err(FilesError::storage("leave", &error)),
        }
    }
    Ok(())
}

/// Purge departed state for `store.domain()` at departure `generation` while holding
/// `files-queue.json.lock`. Removes `cache/` and `plans/` only when initially unshared, then
/// re-checks `is_shared_layout` and runs strictly domain-scoped cleanup of `live-drafts/` and
/// `files-queue.json` so a sibling draft or queue entry published concurrently is never deleted.
fn purge_for_departure_locked(
    layout: &Layout,
    store: &LocalStore,
    generation: i64,
) -> Result<(), FilesError> {
    // Preserve post-stop hold state (`held`, `unsure`, `unwalked`, and domain-scoped post-stop
    // meta keys) before `finish_purge_rows` calls `delete_domain_rows`.
    laid_by::LaidBy::of_store(layout, store).take_after_stop(store)?;
    if !is_shared_layout(layout, store) {
        // The cache has the bytes of what waits to be sent.
        crate::queue::Queue::new(layout.queue_file.clone())
            .lay_by_locked(store, Some(generation))?;
        remove_tree(&layout.cache_dir)?;
        remove_tree(&layout.plans_dir)?;
    }
    // Re-evaluate sharing RIGHT BEFORE touching drafts or queue: a sibling domain may have
    // published its first stamped draft while `cache/` or `plans/` was being removed.
    let is_shared_now = is_shared_layout(layout, store);
    let queue = crate::queue::Queue::new(layout.queue_file.clone());
    queue.purge_domain_entries_locked(
        store,
        is_shared_now,
        Some(generation),
        is_shared_now,
        !is_shared_now,
        &layout.live_drafts_dir(),
    )?;
    purge_domain_drafts(
        layout,
        store,
        is_shared_now,
        Some(generation),
        is_shared_now,
        !is_shared_now,
    )?;
    if !is_shared_now {
        purge_single_domain_queue_sidecars(layout, store)?;
    }
    // Always verify directory durability for both queue and live-drafts directories before
    // dropping ownership rows (including on retries that encounter already-marked files).
    if let Some(queue_dir) = layout
        .queue_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        sync_dir_if_exists(queue_dir)?;
    }
    sync_dir_if_exists(&layout.live_drafts_dir())?;
    Ok(())
}

/// Domain-scoped cleanup for a shared-layout `fence_left` while holding `files-queue.json.lock`
/// and while `store`'s local ownership rows are still intact. Purges entries/drafts owned by
/// `store.domain()` from generations `< generation` and durably marks ambiguous unstamped entries
/// and drafts with `ambiguous_owner = true`.
fn fence_cleanup_locked(
    layout: &Layout,
    store: &LocalStore,
    generation: i64,
) -> Result<(), FilesError> {
    // Preserve post-stop hold state before `finish_fence_rows` calls `delete_domain_rows`.
    laid_by::LaidBy::of_store(layout, store).take_after_stop(store)?;
    let is_shared = is_shared_layout(layout, store);
    let queue = crate::queue::Queue::new(layout.queue_file.clone());
    queue.purge_domain_entries_locked(
        store,
        is_shared,
        Some(generation),
        true,
        false,
        &layout.live_drafts_dir(),
    )?;
    purge_domain_drafts(layout, store, is_shared, Some(generation), true, false)?;
    // Require directory fsync durability on both directories even on retries where the
    // ambiguity markers were already renamed on an earlier attempt whose dir fsync failed.
    if let Some(queue_dir) = layout
        .queue_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        sync_dir_if_exists(queue_dir)?;
    }
    sync_dir_if_exists(&layout.live_drafts_dir())?;
    Ok(())
}

/// Finish what an interrupted departure left undone, under `files-queue.json.lock` held by the
/// caller; the generation that was finished, `None` when nothing waited.
fn finish_pending_locked(layout: &Layout, store: &LocalStore) -> Result<Option<i64>, FilesError> {
    if let Some(d) = store.fence_pending()? {
        let current = store.departures()?;
        fence_cleanup_locked(layout, store, current)?;
        store.finish_fence_rows(d)?;
        Ok(Some(current))
    } else if let Some(d) = store.purge_pending()? {
        let current = store.departures()?;
        purge_for_departure_locked(layout, store, current)?;
        store.finish_purge_rows(d)?;
        Ok(Some(current))
    } else {
        Ok(None)
    }
}

fn refuse_left(store: &LocalStore) -> Result<(), FilesError> {
    match store.left()? {
        Some(domain) => Err(local(LocalRefusal::Left { domain })),
        None => Ok(()),
    }
}

/// Refuse to open a domain that was left. Whoever opens one may have looked it up before the
/// departure, so an opening is no rejoin and never clears the `left` marker: only [`clear_left`]
/// does. What an interrupted departure left undone is finished all the same.
pub(crate) fn refuse_opening_left(layout: &Layout, store: &LocalStore) -> Result<(), FilesError> {
    if store.purge_pending()?.is_some() || store.fence_pending()?.is_some() {
        let _lock = crate::queue::lock_queue_file(&layout.queue_file)?;
        finish_pending_locked(layout, store)?;
    }
    if store.left()?.is_some() {
        // Also what a transfer left that could not tell whether the domain was left.
        sweep_left(layout, store)?;
    }
    refuse_left(store)
}

fn has_queue_sidecars(layout: &Layout) -> bool {
    let (Some(dir), Some(name)) = (
        layout.queue_file.parent(),
        layout.queue_file.file_name().and_then(|n| n.to_str()),
    ) else {
        return false;
    };
    let prefix = format!("{name}.");
    std::fs::read_dir(dir).is_ok_and(|read| {
        read.flatten().any(|item| {
            let file = item.file_name();
            let file = file.to_string_lossy();
            file.starts_with(&prefix)
                && (file.ends_with(".handoff")
                    || file.ends_with(".json.tmp")
                    || file.ends_with(".tmp"))
        })
    })
}

/// Delete the directories that somebody who began before the departure made again after it. Whose
/// they are is asked again under the lock: a rejoin takes the marker off under it, and then they
/// are the member's, as they are another domain's that shares them.
fn sweep_left(layout: &Layout, store: &LocalStore) -> Result<(), FilesError> {
    let came_back = [
        &layout.cache_dir,
        &layout.plans_dir,
        &layout.queue_file,
        &layout.live_drafts_dir(),
    ];
    if !layout.local_db.is_file()
        || (!came_back.into_iter().any(|path| path.exists()) && !has_queue_sidecars(layout))
    {
        return Ok(());
    }
    #[cfg(test)]
    crate::meanwhile::happens();
    let _lock = crate::queue::lock_queue_file(&layout.queue_file)?;
    if store.left()?.is_none() {
        return Ok(());
    }
    store.clear_ended_whole()?;
    if is_shared_layout(layout, store) {
        // Keep shared cache/plans and sibling entries untouched, while hiding any entries or
        // drafts of this still-left domain (including gen-`departures` files left behind if a
        // prior `give_back` crashed before `clear_left_if_generation`).
        let queue = crate::queue::Queue::new(layout.queue_file.clone());
        let drafts = layout.live_drafts_dir();
        queue.purge_domain_entries_locked(store, true, None, false, false, &drafts)?;
        if let Err(error) = purge_domain_drafts(layout, store, true, None, false, false) {
            tracing::warn!(%error, "files: a late draft of a left domain was not laid by");
        }
        return Ok(());
    }
    // While `store.left()` is set under `files-queue.json.lock`, no active membership at
    // `departures` exists: lay by ALL entries and drafts of this domain (including any stamped
    // with `departures` by an interrupted `give_back`) before wiping `cache/`.
    lay_by_late(layout, store, None)?;
    purge_single_domain_queue_sidecars(layout, store)?;
    remove_tree(&layout.cache_dir)?;
    remove_tree(&layout.plans_dir)
}

/// Lay by what was written into the queue or a draft for this domain (`stale_before = None` takes
/// all entries/drafts of `store.domain()` while the domain is still left; `Some(generation)` takes
/// only earlier generations during rejoin). The caller holds `files-queue.json.lock`, and the
/// domain has `layout` to itself.
fn lay_by_late(
    layout: &Layout,
    store: &LocalStore,
    stale_before: Option<i64>,
) -> Result<(), FilesError> {
    let queue = crate::queue::Queue::new(layout.queue_file.clone());
    queue.lay_by_locked(store, stale_before)?;
    let drafts = layout.live_drafts_dir();
    queue.purge_domain_entries_locked(store, false, stale_before, false, true, &drafts)?;
    if let Err(error) = purge_domain_drafts(layout, store, false, stale_before, false, true) {
        // One that does not read stays where it is, and stands in nobody's way.
        tracing::warn!(%error, "files: a late draft of a left domain was not laid by");
    }
    Ok(())
}

/// Refuse an opening whose domain was left while it made its directories: `membership` was read
/// before that. A departure marks first and deletes after, so one that is not marked yet finds
/// what was made here.
pub(crate) fn refuse_left_meanwhile(
    layout: &Layout,
    membership: &crate::Membership,
) -> Result<(), FilesError> {
    if membership.is_held()? {
        return Ok(());
    }
    let store = membership.local();
    sweep_left(layout, store)?;
    Err(local(LocalRefusal::Left {
        domain: store.domain().to_owned(),
    }))
}

/// Finish any pending or legacy interrupted departure purge and clear the `left` marker under the
/// cross-process lifecycle lock before a rejoined domain writes or reads its queue/drafts. Only
/// for whoever knows from the server that the domain is this person's again.
fn finish_rejoin(layout: &Layout, store: &std::sync::Arc<LocalStore>) -> Result<(), FilesError> {
    let laid_by = laid_by::LaidBy::of_store(layout, store);
    if store.purge_pending()?.is_none()
        && store.fence_pending()?.is_none()
        && store.left()?.is_none()
    {
        if laid_by.path_exists() {
            // It could not all be given back before, or somebody late laid it by since.
            // Match initial rejoin: a storage failure in `laid-by/` must never lock the person
            // out of an already-open domain.
            let _lock = crate::queue::lock_queue_file(&layout.queue_file)?;
            let membership = crate::Membership::now(store)?;
            if membership.is_held()? {
                if let Err(error) = laid_by.give_back(store, membership.departures()) {
                    tracing::warn!(
                        %error,
                        "files: what was laid by of a domain was not all given back"
                    );
                }
            }
        }
        return Ok(());
    }
    let _lock = crate::queue::lock_queue_file(&layout.queue_file)?;
    let generation = if let Some(finished) = finish_pending_locked(layout, store)? {
        finished
    } else if let Some(d) = store.upgrade_legacy_left()? {
        // Legacy `30232adf5` wrote the same `left` marker for both `leave` and shared-layout
        // `fence_left`: bump `departures` to 1 and perform only the domain-scoped purge below
        // (preserving shared `cache/`, `plans/`, and sibling domains' queue/drafts).
        d
    } else {
        store.departures()?
    };
    // Restore and durably retire (or mark bound drives unwalked and quarantine if malformed) any
    // laid-by post-stop hold snapshot BEFORE clearing `left`, independently of late queue/draft
    // handling, so a domain never opens fail-open without its post-stop holds.
    laid_by.restore_after_stop(store)?;
    // The domain is the person's again, and what they wrote before goes out like any other work of
    // theirs. A failure keeps nobody out of the domain: it stays laid by until the next time.
    let given_back = (|| {
        if is_shared_layout(layout, store) {
            let queue = crate::queue::Queue::new(layout.queue_file.clone());
            let drafts = layout.live_drafts_dir();
            queue.purge_domain_entries_locked(
                store,
                true,
                Some(generation),
                false,
                false,
                &drafts,
            )?;
            if let Err(error) =
                purge_domain_drafts(layout, store, true, Some(generation), false, false)
            {
                tracing::warn!(%error, "files: a late draft of a left domain was not laid by");
            }
        } else {
            lay_by_late(layout, store, Some(generation))?;
        }
        laid_by.give_back(store, generation)
    })();
    let give_back_ok = match given_back {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "files: what was laid by of a domain was not all given back");
            false
        }
    };
    if !store.clear_left_if_generation(generation)? && store.left()?.is_some() {
        return Err(local(LocalRefusal::Left {
            domain: store.domain().to_owned(),
        }));
    }
    let membership = crate::Membership::now(store)?;
    let queue = crate::queue::Queue::new(layout.queue_file.clone()).of(membership.clone());
    let _ = queue.purge_stale_locked(&layout.live_drafts_dir());
    #[cfg(feature = "module")]
    if give_back_ok {
        crate::live_draft::LiveDrafts::new(layout, store, membership).purge_stale_locked(&queue);
    }
    #[cfg(not(feature = "module"))]
    let _ = give_back_ok;
    Ok(())
}

/// Delete this device's state of a domain the person left (114.5's "left",
/// DF/AD-13): the cache directory, the upload plans and its rows of
/// `materialized`, `pins` and `pending`; the store remembers the domain was
/// left, so every later call refuses with
/// [`keeper_files_api::local::LEFT_SENTENCE`]. Files in a drive's folder stay
/// where they are.
///
/// What the person wrote and had not sent is not deleted: the waiting puts with
/// their bytes and the live drafts are laid by ([`waiting_of_left`]), closed to
/// everybody, until [`clear_left`] gives them back.
pub fn leave(layout: &Layout, server: &str, domain: &str) -> Result<(), FilesError> {
    // A domain this device never opened for files has nothing here; nothing
    // is created for it, not even a mark: its name would stay on the disk.
    if !layout.local_db.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    let store = LocalStore::open(&layout.local_db, server, domain)?;
    // From here on nobody who began before writes into what is taken away now,
    // and any crash before `purge_for_departure_locked` finishes is completed before rejoin.
    let generation = store.mark_left_and_purge()?;
    let _ = complete_pending_purge(layout, &store, generation)?;
    Ok(())
}

/// Record that this device left `domain` and drop only its rows in the local
/// store plus its own queued puts and live drafts, keeping shared directory
/// state (`cache/`, `plans/`, `files-queue.json`, and sibling domains' entries)
/// intact when another domain shares `layout`.
///
/// Durably commits `left`, incremented `departures`, and `fence_pending` BEFORE
/// running fallible filesystem cleanup so a transient queue/draft read failure
/// never leaves the old membership active; local ownership rows are retained
/// until cleanup succeeds and marks any ambiguous unstamped entries durably.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] on SQLite or filesystem failure.
pub fn fence_left(layout: &Layout, server: &str, domain: &str) -> Result<(), FilesError> {
    if !layout.local_db.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    let store = LocalStore::open(&layout.local_db, server, domain)?;
    let generation = store.mark_fence_pending()?;
    let _ = complete_pending_fence(layout, &store, generation)?;
    Ok(())
}

/// Whether this device recorded leaving the domain whose state `layout` holds.
#[must_use]
pub fn has_left(layout: &Layout, server: &str, domain: &str) -> bool {
    layout.local_db.is_file()
        && LocalStore::open(&layout.local_db, server, domain)
            .and_then(|store| store.left())
            .is_ok_and(|left| left.is_some())
}

/// How many changes this device keeps laid by of `domain`, which it left before they were sent.
#[must_use]
pub fn waiting_of_left(layout: &Layout, server: &str, domain: &str) -> u32 {
    let laid_by = laid_by::LaidBy::of(layout, server, domain);
    if laid_by.is_there() {
        laid_by.count()
    } else {
        0
    }
}

/// Clear a recorded departure when this device rejoins the domain (119.1), and give back what was
/// laid by of it.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] on SQLite failure.
pub fn clear_left(layout: &Layout, server: &str, domain: &str) -> Result<(), FilesError> {
    if !layout.local_db.is_file() {
        return Ok(());
    }
    let store = std::sync::Arc::new(LocalStore::open(&layout.local_db, server, domain)?);
    finish_rejoin(layout, &store)
}

/// Whether nothing a person wrote can wait in the files state of `layout`: there is no queue,
/// whatever would be in it, and no file at all among the drafts, the plans and the cache, where
/// bytes are staged before they are queued. What cannot be looked at may hold something.
#[must_use]
pub fn nothing_waits(layout: &Layout) -> bool {
    matches!(layout.queue_file.try_exists(), Ok(false))
        && [
            &layout.live_drafts_dir(),
            &layout.plans_dir,
            &layout.cache_dir,
        ]
        .into_iter()
        .all(|dir| holds_no_file(dir))
}

fn holds_no_file(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.all(|entry| {
            entry.is_ok_and(|entry| {
                entry.file_type().is_ok_and(|kind| kind.is_dir()) && holds_no_file(&entry.path())
            })
        }),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Delete what is here of a domain that this device left, if anything came back or its departure
/// was interrupted: a transfer that was killed, or could not tell that the domain was left, leaves
/// what it wrote, and nobody opens such a domain again. Nothing of a domain without the mark.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] on SQLite or filesystem failure.
pub fn sweep(layout: &Layout, server: &str, domain: &str) -> Result<(), FilesError> {
    if !layout.local_db.is_file() {
        return Ok(());
    }
    let store = LocalStore::open(&layout.local_db, server, domain)?;
    match refuse_opening_left(layout, &store) {
        Err(FilesError::Local(LocalRefusal::Left { .. })) => Ok(()),
        looked => looked,
    }
}

fn remove_tree(path: &Path) -> Result<(), FilesError> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(FilesError::storage("leave", &error))
        }
        _ => Ok(()),
    }
}

fn remove_file(path: &Path) -> Result<(), FilesError> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(FilesError::storage("leave", &error))
        }
        _ => Ok(()),
    }
}

impl Files {
    pub(crate) fn now(&self) -> i64 {
        (self.probes.clock)()
    }

    /// Refuse every call once the person left the domain.
    pub(crate) fn guard_left(&self) -> Result<(), FilesError> {
        refuse_left(&self.local)
    }

    /// Refuse the body `content_id` that came after the domain was left, and delete what its
    /// transfer made again. Bodies that domains share stay, as they do at the departure itself.
    ///
    /// # Errors
    ///
    /// [`LocalRefusal::Left`]; or the store cannot say whether the domain was left. Then the body,
    /// which may be a member's, stays; of a domain that was left [`sweep`] deletes it.
    pub(crate) fn refuse_late_body(&self, content_id: &str) -> Result<(), FilesError> {
        let store = std::fs::metadata(&self.layout.local_db);
        if store.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
            // Every copy of the server's was deleted, and nobody else says whose it is.
            self.clear_away(content_id);
        } else if !self.sweep_if_left()? {
            return Ok(());
        }
        Err(local(LocalRefusal::Left {
            domain: self.at.domain.clone(),
        }))
    }

    /// Whether the domain was left; then what a transfer made again since goes. Also when the time
    /// of a search is over, on whose thread neither could be asked.
    pub(crate) fn sweep_if_left(&self) -> Result<bool, FilesError> {
        let (layout, store) = (&self.layout, &*self.local);
        let sweep = || {
            if store.left()?.is_none() {
                return Ok(false);
            }
            sweep_left(layout, store).map(|()| true)
        };
        if !keeper_private::under_deadline() {
            return sweep();
        }
        std::thread::scope(|scope| scope.spawn(sweep).join())
            .unwrap_or_else(|_| Err(FilesError::Storage("the sweep ended early".to_owned())))
    }

    /// The device's local store of this domain.
    #[must_use]
    pub fn local_store(&self) -> &LocalStore {
        &self.local
    }

    /// Record the domain as left on this device ([`leave`]).
    pub fn leave(&self) -> Result<(), FilesError> {
        leave(&self.layout, &self.at.server, &self.at.domain)
    }

    /// Choose `folder` (absolute; created if absent) as `drive`'s folder on
    /// this device. Never inside the drive's state directory.
    ///
    /// Choosing binds the folder at a new generation (written into the
    /// folder's own marker, `crate::folder`, whose file identity is recorded
    /// with it) and retires what this device knew of the folder before: no
    /// delete follows from a baseline older than the binding. Choosing the
    /// folder that is still the bound one keeps it as it is.
    pub fn set_folder(&self, drive: &str, folder: &Path) -> Result<(), FilesError> {
        self.guard_left()?;
        let drive = self.drive_named(drive)?;
        self.refuse_folder_path(folder)?;
        let previous = self.local.drive(&drive)?.and_then(|row| row.folder);
        if previous.as_deref() == Some(folder) && self.bound_folder(&drive, folder)?.is_ok() {
            return Ok(());
        }
        std::fs::create_dir_all(folder).map_err(io("folder"))?;
        let name = self.marker_name(&drive);
        let generation = ulid::Ulid::new().to_string();
        crate::folder::write_marker(folder, &name, &generation).map_err(io("folder"))?;
        // The marker's identity as a pass will read it: through the folder.
        let identity = match DirHandle::open(folder).map(|dir| dir.marker(&name)) {
            Ok(Marker::Here {
                generation: found,
                identity,
            }) if found == generation => identity,
            _ => {
                return Err(io("folder")(std::io::Error::other(
                    "the folder's marker does not read back",
                )))
            }
        };
        self.local
            .rebind_folder(&drive, folder, &generation, &identity)?;
        // What a local delete of this drive left in the folder it leaves is
        // never judged again there: it goes back into that folder, as a
        // conflict copy (119.3).
        if let Some(previous) = previous.filter(|previous| previous.as_path() != folder) {
            self.resolve_left_behind(&drive, &previous, &generation)?;
        }
        Ok(())
    }

    /// Record that `drive`'s bound folder now lives at `folder` (absolute),
    /// the same directory reached by a new path — a phone's app container
    /// moved (98.1's App Group move) or renamed by an update or a reinstall.
    /// Only the recorded path changes, and only when the marker read at
    /// `folder` is the very marker file recorded with the binding, at its
    /// generation: the baseline, the generation and the write-back state
    /// stay, so nothing comes back as a conflict copy and no local delete
    /// goes unjudged. Whether it moved; `false` (bound there already, never
    /// bound, or any other folder there) leaves choosing it to
    /// [`Self::set_folder`].
    pub fn relocate_folder(&self, drive: &str, folder: &Path) -> Result<bool, FilesError> {
        self.guard_left()?;
        let drive = self.drive_named(drive)?;
        self.refuse_folder_path(folder)?;
        let binding = self.local.folder_binding(&drive)?;
        let (Some(from), Some(generation), Some(identity)) =
            (binding.folder, binding.generation, binding.marker)
        else {
            return Ok(false);
        };
        if from == folder {
            return Ok(false);
        }
        let Ok(dir) = DirHandle::open(folder) else {
            return Ok(false);
        };
        if let Some(id) = self.local.volume(&drive)? {
            if !matches!(
                volume::scan(folder, Some(&id)),
                Ok(VolumeStatus::Present { .. })
            ) {
                return Ok(false);
            }
        }
        match dir.marker(&self.marker_name(&drive)) {
            Marker::Here {
                generation: found,
                identity: file,
            } if found == generation && file == identity => {
                self.local
                    .relocate_folder(&drive, &from, folder, &generation, &identity)
            }
            Marker::Here { .. } | Marker::Missing | Marker::Denied | Marker::Unreadable => {
                Ok(false)
            }
        }
    }

    /// Refuse a folder path no drive may be bound at: a relative one, or one
    /// inside keeper's own state.
    fn refuse_folder_path(&self, folder: &Path) -> Result<(), FilesError> {
        if !folder.is_absolute() {
            return Err(FilesError::PathRefused(format!(
                "{} is not an absolute path",
                folder.display()
            )));
        }
        let state = self.layout.local_db.parent().unwrap_or(Path::new("/"));
        if folder.starts_with(state) {
            return Err(FilesError::PathRefused(format!(
                "{} is inside keeper's own state",
                folder.display()
            )));
        }
        Ok(())
    }

    /// The file name of `drive`'s folder marker.
    fn marker_name(&self, drive: &str) -> String {
        crate::folder::marker_name(&self.at.server, &self.at.domain, drive)
    }

    /// Whether `folder` is `drive`'s bound folder now: it is the folder the
    /// store binds, it opens, its bound volume (if any) is here, and its own
    /// marker names the generation the store recorded — read from the very
    /// marker file recorded with it, so a copy or a restore of the folder,
    /// which carries the generation in a new file, is not the bound folder.
    /// Missing, foreign or unreadable proof is never accepted; only choosing
    /// the folder again binds it.
    pub(crate) fn bound_folder(
        &self,
        drive: &str,
        folder: &Path,
    ) -> Result<Result<Bound, Unbound>, FilesError> {
        let dir = match DirHandle::open(folder) {
            Ok(dir) => dir,
            Err(error) => {
                return Ok(Err(match error.kind() {
                    std::io::ErrorKind::NotFound => Unbound::Gone,
                    std::io::ErrorKind::PermissionDenied => Unbound::Shut,
                    _ => Unbound::Unopened,
                }));
            }
        };
        if let Some(id) = self.local.volume(drive)? {
            if !matches!(
                volume::scan(folder, Some(&id)),
                Ok(VolumeStatus::Present { .. })
            ) {
                return Ok(Err(Unbound::Gone));
            }
        }
        let name = self.marker_name(drive);
        let binding = self.local.folder_binding(drive)?;
        if binding.folder.as_deref() != Some(folder) {
            // Chosen again since `folder` was read: its binding is not this.
            return Ok(Err(Unbound::Foreign));
        }
        let (generation, identity) = match (binding.generation, binding.marker) {
            (Some(generation), Some(identity)) => (generation, identity),
            _ => match self.adopt(drive, &dir, &name)? {
                Some(adopted) => adopted,
                None => return Ok(Err(Unbound::Foreign)),
            },
        };
        Ok(match dir.marker(&name) {
            Marker::Here {
                generation: found,
                identity: file,
            } if found == generation && file == identity => Ok(Bound { generation, dir }),
            Marker::Denied => Err(Unbound::Shut),
            Marker::Here { .. } | Marker::Missing | Marker::Unreadable => Err(Unbound::Foreign),
        })
    }

    /// Bind the folder `dir` whose binding is not complete — chosen before
    /// folders carried a generation and a marker identity, or left half
    /// bound by a cut — at a fresh generation, with the baseline it had
    /// retired. Its generation and marker identity, or `None` when it could
    /// not be bound now (another call bound it first, or its marker cannot
    /// be written or read back).
    fn adopt(
        &self,
        drive: &str,
        dir: &DirHandle,
        name: &str,
    ) -> Result<Option<(String, String)>, FilesError> {
        let generation = ulid::Ulid::new().to_string();
        if !self.local.adopt_generation(drive, &generation)? {
            return Ok(None);
        }
        if crate::folder::write_marker(dir.path(), name, &generation).is_err() {
            return Ok(None);
        }
        let Marker::Here {
            generation: found,
            identity,
        } = dir.marker(name)
        else {
            return Ok(None);
        };
        if found != generation
            || !self
                .local
                .set_marker_identity(drive, &generation, &identity)?
        {
            return Ok(None);
        }
        Ok(Some((generation, identity)))
    }

    /// The generation `drive`'s folder is bound at, when `folder` is it now.
    pub(crate) fn generation_of(
        &self,
        drive: &str,
        folder: &Path,
    ) -> Result<Option<String>, FilesError> {
        Ok(self
            .bound_folder(drive, folder)?
            .ok()
            .map(|bound| bound.generation))
    }

    /// `drive`'s folder, the generation it is bound at and the handle the
    /// binding was proven through, all from one snapshot of the binding; the
    /// folder must be the bound one now.
    fn bound_for_fetch(&self, drive: &str) -> Result<(PathBuf, Bound), FilesError> {
        let folder = self.local.folder_binding(drive)?.folder.ok_or_else(|| {
            local(LocalRefusal::NoFolder {
                drive: drive.to_owned(),
            })
        })?;
        let bound = self
            .bound_folder(drive, &folder)?
            .map_err(|_| FilesError::PathRefused(format!("{} is unavailable", folder.display())))?;
        Ok((folder, bound))
    }

    /// Write `row` while its drive's folder is still at `generation`.
    fn ledger(&self, row: &Row, generation: &str) -> Result<(), FilesError> {
        if self.local.upsert_in(row, generation)? {
            Ok(())
        } else {
            Err(chosen_again(&row.drive))
        }
    }

    /// Set `drive`'s release mode (`DOMAIN_WIDE` for every drive of the
    /// domain); `None` removes it. A schedule's slot is validated first.
    pub fn set_release_mode(
        &self,
        drive: &str,
        mode: Option<&ReleaseMode>,
    ) -> Result<(), FilesError> {
        self.guard_left()?;
        let stored = mode
            .map(write_setting)
            .transpose()
            .map_err(|ModeRefusal::Slot(slot)| {
                FilesError::Row(format!("a schedule slot is HH:MM; got {slot:?}"))
            })?;
        self.local.set_release_setting(drive, stored.as_deref())
    }

    /// Set `drive`'s release window; `0` releases nothing.
    pub fn set_release_ttl(&self, drive: &str, ttl_ms: u64) -> Result<(), FilesError> {
        self.guard_left()?;
        self.local.set_release_ttl(drive, ttl_ms)
    }

    pub(crate) fn drive_named(&self, drive: &str) -> Result<String, FilesError> {
        let fold = keeper_paths::names::name_fold(drive);
        self.named_drives()?
            .into_iter()
            .find(|candidate| keeper_paths::names::name_fold(&candidate.name) == fold)
            .map(|found| found.name)
            .ok_or_else(|| FilesError::NotFound(format!("drive {drive}")))
    }

    /// Where `path` of `drive` lives in the drive's folder on this device,
    /// joined through `keeper-paths`.
    pub fn local_path(&self, drive: &str, path: &str) -> Result<PathBuf, FilesError> {
        let folder = self
            .local
            .drive(drive)?
            .and_then(|row| row.folder)
            .ok_or_else(|| {
                local(LocalRefusal::NoFolder {
                    drive: drive.to_owned(),
                })
            })?;
        keeper_paths::lexical_join(&folder, path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))
    }

    /// What pins `entry` (listed at `path` in `drive`): the entry, a folder
    /// above it, or a rule matching its path now.
    pub(crate) fn pinned_by(
        &self,
        drive: &str,
        entry: &Entry,
        path: &str,
    ) -> Result<PinSource, FilesError> {
        self.pinned_by_one_of(&self.drive_pins(drive)?, entry, path)
    }

    /// The entries of `drive` that are pinned and its rules.
    pub(crate) fn drive_pins(&self, drive: &str) -> Result<DrivePins, FilesError> {
        Ok(DrivePins {
            entries: self.local.pins(drive)?.into_iter().collect(),
            rules: self.pin_rule_set(drive)?,
        })
    }

    /// [`Files::pinned_by`], for one of many entries: `pins` are read once.
    pub(crate) fn pinned_by_one_of(
        &self,
        pins: &DrivePins,
        entry: &Entry,
        path: &str,
    ) -> Result<PinSource, FilesError> {
        if pins.entries.is_empty() && pins.rules.is_empty() {
            return Ok(PinSource::None);
        }
        if pins.entries.contains(&entry.id) {
            return Ok(PinSource::Entry);
        }
        if self.ancestor_pinned(entry, &pins.entries)? {
            return Ok(PinSource::Folder);
        }
        Ok(pins.rules.source_of(path, entry.size))
    }

    fn ancestor_pinned(&self, entry: &Entry, pins: &HashSet<String>) -> Result<bool, FilesError> {
        if pins.is_empty() {
            return Ok(false);
        }
        let mut current = entry.clone();
        for _ in 0..=keeper_files_api::MAX_DEPTH {
            if current.is_root() {
                return Ok(false);
            }
            if pins.contains(&current.parent_id) {
                return Ok(true);
            }
            match self.entry(&current.parent_id)? {
                Some(parent) => current = parent,
                None => return Ok(false),
            }
        }
        Ok(false)
    }

    pub(crate) fn rule_pin_of(
        &self,
        drive: &str,
        path: &str,
        size: Option<u64>,
    ) -> Result<PinSource, FilesError> {
        Ok(self.pin_rule_set(drive)?.source_of(path, size))
    }

    /// `drive`'s pin rules and size floor, compiled once for a pass.
    pub(crate) fn pin_rule_set(&self, drive: &str) -> Result<RuleSet, FilesError> {
        let mut rules = self.local.pin_rules(drive)?;
        // A rule that keeps the manifest of every recording was written before
        // another program could make one (D-66): it keeps what stands in the
        // manifest's place too, so that such a recording is known here.
        let documents: Vec<String> = rules
            .iter()
            .filter_map(|rule| rule.trim().strip_suffix(&format!("**/{MANIFEST}")))
            .map(|folder| format!("{folder}**/{DOCUMENT}"))
            .collect();
        rules.extend(documents);
        let set = if rules.is_empty() {
            None
        } else {
            Some(
                PatternSet::named("pin rules", &rules)
                    .map_err(|error| FilesError::Row(error.to_string()))?,
            )
        };
        let floor = self.local.pin_floor(drive)?;
        Ok(RuleSet {
            set,
            floor,
            reach: Reach::of(&rules, floor),
        })
    }

    /// Set (`Some`) or remove (`None`) `drive`'s size floor (119.6): every
    /// file smaller than `below` bytes is pinned, as a pin rule pins a path.
    pub fn set_pin_floor(&self, drive: &str, below: Option<u64>) -> Result<(), FilesError> {
        self.guard_left()?;
        self.local.set_pin_floor(drive, below)
    }

    /// The entries of this domain whose `files_entry_sources` row names a
    /// source (ruling 56): what a device with no label never pins or
    /// fetches. Empty where the replica holds no such rows (a person is
    /// never granted them) or no such table.
    pub fn labelled_entries(&self) -> Result<HashSet<String>, FilesError> {
        query_labelled_entries(&self.source, &self.at.domain)
    }

    pub(crate) fn ttl(&self, drive: &str) -> Result<u64, FilesError> {
        Ok(self
            .local
            .drive(drive)?
            .and_then(|row| row.release_ttl_ms)
            .unwrap_or(DEFAULT_RELEASE_TTL_MS))
    }

    /// `entry`'s state on this device. `pinned` is what pins it, decided by
    /// the caller once per listing.
    pub(crate) fn local_state_of(
        &self,
        drive: &str,
        entry: &Entry,
        pinned: PinSource,
    ) -> Result<LocalState, FilesError> {
        if entry.kind == Kind::Dir {
            let arriving = pinned.is_pinned() && self.subtree_arriving(drive, entry)?;
            return Ok(LocalState {
                state: FileState::Virtual,
                pinned,
                release_at_ms: None,
                arriving,
            });
        }
        let row = self.local.row(&entry.id)?;
        let ttl = if row.as_ref().is_some_and(|r| r.fetch_tmp.is_none()) && !pinned.is_pinned() {
            self.ttl(drive)?
        } else {
            0
        };
        let mut materialized_complete = None;
        self.local_state_of_listed(
            drive,
            entry,
            pinned,
            row.as_ref(),
            ttl,
            &mut materialized_complete,
        )
    }

    /// Batched local-state computation for folder listings: uses pre-fetched
    /// `row` and `ttl` for files (zero SQLite queries per child) and lazily
    /// loads `materialized_complete` once per listing for pinned folders.
    pub(crate) fn local_state_of_listed(
        &self,
        drive: &str,
        entry: &Entry,
        pinned: PinSource,
        row: Option<&Row>,
        ttl: u64,
        materialized_complete: &mut Option<HashSet<String>>,
    ) -> Result<LocalState, FilesError> {
        if entry.kind == Kind::Dir {
            let arriving = if pinned.is_pinned() {
                if materialized_complete.is_none() {
                    *materialized_complete = Some(self.local.materialized_complete_ids(drive)?);
                }
                match materialized_complete.as_ref() {
                    Some(complete) => self.subtree_arriving_fast(entry, complete)?,
                    None => false,
                }
            } else {
                false
            };
            return Ok(LocalState {
                state: FileState::Virtual,
                pinned,
                release_at_ms: None,
                arriving,
            });
        }
        let Some(row) = row else {
            return Ok(LocalState {
                pinned,
                arriving: pinned.is_pinned(),
                ..LocalState::VIRTUAL
            });
        };
        if row.fetch_tmp.is_some() {
            return Ok(LocalState {
                state: FileState::Materializing {
                    done: row.fetch_done.unwrap_or_default(),
                    total: entry.size.unwrap_or_default(),
                },
                pinned,
                release_at_ms: None,
                arriving: true,
            });
        }
        let release_at_ms = if pinned.is_pinned() || ttl == 0 {
            None
        } else {
            release_due_at(&ledger_row(row, false), ttl)
        };
        Ok(LocalState {
            state: FileState::Materialized,
            pinned,
            release_at_ms,
            arriving: false,
        })
    }

    /// Whether a live file under folder `dir` is not here yet.
    fn subtree_arriving(&self, drive: &str, dir: &Entry) -> Result<bool, FilesError> {
        let complete = self.local.materialized_complete_ids(drive)?;
        self.subtree_arriving_fast(dir, &complete)
    }

    /// Whether any live file under `dir` is absent from `complete` (the
    /// drive's completely materialized entry IDs), evaluated in one recursive
    /// CTE query over the replica.
    fn subtree_arriving_fast(
        &self,
        dir: &Entry,
        complete: &HashSet<String>,
    ) -> Result<bool, FilesError> {
        let sql = if complete.is_empty() {
            "WITH RECURSIVE sub(id, kind) AS ( \
                SELECT id, kind FROM files_entries \
                WHERE parent_id = ? AND id <> parent_id AND lifecycle = 'live' \
                UNION \
                SELECT e.id, e.kind FROM files_entries e \
                JOIN sub s ON e.parent_id = s.id \
                WHERE s.kind = 'dir' AND e.id <> e.parent_id AND e.lifecycle = 'live' \
             ) \
             SELECT id FROM sub WHERE kind = 'file' LIMIT 1"
        } else {
            "WITH RECURSIVE sub(id, kind) AS ( \
                SELECT id, kind FROM files_entries \
                WHERE parent_id = ? AND id <> parent_id AND lifecycle = 'live' \
                UNION \
                SELECT e.id, e.kind FROM files_entries e \
                JOIN sub s ON e.parent_id = s.id \
                WHERE s.kind = 'dir' AND e.id <> e.parent_id AND e.lifecycle = 'live' \
             ) \
             SELECT id FROM sub WHERE kind = 'file'"
        };
        let rows = self
            .source
            .replica
            .query(sql, &[serde_json::json!(dir.id)])?;
        Ok(rows.iter().any(|row| {
            row.get("id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| !complete.contains(id))
        }))
    }

    /// Fetch the file `target` names into its drive's folder: fetched through
    /// the files grant into a temporary file beside it and published by
    /// `rename(2)` once its bytes hash to the content id; continued from the
    /// bytes on disk after a cut or a restart. A repeated request does
    /// nothing; a path whose bytes are not what keeper put there is refused.
    pub fn materialize(
        &self,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Materialized, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        if entry.kind != Kind::File {
            return Err(FilesError::NotAFile(entry.id));
        }
        let listed = self.listed(&entry)?;
        self.materialize_listed(&entry, listed, progress)
    }

    pub(crate) fn materialize_listed(
        &self,
        entry: &Entry,
        listed: Listed,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Materialized, FilesError> {
        self.materialize_listed_inner(entry, listed, progress)
    }

    /// Recovery fetch after a stop: publishing onto an absent path uses the
    /// same atomic no-clobber primitive (`publish_if_absent`) as normal fetches.
    pub(crate) fn materialize_recovered(
        &self,
        entry: &Entry,
        listed: Listed,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Materialized, FilesError> {
        self.materialize_listed_inner(entry, listed, progress)
    }

    fn materialize_listed_inner(
        &self,
        entry: &Entry,
        listed: Listed,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Materialized, FilesError> {
        let (Some(content_id), Some(size)) = (entry.content_id.clone(), entry.size) else {
            return Err(FilesError::Row(format!("file {} has no content", entry.id)));
        };
        let drive = listed.entry.drive.clone();
        let path = listed.path.clone();
        if path
            .split('/')
            .next()
            .is_some_and(crate::folder::is_marker_dir)
        {
            return Err(FilesError::PathRefused(format!(
                "{path} is inside keeper's own folder"
            )));
        }
        // One snapshot of the binding names the folder the file is written
        // into, the handle it is reached through and the generation every
        // ledger write below is fenced on: a fetch that outlives the folder
        // being chosen again records nothing against the new one.
        let (folder, bound) = self.bound_for_fetch(&drive)?;
        let generation = bound.generation;
        let row = self.local.row(&entry.id)?;
        #[cfg(test)]
        if let Some(hook) = &self.seam.fetch_bound {
            hook(self);
        }
        let dest = keeper_paths::lexical_join(&folder, &path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
        let names: Vec<&str> = path.split('/').collect();
        let Some((leaf, folders)) = names.split_last() else {
            return Err(FilesError::PathRefused(path));
        };
        let leaf = OsStr::new(*leaf);
        // Every read and write below goes through the bound folder's handle,
        // one folder at a time and never through a link (H-714-1): a folder
        // swapped for a link is not keeper's, and nothing is written through
        // it.
        let existing = match bound.dir.descend(folders.iter().copied(), false) {
            Ok(dir) => Some(dir),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(not_ours(&path)),
        };
        let now = self.now();
        // What is at the path now, and whether keeper may replace it.
        let before = match &existing {
            Some(dir) => content_in(dir, leaf, &path)?,
            None => None,
        };
        if let (Some(here), Some(dir)) = (&before, &existing) {
            if *here == content_id {
                let fresh = row
                    .as_ref()
                    .is_none_or(|row| row.content_id != content_id || row.fetch_tmp.is_some());
                if fresh {
                    discard_tmp(dir, row.as_ref());
                    self.ledger(
                        &arrived(entry, &drive, &content_id, size, now, row.as_ref()),
                        &generation,
                    )?;
                } else {
                    self.local.note_use(&entry.id, now)?;
                }
                if !self.record_seen_in(
                    &entry.id,
                    &drive,
                    &path,
                    &content_id,
                    dir,
                    leaf,
                    &generation,
                )? {
                    return Err(chosen_again(&drive));
                }
                return Ok(Materialized {
                    entry: listed,
                    file: dest,
                    fetched: false,
                    bytes_fetched: 0,
                });
            }
            let ours = row.as_ref().is_some_and(|row| {
                !(row.local_origin && row.synced_at_ms.is_none()) && row.content_id == *here
            });
            if !ours {
                return Err(local(LocalRefusal::Modified { path }));
            }
        }
        let parent = dest
            .parent()
            .ok_or_else(|| FilesError::PathRefused(dest.display().to_string()))?;
        let tmp_name = row
            .as_ref()
            .and_then(|row| row.fetch_tmp.clone())
            .unwrap_or_else(|| format!(".keeper.{}.tmp", ulid::Ulid::new()));
        let part_name = format!("{tmp_name}.part");
        let on_disk = existing
            .as_ref()
            .and_then(|dir| len_in(dir, &tmp_name).or_else(|| len_in(dir, &part_name)))
            .unwrap_or_default()
            .min(size);
        let needed = size - on_disk;
        let available = existing_ancestor(parent)
            .map(|volume| (self.probes.space)(volume))
            .transpose()
            .map_err(io("free space"))?
            .unwrap_or_default();
        if available < needed {
            return Err(local(LocalRefusal::NoSpace {
                path,
                needed,
                available,
            }));
        }
        if !self.pinned_by(&drive, entry, &path)?.is_pinned() {
            self.admit_fetch(&path, needed)?;
        }
        let cached = self.cache.valid(&content_id, size)?;
        if cached.is_none() && self.transfer.is_none() {
            return Err(FilesError::Offline(format!("{path} is not on this device")));
        }
        // The folders down to the file, made where missing, each through the
        // one above it: this handle is the one the bytes are written and
        // published through.
        let dir = match existing {
            Some(dir) => dir,
            None => match bound.dir.descend(folders.iter().copied(), true) {
                Ok(dir) => dir,
                Err(error) if crate::folder::through_link(&error) => return Err(not_ours(&path)),
                Err(error) => return Err(FilesError::storage("folder", &error)),
            },
        };
        self.record_folders(&drive, &entry.parent_id, parent)?;
        let mut flight = arrived(entry, &drive, &content_id, size, now, row.as_ref());
        flight.fetch_tmp = Some(tmp_name.clone());
        flight.fetch_done = Some(on_disk);
        if let Some(previous) = &row {
            // The bytes still at the path are the ones keeper put there.
            flight.content_id.clone_from(&previous.content_id);
            flight.revision.clone_from(&previous.revision);
        }
        self.ledger(&flight, &generation)?;
        let tmp = OsStr::new(&tmp_name);
        let part = OsStr::new(&part_name);
        let complete = len_in(&dir, &tmp_name) == Some(size)
            && content_in(&dir, tmp, &path)?.as_deref() == Some(content_id.as_str());
        let bytes_fetched = if complete {
            0
        } else if let Some(cached_path) = cached {
            let mut src = std::fs::File::open(&cached_path).map_err(io("cache"))?;
            let mut dst = match dir.open_resume(part) {
                Ok(file) => file,
                Err(error) if crate::folder::through_link(&error) => return Err(not_ours(&path)),
                Err(error) => return Err(FilesError::storage("download", &error)),
            };
            dst.set_len(0).map_err(io("download"))?;
            std::io::copy(&mut src, &mut dst).map_err(io("download"))?;
            dst.sync_data().map_err(io("download"))?;
            drop(dst);
            dir.rename_over(part, &dir, tmp).map_err(io("download"))?;
            0
        } else {
            let transfer = self
                .transfer
                .as_ref()
                .ok_or_else(|| FilesError::Offline(format!("{path} is not on this device")))?;
            let mut written = on_disk;
            let local = &self.local;
            let id = entry.id.clone();
            let mut file = match dir.open_resume(part) {
                Ok(file) => file,
                Err(error) if crate::folder::through_link(&error) => return Err(not_ours(&path)),
                Err(error) => return Err(FilesError::storage("download", &error)),
            };
            let downloaded = transfer
                .download_into(
                    &content_id,
                    DownloadReference::Entry {
                        entry_id: &entry.id,
                    },
                    size,
                    &mut file,
                    &mut |step: Progress| {
                        let step_bytes = (step.total / 100).clamp(1 << 16, PROGRESS_STEP);
                        if step.done >= written + step_bytes || step.done == step.total {
                            written = step.done;
                            let _ = local.set_progress(&id, step.done);
                        }
                        progress(step);
                    },
                )
                .map_err(|error| labelled_or(error, &path));
            drop(file);
            let downloaded = match downloaded {
                Err(FilesError::Labelled(path)) => {
                    // Nothing of it stays in flight: the server holds it back.
                    let _ = dir.remove_file(part);
                    let _ = dir.remove_file(tmp);
                    match &row {
                        Some(previous) => self.ledger(previous, &generation)?,
                        None => self.local.delete_row(&entry.id)?,
                    }
                    return Err(FilesError::Labelled(path));
                }
                other => other?,
            };
            dir.rename_over(part, &dir, tmp).map_err(io("download"))?;
            downloaded.bytes_fetched
        };
        // The path may have been written while the bytes travelled.
        let now_there = content_in(&dir, leaf, &path)?;
        if now_there != before {
            let _ = dir.remove_file(tmp);
            let mut settled = flight.clone();
            settled.fetch_tmp = None;
            settled.fetch_done = None;
            self.ledger(&settled, &generation)?;
            return Err(local(LocalRefusal::Modified { path }));
        }
        if self.local.folder_generation(&drive)?.as_deref() != Some(generation.as_str()) {
            let _ = dir.remove_file(tmp);
            return Err(chosen_again(&drive));
        }
        // The row's time is taken before the bytes are published: a write to
        // the path after publication is later than it, never within it, so a
        // server folder's check (119.6) can tell the two apart. When the path
        // was empty, never overwrite a save that landed after the last read.
        let published_at = self.now();
        let published = match before {
            None => dir.publish_if_absent(tmp, &dir, leaf),
            Some(_) => dir.rename_over(tmp, &dir, leaf),
        };
        match published {
            Ok(()) => {}
            Err(error) if before.is_none() && error.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = dir.remove_file(tmp);
                let mut settled = flight.clone();
                settled.fetch_tmp = None;
                settled.fetch_done = None;
                self.ledger(&settled, &generation)?;
                return Err(local(LocalRefusal::Modified { path }));
            }
            Err(error) => return Err(io("publish")(error)),
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.published {
            hook(self);
        }
        self.tap(&drive, &path);
        let done = arrived(entry, &drive, &content_id, size, published_at, row.as_ref());
        self.ledger(&done, &generation)?;
        if !self.record_seen_in(
            &entry.id,
            &drive,
            &path,
            &content_id,
            &dir,
            leaf,
            &generation,
        )? {
            return Err(chosen_again(&drive));
        }
        Ok(Materialized {
            entry: listed,
            file: dest,
            fetched: !complete,
            bytes_fetched,
        })
    }

    /// Record that keeper (a person through keeper) used the file now: the
    /// release clock of a fetched file runs from its last use.
    pub fn note_use(&self, target: &Target) -> Result<(), FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        self.local.note_use(&entry.id, self.now())
    }

    /// Pin the file or folder `target` names: its files are kept here, and
    /// fetched now and as they arrive. The pin is a row of this device's
    /// store and nothing else.
    pub fn pin(
        &self,
        target: &Target,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Pinned, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        let listed = self.listed(&entry)?;
        let drive = listed.entry.drive.clone();
        self.local_path(&drive, "")?;
        self.local.pin(&drive, &entry.id, self.now())?;
        self.local.set_entry_pinned(&entry.id, true)?;
        let mut report = Pinned::of(listed.clone());
        let labelled = self.labelled_entries()?;
        self.fetch_under(
            &entry,
            listed,
            false,
            None,
            &labelled,
            &mut report,
            progress,
        )?;
        Ok(report)
    }

    /// Remove the pin on `target`; whether there was one. Its files stay
    /// until the release clock lets them go.
    pub fn unpin(&self, target: &Target) -> Result<bool, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        self.local.set_entry_pinned(&entry.id, false)?;
        self.local.unpin(&entry.id)
    }

    /// Replace `drive`'s pin rules (gitignore dialect over drive-relative
    /// paths, matched against the path derived when they are read).
    pub fn set_pin_rules(&self, drive: &str, rules: &[String]) -> Result<(), FilesError> {
        self.guard_left()?;
        PatternSet::named("pin rules", rules)
            .map_err(|error| FilesError::Row(error.to_string()))?;
        let before = self.local.pin_rules(drive)?;
        // As with a role named anew (`Files::set_roles`).
        let chosen: Vec<String> = rules
            .iter()
            .filter(|rule| !before.contains(rule))
            .filter_map(|rule| crate::moved::begins_at(rule))
            .collect();
        self.local.set_pin_rules_anew(drive, rules, &chosen)
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch_under(
        &self,
        root: &Entry,
        listed: Listed,
        from_sweep: bool,
        mut sweep_cache: Option<&mut SweepCache<'_>>,
        labelled: &HashSet<String>,
        report: &mut Pinned,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), FilesError> {
        let mut stack = vec![(root.clone(), listed)];
        while let Some((entry, listed)) = stack.pop() {
            match entry.kind {
                Kind::Dir => {
                    for child in self.children(&entry.id)? {
                        let path = keeper_paths::lexical_join(Path::new(&listed.path), &child.name)
                            .ok()
                            .and_then(|joined| joined.to_str().map(str::to_owned))
                            .ok_or_else(|| FilesError::Row(format!("entry {}", child.id)))?;
                        let child_listed = self.listed_at(&child, listed.entry.drive.clone(), path);
                        stack.push((child, child_listed));
                    }
                }
                Kind::File => {
                    self.fetch_one(
                        &entry,
                        listed,
                        from_sweep,
                        sweep_cache.as_deref_mut(),
                        labelled,
                        report,
                        progress,
                    )?;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch_one(
        &self,
        entry: &Entry,
        listed: Listed,
        from_sweep: bool,
        mut sweep_cache: Option<&mut SweepCache<'_>>,
        labelled: &HashSet<String>,
        report: &mut Pinned,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), FilesError> {
        if entry.lifecycle != Lifecycle::Live {
            return Ok(());
        }
        let drive = listed.entry.drive.clone();
        let path = listed.path.clone();
        // A labelled entry is never pinned or fetched here (ruling 56): a
        // device with no label holds none of it, whatever pins its path.
        if labelled.contains(&entry.id) {
            report.left_out.push(path);
            return Ok(());
        }
        let dest = self.local_path(&drive, &path)?;
        // Until the first walk after a stop finishes on a write-back drive, do not fetch
        // missing files or recreate missing folders (which would overwrite recorded folder
        // inodes before renamed folders are recognized). Existing matching files may still
        // be adopted, and pull-only `keep` fetches missing files safely without write-back.
        // On a write-back drive, entries still unsure or held after a stop are handled by
        // `after_stop` (so `sync_pins` never recreates a renamed folder or fetches over a
        // held file behind write-back's back). Both checks use per-drive cached state keyed
        // by each entry's current resolved drive.
        if from_sweep {
            if let Some(cache) = sweep_cache.as_deref_mut() {
                let state = cache.state(&drive)?;
                if state.unwalked && std::fs::symlink_metadata(&dest).is_err() {
                    return Ok(());
                }
                if state.held_rows.contains(&entry.id) {
                    return Ok(());
                }
            }
        }
        // Already here as the manifest names it: nothing to read or fetch.
        if let Some(row) = self.local.row(&entry.id)? {
            if row.fetch_tmp.is_none()
                && entry.content_id.as_deref() == Some(row.content_id.as_str())
                && file_len(&dest) == entry.size
            {
                return Ok(());
            }
            if from_sweep
                && row.fetch_tmp.is_none()
                && std::fs::symlink_metadata(&dest).is_err()
                && self.local.seen(&entry.id)?.is_some_and(|seen| {
                    seen.drive == drive
                        && crate::writeback::fold_path(&seen.path)
                            == crate::writeback::fold_path(&path)
                        && entry.content_id.as_deref() == Some(seen.content_id.as_str())
                })
            {
                return Ok(());
            }
        }
        match self.materialize_listed(entry, listed, progress) {
            Ok(done) => {
                if done.fetched {
                    report.arrived.push(path);
                }
            }
            Err(FilesError::Local(refusal)) => {
                if matches!(
                    refusal,
                    LocalRefusal::Looking { .. } | LocalRefusal::ToCheck { .. }
                ) {
                    if let Some(cache) = sweep_cache {
                        cache.invalidate(&drive);
                    }
                }
                report.refused.push(refusal);
            }
            Err(FilesError::Labelled(path)) => report.left_out.push(path),
            Err(FilesError::Storage(error)) => return Err(FilesError::Storage(error)),
            Err(error)
                if matches!(
                    &error,
                    FilesError::Replica(keeper_ports::ReplicaError::Remote { code, .. })
                        if code == keeper_private::BEHIND
                ) =>
            {
                return Err(error);
            }
            Err(other) => report.failed.push((path, other.to_string())),
        }
        Ok(())
    }

    /// Fetch every pinned file of every drive with a folder that is not here
    /// yet (the other device's new file under a pinned folder among them).
    pub fn sync_pins(&self, progress: &mut dyn FnMut(Progress)) -> Result<Vec<Pinned>, FilesError> {
        self.sync_pins_in(None, true, progress)
    }

    /// [`Self::sync_pins`], of `only` when it names a drive: no other
    /// drive's pin is fetched (119.6's server folder holds one drive).
    pub(crate) fn sync_pins_in(
        &self,
        only: Option<&str>,
        skip_unwalked: bool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Vec<Pinned>, FilesError> {
        self.guard_left()?;
        let mut reports = Vec::new();
        let labelled = self.labelled_entries()?;
        let mut sweep_cache = skip_unwalked.then(|| SweepCache::new(self));
        for drive in self.local.drives()? {
            let Some(folder) = drive.folder.as_deref() else {
                continue;
            };
            if drive.drive == DOMAIN_WIDE
                || only.is_some_and(|only| only != drive.drive)
                || self.awaits_file_list(&drive.drive)?
                || self.generation_of(&drive.drive, folder)?.is_none()
            {
                continue;
            }
            let drive_pins = self.local.pins(&drive.drive)?;
            let drive_pin_set: HashSet<String> = drive_pins.iter().cloned().collect();
            let rules = self.pin_rule_set(&drive.drive)?;
            let mut roots: Vec<String> = drive_pins;
            if !rules.is_empty() {
                match self.drive(&drive.drive) {
                    Ok(found) => roots = vec![found.root_id],
                    Err(error)
                        if matches!(
                            &error,
                            FilesError::Replica(keeper_ports::ReplicaError::Remote { code, .. })
                                if code == keeper_private::BEHIND
                        ) =>
                    {
                        return Err(error);
                    }
                    Err(_) => {}
                }
            }
            for id in roots {
                let Some(entry) = self.entry(&id)?.filter(|e| e.lifecycle == Lifecycle::Live)
                else {
                    continue;
                };
                let listed = self.listed(&entry)?;
                if only.is_some_and(|only| only != listed.entry.drive) {
                    continue;
                }
                let mut report = Pinned::of(listed.clone());
                if drive_pin_set.contains(&id) {
                    self.fetch_under(
                        &entry,
                        listed,
                        true,
                        sweep_cache.as_mut(),
                        &labelled,
                        &mut report,
                        progress,
                    )?;
                } else {
                    self.fetch_ruled(
                        &drive.drive,
                        &entry,
                        listed,
                        sweep_cache.as_mut(),
                        &rules,
                        &labelled,
                        &mut report,
                        progress,
                    )?;
                }
                reports.push(report);
            }
        }
        Ok(reports)
    }

    /// Fetch the files of `drive` that `rules` pin and that are not here. Only
    /// the folders a rule can match below are looked through ([`Reach`]), and
    /// the files a rule names wherever they are are found by that name.
    #[allow(clippy::too_many_arguments)]
    fn fetch_ruled(
        &self,
        drive: &str,
        root: &Entry,
        listed: Listed,
        mut sweep_cache: Option<&mut SweepCache<'_>>,
        rules: &RuleSet,
        labelled: &HashSet<String>,
        report: &mut Pinned,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), FilesError> {
        let tree = LiveTree::new(self, root.clone());
        let mut looked: HashSet<String> = HashSet::new();
        let mut stack = vec![(root.clone(), listed)];
        while let Some((entry, listed)) = stack.pop() {
            looked.insert(entry.id.clone());
            for child in self.children(&entry.id)? {
                let path = keeper_paths::lexical_join(Path::new(&listed.path), &child.name)
                    .ok()
                    .and_then(|joined| joined.to_str().map(str::to_owned))
                    .ok_or_else(|| FilesError::Row(format!("entry {}", child.id)))?;
                let child_listed = self.listed_at(&child, drive.to_owned(), path.clone());
                match child.kind {
                    Kind::Dir => {
                        if rules.reach.leads_through(&path) {
                            stack.push((child, child_listed));
                        }
                    }
                    Kind::File => {
                        if rules.source_of(&path, child.size) == PinSource::Rule {
                            self.fetch_one(
                                &child,
                                child_listed,
                                true,
                                sweep_cache.as_deref_mut(),
                                labelled,
                                report,
                                progress,
                            )?;
                        }
                    }
                }
            }
        }
        if rules.reach.everywhere {
            return Ok(());
        }
        for name in &rules.reach.named {
            for (path, file) in tree.files(Named::Exactly(name))? {
                if !looked.contains(&file.parent_id)
                    && rules.source_of(&path, file.size) == PinSource::Rule
                {
                    let listed = self.listed_at(&file, drive.to_owned(), path.to_string());
                    self.fetch_one(
                        &file,
                        listed,
                        true,
                        sweep_cache.as_deref_mut(),
                        labelled,
                        report,
                        progress,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn gates(&self, drive: &str) -> Result<Vec<ReleaseGate>, FilesError> {
        let own = self.local.drive(drive)?.and_then(|row| row.release_setting);
        let wide = self
            .local
            .drive(DOMAIN_WIDE)?
            .and_then(|row| row.release_setting);
        Ok(vec![
            read_setting(own.as_deref()),
            read_setting(wide.as_deref()),
        ])
    }

    /// Let the file `target` names go from this device now, as a person
    /// asks (*Release*): the drive's mode, then the guards. Not on a clock.
    pub fn dehydrate(&self, target: &Target) -> Result<Listed, FilesError> {
        self.guard_left()?;
        let entry = self.resolve(target)?;
        if entry.kind != Kind::File {
            return Err(FilesError::NotAFile(entry.id));
        }
        let listed = self.listed(&entry)?;
        let drive = listed.entry.drive.clone();
        admit(&self.gates(&drive)?, Trigger::Request).map_err(FilesError::Declined)?;
        let path = listed.path.clone();
        let Some(row) = self
            .local
            .row(&entry.id)?
            .filter(|row| row.fetch_tmp.is_none())
        else {
            return Err(local(LocalRefusal::AlreadyVirtual { path }));
        };
        self.release_row(&drive, &entry, &path, &row, &self.probes.open)
            .map_err(local)?;
        Ok(listed)
    }

    /// The guards, in `keeper-sync`'s order, then the unlink.
    fn release_row(
        &self,
        drive: &str,
        entry: &Entry,
        path: &str,
        row: &Row,
        open_probe: &OpenProbe,
    ) -> Result<(), LocalRefusal> {
        let owned = || path.to_owned();
        let pinned = self
            .pinned_by(drive, entry, path)
            .unwrap_or(PinSource::Entry);
        if pinned.is_pinned() {
            return Err(LocalRefusal::Pinned {
                path: owned(),
                by: pinned,
            });
        }
        let Ok(dest) = self.local_path(drive, path) else {
            return Err(LocalRefusal::NoFolder {
                drive: drive.to_owned(),
            });
        };
        match content_at(&dest) {
            Ok(None) => {
                let _ = self.local.delete_row(&row.entry_id);
                return Err(LocalRefusal::AlreadyVirtual { path: owned() });
            }
            Ok(Some(here)) if here == row.content_id => {}
            Ok(Some(_)) | Err(_) => return Err(LocalRefusal::Modified { path: owned() }),
        }
        match open_probe(&dest) {
            OpenFileState::Closed => {}
            OpenFileState::Open => return Err(LocalRefusal::Open { path: owned() }),
            OpenFileState::Unknown => return Err(LocalRefusal::OpenUnknown { path: owned() }),
        }
        let unproven = || LocalRefusal::UnprovenOnRemote { path: owned() };
        if row.local_origin && row.synced_at_ms.is_none() {
            return Err(unproven());
        }
        let transfer = self.transfer.as_ref().ok_or_else(unproven)?;
        transfer
            .prove_held(
                &row.content_id,
                DownloadReference::Entry {
                    entry_id: &row.entry_id,
                },
            )
            .map_err(|_| unproven())?;
        // The pin again, just before the delete: a pin made meanwhile wins.
        let pinned = self
            .pinned_by(drive, entry, path)
            .unwrap_or(PinSource::Entry);
        if pinned.is_pinned() {
            return Err(LocalRefusal::Pinned {
                path: owned(),
                by: pinned,
            });
        }
        // Unlinked, never truncated: a reader of the old inode keeps its bytes.
        // A release is keeper's own absence, never the person's delete: the
        // `seen` row goes with the file (119.2), so write-back sends nothing.
        // It goes first: a pass on another thread, or the next start after a
        // crash, may look between the two, and a file that is here without its
        // record is only compared again.
        self.local
            .forget_seen(&row.entry_id)
            .map_err(|_| LocalRefusal::Modified { path: owned() })?;
        std::fs::remove_file(&dest).map_err(|_| LocalRefusal::Modified { path: owned() })?;
        let _ = self.local.delete_row(&row.entry_id);
        // The folders it leaves stay what keeper made (119.3).
        if let Some(parent) = dest.parent() {
            let _ = self.record_folders(drive, &entry.parent_id, parent);
        }
        Ok(())
    }

    /// Record the folders from `dir` — the place of the folder entry
    /// `parent_id` in `drive`'s folder — up to the drive's top, each as the
    /// entry it is, by device and inode (119.3): keeper made them, or keeps
    /// them, as those folders. The device is kept relative to the bound
    /// folder's (`LocalStore::update_folder_ids`), so nothing is recorded
    /// while the bound folder cannot be opened.
    pub(crate) fn record_folders(
        &self,
        drive: &str,
        parent_id: &str,
        dir: &Path,
    ) -> Result<(), FilesError> {
        let Some(root_dev) = self.root_dev(drive)? else {
            return Ok(());
        };
        let folder = self.local.folder_binding(drive)?.folder;
        let mut placed = Vec::new();
        let mut set = Vec::new();
        let mut id = parent_id.to_owned();
        let mut at = Some(dir);
        for _ in 0..=keeper_files_api::MAX_DEPTH {
            let (Some(path), Some(entry)) = (at, self.entry(&id)?) else {
                break;
            };
            if entry.is_root() || entry.kind != Kind::Dir {
                break;
            }
            let Some(found) = dir_id_at(path) else {
                break;
            };
            let place = folder
                .as_deref()
                .and_then(|top| path.strip_prefix(top).ok());
            if let Some(place) = place.and_then(Path::to_str) {
                placed.push((entry.id.clone(), place.replace('\\', "/")));
            }
            set.push((entry.id, found));
            id = entry.parent_id;
            at = path.parent();
        }
        self.local.update_folder_ids(drive, root_dev, &set, &[])?;
        self.local.set_folder_places(drive, &placed)
    }

    /// The device `drive`'s bound folder is on now, read through the folder
    /// as a pass's walk reads it; `None` when it has no folder or the folder
    /// does not open.
    fn root_dev(&self, drive: &str) -> Result<Option<u64>, FilesError> {
        Ok(self
            .local
            .folder_binding(drive)?
            .folder
            .and_then(|folder| DirHandle::open(&folder).ok())
            .and_then(|dir| dir.id().ok())
            .map(|(dev, _)| dev))
    }

    /// A release pass over every drive with a folder, asked by `trigger`:
    /// each drive's mode first, then the files whose clock is due, from where
    /// the last pass stopped, within `RELEASE_BUDGET_OBJECTS` attempts and
    /// `RELEASE_BUDGET_BYTES` bytes. As in keeper-sync's pass, both are
    /// checked *before* an attempt and the bytes are counted *after* it, so
    /// the file that crosses the byte ceiling has its attempt and the pass
    /// stops at the next one: a file larger than the whole budget is released
    /// rather than stopping every pass in front of it.
    pub fn release(&self, trigger: Trigger) -> Result<Vec<DriveRelease>, FilesError> {
        self.guard_left()?;
        let mut reports = Vec::new();
        let mut pass_open: Option<OpenProbe> = None;
        for drive in self.local.drives()? {
            if drive.folder.is_none() || drive.drive == DOMAIN_WIDE {
                continue;
            }
            if let Some(report) = self.release_drive(&drive, trigger, &mut pass_open)? {
                reports.push(report);
            }
        }
        Ok(reports)
    }

    fn release_drive(
        &self,
        drive: &DriveRow,
        trigger: Trigger,
        pass_open: &mut Option<OpenProbe>,
    ) -> Result<Option<DriveRelease>, FilesError> {
        let name = drive.drive.clone();
        if self.awaits_file_list(&name)? {
            return Ok(None);
        }
        let mut report = DriveRelease {
            drive: name.clone(),
            declined: None,
            sentence: None,
            released: Vec::new(),
            refused: Vec::new(),
            budget_stopped: false,
        };
        // A folder may have been moved elsewhere since the last round: what
        // keeps its files here is asked by where it is now.
        self.follow_places(&name)?;
        let gates = self.gates(&name)?;
        if let Err(declined) = admit(&gates, trigger) {
            if trigger == Trigger::Schedule && declined == Declined::NotScheduled {
                return Ok(None);
            }
            report.declined = Some(declined);
            report.sentence = Some(declined.sentence().to_owned());
            return Ok(Some(report));
        }
        let now = self.now();
        if trigger == Trigger::Schedule {
            let slot = gates.iter().find_map(|gate| match gate {
                ReleaseGate::Mode(ReleaseMode::Scheduled { slot }) => parse_slot(slot),
                _ => None,
            });
            // The first tick after a schedule exists records where it starts:
            // a slot that passed before it was set is not a missed window.
            let Some(last) = drive.last_scheduled_ms else {
                self.local.set_last_scheduled(&name, now)?;
                return Ok(None);
            };
            let due = slot.is_some_and(|slot| {
                slot_due(slot, self.probes.utc_offset_minutes, Some(last), now)
            });
            if !due {
                return Ok(None);
            }
            self.local.set_last_scheduled(&name, now)?;
        }
        let ttl = drive.release_ttl_ms.unwrap_or(DEFAULT_RELEASE_TTL_MS);
        if ttl == 0 {
            return Ok(Some(report));
        }
        let rows = self.local.rows(&name)?;
        let start = drive.cursor.as_ref().map_or(0, |cursor| {
            rows.partition_point(|row| row.entry_id <= *cursor)
        });
        let mut attempts = 0_usize;
        let mut bytes = 0_u64;
        let mut cursor = drive.cursor.clone();
        let mut folders = Folders::default();
        let pins = self.drive_pins(&name)?;
        let held = self.local.held_rows(&name)?;
        for row in rows[start..].iter().chain(rows[..start].iter()) {
            if row.fetch_tmp.is_some() || held.contains(&row.entry_id) {
                continue;
            }
            // Its clock is asked first, as if nothing pinned it: a pinned file
            // is on none, and most of the others are not due.
            if release_due_at(&ledger_row(row, false), ttl).is_none_or(|due| due > now) {
                continue;
            }
            let Some(entry) = self.entry(&row.entry_id)? else {
                continue;
            };
            let (_, path) = self.path_through(&entry, &mut folders)?;
            if self.pinned_by_one_of(&pins, &entry, &path)?.is_pinned() {
                continue;
            }
            // Nothing pinned it when the pass began. What is let go is asked
            // about anew: another device may have moved it since, or a folder
            // above it, to a place a rule pins.
            let Some(entry) = self.entry(&row.entry_id)? else {
                continue;
            };
            let (_, path) = self.path_of(&entry)?;
            if self.pinned_by(&name, &entry, &path)?.is_pinned() {
                continue;
            }
            if attempts >= RELEASE_BUDGET_OBJECTS || bytes >= RELEASE_BUDGET_BYTES {
                report.budget_stopped = true;
                break;
            }
            attempts += 1;
            bytes = bytes.saturating_add(row.size_bytes.unwrap_or_default());
            cursor = Some(row.entry_id.clone());
            let open_probe = if let Some(make_pass) = self.probes.open_pass.as_ref() {
                pass_open.get_or_insert_with(|| make_pass())
            } else {
                #[cfg(target_os = "linux")]
                let probe = if std::ptr::addr_eq(
                    Arc::as_ptr(&self.probes.open),
                    Arc::as_ptr(&*DEFAULT_OPEN_PROBE),
                ) {
                    pass_open.get_or_insert_with(keeper_folder::platform::snapshot_open_probe)
                } else {
                    &self.probes.open
                };
                #[cfg(not(target_os = "linux"))]
                let probe = &self.probes.open;
                probe
            };
            match self.release_row(&name, &entry, &path, row, open_probe) {
                Ok(()) => report.released.push(path),
                Err(refusal) => report.refused.push(refusal),
            }
        }
        self.local.set_cursor(&name, cursor.as_deref())?;
        Ok(Some(report))
    }

    /// What follows a completed round with the server for this domain (the
    /// success edge): waiting puts are committed, files another device moved
    /// follow the move here (119.2), pinned files that are not here are
    /// fetched, a release pass runs under each drive's mode, and a scheduled
    /// drive whose slot has come runs its pass.
    pub fn on_round(&self) -> Result<RoundReport, FilesError> {
        self.guard_left()?;
        if let Err(error) = self.flush_for_sync(self.transfer.is_some()) {
            // What a stop left waits for the look, and not for the queue.
            self.mend_after_a_stop()?;
            return Err(error);
        }
        self.on_round_after_flush()
    }

    /// The post-flush half of [`Files::on_round`], for callers that already
    /// ran [`Files::flush`] so the queue is not flushed twice.
    pub(crate) fn on_round_after_flush(&self) -> Result<RoundReport, FilesError> {
        self.guard_left()?;
        self.mend_after_a_stop()?;
        self.follow_remote()?;
        let pins = self.sync_pins(&mut |_| {})?;
        let edge = self.release(Trigger::Edge)?;
        let scheduled = self.release(Trigger::Schedule)?;
        Ok(RoundReport {
            pins,
            edge,
            scheduled,
        })
    }

    /// Record a put this device made (the `pending` row), and when its file
    /// is the drive folder's own copy, the ledger row of a file written here:
    /// on no clock until the server accepted the change naming its content.
    pub(crate) fn record_put(
        &self,
        source: Option<&Path>,
        here: Option<(String, PathBuf)>,
        mut pending: PendingRow,
        report: &crate::PutReport,
    ) -> Result<(), FilesError> {
        // It never waited, and nothing of it is anywhere but where it was.
        if matches!(
            report.outcome,
            crate::PutOutcome::Dropped(crate::Dropped::SourceGone | crate::Dropped::SourceChanged)
        ) {
            return self.local.delete_pending(&pending.request_id);
        }
        let accepted = report.outcome == crate::PutOutcome::Accepted;
        // A conflict copy or a re-created entry is committed too: the server
        // named its content, so its release clock may run.
        let committed = accepted
            || matches!(
                report.outcome,
                crate::PutOutcome::ConflictCopy { .. } | crate::PutOutcome::Recreated { .. }
            );
        let now = self.now();
        pending.outcome = Some(
            match &report.outcome {
                crate::PutOutcome::Accepted => "accepted",
                crate::PutOutcome::ConflictCopy { .. } => "conflict_copy",
                crate::PutOutcome::Recreated { .. } => "recreated",
                crate::PutOutcome::Queued => "queued",
                crate::PutOutcome::Sent => "sent",
                crate::PutOutcome::Refused { .. } => "refused",
                crate::PutOutcome::Dropped(dropped) => dropped.word(),
            }
            .to_owned(),
        );
        if accepted {
            self.local.delete_pending(&pending.request_id)?;
        } else {
            pending.uploaded_at_ms = Some(now);
            self.local.upsert_pending(&pending)?;
        }
        let Some((drive, dest)) = here else {
            return Ok(());
        };
        let written_here = source
            .and_then(|source| std::path::absolute(source).ok())
            .is_some_and(|source| source == dest);
        if written_here {
            let previous = self.local.row(&report.entry_id)?;
            self.local.upsert(&Row {
                entry_id: report.entry_id.clone(),
                drive,
                content_id: report.content_id.clone(),
                revision: String::new(),
                at_ms: now,
                last_used_ms: Some(now),
                synced_at_ms: committed.then_some(now),
                local_origin: true,
                pinned: previous.is_some_and(|row| row.pinned),
                release_at_ms: None,
                size_bytes: Some(report.size),
                fetch_tmp: None,
                fetch_done: None,
            })?;
        }
        Ok(())
    }

    /// A waiting put the server has now accepted: its `pending` row goes and
    /// a file written here starts its release clock.
    pub(crate) fn record_accepted(&self, report: &crate::PutReport) -> Result<(), FilesError> {
        if report.outcome != crate::PutOutcome::Accepted {
            return Ok(());
        }
        self.local.delete_pending(&report.request_id)?;
        self.local
            .set_synced(&report.entry_id, &report.content_id, self.now())?;
        Ok(())
    }

    #[cfg(feature = "module")]
    fn not_kept_sentence(&self, drive: &str) -> Option<String> {
        self.not_kept_here(drive)
    }

    /// Without the `module` feature nothing is edited live here.
    #[cfg(not(feature = "module"))]
    fn not_kept_sentence(&self, _: &str) -> Option<String> {
        None
    }

    /// `drive`'s card: its folder, its mode, and what it holds here.
    pub fn drive_card(&self, drive: &str) -> Result<DriveCardVm, FilesError> {
        let (unreadable, scan_incomplete) = match self.unreadable_drafts_scan() {
            Ok(scan) => (
                scan.items
                    .into_iter()
                    .filter(|item| item.drive.as_deref() == Some(drive))
                    .collect(),
                scan.incomplete,
            ),
            Err(error) => {
                tracing::warn!(
                    %error,
                    domain = %self.at.domain,
                    %drive,
                    "files: unreadable drafts could not be scanned for drive card"
                );
                (Vec::new(), true)
            }
        };
        let mut card = self.drive_card_with_unreadable(drive, unreadable)?;
        if scan_incomplete {
            card.warning = crate::unreadable_drafts::append_warning(
                card.warning,
                crate::unreadable_drafts::UNREADABLE_SCAN_WARNING,
            );
        }
        Ok(card)
    }

    pub(crate) fn drive_card_with_unreadable(
        &self,
        drive: &str,
        unreadable_drafts: Vec<crate::unreadable_drafts::UnreadableDraftVm>,
    ) -> Result<DriveCardVm, FilesError> {
        let row = self.local.drive(drive)?.unwrap_or_default();
        let mode = match read_setting(row.release_setting.as_deref()) {
            ReleaseGate::Mode(mode) => Some(mode),
            ReleaseGate::Absent | ReleaseGate::Unreadable => None,
        };
        let mode_sentence = (read_setting(row.release_setting.as_deref())
            == ReleaseGate::Unreadable)
            .then(|| Declined::Unreadable.sentence().to_owned());
        let (materialized, materialized_bytes, pinned) = if self.lesser {
            self.visible_drive_card_stats(drive)?
        } else {
            self.local.drive_card_stats(drive)?
        };
        let error = self
            .local
            .left()?
            .map(|_| keeper_files_api::local::LEFT_SENTENCE.to_owned());
        Ok(DriveCardVm {
            domain: self.at.domain.clone(),
            drive: drive.to_owned(),
            folder: row.folder.map(|folder| folder.display().to_string()),
            mode,
            mode_sentence,
            materialized,
            materialized_bytes,
            pinned,
            warning: self.not_kept_sentence(drive),
            error,
            write_back: None,
            held: self.held_files(drive)?,
            unreadable_drafts,
        })
    }

    /// Compute `(materialized, materialized_bytes, pinned)` strictly over entries
    /// visible through this restricted view, failing closed on hidden, unknown,
    /// unreadable, symlinked, or locally tagged private files.
    fn visible_drive_card_stats(&self, drive: &str) -> Result<(u32, u64, u32), FilesError> {
        let mut mat_count: u32 = 0;
        let mut mat_bytes: u64 = 0;
        let mut visible_mat_ids = HashSet::new();
        let mut all_mat_complete = HashSet::new();
        for row in self.local.rows(drive)? {
            if row.fetch_tmp.is_some() {
                continue;
            }
            all_mat_complete.insert(row.entry_id.clone());
            let Some(entry) = self.entry(&row.entry_id)? else {
                continue;
            };
            if !self.source.replica.lets_out(&serde_json::json!({
                "drive": drive,
                "entry_id": row.entry_id,
                "content_id": row.content_id,
            }))? {
                continue;
            }
            let Ok((entry_drive, path)) = self.path_of(&entry) else {
                continue;
            };
            if entry_drive != drive
                || !self
                    .source
                    .replica
                    .lets_out(&serde_json::json!({ "drive": drive, "path": path }))?
            {
                continue;
            }
            let size = row.size_bytes.unwrap_or(0);
            if !self.local_disk_is_open(drive, &path, size)? {
                continue;
            }
            mat_count = mat_count.saturating_add(1);
            mat_bytes = mat_bytes.saturating_add(size);
            visible_mat_ids.insert(row.entry_id);
        }

        let mut pin_count: u32 = 0;
        for entry_id in self.local.pins(drive)? {
            if all_mat_complete.contains(&entry_id) {
                if visible_mat_ids.contains(&entry_id) {
                    pin_count = pin_count.saturating_add(1);
                }
                continue;
            }
            let Some(entry) = self.entry(&entry_id)? else {
                continue;
            };
            let Ok((entry_drive, path)) = self.path_of(&entry) else {
                continue;
            };
            if entry_drive != drive
                || !self.source.replica.lets_out(&serde_json::json!({
                    "drive": drive,
                    "entry_id": entry_id,
                    "path": path,
                    "content_id": entry.content_id,
                }))?
            {
                continue;
            }
            if entry.kind == Kind::File && !self.local_disk_if_present_is_open(drive, &path)? {
                continue;
            }
            pin_count = pin_count.saturating_add(1);
        }
        Ok((mat_count, mat_bytes, pin_count))
    }

    /// Filter a [`Pinned`] report to only items visible through this view;
    /// returns `Ok(None)` when the pinned entry itself is hidden.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] when local folder bindings cannot be read.
    pub fn filter_pinned(&self, mut pinned: Pinned) -> Result<Option<Pinned>, FilesError> {
        if !self.lesser {
            return Ok(Some(pinned));
        }
        let drive = pinned.entry.entry.drive.clone();
        if !self.source.replica.lets_out(&serde_json::json!({
            "drive": drive,
            "entry_id": pinned.entry.entry.id,
            "path": pinned.entry.path,
            "content_id": pinned.entry.entry.content_id,
        }))? {
            return Ok(None);
        }
        if pinned.entry.entry.kind == Kind::File
            && !self.local_disk_if_present_is_open(&drive, &pinned.entry.path)?
        {
            return Ok(None);
        }
        let mut arrived = Vec::with_capacity(pinned.arrived.len());
        for path in pinned.arrived {
            if self.round_path_visible(&drive, &path, true)? {
                arrived.push(path);
            }
        }
        let mut failed = Vec::with_capacity(pinned.failed.len());
        for (path, reason) in pinned.failed {
            if self.round_path_visible(&drive, &path, false)?
                && self
                    .source
                    .replica
                    .lets_out(&serde_json::json!({ "sentence": reason }))?
            {
                failed.push((path, reason));
            }
        }
        let mut left_out = Vec::with_capacity(pinned.left_out.len());
        for path in pinned.left_out {
            if self.round_path_visible(&drive, &path, false)? {
                left_out.push(path);
            }
        }
        let mut refused = Vec::with_capacity(pinned.refused.len());
        for item in pinned.refused {
            if self.local_refusal_is_visible(&drive, &item)? {
                refused.push(item);
            }
        }
        pinned.arrived = arrived;
        pinned.failed = failed;
        pinned.left_out = left_out;
        pinned.refused = refused;
        Ok(Some(pinned))
    }

    /// Filter a [`DriveRelease`] report to only paths and refusals visible
    /// through this view.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] when local folder bindings cannot be read.
    pub fn filter_drive_release(
        &self,
        mut release: DriveRelease,
    ) -> Result<DriveRelease, FilesError> {
        if !self.lesser {
            return Ok(release);
        }
        let drive = release.drive.clone();
        let mut released = Vec::with_capacity(release.released.len());
        for path in release.released {
            if self.round_path_visible(&drive, &path, false)? {
                released.push(path);
            }
        }
        let mut refused = Vec::with_capacity(release.refused.len());
        for item in release.refused {
            if self.local_refusal_is_visible(&drive, &item)? {
                refused.push(item);
            }
        }
        if let Some(sentence) = &release.sentence {
            if !self
                .source
                .replica
                .lets_out(&serde_json::json!({ "sentence": sentence }))?
            {
                release.sentence = None;
            }
        }
        release.released = released;
        release.refused = refused;
        Ok(release)
    }

    fn round_path_visible(
        &self,
        drive: &str,
        path: &str,
        require_disk: bool,
    ) -> Result<bool, FilesError> {
        if !self
            .source
            .replica
            .lets_out(&serde_json::json!({ "drive": drive, "path": path }))?
        {
            return Ok(false);
        }
        if require_disk {
            self.local_disk_is_open(drive, path, 0)
        } else {
            self.local_disk_if_present_is_open(drive, path)
        }
    }

    fn local_refusal_is_visible(
        &self,
        drive: &str,
        refusal: &LocalRefusal,
    ) -> Result<bool, FilesError> {
        let Ok(value) = serde_json::to_value(refusal) else {
            return Ok(false);
        };
        if !self.source.replica.lets_out(&value)? {
            return Ok(false);
        }
        let path = match refusal {
            LocalRefusal::AlreadyVirtual { path }
            | LocalRefusal::Modified { path }
            | LocalRefusal::ToCheck { path }
            | LocalRefusal::Pinned { path, .. }
            | LocalRefusal::UnprovenOnRemote { path }
            | LocalRefusal::Open { path }
            | LocalRefusal::OpenUnknown { path }
            | LocalRefusal::NoSpace { path, .. }
            | LocalRefusal::OverBudget { path, .. } => Some(path.as_str()),
            LocalRefusal::Looking { .. }
            | LocalRefusal::NoFolder { .. }
            | LocalRefusal::Left { .. } => None,
        };
        match path {
            Some(path) => self.round_path_visible(drive, path, false),
            None => Ok(true),
        }
    }

    /// Total bytes of fetched, not-pinned files this device currently holds for
    /// this domain: non-pinned rows in the `materialized` ledger plus the
    /// content-addressed cache directory.
    pub fn held_unpinned_bytes(&self) -> Result<u64, FilesError> {
        self.guard_left()?;
        let mut total = 0_u64;
        for drive in self.local.drives()? {
            if drive.drive == DOMAIN_WIDE {
                continue;
            }
            total = total.saturating_add(self.drive_unpinned_bytes(&drive.drive)?);
        }
        Ok(total.saturating_add(dir_bytes(&self.layout.cache_dir)?))
    }

    fn drive_unpinned_bytes(&self, drive: &str) -> Result<u64, FilesError> {
        let rows = self.local.rows(drive)?;
        if rows.is_empty() {
            return Ok(0);
        }
        let pins: HashSet<String> = self.local.pins(drive)?.into_iter().collect();
        let rule_set = self.pin_rule_set(drive)?;
        if pins.is_empty() && rule_set.is_empty() {
            return Ok(rows
                .iter()
                .filter(|row| row.fetch_tmp.is_none())
                .fold(0_u64, |acc, row| {
                    acc.saturating_add(row.size_bytes.unwrap_or_default())
                }));
        }
        let seen_paths: HashMap<String, String> = self
            .local
            .seen_in(drive)?
            .into_iter()
            .map(|seen| (seen.entry_id, seen.path))
            .collect();
        let mut total = 0_u64;
        for row in &rows {
            if row.fetch_tmp.is_some() || pins.contains(&row.entry_id) {
                continue;
            }
            let entry = self.entry(&row.entry_id)?;
            if let Some(entry) = &entry {
                if !pins.is_empty() && self.ancestor_pinned(entry, &pins)? {
                    continue;
                }
            }
            if !rule_set.is_empty() {
                let matched = if let Some(path) = seen_paths.get(&row.entry_id) {
                    rule_set.source_of(path, row.size_bytes) == PinSource::Rule
                } else if let Some(entry) = &entry {
                    let (_, path) = self.path_of(entry)?;
                    rule_set.source_of(&path, row.size_bytes) == PinSource::Rule
                } else {
                    false
                };
                if matched {
                    continue;
                }
            }
            total = total.saturating_add(row.size_bytes.unwrap_or_default());
        }
        Ok(total)
    }

    /// Admit a fetch of `needed` bytes for a not-pinned file against this
    /// device's fetch budget, refusing with [`LocalRefusal::OverBudget`] if it
    /// would exceed it. Never deletes anything.
    pub(crate) fn admit_fetch(&self, path: &str, needed: u64) -> Result<(), FilesError> {
        let Some(budget) = self.fetch_budget else {
            return Ok(());
        };
        let held = self.held_unpinned_bytes()?;
        if held.saturating_add(needed) > budget {
            return Err(local(LocalRefusal::OverBudget {
                path: path.to_owned(),
                needed,
                held,
                budget,
            }));
        }
        Ok(())
    }
}

impl Files {
    /// The drive and the file in its folder on this device a put to `op`
    /// writes, when the drive has a folder here.
    pub(crate) fn here_of(&self, drive: &str, op: &PendingOp) -> Option<(String, PathBuf)> {
        let (parent_id, name) = crate::put::place(op);
        let parent = self.entry(parent_id).ok()??;
        let (_, parent_path) = self.path_of(&parent).ok()?;
        let path = keeper_paths::lexical_join(Path::new(&parent_path), name).ok()?;
        let dest = self.local_path(drive, path.to_str()?).ok()?;
        Some((drive.to_owned(), dest))
    }
}

/// The `pending` row of a put about to be committed.
pub(crate) fn pending_row(request_id: &str, op: &PendingOp, content_id: &str) -> PendingRow {
    let (entry_id, base_revision, parent_id, name) = match op {
        PendingOp::Create {
            entry_id,
            parent_id,
            name,
        } => (entry_id, None, parent_id, name),
        PendingOp::Replace {
            entry_id,
            expected_revision,
            parent_id,
            name,
        } => (entry_id, Some(expected_revision.clone()), parent_id, name),
    };
    PendingRow {
        request_id: request_id.to_owned(),
        entry_id: Some(entry_id.clone()),
        parent_id: Some(parent_id.clone()),
        name: Some(name.clone()),
        base_revision,
        content_id: content_id.to_owned(),
        uploaded_at_ms: None,
        outcome: None,
    }
}

/// The ledger row of bytes that arrived from the server now.
fn arrived(
    entry: &Entry,
    drive: &str,
    content_id: &str,
    size: u64,
    now: i64,
    previous: Option<&Row>,
) -> Row {
    Row {
        entry_id: entry.id.clone(),
        drive: drive.to_owned(),
        content_id: content_id.to_owned(),
        revision: entry.revision.clone(),
        at_ms: now,
        last_used_ms: Some(now),
        synced_at_ms: None,
        local_origin: false,
        pinned: previous.is_some_and(|row| row.pinned),
        release_at_ms: previous.and_then(|row| row.release_at_ms),
        size_bytes: Some(size),
        fetch_tmp: None,
        fetch_done: None,
    }
}

/// `row` in `keeper-folder`'s ledger shape, `pinned` as decided now.
fn ledger_row(row: &Row, pinned: bool) -> MaterializedRow {
    MaterializedRow {
        path: row.entry_id.clone(),
        at_ms: row.at_ms,
        last_used_ms: row.last_used_ms,
        synced_at_ms: row.synced_at_ms,
        oid: Some(row.content_id.clone()),
        size_bytes: row.size_bytes,
        pinned,
        local_origin: row.local_origin,
        release_at_ms: row.release_at_ms,
    }
}

fn dir_bytes(dir: &Path) -> Result<u64, FilesError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(io("cache size")(error)),
    };
    let mut total = 0_u64;
    for entry in entries {
        let entry = entry.map_err(io("cache size"))?;
        let file_type = entry.file_type().map_err(io("cache size"))?;
        if file_type.is_dir() {
            total = total.saturating_add(dir_bytes(&entry.path())?);
        } else if file_type.is_file() {
            match entry.metadata() {
                Ok(meta) => total = total.saturating_add(meta.len()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io("cache size")(error)),
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod reach_tests {
    #![allow(clippy::expect_used)]
    use super::*;

    fn rule_set(rules: &[String], floor: Option<u64>) -> RuleSet {
        RuleSet {
            set: Some(PatternSet::named("pin rules", rules).expect("rules")),
            floor,
            reach: Reach::of(rules, floor),
        }
    }

    /// Whether a round comes upon the file at `path`: through its folders, or by
    /// its name.
    fn found(reach: &Reach, path: &str) -> bool {
        let mut folders = path.match_indices('/').map(|(at, _)| &path[..at]);
        let name = path.rsplit('/').next().expect("a name");
        folders.all(|folder| reach.leads_through(folder))
            || reach.named.iter().any(|named| named == name)
    }

    /// Every file a rule matches is come upon, whatever the rules are made of.
    #[test]
    fn no_file_a_rule_matches_is_passed_by() {
        const PARTS: [&str; 18] = [
            "**",
            "*",
            "a",
            "b",
            "A",
            "notes",
            "10-notes",
            "a.md",
            "*.md",
            "[ab]",
            "{a,b}",
            "?",
            "x*",
            "",
            "\\a",
            "!a",
            "a b",
            "_drive.toml",
        ];
        const NAMES: [&str; 9] = [
            "a",
            "b",
            "A",
            "notes",
            "10-notes",
            "a.md",
            "xa",
            "a b",
            "_drive.toml",
        ];
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut coin = 0_u32;
        let below_two = |coin: &mut u32| {
            *coin += 1;
            coin.is_multiple_of(2)
        };
        let mut below = |most: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % most as u64).expect("a number")
        };
        let (mut matched, mut passed_by, mut anchored, mut by_name) = (0, 0, 0, 0);
        for _ in 0..8_000 {
            let mut some = |names: &[&str], most: usize| {
                let many = 1 + below(most);
                let parts = (0..many).map(|_| names[below(names.len())]);
                parts.collect::<Vec<_>>().join("/")
            };
            // Every other set begins with a folder or is a name, as a person's do.
            let plain = below_two(&mut coin);
            let rules: Vec<String> = (0..2)
                .map(|_| {
                    let rule = some(&PARTS, 4);
                    let space = some(&["", " ", "\t"], 1);
                    match plain {
                        true => format!(
                            "{space}{}/{}{space}",
                            some(&NAMES, 1),
                            some(&["**", "*", "**/a.md", &rule], 1)
                        ),
                        false => format!("{space}{rule}{space}"),
                    }
                })
                .collect();
            if PatternSet::named("pin rules", &rules).is_err() {
                continue;
            }
            let set = rule_set(&rules, None);
            for _ in 0..12 {
                let path = some(&NAMES, 5);
                let come_upon = found(&set.reach, &path);
                if set.source_of(&path, Some(1)) == PinSource::Rule {
                    matched += 1;
                    if !set.reach.everywhere {
                        let named = path.rsplit('/').next().expect("a name");
                        let named = set.reach.named.iter().any(|name| name == named);
                        by_name += usize::from(named);
                        anchored += usize::from(!named);
                    }
                    assert!(come_upon, "{rules:?} match {path}: {:?}", set.reach);
                } else {
                    passed_by += usize::from(!come_upon);
                }
            }
        }
        assert!(
            anchored > 1_000 && by_name > 100 && passed_by > 5_000,
            "{matched} matched, {anchored} below a folder, {by_name} by name, {passed_by} passed by"
        );
    }

    /// The rules a drive starts with leave out what they do not name, and a
    /// size floor leaves out nothing.
    #[test]
    fn a_rule_that_names_a_place_is_looked_for_there() {
        let rules = [
            ".keeper/keeper.toml",
            "_drive.toml",
            "10-notes/**",
            "40-media/recordings/**/manifest.json",
        ]
        .map(str::to_owned);
        let reach = Reach::of(&rules, None);
        assert!(!reach.everywhere);
        assert_eq!(reach.named, ["_drive.toml"]);
        for path in [
            "10-notes",
            "10-notes/a/b",
            "40-media",
            "40-media/recordings/x",
            ".keeper",
        ] {
            assert!(reach.leads_through(path), "{path}");
        }
        for path in ["20-code", "10-Notes", "10-notes-old", "40-media/pictures"] {
            assert!(!reach.leads_through(path), "{path}");
        }
        assert!(Reach::of(&rules, Some(10)).leads_through("20-code"));
        assert!(Reach::of(&["*.md".to_owned()], None).everywhere);
        assert!(Reach::of(&["**/*.md".to_owned()], None).everywhere);
        assert!(!Reach::of(&["**/a.md".to_owned()], None).everywhere);
    }

    /// Soon #1 (re-check #7): `sync_dir_if_exists` returns `Ok(())` only for `NotFound`, and
    /// propagates permission/non-directory metadata errors instead of silently treating them as
    /// absence.
    #[cfg(unix)]
    #[test]
    fn sync_dir_if_exists_propagates_non_not_found_metadata_errors() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("dir");
        let missing = dir.path().join("does-not-exist");
        assert!(sync_dir_if_exists(&missing).is_ok());

        let regular = dir.path().join("not-a-dir");
        std::fs::write(&regular, b"file").expect("write file");
        assert!(
            sync_dir_if_exists(&regular).is_err(),
            "regular file must fail sync_dir_if_exists"
        );

        let restricted = dir.path().join("restricted");
        let child = restricted.join("live-drafts");
        std::fs::create_dir_all(&child).expect("mkdir child");
        std::fs::set_permissions(&restricted, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let denied = sync_dir_if_exists(&child);
        std::fs::set_permissions(&restricted, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700");
        assert!(
            denied.is_err(),
            "PermissionDenied from metadata(dir) must propagate instead of returning Ok(())"
        );
        assert!(sync_dir_if_exists(&child).is_ok());
    }
}
