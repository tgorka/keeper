//! Write-back (story 119.2): a drive's folder on this device is real files,
//! and what a person saves, moves or deletes there reaches the manifest.
//!
//! One [`WriteBack`] per held domain lives as long as the app; each drive with
//! a folder here gets one watcher (`keeper-folder`'s `watch.rs`) and one
//! completeness gate (`stability.rs`, tiers 0–4, unchanged). An event only
//! means "look": each pass ([`Files::write_back`]) compares the disk with the
//! manifest's tree (`parent_id` + `name`) and with the `seen` rows — the
//! identity each file had when this device last knew its bytes.
//!
//! A pass, in order, never naming content the server does not hold:
//!
//! 1. The waiting puts are committed (the outbox) and files the manifest moved
//!    elsewhere follow it on disk (`rename(2)`, never an unlink).
//! 2. Each drive's folder is proven first (AD-48): it must open, its bound
//!    volume's marker must be there, and its own marker must name the
//!    generation keeper recorded when the folder was chosen (`crate::folder`)
//!    — otherwise the drive pauses and nothing of it is sent. The folder is
//!    walked through the handle that proof was read through, and the binding
//!    is checked again before any batch that removes or moves an entry; a
//!    scan older than it is dropped. A folder on another volume than
//!    keeper's state is marked on first sight; if it cannot be, or its
//!    volume's marker cannot be read, nothing follows from absence there —
//!    no delete and no move.
//! 3. Structure goes as `files.change` within 116.1's bound: new folders, and
//!    moves — a folder renamed or moved is one row (its own `dir` entry), a
//!    file is paired by its identity. A folder moved to another drive above
//!    the bound is created there from the content ids the server already
//!    holds (no bytes go up), and its source entries are deleted only after
//!    the creates are accepted.
//! 4. Each new or changed file the gate calls settled is uploaded (one `PUT`
//!    or 115.3's parts, resumable from the plan) and only then named by
//!    `files.put`; its identity is sampled before the read and again after
//!    the last part — if it moved, nothing names the bytes and the file goes
//!    up again once it settles (tier 4). Offline the put waits in the outbox
//!    with its upload pinned.
//! 5. A file this device had and the person deleted is a delete event
//!    (reversible, 116.3) — only when every change and put of the pass was
//!    accepted, nothing is settling, and the manifest still holds the bytes
//!    this device had (a deletion never overrides a change made elsewhere).
//!
//! Names keeper cannot carry stay on disk and are named on the folder card
//! ([`WriteBackVm`]): a name that is not text, and two names one APFS
//! directory would merge. What stays on this device by its place — a session's
//! `workspace/`, the drive's `temp` — is left where it is and named nowhere.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_files_api::roles::{DriveRoles, SESSIONS};
use keeper_files_api::rows::{Entry, Kind, Lifecycle, Outcome};
use keeper_files_api::wire::WireOp;
use keeper_files_api::CHANGE_LIMIT;
use keeper_folder::exclude::ExcludeSet;
use keeper_folder::platform::OpenFileState;
use keeper_folder::stability::{
    open_writer_veto, verify_while_reading, FileSample, StabilityGate, StabilityVerdict,
};
use keeper_folder::volume::{self, VolumeMarker};
use keeper_folder::watch::{FolderWatcher, WatchConfig, WatchEvent};
use keeper_paths::names::{name_fold, UnspellableName};
use keeper_paths::WriteScope;
use keeper_ports::transfer::Progress;
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::after_stop::{HeldHere, HeldWhy, Looked};
use crate::command::{unreachable, word_of, Delivered};
use crate::folder::{Descent, DirHandle, FolderStamp, Item, ItemKind};
use crate::live_tree::{LiveTree, Named};
use crate::local::store::FolderId;
use crate::local::{Row, Seen, Unbound, DOMAIN_WIDE};
use crate::queue::PendingOp;
use crate::tree::{FileListState, Folders};
use crate::{Dropped, Files, FilesError, PutOutcome, Target};

/// Tier 2's quiescence window when nothing shortens it: `keeper-sync`'s
/// profile default (`DEFAULT_SETTLE_MS`), unchanged.
pub const SETTLE_MS: u64 = 5_000;

/// A name that is not text (UX-DR-E119-3).
pub const UNSPELLABLE_SENTENCE: &str =
    "This name is not text, so the drive cannot name it. The file stays here; rename it to send it.";
/// Two names one Mac folder would merge.
pub const CASE_SENTENCE: &str = "Another name here differs from this one only in capitals, and a Mac keeps only one of them. The file stays here; you must rename one of them.";
/// A name the files contract refuses, or a file where the drive has a folder.
pub const NAME_SENTENCE: &str =
    "The drive cannot name this file. It stays here; rename it to send it.";
/// A file written to while its bytes were going up.
pub const CHANGED_SENTENCE: &str =
    "This file changed while it was uploading. It goes up again once it stops changing.";
/// A change that waits in the outbox.
pub const WAITING_SENTENCE: &str =
    "Waiting for the network. It stays here and goes up when keeper is back online.";
/// A new file whose name is already held on the drive by an entry this device
/// has not received yet: it waits quietly here instead of making conflict copies.
pub const NAME_TAKEN_UNSEEN_SENTENCE: &str =
    "The drive already has a file with this name that this device has not received yet. Your file waits here.";
/// A conflict copy of these exact bytes from this place was already made on this
/// device while this device's list does not show it yet.
pub const ALREADY_COPIED_SENTENCE: &str =
    "This device already kept a conflict copy of these bytes here. Your file stays here without making another copy.";
/// A large transfer in flight.
pub const UPLOADING_SENTENCE: &str = "Uploading.";
/// The folder's disk is not attached.
pub const PAUSED_SENTENCE: &str =
    "The disk that holds this folder is not here. Nothing in it is sent until it is back.";
/// The drive's own folder, where the system does not let keeper open it.
pub const SHUT_SENTENCE: &str =
    "keeper may not open this folder. Nothing in it is sent until it may.";
/// A folder at the path, but not the one chosen.
pub const FOREIGN_SENTENCE: &str =
    "This is not the folder keeper was given. Nothing in it is sent until you choose it again.";
/// The drive's file list is still arriving from the server (first pull or in parts).
pub const LIST_ARRIVING_SENTENCE: &str =
    "This drive's file list is still arriving from the server. Nothing in this folder is sent until it is here.";
/// The server is not sending the drive's file list (revoked, failed, or ungranted).
pub const LIST_UNAVAILABLE_SENTENCE: &str =
    "The server is not sending this drive's file list. Nothing in this folder is sent until it does.";
/// A folder moved to another drive above the bound.
pub const MOVED_AS_NEW_SENTENCE: &str = "This folder moved to another drive as new files.";
/// A file here that another version of it, which waits already, goes before.
pub const AFTER_A_SAVE_SENTENCE: &str = "Another version of this file waits to be sent, and goes first. This one stays here on the disk. keeper sends it afterwards, and keeps both where they differ.";
/// What the person can do for a file that waits after a version which cannot be sent.
pub const UNDER_ANOTHER_NAME_SENTENCE: &str =
    "The file on this disk waits for that. To send it now, save it under another name.";
/// What the person saved, once it could not go to the drive as the file it was saved as.
pub const KEPT_BESIDE_SENTENCE: &str = "This is what you saved. It could not take the place of the file, so it goes to the drive beside it, under this name.";
/// Any other failure of one path; the rest of the folder goes on.
pub const FAILED_SENTENCE: &str = "This file could not be sent. keeper tries again.";
/// Of a put that may not replace its file yet: nobody has said whether a node calls that the
/// person's own writing.
pub const AWAITS_THE_MARK_SENTENCE: &str = "This file waits until keeper knows whether the drive's version is marked as your own writing. It stays here, and keeper asks again.";
/// A file that was sent, and of which the server has not told the end.
pub const UNHEARD_SENTENCE: &str =
    "keeper sent this file, and the server has not said yet what became of it. keeper asks again.";
/// A file gone from its place that is still on this disk, where keeper
/// does not send.
pub const KEPT_SENTENCE: &str = "This file moved to a name or into a folder keeper does not send. It is still on this disk, so it is not deleted from the drive.";
/// A folder keeper cannot list that a missing file may have been moved
/// into.
pub const UNLISTABLE_SENTENCE: &str = "keeper cannot look inside this folder, and a file missing from this disk may have been moved into it. Files missing from this disk are not deleted from the drive until this folder can be read, or until you delete them in keeper.";
/// A disk keeper could not mark (for example, a read-only mount or a system
/// mount root) or whose disk marker could not be read: deletions are held so
/// an absent disk is never mistaken for deletions, while changed files still
/// go.
pub const UNMARKABLE_DISK_SENTENCE: &str = "keeper could not mark this disk (it may be read-only). Files missing from this disk are not deleted from the drive until it can be marked, or until you delete them in keeper. Changed files are still sent.";

/// The drive card's warning when the disk at `root` could not be marked or
/// its marker could not be read.
#[must_use]
pub fn unmarkable_disk_warning(root: &Path) -> String {
    format!("{}: {UNMARKABLE_DISK_SENTENCE}", root.display())
}
/// A file deleted on another device that stays here because keeper cannot
/// tell whether a program has it open (as a release refuses `OpenUnknown`).
pub const OPEN_UNKNOWN_SENTENCE: &str = "This file was deleted on another device. keeper cannot tell on this system whether another program has it open, so it stays on this disk until you delete it here.";
/// A folder deleted on another device that stays here because what is left
/// in it is only what keeper does not send.
pub const KEPT_LOCALLY_SENTENCE: &str = "This folder was deleted on another device. It is kept on this disk only, because it holds only files keeper does not send (kept locally: holds only excluded files).";
/// A folder this device knows as one deleted on another device, empty here
/// (or holding only the system's own files), that write-back does not make
/// again.
pub const HELD_DELETED_SENTENCE: &str = "This folder was deleted on another device. It stays on this disk, holding nothing keeper sends, and is not made again on the drive. Put a file in it to send it again, or delete it here.";
/// A file that has another place in the drive now, which this disk cannot give
/// it: the drive is not here, or something else lies there.
pub const MOVED_ELSEWHERE_SENTENCE: &str = "This file has another place in the drive now, and keeper could not move it there on this disk. It stays here and is not sent again.";
/// Why keeper sends nothing into a drive's `temp` folder ([`in_temp`]).
pub const TEMP_SENTENCE: &str =
    "Files in a drive's temp folder stay on this device, so keeper does not send them.";

/// What is wrong with one path of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum WriteBackProblem {
    Unspellable,
    CaseCollision,
    NameRefused,
    ChangedWhileUploading,
    WaitingForNetwork,
    MovedAsNew,
    Failed,
    KeptOnDisk,
    Unlistable,
    OpenUnknown,
    KeptLocally,
    HeldDeleted,
    MovedElsewhere,
    AfterASave,
}

impl WriteBackProblem {
    /// The card's sentence.
    #[must_use]
    pub fn sentence(self) -> &'static str {
        match self {
            Self::Unspellable => UNSPELLABLE_SENTENCE,
            Self::CaseCollision => CASE_SENTENCE,
            Self::NameRefused => NAME_SENTENCE,
            Self::ChangedWhileUploading => CHANGED_SENTENCE,
            Self::WaitingForNetwork => WAITING_SENTENCE,
            Self::MovedAsNew => MOVED_AS_NEW_SENTENCE,
            Self::Failed => FAILED_SENTENCE,
            Self::KeptOnDisk => KEPT_SENTENCE,
            Self::Unlistable => UNLISTABLE_SENTENCE,
            Self::OpenUnknown => OPEN_UNKNOWN_SENTENCE,
            Self::KeptLocally => KEPT_LOCALLY_SENTENCE,
            Self::HeldDeleted => HELD_DELETED_SENTENCE,
            Self::MovedElsewhere => MOVED_ELSEWHERE_SENTENCE,
            Self::AfterASave => AFTER_A_SAVE_SENTENCE,
        }
    }

    /// Whether keeper still has something to send of it by itself. The others stay as they
    /// are until a person does something, whether keeper runs or not.
    fn is_unsent(self) -> bool {
        match self {
            Self::ChangedWhileUploading
            | Self::WaitingForNetwork
            | Self::Failed
            | Self::AfterASave => true,
            Self::Unspellable
            | Self::CaseCollision
            | Self::NameRefused
            | Self::MovedAsNew
            | Self::KeptOnDisk
            | Self::Unlistable
            | Self::OpenUnknown
            | Self::KeptLocally
            | Self::HeldDeleted
            | Self::MovedElsewhere => false,
        }
    }

    /// Whether it is a save that goes by itself later, and nothing is wrong with it.
    #[must_use]
    pub fn waits(self) -> bool {
        matches!(
            self,
            Self::WaitingForNetwork | Self::ChangedWhileUploading | Self::AfterASave
        )
    }
}

/// One line of the folder card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WriteBackProblemVm {
    /// Drive-relative path; for a name that is not text, its lossy rendering.
    pub path: String,
    /// A name that is not text, byte-exact (`\xNN`): what the person finds it by.
    pub escaped: Option<String>,
    pub problem: WriteBackProblem,
    pub sentence: String,
}

impl WriteBackProblemVm {
    pub(crate) fn new(path: impl Into<String>, problem: WriteBackProblem) -> Self {
        Self {
            path: path.into(),
            escaped: None,
            problem,
            sentence: problem.sentence().to_owned(),
        }
    }
}

/// A large transfer's progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadingVm {
    pub path: String,
    #[ts(type = "number")]
    pub done: u64,
    #[ts(type = "number")]
    pub total: u64,
    pub sentence: String,
}

/// A `keeper-files` folder card's write-back, shaped as `SyncProblemsVm`: a
/// warning when the folder is paused, its problems by path, the paths still
/// settling (named once, never a failure), the upload in flight, and the
/// conflict copies the drive holds (119.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WriteBackVm {
    pub domain: String,
    pub drive: String,
    pub warning: Option<String>,
    pub error: Option<String>,
    pub problems: Vec<WriteBackProblemVm>,
    pub settling: Vec<String>,
    pub uploading: Option<UploadingVm>,
    /// Drive-relative paths of the conflict copies live in the drive, from
    /// the manifest: a copy deleted on any device leaves every device's list.
    pub conflicts: Vec<String>,
    /// Deletions the last pass could not send, at least. The card has no line for them: only
    /// whoever asks what this device still owes counts them ([`Self::unsent`]).
    #[serde(skip)]
    #[ts(skip)]
    pub undeleted: usize,
    /// The places whose save waited in the queue as the pass ended, each with the request it
    /// waits by: whoever counts the queue has those already ([`Self::unsent`]).
    #[serde(skip)]
    #[ts(skip)]
    pub queued: Vec<(String, String)>,
    /// The folder is here, and the last pass could not look through all of it: what the rest
    /// owes nobody knows ([`Self::unsent`]). It is not said of a folder that is not here.
    #[serde(skip)]
    #[ts(skip)]
    pub unlooked: bool,
}

impl WriteBackVm {
    fn empty(domain: &str, drive: &str) -> Self {
        Self {
            domain: domain.to_owned(),
            drive: drive.to_owned(),
            warning: None,
            error: None,
            problems: Vec::new(),
            settling: Vec::new(),
            uploading: None,
            conflicts: Vec::new(),
            undeleted: 0,
            queued: Vec::new(),
            unlooked: false,
        }
    }

    /// How many places of the folder have a change that is not sent and that is in no queue,
    /// as the last pass found them; `None` where it could not look through all of it. `is_queued` says of a request whether it waits there still:
    /// a save that has gone from the queue since, however it went, is counted here until the
    /// next pass has looked. A file on the disk that waits behind a queued version of itself is
    /// a change of its own.
    #[must_use]
    pub fn unsent(&self, is_queued: impl Fn(&str) -> bool) -> Option<usize> {
        if self.unlooked {
            return None;
        }
        let waits = |line: &WriteBackProblemVm| {
            let mut queued = self.queued.iter();
            queued.any(|(path, request)| *path == line.path && is_queued(request))
        };
        let unsent = self.problems.iter().filter(|line| {
            line.problem == WriteBackProblem::AfterASave
                || (line.problem.is_unsent() && !waits(line))
        });
        let places: BTreeSet<&String> = unsent
            .map(|line| &line.path)
            .chain(&self.settling)
            .collect();
        Some(places.len() + self.undeleted)
    }
}

/// What one pass did on one drive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DriveWriteBack {
    pub drive: String,
    /// The drive was paused (its volume or folder is gone): nothing was sent.
    pub paused: bool,
    /// Folders and files created from what the server holds, by path.
    pub created: Vec<String>,
    /// Files whose put the server accepted, by path.
    pub uploaded: Vec<String>,
    /// Moves sent and accepted: `(from, to)`, each `drive:path`.
    pub moved: Vec<(String, String)>,
    /// Entries deleted, by path.
    pub deleted: Vec<String>,
    /// Paths the gate still holds.
    pub settling: Vec<String>,
    pub problems: Vec<WriteBackProblemVm>,
    /// Conflict copies live in the drive, by path (119.3).
    pub conflicts: Vec<String>,
    /// Deletions that were not sent ([`WriteBackVm::undeleted`]).
    #[serde(skip)]
    pub undeleted: usize,
    /// [`WriteBackVm::queued`].
    #[serde(skip)]
    pub queued: Vec<(String, String)>,
    /// [`WriteBackVm::unlooked`].
    #[serde(skip)]
    pub unlooked: bool,
}

/// What one pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WriteBackReport {
    pub drives: Vec<DriveWriteBack>,
}

impl WriteBackReport {
    /// The report of `drive`, if the pass looked at it.
    #[must_use]
    pub fn drive(&self, drive: &str) -> Option<&DriveWriteBack> {
        self.drives.iter().find(|d| d.drive == drive)
    }
}

struct DriveState {
    folder: PathBuf,
    gate: StabilityGate,
    /// The files no row speaks of that may be sent, as they were judged after a stop.
    judged: HashMap<String, FileSample>,
    excludes: Excludes,
    /// The files that wait for their turn ([`Went::Waits`]), each as the last pass
    /// found it and with what it held: until somebody writes it there is nothing to
    /// settle in it, and nothing to read again.
    waiting: HashMap<PathBuf, (FileSample, String)>,
    _watcher: Option<FolderWatcher>,
}

/// The cards, readable while a pass runs (a transfer's progress).
pub type Cards = Arc<Mutex<BTreeMap<String, WriteBackVm>>>;

/// Remove a resolved [`WriteBackProblem::OpenUnknown`] line from the cached
/// cards immediately after [`Files::remove_deleted_here`] succeeds, so the
/// next overview read reflects the removal before the background pass runs.
pub fn clear_open_unknown(cards: &Cards, drive: &str, path: &str) {
    let mut cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(card) = cards.get_mut(drive) {
        card.problems
            .retain(|line| !(line.problem == WriteBackProblem::OpenUnknown && line.path == path));
    }
}

/// One domain's write-back state between passes: a watcher and a gate per
/// drive folder, made on the first pass that sees the folder.
pub struct WriteBack {
    settle_ms: u64,
    watching: bool,
    drives: HashMap<String, DriveState>,
    tx: UnboundedSender<WatchEvent>,
    rx: UnboundedReceiver<WatchEvent>,
    stirred: bool,
    /// A drive's files are still looked at after a stop, for which the server is needed.
    looking: bool,
    /// Whether the server was there when it was asked last, and nothing else was in the way of
    /// the look after a stop.
    there: bool,
    /// A pass only looks at the files after a stop, and carries nothing either way.
    only_looks: bool,
    cards: Cards,
    holding: Holding,
    unlooked_log: UnlookedLog,
}

/// What unlooked folders or unmarkable disks were already logged as warnings
/// in this domain's write-back loop, so a steady condition warns once instead
/// of every pass.
#[derive(Default)]
struct UnlookedLog {
    /// Drives whose own bound folder could not be opened (`drive -> folder`).
    shut_drives: BTreeMap<String, String>,
    /// Unlistable folders (`(drive, rel) -> error`).
    unlistable: BTreeMap<(String, String), String>,
    /// Unmarkable disks (`drive -> (disk, reason)`).
    unmarkable: BTreeMap<String, (String, String)>,
}

impl UnlookedLog {
    fn update(
        &mut self,
        domain: &str,
        shut_drives: BTreeMap<String, String>,
        unlistable: BTreeMap<(String, String), String>,
        unmarkable: BTreeMap<String, (String, String)>,
    ) {
        for (drive, folder) in &shut_drives {
            if self.shut_drives.get(drive) != Some(folder) {
                tracing::warn!(
                    domain,
                    drive = drive.as_str(),
                    folder = folder.as_str(),
                    "files: drive folder could not be opened; nothing is sent until it can be opened"
                );
            } else {
                tracing::debug!(
                    domain,
                    drive = drive.as_str(),
                    folder = folder.as_str(),
                    "files: drive folder still cannot be opened"
                );
            }
        }
        self.shut_drives = shut_drives;

        for (key, error) in &unlistable {
            let (drive, folder) = key;
            if self.unlistable.get(key) != Some(error) {
                tracing::warn!(
                    domain,
                    drive = drive.as_str(),
                    folder = folder.as_str(),
                    error = error.as_str(),
                    "files: folder could not be listed; deletions are held until it can be read"
                );
            } else {
                tracing::debug!(
                    domain,
                    drive = drive.as_str(),
                    folder = folder.as_str(),
                    error = error.as_str(),
                    "files: folder still cannot be listed; deletions remain held"
                );
            }
        }
        self.unlistable = unlistable;

        for (drive, pair) in &unmarkable {
            let (disk, reason) = pair;
            if self.unmarkable.get(drive) != Some(pair) {
                tracing::warn!(
                    domain,
                    drive = drive.as_str(),
                    disk = disk.as_str(),
                    reason = reason.as_str(),
                    "files: disk could not be marked; deletions are held until it can be marked"
                );
            } else {
                tracing::debug!(
                    domain,
                    drive = drive.as_str(),
                    disk = disk.as_str(),
                    reason = reason.as_str(),
                    "files: disk still cannot be marked; deletions remain held"
                );
            }
        }
        self.unmarkable = unmarkable;
    }
}

/// What a pass keeps for the next about the places no walk looks.
#[derive(Default)]
struct Holding {
    /// Where each file kept below a skipped folder was found, `(drive,
    /// path)`: looked at first, so a kept file is not searched for again
    /// every pass.
    found: HashMap<Identity, (String, String)>,
    /// The change time each folder no walk could list had at the last
    /// pass that judged deletes, by `(dev, ino)`.
    stamps: HashMap<(u64, u64), i128>,
}

impl Default for WriteBack {
    fn default() -> Self {
        Self::new()
    }
}

impl WriteBack {
    /// Watched folders, [`SETTLE_MS`].
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = unbounded_channel();
        Self {
            settle_ms: SETTLE_MS,
            watching: true,
            drives: HashMap::new(),
            tx,
            rx,
            stirred: true,
            looking: false,
            there: false,
            only_looks: false,
            cards: Arc::new(Mutex::new(BTreeMap::new())),
            holding: Holding::default(),
            unlooked_log: UnlookedLog::default(),
        }
    }

    /// For [`Files::without_passes`].
    pub(crate) fn only_looking() -> Self {
        Self {
            only_looks: true,
            ..Self::new().without_watcher()
        }
    }

    /// Tier 2's window (tests; a profile's own setting).
    #[must_use]
    pub fn with_settle_ms(mut self, settle_ms: u64) -> Self {
        self.settle_ms = settle_ms;
        self
    }

    /// No watcher: passes run only when asked (tests that drive passes).
    #[must_use]
    pub fn without_watcher(mut self) -> Self {
        self.watching = false;
        self
    }

    /// The cards, shared: the shell reads them while a pass runs.
    #[must_use]
    pub fn cards(&self) -> Cards {
        Arc::clone(&self.cards)
    }

    /// `drive`'s card after the last pass.
    #[must_use]
    pub fn card(&self, drive: &str) -> Option<WriteBackVm> {
        self.cards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(drive)
            .cloned()
    }

    /// The producer's assertion (`stability.rs`, story 41.4): keeper's own
    /// writer has finished `path` (absolute). Skips tier 2 for these bytes
    /// only; tier 0 still hides it and tier 4 still reads every byte. `false`
    /// when no watched folder holds it or the gate did not record it.
    pub fn note_finished(&mut self, path: &Path, now_ms: i64) -> bool {
        let noted = self
            .drives
            .values_mut()
            .find(|state| path.starts_with(&state.folder))
            .is_some_and(|state| state.gate.note_finished(path, now_ms));
        self.stirred |= noted;
        noted
    }

    /// Wait up to `timeout` for the watcher to name a change; whether a pass
    /// is due (an event arrived, or the last pass changed something).
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let started = Instant::now();
        loop {
            self.drain();
            if self.stirred || started.elapsed() >= timeout {
                return self.stirred;
            }
            std::thread::sleep(Duration::from_millis(25).min(timeout));
        }
    }

    /// Whether the last pass left files to be looked at after a stop.
    #[must_use]
    pub fn is_looking(&self) -> bool {
        self.looking
    }

    /// Whether the last pass left files to be looked at after a stop, and the look goes on
    /// once the server is there and [`Files::may_look_on`] says so.
    #[must_use]
    pub fn awaits_the_server(&self) -> bool {
        self.looking && !self.there
    }

    /// Note whether the server is there, and while files are looked at
    /// ([`Self::is_looking`]) [`Files::may_look_on`] too; whether a pass is due because that
    /// has just come.
    pub fn note_the_server(&mut self, there: bool) -> bool {
        let came = there && self.awaits_the_server();
        self.there = there;
        came
    }

    /// The earliest time (epoch ms) a path the gates hold may settle.
    #[must_use]
    pub fn next_settle_ms(&self, now_ms: i64) -> Option<i64> {
        self.drives
            .values()
            .filter_map(|state| state.gate.next_stable_ms(now_ms))
            .min()
    }

    fn drain(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            self.stirred = true;
            if event.close_write {
                if let Some(state) = self
                    .drives
                    .values_mut()
                    .find(|state| event.path.starts_with(&state.folder))
                {
                    state.gate.note_close_write(&event.path);
                }
            }
        }
    }

    fn state(&mut self, drive: &str, folder: &Path) -> Result<&mut DriveState, FilesError> {
        if self
            .drives
            .get(drive)
            .is_some_and(|state| state.folder != folder)
        {
            self.drives.remove(drive);
        }
        if !self.drives.contains_key(drive) {
            let excludes =
                || ExcludeSet::new(&[]).map_err(|error| FilesError::Storage(error.to_string()));
            let watcher = if self.watching && folder.is_dir() {
                FolderWatcher::start(folder, WatchConfig::default(), self.tx.clone())
                    .map_err(|error| {
                        tracing::warn!(%error, folder = %folder.display(), "files: no watcher");
                    })
                    .ok()
            } else {
                None
            };
            self.drives.insert(
                drive.to_owned(),
                DriveState {
                    folder: folder.to_path_buf(),
                    gate: StabilityGate::new(folder, excludes()?, self.settle_ms),
                    judged: HashMap::new(),
                    excludes: Excludes::new(excludes()?),
                    waiting: HashMap::new(),
                    _watcher: watcher,
                },
            );
        }
        self.drives
            .get_mut(drive)
            .ok_or_else(|| FilesError::Storage(format!("write-back state of {drive}")))
    }
}

