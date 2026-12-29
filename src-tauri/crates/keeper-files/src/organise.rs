//! Organising a writable drive from the Files pane: files uploaded from this
//! device (planned, then run), a rename, a delete, a new folder, and a file
//! brought into the drive's folder to open in another application.
//!
//! Every verdict and every sentence the pane shows is decided here; the pane
//! sends `(drive, drive-relative path)` and, for an upload, the paths the
//! person picked or dropped (the one path a webview may supply, AD-65). A
//! drive whose domain is still fenced (`files_writes: shadow`) refuses each
//! of these before any request, with the shadow reason.
//!
//! Only existing wire operations are used: `files.put` (through the put's
//! planned path: store first, queued when offline), `files.move`,
//! `files.delete`, and `files.change` carrying `create` of a `dir` — the
//! operation write-back (119.2) and a split move already send for a new
//! folder, which is how an empty folder reaches the manifest.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use keeper_files_api::refusal::Code;
use keeper_files_api::rows::{Entry, Kind};
use keeper_files_api::wire::WireOp;
use keeper_files_api::CHANGE_LIMIT;
use keeper_ports::{ReplicaError, CREDENTIAL_REFUSED};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::queue::PendingOp;
use crate::readonly::{Writes, SHADOW_REASON};
use crate::writeback::{dir_create, in_temp, ChangeSent, TEMP_SENTENCE};
use crate::{Change, Dropped, Files, FilesError, PutOutcome, Target};

/// What a writable drive without a folder on this device says when a file
/// is asked to open in another application, or to be shown in the file
/// manager: there is nowhere on disk to put it.
pub const NO_FOLDER_SENTENCE: &str = "Choose a folder for this drive to edit its files.";

/// The most files one upload takes (a folder is walked to at most this).
pub const UPLOAD_MAX_FILES: usize = 10_000;

/// Whether the system's file chooser answers paths keeper can read here.
/// Android's answers `content://` URIs (Tauri's dialog), which an upload
/// cannot read, so a phone there offers no upload; iOS answers `file://`
/// URIs and a desktop plain paths.
pub const PICKER_GIVES_PATHS: bool = !cfg!(target_os = "android");

/// Whether files dropped from the system's file manager reach keeper as
/// paths it can read: a desktop's webview hands them (Tauri's drag-drop
/// event); a phone has no such drop.
pub const DROP_GIVES_PATHS: bool = !cfg!(any(target_os = "android", target_os = "ios"));

/// Names a person's file manager writes beside their files; never uploaded.
const SYSTEM_NAMES: [&str; 2] = [".DS_Store", "Thumbs.db"];

/// What the delete confirmation says can be recovered: `files.delete`'s
/// inverse is a `restore` (`keeper-files-api` rules), reached through the
/// drive's history (`files.reverse`, 116.3), not through this window.
const DELETE_KEPT: &str = "The drive's history keeps the delete, so it can be reversed; this \
                           window has no undo for it.";

/// Why an organise call did nothing, in a sentence the pane shows as is.
#[derive(Debug, thiserror::Error)]
pub enum OrganiseError {
    /// Refused here, before or instead of a request.
    #[error("{0}")]
    Refused(String),
    /// The replica, the store or the server answered an error.
    #[error("{}", sentence(.0))]
    Files(#[from] FilesError),
}

/// A [`FilesError`] in the words the Files pane shows.
#[must_use]
pub fn sentence(error: &FilesError) -> String {
    match error {
        FilesError::Offline(_) => {
            "The server could not be reached, so nothing was changed.".to_owned()
        }
        FilesError::Unanswered(_) => {
            "Sent; the server's answer has not arrived yet. Look again in a moment.".to_owned()
        }
        FilesError::Refused { code, .. } => refusal_sentence(*code),
        FilesError::Changed { waiting: false, .. } => refusal_sentence(Code::Conflict),
        FilesError::Changed { waiting: true, .. } => {
            "What was written into it on this device is not sent yet, so nothing was changed. \
             Try again once it is."
                .to_owned()
        }
        FilesError::NameRefused(name) => format!("“{name}” is not a name a drive allows."),
        FilesError::PathRefused(_) => "That path is not one a drive allows.".to_owned(),
        FilesError::NotFound(_) => "It is no longer in this drive.".to_owned(),
        FilesError::Marked(why) => why.clone(),
        FilesError::NotAFolder(_) => "That is a file, not a folder.".to_owned(),
        FilesError::NotAFile(_) => "That is a folder, not a file.".to_owned(),
        // A code the contract has no refusal for: the server's own rules turned the change down.
        // It says nothing to a person, so it goes to the log and they get the plain fact.
        FilesError::Replica(
            ReplicaError::Rejected { code, .. }
            | ReplicaError::Remote {
                code,
                retryable: false,
                ..
            },
        ) if code != CREDENTIAL_REFUSED => {
            tracing::warn!(%code, "files: the server refused a change with a code keeper has no words for");
            "The server refused this change.".to_owned()
        }
        other => other.to_string(),
    }
}

fn refusal_sentence(code: Code) -> String {
    match code {
        Code::Conflict => {
            "It was changed elsewhere first. Look at the folder again and retry.".to_owned()
        }
        Code::Forbidden | Code::OutsideRoots => "You may not change this drive.".to_owned(),
        Code::InvalidName | Code::ReservedName => "That name is not one a drive allows.".to_owned(),
        Code::ParentInvalid => "The folder it goes into is no longer in this drive.".to_owned(),
        Code::NotEmpty => "The folder is not empty.".to_owned(),
        Code::ChangeLimit => "That is more changes than one request may carry.".to_owned(),
        Code::ProposeRequired | Code::ApprovalRequired => {
            "Changes to this drive go through review, which this window does not send.".to_owned()
        }
        other => format!("The server refused it ({other:?})."),
    }
}

fn writable(writes: Option<Writes>) -> Result<(), OrganiseError> {
    if writes == Some(Writes::Open) {
        Ok(())
    } else {
        Err(OrganiseError::Refused(SHADOW_REASON.to_owned()))
    }
}

/// `parent` (drive-relative, `""` the root) and `name` joined through
/// `keeper-paths`.
fn join(parent: &str, name: &str) -> Result<String, FilesError> {
    keeper_paths::lexical_join(Path::new(parent), name)
        .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| FilesError::PathRefused(name.to_owned()))
}

/// A drive-relative path's folder and leaf.
fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Where a new folder goes ([`Files::folder_place`]).
enum Place {
    /// Nothing holds the name: the folder's id, its drive-relative path and
    /// the `create` that makes it.
    Free {
        id: String,
        path: String,
        op: WireOp,
    },
    /// The live entry already holding the name.
    Taken(Entry),
}

/// What [`Files::make_folder_at`] came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderMade {
    /// The folder's entry id.
    pub id: String,
    /// Its drive-relative path.
    pub path: String,
    /// `false` when the folder was already there and nothing was sent.
    pub created: bool,
}

/// A byte count as the pane shows it (decimal units, as Finder does).
#[must_use]
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return if bytes == 1 {
            "1 byte".to_owned()
        } else {
            format!("{bytes} bytes")
        };
    }
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let digits = usize::from(value < 9.95);
    format!("{value:.digits$} {}", UNITS[unit])
}

