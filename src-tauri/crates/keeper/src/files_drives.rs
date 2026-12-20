//! `keeper-files` drives as keeper's path readers see them (story 119.4).
//!
//! The notes vault, the sessions board, recording, transcription, the media
//! block, `keeper-file://`, the chat's file query and export each read a
//! drive through a real path. For a drive kept by `keeper-files` the path is
//! in the drive's folder on this device; what a reader needs beyond the disk
//! (a fetch before a job, "in this drive" asked of the manifest, a segment's
//! durability, a file's revisions) is asked of the drive here, by the
//! drive-relative path the absolute one has under its folder.
//!
//! Every function taking a [`Files`] is the decision; the functions without
//! one only find the held domains and open them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_agent::drive::{DriveFolder, DriveHistory, DriveRevision};
use keeper_files::readers::{drive_path, PathDurability};
use keeper_files::{Files, FilesError};
use keeper_files_api::roles::{DeviceDrive, DeviceUse, DriveRoles, FilesRef, SESSIONS};

/// A drive of a held domain with a folder on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldDrive {
    /// The domain.
    pub domain: String,
    /// The drive's name.
    pub drive: String,
    /// Its folder here, canonical when it can be.
    pub folder: PathBuf,
    /// Its roles (`notes`, `sessions`, …), possibly none.
    pub roles: DriveRoles,
    /// The reference a setting carries for it.
    pub reference: FilesRef,
}

impl HeldDrive {
    /// The id keeper keys it by beside sync profile ids: `files-<hex>`.
    pub fn id(&self) -> String {
        self.reference.drive_id()
    }

    /// The drive-relative path of `file`, when it is inside this drive's
    /// folder.
    pub fn relative(&self, file: &Path) -> Option<String> {
        drive_path(&self.folder, file).or_else(|| {
            let canonical = canonical_or_parent(file)?;
            drive_path(&self.folder, &canonical)
        })
    }
}

/// `file` canonical, or its deepest existing ancestor canonical with the
/// rest joined back (a file that is not here has nothing at its path).
fn canonical_or_parent(file: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = file.canonicalize() {
        return Some(canonical);
    }
    let mut rest = Vec::new();
    let mut at = file;
    loop {
        rest.push(at.file_name()?.to_owned());
        at = at.parent()?;
        if let Ok(canonical) = at.canonicalize() {
            let mut out = canonical;
            for name in rest.iter().rev() {
                out.push(name);
            }
            return Some(out);
        }
    }
}

/// The drives of `files`' domain that have a folder on this device.
pub(crate) fn held_in(files: &Files, domain: &str) -> Result<Vec<HeldDrive>, FilesError> {
    let mut out = Vec::new();
    for row in files.local_store().drives()? {
        let Some(folder) = row.folder else {
            continue;
        };
        let folder = folder.canonicalize().unwrap_or(folder);
        out.push(HeldDrive {
            domain: domain.to_owned(),
            roles: files.roles(&row.drive)?,
            reference: files.reference(&row.drive),
            drive: row.drive,
            folder,
        });
    }
    Ok(out)
}

/// The drive among `drives` whose folder holds `file`, with the path it
/// has there.
pub(crate) fn locate_in<'d>(
    drives: &'d [HeldDrive],
    file: &Path,
) -> Option<(&'d HeldDrive, String)> {
    drives
        .iter()
        .find_map(|held| held.relative(file).map(|rel| (held, rel)))
}

