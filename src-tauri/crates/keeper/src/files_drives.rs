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
//!
//! In daemon mode (story 0.14.1 S1) the window builds no `Hq` and opens no
//! replica: [`held`] answers keeperd's held drives (`files_held`, kept here
//! by [`follow_held`]), and what a reader asks of a drive's replica is asked
//! of keeperd over the pair ([`Keeperd`], a [`DriveReplica`]). The files
//! themselves are still read and written here, in the drive's folder,
//! through `keeper-paths`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_agent::drive::{DriveFolder, DriveHistory, DriveRevision};
pub(crate) use keeper_files::readers::EntryStatus as DriveEntryStatus;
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
    Ok(files
        .held_drives()?
        .into_iter()
        .map(|row| HeldDrive {
            domain: domain.to_owned(),
            drive: row.drive,
            folder: row.folder,
            roles: row.roles,
            reference: row.reference,
        })
        .collect())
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
pub(crate) fn fetch_absolute<R: DriveReplica + ?Sized>(
    files: &R,
    held: &HeldDrive,
    paths: &[PathBuf],
) -> Result<(), String> {
    let rels = paths
        .iter()
        .map(|path| {
            held.relative(path)
                .ok_or_else(|| format!("{} is not in this drive.", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    files.fetch(&held.drive, &rels)
}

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
    files.fetch_job_target(&held.drive, &rel)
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

/// What this device holds, and how far that can be believed, from one read.
pub(crate) struct HeldNow {
    /// Every held domain's drives with a folder on this device.
    pub drives: Vec<HeldDrive>,
    /// Whether these are all there is. On a phone or a tablet they are not until the agents server
    /// has opened what the device holds, which comes after the window, nor where a domain could not
    /// be read. A computer's answer is taken as it always was.
    pub whole: bool,
    /// Whose they are: the server, and who the person is there. `None` for nobody, and as long as
    /// it is not known.
    pub who: Option<(String, String)>,
    /// The domains this device opens, whether or not they could be read.
    pub domains: BTreeSet<String>,
}

/// Every held domain's drives with a folder on this device; nothing when the
/// agents server is not started.
pub(crate) fn held() -> Vec<HeldDrive> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return daemon::keeperds::drives();
    }
    held_now().drives
}

/// Every linked domain's drives with a folder on this device, matching keeperd's
/// `keeper_daemon::window::drives::held_drives` and [`are_listed`]: a domain that
/// has not been linked in this run is not open yet.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn held_linked() -> Vec<HeldDrive> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return daemon::keeperds::drives();
    }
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
        let listed = crate::files_readonly_ipc::open_linked_cached(&hq, &domain)
            .and_then(|files| held_in(&files, &domain).map_err(|error| error.to_string()));
        match listed {
            Ok(drives) => out.extend(drives),
            Err(error) => {
                tracing::debug!(%domain, %error, "files: linked drives not listed");
            }
        }
    }
    out
}

/// [`HeldNow`] of the process's agents server, or of keeperd's drives.
pub(crate) fn held_now() -> HeldNow {
    let all = |drives| HeldNow {
        drives,
        whole: true,
        who: None,
        domains: BTreeSet::new(),
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return all(daemon::keeperds::drives());
    }
    let mut now = match crate::hq_ipc::service() {
        Some(hq) => held_now_of(&hq),
        None => HeldNow {
            whole: false,
            ..all(Vec::new())
        },
    };
    now.whole |= cfg!(desktop);
    now
}