pub(crate) fn count_text(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn count_of(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// The first `stem (n).ext` (`report.pdf` → `report (2).pdf`, …) whose fold
/// is not in `taken` and that the contract admits; `None` past 1000.
#[must_use]
pub fn free_name(name: &str, taken: &HashSet<String>) -> Option<String> {
    let (stem, ext) = keeper_files_api::names::split_ending(name);
    (2..=1000).find_map(|ordinal| {
        let candidate = format!("{stem} ({ordinal}){ext}");
        (keeper_files_api::names::admit_name(&candidate).is_ok()
            && !taken.contains(&keeper_files_api::names::fold(&candidate)))
        .then_some(candidate)
    })
}

// ── upload ─────────────────────────────────────────────────────────────

/// What to do with the files of an upload whose name is already taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Collide {
    /// Put the new bytes on the existing file: a new revision of it.
    Replace,
    /// Upload under a free name beside it.
    KeepBoth,
    /// Leave the existing file and send nothing for it.
    Skip,
}

/// One answer the collision question offers, worded here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CollideChoiceVm {
    pub choice: Collide,
    /// The button's label.
    pub label: String,
    /// What it does, said truthfully.
    pub sentence: String,
}

/// One file of an upload as planned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadItemVm {
    /// Where it goes, drive-relative.
    pub target: String,
    #[ts(type = "number")]
    pub size: u64,
    /// A file of that name is already there, or waits on this device to be
    /// sent there.
    pub collides: bool,
    /// Why it will not be sent, when it will not.
    pub refusal: Option<String>,
}

/// An upload planned against the replica before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadPlanVm {
    pub domain: String,
    pub drive: String,
    /// The folder it goes into, drive-relative (`""` the drive's top).
    pub folder: String,
    pub items: Vec<UploadItemVm>,
    /// Files that will be sent (not refused).
    pub files: u32,
    /// Folders that will be created or populated (including empty folders).
    pub folders: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    pub collisions: u32,
    pub refused: u32,
    /// Why the whole upload is refused (nothing is sent), when it is.
    pub refusal: Option<String>,
    /// "3 files, 1.2 MB, into “Docs”."
    pub summary: String,
    /// The question asked once for the batch when names are taken.
    pub question: Option<String>,
    /// The answers to the question.
    pub choices: Vec<CollideChoiceVm>,
}

/// Where an upload stands while it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadProgressVm {
    /// The file being sent (1-based) of `files`.
    pub index: u32,
    pub files: u32,
    /// Its target, drive-relative.
    pub current: String,
    #[ts(type = "number")]
    pub file_done: u64,
    #[ts(type = "number")]
    pub file_total: u64,
    /// Bytes of the whole upload done.
    #[ts(type = "number")]
    pub done: u64,
    #[ts(type = "number")]
    pub total: u64,
    /// "Sending 2 of 5: Docs/a.txt".
    pub sentence: String,
}

/// What became of one file of an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum UploadOutcomeKind {
    /// The server holds it.
    Sent,
    /// Kept as a conflict copy: the file was changed elsewhere first.
    ConflictCopy,
    /// Waits on this device for the network; the next sync sends it.
    Waiting,
    /// Sent, but the server's answer has not arrived; the next sync asks
    /// again.
    Unconfirmed,
    /// Not sent, and why.
    Refused,
    /// Left out on the person's answer, or after a cancel.
    Skipped,
}

/// One file's outcome, worded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadOutcomeVm {
    pub target: String,
    pub kind: UploadOutcomeKind,
    pub sentence: String,
    /// The entry id created or replaced on the drive when the put reached it (`Sent` or `ConflictCopy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub entry_id: Option<String>,
}

/// One folder created or already present during an upload, with its drive entry id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadFolderVm {
    pub target: String,
    pub entry_id: String,
}

/// What an upload did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UploadRunVm {
    pub outcomes: Vec<UploadOutcomeVm>,
    /// Folders created or already present during the upload, parents first, with their entry ids.
    pub folders: Vec<UploadFolderVm>,
    pub sent: u32,
    pub waiting: u32,
    pub unconfirmed: u32,
    pub refused: u32,
    pub skipped: u32,
    pub cancelled: bool,
    /// One line for the whole upload.
    pub summary: String,
}

/// Where a folder of an upload stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FolderState {
    /// The manifest holds it (its id).
    Here(String),
    /// It is made before the files go.
    Make,
    /// It cannot be made, and why: nothing under it is sent.
    Blocked(String),
}

#[derive(Debug, Clone)]
struct Planned {
    source: PathBuf,
    parent: String,
    name: String,
    target: String,
    size: u64,
    existing: Option<Entry>,
    /// A put from this device to the same folder and name still waits.
    waiting: bool,
    refusal: Option<String>,
}

/// An upload planned by [`Files::upload_plan`]: its view model, and what
/// [`Files::upload_run`] sends.
#[derive(Debug, Clone)]
pub struct UploadPlan {
    vm: UploadPlanVm,
    items: Vec<Planned>,
    /// Drive-relative folders, parents before children, and their state.
    folders: Vec<(String, FolderState)>,
}

impl UploadPlan {
    /// What the pane shows of it.
    #[must_use]
    pub fn vm(&self) -> &UploadPlanVm {
        &self.vm
    }

    fn refused(mut vm: UploadPlanVm, summary: String, reason: String) -> Self {
        vm.summary = summary;
        vm.refusal = Some(reason);
        Self {
            vm,
            items: Vec::new(),
            folders: Vec::new(),
        }
    }
}

/// A picked or dropped path: a file system path, or the `file://` URI a
/// phone's picker answers (Tauri's dialog on iOS). `None` for anything else.
#[must_use]
pub fn source_path(raw: &str) -> Option<PathBuf> {
    let path = match raw.strip_prefix("file://") {
        Some(rest) => PathBuf::from(crate::readonly::percent_decode(rest)?),
        None => PathBuf::from(raw),
    };
    path.is_absolute().then_some(path)
}

fn collide_choices(waiting: bool) -> Vec<CollideChoiceVm> {
    let replace = if waiting {
        "Your file becomes the new version (the earlier version of a file already here stays in \
         the drive's history). A file of that name still waiting to be sent from this device is \
         replaced by yours if it has not started sending; if it has, both arrive and yours is \
         kept beside it as a conflict copy."
    } else {
        "Your file becomes the new version; the earlier version stays in the drive's history."
    };
    vec![
        CollideChoiceVm {
            choice: Collide::Replace,
            label: "Replace".to_owned(),
            sentence: replace.to_owned(),
        },
        CollideChoiceVm {
            choice: Collide::KeepBoth,
            label: "Keep both".to_owned(),
            sentence: "Your file is added beside it under a free name, such as “name (2)”."
                .to_owned(),
        },
        CollideChoiceVm {
            choice: Collide::Skip,
            label: "Skip".to_owned(),
            sentence: "Those files are not sent; the ones already here stay as they are."
                .to_owned(),
        },
    ]
}

/// The walk of picked paths into files and folders, before the manifest is
/// asked anything. Links are never followed.
#[derive(Default)]
struct Walk {
    files: Vec<Planned>,
    folders: Vec<String>,
    over: bool,
}

impl Walk {
    fn refuse(&mut self, source: &Path, parent: &str, name: &str, why: String) {
        let target = join(parent, name).unwrap_or_else(|_| name.to_owned());
        self.files.push(Planned {
            source: source.to_path_buf(),
            parent: parent.to_owned(),
            name: name.to_owned(),
            target,
            size: 0,
            existing: None,
            waiting: false,
            refusal: Some(why),
        });
    }

