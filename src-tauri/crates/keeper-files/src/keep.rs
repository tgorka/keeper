//! A server keeps a folder too (story 119.6): one drive's pins held as real
//! files under a path, read-only, by the same engine the app uses.
//!
//! [`Files::keep`] is one pass: it binds the folder the first time, adopts it
//! when it was moved to another root (119.5's relocation) and otherwise
//! refuses a folder whose identity is not proven — a mount gone, a directory
//! replaced, a foreign marker — rather than bind it afresh (only `files
//! folder` chooses a folder again). It sets the drive's pin rules and size
//! floor, follows what moved or went elsewhere in that drive alone, checks
//! every file it holds against its `materialized` row, and fetches what the
//! rules select and is not here. It never queues, uploads or commits
//! anything:
//!
//! - every held file is reached from the handle the folder's binding is
//!   proven by, one folder at a time, never through a link;
//! - a file it holds whose bytes are not the ones it put there is a **local
//!   edit**: kept, named in one `anomaly:` line per pass, and when its path
//!   changes upstream moved beside it under 119.3's conflict name, so both
//!   versions are on disk;
//! - a file is read again unless its size, mtime and inode are the ones
//!   recorded with its bytes **and** that record was taken at least
//!   [`RACY_MS`] after the file last changed — its mtime and its change
//!   time, which no writer can set back (a change inside the same timestamp
//!   tick as keeper's own write could keep all three): so a folder renamed
//!   to another root is adopted with no fetch and no full read, and a
//!   freshly fetched file is read once more on the next pass;
//! - a file no longer selected after an upstream change goes the way a
//!   delete made elsewhere goes (119.3: moved aside and judged, never while a
//!   program may hold it), and only once its record vouches for it;
//! - a labelled entry (its `files_entry_sources` names a source, ruling 56)
//!   is never pinned or fetched; each one the rules select is listed as left
//!   out, in its own `anomaly:` line per pass; one already here leaves the
//!   folder for keeper's own `left-out` beside its state, outside the served
//!   tree (this user's only, never walked or served), where the bytes keeper put there are removed and
//!   anything else — a local edit — is kept;
//! - the reserved device-log drive is never kept (ruling 58).
//!
//! What the record cannot see: a filesystem whose timestamps are coarser
//! than [`RACY_MS`] can leave a change unread until something else about
//! the file moves; 119.3's write-back trusts the same identity.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use keeper_files_api::local::{LocalRefusal, PinSource};
use keeper_files_api::rows::Lifecycle;
use keeper_folder::anomaly::Anomaly;
use keeper_folder::platform::OpenFileState;
use keeper_folder::stability::FileSample;
use keeper_ports::{Unit, WindowBase};
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use crate::folder::DirHandle;
use crate::local::{Row, Seen};
use crate::writeback::{identity_of, TakeOut};
use crate::{Files, FilesError, DRIVE_VARIABLE, SOURCES_VARIABLE};

/// How long after a file last changed keeper's record of its bytes must be
/// taken before its size, mtime and inode alone vouch for them: the
/// coarsest timestamp a supported filesystem keeps (FAT's 2 s). A file
/// recorded sooner is read again.
pub const RACY_MS: i64 = 2_000;

/// Keeper's own folder labelled files leave the served folder for, beside
/// the state.
const LEFT_OUT_DIR: &str = "left-out";

/// The suffix of a note in `left-out` still being written.
const NOTE_PART: &str = ".part";

/// Remove what a crash left in a `left-out` (119.6): a note still being
/// written, and a note whose body is not beside it (written before its body
/// moved in, or left after its body was removed). A body, with or without
/// its note, is never removed here: it may be a person's edit.
fn tidy_left_out(left: &DirHandle) {
    let Ok((items, _)) = left.items() else {
        return;
    };
    let names: BTreeSet<&OsStr> = items.iter().map(|item| item.name.as_os_str()).collect();
    for item in &items {
        if !matches!(item.kind, crate::folder::ItemKind::File) {
            continue;
        }
        let Some(name) = item.name.to_str() else {
            continue;
        };
        let orphan = name.ends_with(NOTE_PART)
            || name
                .strip_suffix(".json")
                .is_some_and(|id| !names.contains(OsStr::new(id)));
        if orphan {
            let _ = left.remove_file(&item.name);
        }
    }
}

/// What a server folder holds of one drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepRule {
    /// The drive's name.
    pub drive: String,
    /// The folder, an absolute path outside keeper's state.
    pub folder: PathBuf,
    /// Every file smaller than this many bytes is pinned.
    pub below: Option<u64>,
    /// Pin rules (gitignore dialect over drive-relative paths): a file whose
    /// path matches one is pinned at any size.
    pub pins: Vec<String>,
}