/// `rel`'s path under the fold, segment by segment: the manifest's key.
pub(crate) fn fold_path(rel: &str) -> String {
    rel.split('/').map(name_fold).collect::<Vec<_>>().join("/")
}

pub(crate) fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

pub(crate) fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(parent, _)| parent)
}

pub(crate) fn leaf_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or(rel, |(_, leaf)| leaf)
}

/// Whether folded `rel` is folded `prefix` or below it.
pub(crate) fn under(rel: &str, prefix: &str) -> bool {
    rel == prefix
        || rel
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `rel` (below `from`) re-rooted at `to`.
fn rebase(rel: &str, from: &str, to: &str) -> String {
    format!("{to}{}", rel.get(from.len()..).unwrap_or_default())
}

/// The folders above `rel`, from the top.
fn folders_of(rel: &str) -> impl Iterator<Item = &str> {
    parent_of(rel).split('/').filter(|name| !name.is_empty())
}

/// The name a file of `entry` has while it lets another come to its place: one
/// of keeper's own, which no walk takes and no fetch gives.
fn aside_name(entry: &str) -> String {
    format!(".keeper.{entry}.tmp")
}

pub(crate) fn identity_of(seen: &Seen, sample: &FileSample) -> bool {
    seen.size == sample.size && seen.mtime_ns == sample.mtime_ns && seen.inode == sample.inode
}

/// What became of a file a delete took out of its folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TakeOut {
    /// Removed: it was exactly the file seen.
    Removed,
    /// Left in place: changed, unreachable without a link, open, or the
    /// folder chosen again.
    Stayed,
    /// Left in place only because keeper cannot tell whether a program has
    /// it open.
    Unknown,
}

pub(crate) struct DiskFile {
    pub(crate) rel: String,
    pub(crate) abs: PathBuf,
    pub(crate) dev: u64,
    pub(crate) sample: FileSample,
}

/// A file's identity across the bound folders: the device it is on, its
/// inode there, its size and its mtime. A freed inode taken by a new file,
/// or the same inode number on another volume, is not the file that had
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Identity {
    dev: u64,
    inode: u64,
    size: u64,
    mtime_ns: i128,
}

impl Identity {
    fn of(dev: u64, sample: &FileSample) -> Self {
        Self {
            dev,
            inode: sample.inode,
            size: sample.size,
            mtime_ns: sample.mtime_ns,
        }
    }
}

/// A folder in a skipped place that this user may not list, and where it
/// lies (lossy where a name is not text).
#[derive(Clone)]
struct Blind {
    rel: String,
    stamp: FolderStamp,
}

/// A directory a walk queues below the current one: its name, device,
/// inode and path.
type Below = Vec<(std::ffi::OsString, u64, u64, String)>;

/// What a walk of a drive's folder found.
#[derive(Default)]
pub(crate) struct Disk {
    pub(crate) files: Vec<DiskFile>,
    dirs: Vec<String>,
    file_index: HashMap<String, usize>,
    dir_index: HashSet<String>,
    problems: Vec<WriteBackProblemVm>,
    /// A directory could not be read: no delete may follow from absence.
    pub(crate) incomplete: bool,
    /// The drive's own top folder could not be listed during the walk.
    root_unlisted: bool,
    /// The folders the walk takes and could not list.
    pub(crate) unlisted: Vec<String>,
    /// Folders whose read failed with a non-transient error during the walk,
    /// `(rel, error)`, for structured warning logging.
    shut_folders: Vec<(String, String)>,
    /// Folded paths of items on disk the walk did not take: a case
    /// collision, a refused name, an excluded name, keeper's own folder, a
    /// symlink or a special file. Absence there is never a delete.
    skipped_folds: HashSet<String>,
    /// The skipped items that are, or may lead to, a folder (a directory or
    /// a symlink, never followed): nothing below them is gone either.
    skipped_dirs: HashSet<String>,
    /// The skipped directories (never links), by their real paths: read
    /// only when a file this device had is found nowhere else.
    skipped_dir_rels: Vec<String>,
    /// The skipped directories this user may not list: never read, only
    /// stamped.
    blind: Vec<Blind>,
    /// The identities of the files on disk the walk did not take: under a
    /// skipped name, or under a name that is not text, anywhere in the
    /// folder. A file this device had and that one of them still is
    /// (renamed or moved to such a name) is not deleted. Every other file is
    /// judged as usual.
    skipped_files: HashSet<Identity>,
    /// The walked folder's device, and each walked directory's (folded).
    pub(crate) dev: u64,
    devs: HashMap<String, u64>,
    /// Each walked directory's device and inode (folded).
    dir_ids: HashMap<String, (u64, u64)>,
    /// A second handle on the walked folder: what lies below a skipped item
    /// is read through it, never through a symlink.
    root: Option<DirHandle>,
}

impl Disk {
    pub(crate) fn file_at(&self, rel: &str) -> Option<&DiskFile> {
        self.file_index
            .get(&fold_path(rel))
            .and_then(|i| self.files.get(*i))
    }

    /// The device and inode of the walked directory at `rel`.
    pub(crate) fn dir_id(&self, rel: &str) -> Option<(u64, u64)> {
        self.dir_ids.get(&fold_path(rel)).copied()
    }

    pub(crate) fn has_dir(&self, rel: &str) -> bool {
        self.dir_index.contains(&fold_path(rel))
    }

    /// Whether `rel` may still be on disk where the walk did not look: it,
    /// or a folder or link above it, was skipped.
    pub(crate) fn is_skipped(&self, rel: &str) -> bool {
        let key = fold_path(rel);
        self.skipped_folds.contains(&key) || self.skipped_dirs.iter().any(|dir| under(&key, dir))
    }

    /// The identity `seen` had, on the device of the deepest folder above
    /// it that the walk found: a rename never leaves its device, and a
    /// mount point cannot be moved.
    fn identity(&self, seen: &Seen) -> Identity {
        let mut rel = parent_of(&seen.path);
        let dev = loop {
            if rel.is_empty() {
                break self.dev;
            }
            if let Some(dev) = self.devs.get(&fold_path(rel)) {
                break *dev;
            }
            rel = parent_of(rel);
        };
        Identity {
            dev,
            inode: seen.inode,
            size: seen.size,
            mtime_ns: seen.mtime_ns,
        }
    }

    /// Record `item`, listed in `dir` at `rel`, as present but not walked.
    fn skip(&mut self, dir: &DirHandle, rel: &str, item: &Item) {
        let folded = fold_path(rel);
        match item.kind {
            ItemKind::Dir => {
                self.skipped_dirs.insert(folded.clone());
                self.skipped_dir_rels.push(rel.to_owned());
                if dir.listing_denied(&item.name) {
                    if let Ok(Some(stamp)) = dir.stamp(&item.name) {
                        self.blind.push(Blind {
                            rel: rel.to_owned(),
                            stamp,
                        });
                    }
                }
            }
            ItemKind::Symlink => {
                self.skipped_dirs.insert(folded.clone());
            }
            ItemKind::File | ItemKind::Other => {}
        }
        self.skipped_folds.insert(folded);
        self.skipped_files
            .extend(item.sample.map(|sample| Identity::of(item.dev, &sample)));
    }

    fn has_skipped_under(&self, dir_rel: &str) -> bool {
        let key = fold_path(dir_rel);
        if self.skipped_folds.iter().any(|path| under(path, &key)) {
            return true;
        }
        self.skipped_dirs
            .iter()
            .any(|dir| under(&key, dir) || under(dir, &key))
    }

    /// The directory `names` lead to, opened from the walked folder's
    /// handle one name at a time and never through a symlink.
    fn open_at<'a>(
        &self,
        names: impl IntoIterator<Item = &'a OsStr>,
    ) -> std::io::Result<DirHandle> {
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| std::io::Error::other("no second handle on the folder"))?;
        let mut dir: Option<DirHandle> = None;
        for name in names {
            let next = match &dir {
                Some(dir) => dir.child(name)?,
                None => root.child(name)?,
            };
            dir = Some(next);
        }
        match dir {
            Some(dir) => Ok(dir),
            None => root.try_clone(),
        }
    }

    /// The directory at `rel` (real names).
    fn open_dir(&self, rel: &str) -> std::io::Result<DirHandle> {
        self.open_at(
            rel.split('/')
                .filter(|name| !name.is_empty())
                .map(OsStr::new),
        )
    }

    /// The device and identity of the regular file at `rel`, which the walk
    /// skipped or which lies below a folder it skipped, stat'ed now.
    fn skipped_file(&self, rel: &str) -> Option<(u64, FileSample)> {
        self.open_dir(parent_of(rel))
            .ok()?
            .file(OsStr::new(leaf_of(rel)))
            .ok()
            .flatten()
    }

    /// Whether no file is at `rel` now, as when the folder was walked. What
    /// cannot be told is not gone.
    fn still_gone(&self, rel: &str) -> bool {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        let found = self
            .open_dir(parent_of(rel))
            .and_then(|dir| dir.file(OsStr::new(leaf_of(rel))));
        match found {
            Ok(file) => file.is_none(),
            Err(error) => matches!(error.kind(), NotFound | NotADirectory),
        }
    }

    fn skipped_sample(&self, rel: &str) -> Option<FileSample> {
        self.skipped_file(rel).map(|(_, sample)| sample)
    }

    /// List `dir` (at `prefix`): take its files, skip what the walk does
    /// not take, and answer the directories to walk below it. What the drive
    /// holds there is read before the directory is: an entry deleted elsewhere
    /// in between is still one the drive held, and no file the person made.
    fn visit(
        &mut self,
        dir: &DirHandle,
        prefix: &str,
        excludes: &Excludes,
        tree: &LiveTree<'_>,
        hidden: &mut Vec<Vec<std::ffi::OsString>>,
    ) -> Result<Below, FilesError> {
        let mut below = Below::new();
        tree.read(prefix)?;
        let (items, partial, fault) = match dir.items_detailed() {
            Ok(listed) => listed,
            Err(error) => {
                self.shut(prefix, &error);
                return Ok(below);
            }
        };
        if partial {
            self.incomplete = true;
            if !self.unlisted.iter().any(|known| known == prefix) {
                self.unlisted.push(prefix.to_owned());
            }
            if let Some(error) = fault {
                self.shut(prefix, &error);
            }
        }
        let mut folds: HashMap<String, usize> = HashMap::new();
        for item in &items {
            if let Some(name) = item.name.to_str() {
                *folds.entry(name_fold(name)).or_default() += 1;
            }
        }
        for item in items {
            let kind = item.kind;
            let Some(name) = item.name.to_str().map(str::to_owned) else {
                if let Some(unspellable) = UnspellableName::of(&item.name) {
                    let mut line = WriteBackProblemVm::new(
                        join(prefix, &unspellable.display),
                        WriteBackProblem::Unspellable,
                    );
                    line.escaped = Some(unspellable.escaped);
                    self.problems.push(line);
                }
                match kind {
                    ItemKind::File => {
                        self.skipped_files
                            .extend(item.sample.map(|sample| Identity::of(item.dev, &sample)));
                    }
                    // Folders under a name that is not text: only their
                    // files' identities are read, once the walk is done.
                    ItemKind::Dir => hidden.push(
                        prefix
                            .split('/')
                            .filter(|name| !name.is_empty())
                            .map(std::ffi::OsString::from)
                            .chain(std::iter::once(item.name))
                            .collect(),
                    ),
                    ItemKind::Symlink | ItemKind::Other => {}
                }
                continue;
            };
            let rel = join(prefix, &name);
            let spellings = folds.get(&name_fold(&name)).copied().unwrap_or(1);
            match verdict(dir, prefix, &name, kind, spellings, excludes, tree)? {
                Verdict::Take => {}
                Verdict::Skip => {
                    self.skip(dir, &rel, &item);
                    continue;
                }
                Verdict::Named(problem) => {
                    self.problems.push(WriteBackProblemVm::new(&rel, problem));
                    self.skip(dir, &rel, &item);
                    continue;
                }
            }
            if kind == ItemKind::Dir {
                below.push((item.name, item.dev, item.ino, rel));
            } else if let Some(sample) = item.sample {
                self.files.push(DiskFile {
                    abs: dir.path().join(&item.name),
                    rel,
                    dev: item.dev,
                    sample,
                });
            } else {
                self.skip(dir, &rel, &item);
            }
        }
        Ok(below)
    }

    /// The folder at `rel` did not let keeper look inside: what it holds nobody knows, and the
    /// card names it. One that went or changed during the walk is only looked for again.
    fn shut(&mut self, rel: &str, error: &std::io::Error) {
        use std::io::ErrorKind::{NotFound, Other};
        self.incomplete = true;
        if !self.unlisted.iter().any(|known| known == rel) {
            self.unlisted.push(rel.to_owned());
        }
        if !matches!(error.kind(), NotFound | Other) {
            if rel.is_empty() {
                self.root_unlisted = true;
            } else if !self
                .problems
                .iter()
                .any(|line| line.path == rel && line.problem == WriteBackProblem::Unlistable)
            {
                self.problems
                    .push(WriteBackProblemVm::new(rel, WriteBackProblem::Unlistable));
            }
            if !self.shut_folders.iter().any(|(path, _)| path == rel) {
                self.shut_folders.push((rel.to_owned(), error.to_string()));
            }
        }
    }

    /// Read the folders under a name that is not text: only their files'
    /// identities count.
    fn read_hidden(&mut self, hidden: Vec<Vec<std::ffi::OsString>>) {
        for names in hidden {
            let Ok(start) = self.open_at(names.iter().map(std::ffi::OsString::as_os_str)) else {
                self.incomplete = true;
                continue;
            };
            let mut descent = Descent::new(start);
            loop {
                if let Some(dir) = descent.current() {
                    match dir.items() {
                        Ok((items, partial)) => {
                            self.incomplete |= partial;
                            for item in items {
                                match item.kind {
                                    ItemKind::File => self.skipped_files.extend(
                                        item.sample.map(|sample| Identity::of(item.dev, &sample)),
                                    ),
                                    ItemKind::Dir => {
                                        descent.queue(item.name, item.dev, item.ino, ());
                                    }
                                    ItemKind::Symlink | ItemKind::Other => {}
                                }
                            }
                        }
                        Err(_) => self.incomplete = true,
                    }
                }
                match descent.next() {
                    None => break,
                    Some((_, (), Ok(()))) => {}
                    Some((_, (), Err(_))) => self.incomplete = true,
                }
            }
        }
    }

    /// Add to `held` each of the `wanted` identities found among the files
    /// below this drive's skipped folders, noting in `found` where; stops
    /// once all are. A folder there this user may not list is not read:
    /// it goes to `blind`. `false` when any other folder there could not be
    /// read, so absence proves nothing.
    fn held_below_skipped(
        &self,
        drive: &str,
        wanted: &HashSet<Identity>,
        held: &mut HashSet<Identity>,
        found: &mut HashMap<Identity, (String, String)>,
        blind: &mut Vec<Blind>,
    ) -> bool {
        let all = |held: &HashSet<Identity>| wanted.iter().all(|id| held.contains(id));
        for top in &self.skipped_dir_rels {
            if all(held) {
                return true;
            }
            if self.blind.iter().any(|known| known.rel == *top) {
                continue;
            }
            let Ok(start) = self.open_dir(top) else {
                return false;
            };
            let mut descent = Descent::new(start);
            let mut at = Some(top.clone());
            loop {
                let Some(dir) = descent.current() else {
                    return false;
                };
                let Ok((items, false)) = dir.items() else {
                    return false;
                };
                let mut below = Vec::new();
                for item in items {
                    let path = at
                        .as_deref()
                        .zip(item.name.to_str())
                        .map(|(at, name)| join(at, name));
                    match item.kind {
                        ItemKind::File => {
                            let id = item.sample.map(|sample| Identity::of(item.dev, &sample));
                            if let Some(id) = id.filter(|id| wanted.contains(id)) {
                                held.insert(id);
                                if let Some(path) = path {
                                    found.insert(id, (drive.to_owned(), path));
                                }
                            }
                        }
                        ItemKind::Dir if dir.listing_denied(&item.name) => {
                            let Ok(Some(stamp)) = dir.stamp(&item.name) else {
                                return false;
                            };
                            blind.push(Blind {
                                rel: path.unwrap_or_else(|| top.clone()),
                                stamp,
                            });
                        }
                        ItemKind::Dir => below.push((item.name, item.dev, item.ino, path)),
                        ItemKind::Symlink | ItemKind::Other => {}
                    }
                }
                for (name, dev, ino, path) in below {
                    descent.queue(name, dev, ino, path);
                }
                if all(held) {
                    return true;
                }
                match descent.next() {
                    None => break,
                    Some((_, path, Ok(()))) => at = path,
                    Some((_, _, Err(_))) => return false,
                }
            }
        }
        true
    }
}

/// What a walk leaves where it is by name: the built-in excludes, compiled
/// once per drive, and what stays on this device ([`DeviceOnly`]).
pub(crate) struct Excludes {
    set: ExcludeSet,
    device_only: DeviceOnly,
}

impl Excludes {
    fn new(set: ExcludeSet) -> Self {
        Self {
            set,
            device_only: DeviceOnly::of(&DriveRoles::default(), &[]),
        }
    }

    /// What stays on this device read again ([`Files::device_only`]); with no
    /// sessions folder no session has scratch.
    fn sessions_of(&mut self, device_only: DeviceOnly) {
        self.device_only = device_only;
    }

    /// [`DeviceOnly::holds`] of `rel` (a folder when `is_dir`).
    fn is_scratch(&self, rel: &str, is_dir: bool) -> bool {
        self.device_only.holds(rel, is_dir)
    }

    /// Whether a walk leaves `rel` alone by its name.
    fn skips(&self, rel: &str, is_dir: bool) -> bool {
        let path = Path::new(rel);
        if is_dir && self.set.is_excluded_directory(path) {
            return true;
        }
        self.set.is_excluded(path) || self.is_scratch(rel, is_dir)
    }
}

/// Whether a path of a drive stays on this device: a session's `workspace/`
/// under the drive's sessions folder (CO/AD-12, E01-REQ-21), or the drive's
/// own `temp` ([`in_temp`]). keeper sends nothing there, and what is changed
/// or missing there changes no row there. A file moved there from elsewhere
/// keeps the row it had only while it is still that file by identity: once it
/// is saved again, its old place reads as deleted, as with any skipped folder.
/// Write-back, the server folder and the Files pane's mark all ask this one,
/// so they cannot drift apart.
///
/// The workspace is asked of [`WriteScope::session_workspace_lock`], the
/// fence keeper's writes and the session tree already read, never a copy of
/// its layout here. It is asked for the sessions folders the drive had before
/// as well: what a workspace still holds there is no less a machine's own
/// because the role is another folder's now (D-100).
pub(crate) struct DeviceOnly {
    /// The drive's sessions folder and those before it, each as a scope that
    /// knows nothing else.
    sessions: Vec<WriteScope<'static>>,
    /// Their paths.
    zones: Vec<String>,
}

impl DeviceOnly {
    /// Of a drive with `roles`, whose sessions folder was each of `before`. A
    /// drive the person took the role from has no sessions, and no folder of
    /// before counts.
    pub(crate) fn of(roles: &DriveRoles, before: &[String]) -> Self {
        let zones: Vec<String> = match roles.get(SESSIONS) {
            Some(zone) => std::iter::once(zone.to_owned())
                .chain(before.iter().cloned())
                .collect(),
            None => Vec::new(),
        };
        let sessions = zones
            .iter()
            .map(|zone| WriteScope::new("", None).with_sessions(Some(zone)))
            .collect();
        Self { sessions, zones }
    }

    /// Whether the folder `rel` may hold what stays on this device, or lie in
    /// it: only such a one is ever looked through.
    pub(crate) fn may_be_in(&self, rel: &str) -> bool {
        let key = fold_path(rel);
        in_temp(rel, true)
            || self.zones.iter().any(|zone| {
                let zone = fold_path(zone);
                zone.is_empty() || under(&key, &zone) || under(&zone, &key)
            })
    }

    /// Whether `rel` (a folder when `is_dir`) stays on this device: such a
    /// folder itself, or anything below it.
    pub(crate) fn holds(&self, rel: &str, is_dir: bool) -> bool {
        in_temp(rel, is_dir)
            || self
                .sessions
                .iter()
                .any(|scope| scope.session_workspace_lock(rel, is_dir))
    }
}

/// Whether `rel` (a folder when `is_dir`) is the folder `temp` at a drive's
/// root, or anything below it. Compared under the fold: `Temp` is the same
/// folder on a Mac. A `temp` deeper down and a file named `temp` are ordinary.
pub(crate) fn in_temp(rel: &str, is_dir: bool) -> bool {
    let (top, inside) = rel
        .split_once('/')
        .map_or((rel, false), |(top, _)| (top, true));
    (inside || is_dir) && name_fold(top) == "temp"
}

/// What a walk does with one item it listed under a name that is text.
enum Verdict {
    /// Walked: a file it judges, or a folder it lists.
    Take,
    /// Left where it is, unread and never read as gone.
    Skip,
    /// Left where it is, with this line on the card.
    Named(WriteBackProblem),
}

/// The walk's one rule for the item `name` of `kind` listed in the folder `dir` at
/// `prefix`, where `spellings` names of that folder fold to `name`. Whatever
/// acts on a path by what a walk would find there asks it too (119.3's local
/// delete), so nothing is done below a place the walk leaves alone.
fn verdict(
    dir: &DirHandle,
    prefix: &str,
    name: &str,
    kind: ItemKind,
    spellings: usize,
    excludes: &Excludes,
    tree: &LiveTree<'_>,
) -> Result<Verdict, FilesError> {
    if prefix.is_empty() && crate::folder::is_marker_dir(name) {
        return Ok(Verdict::Skip);
    }
    // Never followed, and never read as gone: a folder moved elsewhere and
    // linked back still holds what it held.
    if kind == ItemKind::Symlink || kind == ItemKind::Other {
        return Ok(Verdict::Skip);
    }
    let rel = join(prefix, name);
    if excludes.skips(&rel, kind == ItemKind::Dir)
        || (kind == ItemKind::Dir && dir.is_lost_and_found(OsStr::new(name)))
    {
        return Ok(Verdict::Skip);
    }
    // The spelling the manifest already names keeps its place; every other
    // one must be renamed.
    if spellings > 1 && !tree.at(&rel)?.is_some_and(|entry| entry.name == name) {
        return Ok(Verdict::Named(WriteBackProblem::CaseCollision));
    }
    if keeper_files_api::names::admit_name(name).is_err() {
        return Ok(Verdict::Named(WriteBackProblem::NameRefused));
    }
    Ok(Verdict::Take)
}

/// What a walk of one drive's folder would take, read once per
/// `follow_remote` for its local deletes (119.3): the excludes, the live
/// tree, and each folder's listing the first time a delete asks about it —
/// a folder of N files deleted elsewhere is listed once, not N times.
struct Rules<'f> {
    excludes: Excludes,
    tree: LiveTree<'f>,
    /// By the folder's path and its device and inode.
    listings: HashMap<(String, (u64, u64)), Listing>,
    /// How many folders were listed.
    listed: usize,
}

/// One folder's listing: each name's kind, and how many names fold alike.
struct Listing {
    kinds: HashMap<std::ffi::OsString, ItemKind>,
    spellings: HashMap<String, usize>,
}

impl Rules<'_> {
    /// Whether a walk listing `dir` (the folder at `prefix`) would take
    /// `name` as a `kind`: listed there as one, under [`verdict`]'s rule.
    fn takes(
        &mut self,
        dir: &DirHandle,
        prefix: &str,
        name: &str,
        kind: ItemKind,
    ) -> Result<bool, FilesError> {
        let Ok(id) = dir.id() else {
            return Ok(false);
        };
        let listing = match self.listings.entry((prefix.to_owned(), id)) {
            std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => {
                let Ok((items, _)) = dir.items() else {
                    return Ok(false);
                };
                self.listed += 1;
                let mut listing = Listing {
                    kinds: HashMap::with_capacity(items.len()),
                    spellings: HashMap::new(),
                };
                for item in items {
                    if let Some(text) = item.name.to_str() {
                        *listing.spellings.entry(name_fold(text)).or_default() += 1;
                    }
                    listing.kinds.insert(item.name, item.kind);
                }
                slot.insert(listing)
            }
        };
        if listing.kinds.get(OsStr::new(name)) != Some(&kind) {
            return Ok(false);
        }
        let spellings = listing
            .spellings
            .get(&name_fold(name))
            .copied()
            .unwrap_or_default();
        Ok(matches!(
            verdict(
                dir,
                prefix,
                name,
                kind,
                spellings,
                &self.excludes,
                &self.tree
            )?,
            Verdict::Take
        ))
    }
}

