//! A folder of a drive that follows something outside (graph-modules E11 S1).
//!
//! A runner that read a source hands over a change list and the bytes it
//! staged beside it; [`Files::mirror`] makes the folder say what the list
//! says. Uploads take the way of `files put`, and the changes go in batches of
//! [`CHANGE_LIMIT`], each folder before what is in it.
//!
//! - **Only below one folder.** Every path is relative to the target and
//!   resolved through `keeper-paths`; the drive's own top folder and the
//!   device log are no target.
//! - **Only what this caller wrote.** A file whose last author is somebody
//!   else is never replaced or removed: it is a conflict, `changed_here`. An
//!   item that names the content it replaces (`over`) is held to that content
//!   instead, whoever wrote it. The revision goes with every operation, so a
//!   change made meanwhile is met by the server and judged again here.
//! - **Nothing is kept here.** A run that is killed is continued by giving the
//!   same list again: what stands already writes nothing.
//!
//! Every change of one call carries one change set id, and each can be
//! reversed like any other (INV-4).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use keeper_files_api::names::{admit_name, fold, media_type, FileMode};
use keeper_files_api::refusal::Code;
use keeper_files_api::rows::{Entry, Kind, Outcome};
use keeper_files_api::wire::WireOp;
use keeper_files_api::{CHANGE_LIMIT, MAX_DEPTH, RESERVED_DRIVE};
use keeper_ports::transfer::{ScopedFileTransfer, UploadTarget, PLACEMENT_PENDING};
use keeper_ports::ReplicaError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::command::{code_of, refusal, unreachable, Delivered};
use crate::tree::entry_of;
use crate::writeback::dir_create;
use crate::{Files, FilesError, Target};

/// The change list's version this build reads.
const LIST_VERSION: u32 = 1;
/// The most bytes one batch names: the server reads every upload back before
/// it takes the change that names it.
const BATCH_BYTES: u64 = 256 * 1024 * 1024;
/// How many files go up at once.
const UPLOADS: usize = 4;
/// How often a list is planned again when the drive moved under it and
/// nothing of it went through.
const STALLS: u32 = 4;
/// How often a change whose answer did not come is sent again.
const RESENDS: u32 = 4;
/// The waits before a large file's placement is asked for again.
const PLACEMENT_WAITS_MS: [u64; 7] = [500, 1_000, 2_000, 4_000, 8_000, 15_000, 30_000];
/// The store's word for an upload whose target is no longer there.
const UNKNOWN_TARGET: &str = "files.invalid_request";

const A_LINK: &str = "a link";
const ONLY_IN_CASE: &str = "a name that differs from another only in case";
const NO_NAME: &str = "a name keeper does not take";

/// What a runner wants a folder to hold.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeList {
    version: u32,
    /// Whether the list names every file: one it does not name is removed,
    /// if this caller wrote it last.
    #[serde(default)]
    complete: bool,
    items: Vec<ChangeItem>,
}

/// One file of a [`ChangeList`], by its path below the target.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeItem {
    path: String,
    /// Its staged bytes, relative to the list.
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    executable: bool,
    #[serde(default)]
    removed: bool,
    /// The content it replaces or removes, whoever wrote it.
    #[serde(default)]
    over: Option<String>,
}

impl ChangeList {
    /// Read a list; the error is a sentence that repeats no path.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let list: Self = serde_json::from_slice(bytes).map_err(|e| {
            format!(
                "not a change list (line {}, column {})",
                e.line(),
                e.column()
            )
        })?;
        if list.version != LIST_VERSION {
            return Err(format!("a change list of version {}", list.version));
        }
        for (n, item) in list.items.iter().enumerate() {
            if item.removed == item.from.is_some() {
                return Err(format!("item {n} needs either `from` or `removed`"));
            }
            if (item.over.as_deref())
                .is_some_and(|content| !keeper_files_api::ids::is_content_id(content))
            {
                return Err(format!("item {n}: `over` is no content id"));
            }
        }
        Ok(list)
    }
}

