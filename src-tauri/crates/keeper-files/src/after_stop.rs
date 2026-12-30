//! After the system stopped with keeper at work: nothing keeper is not sure of is
//! sent, and nothing on the disk is touched but where nothing lies.
//!
//! What a stop leaves at a place may be keeper's own file as it was, a part of it, the
//! version before it, nothing, or what somebody saved last; the bytes do not say which.
//! So keeper does not guess. Each file it had before the stop ([`crate::local::held`]) is
//! looked at once, by its row, before anything else is done with it:
//!
//! - It is as its row says, or holds what the drive or a waiting put has: it is sure.
//! - It is missing, or empty and closed: it comes back from the drive, once, and the
//!   card says so. Its row stays the base of what somebody writes there meanwhile.
//! - Anything else stays where it lies and is **to check**: nothing of it is sent, and a
//!   person takes the drive's version, theirs going in as a copy, or sends theirs.
//!
//! A file no row knows goes up as always, unless the drive has or had its bytes: then a
//! move or a removal of keeper's own may have been undone, and it is to check as well.
//! What a person does from then on counts at once: a file saved again is their edit.
//!
//! In a run of the system in which nothing of this is left, every pass is as it always was.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::sync::atomic::Ordering;
use std::sync::{PoisonError, TryLockError};
use std::time::{Duration, Instant};

use keeper_files_api::local::LocalRefusal;
use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_folder::platform::OpenFileState;
use keeper_folder::stability::FileSample;
use keeper_paths::names::name_fold;
use keeper_ports::transfer::UploadTarget;
use keeper_ports::{LinkState, WindowBase};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::command::unreachable;
use crate::folder::{DirHandle, Item, ItemKind};
use crate::live_tree::LiveTree;
use crate::local::held::{Hold, LastCopy};
use crate::local::{Seen, DOMAIN_WIDE};
use crate::put::{same_place, PutOutcome, PutReport};
use crate::queue::{Pending, PendingBody, PendingOp};
use crate::writeback::{
    content_of, fold_path, identity_of, join, parent_of, under, Cards, Disk, DiskFile,
    DriveWriteBack, PutItem, Scan, WriteBack, WriteBackProblem,
};
use crate::{Files, FilesError, Target, DRIVE_VARIABLE};

/// How long one pass reads for this before the rest of it has its turn.
const AT_ONCE: Duration = Duration::from_secs(5);
/// How often what was looked at is noted meanwhile.
const NOTE_EVERY: Duration = Duration::from_secs(1);
/// How long before the last file here was written another may have been of which the disk
/// had only a part. It only saves reading: a file that is as its row says is not sent.
const LATELY_NS: i128 = 10 * 60 * 1_000_000_000;
/// The most lines a card has; the rest are counted.
const LINES: usize = 200;

const LOOKING_SENTENCE: &str = "The computer stopped without warning. keeper looks at the files here first, and sends nothing until that is done.";

/// Where the drive does not take the copy of a held file: they may only read it, say.
const COPY_FAILED_SENTENCE: &str = "Your version could not be sent, and keeper tries again. Or move it out of this folder: then the drive's version comes.";

/// What a person decides about what is to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HeldChoice {
    /// The drive's version comes here; the one here goes into the drive as a copy. What
    /// the drive has elsewhere or has deleted goes from here.
    Theirs,
    /// The one here goes into the drive.
    Mine,
    /// The line of a file that came back was read.
    Read,
}

/// Why a place of a drive's folder is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HeldWhy {
    /// Another file lies there than keeper put there, and nobody can say whose.
    Differs,
    /// No row names the file, and the drive has or had its bytes.
    Stray,
    /// No row names the file, and it is one keeper knew under another name.
    Loose,
    /// An empty folder the drive does not have.
    Folder,
    /// The file is missing, or was empty: it comes back.
    Missing,
    /// It came back; said until somebody has read it.
    Back,
    /// A person takes the drive's version: what lies there goes in as a copy.
    Copy,
    /// It cannot be read: it is looked at again when that changes.
    Unread,
}

impl HeldWhy {
    /// A person has to choose.
    fn is_to_check(self) -> bool {
        matches!(
            self,
            Self::Differs | Self::Stray | Self::Loose | Self::Folder
        )
    }

    fn sentence(self) -> &'static str {
        match self {
            Self::Differs => "Not as keeper left it.",
            Self::Loose => {
                "Not as keeper left it, and this device does not have the drive's version at this place."
            }
            Self::Stray => "The drive has moved or deleted this file.",
            Self::Folder => "The drive does not have this folder.",
            Self::Missing => "Missing. It is fetched when the drive can be reached.",
            Self::Back => "Fetched again. If you had deleted it, delete it again.",
            Self::Copy => "The drive's version is on its way here.",
            Self::Unread => "keeper cannot read it, and looks again when that changes.",
        }
    }
}

/// One line of [`HeldVm`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HeldLineVm {
    pub path: String,
    pub why: HeldWhy,
    pub sentence: String,
}

/// What is held of a drive since the system stopped with keeper at work.
///
/// Counts all holds (`to_check`, `coming` for copies on their way, `missing`, `back`, and
/// `unread`); `lines` holds the first slice; `looking` describes an in-progress look while
/// nothing of the drive is sent or chosen; `choice_token` identifies the exact current set of
/// `to_check` holds so bulk choices reject a changed list even of the same length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HeldVm {
    pub to_check: u32,
    pub coming: u32,
    pub missing: u32,
    pub back: u32,
    pub unread: u32,
    pub lines: Vec<HeldLineVm>,
    pub looking: Option<String>,
    pub choice_token: String,
}

/// A deterministic digest of the exact set of to-check holds currently offered for a bulk choice.
fn choice_token(holds: &[Hold]) -> String {
    let mut items: Vec<&Hold> = holds.iter().filter(|hold| hold.why.is_to_check()).collect();
    items.sort_by(|a, b| a.file.path.cmp(&b.file.path));
    let mut hasher = Sha256::new();
    for hold in items {
        let file = &hold.file;
        let why = serde_json::to_string(&hold.why).unwrap_or_default();
        for part in [
            file.path.as_str(),
            file.entry_id.as_str(),
            file.content_id.as_str(),
            why.as_str(),
        ] {
            let len = u64::try_from(part.len()).unwrap_or(u64::MAX);
            hasher.update(len.to_le_bytes());
            hasher.update(part.as_bytes());
        }
        hasher.update(file.size.to_le_bytes());
        hasher.update(file.mtime_ns.to_le_bytes());
        hasher.update(file.inode.to_le_bytes());
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// What a pass leaves alone in a drive's folder.
#[derive(Default)]
pub(crate) struct HeldHere {
    /// Entries nothing is made of while their files are missing or to check.
    pub(crate) rows: HashSet<String>,
    /// Folded places whose file is not sent.
    pub(crate) closed: HashSet<String>,
}

/// How far the first walk after a stop is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Looked {
    /// Every file was looked at.
    Whole,
    /// The next pass goes on at once.
    Again,
    /// It waits for the server, or the disk.
    Waits,
}

impl HeldHere {
    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.closed.is_empty()
    }
}

/// The names in a drive's folder, for places whose name is spelled another way there: where
/// `a.md` became `A.md`, a stop may have taken that back.
struct Spelled<'a> {
    root: &'a DirHandle,
    listed: HashMap<String, HashMap<String, Vec<String>>>,
}

impl<'a> Spelled<'a> {
    fn new(root: &'a DirHandle) -> Self {
        let listed = HashMap::new();
        Self { root, listed }
    }

    /// `path` as it is spelled in the folder, where something is there.
    fn at(&mut self, path: &str) -> Option<String> {
        let mut at = String::new();
        for name in path.split('/') {
            let root = self.root;
            let names = self.listed.entry(at.clone()).or_insert_with(|| {
                let dir = root.descend(at.split('/').filter(|name| !name.is_empty()), false);
                let items = dir.and_then(|dir| dir.items()).map(|(items, _)| items);
                let mut names: HashMap<String, Vec<String>> = HashMap::new();
                for name in items.unwrap_or_default().iter() {
                    if let Some(name) = name.name.to_str() {
                        let same = names.entry(name_fold(name)).or_default();
                        same.push(name.to_owned());
                    }
                }
                names
            });
            let same = names.get(&name_fold(name))?;
            let found = same.iter().find(|one| *one == name).or(same.first())?;
            at = join(&at, found);
        }
        Some(at)
    }
}

/// The waiting puts of each place in a drive, the earlier ones first: each was made over the
/// one before it.
struct LastPuts<'a>(Vec<Vec<&'a Pending>>);

impl<'a> LastPuts<'a> {
    fn of(puts: &'a [Pending], drive: &str) -> Self {
        let mut places: Vec<Vec<&Pending>> = Vec::new();
        for put in puts {
            if put.drive != drive || put.landed || put.conflict_of.is_some() {
                continue;
            }
            match (places.iter_mut()).find(|of| same_place(&of[0].op, &put.op)) {
                Some(of) => of.push(put),
                None => places.push(vec![put]),
            }
        }
        Self(places)
    }

    /// The last put of the file `id` whose bytes the store has, if neither it nor one made
    /// over it is what lies `here`: then nothing but that put has them.
    fn last_copy(&self, id: &str, here: Option<&str>) -> Option<LastCopy> {
        let mut places = self.0.iter();
        let of = places.find(|of| of.iter().any(|put| put.entry_id() == id))?;
        Self::last_copy_of(of, here)
    }

    fn last_copy_of(of: &[&Pending], here: Option<&str>) -> Option<LastCopy> {
        for put in of.iter().rev() {
            if here == Some(put.content_id.as_str()) {
                return None;
            }
            // One that waits with its file alone goes with it.
            if !matches!(put.body, Some(PendingBody::Source(_))) {
                return Some(put.as_copy());
            }
        }
        None
    }
}

/// Whether the drive knows the bytes of a file.
#[derive(PartialEq, Eq)]
enum Known {
    /// An entry of this drive carries these bytes.
    InDrive,
    /// The object store holds these bytes, with no entry of this drive naming them.
    Stored,
    HasNot,
    /// It cannot be asked now.
    NotNow,
    Refused,
}

/// What a file no row speaks of is.
enum Judged {
    /// Somebody's, or what the drive has there.
    Goes,
    Held(Hold),
    /// Only the server knows, and it cannot be asked now.
    Waits,
}

fn is_file(entry: &Entry) -> bool {
    entry.lifecycle == Lifecycle::Live && entry.kind == Kind::File
}

/// The file at `path` below `root` with its own per-file device id, `None` where none is;
/// an error when that cannot be told.
fn sample_at(
    root: &DirHandle,
    path: &str,
) -> std::io::Result<Option<(DirHandle, u64, FileSample)>> {
    let (parents, leaf) = path.rsplit_once('/').unwrap_or(("", path));
    // A folder or a link at a name on the way is no file either.
    let missing = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => Ok(None),
        _ if crate::folder::through_link(&error) => Ok(None),
        _ => Err(error),
    };
    let dir = match root.descend(parents.split('/').filter(|name| !name.is_empty()), false) {
        Ok(dir) => dir,
        Err(error) => return missing(error),
    };
    match dir.file(OsStr::new(leaf)) {
        Ok(Some((dev, sample))) => Ok(Some((dir, dev, sample))),
        Ok(None) => Ok(None),
        Err(error) => missing(error),
    }
}

fn leaf(path: &str) -> &OsStr {
    OsStr::new(path.rsplit_once('/').map_or(path, |(_, leaf)| leaf))
}

/// Whether `item` is what a fetch of keeper's writes before the file has its name.
fn is_a_part(item: &Item) -> bool {
    let name = item.name.to_str().and_then(|name| {
        let name = name.strip_suffix(".part").unwrap_or(name);
        name.strip_prefix(".keeper.")?.strip_suffix(".tmp")
    });
    item.kind == ItemKind::File && name.is_some_and(|id| ulid::Ulid::from_string(id).is_ok())
}

/// The existing entries and destination parents a request names, in order.
/// IDs minted earlier in the same plan (`"op": "create"`) are tracked so later
/// operations referencing them do not need to exist in the replica yet.
fn named_targets<'a>(payload: &'a Value, ids: &mut Vec<&'a str>, created: &mut HashSet<&'a str>) {
    match payload {
        Value::Array(all) => all.iter().for_each(|one| named_targets(one, ids, created)),
        Value::Object(fields) => {
            if fields.get("op").and_then(Value::as_str) == Some("create") {
                if let Some(parent_id) = fields.get("parent_id").and_then(Value::as_str) {
                    if !created.contains(parent_id) {
                        ids.push(parent_id);
                    }
                }
                if let Some(id) = fields.get("id").and_then(Value::as_str) {
                    created.insert(id);
                }
                for (key, value) in fields {
                    if !matches!(key.as_str(), "op" | "id" | "parent_id") {
                        named_targets(value, ids, created);
                    }
                }
                return;
            }
            for (key, value) in fields {
                match (key.as_str(), value) {
                    ("id" | "entry_id" | "parent_id", Value::String(id)) => {
                        if !created.contains(id.as_str()) {
                            ids.push(id);
                        }
                    }
                    _ => named_targets(value, ids, created),
                }
            }
        }
        _ => {}
    }
}

