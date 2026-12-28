//! What keeper's path readers ask of a drive folder (story 119.4): the
//! notes vault, the sessions board, recording, transcription, the media
//! block, `keeper-file://`, the chat's file query and export each read a
//! drive through a real path; this is the part of them that needs the
//! manifest, the pins or a fetch.
//!
//! - roles and references: a drive's [`DriveRoles`] in its entry, the
//!   device file's [`DeviceDrive`]s, the default pins (FR-E119-9), a
//!   reinstall's restore;
//! - [`Files::path_durability`]: a recording segment's `local`, `committed`
//!   (its change is in the outbox), `pushed` (delivered with its content);
//! - [`Files::fetch_for_job`]: the explicit fetch a transcription, a play,
//!   an open or an export asks for (D-2) — a read never hydrates;
//! - [`Files::in_drive`]: "in this drive" asked of the manifest, never the
//!   disk;
//! - [`Files::find_names`]: the chat's file query over manifest rows, with
//!   no fetch and no disk walk;
//! - [`Files::revisions`], [`Files::revision_bytes`]: a note's history from
//!   116.3's manifest history, its bytes by content id;
//! - [`Files::held_bytes`]: a file's bytes as they lie on this device, for
//!   its own search index;
//! - [`Files::vault_reason`]: why a vault shows no notes;
//! - [`subscribe_tap`]: the paths keeper-files itself changed in a folder
//!   (a fetch, a move or a delete that followed another device);
//! - [`Files::subscribe_arrivals`]: the files whose bytes came to this device.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use keeper_files_api::history::{HistoryFilter, HistoryParams, LIMIT_MAX};
use keeper_files_api::local::{FileState, PinSource};
use keeper_files_api::roles::{
    default_pin_rules, DeviceDrive, DeviceUse, DriveRoles, FilesRef, RoleRefused,
    VAULT_NOT_PINNED_SENTENCE,
};
use keeper_files_api::rows::{Event, Kind, Lifecycle, Op, Operation, OriginClass};
use keeper_ports::transfer::DownloadReference;
use keeper_ports::Unit;
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::queue::PendingOp;
use crate::tree::is_for_logs;
use crate::{DomainRef, Files, FilesError, Target};

/// A path keeper-files changed in a drive's folder on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tapped {
    /// The server's origin as [`Files::at`] names it.
    pub server: String,
    /// The domain.
    pub domain: String,
    /// The drive.
    pub drive: String,
    /// The drive-relative path; look at it again (it arrived, moved or left).
    pub path: String,
}

static TAP: LazyLock<Mutex<Vec<Sender<Tapped>>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// Every path keeper-files changes in a drive folder from now on, in this
/// process, whichever [`Files`] changed it. A reader that is dropped is
/// forgotten at the next change.
pub fn subscribe_tap() -> Receiver<Tapped> {
    let (tx, rx) = channel();
    TAP.lock().unwrap_or_else(PoisonError::into_inner).push(tx);
    rx
}

/// The files of one domain whose bytes come to this device, by their entries:
/// one whose bytes are now in a drive's folder as this device's ledger has it,
/// or in the cache. For what keeps something of every file of a drive, most of
/// which are not here, and cannot ask again and again of each.
///
/// It tells what this process brings, whichever [`Files`] did, and may tell of
/// a file more than once.
#[derive(Debug)]
pub struct Arrivals(UnboundedReceiver<String>);

/// Who is told, by server and domain.
type Told = (String, String, UnboundedSender<String>);
static ARRIVALS: Mutex<Vec<Told>> = Mutex::new(Vec::new());

fn arrivals() -> MutexGuard<'static, Vec<Told>> {
    ARRIVALS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Arrivals {
    /// Those that came since the last call; pending when none did.
    pub fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Vec<String>> {
        let mut entries = Vec::new();
        while let Poll::Ready(Some(entry)) = self.0.poll_recv(cx) {
            entries.push(entry);
        }
        match entries.is_empty() {
            true => Poll::Pending,
            false => Poll::Ready(entries),
        }
    }
}