/// Why a file was left as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// It holds neither the content it was compared with nor the one to bring.
    ChangedBoth,
    /// Somebody else wrote it last.
    ChangedHere,
    /// It was compared with a content and is no longer there.
    RemovedHere,
}

/// A file that was left as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MirrorConflict {
    pub path: String,
    pub entry_id: Option<String>,
    pub kind: ConflictKind,
}

/// A line of the list that cannot stand in a drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MirrorSkipped {
    pub path: String,
    pub reason: String,
}

/// What became of a list. Paths are below the target; folders are not counted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MirrorReport {
    pub added: u64,
    pub changed: u64,
    pub removed: u64,
    pub unchanged: u64,
    pub conflicts: Vec<MirrorConflict>,
    pub skipped: Vec<MirrorSkipped>,
}

/// What became of one item.
#[derive(Debug, Clone)]
enum Mark {
    /// Nothing yet.
    Open,
    Added,
    Changed,
    Removed,
    Unchanged,
    /// A removal of what is not there.
    Nothing,
    Conflict(MirrorConflict),
    Skipped(&'static str),
}

/// The bytes an item brings.
struct Staged {
    file: PathBuf,
    content_id: String,
    size: u64,
}

/// An item that names something the drive could hold.
struct Wanted {
    names: Vec<String>,
    /// `None`: it is to be removed.
    staged: Option<Staged>,
}

/// A live entry, and whether this caller wrote it last.
struct Held {
    entry: Entry,
    ours: bool,
}

/// What stands under one name while a list is planned.
struct Child {
    id: String,
    name: String,
    dir: bool,
    /// `None` for what this plan makes.
    held: Option<Held>,
}

/// Where the bytes of a new or changed file go up for.
enum Goal {
    Create { parent_id: String, name: String },
    Replace { entry_id: String },
}

struct Upload {
    file: PathBuf,
    content_id: String,
    size: u64,
    goal: Goal,
    media_type: &'static str,
}

impl Upload {
    fn target(&self) -> UploadTarget<'_> {
        match &self.goal {
            Goal::Create { parent_id, name } => UploadTarget::Create { parent_id, name },
            Goal::Replace { entry_id } => UploadTarget::Replace { entry_id },
        }
    }
}

/// One operation of a plan, and which item it settles, and how.
struct Step {
    op: WireOp,
    settles: Option<(usize, Mark)>,
    /// It removes a file the list does not name.
    unlisted: bool,
    upload: Option<Upload>,
}

impl Step {
    fn of(op: WireOp) -> Self {
        Self {
            op,
            settles: None,
            unlisted: false,
            upload: None,
        }
    }
}

/// How a batch ended.
enum Went {
    Through,
    /// The drive is not what the plan saw.
    Moved,
}

/// The target's tree as the plan leaves it: folders are read from the replica
/// when they are first looked into.
struct Tree<'f> {
    files: &'f Files,
    root: String,
    folders: HashMap<String, BTreeMap<String, Child>>,
}

impl Tree<'_> {
    /// The children of the folder `id`, by the fold of their names.
    fn of(&mut self, id: &str) -> Result<&mut BTreeMap<String, Child>, FilesError> {
        if !self.folders.contains_key(id) {
            let read = self.files.held_in(id)?;
            self.folders.insert(id.to_owned(), read);
        }
        Ok(self.folders.entry(id.to_owned()).or_default())
    }

    /// The folder holding the last of `names`, when every folder on the way
    /// stands under exactly that name.
    fn folder_of(&mut self, names: &[String]) -> Result<Option<String>, FilesError> {
        let mut at = self.root.clone();
        for name in names.split_last().map_or(&[][..], |(_, above)| above) {
            match self.of(&at)?.get(&fold(name)) {
                Some(child) if child.dir && child.name == *name => at = child.id.clone(),
                _ => return Ok(None),
            }
        }
        Ok(Some(at))
    }
}

fn delete(entry: &Entry) -> WireOp {
    WireOp::Delete {
        id: entry.id.clone(),
        expected_revision: entry.revision.clone(),
        provenance: None,
    }
}