    fn take(&mut self, source: &Path, parent: &str) {
        if self.files.len() >= UPLOAD_MAX_FILES {
            self.over = true;
            return;
        }
        let Some(os_name) = source.file_name() else {
            self.refuse(
                source,
                parent,
                &source.display().to_string(),
                "keeper cannot upload this: it has no name.".to_owned(),
            );
            return;
        };
        let Some(name) = os_name.to_str().map(str::to_owned) else {
            let shown = os_name.to_string_lossy().into_owned();
            self.refuse(
                source,
                parent,
                &shown,
                "Its name is not text a drive can hold.".to_owned(),
            );
            return;
        };
        if SYSTEM_NAMES.contains(&name.as_str()) {
            return;
        }
        let target = match (
            keeper_files_api::names::admit_name(&name),
            join(parent, &name),
        ) {
            (Ok(()), Ok(target)) => target,
            _ => {
                let why = format!("“{name}” is not a name a drive allows.");
                self.refuse(source, parent, &name, why);
                return;
            }
        };
        let meta = match std::fs::symlink_metadata(source) {
            Ok(meta) => meta,
            Err(error) => {
                let why = format!("keeper could not read it: {error}.");
                self.refuse(source, parent, &name, why);
                return;
            }
        };
        if meta.file_type().is_symlink() {
            self.refuse(
                source,
                parent,
                &name,
                "It is a link; pick the file it points to instead.".to_owned(),
            );
        } else if meta.is_dir() {
            let mut children = match std::fs::read_dir(source) {
                Ok(read) => read
                    .filter_map(Result::ok)
                    .map(|child| child.path())
                    .collect::<Vec<_>>(),
                Err(error) => {
                    let why = format!("keeper could not read the folder: {error}.");
                    self.refuse(source, parent, &name, why);
                    return;
                }
            };
            children.sort();
            self.folders.push(target.clone());
            for child in children {
                self.take(&child, &target);
            }
        } else if meta.is_file() {
            self.files.push(Planned {
                source: source.to_path_buf(),
                parent: parent.to_owned(),
                name,
                target,
                size: meta.len(),
                existing: None,
                waiting: false,
                refusal: None,
            });
        } else {
            self.refuse(
                source,
                parent,
                &name,
                "It is not a file or a folder.".to_owned(),
            );
        }
    }
}

impl Files {
    /// Plan an upload of `sources` (paths the person picked or dropped)
    /// into `folder` of `drive`: each file's drive-relative target (folders
    /// walked, their structure kept), its name checked by the contract, and
    /// what is already at each target. Nothing is sent; a fenced domain's
    /// plan is refused whole with the shadow reason, and so is one into the
    /// drive's `temp`, whose files stay on their device. A picked folder that
    /// would be that `temp` is refused with everything in it.
    ///
    /// # Errors
    ///
    /// [`OrganiseError::Refused`] when `folder` is not a folder of the
    /// drive; a replica error.
    pub fn upload_plan(
        &self,
        writes: Option<Writes>,
        drive: &str,
        folder: &str,
        sources: &[String],
    ) -> Result<UploadPlan, OrganiseError> {
        self.guard_left()?;
        let canonical = self.drive(drive)?;
        if self.awaits_file_list(&canonical.name)? {
            return Err(self.no_file_list(&canonical.name).into());
        }
        let dest = self.resolve_path(&canonical.name, folder)?;
        if dest.kind != Kind::Dir {
            return Err(OrganiseError::Refused(
                "That folder is no longer in this drive.".to_owned(),
            ));
        }
        let (_, folder) = self.path_of(&dest)?;
        let shown = if folder.is_empty() {
            canonical.name.clone()
        } else {
            split_path(&folder).1.to_owned()
        };
        let mut vm = UploadPlanVm {
            domain: self.at().domain.clone(),
            drive: canonical.name.clone(),
            folder: folder.clone(),
            items: Vec::new(),
            files: 0,
            folders: 0,
            bytes: 0,
            collisions: 0,
            refused: 0,
            refusal: None,
            summary: String::new(),
            question: None,
            choices: Vec::new(),
        };
        if let Err(OrganiseError::Refused(reason)) = writable(writes) {
            let summary = format!("Nothing can be uploaded into “{shown}”.");
            return Ok(UploadPlan::refused(vm, summary, reason));
        }
        if in_temp(&folder, true) {
            let summary = format!("Nothing can be uploaded into “{shown}”.");
            return Ok(UploadPlan::refused(vm, summary, TEMP_SENTENCE.to_owned()));
        }

        let mut walk = Walk::default();
        for raw in sources {
            match source_path(raw) {
                Some(source) => walk.take(&source, &folder),
                None => walk.refuse(
                    Path::new(raw),
                    &folder,
                    raw,
                    "keeper cannot read this path.".to_owned(),
                ),
            }
        }
        if walk.over {
            let summary = format!("Nothing was uploaded into “{shown}”.");
            let reason = format!(
                "This upload holds more than {UPLOAD_MAX_FILES} files; pick fewer at a time."
            );
            return Ok(UploadPlan::refused(vm, summary, reason));
        }

        let mut states: HashMap<String, FolderState> = HashMap::new();
        states.insert(folder.clone(), FolderState::Here(dest.id.clone()));
        let mut folders = Vec::new();
        for rel in walk.folders {
            if states.contains_key(&rel) {
                continue;
            }
            let (parent, name) = split_path(&rel);
            let state = match states.get(parent).cloned() {
                _ if in_temp(&rel, true) => FolderState::Blocked(TEMP_SENTENCE.to_owned()),
                Some(FolderState::Here(parent_id)) => {
                    match self.child_by_fold(&parent_id, &keeper_files_api::names::fold(name))? {
                        Some(entry) if entry.kind == Kind::Dir => FolderState::Here(entry.id),
                        Some(_) => FolderState::Blocked(format!(
                            "A file named “{name}” is already where the folder “{rel}” would go."
                        )),
                        None => FolderState::Make,
                    }
                }
                Some(FolderState::Make) => FolderState::Make,
                Some(FolderState::Blocked(why)) => FolderState::Blocked(why),
                None => FolderState::Blocked(format!("The folder “{parent}” is not here.")),
            };
            states.insert(rel.clone(), state.clone());
            folders.push((rel, state));
        }

        // A put from this device that still waits is a name taken here: a
        // second put to its place would take it out of the queue unasked.
        let waiting = self.waiting_names(&canonical.name)?;
        let mut claimed: HashSet<String> = HashSet::new();
        for item in &mut walk.files {
            if item.refusal.is_some() {
                continue;
            }
            if !claimed.insert(keeper_paths::names::name_fold(&item.target)) {
                item.refusal =
                    Some("Another file in this upload has the same name here.".to_owned());
                continue;
            }
            match states.get(&item.parent) {
                Some(FolderState::Here(parent_id)) => {
                    let fold = keeper_files_api::names::fold(&item.name);
                    match self.child_by_fold(parent_id, &fold)? {
                        Some(entry) if entry.kind == Kind::Dir => {
                            item.refusal =
                                Some(format!("A folder named “{}” is already here.", item.name));
                        }
                        Some(entry) => item.existing = Some(entry),
                        None => {}
                    }
                    item.waiting = item.refusal.is_none()
                        && waiting
                            .get(parent_id.as_str())
                            .is_some_and(|names| names.contains(&fold));
                }
                Some(FolderState::Make) => {}
                Some(FolderState::Blocked(why)) => item.refusal = Some(why.clone()),
                None => item.refusal = Some(format!("The folder “{}” is not here.", item.parent)),
            }
        }

        let mut waiting_collisions = 0_u32;
        for item in &walk.files {
            let collides = item.existing.is_some() || item.waiting;
            vm.items.push(UploadItemVm {
                target: item.target.clone(),
                size: item.size,
                collides,
                refusal: item.refusal.clone(),
            });
            if item.refusal.is_some() {
                vm.refused += 1;
            } else {
                vm.files += 1;
                vm.bytes += item.size;
                if collides {
                    vm.collisions += 1;
                }
                if item.waiting {
                    waiting_collisions += 1;
                }
            }
        }
        vm.folders = u32::try_from(
            folders
                .iter()
                .filter(|(_, state)| !matches!(state, FolderState::Blocked(_)))
                .count(),
        )
        .unwrap_or(u32::MAX);
        vm.summary = if vm.files == 0 && vm.folders == 0 {
            format!("Nothing here can be uploaded into “{shown}”.")
        } else if vm.files == 0 {
            format!(
                "{}, into “{shown}”.",
                count_text(count_of(vm.folders), "folder", "folders")
            )
        } else {
            format!(
                "{}, {}, into “{shown}”.",
                count_text(count_of(vm.files), "file", "files"),
                size_text(vm.bytes)
            )
        };
        if vm.collisions > 0 {
            let taken = if waiting_collisions > 0 {
                "already here or waiting to be sent here"
            } else {
                "already here"
            };
            vm.question = Some(if vm.collisions == 1 {
                format!("A file of this name is {taken}. What should keeper do with it?")
            } else {
                format!(
                    "{} files of these names are {taken}. What should keeper do with them?",
                    vm.collisions
                )
            });
            vm.choices = collide_choices(waiting_collisions > 0);
        }
        Ok(UploadPlan {
            vm,
            items: walk.files,
            folders,
        })
    }