/// The bytes of `entry` are on this device now.
pub(crate) fn arrived(server: &str, domain: &str, entry: &str) {
    arrivals().retain(|(at, of, told)| {
        let theirs = at == server && of == domain;
        !told.is_closed() && (!theirs || told.send(entry.to_owned()).is_ok())
    });
}

impl Files {
    /// What comes to this device of this domain from now on.
    #[must_use]
    pub fn subscribe_arrivals(&self) -> Arrivals {
        let (told, comes) = unbounded_channel();
        let DomainRef { server, domain } = self.at().clone();
        arrivals().push((server, domain, told));
        Arrivals(comes)
    }

    /// Publish `path` of `drive` to the tap's readers.
    pub(crate) fn tap(&self, drive: &str, path: &str) {
        let tapped = Tapped {
            server: self.at().server.clone(),
            domain: self.at().domain.clone(),
            drive: drive.to_owned(),
            path: path.to_owned(),
        };
        TAP.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|tx| tx.send(tapped.clone()).is_ok());
    }

    /// The reference a setting carries for `drive` of this domain.
    #[must_use]
    pub fn reference(&self, drive: &str) -> FilesRef {
        FilesRef::new(&self.at().server, &self.at().domain, drive)
    }

    /// The id keeper's path readers know `drive` by (a note's embeds, `keeper-file://<id>/…`), or
    /// `None` while the drive has no folder on this device: then nothing resolves a path in it.
    pub fn folder_id(&self, drive: &str) -> Result<Option<String>, FilesError> {
        let bound = self
            .local_store()
            .drive(drive)?
            .is_some_and(|row| row.folder.is_some());
        Ok(bound.then(|| self.reference(drive).drive_id()))
    }

    /// Whether this device holds the drive `reference` names: same server
    /// and domain, and the domain's head lists the drive. A setting naming a
    /// drive this device does not hold stays unapplied until it does.
    pub fn holds(&self, reference: &FilesRef) -> Result<bool, FilesError> {
        if reference.server != keeper_files_api::roles::normalize_origin(&self.at().server)
            || reference.domain != self.at().domain
        {
            return Ok(false);
        }
        Ok(self.drives()?.iter().any(|d| d.name == reference.drive))
    }

    /// Store `drive`'s roles in its entry on this device, each admitted by
    /// [`DriveRoles::check`]: a folder outside the drive or overlapping
    /// another role's is refused ([`FilesError::PathRefused`]) and nothing
    /// is stored.
    pub fn set_roles(&self, drive: &str, roles: &DriveRoles) -> Result<(), FilesError> {
        self.guard_left()?;
        roles
            .check()
            .map_err(|refused| FilesError::PathRefused(refused.to_string()))?;
        let before = self.local.roles(drive)?;
        // Before the roles: what stays on this device stays, whatever follows.
        self.keep_former_zone(drive, &before, roles)?;
        // Each folder named anew means what is there now, and not what was
        // there once (`Files::follow_places`).
        let chosen: Vec<String> = roles
            .0
            .values()
            .filter(|folder| !before.0.values().any(|was| was == *folder))
            .cloned()
            .collect();
        self.local.set_roles_anew(drive, roles, &chosen)
    }

    /// [`Files::set_roles`], then the pins: the defaults when the drive has
    /// none ([`Files::start_default_pins`]), else the default rules of each
    /// role added or moved by this change, beside the person's own (a rule a
    /// person removed for a role that did not change stays removed).
    pub fn set_roles_pinned(
        &self,
        drive: &str,
        roles: &DriveRoles,
        device: DeviceUse,
    ) -> Result<(), FilesError> {
        let before = self.local.roles(drive)?;
        self.set_roles(drive, roles)?;
        if self.start_default_pins(drive, device)? {
            return Ok(());
        }
        let changed = DriveRoles(
            roles
                .0
                .iter()
                .filter(|(role, folder)| before.get(role) != Some(folder.as_str()))
                .map(|(role, folder)| (role.clone(), folder.clone()))
                .collect(),
        );
        if changed.is_empty() {
            return Ok(());
        }
        let base = default_pin_rules(&DriveRoles::default(), device);
        let mut rules = self.local.pin_rules(drive)?;
        let before_len = rules.len();
        for rule in default_pin_rules(&changed, device) {
            if !base.contains(&rule) && !rules.contains(&rule) {
                rules.push(rule);
            }
        }
        if rules.len() != before_len {
            self.set_pin_rules(drive, &rules)?;
        }
        Ok(())
    }

    /// `drive`'s roles on this device.
    pub fn roles(&self, drive: &str) -> Result<DriveRoles, FilesError> {
        self.local.roles(drive)
    }

    /// Start `drive`'s pins from the defaults (FR-E119-9) when the drive
    /// has no pin and no pin rule yet; whether it did. A person's own pins
    /// are never replaced.
    pub fn start_default_pins(&self, drive: &str, device: DeviceUse) -> Result<bool, FilesError> {
        self.guard_left()?;
        if !self.local.pins(drive)?.is_empty() || !self.local.pin_rules(drive)?.is_empty() {
            return Ok(false);
        }
        let rules = default_pin_rules(&self.local.roles(drive)?, device);
        self.set_pin_rules(drive, &rules)?;
        Ok(true)
    }

    /// What the device's own file carries for this domain: each drive with
    /// roles, by reference, never its folder path or pins.
    pub fn device_drives(&self) -> Result<Vec<DeviceDrive>, FilesError> {
        let mut out = Vec::new();
        for row in self.local.drives()? {
            let roles = self.local.roles(&row.drive)?;
            if roles.is_empty() {
                continue;
            }
            out.push(DeviceDrive {
                drive: self.reference(&row.drive).to_string(),
                roles,
            });
        }
        Ok(out)
    }

    /// A drive the device file carries, restored on a fresh replica (a
    /// reinstall): its roles come back and its pins start from the
    /// defaults. A role the file carries that [`DriveRoles::admitted`]
    /// refuses (a folder outside the drive, one overlapping another role's)
    /// is left out and named in [`Restored::refused`]; the drive's other
    /// roles come back. A drive of another domain or one this device does
    /// not hold is left alone ([`Restored::default`]).
    pub fn restore_device_drive(
        &self,
        entry: &DeviceDrive,
        device: DeviceUse,
    ) -> Result<Restored, FilesError> {
        let Some(reference) = FilesRef::parse(&entry.drive) else {
            return Ok(Restored::default());
        };
        if !self.holds(&reference)? {
            return Ok(Restored::default());
        }
        let (roles, refused) = entry.roles.admitted();
        self.set_roles(&reference.drive, &roles)?;
        self.start_default_pins(&reference.drive, device)?;
        let needs_folder = self
            .local
            .drive(&reference.drive)?
            .and_then(|row| row.folder)
            .is_none();
        Ok(Restored {
            needs_folder,
            refused,
        })
    }

    /// Whether this device keeps a file at `path` of `drive`, written there
    /// yet or not: a pin rule selects its path, or it or a folder above it is
    /// pinned. The size floor pins small files alone and does not count. A
    /// path that is not plain is refused, not matched.
    pub fn keeps_path(&self, drive: &str, path: &str) -> Result<bool, FilesError> {
        keeper_paths::plain_segments(path)
            .map_err(|refusal| FilesError::PathRefused(format!("{refusal:?}")))?;
        if self.rule_pin_of(drive, path, None)? != PinSource::None {
            return Ok(true);
        }
        let mut at = path;
        loop {
            match self.resolve_path(drive, at) {
                // What is above it is asked by `pinned_by`.
                Ok(entry) => return Ok(self.pinned_by(drive, &entry, at)? != PinSource::None),
                Err(FilesError::NotFound(_) | FilesError::NotAFolder(_)) => {}
                Err(other) => return Err(other),
            }
            match at.rsplit_once('/') {
                Some((above, _)) => at = above,
                None => return Ok(false),
            }
        }
    }

    /// Whether `drive`'s folder on this device is the one it is bound to, now:
    /// a folder whose volume is not mounted, or that another took the place
    /// of, is not, and nothing written there would reach the drive.
    pub fn folder_is_here(&self, drive: &str) -> Result<bool, FilesError> {
        match self.local.folder_binding(drive)?.folder {
            Some(folder) => Ok(self.generation_of(drive, &folder)?.is_some()),
            None => Ok(false),
        }
    }

    /// Whether `path` of `drive` is a live file or folder of the manifest,
    /// asked of the replica and never of the disk: a file not pinned here
    /// is still in the drive.
    pub fn in_drive(&self, drive: &str, path: &str) -> Result<bool, FilesError> {
        match self.resolve_path(drive, path) {
            Ok(entry) => Ok(entry.lifecycle == Lifecycle::Live),
            Err(FilesError::NotFound(_) | FilesError::NotAFolder(_)) => Ok(false),
            Err(other) => Err(other),
        }
    }

    /// How many of the domain's drives have their rows here, and whether none is still to come: on a
    /// device that was paired a moment ago the names of the drives come first, and their files after.
    /// What the server withdrew is not waited for ([`Files::drives_pending`]). Answers from the file.
    pub fn drives_arrived(&self) -> Result<(usize, bool), FilesError> {
        let domain = &self.at().domain;
        let replica = &self.source.replica;
        let heads = replica.granted("files_head", crate::DOMAIN_VARIABLE)?;
        if !heads.contains(domain) {
            let head = Unit::of(crate::DOMAIN_VARIABLE, domain);
            return Ok((0, !replica.awaited(&head)?));
        }
        let drives = self.person_drives()?;
        let pending = self.drives_pending(&drives)?.len();
        Ok((drives.len() - pending, pending == 0))
    }

    /// The drives of this domain that have a folder on this device, each
    /// with its roles and reference.
    pub fn held_drives(&self) -> Result<Vec<HeldDriveRow>, FilesError> {
        let mut out = Vec::new();
        for row in self.local_store().drives()? {
            // One chosen while Files listed the drive for logs too (D-94).
            let Some(folder) = row.folder.filter(|_| !is_for_logs(&row.drive)) else {
                continue;
            };
            let folder = folder.canonicalize().unwrap_or(folder);
            out.push(HeldDriveRow {
                roles: self.roles(&row.drive)?,
                reference: self.reference(&row.drive),
                drive: row.drive,
                folder,
            });
        }
        Ok(out)
    }

    /// The `size` bytes of the live file `entry` whose digest is
    /// `content_id`, as they lie on this device: in its drive's folder, else
    /// in the cache; `None` when neither has them. A file edited in the folder
    /// and not sent yet has others.
    ///
    /// It is asked of every file of a drive, and most of a large one are not
    /// here: this device's ledger and a look for the cached body say so
    /// before a row or a file is read.
    ///
    /// Nothing is fetched and no grant is asked, with a transfer or without:
    /// this is for what the device keeps for itself about files its replica
    /// shows (its search index), never for handing a body to a caller. A
    /// labelled entry has none, as [`Files::get`] refuses it.
    pub fn held_bytes(
        &self,
        entry: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Option<Vec<u8>>, FilesError> {
        let ledger = self.local.row(entry)?;
        let in_folder = ledger.is_some_and(|row| row.fetch_tmp.is_none());
        let cached = self.cache.path(content_id)?;
        if !in_folder && !cached.is_file() {
            return Ok(None);
        }
        let entry = self.resolve(&Target::Entry(entry.to_owned()))?;
        if self.labelled_entries()?.contains(&entry.id) {
            return Ok(None);
        }
        if in_folder {
            let (drive, path) = self.path_of(&entry)?;
            // A drive may have lost its folder since.
            let file = self.local_path(&drive, &path).ok();
            if let Some(bytes) = file.and_then(|file| bytes_of(&file, content_id, size)) {
                return Ok(Some(bytes));
            }
        }
        Ok(bytes_of(&cached, content_id, size))
    }

    /// The mark of `subpath` of `drive` ([`EntryStatus`]), asked of the
    /// manifest and the outbox. A file under a session's `workspace/` or the
    /// drive's `temp` that is only here or edited here, and not queued, is
    /// scratch, not waiting.
    #[must_use]
    pub fn entry_status(&self, drive: &str, subpath: &str, is_dir: bool) -> EntryStatus {
        if is_dir {
            return EntryStatus::Synced;
        }
        let waiting = || self.waiting_or_scratch(drive, subpath);
        match self.path_durability(drive, subpath) {
            Ok(Some(PathDurability::Pushed)) => EntryStatus::Synced,
            Ok(Some(PathDurability::Committed)) => EntryStatus::Waiting,
            Ok(Some(PathDurability::Local)) => waiting(),
            Ok(None) => match self.in_drive(drive, subpath) {
                Ok(true) => EntryStatus::Virtual,
                Ok(false) => waiting(),
                Err(_) => EntryStatus::Unknown,
            },
            Err(_) => EntryStatus::Unknown,
        }
    }

    /// A file here that the drive does not hold as it is: waiting, unless
    /// write-back never sends it, asked of the same predicate write-back's
    /// walk asks (`writeback::DeviceOnly`).
    fn waiting_or_scratch(&self, drive: &str, subpath: &str) -> EntryStatus {
        match self.device_only(drive) {
            Ok(device_only) if device_only.holds(subpath, false) => EntryStatus::Scratch,
            Ok(_) => EntryStatus::Waiting,
            Err(_) => EntryStatus::Unknown,
        }
    }

    /// What a job on `path` of `drive` reads, fetched first when it is not
    /// here: the file, or every file under the folder (a recording session's
    /// segments, its manifest and transcripts), at most [`JOB_WALK_MAX`].
    /// `Ok(false)` when the manifest holds nothing at `path`.
    pub fn fetch_job_target(&self, drive: &str, path: &str) -> Result<bool, FilesError> {
        let entry = match self.resolve_path(drive, path) {
            Ok(entry) => entry,
            Err(FilesError::NotFound(_) | FilesError::NotAFolder(_)) => return Ok(false),
            Err(other) => return Err(other),
        };
        let paths = if entry.kind == Kind::Dir {
            self.find_names(drive, path, JOB_WALK_MAX, JOB_WALK_MAX, &|_| true, &|_| {
                true
            })?
            .paths
        } else {
            vec![path.to_owned()]
        };
        self.fetch_for_job(drive, &paths)?;
        Ok(true)
    }

    /// The files a job (a transcription, a play, an open, an export) reads,
    /// in the drive's folder: each fetched first if it is not here (D-2's
    /// explicit verb). Answers each file's path on disk, in order.
    pub fn fetch_for_job(&self, drive: &str, paths: &[String]) -> Result<Vec<PathBuf>, FilesError> {
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let target = Target::Path {
                drive: drive.to_owned(),
                path: path.clone(),
            };
            let done = self.materialize(&target, &mut |_| {})?;
            self.note_use(&target)?;
            files.push(done.file);
        }
        Ok(files)
    }

    /// A recording segment's durability (`None`: no file at `path`):
    /// `Pushed` when the manifest's live entry at the path holds the bytes on
    /// disk (delivered with its content), `Committed` when a change naming
    /// those bytes at the path waits in the outbox, else `Local`.
    pub fn path_durability(
        &self,
        drive: &str,
        path: &str,
    ) -> Result<Option<PathDurability>, FilesError> {
        let file = self.local_path(drive, path)?;
        let Some(content) = crate::local::content_at(&file)? else {
            return Ok(None);
        };
        if let Ok(entry) = self.resolve_path(drive, path) {
            if entry.lifecycle == Lifecycle::Live && entry.content_id.as_deref() == Some(&content) {
                return Ok(Some(PathDurability::Pushed));
            }
        }
        let fold = crate::writeback::fold_path(path);
        for pending in self.pending()? {
            if pending.drive != drive || pending.content_id != content {
                continue;
            }
            let at = match &pending.op {
                PendingOp::Create {
                    parent_id, name, ..
                } => self.entry(parent_id)?.and_then(|parent| {
                    let (_, base) = self.path_of(&parent).ok()?;
                    keeper_paths::lexical_join(Path::new(&base), name)
                        .ok()
                        .and_then(|joined| joined.to_str().map(str::to_owned))
                }),
                PendingOp::Replace { entry_id, .. } => self
                    .entry(entry_id)?
                    .and_then(|entry| self.path_of(&entry).ok().map(|(_, p)| p)),
            };
            if at.is_some_and(|at| crate::writeback::fold_path(&at) == fold) {
                return Ok(Some(PathDurability::Committed));
            }
        }
        Ok(Some(PathDurability::Local))
    }

    /// File names under `under` of `drive` the chat's file query offers,
    /// read from the manifest's rows and never the disk (no fetch): a walk
    /// in name order that looks at most `max_walk` entries, enters a folder
    /// only when `descend(name)`, and keeps at most `max_keep` paths of
    /// files whose name `matches`.
    pub fn find_names(
        &self,
        drive: &str,
        under: &str,
        max_walk: usize,
        max_keep: usize,
        descend: &dyn Fn(&str) -> bool,
        matches: &dyn Fn(&str) -> bool,
    ) -> Result<FoundNames, FilesError> {
        let start = self.resolve_path(drive, under)?;
        let base = if start.is_root() {
            String::new()
        } else {
            under.trim_matches('/').to_owned()
        };
        let mut found = FoundNames::default();
        let mut stack = vec![(start.id, base)];
        while let Some((id, at)) = stack.pop() {
            let mut folders = Vec::new();
            for child in self.children(&id)? {
                if found.walked >= max_walk {
                    found.walk_capped = true;
                    return Ok(found);
                }
                found.walked += 1;
                let path = if at.is_empty() {
                    child.name.clone()
                } else {
                    format!("{at}/{}", child.name)
                };
                match child.kind {
                    Kind::Dir => {
                        if descend(&child.name) && !crate::folder::is_marker_dir(&child.name) {
                            folders.push((child.id, path));
                        }
                    }
                    Kind::File => {
                        if matches(&child.name) {
                            found.of_paths += 1;
                            if found.paths.len() < max_keep {
                                found.paths.push(path);
                            }
                        }
                    }
                }
            }
            // Name order: the first folder is walked first.
            stack.extend(folders.into_iter().rev());
        }
        Ok(found)
    }

    /// A file's revisions, newest first, at most `limit`: each manifest
    /// event that gave the entry at `path` its bytes or its place, with who
    /// made it and its origin (116.3's history, following moves).
    pub fn revisions(
        &self,
        drive: &str,
        path: &str,
        limit: usize,
    ) -> Result<Vec<Revision>, FilesError> {
        let entry = self.resolve_path(drive, path)?;
        let mut out = Vec::new();
        self.each_change(&entry.id, &mut |event, op| {
            if !matches!(
                op.operation,
                Operation::Create | Operation::Replace | Operation::Move
            ) {
                return;
            }
            let size = op
                .after_value
                .as_ref()
                .and_then(|value| value.get("size"))
                .and_then(serde_json::Value::as_u64);
            out.push(Revision {
                entry_id: entry.id.clone(),
                event_id: event.id.clone(),
                seq: event.seq.clone(),
                actor_id: event.actor_id.clone(),
                origin: event.origin_class,
                operation: op.operation,
                revision: op.after_revision.clone(),
                content_id: op.after_content_id.clone(),
                size,
                at_ms: event.event_time_ms.unwrap_or(event.recorded_at_ms),
            });
        })?;
        out.reverse();
        out.truncate(limit);
        Ok(out)
    }

    /// Every operation on entry `entry_id` with its event, the oldest first:
    /// all of 116.3's history of it, page by page.
    pub(crate) fn each_change(
        &self,
        entry_id: &str,
        each: &mut dyn FnMut(&Event, &Op),
    ) -> Result<(), FilesError> {
        let filter = HistoryFilter {
            entity_id: Some(entry_id.to_owned()),
            ..HistoryFilter::default()
        };
        let mut after = "0".to_owned();
        loop {
            let page = self.history(&HistoryParams {
                version: 1,
                after: after.clone(),
                limit: LIMIT_MAX,
                filter: filter.clone(),
            })?;
            for item in &page.events {
                for op in item.ops.iter().filter(|op| op.entity_id == entry_id) {
                    each(&item.event, op);
                }
            }
            // Whoever is not shown every event cannot tell the last page by its length.
            let short = page.events.len() < LIMIT_MAX as usize && !self.lesser;
            if short || page.scanned_through == after {
                return Ok(());
            }
            after = page.scanned_through;
        }
    }

    /// The bytes `revision` gave its file, from the cache or fetched into it
    /// by content id (the entry's download grant names the revision's
    /// content id). A cached body is handed out only as
    /// [`Files::may_hand_out`] lets it: the entry's grant for that content,
    /// asked for first.
    pub fn revision_bytes(&self, revision: &Revision) -> Result<Vec<u8>, FilesError> {
        let (Some(content_id), Some(size)) = (revision.content_id.as_deref(), revision.size) else {
            return Err(FilesError::NotFound(format!(
                "revision {} holds no bytes",
                revision.event_id
            )));
        };
        let reference = DownloadReference::Entry {
            entry_id: &revision.entry_id,
        };
        self.now_theirs(content_id);
        let file = if let Some(file) = self.cache.valid(content_id, size)? {
            self.may_hand_out(content_id, reference, &revision.entry_id)?;
            file
        } else {
            let transfer = self.transfer.as_ref().ok_or_else(|| {
                FilesError::Offline(format!("revision {} is not here", revision.event_id))
            })?;
            let file = self.cache.path(content_id)?;
            transfer.download_file(content_id, reference, size, &file, &mut |_| {})?;
            self.cache.valid(content_id, size)?.ok_or_else(|| {
                FilesError::Row(format!(
                    "revision {} did not arrive whole",
                    revision.event_id
                ))
            })?
        };
        std::fs::read(&file).map_err(|error| FilesError::storage("revision", &error))
    }

    /// Why the vault at `folder` of `drive` shows no notes, if that is the
    /// case for a reason keeper knows: its files are in the manifest, none
    /// is on this device, and nothing pins it (UX-DR-E119-1). `None` when a
    /// note is here, the vault is pinned, or the manifest holds no file.
    pub fn vault_reason(
        &self,
        drive: &str,
        folder: &str,
    ) -> Result<Option<&'static str>, FilesError> {
        let root = match self.resolve_path(drive, folder) {
            Ok(root) if root.kind == Kind::Dir => root,
            Ok(_) | Err(FilesError::NotFound(_) | FilesError::NotAFolder(_)) => return Ok(None),
            Err(other) => return Err(other),
        };
        let listed = self.listed(&root)?;
        if self.pinned_by(drive, &root, &listed.path)? != PinSource::None {
            return Ok(None);
        }
        let mut seen = HashSet::new();
        let mut stack = vec![(root.id, listed.path)];
        let mut files = 0usize;
        while let Some((id, at)) = stack.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            for child in self.children(&id)? {
                let path = if at.is_empty() {
                    child.name.clone()
                } else {
                    format!("{at}/{}", child.name)
                };
                match child.kind {
                    Kind::Dir => stack.push((child.id, path)),
                    Kind::File => {
                        files += 1;
                        let pinned = self.pinned_by(drive, &child, &path)?;
                        let state = self.local_state_of(drive, &child, pinned)?;
                        if pinned != PinSource::None || state.state != FileState::Virtual {
                            return Ok(None);
                        }
                    }
                }
            }
        }
        Ok((files > 0).then_some(VAULT_NOT_PINNED_SENTENCE))
    }
}