/// `path`'s names, each one the drive takes, or why it is none.
fn names(path: &str, above: usize) -> Result<Vec<String>, &'static str> {
    let segments = keeper_paths::plain_segments(path).map_err(|_| NO_NAME)?;
    if segments.is_empty() || above + segments.len() >= MAX_DEPTH {
        return Err(NO_NAME);
    }
    segments
        .into_iter()
        .map(|name| {
            name.to_str()
                .filter(|name| admit_name(name).is_ok())
                .map(str::to_owned)
                .ok_or(NO_NAME)
        })
        .collect()
}

/// The staged file `from` names beside the list: a plain file, reached through
/// no link, inside `beside` (canonical).
fn staged_at(beside: &Path, from: &str) -> Result<Result<PathBuf, &'static str>, FilesError> {
    let Ok(segments) = keeper_paths::plain_segments(from) else {
        return Ok(Err("its staged file lies outside the list's folder"));
    };
    if segments.is_empty() {
        return Ok(Err("its staged file lies outside the list's folder"));
    }
    let file = segments
        .into_iter()
        .fold(beside.to_path_buf(), |at, name| at.join(name));
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Err("its staged file is not there"));
        }
        Err(error) => return Err(FilesError::storage("mirror", &error)),
    };
    if meta.is_symlink() {
        return Ok(Err(A_LINK));
    }
    if !meta.is_file() {
        return Ok(Err("no plain file"));
    }
    let real = file
        .canonicalize()
        .map_err(|error| FilesError::storage("mirror", &error))?;
    Ok(if real.starts_with(beside) {
        Ok(real)
    } else {
        Err(A_LINK)
    })
}

impl Files {
    /// Make the folder `to` of `drive` hold what `list` says; its staged bytes
    /// lie under `beside`. Continued by the same call after any failure.
    pub fn mirror(
        &self,
        drive: &str,
        to: &str,
        list: &ChangeList,
        beside: &Path,
    ) -> Result<MirrorReport, FilesError> {
        self.guard_left()?;
        let above = self.mirror_target(drive, to)?;
        let beside = beside
            .canonicalize()
            .map_err(|error| FilesError::storage("mirror", &error))?;
        let mut marks = vec![Mark::Open; list.items.len()];
        let wanted = wanted(list, &beside, above, &mut marks)?;

        let change_set = ulid::Ulid::new().to_string();
        let mut up = HashSet::new();
        let mut unlisted_removed = 0;
        let mut stalls = 0;
        let unlisted = loop {
            // Asked again every time: the target may have gone meanwhile.
            self.mirror_target(drive, to)?;
            let (steps, unlisted) = self.mirror_plan(to, list, &wanted, &mut marks)?;
            let mut moved = false;
            let mut some = false;
            for batch in batches(steps) {
                if matches!(
                    self.mirror_batch(&batch, &change_set, &mut up)?,
                    Went::Moved
                ) {
                    moved = true;
                    break;
                }
                some = true;
                for step in batch {
                    unlisted_removed += u64::from(step.unlisted);
                    if let Some((item, mark)) = step.settles {
                        marks[item] = mark;
                    }
                }
            }
            if !moved {
                break unlisted;
            }
            stalls = if some { 0 } else { stalls + 1 };
            if stalls > STALLS {
                return Err(FilesError::Unanswered(
                    "the folder keeps changing; the same list continues".to_owned(),
                ));
            }
            self.mirror_catch_up();
        };

        let mut report = MirrorReport {
            removed: unlisted_removed,
            conflicts: unlisted,
            ..MirrorReport::default()
        };
        for (item, mark) in list.items.iter().zip(marks) {
            match mark {
                Mark::Added => report.added += 1,
                Mark::Changed => report.changed += 1,
                Mark::Removed => report.removed += 1,
                Mark::Unchanged => report.unchanged += 1,
                Mark::Open | Mark::Nothing => {}
                Mark::Conflict(conflict) => report.conflicts.push(conflict),
                Mark::Skipped(reason) => report.skipped.push(MirrorSkipped {
                    path: item.path.clone(),
                    reason: reason.to_owned(),
                }),
            }
        }
        Ok(report)
    }