    /// The folded names, per folder id, that puts from this device into
    /// `drive` still wait to send (queued offline, or kept after a refusal).
    fn waiting_names(&self, drive: &str) -> Result<HashMap<String, HashSet<String>>, FilesError> {
        let mut names: HashMap<String, HashSet<String>> = HashMap::new();
        for pending in self.pending()? {
            if pending.drive != drive {
                continue;
            }
            let (parent, name) = pending.place();
            names
                .entry(parent.to_owned())
                .or_default()
                .insert(keeper_files_api::names::fold(name));
        }
        Ok(names)
    }

    /// Make the folders `plan` needs, parents first, one `files.change` per
    /// [`CHANGE_LIMIT`] of them: each folder's id, or why it was not made.
    fn make_upload_folders(
        &self,
        plan: &UploadPlan,
    ) -> Result<HashMap<String, Result<String, String>>, FilesError> {
        let dest = self.resolve_path(&plan.vm.drive, &plan.vm.folder)?;
        let mut ids: HashMap<String, Result<String, String>> = HashMap::new();
        ids.insert(plan.vm.folder.clone(), Ok(dest.id));
        let mut ops: Vec<WireOp> = Vec::new();
        let mut batch: Vec<String> = Vec::new();
        let send = |ops: &mut Vec<WireOp>,
                    batch: &mut Vec<String>,
                    ids: &mut HashMap<String, Result<String, String>>|
         -> Result<(), FilesError> {
            if ops.is_empty() {
                return Ok(());
            }
            let answer = self.send_change(std::mem::take(ops))?;
            for rel in batch.drain(..) {
                let why = match &answer {
                    ChangeSent::Accepted => continue,
                    ChangeSent::Looking(why) => {
                        format!("The folder “{rel}” was not made. {}", sentence(why))
                    }
                    ChangeSent::Waiting => format!(
                        "The folder “{rel}” could not be made: the server was not reached. \
                         Nothing in it was sent."
                    ),
                    ChangeSent::Failed(reason) => format!(
                        "The server did not make the folder “{rel}” ({reason}). Nothing in it \
                         was sent."
                    ),
                };
                ids.insert(rel, Err(why));
            }
            Ok(())
        };
        for (rel, state) in &plan.folders {
            match state {
                FolderState::Here(id) => {
                    ids.insert(rel.clone(), Ok(id.clone()));
                }
                FolderState::Blocked(why) => {
                    ids.insert(rel.clone(), Err(why.clone()));
                }
                FolderState::Make => {
                    let (parent, name) = split_path(rel);
                    let parent_id = match ids.get(parent) {
                        Some(Ok(id)) => id.clone(),
                        Some(Err(why)) => {
                            let why = why.clone();
                            ids.insert(rel.clone(), Err(why));
                            continue;
                        }
                        None => {
                            let why = format!("The folder “{parent}” is not here.");
                            ids.insert(rel.clone(), Err(why));
                            continue;
                        }
                    };
                    let id = ulid::Ulid::new().to_string();
                    ops.push(dir_create(&id, &parent_id, name));
                    batch.push(rel.clone());
                    // Provisional: a later batch's child needs it; a refused
                    // batch takes it back before that child is planned.
                    ids.insert(rel.clone(), Ok(id));
                    if ops.len() >= CHANGE_LIMIT {
                        send(&mut ops, &mut batch, &mut ids)?;
                    }
                }
            }
        }
        send(&mut ops, &mut batch, &mut ids)?;
        Ok(ids)
    }