/// What one pass did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KeepReport {
    pub drive: String,
    pub folder: PathBuf,
    /// The folder was bound elsewhere and adopted at this path.
    pub relocated: bool,
    /// Fetched by this pass.
    pub arrived: Vec<String>,
    /// Labelled entries the rules select, neither pinned nor fetched.
    pub left_out: Vec<String>,
    /// Held files whose bytes are not the ones keeper put there.
    pub local_edits: Vec<String>,
    /// Where a local edit was kept when its path changed upstream.
    pub conflict_copies: Vec<String>,
    /// Held files read again: their record did not vouch for their bytes.
    pub rehashed: Vec<String>,
    /// Held files let go: no longer selected after an upstream change, or
    /// labelled since they arrived.
    pub removed: Vec<String>,
    /// Labelled since they arrived, moved out of the folder into keeper's
    /// own `left-out` and kept there: a local edit, or a file a
    /// program may still hold.
    pub kept_aside: Vec<String>,
    pub refused: Vec<LocalRefusal>,
    pub failed: Vec<(String, String)>,
}

/// How a held file stands against its row.
enum Held {
    /// The bytes keeper put there; `settled` when its record vouches for
    /// them without a read (else they were read just now, too soon after
    /// the file last changed for the record to vouch for them next time).
    Ours { settled: bool },
    /// Changed, or something other than a file is at its path.
    Edited,
    /// Nothing is at its path.
    Gone,
}

/// What became of a labelled file taken out of the folder.
enum Aside {
    /// It was the bytes keeper put there: removed.
    Removed,
    /// Kept in keeper's own folder; `edited` when it is not keeper's bytes.
    Kept { edited: bool },
    /// It could not be moved: it stays where it is.
    Stayed,
}

/// The content id of what `file` holds, read in steps.
fn digest(file: &mut std::fs::File) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// Whether a record taken at `at_ms` vouches for a file last changed at
/// `mtime_ns`: taken at least [`RACY_MS`] later.
fn settled(mtime_ns: i128, at_ms: i64) -> bool {
    mtime_ns.div_euclid(1_000_000) < i128::from(at_ms) - i128::from(RACY_MS)
}

/// The folder holding `path` (drive-relative) below `root`, each folder
/// opened through the one above it and never through a link, and the
/// file's name; `None` when one of them is not a folder reached that way.
fn reach(root: &DirHandle, path: &str) -> Option<(DirHandle, OsString)> {
    let names: Vec<&str> = path.split('/').collect();
    let (leaf, folders) = names.split_last()?;
    let dir = root.descend(folders.iter().copied(), false).ok()?;
    Some((dir, OsString::from(leaf)))
}

impl Files {
    /// Hold only `drive` of this domain (and the domain's entry sources, which
    /// the server grants a tool): its rows are pulled, and no other drive's —
    /// the device log's among them — reach this replica through this call.
    pub fn hold_drive(&self, drive: &str) -> Result<(), FilesError> {
        let key = keeper_files_api::ids::drive_key(&self.at.domain, drive);
        self.source
            .replica
            .subscribe(Unit::of(SOURCES_VARIABLE, &self.at.domain))?;
        self.source
            .replica
            .subscribe(Unit::of(DRIVE_VARIABLE, &key))?;
        self.source
            .replica
            .set_window(&WindowBase::along(DRIVE_VARIABLE), &[key])?;
        Ok(())
    }