/// A place of `drive` of which no row says what lies there.
fn place(drive: &str, path: &str, entry_id: &str) -> Seen {
    Seen {
        entry_id: entry_id.to_owned(),
        drive: drive.to_owned(),
        path: path.to_owned(),
        content_id: String::new(),
        size: 0,
        mtime_ns: 0,
        inode: 0,
    }
}

fn hold(file: &Seen, dev: u64, sample: &FileSample, content_id: String, why: HeldWhy) -> Hold {
    Hold {
        file: Seen {
            content_id,
            size: sample.size,
            mtime_ns: sample.mtime_ns,
            inode: sample.inode,
            ..file.clone()
        },
        dev,
        why,
        failed: None,
    }
}

/// Pre-stop missing, unsure, or remembered file inodes indexed by per-file device id.
struct MissingFiles {
    /// Inodes whose pre-stop device id is unknown (`0`, e.g. `unsure`, `Missing`, or legacy
    /// `held_id:` rows), matched conservatively across devices.
    any_dev: HashSet<u64>,
    /// Inodes scoped to a known non-zero per-file device id.
    by_dev: HashMap<u64, HashSet<u64>>,
}

impl MissingFiles {
    fn contains(&self, dev: u64, inode: u64) -> bool {
        self.any_dev.contains(&inode)
            || (dev == 0 && self.by_dev.values().any(|inodes| inodes.contains(&inode)))
            || self
                .by_dev
                .get(&dev)
                .is_some_and(|inodes| inodes.contains(&inode))
    }
}

/// Whether a stored `hold` row (which does not carry a `dev` column in SQLite) matches
/// `file_dev`, using the file's actual on-disk `st_dev` when still in place or its recorded
/// per-file `held_id:` entry when moved — never substituting the drive root's `st_dev`.
fn hold_matches_dev(
    hold: &Hold,
    folder: Option<&std::path::Path>,
    remembered: &[crate::local::held::HeldIdentity],
    file_dev: u64,
) -> bool {
    if file_dev == 0 {
        return true;
    }
    if hold.dev != 0 {
        return hold.dev == file_dev;
    }
    if let Some(folder) = folder {
        let abs = folder.join(&hold.file.path);
        if let Ok(Some(sample)) = FileSample::of(&abs) {
            if identity_of(&hold.file, &sample) {
                let held_dev = crate::local::held::dev_of(&abs);
                return held_dev == 0 || held_dev == file_dev;
            }
        }
    }
    let mut saw_remembered = false;
    for rem in remembered {
        if rem.inode == hold.file.inode
            && (rem.mtime_ns == 0
                || (rem.mtime_ns == hold.file.mtime_ns && rem.size == hold.file.size))
        {
            saw_remembered = true;
            if rem.matches_dev(file_dev) {
                return true;
            }
        }
    }
    !saw_remembered
}

/// Reject final symbolic links and resolve `file` to its canonical regular-file path together
/// with its real per-file `(dev, FileSample)`. Refuses absent or non-regular paths before any
/// write-mark side effect runs.
pub(crate) fn canonical_regular_file(
    file: &std::path::Path,
) -> Result<(std::path::PathBuf, u64, FileSample), FilesError> {
    if std::fs::symlink_metadata(file).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(FilesError::PathRefused(format!(
            "{} is a symbolic link",
            file.display()
        )));
    }
    let target = file
        .canonicalize()
        .map_err(|error| FilesError::storage("put", &error))?;
    let meta = std::fs::metadata(&target).map_err(|error| FilesError::storage("put", &error))?;
    if !meta.is_file() {
        return Err(FilesError::PathRefused(format!(
            "{} is not a regular file",
            file.display()
        )));
    }
    let file_dev = crate::local::held::dev_of_metadata(&target, &meta);
    Ok((target, file_dev, FileSample::from_metadata(&meta)))
}

impl Files {
    /// Look at what a stop of the system left of the files this device had, before anything
    /// else of a pass. Whether something is left that the next one has time for.
    pub(crate) fn look_after_a_stop(&self) -> Result<Option<bool>, FilesError> {
        // A round may be fetching what is missing, for long: no edit waits for that.
        let Ok(_look) = self.locks.look.try_lock() else {
            return Ok(None);
        };
        self.look_at_drives(AT_ONCE).map(Some)
    }