/// The bytes of the file at `path` when they are the `size` ones of
/// `content_id`: read once and then judged, so what is answered is what was
/// judged.
fn bytes_of(path: &Path, content_id: &str, size: u64) -> Option<Vec<u8>> {
    let there = std::fs::metadata(path).ok()?;
    if !there.is_file() || there.len() != size {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).ok()?);
    let file = std::fs::File::open(path).ok()?;
    file.take(size.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    let digest = hex::encode(Sha256::digest(&bytes));
    (content_id.strip_prefix("sha256:") == Some(digest.as_str())).then_some(bytes)
}

/// What [`Files::restore_device_drive`] did with one device-file drive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// The drive came back and still needs its folder chosen.
    pub needs_folder: bool,
    /// The roles the file carried that were refused and left out.
    pub refused: Vec<RoleRefused>,
}

/// A recording segment's durability as the Recording pane reads it.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PathDurability {
    /// On this device only.
    Local,
    /// Its manifest change is in the outbox.
    Committed,
    /// Delivered with its content.
    Pushed,
}

/// A drive of this domain with a folder on this device, as keeper's path
/// readers find it (the window's `files_drives::held`, keeperd's
/// `files_held`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldDriveRow {
    /// The drive's name.
    pub drive: String,
    /// Its folder here, canonical when it can be.
    pub folder: PathBuf,
    /// Its roles (`notes`, `sessions`, …), possibly none.
    pub roles: DriveRoles,
    /// The reference a setting carries for it.
    pub reference: FilesRef,
}