    /// One pass of a server folder over `rule` (see the module).
    pub fn keep(&self, rule: &KeepRule) -> Result<KeepReport, FilesError> {
        self.guard_left()?;
        if keeper_paths::names::name_fold(&rule.drive)
            == keeper_paths::names::name_fold(keeper_files_api::RESERVED_DRIVE)
        {
            return Err(FilesError::PathRefused(format!(
                "{} is the device log: no folder keeps it",
                rule.drive
            )));
        }
        let drive = self.drive_named(&rule.drive)?;
        let relocated = match self.local.folder_binding(&drive)?.folder {
            None => {
                self.set_folder(&drive, &rule.folder)?;
                false
            }
            Some(from) if from == rule.folder => false,
            Some(from) => {
                if !self.relocate_folder(&drive, &rule.folder)? {
                    return Err(FilesError::PathRefused(format!(
                        "{} is not the folder {drive} is bound to ({}) moved there; \
                         only `files folder` binds another",
                        rule.folder.display(),
                        from.display()
                    )));
                }
                true
            }
        };
        // A bound folder is never bound afresh here: one whose identity is
        // not proven now is refused, never refilled.
        let generation = self.generation_of(&drive, &rule.folder)?.ok_or_else(|| {
            FilesError::PathRefused(format!(
                "{} is unavailable: it is not proven to be the folder {drive} is bound to \
                 (a mount gone, a folder replaced); `files folder` binds it again",
                rule.folder.display()
            ))
        })?;
        if self.local.pin_rules(&drive)? != rule.pins {
            self.set_pin_rules(&drive, &rule.pins)?;
        }
        if self.local.pin_floor(&drive)? != rule.below {
            self.set_pin_floor(&drive, rule.below)?;
        }
        self.reconcile_keep_unsure(&drive, &rule.folder, &generation)?;
        #[cfg(test)]
        if let Some(hook) = &self.seam.after_keep_unsure {
            hook(self);
        }
        let mut report = KeepReport {
            drive: drive.clone(),
            folder: rule.folder.clone(),
            relocated,
            arrived: Vec::new(),
            left_out: Vec::new(),
            local_edits: Vec::new(),
            conflict_copies: Vec::new(),
            rehashed: Vec::new(),
            removed: Vec::new(),
            kept_aside: Vec::new(),
            refused: Vec::new(),
            failed: Vec::new(),
        };
        if self.awaits_file_list(&drive)? {
            return Ok(report);
        }
        self.follow_drive(&drive)?;
        self.check_held(&drive, &rule.folder, &generation, &mut report)?;
        for pinned in self.sync_pins_in(Some(&drive), false, &mut |_| {})? {
            report.arrived.extend(pinned.arrived);
            report.left_out.extend(pinned.left_out);
            report.failed.extend(pinned.failed);
            report.refused.extend(pinned.refused.into_iter().filter(|refusal| {
                // An edit kept in place is named as one, not refused again.
                !matches!(refusal, LocalRefusal::Modified { path } if report.local_edits.contains(path))
            }));
        }
        let left_out: BTreeSet<String> = report.left_out.drain(..).collect();
        report.left_out = left_out.into_iter().collect();
        report.local_edits.sort();
        report.arrived.sort();
        self.name_anomalies(&report);
        Ok(report)
    }

    /// Verify pre-stop `unsure` entries on a pull-only `keep` drive by reading
    /// and hashing each file in place without uploading or mutating the server.
    /// Entries whose on-disk bytes provably match their recorded `content_id`
    /// are cleared from `unsure` so `follow_drive` can propagate upstream
    /// deletions and moves; modified, damaged, or missing files remain
    /// protected in `unsure`.
    fn reconcile_keep_unsure(
        &self,
        drive: &str,
        folder: &Path,
        generation: &str,
    ) -> Result<(), FilesError> {
        let unsure = self.local.unsure(drive)?;
        if unsure.is_empty() {
            return Ok(());
        }
        let Ok(bound) = self.bound_folder(drive, folder)? else {
            return Ok(());
        };
        if bound.generation != generation {
            return Ok(());
        }
        let mut clean: Vec<&str> = Vec::new();
        let mut seen_updates: Vec<Seen> = Vec::new();
        let mut displaced: Vec<(u64, u64, &str)> = Vec::new();
        let mut verified_in_place: Vec<(u64, u64)> = Vec::new();
        for was in &unsure {
            let Some((dir, leaf)) = reach(&bound.dir, &was.path) else {
                continue;
            };
            let Ok(Some((sample_dev, sample))) = dir.file(&leaf) else {
                continue;
            };
            let Ok(mut file) = dir.open_file(&leaf) else {
                continue;
            };
            let Ok(before) = file.metadata().map(|meta| FileSample::from_metadata(&meta)) else {
                continue;
            };
            let Ok(read) = digest(&mut file) else {
                continue;
            };
            let Ok(Some((after_dev, after))) = dir.file(&leaf) else {
                continue;
            };
            let unchanged = before.size == after.size
                && before.mtime_ns == after.mtime_ns
                && before.inode == after.inode
                && after.size == sample.size
                && after.mtime_ns == sample.mtime_ns
                && after.inode == sample.inode
                && after_dev == sample_dev;
            if read == was.content_id && unchanged {
                if was.inode != 0 && after.inode != was.inode {
                    // `unsure` does not store a per-file device id (the file may have lived on a
                    // nested mount), so record conservative unknown device `0`.
                    displaced.push((0, was.inode, was.content_id.as_str()));
                } else if was.inode != 0 {
                    verified_in_place.push((after_dev, after.inode));
                }
                if !identity_of(was, &after) {
                    seen_updates.push(Seen {
                        size: after.size,
                        mtime_ns: after.mtime_ns,
                        inode: after.inode,
                        ..was.clone()
                    });
                }
                clean.push(was.entry_id.as_str());
            }
        }
        if !clean.is_empty() {
            let _ = self.local.looked_at_in(
                drive,
                generation,
                &[],
                &clean,
                &seen_updates,
                &[],
                &displaced,
                &verified_in_place,
                &[],
            )?;
        }
        Ok(())
    }