    /// The same for a round, which then sends the copies a person chose and fetches what is
    /// missing.
    pub(crate) fn mend_after_a_stop(&self) -> Result<(), FilesError> {
        if self.lesser {
            return Ok(());
        }
        let _look = self
            .locks
            .look
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.look_at_drives(Duration::MAX)?;
        for row in self.local.drives()? {
            if let Some(folder) = row.folder.filter(|_| row.drive != DOMAIN_WIDE) {
                if !self.is_looked_at(&row.drive)? {
                    self.send_copies(&row.drive, &folder)?;
                    self.fetch_missing(&row.drive)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn look_at_drives(&self, within: Duration) -> Result<bool, FilesError> {
        if self.lesser {
            return Ok(false);
        }
        let mut more = false;
        for row in self.local.drives()? {
            if let Some(folder) = row.folder.filter(|_| row.drive != DOMAIN_WIDE) {
                more |= self.look_at_rows(&row.drive, &folder, within)?;
            }
        }
        Ok(more)
    }

    fn look_at_rows(
        &self,
        drive: &str,
        folder: &std::path::Path,
        within: Duration,
    ) -> Result<bool, FilesError> {
        if self.lesser || self.awaits_file_list(drive)? {
            return Ok(false);
        }
        let unsure = self.local.unsure(drive)?;
        let flights = match self.local.is_unwalked(drive)? {
            true => match self.flights(drive) {
                Ok(flights) => flights,
                Err(FilesError::Row(_)) if self.awaits_file_list(drive)? => return Ok(false),
                Err(error) => return Err(error),
            },
            false => Vec::new(),
        };
        if unsure.is_empty() && flights.is_empty() || self.is_unproven(drive, folder)? {
            return Ok(false);
        }
        // Before anything is asked of this device's list of the drive.
        let caught_up = self.is_caught_up(drive)?;
        if self.awaits_file_list(drive)? {
            return Ok(false);
        }
        let start = self.local.start()?;
        let Ok(bound) = self.bound_folder(drive, folder)? else {
            return Ok(false);
        };
        let all = unsure.iter().chain(&flights);
        let ids: Vec<&str> = all.map(|was| was.entry_id.as_str()).collect();
        let entries = self.entries_by_ids(&ids)?;
        if self.awaits_file_list(drive)? || (caught_up && !self.is_caught_up(drive)?) {
            return Ok(false);
        }
        let rows = self.local.seen_in(drive)?.into_iter();
        let rows: HashMap<String, Seen> = rows.map(|row| (row.entry_id.clone(), row)).collect();
        let puts = self.queue.load()?;
        // Written anew since the start: it is what it says.
        let (still, anew): (Vec<&Seen>, Vec<&Seen>) =
            (unsure.iter()).partition(|was| rows.get(&was.entry_id) == Some(was));
        let mut sure: Vec<&str> = anew.iter().map(|was| was.entry_id.as_str()).collect();
        // `seen`/`unsure` rows do not store a per-file device id (the file may live on a
        // nested mount), so displaced pre-stop inodes record conservative unknown device `0`.
        let mut displaced: Vec<(u64, u64, &str)> = anew
            .iter()
            .filter(|was| {
                was.inode != 0
                    && rows
                        .get(&was.entry_id)
                        .is_none_or(|now| now.inode != was.inode)
            })
            .map(|was| (0, was.inode, was.content_id.as_str()))
            .collect();
        let mut seen_updates: Vec<Seen> = Vec::new();
        let mut verified_in_place: Vec<(u64, u64)> = Vec::new();
        let last_puts = LastPuts::of(&puts, drive);
        let mut last_copies: Vec<LastCopy> = Vec::new();
        for was in &anew {
            let now = rows.get(&was.entry_id).map(|now| now.content_id.as_str());
            last_copies.extend(last_puts.last_copy(&was.entry_id, now));
        }
        let mut spelled = Spelled::new(&bound.dir);
        let look_at = |at: &str| match sample_at(&bound.dir, at) {
            Ok(there) => Ok(there.map(|(_, dev, sample)| (dev, sample))),
            Err(_) => Err(()),
        };
        let looks: Vec<_> = still
            .into_iter()
            .chain(&flights)
            .map(|was| {
                let there = look_at(&was.path);
                let none = there == Ok(None);
                match none.then(|| spelled.at(&was.path)).flatten() {
                    Some(here) => (was, Cow::from(here.clone()), look_at(&here)),
                    None => (was, Cow::from(&was.path), there),
                }
            })
            .collect();
        #[cfg(test)]
        if let Some(hook) = &self.seam.found {
            hook(self);
        }
        let written = looks.iter().filter_map(|(was, _, there)| {
            let (_, sample) = there.as_ref().ok()?.as_ref()?;
            identity_of(was, sample).then_some(sample.ctime_ns)
        });
        let lately = written
            .max()
            .map_or(i128::MIN, |last| last.saturating_sub(LATELY_NS));
        #[cfg(test)]
        let lately = crate::local::boot::seam::LATELY
            .with(std::cell::Cell::get)
            .unwrap_or(lately);
        let mut holds = Vec::new();
        let (mut more, mut any, mut lost) = (false, false, Vec::new());
        // From here on: what comes before is the same however little of it is done.
        let (started, mut noted) = (Instant::now(), Instant::now());
        let waiting: HashSet<&str> = puts.iter().map(Pending::entry_id).collect();
        for (was, at, there) in looks {
            let entry = entries.get(&was.entry_id).filter(|entry| is_file(entry));
            // What the file holds, as far as it was read.
            let mut here: Option<String> = None;
            // A new file whose put still waits has none yet.
            let awaited = waiting.contains(was.entry_id.as_str());
            let gone = |dev: u64, sample: &FileSample| {
                hold(was, dev, sample, was.content_id.clone(), HeldWhy::Missing)
            };
            // It may lie here under another name.
            let nothing = FileSample {
                size: 0,
                mtime_ns: 0,
                ctime_ns: 0,
                inode: was.inode,
            };
            // What this device knows of the drive may be from before the stop: a file it has
            // no entry of is none that was deleted, before it has caught up. Then its row
            // goes, and what lies there is held, or judged by the walk if the drive never had
            // it: with the entry known later on, it is that one's again.
            let unknown = !entries.contains_key(&was.entry_id) && !awaited;
            if unknown {
                if !caught_up {
                    continue;
                }
                lost.push(was.entry_id.as_str());
            }
            let held_as = |dev: u64, sample: &FileSample, content: String, why: HeldWhy| {
                let mut held = hold(was, dev, sample, content, why);
                held.file.path = at.clone().into_owned();
                if unknown {
                    held.file.entry_id = String::new();
                }
                held
            };
            let unread = |dev: u64, sample: &FileSample| {
                held_as(dev, sample, sample.ctime_ns.to_string(), HeldWhy::Unread)
            };
            match there {
                Err(()) => {
                    if was.inode != 0 {
                        displaced.push((0, was.inode, was.content_id.as_str()));
                    }
                    holds.push(unread(0, &nothing));
                }
                Ok(None) if entry.is_some() || awaited => holds.push(gone(0, &nothing)),
                Ok(None) => {
                    // The drive has deleted it, and it is not here: its row, which the stop may
                    // have brought back, would make a deletion of its next life there.
                    if !unknown {
                        lost.push(was.entry_id.as_str());
                    }
                    if was.inode != 0 {
                        displaced.push((0, was.inode, was.content_id.as_str()));
                    }
                }
                // No fetch goes on into what is somebody's.
                Ok(Some((_, sample))) if start.is_before(&sample) => {
                    if self.awaits_file_list(drive)? || (caught_up && !self.is_caught_up(drive)?) {
                        return Ok(false);
                    }
                    self.local.end_flight(&was.entry_id)?;
                    if was.inode != 0 && sample.inode != was.inode {
                        displaced.push((0, was.inode, was.content_id.as_str()));
                    }
                }
                Ok(Some((file_dev, sample)))
                    if identity_of(was, &sample) && sample.ctime_ns < lately =>
                {
                    here = Some(was.content_id.clone());
                    if unknown && self.server_had(was)? {
                        holds.push(held_as(
                            file_dev,
                            &sample,
                            was.content_id.clone(),
                            HeldWhy::Loose,
                        ));
                    } else if !unknown && was.inode != 0 && file_dev != 0 {
                        verified_in_place.push((file_dev, was.inode));
                    }
                }
                Ok(Some(_)) if any && started.elapsed() >= within => {
                    more = true;
                    continue;
                }
                Ok(Some((_, sample))) => {
                    if self.awaits_file_list(drive)? || (caught_up && !self.is_caught_up(drive)?) {
                        return Ok(false);
                    }
                    // The drive has another file there: that one's row speaks of it.
                    if self.is_anothers(was) {
                        if was.inode != 0 && sample.inode != was.inode {
                            displaced.push((0, was.inode, was.content_id.as_str()));
                        }
                    } else {
                        any = true;
                        let Ok(Some((dir, file_dev, sample))) = sample_at(&bound.dir, &at) else {
                            continue;
                        };
                        if was.inode != 0 && sample.inode != was.inode {
                            displaced.push((0, was.inode, was.content_id.as_str()));
                        }
                        // Saved while the others were looked at.
                        if start.is_before(&sample) {
                            if self.awaits_file_list(drive)?
                                || (caught_up && !self.is_caught_up(drive)?)
                            {
                                return Ok(false);
                            }
                            self.local.end_flight(&was.entry_id)?;
                            last_copies.extend(last_puts.last_copy(&was.entry_id, None));
                            sure.push(&was.entry_id);
                            continue;
                        }
                        let abs = dir.path().join(leaf(&at));
                        let content = content_of(&abs, &sample);
                        here.clone_from(&content);
                        match content {
                            None => {
                                if was.inode != 0 && sample.inode == was.inode {
                                    displaced.push((file_dev, was.inode, was.content_id.as_str()));
                                }
                                holds.push(unread(file_dev, &sample));
                            }
                            // It is as its row says, or has what the drive has.
                            // Its row updates in the same transaction as any displaced pre-stop inode.
                            Some(content)
                                if content == was.content_id
                                    || entry.is_some_and(|one| {
                                        one.content_id.as_ref() == Some(&content)
                                    }) =>
                            {
                                if unknown && self.server_had(was)? {
                                    holds.push(held_as(file_dev, &sample, content, HeldWhy::Loose));
                                } else if was.inode != 0 && !unknown {
                                    if sample.inode == was.inode && file_dev != 0 {
                                        verified_in_place.push((file_dev, sample.inode));
                                    }
                                    seen_updates.push(
                                        held_as(file_dev, &sample, content, HeldWhy::Differs).file,
                                    );
                                }
                            }
                            Some(content) => {
                                if self.awaits_file_list(drive)?
                                    || (caught_up && !self.is_caught_up(drive)?)
                                {
                                    return Ok(false);
                                }
                                if sample.size == 0
                                    && !awaited
                                    && !unknown
                                    && self.server_had(was)?
                                    && !self.is_anothers(was)
                                    && self.take_empty(&dir, &at, &sample)
                                {
                                    holds.extend(entry.map(|_| gone(file_dev, &sample)));
                                } else {
                                    self.local.end_flight(&was.entry_id)?;
                                    let why = match unknown {
                                        true => HeldWhy::Loose,
                                        false => HeldWhy::Differs,
                                    };
                                    holds.push(held_as(file_dev, &sample, content, why));
                                }
                            }
                        }
                    }
                }
            }
            last_copies.extend(last_puts.last_copy(&was.entry_id, here.as_deref()));
            sure.push(&was.entry_id);
            // What was done is not done again, whatever comes in between.
            if noted.elapsed() >= NOTE_EVERY {
                if !self.note_looks(
                    drive,
                    &bound.generation,
                    caught_up,
                    &mut lost,
                    &mut sure,
                    &mut seen_updates,
                    &mut holds,
                    &mut displaced,
                    &mut verified_in_place,
                    &mut last_copies,
                )? {
                    return Ok(false);
                }
                noted = Instant::now();
            }
        }
        if !self.note_looks(
            drive,
            &bound.generation,
            caught_up,
            &mut lost,
            &mut sure,
            &mut seen_updates,
            &mut holds,
            &mut displaced,
            &mut verified_in_place,
            &mut last_copies,
        )? {
            return Ok(false);
        }
        Ok(more)
    }

    #[allow(clippy::too_many_arguments)]
    fn note_looks(
        &self,
        drive: &str,
        generation: &str,
        caught_up: bool,
        lost: &mut Vec<&str>,
        sure: &mut Vec<&str>,
        seen_updates: &mut Vec<Seen>,
        holds: &mut Vec<Hold>,
        displaced: &mut Vec<(u64, u64, &str)>,
        verified_in_place: &mut Vec<(u64, u64)>,
        last_copies: &mut Vec<LastCopy>,
    ) -> Result<bool, FilesError> {
        #[cfg(test)]
        if let Some(hook) = &self.seam.before_note_looks {
            hook(self);
        }
        if self.awaits_file_list(drive)? || (caught_up && !self.is_caught_up(drive)?) {
            return Ok(false);
        }
        let kept = self.local.looked_at_in(
            drive,
            generation,
            lost,
            sure,
            seen_updates,
            holds,
            displaced,
            verified_in_place,
            last_copies,
        )?;
        if kept && !holds.is_empty() {
            let count = holds.len();
            tracing::info!(count, "files: held after a stop of the system");
        }
        lost.clear();
        sure.clear();
        seen_updates.clear();
        holds.clear();
        displaced.clear();
        verified_in_place.clear();
        last_copies.clear();
        Ok(kept)
    }

    /// The files of `drive` that were on their way here for the first time, by the places
    /// they go to.
    fn flights(&self, drive: &str) -> Result<Vec<Seen>, FilesError> {
        let mut found = Vec::new();
        let held = self.local.held_rows(drive)?;
        for (id, was_here) in self.local.flights(drive)? {
            let Some(entry) = self
                .entry(&id)?
                .filter(|one| is_file(one) && !was_here && !held.contains(&id))
            else {
                continue;
            };
            let (at, path) = self.path_of(&entry)?;
            if at == drive {
                found.push(place(drive, &path, &id));
            }
        }
        Ok(found)
    }

    /// Whether this device's list of `drive` has what the server had since it answers again.
    fn is_caught_up(&self, drive: &str) -> Result<bool, FilesError> {
        let replica = &self.source.replica;
        if replica.state().link != LinkState::Connected || replica.is_behind() {
            return Ok(false);
        }
        if self.awaits_file_list(drive)? {
            return Ok(false);
        }
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        let held = replica.window_state(&WindowBase::along(DRIVE_VARIABLE))?;
        Ok(held.units.contains(&key) && !held.pending.contains(&key))
    }

    /// Whether a look after a stop can go on now: this device's list of each drive that is
    /// still looked at is up to date, and no round is at it.
    ///
    /// # Errors
    ///
    /// [`FilesError::Storage`] or [`FilesError::Replica`] on read failure.
    pub fn may_look_on(&self) -> Result<bool, FilesError> {
        if matches!(self.locks.look.try_lock(), Err(TryLockError::WouldBlock)) {
            return Ok(false);
        }
        for drive in self.local.unwalked()? {
            if !self.is_caught_up(&drive)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a pass may walk `drive`'s folder: after a stop, each file a row speaks of was
    /// looked at before, and this device knows what the drive has.
    pub(crate) fn may_walk(&self, drive: &str) -> Result<bool, FilesError> {
        Ok(!self.local.is_unwalked(drive)?
            || self.is_caught_up(drive)? && self.local.unsure(drive)?.is_empty())
    }

    /// Whether `drive`'s files are still looked at: a program over whose store no pass runs
    /// looks at all of them now.
    pub(crate) fn is_looked_at(&self, drive: &str) -> Result<bool, FilesError> {
        Ok(self.looked_at_now()?.iter().any(|one| one == drive))
    }

    pub(crate) fn looked_at_now(&self) -> Result<Vec<String>, FilesError> {
        let drives = self.local.unwalked()?;
        if drives.is_empty() || !self.passless || self.lesser {
            return Ok(drives);
        }
        let mut wb = WriteBack::only_looking();
        loop {
            self.write_back(&mut wb)?;
            if !wb.wait(Duration::ZERO) {
                return self.local.unwalked();
            }
        }
    }

    /// Refuse an entry-mutating set of operations while any drive it names is still looked at
    /// after an unclean stop.
    ///
    /// # Errors
    ///
    /// [`FilesError::Local`] (`Looking`) when a target drive has not finished its first walk,
    /// or [`FilesError::Storage`] / [`FilesError::Replica`] on read failure.
    pub fn refuse_if_looking(
        &self,
        operations: &[keeper_files_api::wire::WireOp],
    ) -> Result<(), FilesError> {
        if operations.is_empty() {
            return Ok(());
        }
        if let Some(looking) = self.still_looked_at(&json!({ "operations": operations }))? {
            return Err(looking);
        }
        Ok(())
    }

    /// The gate for entry-mutating requests leaving this device ([`Files::deliver`]): holds
    /// any request naming existing `id`, `entry_id`, or `parent_id` targets while a drive it
    /// changes is still looked at, or while any drive is looked at and any named existing target
    /// or destination parent is not in this replica yet (with an exception only for IDs created
    /// earlier in the same plan). Requests whose payload names no entry (proposal decisions,
    /// event acknowledgements, retention settings) do not send local folder state and are not
    /// held here (`Files::reverse`, `Files::reverse_as`, and `Files::take_mark` check the look
    /// gate separately).
    pub(crate) fn still_looked_at(
        &self,
        payload: &Value,
    ) -> Result<Option<FilesError>, FilesError> {
        let drives = self.looked_at_now()?;
        let mut ids = Vec::new();
        let mut created = HashSet::new();
        named_targets(payload, &mut ids, &mut created);
        let looking = |drive: &String| {
            let drive = drive.clone();
            Some(FilesError::Local(LocalRefusal::Looking { drive }))
        };
        if drives.is_empty() || ids.is_empty() {
            return Ok(None);
        }
        let key = |drive: &String| keeper_files_api::ids::drive_key(&self.at.domain, drive);
        for id in ids {
            match self.entry(id)? {
                Some(entry) => {
                    if let Some(drive) = drives.iter().find(|drive| key(drive) == entry.drive_key) {
                        return Ok(looking(drive));
                    }
                }
                None => return Ok(drives.first().and_then(looking)),
            }
        }
        Ok(None)
    }

    fn held_file_dev(&self, hold: &Hold) -> u64 {
        self.local
            .folder_binding(&hold.file.drive)
            .ok()
            .and_then(|binding| binding.folder)
            .map_or(0, |folder| {
                crate::local::held::dev_of(&folder.join(&hold.file.path))
            })
    }

    /// Clear remembered post-stop file identities for this domain once every bound drive
    /// has finished its walk and no unsure or held rows remain. Returns how many entries
    /// were removed.
    ///
    /// # Errors
    ///
    /// [`FilesError::Local`] (`Looking` or `ToCheck`) if any drive is still unwalked or
    /// any unsure/held row remains, or [`FilesError::Storage`] on store failure.
    pub fn clear_remembered_holds(&self) -> Result<usize, FilesError> {
        self.guard_left()?;
        if let Some(drive) = self.looked_at_now()?.into_iter().next() {
            return Err(FilesError::Local(LocalRefusal::Looking { drive }));
        }
        self.local.clear_remembered_holds()
    }

    /// Whether the drive has a file at the place of `was` that is another than its own.
    fn is_anothers(&self, was: &Seen) -> bool {
        let there = self.resolve_path(&was.drive, &was.path);
        there.is_ok_and(|entry| entry.id != was.entry_id)
    }

    /// Whether the server had the bytes the file of `was` held.
    fn server_had(&self, was: &Seen) -> Result<bool, FilesError> {
        if let Some(row) = self.local.row(&was.entry_id)? {
            return Ok((was.inode == 0 || row.content_id == was.content_id)
                && !(row.local_origin && row.synced_at_ms.is_none()));
        }
        self.local
            .restored_server_had(&was.entry_id, &was.content_id, was.inode)
    }

    /// Take the empty file at `path` away, if nobody has it open and it is still the same,
    /// and empty, once it is not found by its name any more. Where a desktop hides what some program has
    /// open, one that was last changed before the system started counts as closed. Whether
    /// it went.
    fn take_empty(&self, dir: &DirHandle, path: &str, sample: &FileSample) -> bool {
        let before = crate::local::boot::before_start(sample.ctime_ns);
        let closed = |name: &OsStr| match (self.probes.open)(&dir.path().join(name)) {
            OpenFileState::Closed => true,
            OpenFileState::Open => false,
            OpenFileState::Unknown => before,
        };
        self.take_file(dir, leaf(path), sample, &closed, None)
    }

    /// Take the file `leaf` of `dir` away, if it is `closed`, and still the one of `sample`,
    /// with `content`, once it is not found by its name any more. Whether it went.
    fn take_file(
        &self,
        dir: &DirHandle,
        leaf: &OsStr,
        sample: &FileSample,
        closed: &dyn Fn(&OsStr) -> bool,
        content: Option<&str>,
    ) -> bool {
        let apart = ulid::Ulid::new().to_string();
        let aside = format!(".keeper.{apart}.tmp");
        let aside = OsStr::new(&aside);
        if !closed(leaf) || dir.rename_no_clobber(leaf, dir, aside).is_err() {
            return false;
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.aside {
            hook(self);
        }
        let same = |now: &FileSample| {
            (now.size, now.mtime_ns, now.inode) == (sample.size, sample.mtime_ns, sample.inode)
                && content.is_none_or(|content| {
                    content_of(&dir.path().join(aside), now).as_deref() == Some(content)
                })
        };
        let still = matches!(dir.file(aside), Ok(Some((_, now))) if same(&now));
        if still && closed(aside) && dir.remove_file(aside).is_ok() {
            return true;
        }
        // Where somebody has put another there meanwhile, it stands beside that one.
        let mut beside = OsString::from(format!("{apart} "));
        beside.push(leaf);
        let back = |name: &OsStr| dir.publish_if_absent(aside, dir, name);
        if let Err(error) = back(leaf).or_else(|_| back(&beside)) {
            tracing::warn!(%error, "files: a file could not be put back");
        }
        false
    }

    /// Where a person takes the drive's version of a held file: the one here goes in as a
    /// copy, and then the drive's comes. Until it lies here the line stays, with what went
    /// wrong last.
    fn send_copies(&self, drive: &str, folder: &std::path::Path) -> Result<(), FilesError> {
        if self.awaits_file_list(drive)? {
            return Ok(());
        }
        for hold in self.local.holds(drive)? {
            if hold.why != HeldWhy::Copy {
                continue;
            }
            if self.awaits_file_list(drive)? {
                return Ok(());
            }
            let Some(entry) = self.entry(&hold.file.entry_id)? else {
                continue;
            };
            if !is_file(&entry) || !self.lies_at(drive, &entry.id, &hold.file.path) {
                if self.awaits_file_list(drive)? {
                    return Ok(());
                }
                // The drive has moved or deleted it: what lies here goes only if this drive
                // or the file's own history holds a reachable copy, and else is a file of its own.
                if self.lies_there(&hold)? {
                    let safe = hold.file.size == 0
                        || self.lives(drive, &hold.file.content_id)?
                        || self.is_a_version(&hold);
                    if safe && !self.take_away(&hold)? {
                        continue;
                    }
                    // The person chose Theirs for this file while it still lies at its place.
                    let file_dev = crate::local::held::dev_of(&folder.join(&hold.file.path));
                    self.local.release_held_note(&hold.file, file_dev)?;
                }
                self.local.rehold(&hold, None)?;
                self.local.forget_seen(&hold.file.entry_id)?;
                self.local.delete_row(&hold.file.entry_id)?;
                continue;
            }
            let failed = match self.send_copy(&hold, folder, &entry) {
                Ok(true) => {
                    self.local.rehold(&hold, None)?;
                    continue;
                }
                Ok(false) | Err(FilesError::Offline(_)) => None,
                Err(error) => Some(crate::organise::sentence(&error)),
            };
            self.local.note_failure(&hold, failed.as_deref())?;
        }
        Ok(())
    }

    /// The next step of [`Self::send_copies`] for one file; whether it was the last.
    fn send_copy(
        &self,
        hold: &Hold,
        folder: &std::path::Path,
        entry: &Entry,
    ) -> Result<bool, FilesError> {
        let (drive, path) = (&hold.file.drive, &hold.file.path);
        let Ok(bound) = self.bound_folder(drive, folder)? else {
            return Ok(false);
        };
        let there =
            || sample_at(&bound.dir, path).map_err(|error| FilesError::storage("look", &error));
        let mut handled_here = false;
        let mut file_dev = 0;
        if let Some((dir, dev, sample)) = there()? {
            file_dev = dev;
            if !identity_of(&hold.file, &sample) {
                // The drive's by now, or somebody's.
                return Ok(true);
            }
            // Its own copy is on its way, or another one of the file; but not for good behind one
            // that the server does not take.
            let is_its_own = |put: &Pending| {
                put.conflict_of.as_ref() == Some(&entry.id)
                    && put.content_id == hold.file.content_id
            };
            if self.queue.load()?.iter().any(is_its_own) || self.has_copy_under_way(&entry.id)? {
                return Ok(false);
            }
            // Nothing at all, and what this drive or the file's own history has, needs no copy.
            let safe = sample.size == 0
                || self.lives(drive, &hold.file.content_id)?
                || self.is_a_version(hold);
            if !(safe && self.take_away(hold)?) {
                let item = PutItem {
                    drive: drive.clone(),
                    generation: bound.generation.clone(),
                    rel: path.clone(),
                    abs: dir.path().join(leaf(path)),
                    sample,
                    entry: Some(entry.clone()),
                    as_copy: true,
                    content_id: None,
                };
                let mut report = DriveWriteBack::default();
                self.put_one(item, &mut report, &Cards::default())?;
                if let Some(line) = report.problems.first() {
                    let why = match line.problem {
                        WriteBackProblem::Failed => COPY_FAILED_SENTENCE,
                        _ => &line.sentence,
                    };
                    self.local.note_failure(hold, Some(why))?;
                }
            }
            handled_here = true;
        }
        match there()? {
            Some((_, _, sample)) => {
                let done = !identity_of(&hold.file, &sample);
                if done && handled_here {
                    self.local.release_held_note(&hold.file, file_dev)?;
                }
                Ok(done)
            }
            None => {
                if handled_here {
                    self.local.release_held_note(&hold.file, file_dev)?;
                }
                // One that lies at another place here comes from there by itself.
                let row = self.local.seen(&entry.id)?;
                let lies = |row: &Seen| {
                    let there = sample_at(&bound.dir, &row.path);
                    matches!(there, Ok(Some((_, _, sample))) if identity_of(row, &sample))
                };
                if !row.is_some_and(|row| fold_path(&row.path) != fold_path(path) && lies(&row)) {
                    if self.awaits_file_list(drive)? {
                        return Ok(false);
                    }
                    let listed = match self.listed(entry) {
                        Ok(listed) => listed,
                        Err(FilesError::Row(_)) if self.awaits_file_list(drive)? => {
                            return Ok(false);
                        }
                        Err(error) => return Err(error),
                    };
                    self.materialize_recovered(entry, listed, &mut |_| {})?;
                }
                Ok(true)
            }
        }
    }

    /// Whether a file that is live on `drive` has these bytes.
    fn lives(&self, drive: &str, content_id: &str) -> Result<bool, FilesError> {
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        let found = self.source.replica.query(
            "SELECT 1 AS one FROM files_entries \
             WHERE drive_key = ? AND content_id = ? AND lifecycle = 'live' LIMIT 1",
            &[json!(key), json!(content_id)],
        )?;
        Ok(!found.is_empty())
    }

    /// Fetch the held files of `drive` that are missing.
    fn fetch_missing(&self, drive: &str) -> Result<(), FilesError> {
        if self.awaits_file_list(drive)? {
            return Ok(());
        }
        let mut missing = self.local.holds(drive)?;
        missing.retain(|hold| hold.why == HeldWhy::Missing);
        // Every round comes by here.
        if missing.is_empty() {
            return Ok(());
        }
        let puts = self.queue.load()?;
        let waiting: HashSet<&str> = puts.iter().map(Pending::entry_id).collect();
        let caught_up = self.is_caught_up(drive)?;
        for hold in missing {
            if self.awaits_file_list(drive)? {
                return Ok(());
            }
            let id = &hold.file.entry_id;
            let Some(entry) = self.entry(id)? else {
                // A new file whose queued put was dropped never reached the server.
                if caught_up
                    && !self.awaits_file_list(drive)?
                    && !waiting.contains(id.as_str())
                    && !self.server_had(&hold.file)?
                {
                    self.local.forget_seen(id)?;
                    self.local.delete_row(id)?;
                    self.local.rehold(&hold, None)?;
                }
                continue;
            };
            if !is_file(&entry) {
                if self.awaits_file_list(drive)? {
                    return Ok(());
                }
                // Deleted elsewhere, and not here: nothing speaks of it any more.
                self.local.rehold(&hold, None)?;
                self.local.forget_seen(id)?;
                self.local.delete_row(id)?;
                continue;
            }
            if self.transfer.is_none() {
                return Ok(());
            }
            let listed = match self.listed(&entry) {
                Ok(listed) => listed,
                Err(FilesError::Row(_)) if self.awaits_file_list(drive)? => return Ok(()),
                Err(error) => return Err(error),
            };
            match self.materialize_recovered(&entry, listed, &mut |_| {}) {
                Ok(_) => {
                    // One that was on its way here for the first time was nobody's to delete.
                    let was_here = !hold.file.content_id.is_empty();
                    self.local
                        .rehold(&hold, was_here.then_some(HeldWhy::Back))?;
                }
                // It may not be here any more.
                Err(FilesError::Labelled(_)) => {
                    self.local.forget_seen(id)?;
                    self.local.rehold(&hold, None)?;
                }
                Err(FilesError::Offline(_)) => return Ok(()),
                // Somebody's file by now, no room, or no answer: it stays held and said.
                Err(error) => {
                    let failed = crate::organise::sentence(&error);
                    self.local.note_failure(&hold, Some(&failed))?;
                }
            }
        }
        Ok(())
    }

    /// What is held of `drive`. A held or pre-stop missing file that appears under another
    /// name — including across drives, before the first walk, after choosing `Theirs`, or
    /// after confirming `Back` — is held there until the person explicitly sends it.
    pub(crate) fn follow_renamed(&self, drive: &str, disk: &Disk) -> Result<Vec<Hold>, FilesError> {
        if self.local.is_unwalked(drive)? {
            return self.local.holds(drive);
        }
        let mut all = Vec::new();
        let mut drive_folders: HashMap<String, std::path::PathBuf> = HashMap::new();
        for row in self.local.drives()? {
            if let Some(folder) = row.folder {
                drive_folders.insert(row.drive.clone(), folder);
            }
            all.extend(self.local.holds(&row.drive)?);
        }
        let unsure_all = self.local.unsure_all()?;
        let remembered = self.local.remembered_holds()?;
        let start = self.local.start()?;
        let is_there = |hold: &Hold| {
            let there = disk.file_at(&hold.file.path);
            there.is_some_and(|there| identity_of(&hold.file, &there.sample))
        };
        let of_here = |hold: &Hold| hold.file.drive == drive;
        let follows = |hold: &&Hold| {
            !matches!(hold.why, HeldWhy::Folder | HeldWhy::Unread)
                && hold.file.inode != 0
                && !(of_here(hold) && is_there(hold))
        };
        let left: Vec<&Hold> = all.iter().filter(follows).collect();
        let mut by_inode: HashMap<u64, Vec<usize>> = HashMap::new();
        if !left.is_empty() || !unsure_all.is_empty() || !remembered.is_empty() {
            for (at, file) in disk.files.iter().enumerate() {
                by_inode.entry(file.sample.inode).or_default().push(at);
            }
        }
        let mut moved = Vec::new();
        let mut queued_places: HashSet<String> = HashSet::new();
        let make_seen = |found: &DiskFile, known_content: Option<&str>| -> (Seen, bool) {
            if let Some(content) = known_content.filter(|c| !c.is_empty()) {
                return (
                    Seen {
                        entry_id: String::new(),
                        drive: drive.to_owned(),
                        path: found.rel.clone(),
                        content_id: content.to_owned(),
                        size: found.sample.size,
                        mtime_ns: found.sample.mtime_ns,
                        inode: found.sample.inode,
                    },
                    false,
                );
            }
            match content_of(&found.abs, &found.sample) {
                Some(content) => (
                    Seen {
                        entry_id: String::new(),
                        drive: drive.to_owned(),
                        path: found.rel.clone(),
                        content_id: content,
                        size: found.sample.size,
                        mtime_ns: found.sample.mtime_ns,
                        inode: found.sample.inode,
                    },
                    false,
                ),
                None => (
                    Seen {
                        entry_id: String::new(),
                        drive: drive.to_owned(),
                        path: found.rel.clone(),
                        content_id: found.sample.ctime_ns.to_string(),
                        size: found.sample.size,
                        mtime_ns: found.sample.mtime_ns,
                        inode: found.sample.inode,
                    },
                    true,
                ),
            }
        };
        for hold in left {
            let Some(indices) = by_inode.get(&hold.file.inode) else {
                continue;
            };
            let hold_folder = drive_folders
                .get(&hold.file.drive)
                .map(std::path::PathBuf::as_path);
            for &at in indices {
                let found = &disk.files[at];
                if !hold_matches_dev(hold, hold_folder, &remembered, found.dev) {
                    continue;
                }
                let matches = if hold.file.mtime_ns != 0 {
                    identity_of(&hold.file, &found.sample)
                } else {
                    !start.is_before(&found.sample)
                };
                if !matches {
                    continue;
                }
                let place = fold_path(&found.rel);
                if of_here(hold) && place == fold_path(&hold.file.path) {
                    continue;
                }
                let is_here = |file: &Seen| file.drive == drive && fold_path(&file.path) == place;
                let known_content =
                    (hold.file.mtime_ns != 0).then_some(hold.file.content_id.as_str());
                let (file, unread) = make_seen(found, known_content);
                if queued_places.contains(&place)
                    || self.local.rows_of(&file)?.iter().any(is_here)
                    || all.iter().any(|one| is_here(&one.file) && is_there(one))
                {
                    continue;
                }
                // Release or transition the original place once the file no longer lies there.
                // When an entire parent folder on this drive moved, wait until `structure()`
                // tries to rename that folder before marking its old paths Missing (otherwise
                // a concurrent round would recreate the old folder and split the rename).
                let gone_there = of_here(hold) || !self.lies_there(hold)?;
                let folder_moved_here = of_here(hold)
                    && hold.why == HeldWhy::Differs
                    && !parent_of(&hold.file.path).is_empty()
                    && !disk.has_dir(parent_of(&hold.file.path));
                if gone_there
                    && !folder_moved_here
                    && (hold.why == HeldWhy::Differs
                        || (of_here(hold) && hold.why == HeldWhy::Copy))
                {
                    self.local.rehold(hold, Some(HeldWhy::Missing))?;
                } else if gone_there && matches!(hold.why, HeldWhy::Stray | HeldWhy::Loose) {
                    self.local.rehold(hold, None)?;
                }
                let why = if unread {
                    HeldWhy::Unread
                } else if (hold.why == HeldWhy::Stray && of_here(hold))
                    || (hold.file.mtime_ns == 0 && self.lives(drive, &file.content_id)?)
                {
                    HeldWhy::Stray
                } else {
                    HeldWhy::Loose
                };
                queued_places.insert(place);
                moved.push(Hold {
                    file,
                    dev: found.dev,
                    why,
                    failed: None,
                });
            }
        }
        // Pre-stop unsure files from any drive that moved before their own drive walked.
        // `unsure` does not store a per-file device id (the file may live on a nested mount),
        // so match conservatively across devices rather than substituting the drive root's dev.
        for was in &unsure_all {
            if was.inode == 0 {
                continue;
            }
            let Some(indices) = by_inode.get(&was.inode) else {
                continue;
            };
            for &at in indices {
                let found = &disk.files[at];
                let place = fold_path(&found.rel);
                if was.drive == drive && place == fold_path(&was.path) {
                    continue;
                }
                if start.is_before(&found.sample) {
                    continue;
                }
                let is_here = |file: &Seen| file.drive == drive && fold_path(&file.path) == place;
                let (file, unread) = make_seen(found, None);
                if queued_places.contains(&place)
                    || self.local.rows_of(&file)?.iter().any(is_here)
                    || all.iter().any(|one| is_here(&one.file) && is_there(one))
                {
                    continue;
                }
                let why = if unread {
                    HeldWhy::Unread
                } else if self.lives(drive, &file.content_id)? {
                    HeldWhy::Stray
                } else {
                    HeldWhy::Loose
                };
                queued_places.insert(place);
                moved.push(Hold {
                    file,
                    dev: found.dev,
                    why,
                    failed: None,
                });
            }
        }
        // Held or missing identities remembered across Copy/Back completion and offline drives.
        for rem in &remembered {
            if rem.inode == 0 {
                continue;
            }
            let Some(indices) = by_inode.get(&rem.inode) else {
                continue;
            };
            for &at in indices {
                let found = &disk.files[at];
                if !rem.matches_dev(found.dev) {
                    continue;
                }
                let matches = if rem.mtime_ns != 0 {
                    found.sample.size == rem.size
                        && found.sample.mtime_ns == rem.mtime_ns
                        && found.sample.inode == rem.inode
                } else {
                    !start.is_before(&found.sample)
                };
                if !matches {
                    continue;
                }
                let place = fold_path(&found.rel);
                let is_here = |file: &Seen| file.drive == drive && fold_path(&file.path) == place;
                let known_content = (rem.mtime_ns != 0).then_some(rem.content_id.as_str());
                let (file, unread) = make_seen(found, known_content);
                if queued_places.contains(&place)
                    || self.local.rows_of(&file)?.iter().any(is_here)
                    || all.iter().any(|one| is_here(&one.file) && is_there(one))
                {
                    continue;
                }
                let why = if unread {
                    HeldWhy::Unread
                } else if rem.mtime_ns == 0 && self.lives(drive, &file.content_id)? {
                    HeldWhy::Stray
                } else {
                    HeldWhy::Loose
                };
                queued_places.insert(place);
                moved.push(Hold {
                    file,
                    dev: found.dev,
                    why,
                    failed: None,
                });
            }
        }
        if moved.is_empty() && all.iter().all(|hold| !of_here(hold)) {
            return Ok(Vec::new());
        }
        self.local.looked_at(&[], &moved)?;
        self.local.holds(drive)
    }

    /// What of `disk` a pass leaves alone. What somebody saved again or took away since it
    /// was held is held no more, and theirs.
    pub(crate) fn held_here(
        &self,
        drive: &str,
        disk: &Disk,
        tree: &LiveTree<'_>,
    ) -> Result<HeldHere, FilesError> {
        let mut here = HeldHere::default();
        let unwalked = self.local.is_unwalked(drive)?;
        let holds = if unwalked {
            self.local.holds(drive)?
        } else {
            self.follow_renamed(drive, disk)?
        };
        let moved_in_folder: HashSet<(u64, u64, i128)> = holds
            .iter()
            .filter(|h| h.why != HeldWhy::Differs && disk.file_at(&h.file.path).is_some())
            .map(|h| (h.file.inode, h.file.size, h.file.mtime_ns))
            .collect();
        for mut hold in holds {
            let place = fold_path(&hold.file.path);
            let is_held = matches!(
                hold.why,
                HeldWhy::Differs | HeldWhy::Copy | HeldWhy::Stray | HeldWhy::Loose
            );
            let owner = tree.at(&hold.file.path)?.filter(|_| is_held);
            if let Some(owner) = owner.filter(|one| one.id != hold.file.entry_id && is_file(one)) {
                // The drive has given the place to a file of its own since.
                let same = owner.content_id.as_ref() == Some(&hold.file.content_id);
                let row = self.local.seen(&owner.id)?;
                if same && row.is_some_and(|row| fold_path(&row.path) != place) {
                    // It lies elsewhere here, and comes to where the same bytes are in its way.
                    self.take_away(&hold)?;
                    here.closed.insert(place);
                    self.local.rehold(&hold, None)?;
                    continue;
                }
                hold.file.entry_id.clone_from(&owner.id);
                hold.dev = disk.file_at(&hold.file.path).map_or(0, |f| f.dev);
                hold.why = HeldWhy::Differs;
                self.local.looked_at(&[], std::slice::from_ref(&hold))?;
            }
            let file = &hold.file;
            let there = disk.file_at(&file.path);
            let as_it_was = there.is_some_and(|there| identity_of(file, &there.sample));
            let cannot_tell = disk.incomplete || disk.is_skipped(&file.path);
            let entry = match hold.why {
                HeldWhy::Differs | HeldWhy::Copy | HeldWhy::Missing => {
                    self.entry(&file.entry_id)?
                }
                _ => None,
            };
            let goes_to = match hold.why {
                HeldWhy::Missing => entry.as_ref().and_then(|entry| self.path_of(entry).ok()),
                _ => None,
            };
            let taken =
                goes_to.is_some_and(|(at, path)| at == drive && disk.file_at(&path).is_some());
            let as_folder = disk.dir_id(&file.path).map(|(_, inode)| inode) == Some(file.inode);
            match hold.why {
                HeldWhy::Unread => {
                    let known =
                        |there: &DiskFile| there.sample.ctime_ns.to_string() == file.content_id;
                    let unlisted = disk.unlisted.iter();
                    let mut above = unlisted.map(|dir| fold_path(dir));
                    if there.is_some_and(known)
                        || there.is_none() && disk.is_skipped(&file.path)
                        || above.any(|dir| under(&place, &dir))
                    {
                        here.closed.insert(place);
                        here.rows.insert(file.entry_id.clone());
                    } else {
                        self.local.look_again(&hold)?;
                    }
                }
                // It holds what the drive has by now.
                _ if hold.why != HeldWhy::Missing
                    && entry
                        .is_some_and(|one| one.content_id.as_ref() == Some(&file.content_id)) =>
                {
                    self.local.rehold(&hold, None)?;
                    let file_dev = there.map_or(0, |f| f.dev);
                    self.local.release_held_note(file, file_dev)?;
                }
                HeldWhy::Back => {}
                HeldWhy::Missing if there.is_none() && !taken => {
                    here.rows.insert(file.entry_id.clone());
                }
                HeldWhy::Folder if as_folder => {
                    here.closed.insert(place);
                }
                _ if as_it_was || there.is_none() && cannot_tell => {
                    here.closed.insert(place);
                    here.rows.insert(file.entry_id.clone());
                }
                // It went in as a copy, or somebody took it away: the drive's version comes.
                HeldWhy::Copy if there.is_none() => {
                    here.rows.insert(file.entry_id.clone());
                }
                // Taken away, and it was only held: it comes back once, and is said.
                // Defer while unwalked or while a whole folder rename is being paired on this pass.
                HeldWhy::Differs if there.is_none() => {
                    let defer = unwalked
                        || (!parent_of(&file.path).is_empty()
                            && !disk.has_dir(parent_of(&file.path))
                            && moved_in_folder.contains(&(file.inode, file.size, file.mtime_ns)));
                    if !defer {
                        self.local.rehold(&hold, Some(HeldWhy::Missing))?;
                    }
                    here.rows.insert(file.entry_id.clone());
                }
                _ => {
                    // No fetch of it goes on into what is somebody's now.
                    self.local.end_flight(&file.entry_id)?;
                    self.local.rehold(&hold, None)?;
                }
            }
        }
        Ok(here)
    }

    /// After `structure()` finishes pairing folder renames: any `Differs` hold whose parent
    /// folder is still missing on disk (was not renamed on the server) transitions to `Missing`
    /// so the original is fetched back and not listed twice.
    pub(crate) fn settle_deferred_folder_holds(
        &self,
        drive: &str,
        disk: &Disk,
    ) -> Result<(), FilesError> {
        if disk.incomplete || self.local.is_unwalked(drive)? {
            return Ok(());
        }
        for hold in self.local.holds(drive)? {
            let parent = parent_of(&hold.file.path);
            if hold.why == HeldWhy::Differs
                && !parent.is_empty()
                && !disk.has_dir(parent)
                && !disk.is_skipped(parent)
                && !disk.is_skipped(&hold.file.path)
                && disk.file_at(&hold.file.path).is_none()
            {
                self.local.rehold(&hold, Some(HeldWhy::Missing))?;
            }
        }
        Ok(())
    }

    /// After a folder rename `from -> to` succeeds on the server, drop superseded `Differs`
    /// holds still pointing at `from/...` whose files are already held under `to/...`.
    pub(crate) fn drop_moved_folder_holds(
        &self,
        drive: &str,
        from: &str,
    ) -> Result<(), FilesError> {
        let from_fold = fold_path(from);
        for hold in self.local.holds(drive)? {
            if hold.why == HeldWhy::Differs && under(&fold_path(&hold.file.path), &from_fold) {
                self.local.rehold(&hold, None)?;
            }
        }
        Ok(())
    }

    /// The first time a pass walks a drive's folder after a stop: of the files no row
    /// speaks of, hold those that keeper itself may have moved or removed, and with them
    /// folders the drive does not have. Nothing of the drive is sent before all of them were
    /// looked at; `judged` are those that may be, from one pass to the next.
    pub(crate) fn hold_strays(
        &self,
        scan: &Scan<'_>,
        judged: &mut HashMap<String, FileSample>,
    ) -> Result<Looked, FilesError> {
        let (drive, disk) = (scan.drive.as_str(), &scan.disk);
        if !self.local.is_unwalked(drive)? {
            judged.clear();
            return Ok(Looked::Whole);
        }
        if self.local.folder_generation(drive)?.as_deref() != Some(scan.generation.as_str()) {
            judged.clear();
            return Ok(Looked::Again);
        }
        if !self.local.unsure(drive)?.is_empty() {
            return Ok(Looked::Again);
        }
        if self.awaits_file_list(drive)? {
            return Ok(Looked::Waits);
        }
        // No version comes any more of a file the drive has deleted meanwhile.
        let mut looked = Looked::Whole;
        for (id, _) in self.local.flights(drive)? {
            if self.entry(&id)?.is_some_and(|entry| !is_file(&entry)) {
                self.local.end_flight(&id)?;
                looked = Looked::Again;
            }
        }
        if looked == Looked::Again {
            return Ok(looked);
        }
        let mut rows: HashMap<String, Vec<Seen>> = HashMap::new();
        for row in self.local.seen_in(drive)? {
            rows.entry(fold_path(&row.path)).or_default().push(row);
        }
        // What was looked at and is found at another place now was moved since, by a person.
        let gone = scan.vanished.iter().map(|one| &one.seen);
        let moved: HashSet<(u64, u64, i128)> = gone
            .map(|seen| (seen.inode, seen.size, seen.mtime_ns))
            .collect();
        let (were, start) = (self.missing_files()?, self.local.start()?);
        // Folders keeper knew by their device and inode: pre-stop snapshots are kept untouched
        // by mkdir, pin, and materialize until the walk finishes, so a file inside a renamed
        // folder is still traced back to its former place.
        let stop_places = self.local.stop_folder_places(drive)?;
        let mut renamed_dirs: HashMap<_, String> = HashMap::new();
        let mut dir_entry_ids: HashMap<_, String> = HashMap::new();
        for (entry_id, dir_id) in self
            .local
            .folder_ids(drive, disk.dev)?
            .into_iter()
            .chain(self.local.stop_folder_ids(drive, disk.dev)?)
        {
            let orig = match scan.tree.path_of(&entry_id)? {
                Some(orig) => Some(orig.to_string()),
                None => stop_places.get(&entry_id).cloned(),
            };
            if let Some(orig) = orig {
                renamed_dirs.insert(dir_id, orig);
            }
            dir_entry_ids.insert(dir_id, entry_id);
        }
        let mut holds = Vec::new();
        let mut newly_judged: Vec<(String, FileSample)> = Vec::new();
        let began = Instant::now();
        // What waits to be made here, by its folder and name.
        let puts = self.queue.load()?;
        let mut waiting: HashMap<(&str, String), Vec<&str>> = HashMap::new();
        for put in puts.iter().filter(|put| {
            !put.landed && put.drive == drive && matches!(put.op, PendingOp::Create { .. })
        }) {
            let (above, name) = put.place();
            waiting
                .entry((above, name_fold(name)))
                .or_default()
                .push(put.content_id.as_str());
        }
        let new = scan.new_files.iter().chain(&scan.awaited);
        let new = new.map(|index| (*index, ""));
        let changed = scan.changed.iter();
        let changed = changed.map(|(index, entry)| (*index, entry.id.as_str()));
        for (index, id) in new.chain(changed) {
            let (file, place) = (&disk.files[index], fold_path(&disk.files[index].rel));
            let sample = &file.sample;
            // A row speaks of it: it was looked at before.
            let of = |row: &Seen| row.entry_id == id || identity_of(row, sample);
            if rows.get(&place).is_some_and(|rows| rows.iter().any(of))
                || moved.contains(&(sample.inode, sample.size, sample.mtime_ns))
                || start.is_before(sample)
                || judged.get(&file.rel) == Some(sample)
            {
                continue;
            }
            if began.elapsed() >= AT_ONCE {
                looked = Looked::Again;
                break;
            }
            let former = (!renamed_dirs.is_empty()).then(|| {
                let mut dir = parent_of(&file.rel);
                while !dir.is_empty() {
                    if let Some(orig) = disk.dir_id(dir).and_then(|id| renamed_dirs.get(&id)) {
                        if fold_path(orig) != fold_path(dir) {
                            if let Some(tail) =
                                file.rel.strip_prefix(dir).and_then(|s| s.strip_prefix('/'))
                            {
                                return Some(join(orig, tail));
                            }
                        }
                    }
                    dir = parent_of(dir);
                }
                None
            });
            let former = former.flatten();
            // Match pending Creates under the current parent, the recorded former parent path,
            // and the recorded pre-stop entry ID of the containing directory.
            let mut awaited_list: Vec<&str> = Vec::new();
            for rel in std::iter::once(file.rel.as_str()).chain(former.as_deref()) {
                if let Some(dir) = scan.tree.at(parent_of(rel))? {
                    let leaf_name = rel.rsplit_once('/').map_or(rel, |(_, name)| name);
                    if let Some(digests) = waiting.get(&(dir.id.as_str(), name_fold(leaf_name))) {
                        awaited_list.extend(digests.iter().copied());
                    }
                }
            }
            let parent_rel = parent_of(&file.rel);
            if !parent_rel.is_empty() {
                if let Some(parent_entry_id) = disk
                    .dir_id(parent_rel)
                    .and_then(|id| dir_entry_ids.get(&id))
                {
                    let leaf_name = file
                        .rel
                        .rsplit_once('/')
                        .map_or(&*file.rel, |(_, name)| name);
                    if let Some(digests) =
                        waiting.get(&(parent_entry_id.as_str(), name_fold(leaf_name)))
                    {
                        awaited_list.extend(digests.iter().copied());
                    }
                }
            }
            let awaited = (!awaited_list.is_empty()).then_some(awaited_list.as_slice());
            let at = self::place(drive, &file.rel, id);
            let known = (&were, awaited, former.as_deref());
            match self.judge(&scan.tree, &at, &file.abs, file.dev, sample, known)? {
                Judged::Goes => {
                    newly_judged.push((file.rel.clone(), *sample));
                }
                Judged::Held(held) => holds.push(held),
                Judged::Waits => looked = Looked::Waits,
            }
        }
        // A file of which only its put is left (new Create, or a Replace whose `seen` row was
        // cleared by a departure before a stop): no row in `seen` spoke of it during `look_at_rows`.
        let known: HashSet<&str> = (rows.values().flatten())
            .map(|row| row.entry_id.as_str())
            .collect();
        let mut last_copies: Vec<LastCopy> = Vec::new();
        for of in &LastPuts::of(&puts, drive).0 {
            let is_known = of.iter().any(|put| known.contains(put.entry_id()));
            if is_known {
                continue;
            }
            let path = match &of[0].op {
                PendingOp::Create {
                    parent_id, name, ..
                } => scan.tree.path_of(parent_id)?.map(|dir| join(&dir, name)),
                PendingOp::Replace {
                    entry_id,
                    parent_id,
                    name,
                    ..
                } => match scan.tree.path_of(entry_id)? {
                    Some(path) => Some(path.to_string()),
                    None => scan.tree.path_of(parent_id)?.map(|dir| join(&dir, name)),
                },
            };
            let there = path.and_then(|path| disk.file_at(&path));
            let here = there.and_then(|file| content_of(&file.abs, &file.sample));
            last_copies.extend(LastPuts::last_copy_of(of, here.as_deref()));
        }
        let filled: HashSet<String> = (disk.files.iter())
            .flat_map(|file| {
                std::iter::successors(Some(parent_of(&file.rel)), |at| {
                    (!at.is_empty()).then(|| parent_of(at))
                })
            })
            .map(fold_path)
            .collect();
        let bare = scan
            .new_dirs
            .iter()
            .filter(|rel| !filled.contains(&fold_path(rel)));
        let bare = bare.filter_map(|rel| Some((rel, disk.dir_id(rel)?.1, HeldWhy::Folder)));
        // Those that cannot be listed are looked into when that changes.
        let unlisted = disk.unlisted.iter().map(|rel| (rel, 0, HeldWhy::Unread));
        for (rel, inode, why) in bare.chain(unlisted) {
            if rel.is_empty() {
                looked = Looked::Waits;
                continue;
            }
            let file = Seen {
                inode,
                ..self::place(drive, rel, "")
            };
            let failed = None;
            holds.push(Hold {
                file,
                dev: 0,
                why,
                failed,
            });
        }
        #[cfg(test)]
        if let Some(hook) = &self.seam.before_finish_walk {
            hook(self);
        }
        if self.awaits_file_list(drive)? {
            return Ok(Looked::Waits);
        }
        let done = looked == Looked::Whole;
        if !self
            .local
            .finish_walk(drive, &scan.generation, &holds, &last_copies, done)?
        {
            judged.clear();
            return Ok(Looked::Again);
        }
        judged.extend(newly_judged);
        if done && !holds.is_empty() {
            return Ok(Looked::Again);
        }
        Ok(looked)
    }

    /// The files across all drives of this domain, indexed by per-file device id (or `0`
    /// where unknown), of which a row spoke and which are missing, unsure, or remembered
    /// as held since the stop.
    fn missing_files(&self) -> Result<MissingFiles, FilesError> {
        let mut any_dev = HashSet::new();
        let mut by_dev: HashMap<u64, HashSet<u64>> = HashMap::new();
        for row in self.local.drives()? {
            for hold in self.local.holds(&row.drive)? {
                if matches!(hold.why, HeldWhy::Missing | HeldWhy::Back) && hold.file.inode != 0 {
                    // `held` does not store a per-file device id; keep conservative.
                    any_dev.insert(hold.file.inode);
                }
            }
        }
        for was in self.local.unsure_all()? {
            if was.inode != 0 {
                any_dev.insert(was.inode);
            }
        }
        for rem in self.local.remembered_holds()? {
            if rem.inode == 0 {
                continue;
            }
            if rem.dev == 0 {
                any_dev.insert(rem.inode);
            } else {
                by_dev.entry(rem.dev).or_default().insert(rem.inode);
            }
        }
        Ok(MissingFiles { any_dev, by_dev })
    }

    /// What a file at `at`, of which no row speaks, is after a stop, where the files `were`
    /// are not found at their places, a put of `awaited` waits for this one, and `former` is
    /// its place inside a folder renamed before the look.
    fn judge(
        &self,
        tree: &LiveTree<'_>,
        at: &Seen,
        abs: &std::path::Path,
        file_dev: u64,
        sample: &FileSample,
        (were, awaited, former): (&MissingFiles, Option<&[&str]>, Option<&str>),
    ) -> Result<Judged, FilesError> {
        let Some(content) = content_of(abs, sample) else {
            let changed = sample.ctime_ns.to_string();
            return Ok(Judged::Held(hold(
                at,
                file_dev,
                sample,
                changed,
                HeldWhy::Unread,
            )));
        };
        let why = match tree.at(&at.path)? {
            Some(entry) if entry.content_id.as_ref() == Some(&content) => return Ok(Judged::Goes),
            Some(_) => HeldWhy::Differs,
            // The put was made of this file, and says what it was.
            None if awaited.is_some_and(|list| list.contains(&content.as_str())) => {
                return Ok(Judged::Goes);
            }
            None if awaited.is_some() => HeldWhy::Loose,
            None if sample.size == 0 => HeldWhy::Stray,
            None => match self.drive_has(&at.drive, tree, &at.path, &content, sample.size)? {
                Known::InDrive => HeldWhy::Stray,
                // The store holds these bytes, with no entry of this drive naming them:
                // hold it so it is not sent by itself, and never unlink without a drive copy.
                Known::Stored => HeldWhy::Loose,
                // The stop took its name back, and may have taken of what is in it.
                _ if were.contains(file_dev, sample.inode) => HeldWhy::Loose,
                // The stop may have brought back what went with the drive's file there, or at
                // its former place inside a folder renamed before the look.
                Known::HasNot
                    if self.had_a_file_at(tree, &at.path)?
                        || self.known_under_former(tree, former)? =>
                {
                    HeldWhy::Loose
                }
                Known::HasNot => return Ok(Judged::Goes),
                Known::NotNow => return Ok(Judged::Waits),
                // It answers, and will not say: a person has to, and nothing else waits for it.
                Known::Refused => HeldWhy::Loose,
            },
        };
        Ok(Judged::Held(hold(at, file_dev, sample, content, why)))
    }

    /// Whether the drive has or had a file at `former` (inside a renamed drive folder).
    fn known_under_former(
        &self,
        tree: &LiveTree<'_>,
        former: Option<&str>,
    ) -> Result<bool, FilesError> {
        let Some(former) = former else {
            return Ok(false);
        };
        Ok(tree.at(former)?.is_some() || self.had_a_file_at(tree, former)?)
    }

    /// Whether the drive has deleted a file that was at `rel`.
    fn had_a_file_at(&self, tree: &LiveTree<'_>, rel: &str) -> Result<bool, FilesError> {
        let Some(above) = tree.at(parent_of(rel))? else {
            return Ok(false);
        };
        let name = rel.rsplit_once('/').map_or(rel, |(_, name)| name);
        let ever = self.children_by_fold_ever(&above.id, &name_fold(name))?;
        Ok(ever.iter().any(|one| one.kind == Kind::File))
    }

    /// Whether `drive` has these bytes, or had them: its entries say so, or the server,
    /// which holds what earlier versions held.
    fn drive_has(
        &self,
        drive: &str,
        tree: &LiveTree<'_>,
        rel: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Known, FilesError> {
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        let found = self.source.replica.query(
            "SELECT 1 AS one FROM files_entries WHERE drive_key = ? AND content_id = ? LIMIT 1",
            &[json!(key), json!(content_id)],
        )?;
        if !found.is_empty() {
            return Ok(Known::InDrive);
        }
        let (Some(transfer), LinkState::Connected) =
            (&self.transfer, self.source.replica.state().link)
        else {
            return Ok(Known::NotNow);
        };
        // As an upload into the first folder above it that the drive has.
        let mut above = parent_of(rel);
        let parent = loop {
            match tree.at(above)? {
                Some(dir) if dir.kind == Kind::Dir => break dir,
                _ if above.is_empty() => return Ok(Known::NotNow),
                _ => above = parent_of(above),
            }
        };
        let name = rel.rsplit_once('/').map_or(rel, |(_, name)| name);
        let target = UploadTarget::Create {
            parent_id: &parent.id,
            name,
        };
        Ok(match transfer.holds(content_id, size, target) {
            Ok(true) => Known::Stored,
            Ok(false) => Known::HasNot,
            Err(error) if unreachable(&error) => Known::NotNow,
            Err(error) => {
                tracing::warn!(%error, "files: the server does not say whether it knows a file");
                Known::Refused
            }
        })
    }

    /// Whether a local row (`seen`, `unsure`, or `held`) may be shown through a
    /// restricted view.
    fn seen_is_visible(&self, seen: &Seen, include_content: bool) -> Result<bool, FilesError> {
        if !self.lesser {
            return Ok(true);
        }
        let mut place = serde_json::Map::new();
        place.insert("drive".to_owned(), json!(seen.drive));
        place.insert("path".to_owned(), json!(seen.path));
        if !seen.entry_id.is_empty() {
            place.insert("entry_id".to_owned(), json!(seen.entry_id));
        }
        if include_content && !seen.content_id.is_empty() {
            place.insert("content_id".to_owned(), json!(seen.content_id));
        }
        Ok(self.source.replica.lets_out(&Value::Object(place))?)
    }

    /// Open the regular file at `path` below `bound` once without following
    /// symbolic links along any component or at the leaf.
    fn open_at(root: &DirHandle, path: &str) -> std::io::Result<(std::fs::File, u64, FileSample)> {
        let (parents, leaf_name) = path.rsplit_once('/').unwrap_or(("", path));
        let dir = root.descend(parents.split('/').filter(|part| !part.is_empty()), false)?;
        dir.open_regular_no_follow(OsStr::new(leaf_name))
    }

    /// Whether a held or materialized local file on disk is a readable regular
    /// non-symlink file and, for taggable filenames, open under the shared tag
    /// rule. Fails closed on any missing file, symlink, non-regular entry,
    /// unreadable file, or tag refusal.
    pub(crate) fn local_disk_is_open(
        &self,
        drive: &str,
        path: &str,
        size_hint: u64,
    ) -> Result<bool, FilesError> {
        let name = path.rsplit_once('/').map_or(path, |(_, leaf)| leaf);
        let taggable = keeper_private::can_hold_a_tag(name);
        let max_bytes = keeper_private::max_bytes_for(name);
        if taggable && size_hint > max_bytes {
            return Ok(false);
        }
        let Some(folder) = self.local.folder_binding(drive)?.folder else {
            return Ok(false);
        };
        let Ok(bound) = self.bound_folder(drive, &folder)? else {
            return Ok(false);
        };
        let Ok((file, _, sample)) = Self::open_at(&bound.dir, path) else {
            return Ok(false);
        };
        if !taggable {
            return Ok(true);
        }
        if sample.size > max_bytes {
            return Ok(false);
        }
        let Ok(bytes) = crate::folder::read_bounded(file, max_bytes) else {
            return Ok(false);
        };
        Ok(keeper_private::judge_bytes(name, &bytes))
    }

    /// Whether a file at `path` inside `drive`'s bound folder is a readable
    /// regular file (and open under the shared tag rule if taggable) when
    /// present on disk. Returns `Ok(true)` only when no entry exists at `path`
    /// (caller must still check manifest visibility) or when the single
    /// no-follow open succeeds and passes any tag check; fails closed on any
    /// symlink, non-regular entry, unbound folder, or read error.
    pub(crate) fn local_disk_if_present_is_open(
        &self,
        drive: &str,
        path: &str,
    ) -> Result<bool, FilesError> {
        let Some(folder) = self.local.folder_binding(drive)?.folder else {
            return Ok(true);
        };
        let Ok(bound) = self.bound_folder(drive, &folder)? else {
            return Ok(false);
        };
        let (file, _, sample) = match Self::open_at(&bound.dir, path) {
            Ok(opened) => opened,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(_) => return Ok(false),
        };
        let name = path.rsplit_once('/').map_or(path, |(_, leaf)| leaf);
        if !keeper_private::can_hold_a_tag(name) {
            return Ok(true);
        }
        let max_bytes = keeper_private::max_bytes_for(name);
        if sample.size > max_bytes {
            return Ok(false);
        }
        let Ok(bytes) = crate::folder::read_bounded(file, max_bytes) else {
            return Ok(false);
        };
        Ok(keeper_private::judge_bytes(name, &bytes))
    }

    /// Open a regular file at `rel` inside `drive`'s bound folder once without
    /// following links, and read at most `max_bytes` bytes from the same handle.
    pub(crate) fn local_disk_bytes_in_drive(
        &self,
        drive: &str,
        rel: &str,
        max_bytes: u64,
    ) -> Option<Vec<u8>> {
        let folder = self.local.folder_binding(drive).ok()?.folder?;
        let bound = self.bound_folder(drive, &folder).ok()?.ok()?;
        let (file, _, sample) = Self::open_at(&bound.dir, rel).ok()?;
        if sample.size > max_bytes {
            return None;
        }
        crate::folder::read_bounded(file, max_bytes).ok()
    }

    /// Whether a held entry may be shown or chosen through a restricted view.
    fn hold_is_visible(&self, hold: &Hold) -> Result<bool, FilesError> {
        if !self.lesser {
            return Ok(true);
        }
        if hold.why == HeldWhy::Unread {
            return Ok(false);
        }
        if !self.seen_is_visible(&hold.file, true)? {
            return Ok(false);
        }
        match hold.why {
            HeldWhy::Differs | HeldWhy::Stray | HeldWhy::Loose => {
                self.local_disk_is_open(&hold.file.drive, &hold.file.path, hold.file.size)
            }
            HeldWhy::Copy => {
                if !self.lies_there(hold)? {
                    return Ok(false);
                }
                self.local_disk_is_open(&hold.file.drive, &hold.file.path, hold.file.size)
            }
            HeldWhy::Back | HeldWhy::Missing => {
                self.local_disk_if_present_is_open(&hold.file.drive, &hold.file.path)
            }
            HeldWhy::Folder => Ok(true),
            HeldWhy::Unread => Ok(false),
        }
    }

    /// Whether an `unsure` row may be counted in `looking` through a restricted view.
    fn unsure_is_visible(&self, seen: &Seen) -> Result<bool, FilesError> {
        if !self.lesser {
            return Ok(true);
        }
        if !self.seen_is_visible(seen, true)? {
            return Ok(false);
        }
        self.local_disk_is_open(&seen.drive, &seen.path, seen.size)
    }

    /// Refuse a named held-file path when a restricted view hides the path or a
    /// held file at that path.
    ///
    /// # Errors
    ///
    /// [`FilesError::Private`] when the named path or its held file is hidden,
    /// or [`FilesError::Storage`] when local state cannot be read.
    pub fn check_held_path_visible(&self, drive: &str, target: &str) -> Result<(), FilesError> {
        if !self.lesser {
            return Ok(());
        }
        if !self
            .source
            .replica
            .lets_out(&json!({ "drive": drive, "path": target }))?
        {
            return Err(FilesError::Private);
        }
        let folded = fold_path(target);
        for hold in self.local.holds(drive)? {
            if (hold.file.path == target || fold_path(&hold.file.path) == folded)
                && !self.hold_is_visible(&hold)?
            {
                return Err(FilesError::Private);
            }
        }
        Ok(())
    }

    /// What is held of `drive`, for its card; `None` where nothing is.
    pub fn held_files(&self, drive: &str) -> Result<Option<HeldVm>, FilesError> {
        let (mut holds, looking) = (self.local.holds(drive)?, self.looking(drive)?);
        if self.lesser {
            let mut visible = Vec::with_capacity(holds.len());
            for hold in holds {
                if self.hold_is_visible(&hold)? {
                    visible.push(hold);
                }
            }
            holds = visible;
        }
        for hold in &mut holds {
            // Theirs is safe, and only the drive's version is still to come.
            if hold.why == HeldWhy::Copy && !self.lies_there(hold)? {
                hold.why = HeldWhy::Missing;
            }
        }
        if holds.is_empty() && looking.is_none() {
            return Ok(None);
        }
        let count = |is: &dyn Fn(HeldWhy) -> bool| {
            let found = holds.iter().filter(|hold| is(hold.why)).count();
            u32::try_from(found).unwrap_or(u32::MAX)
        };
        let line = |hold: &Hold| HeldLineVm {
            path: hold.file.path.clone(),
            why: hold.why,
            sentence: match (&hold.failed, hold.why) {
                (Some(failed), HeldWhy::Missing | HeldWhy::Copy) => failed,
                (_, HeldWhy::Stray) if hold.file.size == 0 => "Empty, and not on the drive.",
                (_, why) => why.sentence(),
            }
            .to_owned(),
        };
        let token = choice_token(&holds);
        let mut lines: Vec<HeldLineVm> = holds.iter().map(line).collect();
        lines.sort_by_key(|line| (!line.why.is_to_check(), line.why == HeldWhy::Back));
        lines.truncate(LINES);
        Ok(Some(HeldVm {
            to_check: count(&HeldWhy::is_to_check),
            coming: count(&|why| why == HeldWhy::Copy),
            missing: count(&|why| why == HeldWhy::Missing),
            back: count(&|why| why == HeldWhy::Back),
            unread: count(&|why| why == HeldWhy::Unread),
            lines,
            looking,
            choice_token: token,
        }))
    }

    /// Send a file a person chose, where no pass comes that would.
    fn put_held(&self, hold: &Hold) -> Result<Option<PutReport>, FilesError> {
        let (drive, path) = (hold.file.drive.clone(), hold.file.path.clone());
        let Some(folder) = self.local.folder_binding(&drive)?.folder else {
            return Ok(None);
        };
        let file = folder.join(&path);
        self.put_chosen_held(&file, &Target::Path { drive, path }, &mut |_| {})
            .map(Some)
    }

    /// Whether the held file still lies where it was held.
    fn lies_there(&self, hold: &Hold) -> Result<bool, FilesError> {
        let (drive, path) = (&hold.file.drive, &hold.file.path);
        let Some(folder) = self.local.folder_binding(drive)?.folder else {
            return Ok(false);
        };
        let Ok(bound) = self.bound_folder(drive, &folder)? else {
            return Ok(false);
        };
        let there = sample_at(&bound.dir, path);
        Ok(matches!(there, Ok(Some((_, _, sample))) if identity_of(&hold.file, &sample)))
    }

    /// How far the look at `drive`'s files is, and what it waits for.
    fn looking(&self, drive: &str) -> Result<Option<String>, FilesError> {
        let folder = self.local.folder_binding(drive)?.folder;
        let Some(folder) = folder.filter(|_| self.local.is_unwalked(drive).unwrap_or(true)) else {
            return Ok(None);
        };
        let unsure = self.local.unsure(drive)?;
        let left_count = if self.lesser {
            let mut count = 0usize;
            for seen in &unsure {
                if self.unsure_is_visible(seen)? {
                    count += 1;
                }
            }
            count
        } else {
            unsure.len()
        };
        let left = match left_count {
            0 => String::new(),
            1 => " 1 file is left.".to_owned(),
            left => format!(" {left} files are left."),
        };
        let here =
            self.bound_folder(drive, &folder)?.is_ok() && !self.is_unproven(drive, &folder)?;
        let queue_fails = self.locks.queue_fails.load(Ordering::Relaxed);
        let waits = match here {
            false => " It goes on when the disk that holds this folder is here.",
            true if queue_fails => {
                " It goes on when keeper can read and write its list of what waits to be sent (files-queue.json in its data folder)."
            }
            true if !self.is_caught_up(drive)? => {
                " For the last of them it waits until the server can be reached."
            }
            true => "",
        };
        Ok(Some(format!("{LOOKING_SENTENCE}{left}{waits}")))
    }

    /// Do as a person chose with what is held at `path` of `drive`, or, with none, with all
    /// that is to check: with `token`, only while the offered set matches that exact token.
    /// How many it was. What is on its way as the drive's version is left to that then, and
    /// what this device has no version of stays to check.
    ///
    /// # Errors
    ///
    /// [`FilesError::Storage`] when the store cannot be written.
    pub fn choose_held(
        &self,
        drive: &str,
        path: Option<&str>,
        choice: HeldChoice,
        token: Option<&str>,
    ) -> Result<u32, FilesError> {
        self.guard_left()?;
        let mut holds = self.local.holds(drive)?;
        if self.lesser {
            if let Some(target) = path {
                if !self
                    .source
                    .replica
                    .lets_out(&json!({ "drive": drive, "path": target }))?
                {
                    return Err(FilesError::Private);
                }
                let folded = fold_path(target);
                for hold in &holds {
                    if (hold.file.path == target || fold_path(&hold.file.path) == folded)
                        && !self.hold_is_visible(hold)?
                    {
                        return Err(FilesError::Private);
                    }
                }
            }
            let mut visible = Vec::with_capacity(holds.len());
            for hold in holds {
                if self.hold_is_visible(&hold)? {
                    visible.push(hold);
                }
            }
            holds = visible;
        }
        // There may be more to choose about, and nothing can be sent yet.
        if choice != HeldChoice::Read && self.is_looked_at(drive)? {
            return Ok(0);
        }
        let mut done = 0;
        if path.is_none()
            && choice != HeldChoice::Read
            && token.is_some_and(|expected| expected != choice_token(&holds))
        {
            return Ok(0);
        }
        for hold in holds {
            if path.is_some_and(|path| path != hold.file.path) {
                continue;
            }
            let is_file = !matches!(hold.why, HeldWhy::Folder | HeldWhy::Back);
            let file_dev = self.held_file_dev(&hold);
            let (to, doubt) = match (choice, hold.why) {
                (HeldChoice::Mine, HeldWhy::Copy) if path.is_none() => continue,
                // Nothing of theirs lies there to be sent, and its absence is no deletion.
                (HeldChoice::Mine, _) if is_file && !self.lies_there(&hold)? => continue,
                // It may look the same as the one keeper put there.
                (HeldChoice::Mine, HeldWhy::Differs | HeldWhy::Copy) => (None, true),
                (HeldChoice::Mine, HeldWhy::Stray | HeldWhy::Loose | HeldWhy::Folder) => {
                    (None, false)
                }
                (HeldChoice::Read, HeldWhy::Back) => (None, false),
                (HeldChoice::Theirs, HeldWhy::Differs) => (Some(HeldWhy::Copy), false),
                (HeldChoice::Theirs, HeldWhy::Stray | HeldWhy::Folder)
                    if self.take_away(&hold)? =>
                {
                    (None, false)
                }
                _ => continue,
            };
            let let_go = choice == HeldChoice::Mine && is_file;
            if let_go && self.passless {
                let Some(report) = self.put_held(&hold)? else {
                    continue;
                };
                if matches!(
                    report.outcome,
                    PutOutcome::Dropped(_) | PutOutcome::Refused { .. }
                ) {
                    continue;
                }
            }
            let changed = self.local.choose_row(&hold, to, doubt, let_go, file_dev)?;
            done += u32::from(changed);
        }
        Ok(done)
    }

    /// Whether the server still has what lies there as an earlier version of the very file.
    fn is_a_version(&self, hold: &Hold) -> bool {
        let file = Target::Entry(hold.file.entry_id.clone());
        // Where the history cannot be asked, a copy is made.
        self.versions(&file, None, usize::MAX - 1, false)
            .is_ok_and(|past| {
                let mut past = past.versions.iter();
                past.any(|one| {
                    one.content_id == hold.file.content_id && one.removed_at_ms.is_none()
                })
            })
    }

    /// Take away what is held and the drive has, or had, if it still holds just that.
    fn take_away(&self, hold: &Hold) -> Result<bool, FilesError> {
        let Some(folder) = self.local.folder_binding(&hold.file.drive)?.folder else {
            return Ok(false);
        };
        let Ok(bound) = self.bound_folder(&hold.file.drive, &folder)? else {
            return Ok(false);
        };
        let path = &hold.file.path;
        // An empty folder goes, and with a file each folder above it that is empty then and
        // not the drive's.
        let take_folders = |mut path: &str| -> Result<bool, FilesError> {
            let mut gone = false;
            while !path.is_empty()
                && !self.awaits_file_list(&hold.file.drive)?
                && self.resolve_path(&hold.file.drive, path).is_err()
            {
                if self.awaits_file_list(&hold.file.drive)? {
                    break;
                }
                let above = parent_of(path).split('/').filter(|name| !name.is_empty());
                let Ok(dir) = bound.dir.descend(above, false) else {
                    break;
                };
                let Ok(below) = dir.child(leaf(path)) else {
                    break;
                };
                // A fetch that was cut off may have left its part.
                let (items, _) = below.items().unwrap_or_default();
                if items.iter().all(is_a_part) {
                    for item in &items {
                        let _ = below.remove_file(&item.name);
                    }
                }
                if dir.remove_dir(leaf(path)).is_err() {
                    break;
                }
                (gone, path) = (true, parent_of(path));
            }
            Ok(gone)
        };
        if hold.why == HeldWhy::Folder {
            return take_folders(path);
        }
        let Ok(Some((dir, file_dev, sample))) = sample_at(&bound.dir, path) else {
            return Ok(false);
        };
        // Never the file of another row, whatever was held here before.
        let mut rows = self.local.rows_of(&hold.file)?.into_iter();
        let anothers = rows.any(|row| {
            row.entry_id != hold.file.entry_id && fold_path(&row.path) == fold_path(path)
        });
        let closed =
            |name: &OsStr| (self.probes.open)(&dir.path().join(name)) != OpenFileState::Open;
        let content = Some(hold.file.content_id.as_str());
        let gone = !anothers
            && identity_of(&hold.file, &sample)
            && content_of(&dir.path().join(leaf(path)), &sample).as_deref() == content
            && self.take_file(&dir, leaf(path), &sample, &closed, content);
        if gone {
            let _ = self.local.release_held_note(&hold.file, file_dev);
            if hold.why == HeldWhy::Stray {
                let _ = take_folders(parent_of(path));
            }
        }
        Ok(gone)
    }

    /// Refuse to move or delete `entry` while something is to check at its place or below.
    pub(crate) fn refuse_held(&self, entry: &Entry) -> Result<(), FilesError> {
        let (drive, path) = self.path_of(entry)?;
        self.refuse_held_at(&drive, &path)
    }

    /// Whether the bytes of `file` may go to the store for `target` now. Asked before they
    /// do, for they go before the request that names them ([`Files::deliver`]). Returns the
    /// canonical symlink-free path together with its verified `(dev, FileSample)`.
    pub(crate) fn may_leave(
        &self,
        file: &std::path::Path,
        target: UploadTarget<'_>,
    ) -> Result<(std::path::PathBuf, u64, FileSample), FilesError> {
        let checked = self.refuse_held_file(file)?;
        let (UploadTarget::Create { parent_id: id, .. } | UploadTarget::Replace { entry_id: id }) =
            target;
        if let Some(waits) = self.still_looked_at(&json!({ "id": id }))? {
            return Err(waits);
        }
        Ok(checked)
    }

    /// Refuse to send `file` as it lies in a drive's folder while it is to check there, or
    /// may be what a stop left of it: also under another name, and through a link.
    pub(crate) fn refuse_held_file(
        &self,
        file: &std::path::Path,
    ) -> Result<(std::path::PathBuf, u64, FileSample), FilesError> {
        self.refuse_held_file_for(file, None)
    }

    /// As [`Self::refuse_held_file`], allowing only the conflict-copy upload of a `Copy` hold
    /// in place when `copy_of_entry` names that hold's own entry. Refuses absent paths,
    /// non-regular files, and final symbolic links, returning the canonical target path plus
    /// its per-file `(dev, FileSample)` so callers verify and upload the exact regular file.
    pub(crate) fn refuse_held_file_for(
        &self,
        file: &std::path::Path,
        copy_of_entry: Option<&str>,
    ) -> Result<(std::path::PathBuf, u64, FileSample), FilesError> {
        let is_final_symlink =
            std::fs::symlink_metadata(file).is_ok_and(|meta| meta.file_type().is_symlink());
        // Resolve symlinks first and sample the actual target bytes so links to held/unsure
        // files still report `ToCheck` / `Looking`.
        let real = |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let target = real(file);
        let (sample, file_dev) = match std::fs::metadata(&target) {
            Ok(meta) if meta.is_file() => (
                FileSample::from_metadata(&meta),
                crate::local::held::dev_of_metadata(&target, &meta),
            ),
            Ok(_) => {
                if is_final_symlink {
                    return Err(FilesError::PathRefused(format!(
                        "{} is a symbolic link",
                        file.display()
                    )));
                }
                return Err(FilesError::PathRefused(format!(
                    "{} is not a regular file",
                    file.display()
                )));
            }
            Err(error) => {
                if is_final_symlink {
                    return Err(FilesError::PathRefused(format!(
                        "{} is a symbolic link",
                        file.display()
                    )));
                }
                return Err(FilesError::storage("put", &error));
            }
        };
        let start = self.local.start()?;
        let remembered = self.local.remembered_holds()?;
        let mut copy_in_place = false;
        for row in self.local.drives()? {
            let Some(folder) = row.folder else {
                continue;
            };
            let real_folder = real(&folder);
            let below = target.strip_prefix(&real_folder).ok();
            let below = below.and_then(|below| below.to_str());
            let place = below.map(fold_path);
            // What would wait as it is now may be what the stop left.
            if place.is_some() && self.is_looked_at(&row.drive)? && !start.is_before(&sample) {
                let drive = row.drive;
                return Err(FilesError::Local(LocalRefusal::Looking { drive }));
            }
            let holds = self.local.holds(&row.drive)?;
            // One whose copy a person chose goes in only from its own place as its conflict copy.
            let is_allowed_copy = |hold: &Hold| {
                copy_of_entry.is_some_and(|of| of == hold.file.entry_id)
                    && hold.why == HeldWhy::Copy
                    && place.as_ref() == Some(&fold_path(&hold.file.path))
                    && identity_of(&hold.file, &sample)
            };
            if holds.iter().any(is_allowed_copy) {
                copy_in_place = true;
            }
            let is_it = |hold: &Hold| {
                !is_allowed_copy(hold)
                    && (hold.why.is_to_check()
                        || matches!(hold.why, HeldWhy::Unread | HeldWhy::Copy))
                    && ((hold_matches_dev(hold, Some(&real_folder), &remembered, file_dev)
                        && identity_of(&hold.file, &sample))
                        || place.as_ref() == Some(&fold_path(&hold.file.path)))
            };
            if holds.iter().any(is_it) {
                let path = below.map_or_else(|| target.display().to_string(), str::to_owned);
                return Err(FilesError::Local(LocalRefusal::ToCheck { path }));
            }
        }
        if !copy_in_place {
            // `unsure` does not store a per-file device id (the file may live on a nested mount),
            // so match conservatively across devices rather than substituting the drive root's dev.
            if self
                .local
                .unsure_all()?
                .iter()
                .any(|was| was.inode != 0 && was.inode == sample.inode && !start.is_before(&sample))
            {
                let path = target.display().to_string();
                return Err(FilesError::Local(LocalRefusal::ToCheck { path }));
            }
            if remembered.iter().any(|rem| {
                rem.inode == sample.inode
                    && rem.matches_dev(file_dev)
                    && if rem.mtime_ns != 0 {
                        rem.size == sample.size && rem.mtime_ns == sample.mtime_ns
                    } else {
                        !start.is_before(&sample)
                    }
            }) {
                let path = target.display().to_string();
                return Err(FilesError::Local(LocalRefusal::ToCheck { path }));
            }
        }
        if is_final_symlink {
            return Err(FilesError::PathRefused(format!(
                "{} is a symbolic link",
                file.display()
            )));
        }
        Ok((target, file_dev, sample))
    }

    fn refuse_held_at(&self, drive: &str, path: &str) -> Result<(), FilesError> {
        let place = fold_path(path);
        let is_here = |file: &Seen| under(&fold_path(&file.path), &place);
        let to_check = |hold: &Hold| hold.why.is_to_check() || hold.why == HeldWhy::Copy;
        if (self.local.holds(drive)?.iter()).any(|hold| to_check(hold) && is_here(&hold.file)) {
            let path = path.to_owned();
            return Err(FilesError::Local(LocalRefusal::ToCheck { path }));
        }
        Ok(())
    }

    /// Keeper ends: put what it wrote on the disk and note, for good, that all of it is
    /// there. Without the note the next run of the system looks at the files once.
    pub fn end_whole(&self, within: Duration) {
        if let Err(error) = self.try_end_whole(within) {
            tracing::debug!(%error, "files: the end is not noted");
        }
    }

    fn try_end_whole(&self, within: Duration) -> Result<(), FilesError> {
        let mut folders = Vec::new();
        for row in self.local.drives()? {
            let Some(folder) = row.folder.filter(|_| row.drive != DOMAIN_WIDE) else {
                continue;
            };
            // Of a folder that is not here now, nobody can say what its disk has.
            let (Ok(bound), false) = (
                self.bound_folder(&row.drive, &folder)?,
                self.is_unproven(&row.drive, &folder)?,
            ) else {
                return Ok(());
            };
            folders.push(bound.dir);
        }
        #[cfg(test)]
        if crate::folder::seam::SERVED.with(std::cell::Cell::get) {
            return Ok(());
        }
        // What is written from here on is not vouched for: any write takes this away too.
        self.local.begin_end()?;
        #[cfg(test)]
        if let Some(hook) = &self.seam.ending {
            hook(self);
        }
        let (told, tells) = std::sync::mpsc::channel();
        // A disk that takes longer is not waited for.
        std::thread::spawn(move || {
            let flushed = |dir: &DirHandle| dir.flush_volume().unwrap_or(false);
            let _ = told.send(folders.iter().all(flushed));
        });
        match tells.recv_timeout(within) {
            Ok(true) => self.local.mark_whole(),
            _ => Ok(()),
        }
    }
}
