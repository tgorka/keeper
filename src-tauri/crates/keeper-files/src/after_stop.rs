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
use std::sync::PoisonError;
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

use crate::folder::{DirHandle, Item, ItemKind};
use crate::live_tree::LiveTree;
use crate::local::held::Hold;
use crate::local::{Seen, DOMAIN_WIDE};
use crate::queue::Pending;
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
            Self::Differs | Self::Loose => "Not as keeper left it.",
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HeldVm {
    pub to_check: u32,
    /// Those of which a person takes the drive's version, until it lies here.
    pub coming: u32,
    pub missing: u32,
    pub back: u32,
    /// Those that cannot be read.
    pub unread: u32,
    /// The first of them; the numbers count all.
    pub lines: Vec<HeldLineVm>,
    /// While the files here are still looked at: how far that is, and what it waits for.
    /// Nothing of the drive is sent then, and there is nothing to choose yet.
    pub looking: Option<String>,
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

/// The file at `path` below `root`, `None` where none is; an error when that cannot be told.
fn sample_at(root: &DirHandle, path: &str) -> std::io::Result<Option<(DirHandle, FileSample)>> {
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
        Ok(Some((_, sample))) => Ok(Some((dir, sample))),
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

/// The entries a request names, and the folders they go into.
fn named<'a>(payload: &'a Value, ids: &mut Vec<&'a str>) {
    match payload {
        Value::Array(all) => all.iter().for_each(|one| named(one, ids)),
        Value::Object(fields) => {
            for (key, value) in fields {
                match (key.as_str(), value) {
                    ("id" | "entry_id" | "parent_id", Value::String(id)) => ids.push(id),
                    _ => named(value, ids),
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

fn hold(file: &Seen, sample: &FileSample, content_id: String, why: HeldWhy) -> Hold {
    Hold {
        file: Seen {
            content_id,
            size: sample.size,
            mtime_ns: sample.mtime_ns,
            inode: sample.inode,
            ..file.clone()
        },
        why,
        failed: None,
    }
}

impl Files {
    /// Look at what a stop of the system left of the files this device had, before anything
    /// else of a pass. Whether something is left that the next one has time for.
    pub(crate) fn look_after_a_stop(&self) -> Result<bool, FilesError> {
        // A round may be fetching what is missing, for long: no edit waits for that.
        let Ok(_look) = self.locks.look.try_lock() else {
            return Ok(false);
        };
        self.look_at_drives(AT_ONCE)
    }

    /// The same for a round, which then sends the copies a person chose and fetches what is
    /// missing.
    pub(crate) fn mend_after_a_stop(&self) -> Result<(), FilesError> {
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
                }
                self.fetch_missing(&row.drive)?;
            }
        }
        Ok(())
    }

    pub(crate) fn look_at_drives(&self, within: Duration) -> Result<bool, FilesError> {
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
        let unsure = self.local.unsure(drive)?;
        let flights = match self.local.is_unwalked(drive)? {
            true => self.flights(drive)?,
            false => Vec::new(),
        };
        // Before anything is asked of this device's list of the drive.
        let caught_up = self.is_caught_up(drive)?;
        let start = self.local.start()?;
        if unsure.is_empty() && flights.is_empty() || self.is_unproven(drive, folder)? {
            return Ok(false);
        }
        let Ok(bound) = self.bound_folder(drive, folder)? else {
            return Ok(false);
        };
        let all = unsure.iter().chain(&flights);
        let ids: Vec<&str> = all.map(|was| was.entry_id.as_str()).collect();
        let entries = self.entries_by_ids(&ids)?;
        let rows = self.local.seen_in(drive)?.into_iter();
        let rows: HashMap<String, Seen> = rows.map(|row| (row.entry_id.clone(), row)).collect();
        let puts = self.queue.load()?;
        // Written anew since the start: it is what it says.
        let (still, anew): (Vec<&Seen>, Vec<&Seen>) =
            (unsure.iter()).partition(|was| rows.get(&was.entry_id) == Some(was));
        let mut sure: Vec<&str> = anew.iter().map(|was| was.entry_id.as_str()).collect();
        let mut spelled = Spelled::new(&bound.dir);
        let look_at = |at: &str| match sample_at(&bound.dir, at) {
            Ok(there) => Ok(there.map(|(_, sample)| sample)),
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
            let sample = there.as_ref().ok()?.as_ref()?;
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
            // A new file whose put still waits has none yet.
            let awaited = waiting.contains(was.entry_id.as_str());
            let gone =
                |sample: &FileSample| hold(was, sample, was.content_id.clone(), HeldWhy::Missing);
            // It may lie here under another name.
            let nothing = FileSample {
                size: 0,
                mtime_ns: 0,
                ctime_ns: 0,
                inode: was.inode,
            };
            let unread = |sample: &FileSample| {
                let mut held = hold(was, sample, sample.ctime_ns.to_string(), HeldWhy::Unread);
                held.file.path = at.clone().into_owned();
                held
            };
            match there {
                // What this device knows of the drive may be from before the stop: a file it
                // has no entry of is none that was deleted, before it has caught up. Then the
                // walk judges what lies there.
                _ if !entries.contains_key(&was.entry_id) && !awaited => {
                    if !caught_up {
                        continue;
                    }
                    lost.push(was.entry_id.as_str());
                }
                Err(()) => holds.push(unread(&nothing)),
                Ok(None) if entry.is_some() || awaited => holds.push(gone(&nothing)),
                Ok(None) => {}
                // No fetch goes on into what is somebody's.
                Ok(Some(sample)) if start.is_before(&sample) => {
                    self.local.end_flight(&was.entry_id)?;
                }
                Ok(Some(sample)) if identity_of(was, &sample) && sample.ctime_ns < lately => {}
                Ok(Some(_)) if any && started.elapsed() >= within => {
                    more = true;
                    continue;
                }
                // The drive has another file there: that one's row speaks of it.
                Ok(Some(_)) if self.is_anothers(was) => {}
                Ok(Some(_)) => {
                    any = true;
                    let Ok(Some((dir, sample))) = sample_at(&bound.dir, &at) else {
                        continue;
                    };
                    // Saved while the others were looked at.
                    if start.is_before(&sample) {
                        self.local.end_flight(&was.entry_id)?;
                        sure.push(&was.entry_id);
                        continue;
                    }
                    let abs = dir.path().join(leaf(&at));
                    let differs = |content| {
                        let mut held = hold(was, &sample, content, HeldWhy::Differs);
                        held.file.path = at.clone().into_owned();
                        held
                    };
                    match content_of(&abs, &sample) {
                        None => holds.push(unread(&sample)),
                        // It is as its row says, or has what the drive has.
                        // Its row says so at once: somebody may move the file next.
                        Some(content)
                            if content == was.content_id
                                || entry.is_some_and(|one| {
                                    one.content_id.as_ref() == Some(&content)
                                }) =>
                        {
                            if was.inode != 0 {
                                let file = differs(content).file;
                                self.local.set_seen(&file, &bound.generation)?;
                            }
                        }
                        Some(_)
                            if sample.size == 0
                                && !awaited
                                && self.server_has(was)?
                                && self.take_empty(&dir, &at, &sample) =>
                        {
                            holds.extend(entry.map(|_| gone(&sample)));
                        }
                        Some(content) => {
                            self.local.end_flight(&was.entry_id)?;
                            holds.push(differs(content));
                        }
                    }
                }
            }
            sure.push(&was.entry_id);
            // What was done is not done again, whatever comes in between.
            if noted.elapsed() >= NOTE_EVERY {
                self.note_looks(&mut lost, &mut sure, &mut holds)?;
                noted = Instant::now();
            }
        }
        self.note_looks(&mut lost, &mut sure, &mut holds)?;
        Ok(more)
    }

    fn note_looks(
        &self,
        lost: &mut Vec<&str>,
        sure: &mut Vec<&str>,
        holds: &mut Vec<Hold>,
    ) -> Result<(), FilesError> {
        self.local.forget_rows(lost)?;
        self.local.looked_at(sure, holds)?;
        if !holds.is_empty() {
            let count = holds.len();
            tracing::info!(count, "files: held after a stop of the system");
        }
        lost.clear();
        sure.clear();
        holds.clear();
        Ok(())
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
        if replica.state().link != LinkState::Connected {
            return Ok(false);
        }
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        let held = replica.window_state(&WindowBase::along(DRIVE_VARIABLE))?;
        Ok(!held.pending.contains(&key))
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

    fn looked_at_now(&self) -> Result<Vec<String>, FilesError> {
        let drives = self.local.unwalked()?;
        if drives.is_empty() || !self.passless {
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

    /// The one gate for what leaves this device ([`Files::deliver`]): why a request of
    /// `payload` stays here while the files of a drive it changes are looked at. One that
    /// names nothing this device knows may be of any drive.
    pub(crate) fn still_looked_at(
        &self,
        payload: &Value,
    ) -> Result<Option<FilesError>, FilesError> {
        let drives = self.looked_at_now()?;
        let mut ids = Vec::new();
        named(payload, &mut ids);
        let looking = |drive: &String| {
            let drive = drive.clone();
            Some(FilesError::Local(LocalRefusal::Looking { drive }))
        };
        if drives.is_empty() || ids.is_empty() {
            return Ok(None);
        }
        let key = |drive: &String| keeper_files_api::ids::drive_key(&self.at.domain, drive);
        let mut known = false;
        for id in ids {
            if let Some(entry) = self.entry(id)? {
                known = true;
                if let Some(drive) = drives.iter().find(|drive| key(drive) == entry.drive_key) {
                    return Ok(looking(drive));
                }
            }
        }
        Ok(drives.first().filter(|_| !known).and_then(looking))
    }

    /// Whether the drive has a file at the place of `was` that is another than its own.
    fn is_anothers(&self, was: &Seen) -> bool {
        let there = self.resolve_path(&was.drive, &was.path);
        there.is_ok_and(|entry| entry.id != was.entry_id)
    }

    /// Whether the server had the bytes the file of `was` held.
    fn server_has(&self, was: &Seen) -> Result<bool, FilesError> {
        let row = self.local.row(&was.entry_id)?;
        Ok(row.is_some_and(|row| {
            (was.inode == 0 || row.content_id == was.content_id)
                && !(row.local_origin && row.synced_at_ms.is_none())
        }))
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
        if !closed(leaf) || dir.rename_if_absent(leaf, dir, aside).is_err() {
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
        let back = |name: &OsStr| dir.rename_if_absent(aside, dir, name);
        if let Err(error) = back(leaf).or_else(|_| back(&beside)) {
            tracing::warn!(%error, "files: a file could not be put back");
        }
        false
    }

    /// Where a person takes the drive's version of a held file: the one here goes in as a
    /// copy, and then the drive's comes. Until it lies here the line stays, with what went
    /// wrong last.
    fn send_copies(&self, drive: &str, folder: &std::path::Path) -> Result<(), FilesError> {
        for hold in self.local.holds(drive)? {
            if hold.why != HeldWhy::Copy {
                continue;
            }
            let Some(entry) = self.entry(&hold.file.entry_id)? else {
                continue;
            };
            if !is_file(&entry) || !self.lies_at(drive, &entry.id, &hold.file.path) {
                // The drive has moved or deleted it: what lies here goes, if the drive has it
                // somewhere, and else is a file of its own.
                let (tree, file) = (self.live_tree(drive)?, &hold.file);
                let known = self.drive_has(&tree, &file.path, &file.content_id, file.size)?;
                if known.is_none() || known == Some(true) && !self.take_away(&hold)? {
                    continue;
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
        if let Some((dir, sample)) = there()? {
            if !identity_of(&hold.file, &sample) {
                // The drive's by now, or somebody's.
                return Ok(true);
            }
            let is_it = |put: &Pending| put.conflict_of.as_ref() == Some(&entry.id);
            if self.queue.load()?.iter().any(is_it) {
                return Ok(false);
            }
            // Nothing at all, and what the drive or the file's own history has, needs no copy.
            let safe =
                sample.size == 0 || self.lives(&hold.file.content_id)? || self.is_a_version(hold);
            if !(safe && self.take_away(hold)?) {
                let item = PutItem {
                    drive: drive.clone(),
                    generation: bound.generation.clone(),
                    rel: path.clone(),
                    abs: dir.path().join(leaf(path)),
                    sample,
                    entry: Some(entry.clone()),
                    as_copy: true,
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
        }
        match there()? {
            Some((_, sample)) => Ok(!identity_of(&hold.file, &sample)),
            None => {
                // One that lies at another place here comes from there by itself.
                let row = self.local.seen(&entry.id)?;
                let lies = |row: &Seen| {
                    let there = sample_at(&bound.dir, &row.path);
                    matches!(there, Ok(Some((_, sample))) if identity_of(row, &sample))
                };
                if !row.is_some_and(|row| fold_path(&row.path) != fold_path(path) && lies(&row)) {
                    let listed = self.listed(entry)?;
                    self.materialize_listed(entry, listed, &mut |_| {})?;
                }
                Ok(true)
            }
        }
    }

    /// Whether a file that is live on the drive has these bytes.
    fn lives(&self, content_id: &str) -> Result<bool, FilesError> {
        let found = self.source.replica.query(
            "SELECT 1 AS one FROM files_entries WHERE content_id = ? AND lifecycle = 'live' LIMIT 1",
            &[json!(content_id)],
        )?;
        Ok(!found.is_empty())
    }

    /// Fetch the held files of `drive` that are missing.
    fn fetch_missing(&self, drive: &str) -> Result<(), FilesError> {
        for hold in self.local.holds(drive)? {
            if hold.why != HeldWhy::Missing {
                continue;
            }
            let id = &hold.file.entry_id;
            let Some(entry) = self.entry(id)? else {
                continue;
            };
            if !is_file(&entry) {
                // Deleted elsewhere.
                self.local.rehold(&hold, None)?;
                continue;
            }
            if self.transfer.is_none() {
                return Ok(());
            }
            let listed = self.listed(&entry)?;
            match self.materialize_listed(&entry, listed, &mut |_| {}) {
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

    /// What is held of `drive`. A held file a person gave another name is held there: that
    /// says nothing of what is in it.
    fn follow_renamed(&self, drive: &str, disk: &Disk) -> Result<Vec<Hold>, FilesError> {
        let holds = self.local.holds(drive)?;
        let is_there = |hold: &&Hold| {
            let there = disk.file_at(&hold.file.path);
            there.is_some_and(|there| identity_of(&hold.file, &there.sample))
        };
        let follows = |hold: &&Hold| {
            matches!(
                hold.why,
                HeldWhy::Differs | HeldWhy::Copy | HeldWhy::Stray | HeldWhy::Loose
            )
        };
        let left: Vec<&Hold> = (holds.iter())
            .filter(|hold| follows(hold) && !is_there(hold))
            .collect();
        if left.is_empty() {
            return Ok(holds);
        }
        let by_inode: HashMap<u64, usize> = (disk.files.iter().enumerate())
            .map(|(at, file)| (file.sample.inode, at))
            .collect();
        let mut moved = Vec::new();
        for hold in left {
            let found = by_inode.get(&hold.file.inode).map(|at| &disk.files[*at]);
            let Some(found) = found.filter(|found| identity_of(&hold.file, &found.sample)) else {
                continue;
            };
            let place = fold_path(&found.rel);
            let mut rows = self.local.rows_of(&hold.file)?.into_iter();
            if rows.any(|row| fold_path(&row.path) == place) {
                continue;
            }
            let comes = match hold.why {
                HeldWhy::Differs | HeldWhy::Copy => Some(HeldWhy::Missing),
                _ => None,
            };
            self.local.rehold(hold, comes)?;
            // One of which the drive's version was taken goes in under its new name.
            if hold.why != HeldWhy::Copy {
                let file = Seen {
                    path: found.rel.clone(),
                    entry_id: String::new(),
                    ..hold.file.clone()
                };
                let why = match hold.why {
                    HeldWhy::Differs => HeldWhy::Loose,
                    why => why,
                };
                let failed = None;
                moved.push(Hold { file, why, failed });
            }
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
        for mut hold in self.follow_renamed(drive, disk)? {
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
                HeldWhy::Differs if there.is_none() => {
                    self.local.rehold(&hold, Some(HeldWhy::Missing))?;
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
        if !self.local.unsure(drive)?.is_empty() {
            return Ok(Looked::Again);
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
        let (were, start) = (self.missing_files(drive)?, self.local.start()?);
        let mut holds = Vec::new();
        let began = Instant::now();
        let new = scan.new_files.iter().map(|index| (*index, ""));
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
            let at = self::place(drive, &file.rel, id);
            match self.judge(&scan.tree, &at, &file.abs, sample, &were)? {
                Judged::Goes => {
                    judged.insert(file.rel.clone(), *sample);
                }
                Judged::Held(held) => holds.push(held),
                Judged::Waits => looked = Looked::Waits,
            }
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
            holds.push(Hold { file, why, failed });
        }
        self.local.looked_at(&[], &holds)?;
        if looked == Looked::Whole {
            self.local.walked(drive)?;
            if !holds.is_empty() {
                return Ok(Looked::Again);
            }
        }
        Ok(looked)
    }

    /// The files of `drive`, by number, of which a row speaks and which are not found at
    /// their places since the stop.
    fn missing_files(&self, drive: &str) -> Result<HashSet<u64>, FilesError> {
        let holds = self.local.holds(drive)?.into_iter();
        let gone = holds.filter(|hold| matches!(hold.why, HeldWhy::Missing | HeldWhy::Back));
        let inodes = gone.map(|hold| hold.file.inode);
        Ok(inodes.filter(|inode| *inode != 0).collect())
    }

    /// What a file at `at`, of which no row speaks, is after a stop, where the files `were`
    /// are not found at their places.
    fn judge(
        &self,
        tree: &LiveTree<'_>,
        at: &Seen,
        abs: &std::path::Path,
        sample: &FileSample,
        were: &HashSet<u64>,
    ) -> Result<Judged, FilesError> {
        let Some(content) = content_of(abs, sample) else {
            let changed = sample.ctime_ns.to_string();
            return Ok(Judged::Held(hold(at, sample, changed, HeldWhy::Unread)));
        };
        let why = match tree.at(&at.path)? {
            Some(entry) if entry.content_id.as_ref() == Some(&content) => return Ok(Judged::Goes),
            Some(_) => HeldWhy::Differs,
            None if sample.size == 0 => HeldWhy::Stray,
            None => match self.drive_has(tree, &at.path, &content, sample.size)? {
                Some(true) => HeldWhy::Stray,
                // The stop took its name back, and may have taken of what is in it.
                _ if were.contains(&sample.inode) => HeldWhy::Loose,
                // The stop may have brought back what went with the drive's file there.
                Some(false) if self.had_a_file_at(tree, &at.path)? => HeldWhy::Loose,
                Some(false) => return Ok(Judged::Goes),
                None => return Ok(Judged::Waits),
            },
        };
        Ok(Judged::Held(hold(at, sample, content, why)))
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

    /// Whether the drive has these bytes, or had them: its entries say so, or the server,
    /// which holds what earlier versions held. `None` while it cannot be asked.
    fn drive_has(
        &self,
        tree: &LiveTree<'_>,
        rel: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Option<bool>, FilesError> {
        let found = self.source.replica.query(
            "SELECT 1 AS one FROM files_entries WHERE content_id = ? LIMIT 1",
            &[json!(content_id)],
        )?;
        if !found.is_empty() {
            return Ok(Some(true));
        }
        let (Some(transfer), LinkState::Connected) =
            (&self.transfer, self.source.replica.state().link)
        else {
            return Ok(None);
        };
        // As an upload into the first folder above it that the drive has.
        let mut above = parent_of(rel);
        let parent = loop {
            match tree.at(above)? {
                Some(dir) if dir.kind == Kind::Dir => break dir,
                _ if above.is_empty() => return Ok(None),
                _ => above = parent_of(above),
            }
        };
        let name = rel.rsplit_once('/').map_or(rel, |(_, name)| name);
        let target = UploadTarget::Create {
            parent_id: &parent.id,
            name,
        };
        let answer = transfer.holds(content_id, size, target);
        if let Err(error) = &answer {
            tracing::debug!(%error, "files: the drive cannot be asked for a file yet");
        }
        Ok(answer.ok())
    }

    /// What is held of `drive`, for its card; `None` where nothing is.
    pub fn held_files(&self, drive: &str) -> Result<Option<HeldVm>, FilesError> {
        let (holds, looking) = (self.local.holds(drive)?, self.looking(drive)?);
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
        }))
    }

    /// How far the look at `drive`'s files is, and what it waits for.
    fn looking(&self, drive: &str) -> Result<Option<String>, FilesError> {
        let folder = self.local.folder_binding(drive)?.folder;
        let Some(folder) = folder.filter(|_| self.local.is_unwalked(drive).unwrap_or(true)) else {
            return Ok(None);
        };
        let left = match self.local.unsure(drive)?.len() {
            0 => String::new(),
            1 => " 1 file is left.".to_owned(),
            left => format!(" {left} files are left."),
        };
        let here =
            self.bound_folder(drive, &folder)?.is_ok() && !self.is_unproven(drive, &folder)?;
        let waits = match here {
            false => " It goes on when the disk that holds this folder is here.",
            true if !self.is_caught_up(drive)? => {
                " For the last of them it waits until the server can be reached."
            }
            true => "",
        };
        Ok(Some(format!("{LOOKING_SENTENCE}{left}{waits}")))
    }

    /// Do as a person chose with what is held at `path` of `drive`, or with all of it the
    /// choice is for. How many it was.
    ///
    /// # Errors
    ///
    /// [`FilesError::Storage`] when the store cannot be written.
    pub fn choose_held(
        &self,
        drive: &str,
        path: Option<&str>,
        choice: HeldChoice,
    ) -> Result<u32, FilesError> {
        self.guard_left()?;
        // There may be more to choose about, and nothing can be sent yet.
        if choice != HeldChoice::Read && self.is_looked_at(drive)? {
            return Ok(0);
        }
        let mut done = 0;
        for hold in self.local.holds(drive)? {
            if path.is_some_and(|path| path != hold.file.path) {
                continue;
            }
            let to = match (choice, hold.why) {
                (HeldChoice::Mine, HeldWhy::Differs | HeldWhy::Copy) => {
                    // It may look the same as the one keeper put there.
                    self.local.doubt_seen(&hold.file.entry_id)?;
                    None
                }
                (HeldChoice::Mine, HeldWhy::Stray | HeldWhy::Folder) => None,
                // The drive has none of it: it is kept as a file of its own.
                (HeldChoice::Mine | HeldChoice::Theirs, HeldWhy::Loose) => None,
                (HeldChoice::Read, HeldWhy::Back) => None,
                (HeldChoice::Theirs, HeldWhy::Differs) => Some(HeldWhy::Copy),
                (HeldChoice::Theirs, HeldWhy::Stray | HeldWhy::Folder)
                    if self.take_away(&hold)? =>
                {
                    None
                }
                _ => continue,
            };
            done += u32::from(self.local.rehold(&hold, to)?);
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
        let take_folders = |mut path: &str| {
            let mut gone = false;
            while !path.is_empty() && self.resolve_path(&hold.file.drive, path).is_err() {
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
            gone
        };
        if hold.why == HeldWhy::Folder {
            return Ok(take_folders(path));
        }
        let Ok(Some((dir, sample))) = sample_at(&bound.dir, path) else {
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
        if gone && hold.why == HeldWhy::Stray {
            take_folders(parent_of(path));
        }
        Ok(gone)
    }

    /// Refuse to move or delete `entry` while something is to check at its place or below.
    pub(crate) fn refuse_held(&self, entry: &Entry) -> Result<(), FilesError> {
        let (drive, path) = self.path_of(entry)?;
        self.refuse_held_at(&drive, &path)
    }

    /// Refuse to send `file` as it lies in a drive's folder while it is to check there.
    pub(crate) fn refuse_held_file(&self, file: &std::path::Path) -> Result<(), FilesError> {
        let file = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
        for row in self.local.drives()? {
            let below = row
                .folder
                .as_deref()
                .and_then(|folder| file.strip_prefix(folder).ok());
            if let Some(path) = below.and_then(|below| below.to_str()) {
                let sample = FileSample::of(&file).ok().flatten();
                // What would wait as it is now may be what the stop left.
                let start = self.local.start()?;
                if sample.is_some_and(|sample| !start.is_before(&sample))
                    && self.is_looked_at(&row.drive)?
                {
                    let drive = row.drive;
                    return Err(FilesError::Local(LocalRefusal::Looking { drive }));
                }
                self.refuse_held_at(&row.drive, path)?;
                // It may have another name by now, and no pass has seen that.
                let is_it = |hold: &Hold| {
                    hold.why.is_to_check()
                        && sample.is_some_and(|there| identity_of(&hold.file, &there))
                };
                if self.local.holds(&row.drive)?.iter().any(is_it) {
                    let path = path.to_owned();
                    return Err(FilesError::Local(LocalRefusal::ToCheck { path }));
                }
            }
        }
        Ok(())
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