    /// Check every file this device holds of `drive` against its row.
    fn check_held(
        &self,
        drive: &str,
        folder: &Path,
        generation: &str,
        report: &mut KeepReport,
    ) -> Result<(), FilesError> {
        if self.awaits_file_list(drive)? {
            return Ok(());
        }
        let Ok(bound) = self.bound_folder(drive, folder)? else {
            return Ok(());
        };
        if bound.generation != generation {
            return Ok(());
        }
        if let Some(left) = self.state_left_out() {
            tidy_left_out(&left);
        }
        if let Ok(left) = bound
            .dir
            .child(OsStr::new(keeper_folder::volume::MARKER_DIR))
            .and_then(|sync| sync.child(OsStr::new(LEFT_OUT_DIR)))
        {
            tidy_left_out(&left);
        }
        let labelled = self.labelled_entries()?;
        let rules = self.pin_rule_set(drive)?;
        let pins = self.local.pins(drive)?;
        let device_only = self.device_only(drive)?;
        for row in self.local.rows(drive)? {
            if let Some(tmp) = row.fetch_tmp.as_deref() {
                // A download a cut interrupted resumes while its entry is
                // still wanted here; one whose entry was labelled, deleted
                // or no longer selected meanwhile leaves nothing of it in
                // the folder (M-714-2).
                let entry = self.entry(&row.entry_id)?;
                let place = entry
                    .as_ref()
                    .and_then(|entry| self.path_of(entry).ok())
                    .filter(|(at, _)| at == drive)
                    .map(|(_, path)| path);
                let wanted = entry.as_ref().is_some_and(|entry| {
                    entry.lifecycle == Lifecycle::Live
                        && !labelled.contains(&entry.id)
                        && place.as_deref().is_some_and(|path| {
                            pins.contains(&entry.id)
                                || rules.source_of(path, entry.size) == PinSource::Rule
                        })
                });
                if !wanted {
                    if self.awaits_file_list(drive)? {
                        return Ok(());
                    }
                    let seen = self
                        .local
                        .seen(&row.entry_id)?
                        .filter(|seen| seen.drive == drive);
                    let at = seen.as_ref().map(|seen| seen.path.clone()).or(place);
                    self.drop_flight(
                        &bound.dir,
                        &row,
                        tmp,
                        at.as_deref(),
                        seen.is_some(),
                        generation,
                    )?;
                }
                continue;
            }
            let entry = self.entry(&row.entry_id)?;
            let live = entry
                .as_ref()
                .filter(|entry| entry.lifecycle == Lifecycle::Live);
            let path = match (self.local.seen(&row.entry_id)?, live) {
                (Some(seen), _) if seen.drive == drive => seen.path,
                (_, Some(entry)) => match self.path_of(entry) {
                    Ok((at, path)) if at == drive => path,
                    Err(error)
                        if matches!(
                            &error,
                            FilesError::Replica(keeper_ports::ReplicaError::Remote { code, .. })
                                if code == keeper_private::BEHIND
                        ) =>
                    {
                        return Err(error);
                    }
                    _ => continue,
                },
                _ => continue,
            };
            // Never through a link: what is not reached this way is not
            // this folder's, and nothing is done to it.
            let Some((dir, leaf)) = reach(&bound.dir, &path) else {
                continue;
            };
            let upstream_moved =
                live.is_some_and(|entry| entry.content_id.as_deref() != Some(&row.content_id));
            let held = self.held(&row, &path, &dir, &leaf, generation, report)?;
            if labelled.contains(&row.entry_id) {
                if matches!(held, Held::Gone) {
                    continue;
                }
                self.decided();
                match self.leave_out(&dir, &leaf, &row, &path, generation)? {
                    Aside::Removed => report.removed.push(path),
                    Aside::Kept { edited } => {
                        if edited {
                            report.local_edits.push(path.clone());
                        }
                        report.kept_aside.push(path);
                    }
                    Aside::Stayed => {
                        report.failed.push((
                            path,
                            "a labelled file could not be taken out of the folder".to_owned(),
                        ));
                        continue;
                    }
                }
                self.local.delete_row(&row.entry_id)?;
                self.local.forget_seen(&row.entry_id)?;
                continue;
            }
            match held {
                Held::Gone => {
                    // Nothing of an edit is left to keep: when the path
                    // changed upstream, that version arrives at it.
                    if !upstream_moved {
                        report.local_edits.push(path);
                    }
                }
                Held::Edited => {
                    report.local_edits.push(path.clone());
                    if upstream_moved {
                        if let Some(copy) = self.set_aside(&dir, &leaf, &path)? {
                            report.conflict_copies.push(copy);
                            self.local.delete_row(&row.entry_id)?;
                            self.local.forget_seen(&row.entry_id)?;
                        }
                    }
                }
                Held::Ours { settled } => {
                    let Some(entry) = live else { continue };
                    let selected = pins.contains(&entry.id)
                        || rules.source_of(&path, entry.size) == PinSource::Rule;
                    if !upstream_moved || selected || !settled {
                        continue;
                    }
                    // What stays on this device is the machine's: keeper does not take it out.
                    if device_only.holds(&path, false) {
                        continue;
                    }
                    let Some(seen) = self.local.seen(&row.entry_id)? else {
                        continue;
                    };
                    self.decided();
                    if self.take_out(folder, generation, &seen)? == TakeOut::Removed {
                        report.removed.push(path);
                    }
                }
            }
        }
        Ok(())
    }