/// Walk `folder` — the handle its binding was proven through — never by its
/// path: every listing below it is relative to the directory it came from,
/// and at most [`crate::folder::HANDLE_BUDGET`] of them are open at once.
/// A question about the drive that fails ends it.
fn walk(folder: DirHandle, excludes: &Excludes, tree: &LiveTree<'_>) -> Result<Disk, FilesError> {
    // Without a second handle no file below a skipped item can be told by
    // identity, and without the folder's device no file at all: nothing
    // may then be read as gone.
    let root = folder.try_clone().ok();
    let dev = folder.id().ok().map(|(dev, _)| dev);
    let mut disk = Disk {
        incomplete: root.is_none() || dev.is_none(),
        root,
        dev: dev.unwrap_or_default(),
        ..Disk::default()
    };
    let mut hidden = Vec::new();
    let mut descent = Descent::new(folder);
    let mut prefix = String::new();
    loop {
        if let Some(dir) = descent.current() {
            for (name, dev, ino, rel) in disk.visit(dir, &prefix, excludes, tree, &mut hidden)? {
                descent.queue(name, dev, ino, (rel, dev, ino));
            }
        }
        let entered = loop {
            match descent.next() {
                None => break None,
                Some((_, entered, Ok(()))) => break Some(entered),
                Some((_, (rel, _, _), Err(error))) => disk.shut(&rel, &error),
            }
        };
        let Some((rel, dev, ino)) = entered else {
            break;
        };
        disk.devs.insert(fold_path(&rel), dev);
        disk.dir_ids.insert(fold_path(&rel), (dev, ino));
        disk.dirs.push(rel.clone());
        prefix = rel;
    }
    disk.read_hidden(hidden);
    disk.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    disk.dirs.sort();
    disk.file_index = disk
        .files
        .iter()
        .enumerate()
        .map(|(i, file)| (fold_path(&file.rel), i))
        .collect();
    disk.dir_index = disk.dirs.iter().map(|rel| fold_path(rel)).collect();
    Ok(disk)
}

/// What lies where no walk looks, for the files this device had that no
/// walk found.
struct Skipped {
    /// Still on disk: under a skipped name, or below a skipped folder, in
    /// any bound folder. A file renamed or moved there is not the person's
    /// delete.
    kept: HashSet<Identity>,
    /// The folders in skipped places this user may not list, with the
    /// index of the scan each lies in.
    blind: Vec<(usize, Blind)>,
    /// How many drives' skipped folders were read.
    #[cfg_attr(not(test), allow(dead_code))]
    reads: usize,
}

/// Which of the `wanted` identities are still on disk where a walk does
/// not look. A file found there last pass is looked at first, where it
/// was (`found`); the folders below the skipped ones are read only for
/// what is not found otherwise. `None` when one of them could not be read
/// for any reason but this user being refused it: then nothing is known
/// gone this pass.
fn held_where_skipped(
    scans: &[Scan<'_>],
    wanted: &HashSet<Identity>,
    found: &mut HashMap<Identity, (String, String)>,
) -> Option<Skipped> {
    let mut kept: HashSet<Identity> = HashSet::new();
    for id in wanted {
        if scans
            .iter()
            .any(|scan| scan.disk.skipped_files.contains(id))
        {
            kept.insert(*id);
            continue;
        }
        let still = found.get(id).is_some_and(|(drive, rel)| {
            scans
                .iter()
                .find(|scan| scan.drive == *drive)
                .and_then(|scan| scan.disk.skipped_file(rel))
                .is_some_and(|(dev, sample)| Identity::of(dev, &sample) == *id)
        });
        if still {
            kept.insert(*id);
        }
    }
    found.retain(|id, _| kept.contains(id));
    let mut blind: Vec<(usize, Blind)> = scans
        .iter()
        .enumerate()
        .flat_map(|(index, scan)| scan.disk.blind.iter().map(move |b| (index, b.clone())))
        .collect();
    let mut reads = 0;
    for (index, scan) in scans.iter().enumerate() {
        if wanted.iter().all(|id| kept.contains(id)) {
            break;
        }
        reads += 1;
        let mut below = Vec::new();
        if !scan
            .disk
            .held_below_skipped(&scan.drive, wanted, &mut kept, found, &mut below)
        {
            return None;
        }
        blind.extend(below.into_iter().map(|b| (index, b)));
    }
    Some(Skipped { kept, blind, reads })
}

/// The tier-4 read: the content id of exactly the bytes read, or `None`
/// when the file moved during the read or could not be read.
pub(crate) fn content_of(abs: &Path, sample: &FileSample) -> Option<String> {
    let (hex, _) = verify_while_reading(abs).ok()?;
    let after = FileSample::of(abs).ok()??;
    (after == *sample).then(|| format!("sha256:{hex}"))
}

/// A file this device had (its `seen` row) and the disk no longer holds.
pub(crate) struct Vanished {
    entry: Entry,
    pub(crate) seen: Seen,
}

/// One drive's comparison of disk and manifest, before anything is sent.
pub(crate) struct Scan<'f> {
    pub(crate) drive: String,
    folder: PathBuf,
    pub(crate) tree: LiveTree<'f>,
    /// The conflict copies live in the drive before the walk.
    copies: Vec<String>,
    pub(crate) disk: Disk,
    pub(crate) vanished: Vec<Vanished>,
    /// Entries the drive has deleted whose files are not here either: their rows
    /// would make a deletion of the next life one of them gets there.
    over: Vec<String>,
    /// New files (no live entry at the path), by index into `disk.files`.
    pub(crate) new_files: Vec<usize>,
    /// Files at a place a put from here waits for.
    pub(crate) awaited: Vec<usize>,
    /// Changed files of live entries.
    pub(crate) changed: Vec<(usize, Entry)>,
    /// New directories (no live entry at the path).
    pub(crate) new_dirs: Vec<String>,
    /// What a stop of the system left open here ([`crate::after_stop`]).
    pub(crate) held: HeldHere,
    /// The generation the folder was bound at when it was walked: what this
    /// scan records, and what must still hold before anything it found
    /// missing is removed or moved.
    pub(crate) generation: String,
    /// Card warning when the folder sits on a disk keeper could not mark.
    pub(crate) unmarkable_warning: Option<String>,
    pub(crate) report: DriveWriteBack,
}

impl Scan<'_> {
    /// A folder the drive does not have is not made for what is held in it alone, nor for a
    /// file of `rows` that only waits there for its place.
    fn make_no_bare_folders(&mut self, rows: &[Seen]) {
        let files = &self.disk.files;
        let waits = |file: &DiskFile| {
            let of = |row: &Seen| row.path == file.rel && identity_of(row, &file.sample);
            rows.iter().any(of)
        };
        let new = self.new_files.iter().map(|index| &files[*index]);
        let (waiting, goes): (Vec<_>, Vec<_>) = new.partition(|file| waits(file));
        let place = |file: &DiskFile| fold_path(&file.rel);
        let goes: Vec<String> = goes.into_iter().map(place).collect();
        let mut stays: HashSet<String> = waiting.into_iter().map(place).collect();
        stays.extend(self.held.closed.iter().cloned());
        self.new_dirs.retain(|rel| {
            let place = fold_path(rel);
            let below = |found: &String| under(found, &place);
            goes.iter().any(below) || !stays.iter().any(below)
        });
    }

    /// The conflict copies live in the drive as the pass found it, less
    /// those it deleted.
    fn conflict_copies(&self) -> Vec<String> {
        let deleted: HashSet<String> = self.report.deleted.iter().map(|p| fold_path(p)).collect();
        let copies = self.copies.iter();
        copies
            .filter(|path| !deleted.contains(&fold_path(path)))
            .cloned()
            .collect()
    }
}

/// What a pass knows of a drive before it looks at the disk.
struct Before<'f> {
    tree: LiveTree<'f>,
    /// The conflict copies live in the drive.
    copies: Vec<String>,
    /// The files this device had, by their entries.
    had: HashMap<String, Seen>,
}

/// The conflict copies live in `tree`, by path: files whose name carries the
/// copy marker (`keeper_paths::conflict::originals_of`, the readers' one shape).
fn conflict_copies_in(tree: &LiveTree<'_>) -> Result<Vec<String>, FilesError> {
    let mut copies = Vec::new();
    for (path, entry) in tree.files(Named::Holding(keeper_paths::conflict::MARK))? {
        if !keeper_paths::conflict::originals_of(&path).is_empty()
            && tree.at(&path)?.is_some_and(|at| at.id == entry.id)
        {
            copies.push(path.to_string());
        }
    }
    copies.sort();
    Ok(copies)
}

/// A put the pass will make.
pub(crate) struct PutItem {
    pub(crate) drive: String,
    /// The generation of the folder the file was read from.
    pub(crate) generation: String,
    pub(crate) rel: String,
    pub(crate) abs: PathBuf,
    pub(crate) sample: FileSample,
    /// The live entry of a changed file; `None` for a new one.
    pub(crate) entry: Option<Entry>,
    /// Beside the file of `entry`, not over it: a person chose the drive's version.
    pub(crate) as_copy: bool,
    /// What the file held at `sample`, where that was read already: a changed file's
    /// always, for what a program writes into a large file is not read twice.
    pub(crate) content_id: Option<String>,
}

/// What became of one file in a pass.
pub(crate) enum Went {
    /// The server took it.
    Accepted,
    /// It did not go. Nothing is deleted in a pass that could not send what it found.
    Not,
    /// The drive's file list became unavailable or partial before or during the put.
    ListUnavailable,
    /// It waits for its turn behind another version of itself, for as long as that one
    /// is stuck: it holds back nothing else. With what it holds, where that is known.
    Waits(Option<String>),
}

fn list_warning(state: FileListState) -> &'static str {
    match state {
        FileListState::Arriving => LIST_ARRIVING_SENTENCE,
        FileListState::Unavailable | FileListState::Whole => LIST_UNAVAILABLE_SENTENCE,
    }
}

/// What a sent change came to.
pub(crate) enum ChangeSent {
    Accepted,
    /// Not sent: the drive's files here are looked at first.
    Looking(FilesError),
    Waiting,
    Failed(String),
}

/// A bound folder's volume this pass.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Volume {
    /// The folder is on keeper's own volume, or on one bound to it whose
    /// marker is here.
    Here,
    /// On another volume keeper could not mark, or whose marker it cannot
    /// read: nothing follows from absence there — no delete, no move.
    Unproven { root: PathBuf, reason: String },
}

/// Hooks this crate's tests reach a pass through (never in a build): the
/// mount root a folder's volume is detected at, and moments between the
/// binding's proof, the walk and a destructive batch.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Seam {
    /// The mount root `volume::detect_mount_root` would answer for a folder.
    pub(crate) mount_root: Option<PathBuf>,
    /// Runs while keeper ends, before the disks are flushed.
    pub(crate) ending: Option<Hook>,
    /// Runs in the look after a stop, once each file is found and before one is read.
    pub(crate) found: Option<Hook>,
    /// Runs right before `note_looks` commits the batch of a look after a stop.
    pub(crate) before_note_looks: Option<Hook>,
    /// Runs right before `hold_strays` commits `finish_walk` after a stop.
    pub(crate) before_finish_walk: Option<Hook>,
    /// Runs in pull-only `keep` right after verifying pre-stop `unsure` rows, before `follow_drive`.
    pub(crate) after_keep_unsure: Option<Hook>,
    /// Runs in `remove_as_seen`'s `CrossesDevices` branch right after hashing and before unlink.
    pub(crate) before_exdev_unlink: Option<Hook>,
    /// Runs while a file that is taken away has no name of its own.
    pub(crate) aside: Option<Hook>,
    /// Runs after a folder's binding is proven, before it is walked.
    pub(crate) after_check: Option<Hook>,
    /// Runs after a folder was walked, before what was found is compared.
    pub(crate) after_walk: Option<Hook>,
    /// Runs after the scans, before the first batch is sent.
    pub(crate) before_send: Option<Hook>,
    /// Runs before each `put_one` upload in write-back.
    pub(crate) before_put: Option<Hook>,
    /// Runs before each `deletes` batch in write-back.
    pub(crate) before_delete: Option<Hook>,
    /// Runs before a file steps aside for another, and after it did, before
    /// that is recorded (D-100).
    pub(crate) before_aside: Option<Hook>,
    pub(crate) after_aside: Option<Hook>,
    /// Runs after a fetch read its folder's binding, before it writes.
    pub(crate) fetch_bound: Option<Hook>,
    /// Runs after a conflict's file was read and found unchanged, before
    /// its bytes move to the copy's name (119.3).
    pub(crate) place_read: Option<Hook>,
    /// Runs after a conflict's bytes reached the copy's name, before the
    /// path is left to the server's revision (119.3).
    pub(crate) place_moved: Option<Hook>,
    /// Runs after a file deleted elsewhere was moved into keeper's own
    /// folder, before it is judged there (119.3).
    pub(crate) delete_moved: Option<Hook>,
    /// A crash right after a file deleted elsewhere moved into keeper's own
    /// folder: nothing more of that delete runs (119.3).
    pub(crate) crash_after_move: std::sync::atomic::AtomicBool,
    /// How many folders the local deletes listed.
    pub(crate) listed: std::sync::atomic::AtomicUsize,
    /// How many drives' skipped folders the passes read.
    pub(crate) reads: std::sync::atomic::AtomicUsize,
    /// Runs after a server folder's pass decided to take a file out, before
    /// it is taken (119.6).
    pub(crate) keep_decided: Option<Hook>,
    /// Runs right after a fetched file is published at its path, before its
    /// row and record are written (119.6).
    pub(crate) published: Option<Hook>,
    /// Runs right after the open-file probe of a labelled file moved into
    /// `left-out`, before it is judged again (119.6).
    pub(crate) left_out_probed: Option<Hook>,
}

#[cfg(test)]
pub(crate) type Hook = Box<dyn Fn(&Files) + Send + Sync>;

#[derive(Default)]
struct Waiting {
    creates: HashSet<(String, String)>,
    /// The entry of each create that was refused for good, by its place: it
    /// waits there for its own bytes alone, and gives way to newer ones.
    refused: HashMap<(String, String), String>,
    replaces: HashMap<String, String>,
}

/// What to record once an operation is accepted.
enum After {
    Created {
        scan: usize,
        rel: String,
    },
    CreatedFile {
        scan: usize,
        rel: String,
        entry_id: String,
        content_id: String,
        sample: FileSample,
    },
    MovedDir {
        source: usize,
        from: String,
        target: usize,
        to: String,
    },
    MovedFile {
        source: usize,
        target: usize,
        rel: String,
        seen: Seen,
    },
}

impl After {
    fn place(&self) -> (usize, &str) {
        match self {
            Self::Created { scan, rel } | Self::CreatedFile { scan, rel, .. } => (*scan, rel),
            Self::MovedDir { target, to, .. } => (*target, to),
            Self::MovedFile { target, rel, .. } => (*target, rel),
        }
    }

    /// The scans whose walks the operation follows from.
    fn scans(&self) -> Vec<usize> {
        match self {
            Self::Created { scan, .. } | Self::CreatedFile { scan, .. } => vec![*scan],
            Self::MovedDir { source, target, .. } | Self::MovedFile { source, target, .. } => {
                vec![*source, *target]
            }
        }
    }
}

struct Planned {
    op: WireOp,
    charge: usize,
    after: After,
}

#[derive(Default)]
struct Plan {
    ops: Vec<Planned>,
    /// Ids given to folders created in this change: (scan, folded path).
    new_ids: HashMap<(usize, String), String>,
    /// New folders a move took: (scan, folded path).
    claimed_dirs: HashSet<(usize, String)>,
    /// Vanished folders moved whole with their row: (scan, folded path).
    moved_sources: HashSet<(usize, String)>,
}

impl Plan {
    /// The id of folder `rel` of scan `index`: the manifest's, or one created
    /// earlier in this change.
    fn parent_id(
        &self,
        index: usize,
        scan: &Scan<'_>,
        rel: &str,
    ) -> Result<Option<String>, FilesError> {
        if let Some(entry) = scan.tree.at(rel)? {
            return Ok((entry.kind == Kind::Dir).then(|| entry.id.clone()));
        }
        Ok(self.new_ids.get(&(index, fold_path(rel))).cloned())
    }
}

pub(crate) fn dir_create(id: &str, parent_id: &str, name: &str) -> WireOp {
    WireOp::Create {
        id: id.to_owned(),
        kind: Kind::Dir,
        parent_id: Some(parent_id.to_owned()),
        name: name.to_owned(),
        content_id: None,
        size: None,
        mtime_ms: None,
        mode: None,
        git_mode: None,
        provenance: None,
    }
}

fn delete_op(entry: &Entry) -> WireOp {
    WireOp::Delete {
        id: entry.id.clone(),
        expected_revision: entry.revision.clone(),
        provenance: None,
    }
}

/// Remove the empty folders `folders` below `root`, deepest first, each
/// through the handle of the folder above it and never through a link; the
/// first one that is not empty (or not reached) stops the climb, and `root`
/// itself stays.
pub(crate) fn prune(root: &DirHandle, folders: &[&str]) {
    for depth in (1..=folders.len()).rev() {
        let (Some(above), Some(name)) = (folders.get(..depth - 1), folders.get(depth - 1)) else {
            return;
        };
        let Ok(parent) = root.descend(above.iter().copied(), false) else {
            return;
        };
        if parent.remove_dir(OsStr::new(name)).is_err() {
            return;
        }
    }
}

/// How many of `folders`, one below the other, the drive no longer holds live,
/// counted from the deepest: those a delete below them may take with it.
fn not_live_from_below(folders: &[&str], tree: &LiveTree<'_>) -> Result<usize, FilesError> {
    let mut count = 0;
    for depth in (1..=folders.len()).rev() {
        let above = folders.get(..depth).unwrap_or_default();
        if tree.at(&above.join("/"))?.is_some() {
            break;
        }
        count += 1;
    }
    Ok(count)
}

/// Remove the folders a local delete emptied, deepest first, each through
/// the handle of the folder above it (`chain[i]` is the folder at
/// `folders[..i]`): only an empty one the drive no longer holds live, `most` of
/// them ([`not_live_from_below`]; a folder still on the drive stays, or its
/// absence would read as the person's delete), never the bound folder itself,
/// and only as high as a handle is still open. A folder holding only the system's own files
/// ([`os_metadata`]) is empty: they go with it. A folder holding anything
/// else — keeper's own folder of a drive bound inside, an excluded name, a
/// file saved meanwhile — stays and stops the climb.
fn prune_emptied(chain: &[Option<DirHandle>], folders: &[&str], most: usize) {
    for depth in (1..chain.len()).rev().take(most) {
        let (Some(Some(parent)), Some(above)) = (chain.get(depth - 1), folders.get(..depth)) else {
            return;
        };
        let Some(name) = above.last() else {
            return;
        };
        let name = OsStr::new(name);
        if parent.remove_dir(name).is_err()
            && !(clear_os_metadata(parent, name) && parent.remove_dir(name).is_ok())
        {
            return;
        }
    }
}

/// The first bytes of Finder's `.DS_Store`: a version of 1, then `Bud1`.
const DS_STORE_MAGIC: &[u8] = b"\x00\x00\x00\x01Bud1";
/// The first bytes of an AppleDouble file (RFC 1740): `0x00051607`.
const APPLEDOUBLE_MAGIC: &[u8] = b"\x00\x05\x16\x07";

/// Whether `item` of the folder `dir` is the system's own, by what it
/// holds and not by its name alone: a `.DS_Store` that begins as Finder's
/// does, an AppleDouble `._name` that begins with its format's magic, or an
/// empty `Icon\r` (a folder icon keeps its bytes in an extended attribute).
/// Anything else under those names is a person's file.
fn is_os_metadata(dir: &DirHandle, item: &Item) -> bool {
    if item.kind != ItemKind::File {
        return false;
    }
    let name = item.name.as_encoded_bytes();
    if name == b"Icon\r" {
        return item.sample.is_some_and(|sample| sample.size == 0);
    }
    let magic = if name == b".DS_Store" {
        DS_STORE_MAGIC
    } else if name.len() > 2 && name.starts_with(b"._") {
        APPLEDOUBLE_MAGIC
    } else {
        return false;
    };
    dir.read_small(&item.name, magic.len() as u64)
        .is_ok_and(|head| head == magic)
}

/// When every item of the folder `dir`'s listing `items` is the system's
/// own ([`is_os_metadata`], a fixed and closed list), their names. Nothing
/// else is the system's: no excluded name (`node_modules`, `.git`,
/// `draft~`, `*.part`) is.
fn os_metadata<'a>(dir: &DirHandle, items: &'a [Item]) -> Option<Vec<&'a OsStr>> {
    items
        .iter()
        .map(|item| is_os_metadata(dir, item).then_some(item.name.as_os_str()))
        .collect()
}

/// Remove the system's own files ([`os_metadata`]) from the folder `name`
/// in `parent`, reached through `parent`'s handle and never through a link;
/// `true` when it held only them and they are gone.
fn clear_os_metadata(parent: &DirHandle, name: &OsStr) -> bool {
    let Ok(dir) = parent.child(name) else {
        return false;
    };
    let Ok((items, false)) = dir.items() else {
        return false;
    };
    let Some(own) = os_metadata(&dir, &items) else {
        return false;
    };
    !own.is_empty()
        && own.into_iter().all(|name| match dir.remove_file(name) {
            Ok(()) => true,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        })
}

/// What a folder the drive held and deleted still holds here, when it is
/// nothing write-back would send.
#[derive(Default, Clone, Copy)]
struct Leftover {
    /// A file deleted elsewhere and untouched here is below it: it is
    /// what that delete left.
    gone: bool,
    /// Something the walk does not send and that is not the system's own
    /// (an excluded name, a link, a refused name) is below it.
    kept: bool,
}

/// [`Leftover`] of the folder `dir` (at `rel`): `None` when it holds
/// anything write-back would send — a file the walk takes that is not a
/// file deleted elsewhere and untouched here (`gone`, by folded path), or a
/// folder the walk takes that is neither one the drive deleted (its device
/// and inode in `held`) nor holds such a file: the person's — or cannot be
/// read whole, or lies deeper than the handle budget.
fn leftover(
    dir: &DirHandle,
    rel: &str,
    gone: &HashMap<String, Seen>,
    held: &HashSet<FolderId>,
    excludes: &Excludes,
    tree: &LiveTree<'_>,
    depth: usize,
) -> Result<Option<Leftover>, FilesError> {
    if depth >= crate::folder::HANDLE_BUDGET {
        return Ok(None);
    }
    let Ok((items, false)) = dir.items() else {
        return Ok(None);
    };
    let mut folds: HashMap<String, usize> = HashMap::new();
    for item in &items {
        if let Some(name) = item.name.to_str() {
            *folds.entry(name_fold(name)).or_default() += 1;
        }
    }
    let mut found = Leftover::default();
    for item in &items {
        let Some(name) = item.name.to_str() else {
            // A name that is not text is never sent.
            found.kept = true;
            continue;
        };
        let spellings = folds.get(&name_fold(name)).copied().unwrap_or(1);
        let at = join(rel, name);
        // The system's own files are nothing, whatever the walk makes of
        // their names (`Icon\r` is one it takes).
        if is_os_metadata(dir, item) {
            continue;
        }
        match verdict(dir, rel, name, item.kind, spellings, excludes, tree)? {
            Verdict::Take => match item.kind {
                ItemKind::Dir => {
                    let Ok(child) = dir.child(&item.name) else {
                        return Ok(None);
                    };
                    let id = child.id().ok().filter(|id| *id != (0, 0));
                    let Some(below) = leftover(&child, &at, gone, held, excludes, tree, depth + 1)?
                    else {
                        return Ok(None);
                    };
                    if !below.gone && !id.is_some_and(|id| held.contains(&id)) {
                        return Ok(None);
                    }
                    found.gone |= below.gone;
                    found.kept |= below.kept;
                }
                ItemKind::File => {
                    let Some(sample) = item.sample.as_ref() else {
                        return Ok(None);
                    };
                    if !gone
                        .get(&fold_path(&at))
                        .is_some_and(|seen| identity_of(seen, sample))
                    {
                        return Ok(None);
                    }
                    found.gone = true;
                }
                ItemKind::Symlink | ItemKind::Other => found.kept = true,
            },
            Verdict::Skip | Verdict::Named(_) => found.kept = true,
        }
    }
    Ok(Some(found))
}

/// The name a file keeper set aside goes back under (as a conflict copy)
/// when where it was is not known.
const LOST_NAME: &str = "kept by keeper";

/// What a local delete writes down in keeper's own folder before it moves
/// a file there (`deleted.<id>.json` beside `deleted.<id>.tmp`): the file
/// as it was seen, and the drive and folder generation it was taken
/// under, so a crash before its judgement loses neither its bytes nor its
/// place.
#[derive(Serialize, serde::Deserialize)]
struct AsideNote {
    entry_id: String,
    drive: String,
    /// The folder generation the delete was taken under; a note of another
    /// generation (the folder was chosen again since) is never judged.
    #[serde(default)]
    generation: String,
    path: String,
    content_id: String,
    size: u64,
    /// Decimal: JSON numbers do not carry an `i128`.
    mtime_ns: String,
    inode: u64,
    /// When moving into `.keeper-sync` crossed devices (`EXDEV`), the hidden
    /// filename beside `path` (`.keeper.rm.<id>.tmp`) holding the isolated file
    /// on its own volume so crashes and failed put-backs recover cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_aside: Option<String>,
    /// Device id of the directory holding `local_aside`, so replay retains the
    /// journal while a nested volume is unmounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_dev: Option<u64>,
}

impl AsideNote {
    /// The most of a note read back.
    const LIMIT: u64 = 64 * 1024;

    fn of(seen: &Seen, generation: &str) -> Self {
        Self {
            entry_id: seen.entry_id.clone(),
            drive: seen.drive.clone(),
            generation: generation.to_owned(),
            path: seen.path.clone(),
            content_id: seen.content_id.clone(),
            size: seen.size,
            mtime_ns: seen.mtime_ns.to_string(),
            inode: seen.inode,
            local_aside: None,
            local_dev: None,
        }
    }