    /// Whether `to` is a live folder of `drive` that may follow a source, and
    /// how many folders are above what it holds.
    fn mirror_target(&self, drive: &str, to: &str) -> Result<usize, FilesError> {
        if fold(drive) == fold(RESERVED_DRIVE) {
            return Err(FilesError::PathRefused(format!(
                "{drive} is the device log: nothing is brought into it"
            )));
        }
        let folder = self.resolve(&Target::Entry(to.to_owned()))?;
        if folder.kind != Kind::Dir {
            return Err(FilesError::NotAFolder(folder.id));
        }
        let (held_by, path) = self.path_of(&folder)?;
        if held_by != self.drive(drive)?.name {
            return Err(FilesError::NotFound(format!("entry {to} in drive {drive}")));
        }
        if folder.is_root() {
            return Err(FilesError::PathRefused(
                "a source is brought into a folder of the drive, never into its top folder"
                    .to_owned(),
            ));
        }
        Ok(path.split('/').count())
    }

    /// The live entries of the folder `id`, by the fold of their names.
    fn held_in(&self, id: &str) -> Result<BTreeMap<String, Child>, FilesError> {
        let rows = self.source.replica.query(
            "SELECT * FROM files_entries WHERE parent_id = ? AND id <> parent_id \
             AND lifecycle = 'live' ORDER BY name_fold, id",
            &[json!(id)],
        )?;
        let mut children = BTreeMap::new();
        for row in &rows {
            let entry = entry_of(row)?;
            let ours = row.get("author_actor").and_then(Value::as_str) == Some(&self.source.actor);
            children
                .entry(entry.name_fold.clone())
                .or_insert_with(|| Child {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    dir: entry.kind == Kind::Dir,
                    held: Some(Held { entry, ours }),
                });
        }
        Ok(children)
    }

    /// What it takes from the drive as this device holds it now to the list:
    /// first what goes, files before their folders, then what comes, folders
    /// before their files. Items that need nothing are marked. Beside the
    /// steps, the files a complete list does not name and that stay.
    fn mirror_plan(
        &self,
        to: &str,
        list: &ChangeList,
        wanted: &[Option<Wanted>],
        marks: &mut [Mark],
    ) -> Result<(Vec<Step>, Vec<MirrorConflict>), FilesError> {
        let mut tree = Tree {
            files: self,
            root: to.to_owned(),
            folders: HashMap::new(),
        };
        let mut steps = Vec::new();
        let mut unlisted = Vec::new();
        // Folders a removal may leave empty, by their names.
        let mut emptied: BTreeSet<Vec<String>> = BTreeSet::new();
        for (n, wanted) in wanted.iter().enumerate() {
            let Some(Wanted {
                names,
                staged: None,
            }) = wanted
            else {
                continue;
            };
            emptied.extend((1..names.len()).map(|depth| names[..depth].to_vec()));
            if matches!(marks[n], Mark::Open) {
                let item = &list.items[n];
                match removal(&mut tree, item, names)? {
                    Ok(op) => steps.push(Step {
                        settles: Some((n, Mark::Removed)),
                        ..Step::of(op)
                    }),
                    Err(mark) => marks[n] = mark,
                }
            }
        }
        if list.complete {
            let listed = list.items.iter().map(|item| item.path.as_str()).collect();
            sweep(
                &mut tree,
                to,
                &mut Vec::new(),
                &listed,
                &mut steps,
                &mut unlisted,
                &mut emptied,
            )?;
        }
        // A folder the list still fills is not dropped only to be made again.
        let filled: HashSet<&[String]> = wanted
            .iter()
            .flatten()
            .filter(|wanted| wanted.staged.is_some())
            .flat_map(|wanted| (1..wanted.names.len()).map(|depth| &wanted.names[..depth]))
            .collect();
        let mut emptied: Vec<Vec<String>> = emptied
            .into_iter()
            .filter(|names| !filled.contains(names.as_slice()))
            .collect();
        emptied.sort_by_key(|names| std::cmp::Reverse(names.len()));
        for names in emptied {
            steps.extend(drop_empty(&mut tree, &names)?.map(Step::of));
        }
        for (n, wanted) in wanted.iter().enumerate() {
            let Some(Wanted {
                names,
                staged: Some(staged),
            }) = wanted
            else {
                continue;
            };
            if matches!(marks[n], Mark::Open) {
                if let Some(mark) =
                    arrival(&mut tree, n, &list.items[n], names, staged, &mut steps)?
                {
                    marks[n] = mark;
                }
            }
        }
        Ok((steps, unlisted))
    }