    /// Run `plan`: the folders it needs are made first, then each file is
    /// put in turn — stored first, in parts when large and never read whole
    /// into memory; queued when the server cannot be reached — answering
    /// `collide` for a taken name. `progress` hears each file's bytes;
    /// `cancelled` is asked before folders are made and between files, and a cancel leaves the rest
    /// unsent.
    ///
    /// # Errors
    ///
    /// [`OrganiseError::Refused`] for a plan refused whole (nothing is
    /// sent); a replica error.
    pub fn upload_run(
        &self,
        plan: UploadPlan,
        collide: Collide,
        progress: &mut dyn FnMut(UploadProgressVm),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<UploadRunVm, OrganiseError> {
        self.guard_left()?;
        if let Some(reason) = plan.vm.refusal.clone() {
            return Err(OrganiseError::Refused(reason));
        }
        let drive = self.drive(&plan.vm.drive)?.name;
        if self.awaits_file_list(&drive)? {
            return Err(self.no_file_list(&drive).into());
        }
        let makes = |(_, state): &(String, FolderState)| matches!(state, FolderState::Make);
        if (plan.items.is_empty() || plan.folders.iter().any(makes)) && cancelled() {
            // Nothing went yet: no folder is made for what will not come, and with no file nobody asks
            // again.
            return Ok(nothing_sent(&plan));
        }
        let ids = self.make_upload_folders(&plan)?;
        let made = |folder: &&(String, FolderState)| {
            makes(folder) && matches!(ids.get(&folder.0), Some(Ok(_)))
        };
        let made = plan.folders.iter().filter(made).count();
        let total = plan.vm.bytes;
        let files = plan.vm.files;
        let mut run = UploadRunVm {
            outcomes: Vec::new(),
            folders: Vec::new(),
            sent: 0,
            waiting: 0,
            unconfirmed: 0,
            refused: 0,
            skipped: 0,
            cancelled: false,
            summary: String::new(),
        };
        for (rel, _) in &plan.folders {
            match ids.get(rel) {
                Some(Ok(id)) => run.folders.push(UploadFolderVm {
                    target: rel.clone(),
                    entry_id: id.clone(),
                }),
                Some(Err(why)) => refuse_empty_folder(&plan, rel, why, &mut run),
                None => {}
            }
        }
        let mut done_before = 0_u64;
        let mut index = 0_u32;
        // A free name beside a taken one avoids the folder's live names, the
        // names still waiting to be sent there from this device, and the
        // names this upload puts there itself.
        let waiting = self.waiting_names(&drive)?;
        let looking = self.is_looked_at(&drive)?;
        let mut batch: HashMap<&str, HashSet<String>> = HashMap::new();
        for item in plan.items.iter().filter(|item| item.refusal.is_none()) {
            batch
                .entry(item.parent.as_str())
                .or_default()
                .insert(keeper_files_api::names::fold(&item.name));
        }
        let mut taken: HashMap<String, HashSet<String>> = HashMap::new();
        for item in &plan.items {
            let (kind, said, entry_id) = 'item: {
                if let Some(why) = &item.refusal {
                    break 'item (UploadOutcomeKind::Refused, why.clone(), None);
                }
                // Before the cancel: a folder that could not be made is told, whatever came after.
                let parent_id = match ids.get(&item.parent) {
                    Some(Ok(id)) => id.clone(),
                    Some(Err(why)) => break 'item (UploadOutcomeKind::Refused, why.clone(), None),
                    None => {
                        break 'item (
                            UploadOutcomeKind::Refused,
                            format!("The folder “{}” is not here.", item.parent),
                            None,
                        )
                    }
                };
                if run.cancelled || cancelled() {
                    run.cancelled = true;
                    break 'item (
                        UploadOutcomeKind::Skipped,
                        NOT_SENT_CANCELLED.to_owned(),
                        None,
                    );
                }
                let op = match (&item.existing, item.waiting, collide) {
                    (Some(_), _, Collide::Skip) => {
                        break 'item (
                            UploadOutcomeKind::Skipped,
                            "Skipped: a file of this name is already here.".to_owned(),
                            None,
                        )
                    }
                    (None, true, Collide::Skip) => {
                        break 'item (
                            UploadOutcomeKind::Skipped,
                            "Skipped: a file of this name is already waiting to be sent here."
                                .to_owned(),
                            None,
                        )
                    }
                    (Some(existing), _, Collide::Replace) => PendingOp::Replace {
                        entry_id: existing.id.clone(),
                        expected_revision: existing.revision.clone(),
                        parent_id,
                        name: existing.name.clone(),
                    },
                    (Some(_), _, Collide::KeepBoth) | (None, true, Collide::KeepBoth) => {
                        let folds = match taken.entry(parent_id.clone()) {
                            std::collections::hash_map::Entry::Occupied(folds) => folds.into_mut(),
                            std::collections::hash_map::Entry::Vacant(slot) => {
                                if self.awaits_file_list(&drive)? {
                                    return Err(self.no_file_list(&drive).into());
                                }
                                let mut folds: HashSet<String> = self
                                    .children(&parent_id)?
                                    .into_iter()
                                    .map(|child| child.name_fold)
                                    .collect();
                                folds
                                    .extend(waiting.get(&parent_id).into_iter().flatten().cloned());
                                folds.extend(
                                    batch
                                        .get(item.parent.as_str())
                                        .into_iter()
                                        .flatten()
                                        .cloned(),
                                );
                                slot.insert(folds)
                            }
                        };
                        let Some(name) = free_name(&item.name, folds) else {
                            break 'item (
                                UploadOutcomeKind::Refused,
                                format!("No free name beside “{}” was found.", item.name),
                                None,
                            );
                        };
                        folds.insert(keeper_files_api::names::fold(&name));
                        PendingOp::Create {
                            entry_id: ulid::Ulid::new().to_string(),
                            parent_id,
                            name,
                        }
                    }
                    // Nothing taken, or Replace of a put still waiting here:
                    // a create at its place takes it out of the queue
                    // (`put_planned`), so the person's newer file goes.
                    (None, _, _) => PendingOp::Create {
                        entry_id: ulid::Ulid::new().to_string(),
                        parent_id,
                        name: item.name.clone(),
                    },
                };
                let kept_as = match &op {
                    PendingOp::Create { name, .. } if *name != item.name => Some(name.clone()),
                    _ => None,
                };
                // Only the files that are sent count; a refused or skipped one does not.
                index = index.saturating_add(1);
                let size = item.size;
                let mut report = |file_done: u64, file_total: u64| {
                    progress(UploadProgressVm {
                        index,
                        files,
                        current: item.target.clone(),
                        file_done,
                        file_total,
                        done: done_before + file_done.min(size),
                        total,
                        sentence: format!("Sending {index} of {files}: {}", item.target),
                    });
                };
                report(0, size);
                let put = self.put_planned(
                    &item.source,
                    drive.clone(),
                    op,
                    None,
                    false,
                    &mut |step| report(step.done, step.total),
                    &|| true,
                );
                done_before += size;
                match put {
                    Ok(put) if put.outcome == PutOutcome::Queued && looking => (
                        UploadOutcomeKind::Waiting,
                        "It is sent when keeper has looked at the files here.".to_owned(),
                        None,
                    ),
                    Ok(put) => put_said(put.outcome, put.entry_id, kept_as),
                    Err(error) => (UploadOutcomeKind::Refused, sentence(&error), None),
                }
            };
            match kind {
                UploadOutcomeKind::Sent | UploadOutcomeKind::ConflictCopy => run.sent += 1,
                UploadOutcomeKind::Waiting => run.waiting += 1,
                UploadOutcomeKind::Unconfirmed => run.unconfirmed += 1,
                UploadOutcomeKind::Refused => run.refused += 1,
                UploadOutcomeKind::Skipped => run.skipped += 1,
            }
            run.outcomes.push(UploadOutcomeVm {
                target: item.target.clone(),
                kind,
                sentence: said,
                entry_id,
            });
        }
        run.summary = run_summary(&run, looking, made);
        Ok(run)
    }
}

/// A put's outcome in the upload's words, with the committed entry id when it reached the drive.
fn put_said(
    outcome: PutOutcome,
    entry_id: String,
    kept_as: Option<String>,
) -> (UploadOutcomeKind, String, Option<String>) {
    match outcome {
        PutOutcome::Accepted => (
            UploadOutcomeKind::Sent,
            kept_as.map_or_else(|| "Sent.".to_owned(), |name| format!("Sent as “{name}”.")),
            Some(entry_id),
        ),
        PutOutcome::ConflictCopy {
            entry_id: copy_id,
            name,
            ..
        } => (
            UploadOutcomeKind::ConflictCopy,
            format!("Sent as a conflict copy, “{name}”: the file was changed elsewhere first."),
            Some(copy_id),
        ),
        PutOutcome::Recreated {
            entry_id: new_id, ..
        } => (
            UploadOutcomeKind::Sent,
            "Sent: the file had been deleted elsewhere, so it is back.".to_owned(),
            Some(new_id),
        ),
        PutOutcome::Queued => (
            UploadOutcomeKind::Waiting,
            "Waiting for the network: it is sent with the next sync.".to_owned(),
            None,
        ),
        PutOutcome::Sent => (
            UploadOutcomeKind::Unconfirmed,
            "Sent; the server's answer has not arrived yet. The next sync asks again.".to_owned(),
            None,
        ),
        PutOutcome::Refused { reason } => (
            UploadOutcomeKind::Refused,
            format!("The server refused it ({reason}); it is sent again with the next sync."),
            None,
        ),
        PutOutcome::Dropped(Dropped::SourceGone) => (
            UploadOutcomeKind::Refused,
            "Not sent: the file is no longer where it was picked.".to_owned(),
            None,
        ),
        PutOutcome::Dropped(Dropped::SourceChanged) => (
            UploadOutcomeKind::Refused,
            "Not sent: the file changed while it was read. Upload it again.".to_owned(),
            None,
        ),
        PutOutcome::Dropped(Dropped::StaysHere) => (
            UploadOutcomeKind::Refused,
            format!("Not sent: {TEMP_SENTENCE}"),
            None,
        ),
    }
}