    /// The file as it was seen; an unreadable mtime matches no file.
    fn seen(self) -> Seen {
        Seen {
            entry_id: self.entry_id,
            drive: self.drive,
            path: self.path,
            content_id: self.content_id,
            size: self.size,
            mtime_ns: self.mtime_ns.parse().unwrap_or(i128::MIN),
            inode: self.inode,
        }
    }
}

/// `aside` in `sync` moved to `name` in `dir`, never over anything there:
/// a no-clobber rename, or where the volume has none, for a regular file an
/// atomic link or whole copy via `publish_if_absent` (after which `aside` goes),
/// and for a proven directory a directory-only rename onto a free path (never
/// for a symlink or unknown entry).
fn place_no_clobber(
    sync: &DirHandle,
    aside: &OsStr,
    dir: &DirHandle,
    name: &OsStr,
) -> std::io::Result<()> {
    match sync.rename_no_clobber(aside, dir, name) {
        Err(error) if crate::folder::no_clobber_unsupported(&error) => {
            if matches!(sync.file(aside), Ok(Some(_))) {
                sync.link_or_copy(aside, dir, name)?;
                if let Err(error) = sync.remove_file(aside) {
                    tracing::warn!(%error, "files: keeper's own copy of a file put back stayed");
                }
                return Ok(());
            }
            if matches!(sync.stamp(aside), Ok(Some(_))) {
                return sync.rename_dir_if_absent(aside, dir, name);
            }
            Err(error)
        }
        placed => placed,
    }
}

/// The drive card's warning from a walked scan: an unmarkable disk, an
/// unlistable drive root, or both.
fn scan_warning(unmarkable: Option<String>, root_unlisted: bool) -> Option<String> {
    let mut warnings = Vec::new();
    if let Some(warning) = unmarkable {
        warnings.push(warning);
    }
    if root_unlisted {
        warnings.push(UNLISTABLE_SENTENCE.to_owned());
    }
    (!warnings.is_empty()).then(|| warnings.join(" "))
}