/// [`HeldNow`] of `hq`. What the server said last stands while it is away: a removed device holds
/// nothing to read, and a domain that was left is not among the domains.
pub(crate) fn held_now_of(hq: &keeper_hq_client::Hq) -> HeldNow {
    use keeper_accounts::DomainsState;
    use keeper_hq_client::vm::{HqHolderVm, HqPhase};

    let (nobody, who, phase) = {
        let status = hq.status();
        let status = status.borrow();
        let (nobody, who) = match &status.holder {
            None | Some(HqHolderVm::Failed) => (false, None),
            Some(HqHolderVm::Nobody) => (true, None),
            Some(HqHolderVm::Person {
                server, actor_id, ..
            }) => (false, Some((server.clone(), actor_id.clone()))),
        };
        (nobody, who, status.phase)
    };
    let view = hq.domains().borrow().clone();
    // A removed device opens nothing, and neither does one with no server: that is known.
    // The status is said a moment before the domains: a paired device (or one waiting on a
    // closed desktop keyring) still has a server to ask even while domains says NotConnected.
    let opens = !matches!(view.state, DomainsState::Removed)
        && (view.state != DomainsState::NotConnected
            || matches!(phase, HqPhase::Paired | HqPhase::KeyringClosed));
    let mut now = HeldNow {
        drives: Vec::new(),
        // Of one paired this moment the server has not said yet which domains there are.
        whole: nobody || (who.is_some() && (!opens || view.read_at_ms.is_some())),
        who,
        domains: view.domains.into_iter().map(|entry| entry.name).collect(),
    };
    for domain in &now.domains {
        let listed = crate::files_readonly_ipc::open_cached(hq, domain)
            .and_then(|files| held_in(&files, domain).map_err(|error| error.to_string()));
        match listed {
            Ok(drives) => now.drives.extend(drives),
            Err(error) => {
                tracing::debug!(%domain, %error, "files: drives not listed");
                now.whole &= nobody || !opens;
            }
        }
    }
    now
}

/// Whether [`held_linked`] names every drive there is here, or some may only not be open yet
/// (`keeper_daemon::window::drives::are_all`): keeper has just started, or the agents server
/// is out of reach. Ask this before the drives.
#[cfg(desktop)]
pub(crate) fn are_listed() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return daemon::keeperds::are_listed();
    }
    crate::hq_ipc::started()
        && crate::hq_ipc::service().is_none_or(|hq| keeper_daemon::window::drives::are_all(&hq))
}

/// `domain` opened with a transfer (a fetch may follow). In daemon mode the
/// window opens no replica: a reader asks [`Keeperd`] instead.
pub(crate) fn open(domain: &str) -> Result<Files, String> {
    let hq =
        crate::hq_ipc::service().ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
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

/// The linked held drive whose id is `id` (`files-<hex>`).
#[cfg(desktop)]
pub(crate) fn linked_by_id(id: &str) -> Option<HeldDrive> {
    held_linked().into_iter().find(|held| held.id() == id)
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
fn domain_names() -> Option<(Arc<keeper_hq_client::Hq>, Vec<String>)> {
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
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if crate::hq_ipc::in_daemon_mode() {
            fetch_absolute(&daemon::Keeperd::of(held), held, &inside)?;
            continue;
        }
        let files = open(&held.domain)?;
        fetch_absolute(&files, held, &inside)?;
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
    let Some((held, rel)) = locate(target) else {
        return Ok(false);
    };
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return daemon::Keeperd::of(&held).call_as("files_fetch_target", &held, &rel);
    }
    let files = open(&held.domain)?;
    fetch_job_target(&files, &held, target).map_err(|error| error.to_string())
}

/// Whether `file` is in its held drive's manifest, asked of the replica and
/// never the disk; `None` when no held drive's folder holds it.
pub(crate) fn in_drive_at(file: &Path) -> Option<bool> {
    let (held, rel) = locate(file)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return daemon::Keeperd::of(&held).in_drive(&held.drive, &rel).ok();
    }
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

/// The chat's file query `query` ([`keeper_core::chat::inline::file_query`])
/// over `held`, from its replica as it is: here, or keeperd's in daemon
/// mode.
pub(crate) fn inline_names(held: &HeldDrive, query: &str) -> Result<(Vec<String>, bool), String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return daemon::inline_names(held, query);
    }
    let hq =
        crate::hq_ipc::service().ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
    let files = crate::files_readonly_ipc::open_cached(&hq, &held.domain)?;
    inline_names_in(&files, held, &|name| {
        keeper_core::chat::inline::walk_finds(query, name)
    })
    .map_err(|error| error.to_string())
}

/// A sessions tree or Files pane entry's mark on a `keeper-files` drive
/// ([`Files::entry_status`]).
#[cfg(test)]
pub(crate) fn entry_status(
    files: &Files,
    held: &HeldDrive,
    subpath: &str,
    is_dir: bool,
) -> DriveEntryStatus {
    files.entry_status(&held.drive, subpath, is_dir)
}