/// `looking`: what waits does so for keeper's look at the drive's files after a stop. `made` is
/// how many folders it made itself.
fn run_summary(run: &UploadRunVm, looking: bool, made: usize) -> String {
    let mut parts = Vec::new();
    if run.sent > 0 {
        parts.push(format!(
            "{} sent",
            count_text(count_of(run.sent), "file", "files")
        ));
    }
    if run.waiting > 0 {
        parts.push(match looking {
            true => format!("{} waiting", run.waiting),
            false => format!("{} waiting for the network", run.waiting),
        });
    }
    if run.unconfirmed > 0 {
        parts.push(format!("{} sent with no answer yet", run.unconfirmed));
    }
    if run.refused > 0 {
        parts.push(format!("{} not sent", run.refused));
    }
    if run.skipped > 0 {
        parts.push(format!("{} skipped", run.skipped));
    }
    if parts.is_empty() && made > 0 {
        parts.push(format!("{} created", count_text(made, "folder", "folders")));
    }
    let mut line = if parts.is_empty() {
        "Nothing was uploaded.".to_owned()
    } else {
        let joined = format!("{}.", parts.join(", "));
        let mut chars = joined.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => joined,
        }
    };
    if run.cancelled {
        line.push_str(" The upload was cancelled.");
        // Nobody is to wonder later where empty ones came from.
        if made > 0 {
            let folders = count_text(made, "folder was", "folders were");
            line.push_str(&format!(" {folders} made before that."));
        }
    }
    line
}

/// Why a file that a cancel left out is not in the drive.
const NOT_SENT_CANCELLED: &str = "Not sent: the upload was cancelled.";

/// The run of `plan` that was cancelled before anything of it went.
fn nothing_sent(plan: &UploadPlan) -> UploadRunVm {
    let mut run = UploadRunVm {
        outcomes: Vec::new(),
        folders: Vec::new(),
        sent: 0,
        waiting: 0,
        unconfirmed: 0,
        refused: 0,
        skipped: 0,
        cancelled: true,
        summary: String::new(),
    };
    for item in &plan.items {
        let (kind, sentence) = match &item.refusal {
            Some(why) => (UploadOutcomeKind::Refused, why.clone()),
            None => (UploadOutcomeKind::Skipped, NOT_SENT_CANCELLED.to_owned()),
        };
        match kind {
            UploadOutcomeKind::Refused => run.refused += 1,
            _ => run.skipped += 1,
        }
        run.outcomes.push(UploadOutcomeVm {
            target: item.target.clone(),
            kind,
            sentence,
            entry_id: None,
        });
    }
    for (rel, state) in &plan.folders {
        if let FolderState::Blocked(why) = state {
            refuse_empty_folder(plan, rel, why, &mut run);
        }
    }
    run.summary = run_summary(&run, false, 0);
    run
}

/// Say in `run` why the folder `rel` is not made, when no file of it says so.
fn refuse_empty_folder(plan: &UploadPlan, rel: &str, why: &str, run: &mut UploadRunVm) {
    let prefix = format!("{rel}/");
    let of_it = |item: &Planned| item.parent == rel || item.parent.starts_with(&prefix);
    if plan.items.iter().any(of_it) {
        return;
    }
    run.refused += 1;
    run.outcomes.push(UploadOutcomeVm {
        target: rel.to_owned(),
        kind: UploadOutcomeKind::Refused,
        sentence: why.to_owned(),
        entry_id: None,
    });
}

// ── rename, delete, new folder, open here ───────────────────────────────

/// What deleting an entry would do, before it is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DeletePlanVm {
    pub question: String,
    /// What happens, and what can be recovered.
    pub detail: String,
    /// The confirming button's label.
    pub confirm: String,
    /// Why it cannot be deleted from here, when it cannot (no button then).
    pub refusal: Option<String>,
}

impl Files {
    /// Rename the entry at `path` of `drive` to `name`, in the same folder
    /// (`files.move`). Answers its new drive-relative path.
    ///
    /// # Errors
    ///
    /// A refusal sentence: a fenced domain, a drive's top folder, a name
    /// the contract refuses, a name already in the folder; or the server's.
    pub fn rename(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
        name: &str,
    ) -> Result<String, OrganiseError> {
        self.guard_left()?;
        writable(writes)?;
        let canonical = self.drive(drive)?;
        if self.awaits_file_list(&canonical.name)? {
            return Err(self.no_file_list(&canonical.name).into());
        }
        let entry = self.resolve_path(&canonical.name, path)?;
        if entry.is_root() {
            return Err(OrganiseError::Refused(
                "A drive's top folder cannot be renamed here.".to_owned(),
            ));
        }
        if keeper_files_api::names::admit_name(name).is_err() {
            return Err(OrganiseError::Refused(format!(
                "“{name}” is not a name a drive allows."
            )));
        }
        let (_, at) = self.path_of(&entry)?;
        if name == entry.name {
            return Ok(at);
        }
        let fold = keeper_files_api::names::fold(name);
        if let Some(other) = self.child_by_fold(&entry.parent_id, &fold)? {
            if other.id != entry.id {
                return Err(OrganiseError::Refused(format!(
                    "“{name}” is already in this folder."
                )));
            }
        }
        if self.awaits_file_list_key(&entry.drive_key)? {
            return Err(self.no_file_list_key(&entry.drive_key).into());
        }
        let to = join(split_path(&at).0, name)?;
        self.change_now(
            &Change::Move {
                target: Target::Entry(entry.id),
                to: Target::Path {
                    drive: canonical.name,
                    path: to.clone(),
                },
            },
            None,
        )?;
        Ok(to)
    }

    /// The live entries of the subtree at `entry`, itself first; walked no
    /// further once it holds more than one change may carry.
    fn subtree(&self, entry: Entry) -> Result<Vec<Entry>, FilesError> {
        let mut out = vec![entry];
        let mut at = 0;
        while at < out.len() && out.len() <= CHANGE_LIMIT {
            if let Some(current) = out.get(at).filter(|current| current.kind == Kind::Dir) {
                let id = current.id.clone();
                out.extend(self.children(&id)?);
            }
            at += 1;
        }
        Ok(out)
    }