impl Files {
    /// One write-back pass over every drive of the domain with a folder
    /// here (see the module docs). A path's failure is named on its drive's
    /// card; the rest of the folder goes on.
    pub fn write_back(&self, wb: &mut WriteBack) -> Result<WriteBackReport, FilesError> {
        self.guard_left()?;
        wb.drain();
        wb.stirred = false;
        // Nothing of these is sent before the look, which comes after the flush.
        let looked_at_first = self.local.unwalked()?;
        let flushed = match wb.only_looks {
            true => Ok(()),
            false => self.flush_for_sync(self.transfer.is_some()).map(|_| ()),
        };
        // Whatever holds up the queue: what a stop left waits for the look, and for nothing else.
        let in_the_way = !self.may_look_on()?;
        let looked = self.look_after_a_stop()?;
        wb.stirred = looked == Some(true);
        flushed?;
        let held = match wb.only_looks {
            true => Vec::new(),
            false => self.follow(None)?,
        };
        let now = self.now();
        let waiting = self.waiting_places()?;
        let mut scans: Vec<Scan<'_>> = Vec::new();
        let mut paused: Vec<(String, Unbound)> = Vec::new();
        // Drives whose files are still looked at after a stop: nothing is planned for them.
        let mut looked_at: Vec<(String, Option<String>)> = Vec::new();
        let mut held_list: Vec<(String, FileListState)> = Vec::new();
        let mut active_shut: BTreeMap<String, String> = BTreeMap::new();
        let mut active_unlistable: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut active_unmarkable: BTreeMap<String, (String, String)> = BTreeMap::new();
        // Every bound folder walked whole: only then does a pass learn
        // that nothing this device had is missing from a disk.
        let mut whole = true;
        let mut walked = Vec::new();
        // Every bound drive of the domain has its whole file list here:
        // while any bound drive awaits its list, a vanished file in another
        // drive may have moved into that drive, so no delete is sent.
        let mut all_drives_listed = true;
        for row in self.local.drives()? {
            let Some(folder) = row.folder.clone() else {
                continue;
            };
            if row.drive == DOMAIN_WIDE {
                continue;
            }
            let state = wb.state(&row.drive, &folder)?;
            // The sessions folder is read every pass: a role changed since
            // the last one counts from this one.
            state.excludes.sessions_of(self.device_only(&row.drive)?);
            let bound = match self.bound_folder(&row.drive, &folder)? {
                Ok(bound) => bound,
                Err(why) => {
                    if why == Unbound::Shut {
                        active_shut.insert(row.drive.clone(), folder.display().to_string());
                    }
                    paused.push((row.drive, why));
                    continue;
                }
            };
            let volume = self.volume_of(&row.drive, &folder)?;
            let unmarkable_warning = match &volume {
                Volume::Here => None,
                Volume::Unproven { root, reason } => {
                    active_unmarkable.insert(
                        row.drive.clone(),
                        (root.display().to_string(), reason.clone()),
                    );
                    Some(unmarkable_disk_warning(root))
                }
            };
            if matches!(volume, Volume::Unproven { .. }) && self.local.is_unwalked(&row.drive)?
                || !self.may_walk(&row.drive)?
            {
                if self.awaits_file_list(&row.drive)? {
                    all_drives_listed = false;
                }
                looked_at.push((row.drive, unmarkable_warning));
                continue;
            }
            // Judged by half a list, a folder is full of new files.
            let list_state = self.file_list_state(&row.drive)?;
            if list_state != FileListState::Whole {
                whole = false;
                all_drives_listed = false;
                held_list.push((row.drive, list_state));
                continue;
            }
            let tree = match self.live_tree(&row.drive) {
                Ok(tree) => tree,
                Err(FilesError::NotFound(_)) => {
                    whole = false;
                    all_drives_listed = false;
                    let list_state = self.file_list_state(&row.drive)?;
                    if list_state != FileListState::Whole {
                        if self.local.is_unwalked(&row.drive)? {
                            looked_at.push((row.drive, unmarkable_warning));
                        } else {
                            held_list.push((row.drive, list_state));
                        }
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            // The drive is read before the disk: where each file and each
            // folder this device had lies in it, whether or not the disk still
            // has them, and then every folder just before the walk lists it.
            let mut had: HashMap<String, Seen> = HashMap::new();
            for seen in self.local.seen_in(&row.drive)? {
                tree.path_of(&seen.entry_id)?;
                had.insert(seen.entry_id.clone(), seen);
            }
            if let Ok((dev, _)) = bound.dir.id() {
                for entry in self.local.folder_ids(&row.drive, dev)?.keys() {
                    tree.path_of(entry)?;
                }
            }
            let copies = conflict_copies_in(&tree)?;
            let before = Before { tree, copies, had };
            #[cfg(test)]
            if let Some(hook) = &self.seam.after_check {
                hook(self);
            }
            let disk = walk(bound.dir, &state.excludes, &before.tree)?;
            #[cfg(test)]
            if let Some(hook) = &self.seam.after_walk {
                hook(self);
            }
            walked.push((
                row.drive,
                folder,
                bound.generation,
                unmarkable_warning,
                before,
                disk,
            ));
        }
        // Drop any drive whose list stopped being whole during the walk before
        // `follow_renamed`, `scan` (`held_here`), or `hold_strays` touches it.
        let mut ready = Vec::with_capacity(walked.len());
        for item in walked {
            let list_state = self.file_list_state(&item.0)?;
            if list_state != FileListState::Whole {
                whole = false;
                all_drives_listed = false;
                if self.local.is_unwalked(&item.0)? {
                    looked_at.push((item.0, item.3));
                } else {
                    held_list.push((item.0, list_state));
                }
            } else {
                ready.push(item);
            }
        }
        let walked = ready;
        // Follow held files renamed across bound drives before any drive drops a vanished one.
        for (drive, _, _, _, _, disk) in &walked {
            self.follow_renamed(drive, disk)?;
        }
        let record_shut = |active: &mut BTreeMap<(String, String), String>,
                           drive: &str,
                           folder: &Path,
                           shut_folders: &[(String, String)]| {
            for (rel, error) in shut_folders {
                let where_ = if rel.is_empty() {
                    folder.display().to_string()
                } else {
                    rel.clone()
                };
                active.insert((drive.to_owned(), where_), error.clone());
            }
        };
        for (drive, folder, generation, unmarkable_warning, before, disk) in walked {
            let state = wb.state(&drive, &folder)?;
            let mut scan = self.scan(
                drive,
                folder,
                generation,
                before,
                disk,
                &waiting,
                &state.excludes,
            )?;
            scan.unmarkable_warning = unmarkable_warning;
            match self.hold_strays(&scan, &mut state.judged)? {
                Looked::Whole => {}
                looked => {
                    wb.stirred |= looked == Looked::Again;
                    if self.awaits_file_list(&scan.drive)? {
                        all_drives_listed = false;
                    }
                    record_shut(
                        &mut active_unlistable,
                        &scan.drive,
                        &scan.folder,
                        &scan.disk.shut_folders,
                    );
                    looked_at.push((
                        scan.drive,
                        scan_warning(scan.unmarkable_warning, scan.disk.root_unlisted),
                    ));
                    continue;
                }
            }
            if !scan.held.is_empty() {
                scan.make_no_bare_folders(&self.local.seen_in(&scan.drive)?);
            }
            if scan.unmarkable_warning.is_some() {
                // Absence proves nothing here: no delete, and no move
                // inferred from it.
                scan.vanished.clear();
                whole = false;
            } else if !scan.over.is_empty() && self.still_bound(&scan)? {
                for id in &scan.over {
                    self.local.forget_seen(id)?;
                    self.local.delete_row(id)?;
                }
            }
            whole &= !scan.disk.incomplete;
            scan.report.unlooked = scan.disk.incomplete;
            scans.push(scan);
        }
        // What is missing elsewhere may have been moved into one that is still looked at.
        whole &= looked_at.is_empty();
        wb.looking = !looked_at.is_empty();
        // Then the next pass is due once nothing is, also if that came about during this one.
        if wb.looking && (in_the_way || looked.is_none() || !self.may_look_on()?) {
            wb.there = false;
        }
        if wb.only_looks {
            return Ok(WriteBackReport::default());
        }
        // A folder that is not there was not looked at, and what waits for it goes on waiting.
        let is_over = |drive: &String| scans.iter().any(|scan| scan.drive == *drive);
        if looked_at_first.iter().any(is_over) && !self.queue.load()?.is_empty() {
            // What the flush left for the look goes now that it is over.
            wb.stirred = true;
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.before_send {
            hook(self);
        }
        // Each folder of a drive is read from the list as the walk comes to it, and the list may have
        // been taken away meanwhile.
        let mut listed = Vec::with_capacity(scans.len());
        for scan in scans {
            let list_state = self.file_list_state(&scan.drive)?;
            if list_state != FileListState::Whole {
                whole = false;
                all_drives_listed = false;
                held_list.push((scan.drive, list_state));
            } else {
                listed.push(scan);
            }
        }
        let mut scans = listed;
        let mut sent_ok = true;
        let mut stirred = false;
        self.structure(&mut scans, &mut sent_ok, &mut stirred)?;
        if sent_ok && whole && paused.is_empty() {
            for scan in &scans {
                if !scan.disk.incomplete {
                    self.settle_deferred_folder_holds(&scan.drive, &scan.disk)?;
                }
            }
        }
        let mut puts = Vec::new();
        for scan in &mut scans {
            if self.awaits_file_list(&scan.drive)? {
                sent_ok = false;
                all_drives_listed = false;
                whole = false;
                continue;
            }
            let state = wb.state(&scan.drive, &scan.folder)?;
            let waited = std::mem::take(&mut state.waiting);
            puts.extend(self.settled_puts(scan, &mut state.gate, &waited, now, sent_ok)?);
        }
        let cards = wb.cards();
        for item in puts {
            let Some(index) = scans.iter().position(|scan| scan.drive == item.drive) else {
                continue;
            };
            #[cfg(test)]
            if let Some(hook) = &self.seam.before_put {
                hook(self);
            }
            if !self.still_bound(&scans[index])? || self.awaits_file_list(&item.drive)? {
                sent_ok = false;
                all_drives_listed = false;
                whole = false;
                if let Some(state) = wb.drives.get_mut(&scans[index].drive) {
                    state.gate.forget(&item.abs);
                }
                continue;
            }
            let (abs, sample) = (item.abs.clone(), item.sample);
            let went = self.put_one(item, &mut scans[index].report, &cards)?;
            if matches!(went, Went::Accepted) {
                stirred = true;
                continue;
            }
            if matches!(went, Went::ListUnavailable) {
                sent_ok = false;
                all_drives_listed = false;
                whole = false;
                if let Some(state) = wb.drives.get_mut(&scans[index].drive) {
                    state.gate.forget(&abs);
                }
                continue;
            }
            sent_ok &= matches!(went, Went::Waits(_));
            if let Some(state) = wb.drives.get_mut(&scans[index].drive) {
                // Judged again from fresh samples: a file that moved under
                // its upload must settle once more.
                state.gate.forget(&abs);
                if let Went::Waits(Some(content_id)) = went {
                    state.waiting.insert(abs, (sample, content_id));
                }
            }
        }
        // A conflict copy or a re-created file the server refused waits in
        // the queue and goes again with every flush, and so does any put that
        // keeps failing: its path is named while it does, and it is not the
        // network it waits for.
        for (drive, rel, problem, sentence) in self.told_places()? {
            if let Some(scan) = scans.iter_mut().find(|scan| scan.drive == drive) {
                let mut told = WriteBackProblemVm {
                    sentence: sentence.to_owned(),
                    ..WriteBackProblemVm::new(&rel, problem)
                };
                let lines = &mut scan.report.problems;
                let is_told = lines
                    .iter()
                    .any(|line| line.path == rel && line.problem == problem);
                match lines.iter_mut().find(|line| line.path == rel) {
                    Some(line)
                        if line.problem == WriteBackProblem::WaitingForNetwork
                            && (line.sentence == WAITING_SENTENCE
                                || told.sentence != WAITING_SENTENCE) =>
                    {
                        *line = told;
                    }
                    Some(line)
                        if line.problem == WriteBackProblem::Failed
                            && problem == WriteBackProblem::Failed
                            && line.sentence == FAILED_SENTENCE
                            && told.sentence != FAILED_SENTENCE =>
                    {
                        *line = told;
                    }
                    // Of two versions one waits because the other fails: that it waits is
                    // no news of how long, nor of what the person can do.
                    // Nor is what the first of them waits for.
                    Some(line)
                        if line.problem == WriteBackProblem::AfterASave
                            && problem != WriteBackProblem::WaitingForNetwork
                            && !is_told =>
                    {
                        told.sentence = format!("{sentence} {UNDER_ANOTHER_NAME_SENTENCE}");
                        lines.push(told);
                    }
                    Some(_) => {}
                    None => lines.push(told),
                }
            }
        }
        for (drive, rel, request) in self.queued_places()? {
            if let Some(scan) = scans.iter_mut().find(|scan| scan.drive == drive) {
                scan.report.queued.push((rel, request));
            }
        }
        // A file deleted elsewhere that stays because keeper cannot tell
        // whether it is open is named while it does (as a release names it).
        for (drive, rel) in held {
            if let Some(scan) = scans.iter_mut().find(|scan| scan.drive == drive) {
                if !scan.report.problems.iter().any(|line| line.path == rel) {
                    scan.report
                        .problems
                        .push(WriteBackProblemVm::new(&rel, WriteBackProblem::OpenUnknown));
                }
            }
        }
        let settling = scans.iter().any(|scan| !scan.report.settling.is_empty());
        let mut any_awaiting = !all_drives_listed;
        if sent_ok && !settling && !any_awaiting {
            for scan in &scans {
                if self.awaits_file_list(&scan.drive)? {
                    any_awaiting = true;
                    whole = false;
                    break;
                }
            }
        }
        if sent_ok && !settling && !any_awaiting {
            whole &= paused.is_empty();
            self.deletes(&mut scans, &mut stirred, &mut wb.holding, whole)?;
        }
        wb.stirred |= stirred;
        for scan in &scans {
            record_shut(
                &mut active_unlistable,
                &scan.drive,
                &scan.folder,
                &scan.disk.shut_folders,
            );
        }
        wb.unlooked_log.update(
            &self.at.domain,
            active_shut,
            active_unlistable,
            active_unmarkable,
        );
        let mut report = WriteBackReport::default();
        let mut cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
        for (drive, warning) in looked_at {
            let mut card = WriteBackVm::empty(&self.at.domain, &drive);
            card.warning = warning;
            card.unlooked = true;
            cards.insert(drive.clone(), card);
            report.drives.push(DriveWriteBack {
                drive,
                unlooked: true,
                ..DriveWriteBack::default()
            });
        }
        for (drive, why) in paused {
            let mut card = WriteBackVm::empty(&self.at.domain, &drive);
            card.warning = Some(
                match why {
                    Unbound::Gone | Unbound::Unopened => PAUSED_SENTENCE,
                    Unbound::Shut => SHUT_SENTENCE,
                    Unbound::Foreign => FOREIGN_SENTENCE,
                }
                .to_owned(),
            );
            card.unlooked = matches!(why, Unbound::Shut | Unbound::Unopened);
            report.drives.push(DriveWriteBack {
                drive: drive.clone(),
                paused: true,
                unlooked: card.unlooked,
                ..DriveWriteBack::default()
            });
            cards.insert(drive, card);
        }
        for (drive, list_state) in held_list {
            let mut card = WriteBackVm::empty(&self.at.domain, &drive);
            card.warning = Some(list_warning(list_state).to_owned());
            card.unlooked = true;
            cards.insert(drive.clone(), card);
            report.drives.push(DriveWriteBack {
                drive,
                paused: true,
                unlooked: true,
                ..DriveWriteBack::default()
            });
        }
        for mut scan in scans {
            let list_state = self.file_list_state(&scan.drive)?;
            if list_state != FileListState::Whole {
                let mut card = WriteBackVm::empty(&self.at.domain, &scan.drive);
                card.warning = Some(list_warning(list_state).to_owned());
                card.unlooked = true;
                cards.insert(scan.drive.clone(), card);
                scan.report.paused = true;
                scan.report.unlooked = true;
                report.drives.push(scan.report);
                continue;
            }
            scan.report.conflicts = scan.conflict_copies();
            let mut card = WriteBackVm::empty(&self.at.domain, &scan.drive);
            card.warning = scan_warning(scan.unmarkable_warning.take(), scan.disk.root_unlisted);
            card.problems.clone_from(&scan.report.problems);
            card.settling.clone_from(&scan.report.settling);
            card.conflicts.clone_from(&scan.report.conflicts);
            card.undeleted = scan.report.undeleted;
            card.queued.clone_from(&scan.report.queued);
            card.unlooked = scan.report.unlooked;
            cards.insert(scan.drive.clone(), card);
            report.drives.push(scan.report);
        }
        // A drive that has no folder here any more has no card either.
        cards.retain(|drive, _| report.drive(drive).is_some());
        Ok(report)
    }

    /// Files the manifest moved elsewhere (another device's move) follow it
    /// in this device's folders: renamed when the bytes at the old path are
    /// still the ones this device had and nothing is at the new one. A file
    /// the person changed stays where it is. Runs before the sweep that
    /// fetches pinned files, so a moved folder is not fetched again.
    ///
    /// A file deleted elsewhere goes from this folder too while it is
    /// untouched here — the bytes this device had are the ones deleted, the
    /// file is as it was seen, and no put of it waits (AD-43's `TakeRemote`,
    /// 119.3). A file changed here stays: a change beats a delete.
    pub fn follow_remote(&self) -> Result<(), FilesError> {
        self.follow(None).map(|_| ())
    }

    /// [`Self::follow_remote`] for `drive` alone: no other drive's binding,
    /// file or record is touched (119.6's server folder holds one drive).
    pub(crate) fn follow_drive(&self, drive: &str) -> Result<(), FilesError> {
        self.follow(Some(drive)).map(|_| ())
    }

    /// [`Self::follow_remote`] (of `only` when it names a drive); the drive
    /// and path of each file deleted elsewhere that stays only because
    /// keeper cannot tell whether a program has it open.
    fn follow(&self, only: Option<&str>) -> Result<Vec<(String, String)>, FilesError> {
        let _follow_guard = self
            .locks
            .follow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut held = Vec::new();
        for row in self.local.drives()? {
            if row.drive == DOMAIN_WIDE || only.is_some_and(|only| only != row.drive) {
                continue;
            }
            if self.awaits_file_list(&row.drive)? {
                continue;
            }
            self.follow_places(&row.drive)?;
            let Some(folder) = row.folder.as_deref() else {
                continue;
            };
            let Some(generation) = self.generation_of(&row.drive, folder)? else {
                continue;
            };
            // The handle the binding is proven by: what an earlier local
            // delete left in keeper's own folder (a crash between a file's
            // move there and its judgement) is resolved through it first, and
            // every file a move upstream moves here moves through it.
            let root = match self.bound_folder(&row.drive, folder) {
                Ok(Ok(bound)) if bound.generation == generation => Some(bound.dir),
                _ => None,
            };
            if let Some(root) = &root {
                if let Ok(sync) = root.child(OsStr::new(keeper_folder::volume::MARKER_DIR)) {
                    self.resolve_set_aside(&row.drive, &generation, root, &sync, false)?;
                }
            }
            let waiting = self.waiting_places()?;
            let mut folders = Folders::default();
            // A folder first, with all that is in it; then what moved by itself.
            if let Some(root) = &root {
                self.find_asides(root, &row.drive, &generation)?;
                self.follow_folders(&row.drive, folder, &generation, root, &mut folders)?;
            }
            // What a walk of this folder would take, read once a delete needs it.
            let mut rules: Option<Rules<'_>> = None;
            // A file whose place another holds waits until that one has left,
            // and where they wait for each other, one steps aside. Files held
            // or not looked at yet after a stop stay untouched until decided.
            let held_entries = self.local.held_rows(&row.drive)?;
            let mut rows = self.local.seen_in(&row.drive)?;
            while !rows.is_empty() {
                let ids: Vec<&str> = rows.iter().map(|seen| seen.entry_id.as_str()).collect();
                let entries = self.entries_by_ids(&ids)?;
                let mut waiting_here: Vec<(Seen, Seen)> = Vec::new();
                let mut any = false;
                for seen in rows {
                    if held_entries.contains(&seen.entry_id) {
                        continue;
                    }
                    let Some(entry) = entries.get(&seen.entry_id) else {
                        continue;
                    };
                    if entry.lifecycle != Lifecycle::Live {
                        if self.awaits_file_list(&row.drive)? {
                            break;
                        }
                        if entry.content_id.as_deref() == Some(seen.content_id.as_str())
                            && !waiting.replaces.contains_key(&entry.id)
                        {
                            if rules.is_none() {
                                let mut excludes = Excludes::new(
                                    ExcludeSet::new(&[])
                                        .map_err(|error| FilesError::Storage(error.to_string()))?,
                                );
                                excludes.sessions_of(self.device_only(&row.drive)?);
                                match self.live_tree(&row.drive) {
                                    Ok(tree) => {
                                        rules = Some(Rules {
                                            excludes,
                                            tree,
                                            listings: HashMap::new(),
                                            listed: 0,
                                        });
                                    }
                                    Err(FilesError::NotFound(_)) => continue,
                                    Err(error) => return Err(error),
                                }
                            }
                            if let Some(rules) = rules.as_mut() {
                                if self.take_remote_delete(folder, &generation, &seen, rules)?
                                    == TakeOut::Unknown
                                {
                                    held.push((seen.drive.clone(), seen.path.clone()));
                                }
                                self.tap(&seen.drive, &seen.path);
                            }
                        }
                        continue;
                    }
                    let (drive, path) = match self.path_through(entry, &mut folders) {
                        Ok(place) => place,
                        // Rows that make no path yet: a later round looks again.
                        Err(FilesError::Row(_)) => continue,
                        // Where it went is not known. Passed over, the file would
                        // be taken for a new one where it still lies.
                        Err(error) => return Err(error),
                    };
                    if drive == seen.drive && path == seen.path {
                        continue;
                    }
                    if path
                        .split('/')
                        .next()
                        .is_some_and(crate::folder::is_marker_dir)
                    {
                        continue;
                    }
                    let moved = Seen {
                        drive,
                        path,
                        ..seen.clone()
                    };
                    // Both places come from folders proven bound at the
                    // generations their records are fenced on, never from a
                    // second read of the folder a re-point may have changed, and
                    // both are reached through the handles that proof was read
                    // through, never through a link (H-714-1).
                    let Some(root) = &root else {
                        continue;
                    };
                    let (dest_folder, dest_root, dest_generation) = if moved.drive == seen.drive {
                        let Ok(dest_root) = root.try_clone() else {
                            continue;
                        };
                        (folder.to_path_buf(), dest_root, generation.clone())
                    } else {
                        if self.awaits_file_list(&moved.drive)? {
                            continue;
                        }
                        let Some(dest_folder) =
                            self.local.drive(&moved.drive)?.and_then(|d| d.folder)
                        else {
                            continue;
                        };
                        let Ok(dest) = self.bound_folder(&moved.drive, &dest_folder)? else {
                            continue;
                        };
                        (dest_folder, dest.dir, dest.generation)
                    };
                    let Ok(new) = keeper_paths::lexical_join(&dest_folder, &moved.path) else {
                        continue;
                    };
                    let old_names: Vec<&str> = seen.path.split('/').collect();
                    let new_names: Vec<&str> = moved.path.split('/').collect();
                    let (Some((old_leaf, old_folders)), Some((new_leaf, new_folders))) =
                        (old_names.split_last(), new_names.split_last())
                    else {
                        continue;
                    };
                    let (old_leaf, new_leaf) = (OsStr::new(*old_leaf), OsStr::new(*new_leaf));
                    let old_dir = root.descend(old_folders.iter().copied(), false).ok();
                    let is_aside = old_leaf == OsStr::new(&aside_name(&seen.entry_id));
                    let at_old = match old_dir.as_ref().map(|dir| dir.file(old_leaf)) {
                        None => Ok(None),
                        Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                            Ok(None)
                        }
                        Some(found) => found.map(|file| file.map(|(_, sample)| sample)),
                    };
                    match (at_old, &old_dir) {
                        // One that stepped aside goes on whatever became of it
                        // since: a change made in that moment is of this entry,
                        // and is found at its place.
                        (Ok(Some(sample)), Some(old_dir))
                            if is_aside || identity_of(&seen, &sample) =>
                        {
                            let new_dir = match dest_root.descend(new_folders.iter().copied(), true)
                            {
                                Ok(dir) => dir,
                                Err(error) if crate::folder::through_link(&error) => {
                                    tracing::warn!(%error, "files: a moved file did not follow");
                                    continue;
                                }
                                Err(error) => return Err(FilesError::storage("follow", &error)),
                            };
                            if new_dir.file(new_leaf).is_ok() {
                                waiting_here.push((seen, moved));
                                continue;
                            }
                            if let Some(parent) = new.parent() {
                                self.record_folders(&moved.drive, &entry.parent_id, parent)?;
                            }
                            if let Err(error) =
                                old_dir.rename_if_absent(old_leaf, &new_dir, new_leaf)
                            {
                                tracing::warn!(%error, "files: a moved file did not follow");
                                continue;
                            }
                            self.moved_seen(&moved, &dest_generation)?;
                            self.tap(&seen.drive, &seen.path);
                            self.tap(&moved.drive, &moved.path);
                            prune(root, old_folders);
                            any = true;
                        }
                        (Ok(None), _) => {
                            let at_new = dest_root
                                .descend(new_folders.iter().copied(), false)
                                .ok()
                                .and_then(|dir| dir.file(new_leaf).ok().flatten());
                            if matches!(at_new, Some((_, sample)) if is_aside || identity_of(&seen, &sample))
                            {
                                self.moved_seen(&moved, &dest_generation)?;
                            }
                        }
                        _ => {}
                    }
                }
                let aside = match &root {
                    Some(root) if !any => self.step_aside(root, &generation, &mut waiting_here)?,
                    _ => any,
                };
                if !aside {
                    break;
                }
                rows = waiting_here.into_iter().map(|(seen, _)| seen).collect();
            }
            #[cfg(test)]
            if let Some(rules) = &rules {
                self.seam
                    .listed
                    .fetch_add(rules.listed, std::sync::atomic::Ordering::SeqCst);
            }
        }
        Ok(held)
    }

    /// Of files that `wait`, each with itself at its new place, let those that
    /// wait for each other in a ring come on: one of each ring steps aside, to
    /// a name beside it that no walk takes ([`aside_name`]). Whether there was a
    /// ring. One that waits for anything else stays where it is.
    fn step_aside(
        &self,
        root: &DirHandle,
        generation: &str,
        wait: &mut [(Seen, Seen)],
    ) -> Result<bool, FilesError> {
        let place = |file: &Seen| (file.drive.clone(), fold_path(&file.path));
        let lying: HashMap<(String, String), usize> = wait
            .iter()
            .enumerate()
            .map(|(index, (seen, _))| (place(seen), index))
            .collect();
        let next: Vec<Option<usize>> = wait
            .iter()
            .map(|(_, to)| lying.get(&place(to)).copied())
            .collect();
        // The turn each file was first come to in.
        let mut turn: Vec<Option<usize>> = vec![None; wait.len()];
        let mut rings: Vec<Vec<usize>> = Vec::new();
        for start in 0..wait.len() {
            let mut at = Some(start);
            while let Some(index) = at.filter(|index| turn[*index].is_none()) {
                turn[index] = Some(start);
                at = next[index];
            }
            // Come round to one of this very turn: a ring.
            let Some(first) = at.filter(|index| turn[*index] == Some(start)) else {
                continue;
            };
            let round = std::iter::successors(next[first], |index| next[*index]);
            let mut ring = vec![first];
            ring.extend(round.take_while(|index| *index != first));
            rings.push(ring);
        }
        let Some(drive) = rings.first().map(|ring| wait[ring[0]].0.drive.clone()) else {
            return Ok(false);
        };
        // Told first, so that one cut off before it is recorded is found
        // ([`Self::find_asides`]).
        let ids: Vec<String> = rings
            .iter()
            .flatten()
            .map(|index| wait[*index].0.entry_id.clone())
            .collect();
        self.local.set_asides(&drive, &ids)?;
        #[cfg(test)]
        if let Some(hook) = &self.seam.before_aside {
            hook(self);
        }
        let mut stepped = false;
        for ring in rings {
            // One of each is enough; the next one is asked where it cannot.
            for index in ring {
                if self.set_aside_for_another(root, generation, &mut wait[index].0)? {
                    stepped = true;
                    break;
                }
            }
        }
        self.local.set_asides(&drive, &[])?;
        Ok(stepped)
    }

    /// Rename the file `seen` to the name it has while it is aside, and record
    /// that; whether it was.
    fn set_aside_for_another(
        &self,
        root: &DirHandle,
        generation: &str,
        seen: &mut Seen,
    ) -> Result<bool, FilesError> {
        let aside = aside_name(&seen.entry_id);
        let Ok(dir) = root.descend(folders_of(&seen.path), false) else {
            return Ok(false);
        };
        let leaf = OsStr::new(leaf_of(&seen.path));
        if dir
            .rename_if_absent(leaf, &dir, OsStr::new(&aside))
            .is_err()
        {
            return Ok(false);
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.after_aside {
            hook(self);
        }
        seen.path = join(parent_of(&seen.path), &aside);
        self.moved_seen(seen, generation)?;
        Ok(true)
    }

    /// The files of `drive` that stepped aside when keeper was cut off are
    /// recorded where they lie, so that each is followed from there.
    fn find_asides(
        &self,
        root: &DirHandle,
        drive: &str,
        generation: &str,
    ) -> Result<(), FilesError> {
        let asides = self.local.asides(drive)?;
        if asides.is_empty() {
            return Ok(());
        }
        for id in &asides {
            let Some(mut seen) = self.local.seen(id)?.filter(|seen| seen.drive == drive) else {
                continue;
            };
            let aside = aside_name(id);
            let Ok(dir) = root.descend(folders_of(&seen.path), false) else {
                continue;
            };
            let is_file = |name: &str| dir.file(OsStr::new(name)).is_ok_and(|f| f.is_some());
            // With something at its path it never left, or the person has put
            // another there: what lies aside is then no file of the drive.
            if is_file(&aside) && !is_file(leaf_of(&seen.path)) {
                seen.path = join(parent_of(&seen.path), &aside);
                self.moved_seen(&seen, generation)?;
            }
        }
        self.local.set_asides(drive, &[])
    }

    /// Take the file `seen` names out of `folder` (bound at `generation`)
    /// exactly as a delete made elsewhere takes it (119.3): through the
    /// handle the binding is proven by, never through a link, moved aside
    /// and judged, never while a program may hold it. 119.6's server folder
    /// lets go of a file it no longer selects this way.
    pub(crate) fn take_out(
        &self,
        folder: &Path,
        generation: &str,
        seen: &Seen,
    ) -> Result<TakeOut, FilesError> {
        let mut excludes = Excludes::new(
            ExcludeSet::new(&[]).map_err(|error| FilesError::Storage(error.to_string()))?,
        );
        excludes.sessions_of(self.device_only(&seen.drive)?);
        let tree = match self.live_tree(&seen.drive) {
            Ok(tree) => tree,
            Err(FilesError::NotFound(_)) => return Ok(TakeOut::Stayed),
            Err(error) => return Err(error),
        };
        let mut rules = Rules {
            excludes,
            tree,
            listings: HashMap::new(),
            listed: 0,
        };
        self.take_remote_delete(folder, generation, seen, &mut rules)
    }

    /// The file `seen` names goes from `folder` (still bound at
    /// `generation`) when it is still exactly as it was seen; its records
    /// go with it, so write-back reads the absence as nothing, and so do the
    /// folders it leaves empty that the drive no longer holds. It is reached
    /// the way a walk reaches it: from the handle the binding is proven
    /// through, one folder at a time, never through a link, and never into
    /// a place the walk leaves alone (keeper's own folder, an excluded or
    /// refused name, a spelling that collides) — what a walk does not judge
    /// is never deleted, and nothing outside the folder is.
    /// [`TakeOut::Unknown`] when it stays only because keeper cannot tell
    /// whether a program has it open.
    fn take_remote_delete(
        &self,
        folder: &Path,
        generation: &str,
        seen: &Seen,
        rules: &mut Rules<'_>,
    ) -> Result<TakeOut, FilesError> {
        if self
            .local
            .row(&seen.entry_id)?
            .is_some_and(|row| row.fetch_tmp.is_some())
        {
            return Ok(TakeOut::Stayed);
        }
        let Ok(bound) = self.bound_folder(&seen.drive, folder)? else {
            return Ok(TakeOut::Stayed);
        };
        if bound.generation != generation {
            return Ok(TakeOut::Stayed);
        }
        let names: Vec<&str> = seen.path.split('/').collect();
        let Some((leaf, folders)) = names.split_last() else {
            return Ok(TakeOut::Stayed);
        };
        let Ok(sync) = bound
            .dir
            .child(OsStr::new(keeper_folder::volume::MARKER_DIR))
        else {
            return Ok(TakeOut::Stayed);
        };
        // Each folder down to the file, opened through the one above it;
        // past the handle budget the shallowest are closed (they serve only
        // to remove the folders the delete empties).
        let mut chain: Vec<Option<DirHandle>> = vec![Some(bound.dir)];
        let mut prefix = String::new();
        for name in folders {
            let child = {
                let Some(Some(dir)) = chain.last() else {
                    return Ok(TakeOut::Stayed);
                };
                if !rules.takes(dir, &prefix, name, ItemKind::Dir)? {
                    return Ok(TakeOut::Stayed);
                }
                let Ok(child) = dir.child(OsStr::new(name)) else {
                    return Ok(TakeOut::Stayed);
                };
                child
            };
            if chain.iter().flatten().count() >= crate::folder::HANDLE_BUDGET {
                if let Some(shallowest) = chain.iter_mut().find(|dir| dir.is_some()) {
                    *shallowest = None;
                }
            }
            chain.push(Some(child));
            prefix = join(&prefix, name);
        }
        let Some(Some(dir)) = chain.last() else {
            return Ok(TakeOut::Stayed);
        };
        if !rules.takes(dir, &prefix, leaf, ItemKind::File)? {
            return Ok(TakeOut::Stayed);
        }
        let leaf = OsStr::new(leaf);
        if !matches!(dir.file(leaf), Ok(Some((_, sample))) if identity_of(seen, &sample)) {
            return Ok(TakeOut::Stayed);
        }
        // A file some program holds open is in use: it stays until a later
        // round finds it closed, as a release would leave it. Where that
        // cannot be told, it stays and is named. Asked before the file is
        // touched: the answer can take long, and a save may land meanwhile.
        match (self.probes.open)(&dir.path().join(leaf)) {
            OpenFileState::Closed => {}
            OpenFileState::Open => return Ok(TakeOut::Stayed),
            OpenFileState::Unknown => return Ok(TakeOut::Unknown),
        }
        if self.local.folder_generation(&seen.drive)?.as_deref() != Some(generation) {
            return Ok(TakeOut::Stayed);
        }
        // Asked while the file is still there: nothing can fail between its
        // end and that of the folders it leaves empty.
        let emptied = not_live_from_below(folders, &rules.tree)?;
        if !self.remove_as_seen(dir, leaf, &sync, seen, generation) {
            return Ok(TakeOut::Stayed);
        }
        self.local.forget_seen(&seen.entry_id)?;
        self.local.delete_row(&seen.entry_id)?;
        prune_emptied(&chain, folders, emptied);
        Ok(TakeOut::Removed)
    }

    /// Explicitly remove a file deleted elsewhere that stayed on this disk
    /// because keeper could not tell whether a program had it open
    /// ([`WriteBackProblem::OpenUnknown`], Story 0.5 / E00-REQ-12).
    ///
    /// Re-verifies every safety invariant before touching disk: the drive's
    /// file list is whole here (`!awaits_file_list`, `#1063`); `path` is
    /// validated through `keeper-paths` and walked through `DirHandle` without
    /// following symlinks; a `seen` row exists whose remote entry is deleted
    /// with the same `content_id` and no live entry occupies `path`; no
    /// replacement put waits in the outbox; disk identity and content digest
    /// still match `seen` (any local edit is kept); and the open-file probe
    /// must not answer [`OpenFileState::Open`] (refused with
    /// [`FilesError::Open`], while [`OpenFileState::Closed`] and
    /// [`OpenFileState::Unknown`] proceed because the person asked to remove it).
    ///
    /// Returns `Ok(true)` when removed, `Ok(false)` when already gone, changed,
    /// awaiting a whole file list, or no longer eligible.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::PathRefused`] for an invalid drive-relative path,
    /// [`FilesError::Open`] when a program definitively holds the file open,
    /// [`FilesError::Private`] when hidden behind a restricted door, or
    /// [`FilesError::Local`] / [`FilesError::Storage`] / [`FilesError::Replica`].
    pub fn remove_deleted_here(&self, drive: &str, path: &str) -> Result<bool, FilesError> {
        self.guard_left()?;
        if self.awaits_file_list(drive)? {
            return Ok(false);
        }
        let segments = keeper_paths::plain_segments(path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
        let names = segments
            .iter()
            .map(|segment| {
                segment
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| FilesError::PathRefused(path.to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if names.is_empty() {
            return Err(FilesError::PathRefused(path.to_owned()));
        }
        let normalized = names.join("/");
        if self.lesser
            && !self
                .source
                .replica
                .lets_out(&json!({ "drive": drive, "path": normalized }))?
        {
            return Err(FilesError::Private);
        }
        let _follow_guard = self
            .locks
            .follow
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(folder) = self.local.folder_binding(drive)?.folder else {
            return Ok(false);
        };
        let Ok(bound) = self.bound_folder(drive, &folder)? else {
            return Ok(false);
        };
        let generation = bound.generation.clone();
        let held_entries = self.local.held_rows(drive)?;
        if self
            .local
            .holds(drive)?
            .into_iter()
            .any(|hold| hold.why != HeldWhy::Back && hold.file.path == normalized)
        {
            return Ok(false);
        }
        let mut excludes = Excludes::new(
            ExcludeSet::new(&[]).map_err(|error| FilesError::Storage(error.to_string()))?,
        );
        excludes.sessions_of(self.device_only(drive)?);
        let tree = match self.live_tree(drive) {
            Ok(tree) => tree,
            Err(FilesError::NotFound(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        // Never remove a path that a live entry now occupies.
        if tree.at(&normalized)?.is_some() {
            return Ok(false);
        }
        let mut rules = Rules {
            excludes,
            tree,
            listings: HashMap::new(),
            listed: 0,
        };
        let parts: Vec<&str> = normalized.split('/').collect();
        let Some((&leaf_name, folders)) = parts.split_last() else {
            return Ok(false);
        };
        let Ok(sync) = bound
            .dir
            .child(OsStr::new(keeper_folder::volume::MARKER_DIR))
        else {
            return Ok(false);
        };
        let mut chain: Vec<Option<DirHandle>> = vec![Some(bound.dir)];
        let mut prefix = String::new();
        for name in folders {
            let child = {
                let Some(Some(dir)) = chain.last() else {
                    return Ok(false);
                };
                if !rules.takes(dir, &prefix, name, ItemKind::Dir)? {
                    return Ok(false);
                }
                let Ok(child) = dir.child(OsStr::new(name)) else {
                    return Ok(false);
                };
                child
            };
            if chain.iter().flatten().count() >= crate::folder::HANDLE_BUDGET {
                if let Some(shallowest) = chain.iter_mut().find(|dir| dir.is_some()) {
                    *shallowest = None;
                }
            }
            chain.push(Some(child));
            prefix = join(&prefix, name);
        }
        let Some(Some(dir)) = chain.last() else {
            return Ok(false);
        };
        if !rules.takes(dir, &prefix, leaf_name, ItemKind::File)? {
            return Ok(false);
        }
        let leaf = OsStr::new(leaf_name);
        let Ok(Some((_, sample))) = dir.file(leaf) else {
            return Ok(false);
        };
        let abs = dir.path().join(leaf);
        let waiting = self.waiting_places()?;
        let digest = std::cell::OnceCell::new();
        let mut candidate = None;
        for seen in self.local.seen_in(drive)? {
            if seen.path != normalized
                || held_entries.contains(&seen.entry_id)
                || !identity_of(&seen, &sample)
            {
                continue;
            }
            if self
                .local
                .row(&seen.entry_id)?
                .is_some_and(|row| row.fetch_tmp.is_some())
            {
                continue;
            }
            let Some(entry) = self.entry(&seen.entry_id)? else {
                continue;
            };
            if entry.lifecycle == Lifecycle::Live
                || entry.content_id.as_deref() != Some(seen.content_id.as_str())
                || waiting.replaces.contains_key(&entry.id)
            {
                continue;
            }
            let actual = digest.get_or_init(|| content_of(&abs, &sample));
            if actual.as_deref() != Some(seen.content_id.as_str()) {
                continue;
            }
            candidate = Some(seen);
            break;
        }
        let Some(seen) = candidate else {
            return Ok(false);
        };
        match (self.probes.open)(&abs) {
            OpenFileState::Open => return Err(FilesError::Open(seen.path.clone())),
            OpenFileState::Closed | OpenFileState::Unknown => {}
        }
        if self.awaits_file_list(&seen.drive)?
            || self.local.folder_generation(&seen.drive)?.as_deref() != Some(generation.as_str())
        {
            return Ok(false);
        }
        let emptied = not_live_from_below(folders, &rules.tree)?;
        if !self.remove_as_seen(dir, leaf, &sync, &seen, &generation) {
            return Ok(false);
        }
        self.local.forget_seen(&seen.entry_id)?;
        self.local.delete_row(&seen.entry_id)?;
        prune_emptied(&chain, folders, emptied);
        self.tap(&seen.drive, &seen.path);
        Ok(true)
    }

    /// Remove `leaf` from `dir` only while it is the file `seen` names. It
    /// first moves, in one rename, into keeper's own folder `sync` under a
    /// name of keeper's, and is judged there: a save that lands at the path
    /// meanwhile is never what is removed. The file that moved is removed
    /// when it is the one seen, else put back. Whether it was removed.
    fn remove_as_seen(
        &self,
        dir: &DirHandle,
        leaf: &OsStr,
        sync: &DirHandle,
        seen: &Seen,
        generation: &str,
    ) -> bool {
        let id = ulid::Ulid::new();
        let (aside, journal) = (format!("deleted.{id}.tmp"), format!("deleted.{id}.json"));
        let (aside, journal) = (OsStr::new(&aside), OsStr::new(&journal));
        // Where the file was, written down before it moves: a crash between
        // the move and its judgement leaves bytes a later pass puts back.
        let note = serde_json::to_vec(&AsideNote::of(seen, generation))
            .map_err(std::io::Error::other)
            .and_then(|note| sync.write_new(journal, &note))
            .and_then(|()| sync.sync());
        if let Err(error) = note {
            tracing::warn!(%error, "files: a file deleted elsewhere stayed here");
            let _ = sync.remove_file(journal);
            return false;
        }
        let moved = match dir.rename_no_clobber(leaf, sync, aside) {
            // The name is keeper's own and new: nothing is there to keep.
            Err(error)
                if crate::folder::no_clobber_unsupported(&error)
                    && error.kind() != std::io::ErrorKind::CrossesDevices =>
            {
                dir.rename_over(leaf, sync, aside)
            }
            moved => moved,
        };
        let forget = || {
            if let Err(error) = sync.remove_file(journal).and_then(|()| sync.sync()) {
                tracing::warn!(%error, "files: a note of a file deleted elsewhere stayed");
            }
        };
        match moved {
            Ok(()) => {}
            // keeper's own folder is on another volume than the file (one
            // mounted inside the folder): persist the local isolated filename
            // (`.keeper.rm.<id>.tmp`, excluded from sync and distinct from
            // `after_stop::is_a_part`) in the journal BEFORE isolating the file
            // inside `dir` on the same volume, keep the journal until either
            // durable unlink or successful put-back, and replay it on restart.
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
                let local_dev = dir.id().ok().map(|(dev, _)| dev).filter(|&dev| dev != 0);
                #[cfg(unix)]
                if local_dev.is_none() {
                    forget();
                    tracing::warn!("files: exdev delete refused without known directory device id");
                    return false;
                }
                let local_aside_name = format!(".keeper.rm.{id}.tmp");
                let mut exdev_note = AsideNote::of(seen, generation);
                exdev_note.local_aside = Some(local_aside_name.clone());
                exdev_note.local_dev = local_dev;
                // Stage outside the `deleted.` prefix so an interrupted replace
                // is never mistaken for a user payload file moved aside.
                let part_name = format!("journal.{id}.tmp");
                let part = OsStr::new(&part_name);
                let updated = serde_json::to_vec(&exdev_note)
                    .map_err(std::io::Error::other)
                    .and_then(|bytes| sync.write_new(part, &bytes))
                    .and_then(|()| sync.rename_over(part, sync, journal))
                    .and_then(|()| sync.sync());
                if let Err(error) = updated {
                    let _ = sync.remove_file(part);
                    forget();
                    tracing::warn!(%error, "files: exdev delete journal could not be recorded");
                    return false;
                }
                let local_aside = OsStr::new(&local_aside_name);
                if dir.rename_no_clobber(leaf, dir, local_aside).is_err() {
                    forget();
                    return false;
                }
                #[cfg(test)]
                if let Some(hook) = &self.seam.delete_moved {
                    hook(self);
                }
                #[cfg(test)]
                if self
                    .seam
                    .crash_after_move
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return false;
                }
                let matches = matches!(dir.file(local_aside), Ok(Some((_, sample)))
                    if identity_of(seen, &sample)
                        && content_of(&dir.path().join(local_aside), &sample).as_deref()
                            == Some(seen.content_id.as_str()));
                #[cfg(test)]
                if let Some(hook) = &self.seam.before_exdev_unlink {
                    hook(self);
                }
                if matches {
                    match dir.remove_file(local_aside).and_then(|()| dir.sync()) {
                        Ok(()) => {
                            forget();
                            return true;
                        }
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "files: an isolated exdev file goes back to its place"
                            );
                        }
                    }
                }
                // Until it is durably back, its journal stays so a later pass puts it back.
                if self.put_back(dir, local_aside, dir, leaf, true) {
                    forget();
                }
                return false;
            }
            Err(error) => {
                forget();
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "files: a file deleted elsewhere stayed here");
                }
                return false;
            }
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.delete_moved {
            hook(self);
        }
        #[cfg(test)]
        if self
            .seam
            .crash_after_move
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return false;
        }
        if matches!(sync.file(aside), Ok(Some((_, sample)))
            if identity_of(seen, &sample)
                && content_of(&sync.path().join(aside), &sample).as_deref()
                    == Some(seen.content_id.as_str()))
        {
            match sync.remove_file(aside).and_then(|()| sync.sync()) {
                Ok(()) => {
                    forget();
                    return true;
                }
                Err(error) => {
                    tracing::warn!(%error, "files: a file deleted elsewhere goes back to its place");
                }
            }
        }
        // Until it is durably back, its note stays: a later pass puts it back.
        if self.put_back(sync, aside, dir, leaf, true) {
            forget();
        }
        false
    }

    /// Put `aside` (in keeper's folder `sync`) back at `leaf` in `dir`
    /// (`at_path`), or beside it under a conflict-copy name, never over a
    /// file there: when a save took the path meanwhile, both stay, this one
    /// beside it, and write-back sends each. Syncs the destination (and source
    /// when distinct) directory before reporting success so callers may remove
    /// the recovery journal safely. Whether it is durably back.
    fn put_back(
        &self,
        sync: &DirHandle,
        aside: &OsStr,
        dir: &DirHandle,
        leaf: &OsStr,
        at_path: bool,
    ) -> bool {
        const ATTEMPTS: usize = 8;
        let flush_dirs = || -> bool {
            if let Err(error) = dir.sync() {
                tracing::warn!(%error, "files: restored file directory could not be synced");
                return false;
            }
            if sync.path() != dir.path() {
                if let Err(error) = sync.sync() {
                    tracing::warn!(%error, "files: keeper folder could not be synced after restore");
                    return false;
                }
            }
            true
        };
        if at_path && place_no_clobber(sync, aside, dir, leaf).is_ok() {
            return flush_dirs();
        }
        let stamp = keeper_paths::conflict_stamp(self.now());
        let mut taken: Vec<String> = dir
            .items()
            .map(|(items, _)| {
                items
                    .iter()
                    .filter_map(|item| item.name.to_str().map(keeper_files_api::names::fold))
                    .collect()
            })
            .unwrap_or_default();
        for _ in 0..ATTEMPTS {
            let Some(name) = leaf.to_str().and_then(|leaf| {
                keeper_files_api::names::conflict_copy_name(
                    leaf,
                    &stamp,
                    &self.source.client,
                    &taken,
                )
            }) else {
                break;
            };
            match place_no_clobber(sync, aside, dir, OsStr::new(&name)) {
                Ok(()) => return flush_dirs(),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    taken.push(keeper_files_api::names::fold(&name));
                }
                Err(_) => break,
            }
        }
        tracing::warn!(
            kept = %sync.path().join(aside).display(),
            "files: a file deleted elsewhere could not go back yet; it waits in keeper's own folder for the next pass"
        );
        false
    }

    /// Resolve what a local delete left in keeper's own folder `sync` of
    /// `drive`'s folder, bound at `bound` at `generation` (a crash between
    /// an item's move there and its judgement, or a put-back that failed).
    /// Each file noted there goes back to its path when the drive holds its
    /// entry live (beside it under a conflict-copy name when the path is
    /// taken); goes when the drive holds its entry deleted and the file is
    /// still exactly as it was seen; and otherwise — changed, or its entry
    /// unknown here — goes back beside its path under a conflict-copy name.
    /// What moved there and is not a regular file (a folder or a link that
    /// took the path just before the move) is the person's: it goes back to
    /// its path, or beside it. An item with no note goes to the folder's top
    /// under a conflict-copy name. A note another drive or an earlier
    /// binding of the folder wrote (it was chosen again since) is never
    /// judged: what it names goes back beside its path, or to the folder's
    /// top, under a conflict-copy name. When `leaving` (`drive` is bound to
    /// another folder now, at `generation`), only `drive`'s own notes are
    /// resolved, all so. No bytes are lost, and none stay hidden.
    fn resolve_set_aside(
        &self,
        drive: &str,
        generation: &str,
        bound: &DirHandle,
        sync: &DirHandle,
        leaving: bool,
    ) -> Result<(), FilesError> {
        let Ok((items, _)) = sync.items() else {
            return Ok(());
        };
        let names: HashSet<&OsStr> = items.iter().map(|item| item.name.as_os_str()).collect();
        for item in &items {
            let Some(name_str) = item.name.to_str() else {
                continue;
            };
            // Clean up interrupted journal staging files without publishing them as user data.
            if name_str.starts_with("journal.") && name_str.ends_with(".tmp") {
                if !leaving {
                    let _ = sync.remove_file(&item.name).and_then(|()| sync.sync());
                }
                continue;
            }
            let Some(stem) = name_str.strip_prefix("deleted.") else {
                continue;
            };
            if let Some(id) = stem.strip_suffix(".tmp") {
                if id.ends_with(".json") {
                    if !leaving {
                        let _ = sync.remove_file(&item.name).and_then(|()| sync.sync());
                    }
                    continue;
                }
                let journal = format!("deleted.{id}.json");
                if !leaving && !names.contains(OsStr::new(&journal)) {
                    self.put_back(sync, &item.name, bound, OsStr::new(LOST_NAME), false);
                }
                continue;
            }
            let Some(id) = stem.strip_suffix(".json") else {
                continue;
            };
            // Keep the journal on any read error so transient I/O faults never discard it.
            let bytes = match sync.read_small(&item.name, AsideNote::LIMIT) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        journal = %item.name.to_string_lossy(),
                        "files: keeping delete journal after read error"
                    );
                    continue;
                }
            };
            let mut note = serde_json::from_slice::<AsideNote>(&bytes).ok();
            if leaving && note.as_ref().is_none_or(|note| note.drive != drive) {
                continue;
            }
            let local_name = note.as_mut().and_then(|note| note.local_aside.take());
            let done = match (local_name, note) {
                (Some(local_name), Some(note)) => {
                    let parent = parent_of(&note.path);
                    let Ok(local_dir) =
                        bound.descend(parent.split('/').filter(|name| !name.is_empty()), false)
                    else {
                        // Parent directory absent or unreadable (e.g. volume not mounted):
                        // retain the journal until the directory is reachable again.
                        continue;
                    };
                    let volume_confirmed = match note.local_dev {
                        Some(expected_dev) => match local_dir.id() {
                            Ok((now_dev, _)) if now_dev == expected_dev => true,
                            // Different volume device id (unmounted mountpoint) or stat failure:
                            // retain the journal until the original volume returns.
                            _ => continue,
                        },
                        // Legacy EXDEV journal without a recorded device id: on Unix an empty
                        // unmounted mountpoint is indistinguishable from ENOENT, so keep the
                        // journal on ENOENT while still resolving the file if present.
                        None => cfg!(not(unix)),
                    };
                    let local_aside = OsStr::new(&local_name);
                    let moved = match local_dir.file(local_aside) {
                        Ok(found) => Some(found.map(|(_, sample)| sample)),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                        Err(_) => continue,
                    };
                    match moved {
                        None => {
                            if !volume_confirmed || local_dir.sync().is_err() {
                                continue;
                            }
                            true
                        }
                        Some(sample) => {
                            let foreign =
                                leaving || note.drive != drive || note.generation != generation;
                            self.resolve_one(
                                bound,
                                &local_dir,
                                local_aside,
                                &note.seen(),
                                sample.as_ref(),
                                foreign,
                            )?
                        }
                    }
                }
                (_, note) => {
                    let aside = format!("deleted.{id}.tmp");
                    let aside = OsStr::new(&aside);
                    // `Some(None)`: something that is not a regular file moved.
                    let moved = match sync.file(aside) {
                        Ok(found) => Some(found.map(|(_, sample)| sample)),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                        // Not readable now: left for a later pass.
                        Err(_) => continue,
                    };
                    match (moved, note) {
                        // Nothing was moved, or it was resolved before the note went.
                        (None, _) => true,
                        (Some(_), None) => {
                            self.put_back(sync, aside, bound, OsStr::new(LOST_NAME), false)
                        }
                        (Some(sample), Some(note)) => {
                            let foreign =
                                leaving || note.drive != drive || note.generation != generation;
                            self.resolve_one(
                                bound,
                                sync,
                                aside,
                                &note.seen(),
                                sample.as_ref(),
                                foreign,
                            )?
                        }
                    }
                }
            };
            if done {
                if let Err(error) = sync.remove_file(&item.name).and_then(|()| sync.sync()) {
                    tracing::warn!(%error, "files: a note of a file deleted elsewhere stayed");
                }
            }
        }
        Ok(())
    }

    /// What a local delete left in `folder`, which `drive` leaves for
    /// another folder now bound at `generation`: see
    /// [`Self::resolve_set_aside`]. Reached through the folder's path, as
    /// choosing a folder reaches it.
    pub(crate) fn resolve_left_behind(
        &self,
        drive: &str,
        folder: &Path,
        generation: &str,
    ) -> Result<(), FilesError> {
        // One resolver at a time over a folder's notes.
        let _follow_guard = self
            .locks
            .follow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(dir) = DirHandle::open(folder) else {
            return Ok(());
        };
        let Ok(sync) = dir.child(OsStr::new(keeper_folder::volume::MARKER_DIR)) else {
            return Ok(());
        };
        self.resolve_set_aside(drive, generation, &dir, &sync, true)
    }

    /// One item `aside` a local delete left in `sync`, which was `seen`,
    /// now the regular file `sample` (`None`: not a regular file), noted by
    /// another drive or binding when `foreign`: see
    /// [`Self::resolve_set_aside`]. Whether it is resolved.
    fn resolve_one(
        &self,
        bound: &DirHandle,
        sync: &DirHandle,
        aside: &OsStr,
        seen: &Seen,
        sample: Option<&FileSample>,
        foreign: bool,
    ) -> Result<bool, FilesError> {
        if !foreign && self.awaits_file_list(&seen.drive)? {
            return Ok(false);
        }
        let entry = if foreign {
            None
        } else {
            self.entry(&seen.entry_id)?
        };
        let live = entry
            .as_ref()
            .is_some_and(|entry| entry.lifecycle == Lifecycle::Live);
        let deleted = entry
            .as_ref()
            .is_some_and(|entry| entry.lifecycle != Lifecycle::Live);
        if deleted
            && sample.is_some_and(|sample| {
                identity_of(seen, sample)
                    && content_of(&sync.path().join(aside), sample).as_deref()
                        == Some(seen.content_id.as_str())
            })
        {
            if sync.remove_file(aside).and_then(|()| sync.sync()).is_err() {
                return Ok(false);
            }
            if self
                .local
                .seen(&seen.entry_id)?
                .is_some_and(|known| known.path == seen.path)
            {
                self.local.forget_seen(&seen.entry_id)?;
                self.local.delete_row(&seen.entry_id)?;
            }
            return Ok(true);
        }
        // Its folder, reached one folder at a time, never through a link;
        // where it is gone, the bound folder's top.
        let names: Vec<&str> = seen.path.split('/').collect();
        let Some((leaf, folders)) = names.split_last() else {
            return Ok(self.put_back(sync, aside, bound, OsStr::new(LOST_NAME), false));
        };
        let mut dir = bound.try_clone().ok();
        for name in folders {
            dir = dir.and_then(|dir| dir.child(OsStr::new(name)).ok());
        }
        Ok(match dir {
            Some(dir) => self.put_back(
                sync,
                aside,
                &dir,
                OsStr::new(leaf),
                !foreign && (live || sample.is_none()),
            ),
            None => self.put_back(sync, aside, bound, OsStr::new(leaf), false),
        })
    }

    /// Record `seen` at its new place, and its ledger row's drive, while
    /// that drive's folder is still at `generation`.
    fn moved_seen(&self, seen: &Seen, generation: &str) -> Result<(), FilesError> {
        if !self.local.set_seen(seen, generation)? {
            return Ok(());
        }
        if let Some(mut row) = self.local.row(&seen.entry_id)? {
            if row.drive != seen.drive {
                row.drive.clone_from(&seen.drive);
                self.local.upsert_in(&row, generation)?;
            }
        }
        Ok(())
    }

    /// Record that the file at `file` (drive `drive`, path `path`) holds
    /// entry `entry_id`'s bytes `content_id`, while the drive's folder is
    /// still at `generation`; whether it was recorded (a file that is not
    /// there is nothing to record, and is not refused).
    pub(crate) fn record_seen(
        &self,
        entry_id: &str,
        drive: &str,
        path: &str,
        content_id: &str,
        file: &Path,
        generation: &str,
    ) -> Result<bool, FilesError> {
        match FileSample::of(file) {
            Ok(Some(sample)) => {
                self.record_sample(entry_id, drive, path, content_id, &sample, generation)
            }
            _ => Ok(true),
        }
    }

    /// [`Self::record_seen`] of the file `name` in `dir`, stat'ed through the
    /// handle and never through a link.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_seen_in(
        &self,
        entry_id: &str,
        drive: &str,
        path: &str,
        content_id: &str,
        dir: &DirHandle,
        name: &OsStr,
        generation: &str,
    ) -> Result<bool, FilesError> {
        match dir.file(name) {
            Ok(Some((_, sample))) => {
                self.record_sample(entry_id, drive, path, content_id, &sample, generation)
            }
            _ => Ok(true),
        }
    }