    /// Bring a batch's bytes to the store, then send its operations as one
    /// change.
    fn mirror_batch(
        &self,
        batch: &[Step],
        change_set: &str,
        up: &mut HashSet<String>,
    ) -> Result<Went, FilesError> {
        let uploads: Vec<&Upload> = {
            let mut seen = HashSet::new();
            batch
                .iter()
                .filter_map(|step| step.upload.as_ref())
                .filter(|upload| {
                    !up.contains(&upload.content_id) && seen.insert(&upload.content_id)
                })
                .collect()
        };
        if !uploads.is_empty() {
            let Some(transfer) = &self.transfer else {
                return Err(FilesError::Offline(
                    "the store is not reached; the same list continues".to_owned(),
                ));
            };
            match send_up(transfer.as_ref(), &uploads) {
                Ok(()) => up.extend(uploads.iter().map(|upload| upload.content_id.clone())),
                Err(FilesError::Replica(ReplicaError::Remote { code, .. }))
                    if code == UNKNOWN_TARGET =>
                {
                    return Ok(Went::Moved);
                }
                Err(error) => return Err(error),
            }
        }
        let operations: Vec<&WireOp> = batch.iter().map(|step| &step.op).collect();
        let request_id = ulid::Ulid::new().to_string();
        let payload = json!({ "operations": operations, "change_set_id": change_set });
        // The server reads every upload of a batch back before it answers,
        // which may take longer than one request waits: the same request is
        // asked about again, and is applied once.
        let mut resends = 0;
        let receipt = loop {
            let unheard = match self.deliver("files.change", &request_id, payload.clone())? {
                Delivered::Receipt(receipt) => break receipt,
                Delivered::Unseen => FilesError::Unanswered(request_id.clone()),
                Delivered::Unreached => FilesError::Offline(
                    "the server is not reached; the same list continues".to_owned(),
                ),
            };
            if resends == RESENDS {
                return Err(unheard);
            }
            resends += 1;
            std::thread::sleep(self.receipt_wait / 4);
        };
        match receipt.outcome {
            Outcome::Accepted => return Ok(Went::Through),
            // Its receipt names the entry and no reason.
            Outcome::Conflict => return Ok(Went::Moved),
            Outcome::Rejected | Outcome::Proposed => {}
        }
        match receipt.reason.as_deref().and_then(code_of) {
            Some(Code::ParentInvalid | Code::NotEmpty) => Ok(Went::Moved),
            Some(Code::ContentAbsent) => {
                // What went up earlier is no longer this caller's to name.
                up.clear();
                Ok(Went::Moved)
            }
            _ => Err(refusal(receipt.reason.as_deref(), receipt.detail)),
        }
    }

    /// Let the replica hear what moved, for at most the wait of a receipt.
    fn mirror_catch_up(&self) {
        let before = self.source.replica.state().rows;
        let started = Instant::now();
        self.source.replica.sync_now();
        while self.source.replica.state().rows == before && started.elapsed() < self.receipt_wait {
            std::thread::sleep(Duration::from_millis(50).min(self.receipt_wait));
        }
    }
}