    /// A test's hook between a pass's decision to take a file out and the
    /// taking.
    fn decided(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.seam.keep_decided {
            hook(self);
        }
    }

    /// A test's hook right after the open-file probe of a labelled file
    /// moved into `left-out`, before it is judged again and removed.
    fn left_out_probed(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.seam.left_out_probed {
            hook(self);
        }
    }

    /// Whether `leaf` in `dir` (drive path `path`) still holds `row`'s
    /// bytes: read again unless its record vouches for them (see the
    /// module). Bytes read and found to be `row`'s are recorded again, at
    /// the time the read began, while the folder is still the one bound at
    /// `generation`.
    fn held(
        &self,
        row: &Row,
        path: &str,
        dir: &DirHandle,
        leaf: &OsStr,
        generation: &str,
        report: &mut KeepReport,
    ) -> Result<Held, FilesError> {
        let sample = match dir.file(leaf) {
            Ok(Some((_, sample))) => sample,
            Ok(None) => return Ok(Held::Edited),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Held::Gone),
            Err(_) => return Ok(Held::Edited),
        };
        let seen = self.local.seen(&row.entry_id)?;
        // The change time too: a writer can put back a file's mtime, never
        // its change time (AC9), so an in-place edit with its mtime restored
        // is read again and named.
        if Some(sample.size) == row.size_bytes
            && settled(sample.ctime_ns, row.at_ms)
            && seen
                .as_ref()
                .is_some_and(|seen| identity_of(seen, &sample) && settled(seen.mtime_ns, row.at_ms))
        {
            return Ok(Held::Ours { settled: true });
        }
        report.rehashed.push(path.to_owned());
        let verified_at = self.now();
        let Ok(mut file) = dir.open_file(leaf) else {
            return Ok(Held::Edited);
        };
        let before = file
            .metadata()
            .map(|meta| FileSample::from_metadata(&meta))
            .map_err(|error| FilesError::storage("keep", &error))?;
        let read = digest(&mut file).map_err(|error| FilesError::storage("keep", &error))?;
        let after = match dir.file(leaf) {
            Ok(Some((_, after))) => after,
            _ => return Ok(Held::Edited),
        };
        let unchanged = before.size == after.size
            && before.mtime_ns == after.mtime_ns
            && before.inode == after.inode;
        if read != row.content_id || !unchanged {
            return Ok(Held::Edited);
        }
        self.local.upsert_in(
            &Row {
                at_ms: verified_at,
                ..row.clone()
            },
            generation,
        )?;
        self.local.set_seen(
            &Seen {
                entry_id: row.entry_id.clone(),
                drive: row.drive.clone(),
                path: path.to_owned(),
                content_id: row.content_id.clone(),
                size: after.size,
                mtime_ns: after.mtime_ns,
                inode: after.inode,
            },
            generation,
        )?;
        Ok(Held::Ours {
            settled: settled(after.mtime_ns, verified_at),
        })
    }

    /// Leave off `row`'s download in flight: its temp file and partial
    /// download go from the folder of `path` (reached from `root`, never
    /// through a link), and the row goes too — or, where `held` (bytes of
    /// keeper's own are at the path), only its flight.
    fn drop_flight(
        &self,
        root: &DirHandle,
        row: &Row,
        tmp: &str,
        path: Option<&str>,
        held: bool,
        generation: &str,
    ) -> Result<(), FilesError> {
        if let Some((dir, _)) = path.and_then(|path| reach(root, path)) {
            let _ = dir.remove_file(OsStr::new(&format!("{tmp}.part")));
            let _ = dir.remove_file(OsStr::new(tmp));
        }
        if held {
            self.local.upsert_in(
                &Row {
                    fetch_tmp: None,
                    fetch_done: None,
                    ..row.clone()
                },
                generation,
            )?;
        } else {
            self.local.delete_row(&row.entry_id)?;
        }
        Ok(())
    }

    /// The state's own `left-out`, private to this user, when it opens.
    fn state_left_out(&self) -> Option<DirHandle> {
        let state = self.layout.local_db.parent()?;
        DirHandle::open(state)
            .ok()?
            .private_child_or_make(OsStr::new(LEFT_OUT_DIR))
            .ok()
    }

    /// Take the labelled file `leaf` (in `dir`, below the bound folder, drive
    /// path `path`) out of the served folder into keeper's own private
    /// `left-out` beside the state (M-714-2: outside the served tree, so a
    /// reader of the folder never reaches labelled bytes kept there), under a
    /// name of keeper's of fixed length (any admitted name moves, a 255-byte
    /// one too), what it was written first beside it (`<id>.json`), and judge
    /// it there. One rename moves it; where one cannot (the state on another
    /// volume, or a sandbox mounting the two apart: EXDEV) it is copied in
    /// ([`Self::copy_out`]). Nothing is ever placed in the served folder: when
    /// neither can be done, it stays. Exactly the bytes keeper put there (the
    /// identity recorded with them, their digest, no program holding them,
    /// and the same identity on a handle opened again after that slow
    /// question, the folder still bound as it was) are removed; anything else
    /// — a local edit, a save that landed meanwhile — is kept, never
    /// destroyed.
    fn leave_out(
        &self,
        dir: &DirHandle,
        leaf: &OsStr,
        row: &Row,
        path: &str,
        generation: &str,
    ) -> Result<Aside, FilesError> {
        let Some(left) = self.state_left_out() else {
            return Ok(Aside::Stayed);
        };
        if self.local.folder_generation(&row.drive)?.as_deref() != Some(generation) {
            return Ok(Aside::Stayed);
        }
        let id = ulid::Ulid::new().to_string();
        let note = format!("{id}.json");
        let part = format!("{note}{NOTE_PART}");
        let (name, note, part) = (OsStr::new(&id), OsStr::new(&note), OsStr::new(&part));
        // The note is whole or absent under its name: written and flushed
        // under a temporary one, then renamed, then the directory flushed,
        // all before the body moves. What a crash leaves between these steps
        // (a part, a note with no body) the next pass removes.
        let written = serde_json::to_vec(&serde_json::json!({
            "drive": row.drive,
            "path": path,
            "entry_id": row.entry_id,
            "content_id": row.content_id,
        }))
        .map_err(std::io::Error::other)
        .and_then(|bytes| left.write_new(part, &bytes))
        .and_then(|()| left.publish_if_absent(part, &left, note))
        .and_then(|()| left.sync());
        if written.is_err() {
            let _ = left.remove_file(part);
            let _ = left.remove_file(note);
            return Ok(Aside::Stayed);
        }
        let moved = match dir.rename_no_clobber(leaf, &left, name) {
            // The name is keeper's own and new: nothing is there to keep.
            Err(error)
                if crate::folder::no_clobber_unsupported(&error)
                    && error.kind() != std::io::ErrorKind::CrossesDevices =>
            {
                dir.rename_over(leaf, &left, name)
            }
            moved => moved,
        };
        // The identity the bytes had where keeper put them: the moved file's
        // own, or the original's when they were copied.
        let copied = match moved {
            Ok(()) => None,
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
                match self.copy_out(dir, leaf, &left, name) {
                    Some(original) => Some(original),
                    None => {
                        let _ = left.remove_file(note);
                        return Ok(Aside::Stayed);
                    }
                }
            }
            Err(_) => {
                let _ = left.remove_file(note);
                return Ok(Aside::Stayed);
            }
        };
        let seen = self.local.seen(&row.entry_id)?;
        let judged = match (left.file(name), seen) {
            (Ok(Some((_, sample))), Some(seen))
                if identity_of(&seen, copied.as_ref().unwrap_or(&sample)) =>
            {
                Some(sample)
            }
            _ => None,
        };
        let Some(judged) = judged.filter(|_| {
            left.open_file(name)
                .and_then(|mut file| digest(&mut file))
                .is_ok_and(|read| read == row.content_id)
        }) else {
            return Ok(Aside::Kept { edited: true });
        };
        if !matches!(
            (self.probes.open)(&left.path().join(name)),
            OpenFileState::Closed
        ) {
            return Ok(Aside::Kept { edited: false });
        }
        self.left_out_probed();
        // The probe can take long: a writer that held the file through the
        // move may have saved meanwhile, and the folder may be bound anew.
        if self.local.folder_generation(&row.drive)?.as_deref() != Some(generation) {
            return Ok(Aside::Kept { edited: false });
        }
        let now = left
            .open_file(name)
            .and_then(|file| file.metadata())
            .map(|meta| FileSample::from_metadata(&meta));
        if !now.is_ok_and(|now| {
            now.size == judged.size && now.mtime_ns == judged.mtime_ns && now.inode == judged.inode
        }) {
            return Ok(Aside::Kept { edited: true });
        }
        if left.remove_file(name).is_err() {
            return Ok(Aside::Kept { edited: false });
        }
        let _ = left.remove_file(note);
        Ok(Aside::Removed)
    }

    /// Copy the labelled file `leaf` in `dir` into `left` as `name` where no
    /// rename reaches it (EXDEV), all through the opened directories: its
    /// bytes, read on one handle, go to a new private file under a temporary
    /// name (a crash leaves a `.part` the next pass removes), flushed, then
    /// take `name` without replacing anything, and the directory is flushed;
    /// only then is the original unlinked from `dir`, and only while the
    /// file at `leaf` is still the one copied (same size, mtime, change time
    /// and inode, on the handle and on the name) and no program holds it.
    /// The original's identity when copied; `None` when it stays where it is
    /// (nothing of it is left in `left`).
    fn copy_out(
        &self,
        dir: &DirHandle,
        leaf: &OsStr,
        left: &DirHandle,
        name: &OsStr,
    ) -> Option<FileSample> {
        let (_, original) = dir.file(leaf).ok()??;
        // Probe BEFORE opening `source` so our own handle does not make a
        // lease-based probe (`F_SETLEASE`) report the file as open. A program
        // holding it would go on writing to a file no longer there: it stays,
        // and the next pass tries again.
        if !matches!(
            (self.probes.open)(&dir.path().join(leaf)),
            OpenFileState::Closed
        ) {
            return None;
        }
        let mut source = dir.open_file(leaf).ok()?;
        let meta = source.metadata().ok()?;
        if !meta.is_file() || FileSample::from_metadata(&meta) != original {
            return None;
        }
        let temp = {
            let mut temp = name.to_os_string();
            temp.push(NOTE_PART);
            temp
        };
        let placed = left
            .copy_new(&mut source, &temp)
            .and_then(|()| left.publish_if_absent(&temp, left, name))
            .and_then(|()| left.sync());
        if placed.is_err() {
            let _ = left.remove_file(&temp);
            let _ = left.remove_file(name);
            return None;
        }
        let unchanged = |now: &FileSample| *now == original;
        let still = source
            .metadata()
            .is_ok_and(|meta| unchanged(&FileSample::from_metadata(&meta)))
            && dir
                .file(leaf)
                .is_ok_and(|now| now.is_some_and(|(_, now)| unchanged(&now)));
        if !still || dir.remove_file(leaf).is_err() {
            let _ = left.remove_file(name);
            let _ = left.sync();
            return None;
        }
        let _ = dir.sync();
        Some(original)
    }

    /// Move the local edit `leaf` in `dir` (drive path `path`) beside itself
    /// under 119.3's conflict name; the copy's drive path, `None` when no
    /// free name could be taken now (the edit stays, and the next pass
    /// tries).
    fn set_aside(
        &self,
        dir: &DirHandle,
        leaf: &OsStr,
        path: &str,
    ) -> Result<Option<String>, FilesError> {
        let Some(leaf) = leaf.to_str() else {
            return Ok(None);
        };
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
        for _ in 0..8 {
            let Some(name) = keeper_files_api::names::conflict_copy_name(
                leaf,
                &stamp,
                &self.source.client,
                &taken,
            ) else {
                return Ok(None);
            };
            match dir.rename_if_absent(OsStr::new(leaf), dir, OsStr::new(&name)) {
                Ok(()) => {
                    let copy = match path.rsplit_once('/') {
                        Some((folder, _)) => format!("{folder}/{name}"),
                        None => name,
                    };
                    return Ok(Some(copy));
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    taken.push(keeper_files_api::names::fold(&name));
                }
                Err(error) => return Err(FilesError::storage("keep", &error)),
            }
        }
        Ok(None)
    }

    /// One `anomaly:` line for what was left out, one for the local edits.
    fn name_anomalies(&self, report: &KeepReport) {
        if !report.left_out.is_empty() {
            Anomaly {
                what: "labelled entries left out of a server folder",
                measured: format!(
                    "count={} paths={}",
                    report.left_out.len(),
                    report.left_out.join(",")
                ),
                expected: "nothing labelled is selected for a folder with no label",
                consequence:
                    "these files are not in the folder; a reader with no label never reads them",
            }
            .report(&report.drive);
        }
        if !report.local_edits.is_empty() {
            Anomaly {
                what: "local edits in a read-only server folder",
                measured: format!(
                    "count={} paths={}",
                    report.local_edits.len(),
                    report.local_edits.join(",")
                ),
                expected: "count=0: nothing writes into a server folder",
                consequence: "never uploaded; kept beside the upstream version when the path changes upstream, and in keeper's left-out beside its state when the entry is labelled",
            }
            .report(&report.drive);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::Path;
    use std::sync::Arc;

    use keeper_accounts_api::Role;
    use keeper_folder::platform::OpenFileState;
    use keeper_testkit::files::{FilesReplica, FilesServer};
    use tempfile::TempDir;

    use crate::folder::DirHandle;
    use crate::local::Probes;
    use crate::{Files, Layout};

    /// Answers `Open` whenever this process holds any descriptor on `path`'s
    /// `(dev, ino)` in `/proc/self/fd`, mirroring how `F_SETLEASE(F_WRLCK)`
    /// reports our own open `source` fd as `EAGAIN` (`Open`).
    fn self_fd_probe(path: &Path) -> OpenFileState {
        let Ok(target) = fs::metadata(path) else {
            return OpenFileState::Unknown;
        };
        let (dev, ino) = (target.dev(), target.ino());
        let Ok(fds) = fs::read_dir("/proc/self/fd") else {
            return OpenFileState::Unknown;
        };
        for entry in fds.flatten() {
            if let Ok(meta) = fs::metadata(entry.path()) {
                if meta.dev() == dev && meta.ino() == ino {
                    return OpenFileState::Open;
                }
            }
        }
        OpenFileState::Closed
    }

    #[test]
    fn copy_out_probes_before_opening_source_so_own_fd_does_not_block() {
        let server = FilesServer::new("alpha");
        let replica = FilesReplica::new(server, "srv", "srv.1", Role::Reviewer);
        let state = TempDir::new().expect("state");
        let src = TempDir::new().expect("src");
        let dst = TempDir::new().expect("dst");
        let files = Files::new(
            "http://stand-in",
            replica.source("alpha"),
            None,
            &Layout::under(state.path()),
        )
        .expect("files")
        .with_probes(Probes {
            open: Arc::new(self_fd_probe),
            ..Probes::default()
        });

        let payload = b"labelled secret copied across EXDEV";
        fs::write(src.path().join("secret.md"), payload).expect("write source");
        let src_dir = DirHandle::open(src.path()).expect("open src dir");
        let dst_dir = DirHandle::open(dst.path()).expect("open dst dir");

        let copied = files.copy_out(
            &src_dir,
            OsStr::new("secret.md"),
            &dst_dir,
            OsStr::new("out.bin"),
        );
        assert!(
            copied.is_some(),
            "copy_out must probe before opening source so self-fd / F_SETLEASE sees Closed"
        );
        assert!(!src.path().join("secret.md").exists(), "source unlinked");
        assert_eq!(
            fs::read(dst.path().join("out.bin")).expect("read copied"),
            payload
        );

        // When another descriptor truly holds the file open, copy_out refuses and leaves it.
        fs::write(src.path().join("held.md"), payload).expect("write held");
        let _held = fs::File::open(src.path().join("held.md")).expect("hold open");
        assert!(
            files
                .copy_out(
                    &src_dir,
                    OsStr::new("held.md"),
                    &dst_dir,
                    OsStr::new("held-out.bin"),
                )
                .is_none(),
            "copy_out must leave a file held open by another descriptor"
        );
        assert!(src.path().join("held.md").exists());
        assert!(!dst.path().join("held-out.bin").exists());
    }
}