/// A recording file's durability in `held` (`None`: no file there), from
/// the domain's replica as it is: here, or keeperd's in daemon mode.
pub(crate) fn durability_at(
    held: &HeldDrive,
    file: &Path,
) -> Result<Option<PathDurability>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let Some(rel) = held.relative(file) else {
            return Ok(None);
        };
        return daemon::Keeperd::of(held).call_as("files_durability", held, &rel);
    }
    let hq =
        crate::hq_ipc::service().ok_or_else(|| crate::hq_ipc::unavailable_sentence().to_owned())?;
    let files = crate::files_readonly_ipc::open_cached(&hq, &held.domain)?;
    durability_of(&files, held, file).map_err(|error| error.to_string())
}

// ── a drive's replica, here or keeperd's (0.14.1 S1) ─────────────────────

/// What a path reader asks of a drive's replica beyond the disk: "in this
/// drive", a fetch before a job, the Files pane's marks. [`Files`] answers
/// it here (embedded mode); [`Keeperd`] asks keeperd's replica over the
/// pair (daemon mode).
pub(crate) trait DriveReplica {
    /// Whether `path` of `drive` is a live entry of the manifest.
    fn in_drive(&self, drive: &str, path: &str) -> Result<bool, String>;
    /// `paths` of `drive` fetched first when they are not here.
    fn fetch(&self, drive: &str, paths: &[String]) -> Result<(), String>;
    /// Each of `entries` (drive-relative path, is a folder)'s mark, or why
    /// the drive could not mark them.
    fn entry_statuses(
        &self,
        drive: &str,
        entries: &[(String, bool)],
    ) -> Result<Vec<DriveEntryStatus>, String>;
}

impl DriveReplica for Files {
    fn in_drive(&self, drive: &str, path: &str) -> Result<bool, String> {
        Files::in_drive(self, drive, path).map_err(|error| error.to_string())
    }
    fn fetch(&self, drive: &str, paths: &[String]) -> Result<(), String> {
        self.fetch_for_job(drive, paths)
            .map(drop)
            .map_err(|error| error.to_string())
    }
    fn entry_statuses(
        &self,
        drive: &str,
        entries: &[(String, bool)],
    ) -> Result<Vec<DriveEntryStatus>, String> {
        Ok(entries
            .iter()
            .map(|(path, is_dir)| self.entry_status(drive, path, *is_dir))
            .collect())
    }
}

impl<T: DriveReplica + ?Sized> DriveReplica for Box<T> {
    fn in_drive(&self, drive: &str, path: &str) -> Result<bool, String> {
        (**self).in_drive(drive, path)
    }
    fn fetch(&self, drive: &str, paths: &[String]) -> Result<(), String> {
        (**self).fetch(drive, paths)
    }
    fn entry_statuses(
        &self,
        drive: &str,
        entries: &[(String, bool)],
    ) -> Result<Vec<DriveEntryStatus>, String> {
        (**self).entry_statuses(drive, entries)
    }
}

/// `held`'s replica for a path reader: its domain opened here with a
/// transfer, or keeperd's in daemon mode (the window opens none).
pub(crate) fn replica(held: &HeldDrive) -> Result<Box<dyn DriveReplica>, String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return Ok(Box::new(daemon::Keeperd::of(held)));
    }
    open(&held.domain).map(|files| Box::new(files) as Box<dyn DriveReplica>)
}

impl<T: DriveReplica + ?Sized> DriveReplica for &T {
    fn in_drive(&self, drive: &str, path: &str) -> Result<bool, String> {
        (**self).in_drive(drive, path)
    }
    fn fetch(&self, drive: &str, paths: &[String]) -> Result<(), String> {
        (**self).fetch(drive, paths)
    }
    fn entry_statuses(
        &self,
        drive: &str,
        entries: &[(String, bool)],
    ) -> Result<Vec<DriveEntryStatus>, String> {
        (**self).entry_statuses(drive, entries)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "files_drives_daemon.rs"]
pub(crate) mod daemon;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "files_drives_daemon_tests.rs"]
pub(crate) mod daemon_tests;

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