/// Each item's names and staged bytes; an item that cannot stand in a drive is
/// marked and `None`.
fn wanted(
    list: &ChangeList,
    beside: &Path,
    above: usize,
    marks: &mut [Mark],
) -> Result<Vec<Option<Wanted>>, FilesError> {
    let put: HashSet<&str> = list
        .items
        .iter()
        .filter(|item| !item.removed)
        .map(|item| item.path.as_str())
        .collect();
    let mut out = Vec::with_capacity(list.items.len());
    for (item, mark) in list.items.iter().zip(marks) {
        let names = match names(&item.path, above) {
            Ok(names) => names,
            Err(reason) => {
                *mark = Mark::Skipped(reason);
                out.push(None);
                continue;
            }
        };
        let Some(from) = &item.from else {
            // The same path brought by another line is replaced, not removed.
            if put.contains(item.path.as_str()) {
                *mark = Mark::Nothing;
                out.push(None);
            } else {
                out.push(Some(Wanted {
                    names,
                    staged: None,
                }));
            }
            continue;
        };
        let file = match staged_at(beside, from)? {
            Ok(file) => file,
            Err(reason) => {
                *mark = Mark::Skipped(reason);
                out.push(None);
                continue;
            }
        };
        let (hex, size) = crate::cache::digest_file(&file)
            .map_err(|error| FilesError::storage("mirror", &error))?;
        out.push(Some(Wanted {
            names,
            staged: Some(Staged {
                file,
                content_id: format!("sha256:{hex}"),
                size,
            }),
        }));
    }
    Ok(out)
}

/// The operation that removes `item`, or what it is marked with.
fn removal(
    tree: &mut Tree<'_>,
    item: &ChangeItem,
    names: &[String],
) -> Result<Result<WireOp, Mark>, FilesError> {
    let Some((folder, name)) = tree.folder_of(names)?.zip(names.last()) else {
        return Ok(Err(Mark::Nothing));
    };
    let key = fold(name);
    let children = tree.of(&folder)?;
    let Some(held) = children
        .get(&key)
        .filter(|child| !child.dir && child.name == *name)
        .and_then(|child| child.held.as_ref())
    else {
        return Ok(Err(Mark::Nothing));
    };
    if let Some(kind) = stays(held, item.over.as_deref()) {
        return Ok(Err(conflict(item, Some(&held.entry), kind)));
    }
    let op = delete(&held.entry);
    children.remove(&key);
    Ok(Ok(op))
}

/// Why `held` is not this list's to change, if it is not.
fn stays(held: &Held, over: Option<&str>) -> Option<ConflictKind> {
    match over {
        Some(content) => {
            (held.entry.content_id.as_deref() != Some(content)).then_some(ConflictKind::ChangedBoth)
        }
        None => (!held.ours).then_some(ConflictKind::ChangedHere),
    }
}

fn conflict(item: &ChangeItem, entry: Option<&Entry>, kind: ConflictKind) -> Mark {
    Mark::Conflict(MirrorConflict {
        path: item.path.clone(),
        entry_id: entry.map(|entry| entry.id.clone()),
        kind,
    })
}

/// Below the folder `id`, whose names are `at`: every file no line names goes
/// if this caller wrote it last, and is a conflict otherwise.
fn sweep(
    tree: &mut Tree<'_>,
    id: &str,
    at: &mut Vec<String>,
    listed: &HashSet<&str>,
    steps: &mut Vec<Step>,
    unlisted: &mut Vec<MirrorConflict>,
    emptied: &mut BTreeSet<Vec<String>>,
) -> Result<(), FilesError> {
    let mut below = Vec::new();
    let mut gone = Vec::new();
    for (key, child) in tree.of(id)?.iter() {
        if child.dir {
            below.push((child.id.clone(), child.name.clone()));
            continue;
        }
        let Some(held) = &child.held else { continue };
        at.push(child.name.clone());
        let path = at.join("/");
        at.pop();
        if listed.contains(path.as_str()) {
            continue;
        }
        if let Some(kind) = stays(held, None) {
            unlisted.push(MirrorConflict {
                path,
                entry_id: Some(held.entry.id.clone()),
                kind,
            });
            continue;
        }
        steps.push(Step {
            unlisted: true,
            ..Step::of(delete(&held.entry))
        });
        gone.push(key.clone());
    }
    for key in gone {
        tree.of(id)?.remove(&key);
    }
    for (id, name) in below {
        at.push(name);
        emptied.insert(at.clone());
        sweep(tree, &id, at, listed, steps, unlisted, emptied)?;
        at.pop();
    }
    Ok(())
}