    fn record_sample(
        &self,
        entry_id: &str,
        drive: &str,
        path: &str,
        content_id: &str,
        sample: &FileSample,
        generation: &str,
    ) -> Result<bool, FilesError> {
        self.local.set_seen(
            &Seen {
                entry_id: entry_id.to_owned(),
                drive: drive.to_owned(),
                path: path.to_owned(),
                content_id: content_id.to_owned(),
                size: sample.size,
                mtime_ns: sample.mtime_ns,
                inode: sample.inode,
            },
            generation,
        )
    }

    /// Whether absence proves anything in `drive`'s bound folder this pass
    /// (AD-48). A folder on another volume than keeper's own state is
    /// bound to that volume (marked) on first sight. A volume keeper cannot
    /// mark, or whose marker it finds and cannot read, is unproven.
    pub(crate) fn is_unproven(&self, drive: &str, folder: &Path) -> Result<bool, FilesError> {
        Ok(matches!(
            self.volume_of(drive, folder)?,
            Volume::Unproven { .. }
        ))
    }

    fn volume_of(&self, drive: &str, folder: &Path) -> Result<Volume, FilesError> {
        if self.local.volume(drive)?.is_some() {
            // `bound_folder` found the bound volume's marker this pass.
            return Ok(Volume::Here);
        }
        let marker = if let Some(root) = volume::find_mount_root(folder) {
            match VolumeMarker::read(&root) {
                Ok(Some(marker)) => marker,
                Ok(None) => {
                    return Ok(Volume::Unproven {
                        root,
                        reason: "volume marker missing".to_owned(),
                    });
                }
                Err(error) => {
                    return Ok(Volume::Unproven {
                        root,
                        reason: error.to_string(),
                    });
                }
            }
        } else {
            let state = self.layout.local_db.parent().unwrap_or(Path::new("/"));
            match self.detect_mount_root(folder) {
                Some(root) if volume::detect_mount_root(state).as_deref() != Some(&root) => {
                    let owner = format!("keeper-files:{}/{drive}", self.at.domain);
                    match VolumeMarker::ensure(&root, drive, &owner, self.now()) {
                        Ok(marker) => marker,
                        Err(error) => {
                            return Ok(Volume::Unproven {
                                root,
                                reason: error.to_string(),
                            });
                        }
                    }
                }
                _ => return Ok(Volume::Here),
            }
        };
        self.local.set_volume(drive, &marker.volume_id)?;
        Ok(Volume::Here)
    }

    #[cfg(not(test))]
    #[allow(clippy::unused_self)]
    fn detect_mount_root(&self, folder: &Path) -> Option<PathBuf> {
        volume::detect_mount_root(folder)
    }

    #[cfg(test)]
    fn detect_mount_root(&self, folder: &Path) -> Option<PathBuf> {
        self.seam
            .mount_root
            .clone()
            .or_else(|| volume::detect_mount_root(folder))
    }

    /// Whether `scan`'s folder is still bound at the generation it was
    /// walked at: checked again before any batch that removes or moves an
    /// entry, so a scan older than the binding sends nothing destructive.
    fn still_bound(&self, scan: &Scan<'_>) -> Result<bool, FilesError> {
        Ok(self.generation_of(&scan.drive, &scan.folder)?.as_deref()
            == Some(scan.generation.as_str()))
    }

    /// The folders the drive held at `rel` (not live now) under its live
    /// parent in `tree`, when it held one there and deleted it: no live
    /// entry has its place. Empty otherwise.
    fn deleted_dirs_at(&self, tree: &LiveTree<'_>, rel: &str) -> Result<Vec<String>, FilesError> {
        let Some(parent) = tree.at(parent_of(rel))? else {
            return Ok(Vec::new());
        };
        let ever = self.children_by_fold_ever(&parent.id, &name_fold(leaf_of(rel)))?;
        if ever.iter().any(|entry| entry.lifecycle == Lifecycle::Live) {
            return Ok(Vec::new());
        }
        Ok(ever
            .into_iter()
            .filter(|entry| entry.kind == Kind::Dir)
            .map(|entry| entry.id)
            .collect())
    }

    /// The records of [`crate::local::LocalStore::folder_ids`] of `drive`, brought up to
    /// what the walk `disk` found: a folder found live is its entry's, and
    /// no other entry's; a record no whole walk finds goes. The identities
    /// of the folders still recorded as entries the drive deleted.
    fn deleted_folders(
        &self,
        drive: &str,
        tree: &LiveTree<'_>,
        disk: &Disk,
    ) -> Result<HashSet<FolderId>, FilesError> {
        let mut records = self.local.folder_ids(drive, disk.dev)?;
        let places = self.local.folder_places(drive)?;
        let mut live: HashMap<FolderId, String> = HashMap::new();
        let mut set = Vec::new();
        let mut placed = Vec::new();
        for rel in &disk.dirs {
            let (Some(entry), Some(id)) = (tree.at(rel)?, disk.dir_id(rel)) else {
                continue;
            };
            if entry.kind != Kind::Dir || id == (0, 0) {
                continue;
            }
            live.insert(id, entry.id.clone());
            if records.get(&entry.id) != Some(&id) {
                records.insert(entry.id.clone(), id);
                set.push((entry.id.clone(), id));
            }
            if places.get(&entry.id) != Some(rel) {
                placed.push((entry.id.clone(), rel.clone()));
            }
        }
        let walked: HashSet<FolderId> = disk.dir_ids.values().copied().collect();
        let mut forget = Vec::new();
        let mut deleted = HashSet::new();
        for (entry, id) in &records {
            let owner = live.get(id).map(String::as_str);
            if owner.is_some_and(|owner| owner != entry.as_str())
                || (!disk.incomplete && !walked.contains(id))
            {
                forget.push(entry.clone());
                continue;
            }
            if owner.is_some() || tree.path_of(entry)?.is_some() {
                continue;
            }
            if self
                .entry(entry)?
                .is_some_and(|found| found.lifecycle != Lifecycle::Live)
            {
                deleted.insert(*id);
            }
        }
        self.local
            .update_folder_ids(drive, disk.dev, &set, &forget)?;
        self.local.set_folder_places(drive, &placed)?;
        Ok(deleted)
    }

    /// The puts waiting in the outbox: the places their creates name
    /// (`parent_id`, fold), and the entries their replaces name with base.
    fn waiting_places(&self) -> Result<Waiting, FilesError> {
        let mut waiting = Waiting::default();
        let last_copies = self.local.last_copies()?;
        // One the server has is no base for the next change, nor waits here.
        for pending in self.queue.load()?.iter().filter(|put| !put.landed) {
            match &pending.op {
                PendingOp::Create {
                    parent_id, name, ..
                } => {
                    let place = (parent_id.clone(), name_fold(name));
                    if pending.is_refused_for_good() {
                        // Of one that is all a stop left of its file, nothing lies here.
                        if !last_copies.contains(&pending.as_copy()) {
                            let id = pending.entry_id().to_owned();
                            waiting.refused.insert(place, id);
                        }
                    } else {
                        waiting.creates.insert(place);
                    }
                }
                PendingOp::Replace {
                    entry_id,
                    expected_revision,
                    ..
                } => {
                    waiting
                        .replaces
                        .insert(entry_id.clone(), expected_revision.clone());
                }
            }
        }
        Ok(waiting)
    }