    /// What deleting `path` of `drive` would do, in words, before it is done.
    /// `""` is the drive itself, deleted only while it is empty and its
    /// domain open.
    ///
    /// # Errors
    ///
    /// A replica error; the entry no longer there.
    pub fn delete_plan(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
    ) -> Result<DeletePlanVm, OrganiseError> {
        self.guard_left()?;
        let canonical = self.drive(drive)?;
        if self.awaits_file_list(&canonical.name)? {
            return Err(self.no_file_list(&canonical.name).into());
        }
        let entry = self.resolve_path(drive, path)?;
        if entry.is_root() {
            return self.drive_delete_plan(writes, drive, entry);
        }
        let name = entry.name.clone();
        let folder = entry.kind == Kind::Dir;
        let entries = self.subtree(entry)?;
        let over = entries.len() > CHANGE_LIMIT;
        let inside = entries.len().saturating_sub(1);
        let everywhere = format!("from the drive “{drive}” on every device that holds it");
        let (question, detail) = if !folder {
            (
                format!("Delete “{name}”?"),
                format!("It is deleted {everywhere}. {DELETE_KEPT}"),
            )
        } else if inside == 0 {
            (
                format!("Delete the folder “{name}”?"),
                format!("It is deleted {everywhere}. {DELETE_KEPT}"),
            )
        } else {
            let what = if over {
                "everything in it".to_owned()
            } else {
                format!("the {} in it", count_text(inside, "item", "items"))
            };
            (
                format!("Delete the folder “{name}” and everything in it?"),
                format!("It and {what} are deleted {everywhere}. {DELETE_KEPT}"),
            )
        };
        let refusal = if let Err(OrganiseError::Refused(why)) = writable(writes) {
            Some(why)
        } else if over {
            Some(format!(
                "“{name}” holds more than {} items, and one delete takes at most {CHANGE_LIMIT}. \
                 Delete what is inside it in parts first.",
                CHANGE_LIMIT - 1
            ))
        } else {
            None
        };
        Ok(DeletePlanVm {
            question,
            detail,
            confirm: "Delete".to_owned(),
            refusal,
        })
    }

    /// What deleting the drive whose top folder is `root` would do: the
    /// drive leaves Files on every device (`files.delete` of its top folder,
    /// at the replica's revision). Only an empty drive of an open domain is
    /// deleted here, and only while no put from this device waits to be sent
    /// into it; a drive that holds anything is refused before any request,
    /// and whether this person may delete a drive is the server's. A folder
    /// this device binds to the drive is said to stay as it is.
    fn drive_delete_plan(
        &self,
        writes: Option<Writes>,
        drive: &str,
        root: Entry,
    ) -> Result<DeletePlanVm, OrganiseError> {
        if self.awaits_file_list_key(&root.drive_key)? {
            return Err(self.no_file_list_key(&root.drive_key).into());
        }
        let name = root.name.clone();
        let empty = self.children(&root.id)?.is_empty();
        let waiting: Vec<String> = self
            .pending()?
            .into_iter()
            .filter(|pending| pending.drive == drive)
            .map(|pending| pending.place().1.to_owned())
            .collect();
        let refusal = if let Err(OrganiseError::Refused(why)) = writable(writes) {
            Some(why)
        } else if !empty {
            Some(format!(
                "The drive “{name}” is not empty. Only an empty drive is deleted here."
            ))
        } else {
            waiting.first().map(|first| match waiting.len() {
                1 => format!(
                    "“{first}” is still waiting to be sent into the drive “{name}” from this \
                     device. Only an empty drive is deleted here: send or remove it first."
                ),
                n => format!(
                    "“{first}” and {} are still waiting to be sent into the drive “{name}” \
                     from this device. Only an empty drive is deleted here: send or remove \
                     them first.",
                    count_text(n - 1, "more file", "more files")
                ),
            })
        };
        let detail = if !empty {
            format!("The drive “{name}” holds files or folders.")
        } else if !waiting.is_empty() {
            format!("Files from this device are still waiting to be sent into the drive “{name}”.")
        } else {
            let folder = self
                .local_store()
                .drive(drive)?
                .and_then(|row| row.folder)
                .map(|folder| {
                    format!(
                        " Its folder on this device, “{}”, stays on disk untouched with \
                         everything in it, and stops syncing.",
                        folder.display()
                    )
                })
                .unwrap_or_default();
            format!(
                "The drive “{name}” is empty. Deleting it removes it from Files on every \
                 device; the domain's history keeps the delete.{folder}"
            )
        };
        Ok(DeletePlanVm {
            question: format!("Delete the drive “{name}”?"),
            detail,
            confirm: "Delete this drive".to_owned(),
            refusal,
        })
    }

    /// Delete `path` of `drive`, and everything in it when it is a folder,
    /// in one change (`files.delete` for one entry, `files.change` for a
    /// folder with its contents). Planned again here, so what
    /// [`Files::delete_plan`] refuses is refused.
    ///
    /// `""`, an empty drive, is always exactly one `files.delete` of its top
    /// folder and never its subtree: should the replica learn of a child
    /// after the plan, the server's `not_empty` refuses the delete rather
    /// than a change take the child with it. Once the server accepts it, a
    /// folder this device bound to the drive is unbound; its files stay.
    ///
    /// # Errors
    ///
    /// The plan's refusal; the server's.
    pub fn delete_entry(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
    ) -> Result<(), OrganiseError> {
        if let Some(why) = self.delete_plan(writes, drive, path)?.refusal {
            return Err(OrganiseError::Refused(why));
        }
        let entry = self.resolve_path(drive, path)?;
        if self.awaits_file_list_key(&entry.drive_key)? {
            return Err(self.no_file_list_key(&entry.drive_key).into());
        }
        self.refuse_held(&entry)?;
        let root = entry.is_root();
        let entries = if root {
            vec![entry.clone()]
        } else {
            self.subtree(entry.clone())?
        };
        if self.awaits_file_list_key(&entry.drive_key)? {
            return Err(self.no_file_list_key(&entry.drive_key).into());
        }
        if entries.len() == 1 {
            self.change_now(
                &Change::Delete {
                    target: Target::Entry(entry.id),
                },
                None,
            )?;
            // The drive is gone either way: a binding left behind binds a
            // folder to no drive, which write-back skips (`tree` not found).
            if root {
                if let Err(error) = self.local_store().unbind_folder(drive) {
                    tracing::warn!(%error, "files: a deleted drive's folder was not unbound");
                }
            }
            return Ok(());
        }
        let operations: Vec<WireOp> = entries
            .iter()
            .map(|entry| WireOp::Delete {
                id: entry.id.clone(),
                expected_revision: entry.revision.clone(),
                provenance: None,
            })
            .collect();
        self.expect_committed(
            "files.change",
            ulid::Ulid::new().to_string(),
            json!({ "operations": operations }),
        )?;
        Ok(())
    }

    /// Where the folder `name` of `parent` in `drive` goes: the name
    /// admitted by the contract, `parent` a live folder, and whatever
    /// already holds the name there (under the fold). The step the pane's
    /// New folder and `keeper-cli files mkdir` both take.
    fn folder_place(&self, drive: &str, parent: &str, name: &str) -> Result<Place, FilesError> {
        if keeper_files_api::names::admit_name(name).is_err() {
            return Err(FilesError::NameRefused(name.to_owned()));
        }
        let canonical = self.drive(drive)?;
        if self.awaits_file_list(&canonical.name)? {
            return Err(self.no_file_list(&canonical.name));
        }
        let folder = self.resolve_path(drive, parent)?;
        if folder.kind != Kind::Dir {
            return Err(FilesError::NotAFolder(folder.id));
        }
        let fold = keeper_files_api::names::fold(name);
        if let Some(taken) = self.child_by_fold(&folder.id, &fold)? {
            return Ok(Place::Taken(taken));
        }
        let (_, at) = self.path_of(&folder)?;
        let id = ulid::Ulid::new().to_string();
        Ok(Place::Free {
            path: join(&at, name)?,
            op: dir_create(&id, &folder.id, name),
            id,
        })
    }