/// The operation that drops the folder `names`, if nothing is left in it and
/// it is this caller's.
fn drop_empty(tree: &mut Tree<'_>, names: &[String]) -> Result<Option<WireOp>, FilesError> {
    let Some((parent, name)) = tree.folder_of(names)?.zip(names.last()) else {
        return Ok(None);
    };
    let key = fold(name);
    let Some((id, op)) = tree
        .of(&parent)?
        .get(&key)
        .filter(|child| child.dir && child.name == *name)
        .and_then(|child| Some((child.id.clone(), child.held.as_ref()?)))
        .filter(|(_, held)| held.ours)
        .map(|(id, held)| (id, delete(&held.entry)))
    else {
        return Ok(None);
    };
    if !tree.of(&id)?.is_empty() {
        return Ok(None);
    }
    tree.of(&parent)?.remove(&key);
    Ok(Some(op))
}

/// The operations that bring item `n`; its mark when there are none.
fn arrival(
    tree: &mut Tree<'_>,
    n: usize,
    item: &ChangeItem,
    names: &[String],
    staged: &Staged,
    steps: &mut Vec<Step>,
) -> Result<Option<Mark>, FilesError> {
    let Some((name, above)) = names.split_last() else {
        return Ok(Some(Mark::Skipped(NO_NAME)));
    };
    let mode = if item.executable {
        FileMode::Executable
    } else {
        FileMode::Normal
    };
    // The way down: as far as folders stand, and from there on new ones.
    let mut at = tree.root.clone();
    // The nearest folder that stands already: a new file's bytes go up for it.
    let mut standing = at.clone();
    let mut missing = above;
    for (depth, folder) in above.iter().enumerate() {
        let Some(child) = tree.of(&at)?.get(&fold(folder)) else {
            break;
        };
        if child.name != *folder {
            return Ok(Some(Mark::Skipped(ONLY_IN_CASE)));
        }
        if !child.dir {
            return Ok(Some(Mark::Skipped(
                "a file stands where its folder would be",
            )));
        }
        at.clone_from(&child.id);
        if child.held.is_some() {
            standing.clone_from(&child.id);
        }
        missing = &above[depth + 1..];
    }
    if missing.is_empty() {
        if let Some(child) = tree.of(&at)?.get(&fold(name)) {
            if child.name != *name {
                return Ok(Some(Mark::Skipped(ONLY_IN_CASE)));
            }
            if child.dir {
                return Ok(Some(Mark::Skipped("a folder stands in its place")));
            }
            let Some(held) = &child.held else {
                return Ok(Some(Mark::Skipped("the list names it twice")));
            };
            let entry = &held.entry;
            if entry.content_id.as_deref() == Some(&staged.content_id) && entry.mode == mode {
                return Ok(Some(Mark::Unchanged));
            }
            if let Some(kind) = stays(held, item.over.as_deref()) {
                return Ok(Some(conflict(item, Some(entry), kind)));
            }
            steps.push(Step {
                op: WireOp::Replace {
                    id: entry.id.clone(),
                    expected_revision: entry.revision.clone(),
                    content_id: staged.content_id.clone(),
                    size: staged.size,
                    mtime_ms: None,
                    mode: Some(mode),
                    git_mode: None,
                    provenance: None,
                },
                settles: Some((n, Mark::Changed)),
                unlisted: false,
                upload: Some(Upload {
                    file: staged.file.clone(),
                    content_id: staged.content_id.clone(),
                    size: staged.size,
                    goal: Goal::Replace {
                        entry_id: entry.id.clone(),
                    },
                    media_type: media_type(name),
                }),
            });
            return Ok(None);
        }
    }
    if item.over.is_some() {
        return Ok(Some(conflict(item, None, ConflictKind::RemovedHere)));
    }
    for folder in missing {
        let id = ulid::Ulid::new().to_string();
        steps.push(Step::of(dir_create(&id, &at, folder)));
        made(tree, &at, &id, folder, true)?;
        tree.folders.insert(id.clone(), BTreeMap::new());
        at = id;
    }
    let id = ulid::Ulid::new().to_string();
    made(tree, &at, &id, name, false)?;
    steps.push(Step {
        op: WireOp::Create {
            id,
            kind: Kind::File,
            parent_id: Some(at),
            name: name.clone(),
            content_id: Some(staged.content_id.clone()),
            size: Some(staged.size),
            mtime_ms: None,
            mode: Some(mode),
            git_mode: None,
            provenance: None,
        },
        settles: Some((n, Mark::Added)),
        unlisted: false,
        upload: Some(Upload {
            file: staged.file.clone(),
            content_id: staged.content_id.clone(),
            size: staged.size,
            goal: Goal::Create {
                parent_id: standing,
                name: name.clone(),
            },
            media_type: media_type(name),
        }),
    });
    Ok(None)
}