    #[allow(clippy::too_many_arguments)]
    fn scan<'f>(
        &'f self,
        drive: String,
        folder: PathBuf,
        generation: String,
        Before { tree, copies, had }: Before<'f>,
        mut disk: Disk,
        waiting: &Waiting,
        excludes: &Excludes,
    ) -> Result<Scan<'f>, FilesError> {
        let mut report = DriveWriteBack {
            drive: drive.clone(),
            problems: std::mem::take(&mut disk.problems),
            ..DriveWriteBack::default()
        };
        // What a stop of the system left open is no change of anybody's.
        let stop = self.held_here(&drive, &disk, &tree)?;
        // What this device had: still here, gone, or deleted elsewhere.
        let mut vanished = Vec::new();
        let mut gone_elsewhere: HashMap<String, Seen> = HashMap::new();
        let mut over = Vec::new();
        for seen in self.local.seen_in(&drive)? {
            let ledger = self.local.row(&seen.entry_id)?;
            if ledger.is_none() {
                // Released (its ledger row went with the file): keeper's own
                // absence, never the person's delete.
                self.local.forget_seen(&seen.entry_id)?;
                continue;
            }
            if ledger.is_some_and(|row| row.fetch_tmp.is_some())
                || stop.rows.contains(&seen.entry_id)
            {
                continue;
            }
            let Some(entry) = self.entry(&seen.entry_id)? else {
                continue;
            };
            let key = fold_path(&seen.path);
            let is_absent = disk.file_at(&seen.path).is_none()
                && !disk.incomplete
                && !disk.is_skipped(&seen.path)
                && !excludes.is_scratch(&seen.path, false);
            if entry.lifecycle != Lifecycle::Live {
                if is_absent
                    && had.get(&entry.id) == Some(&seen)
                    && !waiting.replaces.contains_key(&entry.id)
                {
                    over.push(seen.entry_id.clone());
                }
                gone_elsewhere.insert(key, seen);
                continue;
            }
            // A file the round brought, or moved to another place, since the
            // drive was read may have come after its folder was listed: that it
            // is not on the disk says nothing yet, and the next pass looks.
            if had.get(&entry.id) != Some(&seen) {
                continue;
            }
            let here = tree
                .path_of(&entry.id)?
                .is_some_and(|path| fold_path(&path) == key);
            if here && is_absent {
                vanished.push(Vanished { entry, seen });
            }
        }
        let mut new_files = Vec::new();
        let mut awaited = Vec::new();
        let mut changed = Vec::new();
        for (index, file) in disk.files.iter().enumerate() {
            if stop.closed.contains(&fold_path(&file.rel)) {
                continue;
            }
            if let Some(entry) = tree.at(&file.rel)? {
                if stop.rows.contains(&entry.id) {
                    continue;
                }
                if entry.kind != Kind::File {
                    report.problems.push(WriteBackProblemVm::new(
                        &file.rel,
                        WriteBackProblem::NameRefused,
                    ));
                    continue;
                }
                if self
                    .local
                    .row(&entry.id)?
                    .is_some_and(|row| row.fetch_tmp.is_some())
                {
                    continue;
                }
                let key = fold_path(&file.rel);
                let known = self.local.seen(&entry.id)?.is_some_and(|seen| {
                    fold_path(&seen.path) == key && identity_of(&seen, &file.sample)
                });
                if !known {
                    changed.push((index, (*entry).clone()));
                }
                continue;
            }
            if gone_elsewhere
                .get(&fold_path(&file.rel))
                .is_some_and(|seen| identity_of(seen, &file.sample))
            {
                // Deleted elsewhere and untouched here: 119.3's to decide.
                continue;
            }
            let waits = match tree.at(parent_of(&file.rel))? {
                Some(parent) => {
                    let place = (parent.id.clone(), name_fold(leaf_of(&file.rel)));
                    waiting.creates.contains(&place)
                        || match waiting.refused.get(&place) {
                            Some(id) => self
                                .local
                                .seen(id)?
                                .is_none_or(|seen| identity_of(&seen, &file.sample)),
                            None => false,
                        }
                }
                None => false,
            };
            if waits {
                awaited.push(index);
                report.problems.push(WriteBackProblemVm::new(
                    &file.rel,
                    WriteBackProblem::WaitingForNetwork,
                ));
                continue;
            }
            new_files.push(index);
        }
        // A folder the drive held and that was deleted is held back only on
        // proof that it is what that delete left here — its device and inode
        // are what this device recorded for that deleted folder (wherever it
        // sits now), or a file deleted elsewhere and untouched here is still
        // below it — and only while it holds nothing write-back would send:
        // it is not made again, nor any folder below it. What the walk does
        // not send keeps it on this disk, named on the card. Any other folder
        // missing from the drive is the person's and is made, a deleted
        // folder's name or not, and so is a held one once the person puts
        // anything in it that is sent. Parents come first (`disk.dirs` is
        // sorted).
        let mut held = self.deleted_folders(&drive, &tree, &disk)?;
        let mut new_dirs: Vec<String> = Vec::new();
        let mut bare: Vec<String> = Vec::new();
        for rel in &disk.dirs {
            if tree.at(rel)?.is_some() {
                continue;
            }
            let key = fold_path(rel);
            if bare.iter().any(|above| under(&key, above)) {
                continue;
            }
            let id = disk.dir_id(rel).filter(|id| *id != (0, 0));
            let recorded = id.is_some_and(|id| held.contains(&id));
            let place = if recorded {
                Vec::new()
            } else {
                self.deleted_dirs_at(&tree, rel)?
            };
            if recorded || !place.is_empty() {
                let left = match disk.open_dir(rel) {
                    Ok(dir) => leftover(&dir, rel, &gone_elsewhere, &held, excludes, &tree, 0)?,
                    Err(_) => None,
                };
                if let Some(left) = left.filter(|left| recorded || left.gone) {
                    if let (false, Some(id)) = (recorded, id) {
                        let set: Vec<(String, FolderId)> =
                            place.into_iter().map(|entry| (entry, id)).collect();
                        self.local.update_folder_ids(&drive, disk.dev, &set, &[])?;
                        held.insert(id);
                    }
                    // Never silent: a folder held back is named, also when
                    // it holds nothing at all (a new folder of the person's
                    // could be on a deleted one's reused inode).
                    let line = if left.kept {
                        Some(WriteBackProblem::KeptLocally)
                    } else {
                        recorded.then_some(WriteBackProblem::HeldDeleted)
                    };
                    if let Some(line) = line {
                        report.problems.push(WriteBackProblemVm::new(rel, line));
                    }
                    bare.push(key);
                    continue;
                }
            }
            new_dirs.push(rel.clone());
        }
        Ok(Scan {
            drive,
            folder,
            tree,
            copies,
            disk,
            vanished,
            over,
            new_files,
            awaited,
            changed,
            new_dirs,
            held: stop,
            generation,
            unmarkable_warning: None,
            report,
        })
    }

    /// Step 3: folders and moves, as `files.change` within the bound.
    fn structure(
        &self,
        scans: &mut [Scan<'_>],
        sent_ok: &mut bool,
        stirred: &mut bool,
    ) -> Result<(), FilesError> {
        let mut plan = Plan::default();
        Self::pair_dirs(scans, &mut plan)?;
        Self::pair_files(scans, &mut plan)?;
        // Folders the person made: parents first, each under its manifest
        // parent or a folder created earlier in this change.
        for (index, scan) in scans.iter().enumerate() {
            for rel in &scan.new_dirs {
                let Some(parent_id) = plan.parent_id(index, scan, parent_of(rel))? else {
                    continue;
                };
                let id = ulid::Ulid::new().to_string();
                plan.ops.push(Planned {
                    op: dir_create(&id, &parent_id, leaf_of(rel)),
                    charge: 1,
                    after: After::Created {
                        scan: index,
                        rel: rel.clone(),
                    },
                });
                plan.new_ids.insert((index, fold_path(rel)), id);
            }
        }
        let mut ops = std::mem::take(&mut plan.ops);
        while !ops.is_empty() {
            let mut charge = 0;
            let mut take = 0;
            for planned in &ops {
                if take > 0 && charge + planned.charge > CHANGE_LIMIT {
                    break;
                }
                charge += planned.charge;
                take += 1;
            }
            let batch: Vec<Planned> = ops.drain(..take).collect();
            // A move removes an entry from where it was: only while every
            // folder this batch read is still the one walked and its drive's
            // file list is still whole.
            let mut stale = false;
            for index in batch.iter().flat_map(|planned| planned.after.scans()) {
                if let Some(scan) = scans.get(index) {
                    stale |= !self.still_bound(scan)? || self.awaits_file_list(&scan.drive)?;
                }
            }
            if stale {
                *sent_ok = false;
                return Ok(());
            }
            match self.send_change(batch.iter().map(|p| p.op.clone()).collect())? {
                ChangeSent::Accepted => {
                    *stirred = true;
                    for planned in &batch {
                        self.after(planned, scans)?;
                    }
                }
                outcome => {
                    *sent_ok = false;
                    let problem = match &outcome {
                        ChangeSent::Looking(_) | ChangeSent::Waiting => {
                            WriteBackProblem::WaitingForNetwork
                        }
                        _ => WriteBackProblem::Failed,
                    };
                    if let ChangeSent::Failed(error) = &outcome {
                        tracing::warn!(%error, "files: a change of folders and moves was refused");
                    }
                    for planned in batch.iter().chain(&ops) {
                        let (index, rel) = planned.after.place();
                        if let Some(scan) = scans.get_mut(index) {
                            scan.report
                                .problems
                                .push(WriteBackProblemVm::new(rel, problem));
                        }
                    }
                    return Ok(());
                }
            }
        }
        if *stirred {
            self.source.replica.sync_now();
        }
        Ok(())
    }

    /// Pair a folder this device had (gone from its path) with a new folder
    /// whose files at the same names include one of them by identity: one
    /// move of the folder's own row. To another drive above the bound: the
    /// folder is created there from the content ids the server holds, and the
    /// source's entries wait for step 5.
    fn pair_dirs(scans: &mut [Scan<'_>], plan: &mut Plan) -> Result<(), FilesError> {
        // Topmost vanished folders: the highest missing ancestor of each
        // vanished file.
        let mut sources: Vec<(usize, String, Rc<Entry>)> = Vec::new();
        for (index, scan) in scans.iter().enumerate() {
            for vanished in &scan.vanished {
                let mut top: Option<&str> = None;
                let mut rel = parent_of(&vanished.seen.path);
                while !rel.is_empty() {
                    if !scan.disk.has_dir(rel) {
                        top = Some(rel);
                    }
                    rel = parent_of(rel);
                }
                let Some(top) = top else {
                    continue;
                };
                let Some(entry) = scan.tree.at(top)? else {
                    continue;
                };
                if !sources.iter().any(|(i, r, _)| *i == index && r == top) {
                    sources.push((index, top.to_owned(), entry));
                }
            }
        }
        let mut released: Vec<(usize, String)> = Vec::new();
        for (source_index, source_rel, dir) in sources {
            let source_fold = fold_path(&source_rel);
            let files: Vec<(String, Seen)> = scans[source_index]
                .vanished
                .iter()
                .filter(|v| under(&fold_path(&v.seen.path), &source_fold))
                .map(|v| (rebase(&v.seen.path, &source_rel, ""), v.seen.clone()))
                .collect();
            // A topmost new folder holding a file at each of these names, one
            // of them these bytes by identity.
            let mut found: Option<(usize, String)> = None;
            'targets: for (target_index, scan) in scans.iter().enumerate() {
                for rel in &scan.new_dirs {
                    let nested = scan
                        .new_dirs
                        .iter()
                        .any(|other| other != rel && under(&fold_path(rel), &fold_path(other)));
                    if nested || plan.claimed_dirs.contains(&(target_index, fold_path(rel))) {
                        continue;
                    }
                    // A name the walk skipped there (an excluded name, or
                    // below an excluded folder) is still on disk: it moves
                    // with its folder.
                    let disk = &scan.disk;
                    let all_named = files.iter().all(|(suffix, _)| {
                        let path = format!("{rel}{suffix}");
                        disk.file_at(&path).is_some() || disk.is_skipped(&path)
                    });
                    let any_same = files.iter().any(|(suffix, seen)| {
                        let path = format!("{rel}{suffix}");
                        match disk.file_at(&path) {
                            Some(file) => identity_of(seen, &file.sample),
                            None => {
                                disk.is_skipped(&path)
                                    && disk
                                        .skipped_sample(&path)
                                        .is_some_and(|sample| identity_of(seen, &sample))
                            }
                        }
                    });
                    if all_named && any_same {
                        found = Some((target_index, rel.clone()));
                        break 'targets;
                    }
                }
            }
            let Some((target_index, target_rel)) = found else {
                continue;
            };
            let Some(parent_id) =
                plan.parent_id(target_index, &scans[target_index], parent_of(&target_rel))?
            else {
                continue;
            };
            let target_fold = fold_path(&target_rel);
            plan.claimed_dirs
                .insert((target_index, target_fold.clone()));
            let charge = if target_index == source_index {
                1
            } else {
                // 116.1 decision 5: two row operations per carried entry.
                scans[source_index]
                    .tree
                    .descendants(&dir)?
                    .saturating_add(1)
                    .saturating_mul(2)
            };
            if charge <= CHANGE_LIMIT {
                plan.moved_sources.insert((source_index, source_fold));
                plan.ops.push(Planned {
                    op: WireOp::Move {
                        id: dir.id.clone(),
                        expected_revision: dir.revision.clone(),
                        parent_id,
                        name: leaf_of(&target_rel).to_owned(),
                        provenance: None,
                    },
                    charge,
                    after: After::MovedDir {
                        source: source_index,
                        from: source_rel,
                        target: target_index,
                        to: target_rel,
                    },
                });
                continue;
            }
            // Above the bound: the target's folders, and its files that are
            // the source's by identity, are created from what the server
            // holds — nothing goes up; the rest waits for the next pass.
            let target = &scans[target_index];
            let mut ids: HashMap<String, String> = HashMap::new();
            let top_id = ulid::Ulid::new().to_string();
            plan.ops.push(Planned {
                op: dir_create(&top_id, &parent_id, leaf_of(&target_rel)),
                charge: 1,
                after: After::Created {
                    scan: target_index,
                    rel: target_rel.clone(),
                },
            });
            ids.insert(target_fold.clone(), top_id);
            for rel in &target.disk.dirs {
                let key = fold_path(rel);
                if key == target_fold || !under(&key, &target_fold) {
                    continue;
                }
                let Some(parent) = ids.get(&fold_path(parent_of(rel))).cloned() else {
                    continue;
                };
                let id = ulid::Ulid::new().to_string();
                plan.ops.push(Planned {
                    op: dir_create(&id, &parent, leaf_of(rel)),
                    charge: 1,
                    after: After::Created {
                        scan: target_index,
                        rel: rel.clone(),
                    },
                });
                ids.insert(key, id);
            }
            for (suffix, seen) in &files {
                let rel = format!("{target_rel}{suffix}");
                let Some(file) = target.disk.file_at(&rel) else {
                    continue;
                };
                let Some(parent) = ids.get(&fold_path(parent_of(&rel))).cloned() else {
                    continue;
                };
                if !identity_of(seen, &file.sample) {
                    continue;
                }
                let id = ulid::Ulid::new().to_string();
                plan.ops.push(Planned {
                    op: WireOp::Create {
                        id: id.clone(),
                        kind: Kind::File,
                        parent_id: Some(parent),
                        name: leaf_of(&rel).to_owned(),
                        content_id: Some(seen.content_id.clone()),
                        size: Some(seen.size),
                        mtime_ms: Some(file.sample.mtime_ms()),
                        mode: None,
                        git_mode: None,
                        provenance: None,
                    },
                    charge: 1,
                    after: After::CreatedFile {
                        scan: target_index,
                        rel: file.rel.clone(),
                        entry_id: id,
                        content_id: seen.content_id.clone(),
                        sample: file.sample,
                    },
                });
            }
            released.push((target_index, target_rel));
        }
        for (index, rel) in released {
            scans[index]
                .report
                .problems
                .push(WriteBackProblemVm::new(rel, WriteBackProblem::MovedAsNew));
        }
        // A claimed target's files belong to its move (or its creates); a
        // source moved whole takes its vanished files with it. A source
        // created as new files keeps them for step 5.
        for (index, scan) in scans.iter_mut().enumerate() {
            let claimed: Vec<&String> = plan
                .claimed_dirs
                .iter()
                .filter(|(i, _)| *i == index)
                .map(|(_, rel)| rel)
                .collect();
            let moved: Vec<&String> = plan
                .moved_sources
                .iter()
                .filter(|(i, _)| *i == index)
                .map(|(_, rel)| rel)
                .collect();
            let files = &scan.disk.files;
            let in_claimed = |rel: &str| claimed.iter().any(|c| under(&fold_path(rel), c));
            scan.new_files.retain(|i| !in_claimed(&files[*i].rel));
            scan.changed.retain(|(i, _)| !in_claimed(&files[*i].rel));
            scan.new_dirs.retain(|d| !in_claimed(d));
            scan.vanished
                .retain(|v| !moved.iter().any(|m| under(&fold_path(&v.seen.path), m)));
        }
        Ok(())
    }

    /// Pair a file this device had (gone from its path) with a new file that
    /// is it by identity (a rename keeps the inode): one move.
    fn pair_files(scans: &mut [Scan<'_>], plan: &mut Plan) -> Result<(), FilesError> {
        let mut taken: HashSet<(usize, usize)> = HashSet::new();
        let mut pairs: Vec<(usize, usize, usize, usize)> = Vec::new();
        for (target_index, scan) in scans.iter().enumerate() {
            for &file_index in &scan.new_files {
                let file = &scan.disk.files[file_index];
                let found = scans.iter().enumerate().find_map(|(source_index, source)| {
                    source
                        .vanished
                        .iter()
                        .enumerate()
                        .find(|(i, v)| {
                            !taken.contains(&(source_index, *i))
                                && identity_of(&v.seen, &file.sample)
                        })
                        .map(|(i, _)| (source_index, i))
                });
                if let Some((source_index, vanished_index)) = found {
                    taken.insert((source_index, vanished_index));
                    pairs.push((target_index, file_index, source_index, vanished_index));
                }
            }
        }
        let mut moved_files: HashSet<(usize, usize)> = HashSet::new();
        let mut moved_vanished: HashSet<(usize, usize)> = HashSet::new();
        for (target_index, file_index, source_index, vanished_index) in pairs {
            let rel = scans[target_index].disk.files[file_index].rel.clone();
            // A file into a folder made in this pass waits for the next one.
            let Some(parent_id) = scans[target_index]
                .tree
                .at(parent_of(&rel))?
                .filter(|parent| parent.kind == Kind::Dir)
                .map(|parent| parent.id.clone())
            else {
                continue;
            };
            let vanished = &scans[source_index].vanished[vanished_index];
            plan.ops.push(Planned {
                op: WireOp::Move {
                    id: vanished.entry.id.clone(),
                    expected_revision: vanished.entry.revision.clone(),
                    parent_id,
                    name: leaf_of(&rel).to_owned(),
                    provenance: None,
                },
                charge: if target_index == source_index { 1 } else { 2 },
                after: After::MovedFile {
                    source: source_index,
                    target: target_index,
                    rel,
                    seen: vanished.seen.clone(),
                },
            });
            moved_files.insert((target_index, file_index));
            moved_vanished.insert((source_index, vanished_index));
        }
        for (index, scan) in scans.iter_mut().enumerate() {
            scan.new_files
                .retain(|i| !moved_files.contains(&(index, *i)));
            let mut position = 0;
            scan.vanished.retain(|_| {
                let keep = !moved_vanished.contains(&(index, position));
                position += 1;
                keep
            });
        }
        Ok(())
    }

    /// Bookkeeping of an accepted structural operation.
    fn after(&self, planned: &Planned, scans: &mut [Scan<'_>]) -> Result<(), FilesError> {
        match &planned.after {
            After::Created { scan, rel } => scans[*scan].report.created.push(rel.clone()),
            After::MovedDir {
                source,
                from,
                target,
                to,
            } => {
                let from_drive = scans[*source].drive.clone();
                let to_drive = scans[*target].drive.clone();
                let generation = scans[*target].generation.clone();
                let from_fold = fold_path(from);
                for seen in self.local.seen_in(&from_drive)? {
                    if under(&fold_path(&seen.path), &from_fold) {
                        let moved = Seen {
                            drive: to_drive.clone(),
                            path: rebase(&seen.path, from, to),
                            ..seen
                        };
                        self.moved_seen(&moved, &generation)?;
                    }
                }
                self.drop_moved_folder_holds(&from_drive, from)?;
                scans[*target]
                    .report
                    .moved
                    .push((format!("{from_drive}:{from}"), format!("{to_drive}:{to}")));
            }
            After::MovedFile {
                target, rel, seen, ..
            } => {
                let to_drive = scans[*target].drive.clone();
                self.moved_seen(
                    &Seen {
                        drive: to_drive.clone(),
                        path: rel.clone(),
                        ..seen.clone()
                    },
                    &scans[*target].generation,
                )?;
                scans[*target].report.moved.push((
                    format!("{}:{}", seen.drive, seen.path),
                    format!("{to_drive}:{rel}"),
                ));
            }
            After::CreatedFile {
                scan,
                rel,
                entry_id,
                content_id,
                sample,
            } => {
                let drive = scans[*scan].drive.clone();
                let generation = scans[*scan].generation.clone();
                let now = self.now();
                let row = Row {
                    entry_id: entry_id.clone(),
                    drive: drive.clone(),
                    content_id: content_id.clone(),
                    revision: String::new(),
                    at_ms: now,
                    last_used_ms: Some(now),
                    synced_at_ms: Some(now),
                    local_origin: true,
                    pinned: false,
                    release_at_ms: None,
                    size_bytes: Some(sample.size),
                    fetch_tmp: None,
                    fetch_done: None,
                };
                if self.local.upsert_in(&row, &generation)? {
                    self.record_sample(entry_id, &drive, rel, content_id, sample, &generation)?;
                }
                scans[*scan].report.created.push(rel.clone());
            }
        }
        Ok(())
    }

    /// Step 4's candidates: each new or changed file the gate calls settled,
    /// read once under tier 4. A changed file whose bytes are still the ones
    /// this device had is recorded, not sent.
    fn settled_puts(
        &self,
        scan: &mut Scan<'_>,
        gate: &mut StabilityGate,
        waited: &HashMap<PathBuf, (FileSample, String)>,
        now: i64,
        structure_ok: bool,
    ) -> Result<Vec<PutItem>, FilesError> {
        let mut puts = Vec::new();
        let candidates: Vec<(usize, Option<Entry>)> = scan
            .changed
            .iter()
            .map(|(i, entry)| (*i, Some(entry.clone())))
            .chain(scan.new_files.iter().map(|i| (*i, None)))
            .collect();
        // Files this device knows, by where they lie now: another thread may
        // have moved one here since the walk, or a file waits here for its
        // place. Such a file is no change of the entry the drive has here, and
        // no new one.
        let mut known: HashMap<String, Vec<Seen>> = HashMap::new();
        if !candidates.is_empty() {
            for seen in self.local.seen_in(&scan.drive)? {
                known.entry(fold_path(&seen.path)).or_default().push(seen);
            }
        }
        for (index, entry) in candidates {
            let file = &scan.disk.files[index];
            let as_it_waited = waited
                .get(&file.abs)
                .filter(|(sample, _)| *sample == file.sample);
            match gate.is_stable(&file.abs, now) {
                StabilityVerdict::Stable => {}
                // It was quiet when it began to wait, and nobody wrote it since.
                StabilityVerdict::Settling { .. }
                    if as_it_waited.is_some() && !open_writer_veto(&file.abs, &file.sample) =>
                {
                    gate.forget(&file.abs);
                }
                StabilityVerdict::Settling { .. } => {
                    scan.report.settling.push(file.rel.clone());
                    continue;
                }
                StabilityVerdict::Vanished
                | StabilityVerdict::Dataless
                | StabilityVerdict::Excluded => continue,
            }
            let Some(sample) = FileSample::of(&file.abs).ok().flatten() else {
                continue;
            };
            // What the walk found is judged, and as what it was judged: with
            // another file there by now, or another entry, the next pass looks.
            let moved_on = match &entry {
                Some(entry) => !self.lies_at(&scan.drive, &entry.id, &file.rel),
                None => false,
            };
            let anothers = known.get(&fold_path(&file.rel)).is_some_and(|there| {
                there.iter().any(|seen| {
                    entry.as_ref().is_none_or(|entry| entry.id != seen.entry_id)
                        && identity_of(seen, &sample)
                        && self.is_live(&seen.entry_id)
                })
            });
            if sample != file.sample || moved_on {
                scan.report.settling.push(file.rel.clone());
                continue;
            }
            // It may wait for its place for good, and is not one that is
            // missing: it holds back no delete.
            if anothers {
                let line = WriteBackProblemVm::new(&file.rel, WriteBackProblem::MovedElsewhere);
                scan.report.problems.push(line);
                continue;
            }
            let mut content_id = as_it_waited.map(|(_, content_id)| content_id.clone());
            if let Some(entry) = &entry {
                content_id = content_id.or_else(|| content_of(&file.abs, &sample));
                let Some(content_id) = content_id.clone() else {
                    scan.report.settling.push(file.rel.clone());
                    continue;
                };
                let queued = self.queue.load()?;
                let had = entry.content_id.as_deref() == Some(content_id.as_str())
                    || self
                        .local
                        .seen(&entry.id)?
                        .is_some_and(|seen| seen.content_id == content_id)
                    || queued.iter().any(|put| {
                        // On its way as a copy, of which the ledger says nothing yet.
                        put.conflict_of.as_deref() == Some(entry.id.as_str())
                            && put.content_id == content_id
                    });
                if had {
                    self.record_sample(
                        &entry.id,
                        &scan.drive,
                        &file.rel,
                        &content_id,
                        &sample,
                        &scan.generation,
                    )?;
                    continue;
                }
                if queued.iter().any(|put| {
                    put.content_id == content_id
                        && put.refused.as_deref() == Some(crate::put::ALREADY_COPIED)
                        && (put.entry_id() == entry.id
                            || matches!(
                                &put.op,
                                PendingOp::Create { parent_id, name, .. }
                                    if *parent_id == entry.parent_id
                                        && name_fold(name) == entry.name_fold
                            ))
                }) {
                    continue;
                }
            } else if !structure_ok && scan.tree.at(parent_of(&file.rel))?.is_none() {
                continue;
            }
            puts.push(PutItem {
                drive: scan.drive.clone(),
                generation: scan.generation.clone(),
                rel: file.rel.clone(),
                abs: file.abs.clone(),
                sample,
                entry,
                as_copy: false,
                content_id,
            });
        }
        Ok(puts)
    }

    /// Upload and name one file; what became of it.
    pub(crate) fn put_one(
        &self,
        item: PutItem,
        report: &mut DriveWriteBack,
        cards: &Cards,
    ) -> Result<Went, FilesError> {
        let PutItem {
            drive,
            generation,
            rel,
            abs,
            sample,
            entry,
            as_copy,
            content_id,
        } = item;
        if self.awaits_file_list(&drive)? {
            return Ok(Went::ListUnavailable);
        }
        let content = content_id.as_deref();
        let planned = match &entry {
            Some(entry) if as_copy => self
                .conflict_copy_op(entry)
                .map(|(op, of)| (drive.clone(), op, of)),
            Some(entry) => self
                .over_what_waits(entry, (&drive, &rel), (&abs, content))
                .map(|(op, of)| (drive.clone(), op, of)),
            None => self
                .plan(&Target::Path {
                    drive: drive.clone(),
                    path: rel.clone(),
                })
                .map(|(drive, op)| (drive, op, None)),
        };
        // Judged as a new one, and by now the drive has a file there: another
        // device's, which is not this one's to replace. The next pass sees both.
        if entry.is_none() && matches!(planned, Ok((_, PendingOp::Replace { .. }, _))) {
            report.settling.push(rel);
            return Ok(Went::Not);
        }
        let (drive, op, conflict_of) = match planned {
            Ok(planned) => planned,
            Err(FilesError::NoFileList(_)) => return Ok(Went::ListUnavailable),
            Err(error) => {
                tracing::warn!(%error, "files: a put could not be planned");
                report
                    .problems
                    .push(WriteBackProblemVm::new(&rel, WriteBackProblem::Failed));
                return Ok(Went::Not);
            }
        };
        let after_a_save = |report: &mut DriveWriteBack| {
            report
                .problems
                .push(WriteBackProblemVm::new(&rel, WriteBackProblem::AfterASave));
            let content_id = content_id.clone();
            Went::Waits(content_id.or_else(|| content_of(&abs, &sample)))
        };
        // One copy at a time: what becomes of the one on its way is waited for, and
        // this file, written again meanwhile, is looked at after it.
        let is_after_a_copy = conflict_of.as_deref().map(|of| self.has_copy_under_way(of));
        match is_after_a_copy {
            None | Some(Ok(false)) => {}
            Some(Ok(true)) => return Ok(after_a_save(report)),
            Some(Err(error)) => {
                tracing::warn!(%error, "files: a put could not be planned");
                report
                    .problems
                    .push(WriteBackProblemVm::new(&rel, WriteBackProblem::Failed));
                return Ok(Went::Not);
            }
        }
        // Never mint a second conflict copy of the same bytes from the same place.
        if let (Some(of), Some(entry)) = (conflict_of.as_deref(), entry.as_ref()) {
            let cid = content_id.clone().or_else(|| content_of(&abs, &sample));
            if let Some(cid) = cid.as_deref() {
                let queued = self.queue.load()?;
                let existing = match self.existing_conflict_copy(
                    &drive,
                    &entry.parent_id,
                    &entry.name,
                    cid,
                    &queued,
                    None,
                    None,
                ) {
                    Ok(existing) => existing,
                    Err(FilesError::NoFileList(_)) => return Ok(Went::ListUnavailable),
                    Err(error) => return Err(error),
                };
                if let Some(found) = existing {
                    return match found {
                        crate::put::FoundCopy::Live(copy_entry) => {
                            let existing_copy = crate::queue::Pending {
                                request_id: String::new(),
                                drive: drive.clone(),
                                op: PendingOp::Create {
                                    entry_id: copy_entry.id.clone(),
                                    parent_id: copy_entry.parent_id.clone(),
                                    name: copy_entry.name.clone(),
                                },
                                content_id: cid.to_owned(),
                                size: sample.size,
                                mtime_ms: None,
                                body: None,
                                conflict_of: Some(of.to_owned()),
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
                            self.record_conflict_copy_guard(of, &existing_copy)?;
                            self.place_after_conflict(of, &existing_copy)?;
                            Ok(Went::Accepted)
                        }
                        crate::put::FoundCopy::Queued => Ok(after_a_save(report)),
                        crate::put::FoundCopy::Persisted => {
                            report.problems.push(WriteBackProblemVm {
                                sentence: ALREADY_COPIED_SENTENCE.to_owned(),
                                ..WriteBackProblemVm::new(&rel, WriteBackProblem::Failed)
                            });
                            Ok(Went::Not)
                        }
                    };
                }
            }
        }
        // A copy planned before any send (no base known): what this device
        // has at the path is the original's place here, so the copy's bytes
        // can leave it once the server takes them (119.3).
        if let Some(of) = &conflict_of {
            if self.local.seen(of)?.is_none() {
                if let Some(content_id) = content_of(&abs, &sample) {
                    self.record_sample(of, &drive, &rel, &content_id, &sample, &generation)?;
                }
            }
        }
        let planned_copy = conflict_of.clone();
        let words = self.is_the_editors(&op, (&drive, &rel), content)?;
        // Tier 4: the bytes that went up are the file only if its identity
        // did not move between the first read and the last part.
        let still = || matches!(FileSample::of(&abs), Ok(Some(now)) if now == sample);
        let mut progress = |step: Progress| {
            let mut cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
            let card = cards
                .entry(drive.clone())
                .or_insert_with(|| WriteBackVm::empty(&self.at.domain, &drive));
            card.uploading = (step.done < step.total).then(|| UploadingVm {
                path: rel.clone(),
                done: step.done,
                total: step.total,
                sentence: UPLOADING_SENTENCE.to_owned(),
            });
        };
        if self.awaits_file_list(&drive)? {
            return Ok(Went::ListUnavailable);
        }
        let put = if as_copy {
            self.put_planned_copy(
                &abs,
                drive.clone(),
                op,
                conflict_of,
                words.0,
                &mut progress,
                &still,
            )
        } else {
            self.put_from_folder(
                (&abs, content),
                drive.clone(),
                op,
                conflict_of,
                words,
                &mut progress,
                &still,
            )
        };
        let put = match put {
            Ok(put) => put,
            Err(FilesError::NoFileList(_)) => return Ok(Went::ListUnavailable),
            Err(FilesError::Changed { waiting: true, .. } | FilesError::Exists(_)) => {
                return Ok(after_a_save(report));
            }
            // It cannot take the file's place at all, and the person can do something about it.
            Err(FilesError::Marked(why)) => {
                let is_nobodys = why == crate::editor::NOBODY;
                let kept = || crate::editor::NOBODY_AND_KEPT.to_owned();
                report.problems.push(WriteBackProblemVm {
                    sentence: if is_nobodys { kept() } else { why },
                    ..WriteBackProblemVm::new(&rel, WriteBackProblem::Failed)
                });
                return Ok(Went::Not);
            }
            Err(error) => {
                tracing::warn!(%error, "files: a put failed");
                report
                    .problems
                    .push(WriteBackProblemVm::new(&rel, WriteBackProblem::Failed));
                return Ok(Went::Not);
            }
        };
        // A conflict copy keeps the person's bytes as a new entry, and the
        // put placed it in the folder (beside the path, the server's
        // revision at the path); a waiting copy is still the original's
        // file here.
        let seen_entry = match &put.outcome {
            PutOutcome::ConflictCopy { .. } => None,
            PutOutcome::Refused { reason } if reason == crate::put::FOLDER_AT_NAME => None,
            PutOutcome::Queued | PutOutcome::Sent | PutOutcome::Refused { .. } => {
                Some(planned_copy.unwrap_or_else(|| put.entry_id.clone()))
            }
            _ => Some(put.entry_id.clone()),
        };
        let went = match put.outcome {
            PutOutcome::Accepted
            | PutOutcome::ConflictCopy { .. }
            | PutOutcome::Recreated { .. } => {
                report.uploaded.push(rel.clone());
                Went::Accepted
            }
            PutOutcome::Queued | PutOutcome::Sent => {
                report.problems.push(WriteBackProblemVm::new(
                    &rel,
                    WriteBackProblem::WaitingForNetwork,
                ));
                Went::Not
            }
            PutOutcome::Refused { reason } => {
                let line = if reason == crate::put::FOLDER_AT_NAME {
                    WriteBackProblemVm::new(&rel, WriteBackProblem::NameRefused)
                } else if reason == crate::put::ALREADY_COPIED {
                    WriteBackProblemVm {
                        sentence: ALREADY_COPIED_SENTENCE.to_owned(),
                        ..WriteBackProblemVm::new(&rel, WriteBackProblem::Failed)
                    }
                } else {
                    WriteBackProblemVm::new(&rel, WriteBackProblem::Failed)
                };
                report.problems.push(line);
                Went::Not
            }
            // Its folder became `temp` meanwhile: it stays here, and is no problem.
            PutOutcome::Dropped(Dropped::StaysHere) => return Ok(Went::Not),
            PutOutcome::Dropped(Dropped::SourceGone | Dropped::SourceChanged) => {
                report.problems.push(WriteBackProblemVm::new(
                    &rel,
                    WriteBackProblem::ChangedWhileUploading,
                ));
                return Ok(Went::Not);
            }
        };
        if let Some(seen_entry) = seen_entry {
            self.record_sample(
                &seen_entry,
                &drive,
                &rel,
                &put.content_id,
                &sample,
                &generation,
            )?;
            // What this device has there is known again.
            if self.local.own_save(&seen_entry)?.is_some() {
                self.local.set_own_save(&seen_entry, None)?;
            }
        }
        Ok(went)
    }

    /// Whether keeper's own editor alone wrote what a changed file `holds`, since it was what
    /// the drive has; and whether it wrote that at all, over whosever text.
    fn is_the_editors(
        &self,
        op: &PendingOp,
        (drive, rel): (&str, &str),
        holds: Option<&str>,
    ) -> Result<(bool, bool), FilesError> {
        let PendingOp::Replace {
            entry_id,
            expected_revision,
            ..
        } = op
        else {
            return Ok((false, false));
        };
        let folder = self.local.drive(drive)?.and_then(|row| row.folder);
        let (Some(folder), Some(holds)) = (folder, holds) else {
            return Ok((false, false));
        };
        let had = self.led_from(entry_id, expected_revision)?;
        let written =
            had.is_some_and(|had| crate::editor::is_the_editors(&folder, rel, &had, holds));
        Ok((written, crate::editor::is_typed(&folder, rel, holds)))
    }

    /// The text from which the editor has to have led file `id` on for its words to be its
    /// person's own, where the next put goes over revision `base` of it: what this device had
    /// there, unless that is a save nobody accepted yet and nobody knows for the person's own;
    /// then a save that was let go of unsent and was their own itself; then what the drive has,
    /// while that is still `base`.
    fn led_from(&self, id: &str, base: &str) -> Result<Option<String>, FilesError> {
        if let Some(seen) = self.local.seen(id)? {
            let is_unsent = self.local.row(id)?.is_some_and(|row| {
                row.local_origin && row.synced_at_ms.is_none() && row.content_id == seen.content_id
            });
            // What waits behind another file is let go of by nobody: the queue itself says it.
            let is_own = |put: &crate::queue::Pending| {
                put.written && put.entry_id() == id && put.content_id == seen.content_id
            };
            if !is_unsent || self.queue.load()?.iter().any(is_own) {
                return Ok(Some(seen.content_id));
            }
        }
        if let Some(own) = self.local.own_save(id)? {
            return Ok(Some(own));
        }
        let entry = self.entry(id)?.filter(|entry| entry.revision == base);
        Ok(entry.and_then(|entry| entry.content_id))
    }

    /// Whether a conflict copy of the entry `of` waits here and nobody knows yet
    /// what becomes of it. One that was refused is no reason to wait.
    pub(crate) fn has_copy_under_way(&self, of: &str) -> Result<bool, FilesError> {
        for put in self.queue.load()? {
            let is_open = put.refused.is_none() && !put.is_refused_for_good();
            if put.conflict_of.as_deref() == Some(of) && is_open && !self.is_lost(&put)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// [`Files::base_of`] of the changed file at `abs`, after a save that the
    /// server refused for good and that is in its way was set aside
    /// ([`Files::set_refused_aside`]).
    fn over_what_waits(
        &self,
        entry: &Entry,
        (drive, rel): (&str, &str),
        (abs, content): (&Path, Option<&str>),
    ) -> Result<(PendingOp, Option<String>), FilesError> {
        let planned = self.base_of(entry, None)?;
        let Some(content) = content else {
            return Ok(planned);
        };
        let (_, typed) = self.is_the_editors(&planned.0, (drive, rel), Some(content))?;
        match self.set_refused_aside((drive, &planned.0), (abs, content), typed)? {
            Some(base) => self.base_of(entry, Some(base)),
            None => Ok(planned),
        }
    }

    /// The operation that writes a changed file of `entry`, based on the
    /// revision its bytes came from: a waiting replace's base, the
    /// manifest's revision while it still holds the bytes this device had,
    /// or the fetched revision (a stale one comes back as a conflict copy);
    /// with none known, the one of a save that was set `aside` for it, else a
    /// conflict copy beside it.
    fn base_of(
        &self,
        entry: &Entry,
        aside: Option<String>,
    ) -> Result<(PendingOp, Option<String>), FilesError> {
        if self.awaits_file_list_key(&entry.drive_key)? {
            return Err(self.no_file_list_key(&entry.drive_key));
        }
        let replace = |expected_revision: String| PendingOp::Replace {
            entry_id: entry.id.clone(),
            expected_revision,
            parent_id: entry.parent_id.clone(),
            name: entry.name.clone(),
        };
        if let Some(base) = self.waiting_places()?.replaces.remove(&entry.id) {
            return Ok((replace(base), None));
        }
        let had = self
            .local
            .seen(&entry.id)?
            .is_some_and(|seen| entry.content_id.as_deref() == Some(seen.content_id.as_str()));
        if had {
            return Ok((replace(entry.revision.clone()), None));
        }
        if let Some(row) = self.local.row(&entry.id)? {
            if !row.revision.is_empty() {
                return Ok((replace(row.revision), None));
            }
        }
        if let Some(base) = aside {
            return Ok((replace(base), None));
        }
        self.conflict_copy_op(entry)
    }

    /// The operation that makes a conflict copy beside the file of `entry`.
    fn conflict_copy_op(&self, entry: &Entry) -> Result<(PendingOp, Option<String>), FilesError> {
        let taken: Vec<String> = self
            .children(&entry.parent_id)?
            .into_iter()
            .map(|child| child.name_fold)
            .collect();
        let stamp = keeper_paths::conflict_stamp(self.now());
        let name = keeper_files_api::names::conflict_copy_name(
            &entry.name,
            &stamp,
            &self.source.client,
            &taken,
        )
        .ok_or_else(|| FilesError::Storage(format!("no free conflict name for {}", entry.name)))?;
        Ok((
            PendingOp::Create {
                entry_id: ulid::Ulid::new().to_string(),
                parent_id: entry.parent_id.clone(),
                name,
            },
            Some(entry.id.clone()),
        ))
    }

    /// Step 5: what this device had and the person deleted, once the rest of
    /// the pass was accepted. Never when the manifest no longer holds the
    /// bytes this device had, or a put of the entry waits.
    ///
    /// A file still on disk where no walk looks is kept, and named. A folder
    /// no walk may list (a volume root's `.Trashes`) cannot be searched; a
    /// missing file may have been moved into it only when this user may put
    /// a name into it, only on its own disk, and only when its change time
    /// moved since a pass that found nothing of this device's missing from
    /// that disk (`whole`, after the one before it saw the same time). Such
    /// files are kept, and the folder is named; every other delete goes.
    fn deletes(
        &self,
        scans: &mut [Scan<'_>],
        stirred: &mut bool,
        holding: &mut Holding,
        mut whole: bool,
    ) -> Result<(), FilesError> {
        let waiting = self.waiting_places()?;
        let ids_of: Vec<Vec<Identity>> = scans
            .iter()
            .map(|scan| {
                scan.vanished
                    .iter()
                    .map(|vanished| scan.disk.identity(&vanished.seen))
                    .collect()
            })
            .collect();
        let wanted: HashSet<Identity> = ids_of.iter().flatten().copied().collect();
        let Some(skipped) = held_where_skipped(scans, &wanted, &mut holding.found) else {
            for scan in scans.iter_mut() {
                scan.report.undeleted = scan.vanished.len();
            }
            return Ok(());
        };
        #[cfg(test)]
        self.seam
            .reads
            .fetch_add(skipped.reads, std::sync::atomic::Ordering::SeqCst);
        let mut clean: HashMap<(u64, u64), Option<i128>> = HashMap::new();
        for (_, blind) in &skipped.blind {
            let key = (blind.stamp.dev, blind.stamp.ino);
            if blind.stamp.writable && !clean.contains_key(&key) {
                clean.insert(key, self.local.blind_clean(key.0, key.1)?);
            }
        }
        let unexplained: Vec<Identity> = wanted
            .iter()
            .filter(|id| !skipped.kept.contains(id))
            .copied()
            .collect();
        let mut maybe_inside: HashSet<Identity> = HashSet::new();
        for (index, blind) in &skipped.blind {
            let key = (blind.stamp.dev, blind.stamp.ino);
            if !blind.stamp.writable
                || clean.get(&key).copied().flatten() == Some(blind.stamp.ctime_ns)
            {
                continue;
            }
            let inside: Vec<Identity> = unexplained
                .iter()
                .filter(|id| id.dev == blind.stamp.dev)
                .copied()
                .collect();
            if inside.is_empty() {
                continue;
            }
            maybe_inside.extend(inside);
            if let Some(scan) = scans.get_mut(*index) {
                scan.report.unlooked = true;
                if !scan.report.problems.iter().any(|line| {
                    line.path == blind.rel && line.problem == WriteBackProblem::Unlistable
                }) {
                    scan.report.problems.push(WriteBackProblemVm::new(
                        &blind.rel,
                        WriteBackProblem::Unlistable,
                    ));
                }
                if !scan
                    .disk
                    .shut_folders
                    .iter()
                    .any(|(path, _)| path == &blind.rel)
                {
                    scan.disk
                        .shut_folders
                        .push((blind.rel.clone(), "folder cannot be listed".to_owned()));
                }
            }
        }
        let drive_keys: Vec<String> = scans
            .iter()
            .map(|scan| keeper_files_api::ids::drive_key(&self.at.domain, &scan.drive))
            .collect();
        let mut gone: HashSet<Identity> = HashSet::new();
        for (scan, ids) in scans.iter_mut().zip(&ids_of) {
            if self.awaits_file_list(&scan.drive)? {
                whole = false;
                continue;
            }
            let mut ops: Vec<(WireOp, String, Option<Identity>)> = Vec::new();
            let mut ids_gone: HashSet<String> = HashSet::new();
            for (vanished, id) in scan.vanished.iter().zip(ids) {
                // Still on disk where no walk looks: kept, though no move
                // can say where.
                if skipped.kept.contains(id) {
                    scan.report.problems.push(WriteBackProblemVm::new(
                        &vanished.seen.path,
                        WriteBackProblem::KeptOnDisk,
                    ));
                    continue;
                }
                if maybe_inside.contains(id) {
                    scan.report.unlooked = true;
                    continue;
                }
                let Some(entry) = self
                    .entry(&vanished.entry.id)?
                    .filter(|entry| entry.lifecycle == Lifecycle::Live)
                else {
                    continue;
                };
                if entry.content_id.as_deref() != Some(vanished.seen.content_id.as_str())
                    || waiting.replaces.contains_key(&entry.id)
                {
                    continue;
                }
                // The uploads between the walk and this may take long. keeper
                // may have let go of the file meanwhile, or fetched it again,
                // and the person may have taken it back out of the trash.
                if self.local.seen(&entry.id)?.as_ref() != Some(&vanished.seen)
                    || !scan.disk.still_gone(&vanished.seen.path)
                {
                    continue;
                }
                // Moved elsewhere since the drive was read: a deletion never
                // overrides that either.
                let (drive, path) = match self.path_of(&entry) {
                    Ok(place) => place,
                    Err(FilesError::Row(_)) if self.awaits_file_list(&scan.drive)? => {
                        whole = false;
                        ops.clear();
                        break;
                    }
                    Err(error) => return Err(error),
                };
                if drive != scan.drive || fold_path(&path) != fold_path(&vanished.seen.path) {
                    continue;
                }
                ids_gone.insert(entry.id.clone());
                ops.push((delete_op(&entry), vanished.seen.path.clone(), Some(*id)));
            }
            if ops.is_empty() {
                continue;
            }
            // A folder gone from disk goes too when everything live in it
            // goes with it (a file that was never here keeps its folder).
            let mut candidates: Vec<String> = Vec::new();
            for (_, path, _) in &ops {
                let mut rel = parent_of(path);
                while !rel.is_empty() {
                    if !scan.disk.has_dir(rel)
                        && !scan.disk.has_skipped_under(rel)
                        && !candidates.iter().any(|c| c == rel)
                    {
                        candidates.push(rel.to_owned());
                    }
                    rel = parent_of(rel);
                }
            }
            candidates.sort_by_key(|rel| std::cmp::Reverse(rel.matches('/').count()));
            for rel in candidates {
                let Some(dir) = scan.tree.at(&rel)? else {
                    continue;
                };
                let empty = scan
                    .tree
                    .children(&dir)?
                    .is_none_or(|children| children.iter().all(|child| ids_gone.contains(child)));
                if empty {
                    ids_gone.insert(dir.id.clone());
                    ops.push((delete_op(&dir), rel, None));
                }
            }
            let mut owed = ops.len();
            for batch in ops.chunks(CHANGE_LIMIT) {
                #[cfg(test)]
                if let Some(hook) = &self.seam.before_delete {
                    hook(self);
                }
                // Absence licenses a delete only while the folder is still
                // the one walked and every bound drive's list is still whole:
                // a scan older than either is dropped.
                let granted = self
                    .source
                    .replica
                    .granted("files_entries", crate::DRIVE_VARIABLE)?;
                let all_listed = drive_keys
                    .iter()
                    .all(|key| granted.iter().any(|unit| unit == key));
                if !self.still_bound(scan)? || !all_listed {
                    whole = false;
                    break;
                }
                match self.send_change(batch.iter().map(|(op, _, _)| op.clone()).collect())? {
                    ChangeSent::Accepted => {
                        *stirred = true;
                        owed -= batch.len();
                        for (op, path, id) in batch {
                            self.local.forget_seen(op.id())?;
                            self.local.delete_row(op.id())?;
                            scan.report.deleted.push(path.clone());
                            gone.extend(*id);
                        }
                    }
                    ChangeSent::Looking(_) | ChangeSent::Waiting => {
                        scan.report.undeleted = owed;
                        return Ok(());
                    }
                    ChangeSent::Failed(error) => {
                        tracing::warn!(%error, "files: a delete was refused");
                        scan.report.undeleted = owed;
                        return Ok(());
                    }
                }
            }
        }
        // A folder's change time is recorded as clean only when it held
        // since the last pass, every bound folder was walked whole, and
        // nothing this device had on its disk is missing now: a file moved
        // into it before then is missing now, one moved after moves it.
        for (_, blind) in &skipped.blind {
            let key = (blind.stamp.dev, blind.stamp.ino);
            let steady = holding.stamps.get(&key) == Some(&blind.stamp.ctime_ns);
            let missing = unexplained
                .iter()
                .any(|id| id.dev == blind.stamp.dev && !gone.contains(id));
            if whole
                && blind.stamp.writable
                && steady
                && !missing
                && clean.get(&key).copied().flatten() != Some(blind.stamp.ctime_ns)
            {
                self.local
                    .set_blind_clean(key.0, key.1, blind.stamp.ctime_ns)?;
            }
        }
        holding.stamps = skipped
            .blind
            .iter()
            .map(|(_, blind)| ((blind.stamp.dev, blind.stamp.ino), blind.stamp.ctime_ns))
            .collect();
        Ok(())
    }

    /// Send one `files.change` and read its receipt.
    pub(crate) fn send_change(&self, operations: Vec<WireOp>) -> Result<ChangeSent, FilesError> {
        let request_id = ulid::Ulid::new().to_string();
        let payload = json!({ "operations": operations });
        Ok(match self.ask("files.change", &request_id, payload)? {
            Err(answer) if unreachable(&answer) => ChangeSent::Waiting,
            // Whatever the server's trouble with it: the files beside it need not wait.
            Err(answer) => ChangeSent::Failed(word_of(&answer.into())),
            Ok(Delivered::Looking(why)) => ChangeSent::Looking(why),
            Ok(Delivered::NotSent | Delivered::Unreached | Delivered::Unseen) => {
                ChangeSent::Waiting
            }
            Ok(Delivered::Receipt(row)) => match row.outcome {
                Outcome::Accepted => ChangeSent::Accepted,
                outcome => {
                    ChangeSent::Failed(format!("{outcome:?}: {}", row.reason.unwrap_or_default()))
                }
            },
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::{
        os_metadata, walk, Disk, ExcludeSet, Excludes, WriteBackProblem, APPLEDOUBLE_MAGIC,
        DS_STORE_MAGIC, UNLISTABLE_SENTENCE,
    };
    use crate::folder::DirHandle;
    use crate::live_tree::tests::Manifest;

    /// On a case-insensitive disk keeper's own folder may be listed as
    /// `.Keeper-Sync` (a folder of that name was there first): the walk
    /// leaves it out all the same. A case-sensitive disk lists it alone
    /// only when the real `.keeper-sync` is not beside it.
    #[test]
    fn the_walk_leaves_keepers_own_folder_out_under_any_case() {
        let folder = tempfile::TempDir::new().expect("folder");
        std::fs::create_dir_all(folder.path().join(".Keeper-Sync")).expect("own");
        std::fs::write(folder.path().join(".Keeper-Sync/folder.0.json"), b"{}").expect("marker");
        std::fs::write(folder.path().join("a.txt"), b"a").expect("a");
        let empty = Manifest::empty();
        let tree = empty.tree();
        let excludes = Excludes::new(ExcludeSet::new(&[]).expect("excludes"));
        let disk = walk(
            DirHandle::open(folder.path()).expect("open"),
            &excludes,
            &tree,
        )
        .expect("the drive is read");
        let files: Vec<&str> = disk.files.iter().map(|file| file.rel.as_str()).collect();
        assert_eq!(files, vec!["a.txt"], "keeper's own folder is not walked");
        assert!(disk.dirs.is_empty(), "nor listed as a folder to create");
    }

    /// Only the closed list is the system's own, told by what each holds:
    /// a `.DS_Store` that begins as Finder's, an AppleDouble `._name` that
    /// begins with its magic, an empty `Icon\r`. The same names holding
    /// anything else are a person's files, and so are an excluded name, a
    /// `._name`'s `name`, and a folder called `.DS_Store`: each keeps the
    /// folder.
    #[test]
    fn only_the_systems_own_files_count_as_nothing_in_a_folder() {
        let finder = [DS_STORE_MAGIC, b"\x00\x00\x10\x00rest"].concat();
        let double = [APPLEDOUBLE_MAGIC, b"\x00\x02\x00\x00rest"].concat();
        let own = |files: &[(&str, &[u8])], dirs: &[&str]| {
            let folder = tempfile::TempDir::new().expect("folder");
            for (name, bytes) in files {
                std::fs::write(folder.path().join(name), bytes).expect("file");
            }
            for name in dirs {
                std::fs::create_dir(folder.path().join(name)).expect("dir");
            }
            let dir = DirHandle::open(folder.path()).expect("open");
            let (items, _) = dir.items().expect("items");
            os_metadata(&dir, &items).is_some()
        };
        assert!(own(
            &[
                (".DS_Store", &finder),
                ("Icon\r", b""),
                ("._d.md", &double),
                ("._.DS_Store", &double),
            ],
            &[]
        ));
        assert!(own(&[], &[]), "an empty folder holds nothing either");
        assert!(
            !own(&[("._todo", b"my real notes")], &[]),
            "a person's file named like AppleDouble"
        );
        assert!(!own(&[("._x", b"\x00\x05")], &[]), "a magic cut short");
        assert!(!own(&[(".DS_Store", b"finder")], &[]), "not Finder's");
        assert!(!own(&[("Icon\r", b"icon")], &[]), "an icon with bytes");
        assert!(
            !own(&[("._d.md", &double), ("d.md", b"d")], &[]),
            "its file is there"
        );
        assert!(
            !own(&[(".DS_Store", &finder)], &["node_modules"]),
            "an excluded folder is not the system's"
        );
        assert!(!own(&[(".DS_Store", &finder), ("draft~", b"d")], &[]));
        assert!(!own(&[("x.part", b"p")], &[]));
        assert!(!own(&[("Icon", b"")], &[]), "only `Icon\\r`");
        assert!(!own(&[], &[".DS_Store"]), "a folder of that name");
    }

    /// A walk holds few folders open however wide or deep the tree: 600
    /// folders side by side and a chain 100 deep, under a descriptor limit
    /// far below either, are walked whole. nextest runs each test in its
    /// own process, so the limit is this test's alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_walk_holds_few_folders_open_however_wide_or_deep() {
        use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
        let folder = tempfile::TempDir::new().expect("folder");
        for wide in 0..600 {
            let dir = folder.path().join(format!("wide/w{wide}"));
            std::fs::create_dir_all(&dir).expect("wide");
            std::fs::write(dir.join("f.txt"), b"f").expect("file");
        }
        let mut deep = folder.path().join("deep");
        for _ in 0..100 {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).expect("deep");
        std::fs::write(deep.join("bottom.txt"), b"b").expect("bottom");
        let empty = Manifest::empty();
        let tree = empty.tree();
        let excludes = Excludes::new(ExcludeSet::new(&[]).expect("excludes"));
        let open = std::fs::read_dir("/proc/self/fd").expect("fds").count();
        let limit = u64::try_from(open + 48).expect("limit");
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(limit),
                maximum: getrlimit(Resource::Nofile).maximum,
            },
        )
        .expect("lower the limit");
        let disk = walk(
            DirHandle::open(folder.path()).expect("open"),
            &excludes,
            &tree,
        )
        .expect("the drive is read");
        assert!(!disk.incomplete, "every folder was listed");
        assert_eq!(disk.dirs.len(), 1 + 600 + 1 + 100);
        assert_eq!(disk.files.len(), 601);
        assert!(disk
            .files
            .iter()
            .any(|file| file.rel.ends_with("/d/bottom.txt")));
    }

    /// A folder that disappeared or changed mid-walk (`NotFound` / `Other`)
    /// marks the walk incomplete so deletions wait for a retry, without
    /// falsely naming the folder unlistable on the drive card.
    #[test]
    fn transient_walk_errors_hold_deletions_without_naming_the_folder_unlistable() {
        let mut disk = Disk::default();
        disk.shut("Gone", &std::io::Error::from(std::io::ErrorKind::NotFound));
        disk.shut(
            "Moved",
            &std::io::Error::other("a folder changed while it was walked"),
        );
        assert!(disk.incomplete);
        assert_eq!(disk.unlisted, vec!["Gone".to_owned(), "Moved".to_owned()]);
        assert!(disk.problems.is_empty(), "transient errors are not named");
        assert!(
            disk.shut_folders.is_empty(),
            "transient errors are not warned"
        );
        assert!(!disk.root_unlisted);

        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        disk.shut("Locked", &denied);
        disk.shut("Locked", &denied);
        assert_eq!(disk.problems.len(), 1);
        assert_eq!(disk.problems[0].path, "Locked");
        assert_eq!(disk.problems[0].problem, WriteBackProblem::Unlistable);
        assert_eq!(disk.problems[0].sentence, UNLISTABLE_SENTENCE);
        assert_eq!(disk.shut_folders.len(), 1);
        assert_eq!(disk.shut_folders[0].0, "Locked");

        disk.shut("", &denied);
        assert!(disk.root_unlisted);
        assert_eq!(
            disk.problems.len(),
            1,
            "drive root uses the card warning rather than an empty-path problem"
        );
    }

    #[cfg(unix)]
    struct RestoreMode(std::path::PathBuf);

    #[cfg(unix)]
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    /// Both `000` (unopenable) and `444` (readable but unsearchable, so `statat`
    /// fails with `EACCES`) subfolders are named `Unlistable` on the walk while
    /// readable siblings still walk cleanly.
    #[cfg(unix)]
    #[test]
    fn walk_names_unreadable_and_unsearchable_subfolders_unlistable() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::TempDir::new().expect("folder");
        let locked = folder.path().join("Locked");
        let noexec = folder.path().join("NoExec");
        let _restore_locked = RestoreMode(locked.clone());
        let _restore_noexec = RestoreMode(noexec.clone());
        std::fs::create_dir_all(&locked).expect("locked");
        std::fs::write(locked.join("a.txt"), b"a").expect("a");
        std::fs::create_dir_all(&noexec).expect("noexec");
        std::fs::write(noexec.join("b.txt"), b"b").expect("b");
        std::fs::create_dir_all(folder.path().join("Open")).expect("open");
        std::fs::write(folder.path().join("Open/c.txt"), b"c").expect("c");

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("lock");
        std::fs::set_permissions(&noexec, std::fs::Permissions::from_mode(0o444)).expect("noexec");

        let empty = Manifest::empty();
        let tree = empty.tree();
        let excludes = Excludes::new(ExcludeSet::new(&[]).expect("excludes"));
        let walked = walk(
            DirHandle::open(folder.path()).expect("open"),
            &excludes,
            &tree,
        );

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlock");
        std::fs::set_permissions(&noexec, std::fs::Permissions::from_mode(0o755))
            .expect("restore noexec");

        let disk = walked.expect("walk");
        assert!(disk.incomplete);
        assert!(disk.files.iter().any(|file| file.rel == "Open/c.txt"));
        for named in ["Locked", "NoExec"] {
            let line = disk
                .problems
                .iter()
                .find(|line| line.path == named)
                .unwrap_or_else(|| panic!("{named} must be named unlistable: {:?}", disk.problems));
            assert_eq!(line.problem, WriteBackProblem::Unlistable);
            assert_eq!(line.sentence, UNLISTABLE_SENTENCE);
        }
    }
}