/// The files of `drive` at the absolute `paths`, fetched first when they are
/// not here (D-2's explicit verb: a play, an open, a transcription, an
/// export). A path outside the drive's folder is refused.
pub(crate) fn fetch_absolute(
    files: &Files,
    held: &HeldDrive,
    paths: &[PathBuf],
) -> Result<Vec<PathBuf>, FilesError> {
    let rels = paths
        .iter()
        .map(|path| {
            held.relative(path).ok_or_else(|| {
                FilesError::NotFound(format!("{} is not in this drive.", path.display()))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    files.fetch_for_job(&held.drive, &rels)
}

/// The bound on the files a job folder (a recording session) fetches.
pub(crate) const JOB_WALK_MAX: usize = 10_000;

/// What a job on `target` reads, fetched first when it is not here: the
/// file, or every file under the folder (a recording session's segments,
/// its manifest and transcripts). `Ok(false)` when the manifest holds
/// nothing at `target`.
pub(crate) fn fetch_job_target(
    files: &Files,
    held: &HeldDrive,
    target: &Path,
) -> Result<bool, FilesError> {
    let Some(rel) = held.relative(target) else {
        return Ok(false);
    };
    let entry = match files.resolve_path(&held.drive, &rel) {
        Ok(entry) => entry,
        Err(FilesError::NotFound(_) | FilesError::NotAFolder(_)) => return Ok(false),
        Err(other) => return Err(other),
    };
    let paths = if entry.kind == keeper_files_api::rows::Kind::Dir {
        files
            .find_names(
                &held.drive,
                &rel,
                JOB_WALK_MAX,
                JOB_WALK_MAX,
                &|_| true,
                &|_| true,
            )?
            .paths
    } else {
        vec![rel]
    };
    files.fetch_for_job(&held.drive, &paths)?;
    Ok(true)
}

/// A file's durability when it is in a held drive (`None`: no file there).
pub(crate) fn durability_of(
    files: &Files,
    held: &HeldDrive,
    file: &Path,
) -> Result<Option<PathDurability>, FilesError> {
    let Some(rel) = held.relative(file) else {
        return Ok(None);
    };
    files.path_durability(&held.drive, &rel)
}

/// A `keeper-files` drive's history: the manifest's revisions (116.3).
pub(crate) struct FilesHistory {
    drive: String,
    open: Arc<dyn Fn() -> Result<Files, String> + Send + Sync>,
}

impl FilesHistory {
    /// The history of `drive`, read from the domain `open` opens.
    pub fn new(drive: &str, open: Arc<dyn Fn() -> Result<Files, String> + Send + Sync>) -> Self {
        Self {
            drive: drive.to_owned(),
            open,
        }
    }
}

impl DriveHistory for FilesHistory {
    fn log(&self, in_drive: &str, depth: usize) -> Result<Vec<DriveRevision>, String> {
        files_history_log(&(self.open)()?, &self.drive, in_drive, depth)
    }

    fn bytes(&self, in_drive: &str, revision: &DriveRevision) -> Result<Option<Vec<u8>>, String> {
        files_history_bytes(&(self.open)()?, &self.drive, in_drive, revision)
    }
}

/// `in_drive`'s revisions that gave it bytes, newest first, dated by the
/// manifest's revision time.
pub(crate) fn files_history_log(
    files: &Files,
    drive: &str,
    in_drive: &str,
    depth: usize,
) -> Result<Vec<DriveRevision>, String> {
    let revisions = files
        .revisions(drive, in_drive, depth)
        .map_err(|error| error.to_string())?;
    Ok(revisions
        .into_iter()
        .filter(|revision| revision.content_id.is_some())
        .map(|revision| DriveRevision {
            id: revision.event_id,
            at_ms: revision.at_ms,
        })
        .collect())
}

/// What `in_drive` held at `revision`; `None` when no revision of it is that.
pub(crate) fn files_history_bytes(
    files: &Files,
    drive: &str,
    in_drive: &str,
    revision: &DriveRevision,
) -> Result<Option<Vec<u8>>, String> {
    let revisions = files
        .revisions(drive, in_drive, usize::MAX)
        .map_err(|error| error.to_string())?;
    let Some(found) = revisions.iter().find(|r| r.event_id == revision.id) else {
        return Ok(None);
    };
    files
        .revision_bytes(found)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// The drive as the sessions runtime and promotion see it, dated by the
/// manifest's revisions.
pub(crate) fn drive_folder(
    held: &HeldDrive,
    open: Arc<dyn Fn() -> Result<Files, String> + Send + Sync>,
) -> DriveFolder {
    DriveFolder {
        id: held.id(),
        name: held.drive.clone(),
        root: held.folder.clone(),
        sessions: held.roles.get(SESSIONS).map(str::to_owned),
        agents: None,
        history: Arc::new(FilesHistory::new(&held.drive, open)),
    }
}

// ── the shell's held domains ───────────────────────────────────────────

/// Every held domain's drives with a folder on this device; nothing when the
/// agents server is not started.
pub(crate) fn held() -> Vec<HeldDrive> {
    let Some(hq) = crate::hq_ipc::service() else {
        return Vec::new();
    };
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let mut out = Vec::new();
    for domain in names {
        let listed = crate::files_readonly_ipc::open_cached(&hq, &domain)
            .and_then(|files| held_in(&files, &domain).map_err(|error| error.to_string()));
        match listed {
            Ok(drives) => out.extend(drives),
            Err(error) => tracing::debug!(%domain, %error, "files: drives not listed"),
        }
    }
    out
}

/// `domain` opened with a transfer (a fetch may follow).
pub(crate) fn open(domain: &str) -> Result<Files, String> {
    let hq = crate::hq_ipc::service()
        .ok_or_else(|| "the agents server is not started yet".to_owned())?;
    crate::files_readonly_ipc::open(&hq, domain, true)
}

/// An opener for `domain`, for a value that reads later.
pub(crate) fn opener(domain: &str) -> Arc<dyn Fn() -> Result<Files, String> + Send + Sync> {
    let domain = domain.to_owned();
    Arc::new(move || open(&domain))
}

/// The held drive whose id is `id` (`files-<hex>`).
pub(crate) fn by_id(id: &str) -> Option<HeldDrive> {
    held().into_iter().find(|held| held.id() == id)
}

/// Resolve `root_id` to a [`DriveFolder`] for the sessions runtime.
pub(crate) fn sessions_drive(root_id: &str) -> Result<DriveFolder, keeper_core::vm::IpcError> {
    let held = by_id(root_id).ok_or_else(|| {
        crate::files_entry_ipc::open_failure(format!("This device holds no drive {root_id}."))
    })?;
    Ok(drive_folder(&held, opener(&held.domain)))
}

// ── roles and references in settings and the device file (AC12) ───────

/// What this device does with a drive's recordings and voices, for its
/// default pins: a Mac records (`keeper-rec`) and transcribes (FluidAudio);
/// any other device does neither, so its pins take each session's manifest
/// and transcript only.
pub(crate) fn this_device_use() -> DeviceUse {
    DeviceUse {
        records: cfg!(target_os = "macos"),
        transcribes: cfg!(target_os = "macos"),
    }
}

/// Every held domain's names; `None` when the agents server is not started,
/// `Some(empty)` when it holds no domain.
fn domain_names() -> Option<(Arc<keeper_core::hq::Hq>, Vec<String>)> {
    let hq = crate::hq_ipc::service()?;
    let names = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    Some((hq, names))
}

/// The drives `files`' domain lists, as the references settings carry.
pub(crate) fn references_in(files: &Files) -> Result<Vec<FilesRef>, FilesError> {
    Ok(files
        .drives()?
        .into_iter()
        .map(|drive| files.reference(&drive.name))
        .collect())
}

/// The `keeper-files` drives this device holds, for the settings catalog;
/// `None` when they cannot be read, so no `files:` reference is translated
/// either way (a missing list is never mistaken for drives removed).
pub(crate) fn held_references() -> Option<Vec<FilesRef>> {
    let (hq, names) = domain_names()?;
    let mut out = Vec::new();
    for domain in names {
        let files = crate::files_readonly_ipc::open_cached(&hq, &domain).ok()?;
        out.extend(references_in(&files).ok()?);
    }
    Some(out)
}

/// This device's `keeper-files` drives with roles, for its device file:
/// reference and roles, never folder or pins. Empty when the agents server
/// holds no domain or is not started; `None` when a held domain cannot be
/// read, so the file is not rewritten without them.
pub(crate) fn device_drives() -> Option<Vec<DeviceDrive>> {
    let Some((hq, names)) = domain_names() else {
        return Some(Vec::new());
    };
    let mut out = Vec::new();
    for domain in names {
        let files = crate::files_readonly_ipc::open_cached(&hq, &domain).ok()?;
        out.extend(files.device_drives().ok()?);
    }
    Some(out)
}

/// Give each of `entries` back its roles and default pins where this device
/// holds its drive (`open` answers a held domain, `None` for one not linked
/// here); the drive's folder is left for the person to choose (the Files
/// pane asks for it). Answers the entries still waiting for their drive and
/// how many came back. An entry that is no reference is dropped.
pub(crate) fn restore_device_drives_with(
    entries: Vec<DeviceDrive>,
    open: &dyn Fn(&str) -> Option<Arc<Files>>,
    device: DeviceUse,
) -> (Vec<DeviceDrive>, usize) {
    let mut waiting: Vec<DeviceDrive> = Vec::new();
    let mut restored = 0;
    for entry in entries {
        if waiting.iter().any(|w| w.drive == entry.drive) {
            continue;
        }
        let Some(reference) = FilesRef::parse(&entry.drive) else {
            tracing::warn!(drive = %entry.drive, "files: a device-file drive is no reference");
            continue;
        };
        let Some(files) = open(&reference.domain) else {
            waiting.push(entry);
            continue;
        };
        let done = files.holds(&reference).and_then(|held| {
            if !held {
                return Ok(false);
            }
            let restored = files.restore_device_drive(&entry, device)?;
            for refused in &restored.refused {
                // The drive's other roles came back; this one is left out.
                tracing::warn!(drive = %entry.drive, %refused, "files: a device-file role is refused");
            }
            Ok(true)
        });
        match done {
            Ok(true) => restored += 1,
            Ok(false) => waiting.push(entry),
            Err(error) => {
                tracing::warn!(drive = %entry.drive, %error, "files: drive roles not restored; it waits");
                waiting.push(entry);
            }
        }
    }
    (waiting, restored)
}

/// [`restore_device_drives_with`] over this device's held domains.
pub(crate) fn restore_device_drives(entries: Vec<DeviceDrive>) -> (Vec<DeviceDrive>, usize) {
    if entries.is_empty() {
        return (entries, 0);
    }
    let hq = crate::hq_ipc::service();
    let open = |domain: &str| {
        let hq = hq.as_ref()?;
        hq.domain_link(domain)?;
        crate::files_readonly_ipc::open_cached(hq, domain)
            .ok()
            .map(Arc::new)
    };
    restore_device_drives_with(entries, &open, this_device_use())
}

/// Fetch every one of `paths` that lies in a held drive and is not here;
/// paths outside every drive are left alone. The sentence when a fetch
/// fails.
pub(crate) fn fetch_paths(paths: &[PathBuf]) -> Result<(), String> {
    let drives = held();
    if drives.is_empty() {
        return Ok(());
    }
    for held in &drives {
        let inside: Vec<PathBuf> = paths
            .iter()
            .filter(|path| held.relative(path).is_some())
            .cloned()
            .collect();
        if inside.is_empty() {
            continue;
        }
        let files = open(&held.domain)?;
        fetch_absolute(&files, held, &inside).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The held drive holding `file`, with the path it has there.
pub(crate) fn locate(file: &Path) -> Option<(HeldDrive, String)> {
    let drives = held();
    locate_in(&drives, file).map(|(held, rel)| (held.clone(), rel))
}

/// A job's target fetched first when it lies in a held drive
/// ([`fetch_job_target`]); `Ok(false)` outside every drive or when the
/// manifest holds nothing there.
pub(crate) fn fetch_target(target: &Path) -> Result<bool, String> {
    let Some((held, _)) = locate(target) else {
        return Ok(false);
    };
    let files = open(&held.domain)?;
    fetch_job_target(&files, &held, target).map_err(|error| error.to_string())
}

/// Whether `file` is in its held drive's manifest, asked of the replica and
/// never the disk; `None` when no held drive's folder holds it.
pub(crate) fn in_drive_at(file: &Path) -> Option<bool> {
    let (held, rel) = locate(file)?;
    let hq = crate::hq_ipc::service()?;
    let files = crate::files_readonly_ipc::open_cached(&hq, &held.domain).ok()?;
    files.in_drive(&held.drive, &rel).ok()
}

/// The chat's file query over a drive (119.4): names from the manifest's
/// rows, pinned here or not, with no fetch and no disk walk, inside the
/// walk's bounds and folder rule. `(paths, capped)`.
pub(crate) fn inline_names_in(
    files: &Files,
    held: &HeldDrive,
    matches: &dyn Fn(&str) -> bool,
) -> Result<(Vec<String>, bool), FilesError> {
    use keeper_core::chat::inline;
    let found = files.find_names(
        &held.drive,
        "",
        inline::INLINE_WALK_ENTRIES,
        inline::INLINE_WALK_KEEP,
        &inline::walk_enters,
        matches,
    )?;
    Ok((found.paths, found.walk_capped))
}

/// [`inline_names_in`] on the held domain, from its replica as it is.
pub(crate) fn inline_names(
    held: &HeldDrive,
    matches: &dyn Fn(&str) -> bool,
) -> Result<(Vec<String>, bool), String> {
    let hq = crate::hq_ipc::service()
        .ok_or_else(|| "the agents server is not started yet".to_owned())?;
    let files = crate::files_readonly_ipc::open_cached(&hq, &held.domain)?;
    inline_names_in(&files, held, matches).map_err(|error| error.to_string())
}

/// A sessions tree or Files pane entry's durability status on a `keeper-files` drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriveEntryStatus {
    /// A folder, or a file delivered with its content.
    Synced,
    /// A file whose change waits in the outbox or exists only on this device.
    Waiting,
    /// A path the drive holds that this device has not fetched.
    Virtual,
    /// A path whose status the drive could not answer.
    Unknown,
}

/// A sessions tree or Files pane entry's mark on a `keeper-files` drive:
/// a folder is synced; a file delivered with its content is synced; one whose
/// change waits in the outbox, or that is only here, is waiting; a path the
/// drive holds but this device does not is virtual; one the drive cannot answer
/// is unknown.
pub(crate) fn entry_status(
    files: &Files,
    held: &HeldDrive,
    subpath: &str,
    is_dir: bool,
) -> DriveEntryStatus {
    if is_dir {
        return DriveEntryStatus::Synced;
    }
    match files.path_durability(&held.drive, subpath) {
        Ok(Some(PathDurability::Pushed)) => DriveEntryStatus::Synced,
        Ok(Some(PathDurability::Committed | PathDurability::Local)) => DriveEntryStatus::Waiting,
        Ok(None) => match files.in_drive(&held.drive, subpath) {
            Ok(true) => DriveEntryStatus::Virtual,
            Ok(false) => DriveEntryStatus::Waiting,
            Err(_) => DriveEntryStatus::Unknown,
        },
        Err(_) => DriveEntryStatus::Unknown,
    }
}

#[cfg(test)]
#[path = "files_drives_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "files_drives_notes_tests.rs"]
mod notes_tests;

#[cfg(test)]
#[path = "files_drives_sessions_tests.rs"]
mod sessions_tests;

#[cfg(test)]
#[path = "files_drives_recordings_tests.rs"]
mod recordings_tests;

#[cfg(test)]
#[path = "files_drives_inline_tests.rs"]
mod inline_tests;