    /// Make an empty folder `name` in `parent` of `drive` (`files.change`
    /// with one `create` of a `dir`). Answers its drive-relative path.
    ///
    /// # Errors
    ///
    /// A refusal sentence: a fenced domain, a name the contract refuses or
    /// already in the folder, the server not reached (nothing is queued for
    /// a folder); or the server's.
    pub fn make_folder(
        &self,
        writes: Option<Writes>,
        drive: &str,
        parent: &str,
        name: &str,
    ) -> Result<String, OrganiseError> {
        self.guard_left()?;
        writable(writes)?;
        let (path, op) = match self.folder_place(drive, parent, name) {
            Ok(Place::Free { path, op, .. }) => (path, op),
            Ok(Place::Taken(_)) => {
                return Err(OrganiseError::Refused(format!(
                    "“{name}” is already in this folder."
                )))
            }
            Err(FilesError::NameRefused(_)) => {
                return Err(OrganiseError::Refused(format!(
                    "“{name}” is not a name a drive allows."
                )))
            }
            Err(error) => return Err(error.into()),
        };
        match self.send_change(vec![op])? {
            ChangeSent::Accepted => Ok(path),
            ChangeSent::Looking(why) => Err(why.into()),
            ChangeSent::Waiting => Err(OrganiseError::Refused(
                "The server was not reached, so the folder was not made.".to_owned(),
            )),
            ChangeSent::Failed(reason) => Err(OrganiseError::Refused(format!(
                "The server did not make the folder ({reason})."
            ))),
        }
    }

    /// Make one empty folder at the drive-relative `path` of `drive`, as
    /// [`Files::make_folder`] does (`keeper-cli files mkdir`): its parent
    /// must already be a folder. A folder already there of that name (under
    /// the fold) is the answer, made by no request; a file there is
    /// refused. Whether this person may write the drive is the server's, as
    /// for the module's other writes.
    ///
    /// # Errors
    ///
    /// `path` refused by `keeper-paths` or naming the drive itself; a name
    /// the contract refuses; the parent missing or a file; a file holding
    /// the name ([`FilesError::NotAFolder`]); the server not reached or its
    /// refusal.
    pub fn make_folder_at(&self, drive: &str, path: &str) -> Result<FolderMade, FilesError> {
        self.guard_left()?;
        let segments = keeper_paths::plain_segments(path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
        if segments.is_empty() {
            return Err(FilesError::PathRefused(
                "the drive itself is no folder to make".to_owned(),
            ));
        }
        let (parent, name) = split_path(path);
        match self.folder_place(drive, parent, name)? {
            Place::Taken(entry) if entry.kind == Kind::Dir => Ok(FolderMade {
                path: self.path_of(&entry)?.1,
                id: entry.id,
                created: false,
            }),
            Place::Taken(entry) => Err(FilesError::NotAFolder(entry.id)),
            Place::Free { id, path, op } => {
                self.expect_committed(
                    "files.change",
                    ulid::Ulid::new().to_string(),
                    json!({ "operations": [op] }),
                )?;
                Ok(FolderMade {
                    id,
                    path,
                    created: true,
                })
            }
        }
    }

    /// The file at `path` of `drive` in the drive's folder on this device,
    /// fetched there first when it is not: what another application opens,
    /// or the file manager shows. Edits made to it there are sent by
    /// write-back.
    ///
    /// # Errors
    ///
    /// [`NO_FOLDER_SENTENCE`] when the drive has no folder here; the shadow
    /// reason for a fenced domain; a folder; a fetch that failed.
    pub fn bring_here(
        &self,
        writes: Option<Writes>,
        drive: &str,
        path: &str,
    ) -> Result<PathBuf, OrganiseError> {
        self.guard_left()?;
        writable(writes)?;
        let bound = self
            .local_store()
            .drive(drive)?
            .is_some_and(|row| row.folder.is_some());
        if !bound {
            return Err(OrganiseError::Refused(NO_FOLDER_SENTENCE.to_owned()));
        }
        let target = Target::Path {
            drive: drive.to_owned(),
            path: path.to_owned(),
        };
        let done = self.materialize(&target, &mut |_| {})?;
        self.note_use(&target)?;
        Ok(done.file)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use keeper_files_api::refusal::Code;
    use keeper_ports::{ReplicaError, CREDENTIAL_REFUSED};

    use super::{
        free_name, put_said, run_summary, sentence, size_text, source_path, UploadOutcomeKind,
    };
    use crate::{FilesError, PutOutcome};

    #[test]
    fn a_refusal_keeper_has_no_words_for_is_told_in_plain_ones() {
        let code = "hq.v1.author_actor".to_owned();
        let message = code.clone();
        for error in [
            ReplicaError::Rejected {
                code: code.clone(),
                message: message.clone(),
            },
            ReplicaError::Remote {
                code,
                message,
                retryable: false,
            },
        ] {
            assert_eq!(
                sentence(&FilesError::Replica(error)),
                "The server refused this change."
            );
        }
        // What the contract has a refusal for keeps its own sentence.
        let forbidden = FilesError::Refused {
            code: Code::Forbidden,
            detail: None,
        };
        assert_eq!(sentence(&forbidden), "You may not change this drive.");
        // A sign-in the server does not take is no refusal of the change.
        let signed_out = ReplicaError::Remote {
            code: CREDENTIAL_REFUSED.to_owned(),
            message: "sign in again".to_owned(),
            retryable: false,
        };
        assert_eq!(
            sentence(&FilesError::Replica(signed_out)),
            format!("{CREDENTIAL_REFUSED}: sign in again")
        );
    }

    #[test]
    fn a_put_sent_without_its_answer_is_not_counted_as_waiting_for_the_network() {
        let (kind, said, entry_id) = put_said(PutOutcome::Sent, "e1".to_owned(), None);
        assert_eq!(kind, UploadOutcomeKind::Unconfirmed);
        assert_eq!(entry_id, None);
        let run = super::UploadRunVm {
            outcomes: vec![super::UploadOutcomeVm {
                target: "a.txt".to_owned(),
                kind,
                sentence: said,
                entry_id,
            }],
            folders: Vec::new(),
            sent: 0,
            waiting: 0,
            unconfirmed: 1,
            refused: 0,
            skipped: 0,
            cancelled: false,
            summary: String::new(),
        };
        assert_eq!(run_summary(&run, false, 0), "1 sent with no answer yet.");
    }

    #[test]
    fn a_free_name_skips_every_taken_fold_and_keeps_the_extension() {
        let taken: HashSet<String> = ["report.pdf", "report (2).pdf", "REPORT (3).PDF"]
            .iter()
            .map(|name| keeper_files_api::names::fold(name))
            .collect();
        assert_eq!(
            free_name("report.pdf", &taken).as_deref(),
            Some("report (4).pdf")
        );
        assert_eq!(
            free_name("notes", &HashSet::new()).as_deref(),
            Some("notes (2)")
        );
        assert_eq!(
            free_name(".env", &HashSet::new()).as_deref(),
            Some(".env (2)")
        );
        // A page of Keeperbook stays one.
        assert_eq!(
            free_name("North ridge.page.html", &HashSet::new()).as_deref(),
            Some("North ridge (2).page.html")
        );
    }

    #[test]
    fn sizes_read_as_a_person_says_them() {
        assert_eq!(size_text(1), "1 byte");
        assert_eq!(size_text(999), "999 bytes");
        assert_eq!(size_text(1_200_000), "1.2 MB");
        assert_eq!(size_text(999_999), "1.0 MB");
        assert_eq!(size_text(25_000_000_000), "25 GB");
    }

    #[test]
    fn a_phone_pickers_file_uri_is_a_path_and_a_relative_path_is_not() {
        assert_eq!(
            source_path("file:///private/tmp/Inbox/My%20Notes.md"),
            Some(std::path::PathBuf::from("/private/tmp/Inbox/My Notes.md"))
        );
        assert_eq!(source_path("notes/a.md"), None);
    }
}
