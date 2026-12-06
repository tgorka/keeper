//! A server keeps a folder too (story 119.6): one drive's pins held as real
//! files under a path, read-only, by the same engine the app uses.
//!
//! [`Files::keep`] is one pass: it binds the folder (adopting it when it was
//! moved to another root, 119.5's relocation), sets the drive's pin rules
//! and size floor, follows what moved or went elsewhere, checks every file it
//! holds against its `materialized` row, and fetches what the rules select
//! and is not here. It never queues, uploads or commits anything:
//!
//! - a file it holds whose bytes are not the ones it put there is a **local
//!   edit**: kept, named in one `anomaly:` line per pass, and when its path
//!   changes upstream moved beside it under 119.3's conflict name, so both
//!   versions are on disk;
//! - a file is re-hashed only when its size differs from its row or its
//!   change time is later than the row's `at_ms`, so a folder renamed to
//!   another root is adopted with no fetch and no full read;
//! - a labelled entry (its `files_entry_sources` names a source, ruling 56)
//!   is never pinned or fetched; each one the rules select is listed as left
//!   out, in its own `anomaly:` line per pass;
//! - the reserved device-log drive is never kept (ruling 58).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use keeper_files_api::local::{LocalRefusal, PinSource};
use keeper_files_api::rows::Lifecycle;
use keeper_folder::anomaly::Anomaly;
use keeper_ports::{Unit, WindowBase};
use serde::Serialize;

use crate::folder::DirHandle;
use crate::local::{content_at, Row};
use crate::{Files, FilesError, DRIVE_VARIABLE, SOURCES_VARIABLE};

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
    /// Held files read again because their size or change time moved.
    pub rehashed: Vec<String>,
    /// Held files let go: no longer selected after an upstream change, or
    /// labelled since they arrived.
    pub removed: Vec<String>,
    pub refused: Vec<LocalRefusal>,
    pub failed: Vec<(String, String)>,
}

/// The change time of `meta`'s file in ms since the epoch.
#[cfg(unix)]
fn changed_ms(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt as _;
    meta.ctime()
        .saturating_mul(1000)
        .saturating_add(meta.ctime_nsec() / 1_000_000)
}

#[cfg(not(unix))]
fn changed_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(i64::MAX)
}

/// How a held file stands against its row.
enum Held {
    /// The bytes keeper put there.
    Ours,
    /// Changed or gone: a local edit.
    Edited,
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
        let bound_at = self.local.folder_binding(&drive)?.folder;
        let relocated = match &bound_at {
            Some(from) if from != &rule.folder => self.relocate_folder(&drive, &rule.folder)?,
            _ => false,
        };
        if !relocated {
            self.set_folder(&drive, &rule.folder)?;
        }
        if self.local.pin_rules(&drive)? != rule.pins {
            self.set_pin_rules(&drive, &rule.pins)?;
        }
        if self.local.pin_floor(&drive)? != rule.below {
            self.set_pin_floor(&drive, rule.below)?;
        }
        self.follow_remote()?;
        let generation = self.generation_of(&drive, &rule.folder)?.ok_or_else(|| {
            FilesError::PathRefused(format!("{} is unavailable", rule.folder.display()))
        })?;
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
            refused: Vec::new(),
            failed: Vec::new(),
        };
        self.check_held(&drive, &rule.folder, &generation, &mut report)?;
        for pinned in self.sync_pins(&mut |_| {})? {
            if pinned.entry.entry.drive != drive {
                continue;
            }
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

    /// Check every file this device holds of `drive` against its row.
    fn check_held(
        &self,
        drive: &str,
        folder: &Path,
        generation: &str,
        report: &mut KeepReport,
    ) -> Result<(), FilesError> {
        let labelled = self.labelled_entries()?;
        let rules = self.pin_rule_set(drive)?;
        let pins = self.local.pins(drive)?;
        for row in self.local.rows(drive)? {
            if row.fetch_tmp.is_some() {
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
                    _ => continue,
                },
                _ => continue,
            };
            let Ok(dest) = keeper_paths::lexical_join(folder, &path) else {
                continue;
            };
            let upstream_moved =
                live.is_some_and(|entry| entry.content_id.as_deref() != Some(&row.content_id));
            match self.held(&row, &path, &dest, generation, report)? {
                Held::Edited => {
                    let gone = std::fs::symlink_metadata(&dest).is_err();
                    if gone && upstream_moved {
                        // Nothing of the edit is left to keep: the upstream
                        // version arrives at the path.
                        continue;
                    }
                    report.local_edits.push(path.clone());
                    if upstream_moved && !gone {
                        if let Some(copy) = self.set_aside(&dest, &path)? {
                            report.conflict_copies.push(copy);
                            self.local.delete_row(&row.entry_id)?;
                            self.local.forget_seen(&row.entry_id)?;
                        }
                    }
                }
                Held::Ours => {
                    let Some(entry) = live else { continue };
                    let selected = pins.contains(&entry.id)
                        || rules.source_of(&path, entry.size) == PinSource::Rule;
                    if labelled.contains(&entry.id) || (upstream_moved && !selected) {
                        std::fs::remove_file(&dest).map_err(|e| FilesError::storage("keep", &e))?;
                        self.local.delete_row(&row.entry_id)?;
                        self.local.forget_seen(&row.entry_id)?;
                        report.removed.push(path);
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether the file at `dest` still holds `row`'s bytes: read again only
    /// when its size differs or it changed after the row was written.
    fn held(
        &self,
        row: &Row,
        path: &str,
        dest: &Path,
        generation: &str,
        report: &mut KeepReport,
    ) -> Result<Held, FilesError> {
        let Ok(meta) = std::fs::symlink_metadata(dest) else {
            return Ok(Held::Edited);
        };
        if !meta.is_file() {
            return Ok(Held::Edited);
        }
        if Some(meta.len()) == row.size_bytes && changed_ms(&meta) <= row.at_ms {
            return Ok(Held::Ours);
        }
        report.rehashed.push(path.to_owned());
        if content_at(dest)?.as_deref() != Some(row.content_id.as_str()) {
            return Ok(Held::Edited);
        }
        // The same bytes (touched, not changed): trusted again from now on,
        // while the folder is still the one bound at `generation`.
        self.local.upsert_in(
            &Row {
                at_ms: self.now(),
                ..row.clone()
            },
            generation,
        )?;
        Ok(Held::Ours)
    }

    /// Move the local edit at `dest` (drive path `path`) beside itself under
    /// 119.3's conflict name; the copy's drive path, `None` when no free
    /// name could be taken now (the edit stays, and the next pass tries).
    fn set_aside(&self, dest: &Path, path: &str) -> Result<Option<String>, FilesError> {
        let (Some(parent), Some(leaf)) = (dest.parent(), dest.file_name().and_then(OsStr::to_str))
        else {
            return Ok(None);
        };
        let dir = DirHandle::open(parent).map_err(|e| FilesError::storage("keep", &e))?;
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
            match dir.rename_if_absent(OsStr::new(leaf), &dir, OsStr::new(&name)) {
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
                consequence: "never uploaded; kept beside the upstream version when the path changes upstream",
            }
            .report(&report.drive);
        }
    }
}