/// Note that the plan makes `name` in the folder `parent`.
fn made(
    tree: &mut Tree<'_>,
    parent: &str,
    id: &str,
    name: &str,
    dir: bool,
) -> Result<(), FilesError> {
    let child = Child {
        id: id.to_owned(),
        name: name.to_owned(),
        dir,
        held: None,
    };
    tree.of(parent)?.insert(fold(name), child);
    Ok(())
}

/// `steps` in changes the server takes: at most [`CHANGE_LIMIT`] operations
/// and [`BATCH_BYTES`] each, one file at least.
fn batches(steps: Vec<Step>) -> Vec<Vec<Step>> {
    let mut out: Vec<Vec<Step>> = Vec::new();
    let mut bytes = 0;
    for step in steps {
        let size = step.upload.as_ref().map_or(0, |upload| upload.size);
        match out.last_mut() {
            Some(batch) if batch.len() < CHANGE_LIMIT && bytes + size <= BATCH_BYTES => {
                bytes += size;
                batch.push(step);
            }
            _ => {
                bytes = size;
                out.push(vec![step]);
            }
        }
    }
    out
}

/// Send `uploads` to the store, [`UPLOADS`] at a time; the first error ends it.
fn send_up(transfer: &dyn ScopedFileTransfer, uploads: &[&Upload]) -> Result<(), FilesError> {
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<FilesError>> = Mutex::new(None);
    let failed_now = || {
        failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    std::thread::scope(|scope| {
        for _ in 0..UPLOADS.min(uploads.len()) {
            scope.spawn(|| loop {
                if failed_now().is_some() {
                    return;
                }
                let Some(upload) = uploads.get(next.fetch_add(1, Ordering::SeqCst)) else {
                    return;
                };
                if let Err(error) = send_one(transfer, upload) {
                    failed_now().get_or_insert(error);
                }
            });
        }
    });
    let first = failed_now().take();
    first.map_or(Ok(()), Err)
}

fn send_one(transfer: &dyn ScopedFileTransfer, upload: &Upload) -> Result<(), FilesError> {
    let away = |error: ReplicaError| {
        if unreachable(&error) {
            FilesError::Offline(format!("the store is not reached: {error}"))
        } else {
            FilesError::Replica(error)
        }
    };
    let (target, media) = (upload.target(), Some(upload.media_type));
    let staged = transfer
        .stage_put(&upload.file, media, target, None, &mut |_| {})
        .map_err(away)?;
    if staged.upload.content_id != upload.content_id {
        return Err(FilesError::Storage(
            "a staged file changed while it was read".to_owned(),
        ));
    }
    let Some(mut plan) = staged.placement else {
        return Ok(());
    };
    // A file in parts is read back by the store before it may be named.
    let mut waits = PLACEMENT_WAITS_MS.iter();
    loop {
        match transfer.confirm_put(&mut plan, &upload.content_id, upload.size, media, target) {
            Ok(()) => return Ok(()),
            Err(ReplicaError::Remote { code, message, .. }) if code == PLACEMENT_PENDING => {
                let Some(wait) = waits.next() else {
                    return Err(FilesError::Offline(message));
                };
                std::thread::sleep(Duration::from_millis(*wait));
            }
            Err(error) => return Err(away(error)),
        }
    }
}