/// A Files pane or sessions tree entry's mark on a drive: a folder is
/// synced; a file delivered with its content is synced; one whose change
/// waits in the outbox, or that is only here, is waiting — unless, not
/// queued, it lies under a session's `workspace/` or the drive's `temp`, which
/// is scratch; a path the drive holds but this device does not is virtual; one
/// the drive cannot answer is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    /// A folder, or a file delivered with its content.
    Synced,
    /// A file whose change waits in the outbox, or exists only on this
    /// device outside a session's `workspace/` and the drive's `temp`.
    Waiting,
    /// A path the drive holds that this device has not fetched.
    Virtual,
    /// A path whose status the drive could not answer.
    Unknown,
    /// A file under a session's `workspace/` or the drive's root `temp`, only
    /// here or edited here and not queued: it stays on this device, and
    /// write-back never sends it (CO/AD-12, E01-REQ-21).
    Scratch,
}

/// The bound on the files a job folder (a recording session) fetches.
pub const JOB_WALK_MAX: usize = 10_000;

/// What [`Files::find_names`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundNames {
    /// The paths kept, in walk order.
    pub paths: Vec<String>,
    /// How many files matched (more than `paths` when capped).
    pub of_paths: usize,
    /// How many entries the walk looked at.
    pub walked: usize,
    /// Whether the walk stopped at its bound.
    pub walk_capped: bool,
}

/// One revision of a file ([`Files::revisions`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// The entry.
    pub entry_id: String,
    /// The event that made it.
    pub event_id: String,
    /// The event's sequence.
    pub seq: String,
    /// Who made it.
    pub actor_id: String,
    /// Whether a person, an agent, a tool, an import or a job made it.
    pub origin: OriginClass,
    /// Create, replace or move.
    pub operation: Operation,
    /// The entry's revision after it.
    pub revision: Option<String>,
    /// The bytes it gave the file.
    pub content_id: Option<String>,
    /// Their size.
    pub size: Option<u64>,
    /// When (the event's own time, else when the server recorded it).
    pub at_ms: i64,
}

impl Revision {
    /// The origin word a note's revision shows: `agent` for an agent's
    /// change, `local` for this device's person, `remote` for another's.
    #[must_use]
    pub fn origin_word(&self, this_actor: &str) -> &'static str {
        match self.origin {
            OriginClass::Agent => "agent",
            OriginClass::Human if self.actor_id == this_actor => "local",
            OriginClass::Human => "remote",
            OriginClass::Tool | OriginClass::Job => "agent",
            OriginClass::Import => "remote",
        }
    }
}

/// The drive-relative path `file` has under `folder`, if it is inside it
/// (lexically, as `keeper-paths` joins): how a reader that holds an
/// absolute path asks the drive about it.
#[must_use]
pub fn drive_path(folder: &Path, file: &Path) -> Option<String> {
    let rest = file.strip_prefix(folder).ok()?;
    let text = rest.to_str()?;
    if text
        .split('/')
        .any(|segment| segment == ".." || segment == ".")
    {
        return None;
    }
    Some(text.trim_matches('/').to_owned())
}
