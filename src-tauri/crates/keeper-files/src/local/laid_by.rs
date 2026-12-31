//! What a person wrote in a domain and had not sent when this device left it.
//!
//! A departure takes the domain's files off this device, but not that: it is on no other device. It
//! is laid by in a folder of its own beside them, where neither the search nor an agent nor a
//! reader looks, and nobody sends it. It goes back to its places, and out, when a server lists the
//! domain again ([`LaidBy::give_back`]); until then it stays, over every restart.
//!
//! What is laid by lies there under the names it had, so each step can be done again after a crash:
//! at every moment a thing is in its old place, or here, or in both, and never in neither.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::held::AfterStopSnapshot;
use super::store::LocalStore;
use super::{remove_file, sync_dir_if_exists};
use crate::queue::{Pending, PendingBody, Queue};
use crate::{FilesError, Layout};

/// The folder beside a domain's files state in which it lies, one folder below for each domain.
const LAID_BY: &str = "laid-by";
/// Post-stop hold snapshot laid by beside a departed domain's unsent work.
const AFTER_STOP: &str = "after-stop.json";

fn failed(error: std::io::Error) -> FilesError {
    FilesError::storage("laid by", &error)
}

/// Normalize `path` with [`std::path::absolute`] so relative or `.`-containing `Layout` paths match
/// the absolute paths stored in `PendingBody::Source` without resolving symlinks.
pub(crate) fn abs_or_self(path: &Path) -> PathBuf {
    let target = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    std::path::absolute(target).unwrap_or_else(|_| path.to_path_buf())
}

/// Outcome of reading `laid-by/<hash>/after-stop.json`.
enum AfterStopLoad {
    /// No `after-stop.json` snapshot is present.
    Absent,
    /// Valid parsed snapshot.
    Valid(AfterStopSnapshot),
    /// Regular file exists and read cleanly, but JSON parsing failed (genuinely malformed).
    Corrupt(String),
}

/// Where the unsent work of one left domain lies.
pub(crate) struct LaidBy<'l> {
    /// The domain's own places.
    from: &'l Layout,
    /// Normalized files-state root of `from`.
    from_state: PathBuf,
    /// Normalized cache root of `from`.
    from_cache: PathBuf,
    /// Per-domain directory name below `laid-by/`.
    hash: String,
    /// The same places under the folder it is laid by in.
    to: Layout,
    dir: PathBuf,
}

impl<'l> LaidBy<'l> {
    pub(crate) fn of(from: &'l Layout, server: &str, domain: &str) -> Self {
        let whose = Sha256::digest(format!("{server}\n{domain}").as_bytes());
        let hash = hex::encode(&whose[..16]);
        let raw_state = from.queue_file.parent().unwrap_or(Path::new(""));
        let from_state = abs_or_self(raw_state);
        let from_cache = abs_or_self(&from.cache_dir);
        let dir = from_state.join(LAID_BY).join(&hash);
        Self {
            from,
            from_state,
            from_cache,
            hash,
            to: Layout::under(&dir),
            dir,
        }
    }

    pub(crate) fn of_store(from: &'l Layout, store: &LocalStore) -> Self {
        Self::of(from, store.server(), store.domain())
    }

    /// Lay `entries` of the queue by, with the bytes they send. Their caller holds the queue's lock
    /// and takes them out of the queue only after this. A put whose bytes the server took is over.
    /// `cache_stays`: somebody else may read the bytes in the cache or wait to send the very same
    /// ones, so they are copied out of it.
    pub(crate) fn take_puts(
        &self,
        entries: &[Pending],
        cache_stays: bool,
    ) -> Result<(), FilesError> {
        let waiting: Vec<&Pending> = entries.iter().filter(|put| !put.landed).collect();
        if waiting.is_empty() {
            return Ok(());
        }
        let (queue, laid) = (
            Queue::new(self.from.queue_file.clone()),
            Queue::new(self.to.queue_file.clone()),
        );
        for put in &waiting {
            self.take(&queue.handoff(&put.request_id))?;
            let source = match &put.body {
                Some(PendingBody::Source(file)) => Some(file.clone()),
                _ => None,
            };
            for file in source.into_iter().chain(self.body_of(&put.content_id)) {
                if cache_stays && abs_or_self(&file).starts_with(&self.from_cache) {
                    self.take_a_copy(&file)?;
                } else if has_ending(&file, "words") {
                    let _ = self.take_no_clobber(&file)?;
                } else {
                    self.take(&file)?;
                }
            }
        }
        let mut all = self.load_laid_queue()?;
        let taken: HashSet<&str> = waiting.iter().map(|put| put.request_id.as_str()).collect();
        all.retain(|put| !taken.contains(put.request_id.as_str()));
        all.extend(waiting.into_iter().cloned());
        self.make()?;
        laid.write_atomic(all.iter(), None)?;
        self.sync()
    }

    /// Read `laid-by/<hash>/files-queue.json` without following symlinks at any directory or file
    /// component below `from_state`.
    pub(crate) fn load_laid_queue(&self) -> Result<Vec<Pending>, FilesError> {
        let laid_root = self.from_state.join(LAID_BY);
        match std::fs::symlink_metadata(&laid_root) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Storage(
                    "laid by: laid-by root is not a real directory".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        }
        match std::fs::symlink_metadata(&self.dir) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Storage(
                    "laid by: domain folder is not a real directory".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        }
        Queue::new(self.to.queue_file.clone()).load_raw_nofollow()
    }

    fn after_stop_path(&self) -> PathBuf {
        self.dir.join(AFTER_STOP)
    }

    /// Read `laid-by/<hash>/after-stop.json` without following symlinks at any directory or file
    /// component below `from_state`. Distinguishes absent, valid, genuinely malformed JSON
    /// (`AfterStopLoad::Corrupt`), and symlink/I/O errors (`Err`).
    fn load_after_stop(&self) -> Result<AfterStopLoad, FilesError> {
        let laid_root = self.from_state.join(LAID_BY);
        match std::fs::symlink_metadata(&laid_root) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Storage(
                    "laid by: laid-by root is not a real directory".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AfterStopLoad::Absent);
            }
            Err(error) => return Err(failed(error)),
        }
        match std::fs::symlink_metadata(&self.dir) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Storage(
                    "laid by: domain folder is not a real directory".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AfterStopLoad::Absent);
            }
            Err(error) => return Err(failed(error)),
        }
        let Some(bytes) = read_nofollow_optional(&self.after_stop_path())? else {
            return Ok(AfterStopLoad::Absent);
        };
        match serde_json::from_slice(&bytes) {
            Ok(snap) => Ok(AfterStopLoad::Valid(snap)),
            Err(error) => Ok(AfterStopLoad::Corrupt(error.to_string())),
        }
    }

    /// Quarantine a malformed regular `after-stop.json` file to a unique `.corrupt` name in
    /// `self.dir` so forensic bytes stay on disk without blocking future departures or causing
    /// discovery polls to repeatedly re-mark drives unwalked.
    fn quarantine_after_stop(&self) -> Result<(), FilesError> {
        let target = self.after_stop_path();
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_file() => {}
            Ok(_) => {
                return Err(FilesError::Storage(format!(
                    "laid by: {} is not a regular file",
                    target.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(failed(error)),
        }
        let quarantined = target.with_added_extension(format!("{}.corrupt", ulid::Ulid::new()));
        if !rename_no_replace(&target, &quarantined)? {
            return Err(FilesError::Storage(
                "laid by: could not pick a unique quarantine name for after-stop snapshot"
                    .to_owned(),
            ));
        }
        sync_dir_if_exists(&self.dir)
    }

    /// Lay this domain's post-stop hold state (`held`, `unsure`, `unwalked`, and domain-scoped
    /// post-stop `meta` keys) by into `laid-by/<hash>/after-stop.json` before `delete_domain_rows`
    /// wipes it on departure. Merges with any earlier laid-by snapshot rather than discarding it;
    /// if an earlier snapshot is malformed JSON, folds every bound drive into `unwalked` and
    /// quarantines the malformed file so departure is never permanently blocked.
    pub(crate) fn take_after_stop(&self, store: &LocalStore) -> Result<(), FilesError> {
        let Some(mut snap) = store.snapshot_after_stop()? else {
            return Ok(());
        };
        store.clear_ended_whole()?;
        match self.load_after_stop()? {
            AfterStopLoad::Absent => {}
            AfterStopLoad::Valid(earlier) => {
                let prefixes = store.after_stop_meta_prefixes();
                snap.merge_earlier(earlier, &prefixes);
            }
            AfterStopLoad::Corrupt(detail) => {
                tracing::warn!(
                    %detail,
                    "files: earlier laid-by after-stop snapshot is malformed; folding bound drives into unwalked and quarantining it"
                );
                let mut unwalked: std::collections::BTreeSet<String> =
                    snap.unwalked.into_iter().collect();
                for drive in store.drives()? {
                    if drive.folder.is_some() {
                        unwalked.insert(drive.drive);
                    }
                }
                snap.unwalked = unwalked.into_iter().collect();
                // Durably persist `unwalked` in SQLite before quarantining `after-stop.json` so
                // a crash before writing the replacement snapshot never drops the bound drives.
                store.mark_bound_drives_unwalked()?;
                self.quarantine_after_stop()?;
            }
        }
        self.make()?;
        let target = self.after_stop_path();
        match std::fs::symlink_metadata(&target) {
            Ok(found) if !found.file_type().is_file() => {
                return Err(FilesError::Storage(format!(
                    "laid by: {} is not a regular file",
                    target.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(error)),
        }
        let bytes = serde_json::to_vec_pretty(&snap).map_err(|error| {
            FilesError::Storage(format!("laid by: after-stop snapshot: {error}"))
        })?;
        let mut staging = write_staged_file(&target, &bytes)?;
        std::fs::rename(staging.path(), &target).map_err(failed)?;
        staging.disarm();
        self.sync()
    }

    /// Restore and durably retire any laid-by post-stop hold snapshot into `store` before
    /// reopening the domain or publishing queued puts.
    ///
    /// - Valid snapshot: commits into `store`, then unlinks and dir-syncs `after-stop.json`.
    /// - Malformed JSON: marks every bound drive `unwalked`, quarantines `after-stop.json` to a
    ///   `.corrupt` file, and returns `Ok(())` so future discovery polls and departures do not loop.
    /// - Symlink or I/O error: marks bound drives `unwalked` best-effort and returns `Err` so the
    ///   caller keeps the domain left rather than opening fail-open.
    pub(crate) fn restore_after_stop(&self, store: &LocalStore) -> Result<(), FilesError> {
        match self.load_after_stop() {
            Ok(AfterStopLoad::Absent) => Ok(()),
            Ok(AfterStopLoad::Valid(snap)) => {
                store.restore_after_stop(&snap)?;
                remove_file(&self.after_stop_path())?;
                sync_dir_if_exists(&self.dir)?;
                Ok(())
            }
            Ok(AfterStopLoad::Corrupt(detail)) => {
                tracing::warn!(
                    %detail,
                    "files: laid-by after-stop snapshot is malformed; holding bound drives for walk and quarantining it"
                );
                store.mark_bound_drives_unwalked()?;
                self.quarantine_after_stop()?;
                Ok(())
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "files: laid-by after-stop snapshot could not be read; holding bound drives for walk"
                );
                let _ = store.mark_bound_drives_unwalked();
                Err(error)
            }
        }
    }

    /// Where the cache keeps `content_id`.
    fn body_of(&self, content_id: &str) -> Option<PathBuf> {
        let hex = content_id.strip_prefix("sha256:")?;
        keeper_files_api::ids::is_content_id(content_id)
            .then(|| self.from_cache.join("sha256").join(hex))
    }

    /// Lay the live draft at `path` by, or the conflict copy with its words. For `.json` drafts,
    /// a session writing on after it was laid by replaces the earlier copy of the same session's
    /// file (never touching any `.words` belonging to a `.copy` that shares the stem); for `.copy`
    /// pairs, if either `.copy` or `.words` would clobber differing laid-by bytes, neither is
    /// moved and `Ok(false)` is returned so both pairs stay intact without cross-wiring.
    pub(crate) fn take_draft(&self, path: &Path) -> Result<bool, FilesError> {
        let moved = if has_ending(path, "copy") {
            let words = path.with_extension("words");
            if self.would_clobber(path)? || self.would_clobber(&words)? {
                tracing::warn!(
                    "files: laid-by conflict copy pair for {} already exists with different bytes; preserving both pairs",
                    path.display()
                );
                return Ok(false);
            }
            let words_ok = self.take_no_clobber(&words)?;
            let copy_ok = self.take_no_clobber(path)?;
            words_ok && copy_ok
        } else {
            self.take(path)?;
            true
        };
        self.sync()?;
        Ok(moved)
    }

    /// Whether moving regular file `path` into `laid-by/` would collide with an existing laid-by
    /// regular file that holds different bytes.
    fn would_clobber(&self, path: &Path) -> Result<bool, FilesError> {
        let Some(below) = below(&self.from_state, path) else {
            return Ok(false);
        };
        if !self.verify_active_parents_no_symlink(&below)? {
            return Ok(false);
        }
        match std::fs::symlink_metadata(path) {
            Ok(found) if found.file_type().is_file() => {}
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(failed(error)),
        }
        let to = self.dir.join(&below);
        match std::fs::symlink_metadata(&to) {
            Ok(found) if found.file_type().is_file() => Ok(!files_have_same_bytes(path, &to)?),
            Ok(_) => Err(FilesError::Storage(format!(
                "laid by: {} is not a regular file",
                to.display()
            ))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(failed(error)),
        }
    }

    /// Lay a `.words` file by without overwriting a different laid-by copy. Returns `Ok(true)` if
    /// the active path was moved or deduplicated against identical laid-by bytes, `Ok(false)` if
    /// a differing laid-by copy exists and both were preserved.
    pub(crate) fn take_words_no_clobber(&self, path: &Path) -> Result<bool, FilesError> {
        let moved = self.take_no_clobber(path)?;
        self.sync()?;
        Ok(moved)
    }

    /// Lay `handoff` by beside the put it belongs to. Caller holds `files-queue.json.lock`.
    pub(crate) fn take_handoff(&self, handoff: &Path) -> Result<(), FilesError> {
        self.take(handoff)?;
        self.sync()
    }

    /// Whether the laid-by queue holds a waiting put whose handoff path is `handoff`.
    pub(crate) fn has_put_for_handoff(&self, handoff: &Path) -> Result<bool, FilesError> {
        let entries = self.load_laid_queue()?;
        if entries.is_empty() {
            return Ok(false);
        }
        let queue = Queue::new(self.from.queue_file.clone());
        let target = abs_or_self(handoff);
        Ok(entries
            .iter()
            .any(|put| !put.landed && abs_or_self(&queue.handoff(&put.request_id)) == target))
    }

    /// Whether a `.words` file in active `live-drafts/` is still referenced by laid-by drafts,
    /// conflict copies, or queued puts (for example after an interrupted `give_back`).
    pub(crate) fn holds_words(&self, active_words: &Path) -> bool {
        if !self.is_there() {
            return false;
        }
        let Some(name) = active_words.file_name() else {
            return false;
        };
        let laid_words = self.to.live_drafts_dir().join(name);
        if std::fs::symlink_metadata(&laid_words).is_ok() {
            return true;
        }
        let laid_copy = laid_words.with_extension("copy");
        if std::fs::symlink_metadata(&laid_copy).is_ok() {
            return true;
        }
        match self.load_laid_queue() {
            Err(_) => true,
            Ok(entries) => {
                let target = abs_or_self(active_words);
                entries.iter().any(|put| match &put.body {
                    Some(PendingBody::Source(src)) => abs_or_self(src) == target,
                    _ => false,
                })
            }
        }
    }

    /// Verify that every existing parent component of `below` under `from_state` is a real
    /// (non-symlink) directory. Returns `Ok(false)` if any parent directory does not exist.
    fn verify_active_parents_no_symlink(&self, below: &Path) -> Result<bool, FilesError> {
        let Some(parent) = below.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return Ok(true);
        };
        let mut cur = self.from_state.clone();
        for part in parent.components() {
            let std::path::Component::Normal(segment) = part else {
                return Err(FilesError::Storage(
                    "laid by: active path component is not plain".to_owned(),
                ));
            };
            cur.push(segment);
            match std::fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_dir() => {}
                Ok(_) => {
                    return Err(FilesError::Storage(format!(
                        "laid by: {} is not a real directory",
                        cur.display()
                    )));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(failed(error)),
            }
        }
        Ok(true)
    }

    /// Move what lies at `path`, one of the domain's own places. Another's file, as one that a
    /// person chose to upload from their own folder, stays where it is.
    fn take(&self, path: &Path) -> Result<(), FilesError> {
        let Some(below) = below(&self.from_state, path) else {
            return Ok(());
        };
        if !self.verify_active_parents_no_symlink(&below)? {
            return Ok(());
        }
        match std::fs::symlink_metadata(path) {
            Ok(found) if found.file_type().is_file() => {}
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(failed(error)),
        }
        if let Some(rel_parent) = below.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.make_sub(rel_parent)?;
        } else {
            self.make()?;
        }
        let to = self.dir.join(&below);
        match std::fs::symlink_metadata(&to) {
            Ok(found) if !found.file_type().is_file() => {
                return Err(FilesError::Storage(format!(
                    "laid by: {} is not a regular file",
                    to.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(error)),
        }
        std::fs::rename(path, &to).map_err(failed)
    }

    /// Move a regular file at `path` into `laid-by/` without clobbering an existing laid-by file
    /// that holds differing bytes. Returns `Ok(true)` if moved, missing, or deduplicated against
    /// identical laid-by bytes; `Ok(false)` if an existing laid-by file holds different bytes
    /// (preserving both untouched).
    fn take_no_clobber(&self, path: &Path) -> Result<bool, FilesError> {
        let Some(below) = below(&self.from_state, path) else {
            return Ok(true);
        };
        if !self.verify_active_parents_no_symlink(&below)? {
            return Ok(true);
        }
        match std::fs::symlink_metadata(path) {
            Ok(found) if found.file_type().is_file() => {}
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(failed(error)),
        }
        if let Some(rel_parent) = below.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.make_sub(rel_parent)?;
        } else {
            self.make()?;
        }
        let to = self.dir.join(&below);
        if rename_no_replace(path, &to)? {
            return Ok(true);
        }
        match std::fs::symlink_metadata(&to) {
            Ok(found) if found.file_type().is_file() => {}
            Ok(_) => {
                return Err(FilesError::Storage(format!(
                    "laid by: {} is not a regular file",
                    to.display()
                )));
            }
            Err(error) => return Err(failed(error)),
        }
        if files_have_same_bytes(path, &to)? {
            remove_file(path)?;
            return Ok(true);
        }
        tracing::warn!(
            "files: laid-by destination {} already exists with different bytes; preserving both",
            to.display()
        );
        Ok(false)
    }

    /// Copy a regular file at `path` into `laid-by/` without following symlinks and without
    /// replacing an existing regular file.
    fn take_a_copy(&self, path: &Path) -> Result<(), FilesError> {
        let Some(below) = below(&self.from_state, path) else {
            return Ok(());
        };
        if !self.verify_active_parents_no_symlink(&below)? {
            return Ok(());
        }
        let to = self.dir.join(&below);
        match std::fs::symlink_metadata(&to) {
            Ok(meta) if meta.file_type().is_file() => return Ok(()),
            Ok(_) => {
                return Err(FilesError::Storage(format!(
                    "laid by: {} is not a regular file",
                    to.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(error)),
        }
        if let Some(rel_parent) = below.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.make_sub(rel_parent)?;
        } else {
            self.make()?;
        }
        let Some(mut staging) = copy_to_staged_file(path, &to)? else {
            return Ok(());
        };
        if rename_no_replace(staging.path(), &to)? {
            staging.disarm();
        }
        Ok(())
    }

    /// Whether anything is laid by in a real (non-symlink) directory.
    pub(crate) fn is_there(&self) -> bool {
        is_real_dir(&self.from_state.join(LAID_BY)) && is_real_dir(&self.dir)
    }

    /// Where laid-by live drafts and conflict copies lie for this domain.
    pub(crate) fn live_drafts_dir(&self) -> PathBuf {
        self.to.live_drafts_dir()
    }

    /// Inspect `laid-by/`, `laid-by/<hash>/`, and `laid-by/<hash>/live-drafts/` without following
    /// symlinks: returns `Ok(true)` when the laid-by live-drafts folder exists as a chain of real
    /// directories, `Ok(false)` only when one of those components is genuinely absent
    /// (`NotFound`), and `Err(FilesError::Storage)` if any component is a symlink, a
    /// non-directory, or cannot be inspected (for example `EACCES`).
    pub(crate) fn check_live_drafts_dir(&self) -> Result<bool, FilesError> {
        for (label, path) in [
            ("laid-by root", self.from_state.join(LAID_BY)),
            ("domain folder", self.dir.clone()),
            ("live-drafts folder", self.to.live_drafts_dir()),
        ] {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_dir() => {}
                Ok(_) => {
                    return Err(FilesError::Storage(format!(
                        "laid by: {label} is not a real directory"
                    )));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(failed(error)),
            }
        }
        Ok(true)
    }

    /// Remove empty directories left behind under `laid-by/` after an explicit cleanup.
    pub(crate) fn prune_if_empty(&self) {
        let _ = std::fs::remove_dir(self.to.live_drafts_dir());
        let _ = std::fs::remove_dir(&self.dir);
        if let Some(parent) = self.dir.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }

    /// Whether `laid-by/` or this domain's folder below it exists on disk at all, including if
    /// replaced with a symlink or unreadable entry that must not be silently skipped.
    pub(crate) fn path_exists(&self) -> bool {
        let laid_root = self.from_state.join(LAID_BY);
        match std::fs::symlink_metadata(&laid_root) {
            Ok(meta) if meta.file_type().is_dir() => !matches!(
                std::fs::symlink_metadata(&self.dir),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ),
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        }
    }

    fn make(&self) -> Result<(), FilesError> {
        let rel = Path::new(LAID_BY).join(&self.hash);
        ensure_dir_under(&self.from_state, &rel, true).map(|_| ())
    }

    fn make_sub(&self, rel_under_domain: &Path) -> Result<(), FilesError> {
        let rel = Path::new(LAID_BY).join(&self.hash).join(rel_under_domain);
        ensure_dir_under(&self.from_state, &rel, true).map(|_| ())
    }

    fn ensure_active_parent(&self, place: &Path) -> Result<(), FilesError> {
        let Some(parent) = place.parent() else {
            return Ok(());
        };
        let abs_parent = abs_or_self(parent);
        if abs_parent == self.from_state {
            if !self.from_state.exists() {
                std::fs::create_dir_all(&self.from_state).map_err(failed)?;
            }
            return Ok(());
        }
        if let Ok(rel) = abs_parent.strip_prefix(&self.from_state) {
            ensure_dir_under(&self.from_state, rel, false)?;
            return Ok(());
        }
        Err(FilesError::Storage(
            "laid by: destination lies outside the files state folder".to_owned(),
        ))
    }

    /// Both ends of every move are on the disk before the old place is emptied for good.
    fn sync(&self) -> Result<(), FilesError> {
        for dir in [
            Some(self.dir.as_path()),
            self.dir.parent(),
            Some(self.from_state.as_path()),
            Some(&self.to.live_drafts_dir()),
            Some(self.to.cache_dir.as_path()),
            Some(&self.to.cache_dir.join("sha256")),
        ]
        .into_iter()
        .flatten()
        {
            sync_dir_if_exists(dir)?;
        }
        Ok(())
    }

    /// Give what is laid by back to its places, of the membership that begins now: `departures` is
    /// its number. The caller holds the queue's lock, and the domain's mark is still on, so that
    /// nobody reads any of it before all of it is there.
    ///
    /// Crash-safe copy-first order:
    /// 0. Restore any `after-stop.json` post-stop hold snapshot into `store` (or mark bound drives
    ///    unwalked and fail closed if corrupt) before any waiting put or draft is published.
    /// 1. Publish queue prerequisites (`cache/sha256/*`, `.words`, `.handoff`) via copy-first
    ///    while keeping every original in `laid-by/`.
    /// 2. Commit queued puts via `puts_back`, then immediately retire `laid-by/`'s queue, cache,
    ///    and `.handoff` originals (deferring `.words` originals until step 3).
    /// 3. Publish each `.copy` and `.json` draft and immediately retire its laid-by original on
    ///    success, so a `puts_back` error publishes zero drafts/copies and a partial draft failure
    ///    never leaves an already-published draft un-retired in `laid-by/`.
    pub(crate) fn give_back(&self, store: &LocalStore, departures: i64) -> Result<(), FilesError> {
        self.give_back_with_hook(store, departures, || Ok(()))
    }

    fn give_back_with_hook(
        &self,
        store: &LocalStore,
        departures: i64,
        before_puts_back: impl FnOnce() -> Result<(), FilesError>,
    ) -> Result<(), FilesError> {
        // Check `after-stop.json` and symlink integrity BEFORE `is_there()` so a symlinked
        // `laid-by/` root or domain directory can never bypass fail-closed checks.
        self.restore_after_stop(store)?;
        if !self.is_there() {
            return Ok(());
        }
        let domain = store.domain();
        let mut unlink_after_puts: Vec<PathBuf> = Vec::new();
        if is_real_dir(&self.to.cache_dir) {
            for file in files_in(&self.to.cache_dir.join("sha256"))? {
                if has_ending(&file, "tmp") {
                    remove_file(&file)?;
                    continue;
                }
                if self.publish_cache_back(&file)? {
                    unlink_after_puts.push(file);
                }
            }
        }
        let (mut words_or_tmp, mut copies, mut drafts) = (Vec::new(), Vec::new(), Vec::new());
        for file in files_in(&self.to.live_drafts_dir())? {
            if has_ending(&file, "json") {
                drafts.push(file);
            } else if has_ending(&file, "copy") {
                copies.push(file);
            } else {
                words_or_tmp.push(file);
            }
        }
        // Publish `.words` before `puts_back` (a put's `PendingBody::Source` may point here)
        // and before `.copy` (so a conflict copy never stands without its bytes).
        let mut published_words: Vec<PathBuf> = Vec::new();
        let mut blocked_word_stems: HashSet<OsString> = HashSet::new();
        for file in words_or_tmp {
            if has_ending(&file, "tmp") {
                // Half of a draft that is still whole beside it.
                remove_file(&file)?;
            } else if self.publish_copy_no_clobber(&file)? {
                published_words.push(file);
            } else if has_ending(&file, "words") {
                if let Some(stem) = file.file_stem() {
                    blocked_word_stems.insert(stem.to_os_string());
                }
            }
        }
        for file in files_in(&self.dir)? {
            if has_ending(&file, "tmp") {
                remove_file(&file)?;
            } else if has_ending(&file, "handoff") && self.publish_copy_no_clobber(&file)? {
                unlink_after_puts.push(file);
            }
        }
        before_puts_back()?;
        self.puts_back(domain, departures)?;
        // Retire `files-queue.json`, cache, `.handoff`, and any standalone `.words` originals
        // (those without a companion `.copy` in `laid-by/`) now that `puts_back` is committed.
        remove_file(&self.to.queue_file)?;
        for orig in unlink_after_puts {
            remove_file(&orig)?;
        }
        let mut waiting_words: HashSet<PathBuf> = HashSet::new();
        for words in published_words {
            let companion_gone = !has_ending(&words, "words")
                || matches!(
                    std::fs::symlink_metadata(words.with_extension("copy")),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound
                );
            if companion_gone {
                remove_file(&words)?;
            } else {
                waiting_words.insert(words);
            }
        }
        // Publish `.copy` and `.json` only after `puts_back`, immediately unlinking each original
        // (and its companion `.words`) once published so no retry can republish consumed files.
        for file in copies {
            if file
                .file_stem()
                .is_some_and(|stem| blocked_word_stems.contains(stem))
            {
                tracing::warn!(
                    "files: keeping laid-by copy {} because active .words has different bytes",
                    file.display()
                );
                continue;
            }
            if self.publish_stamped_copy(&file, domain, departures)? {
                remove_file(&file)?;
                let companion_words = file.with_extension("words");
                if waiting_words.remove(&companion_words) {
                    remove_file(&companion_words)?;
                }
            }
        }
        for file in drafts {
            if self.publish_stamped_draft(&file, domain, departures)? {
                remove_file(&file)?;
            }
        }
        let _ = self.sync();
        // Only what is empty goes.
        for dir in [
            self.to.cache_dir.join("sha256"),
            self.to.cache_dir.clone(),
            self.to.live_drafts_dir(),
            self.dir.clone(),
        ] {
            let _ = std::fs::remove_dir(dir);
        }
        if let Some(parent) = self.dir.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        Ok(())
    }

    fn puts_back(&self, domain: &str, departures: i64) -> Result<(), FilesError> {
        let mut back = self.load_laid_queue()?;
        if back.is_empty() {
            return Ok(());
        }
        let queue = Queue::new(self.from.queue_file.clone());
        let mut all = queue.load_raw()?;
        // What stands in the queue came back before a crash, or was never taken out of it.
        back.retain(|put| all.iter().all(|other| other.request_id != put.request_id));
        for put in &mut back {
            put.domain = Some(domain.to_owned());
            put.membership = Some(departures);
        }
        all.splice(0..0, back);
        queue.write_atomic(all.iter(), None)
    }

    /// Publish a content-addressed cache file back into `from/cache/sha256/` while keeping `file`
    /// in `laid-by/`. Skips overwriting if the active destination already holds identical bytes
    /// (idempotent across retries and safe on Windows when a sibling domain has the file open).
    fn publish_cache_back(&self, file: &Path) -> Result<bool, FilesError> {
        let Some(place) = self.place(file, None) else {
            return Ok(false);
        };
        self.ensure_active_parent(&place)?;
        match std::fs::symlink_metadata(&place) {
            Ok(meta) if meta.file_type().is_file() => {
                if files_have_same_bytes(file, &place)? {
                    return Ok(true);
                }
                // Content-addressed body differs (e.g. damaged active copy): replace atomically.
                let Some(mut staging) = copy_to_staged_file(file, &place)? else {
                    return Ok(false);
                };
                std::fs::rename(staging.path(), &place).map_err(failed)?;
                staging.disarm();
                place.parent().map_or(Ok(()), sync_dir_if_exists)?;
                Ok(true)
            }
            Ok(_) => Err(FilesError::Storage(format!(
                "laid by: {} is not a regular file",
                place.display()
            ))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(mut staging) = copy_to_staged_file(file, &place)? else {
                    return Ok(false);
                };
                if rename_no_replace(staging.path(), &place)? {
                    staging.disarm();
                } else if !files_have_same_bytes(file, &place)? {
                    return Err(FilesError::Storage(format!(
                        "laid by: active cache body at {} changed during rejoin",
                        place.display()
                    )));
                }
                place.parent().map_or(Ok(()), sync_dir_if_exists)?;
                Ok(true)
            }
            Err(error) => Err(failed(error)),
        }
    }

    /// Publish a laid-by `.words` or `.handoff` file into its active location via copy-first
    /// atomic no-clobber. Returns `Ok(true)` if the active destination now holds identical bytes
    /// (and the laid-by original may be unlinked after `puts_back`), or `Ok(false)` if an active
    /// file with differing bytes already occupies the destination (leaving both untouched).
    fn publish_copy_no_clobber(&self, file: &Path) -> Result<bool, FilesError> {
        let Some(place) = self.place(file, None) else {
            return Ok(false);
        };
        self.ensure_active_parent(&place)?;
        let Some(mut staging) = copy_to_staged_file(file, &place)? else {
            return Ok(false);
        };
        if rename_no_replace(staging.path(), &place)? {
            staging.disarm();
            place.parent().map_or(Ok(()), sync_dir_if_exists)?;
            return Ok(true);
        }
        drop(staging);
        if files_have_same_bytes(file, &place)? {
            return Ok(true);
        }
        tracing::warn!(
            "files: destination {} already exists with different bytes; keeping laid-by file",
            place.display()
        );
        Ok(false)
    }

    /// Stamp a laid-by `.copy` conflict file for `(domain, departures)` and publish it via atomic
    /// no-clobber while keeping the original in `laid-by/`. Never overwrites an existing `.copy`
    /// with differing bytes.
    fn publish_stamped_copy(
        &self,
        file: &Path,
        domain: &str,
        departures: i64,
    ) -> Result<bool, FilesError> {
        let Some(bytes) = stamp_draft_bytes(file, domain, departures)? else {
            return Ok(false);
        };
        let Some(place) = self.place(file, None) else {
            return Ok(false);
        };
        self.ensure_active_parent(&place)?;
        let mut staging = write_staged_file(&place, &bytes)?;
        if rename_no_replace(staging.path(), &place)? {
            staging.disarm();
            place.parent().map_or(Ok(()), sync_dir_if_exists)?;
            return Ok(true);
        }
        drop(staging);
        if file_equals_bytes(&place, &bytes)? {
            return Ok(true);
        }
        tracing::warn!(
            "files: conflict copy destination {} already exists with different bytes; keeping laid-by copy",
            place.display()
        );
        Ok(false)
    }

    /// Stamp a laid-by `.json` live draft for `(domain, departures)` and publish it under a
    /// bounded gen-stamped name via atomic no-clobber while keeping the original in `laid-by/`.
    /// If `<base>-r<departures>.json` already exists with differing bytes (for example when both
    /// `<stem>.json` and `<stem>-r1.json` were laid by before departure 2), publishes under a
    /// distinct `<base>-r<departures>-<digest>.json` filename so neither draft is overwritten.
    fn publish_stamped_draft(
        &self,
        file: &Path,
        domain: &str,
        departures: i64,
    ) -> Result<bool, FilesError> {
        let Some(bytes) = stamp_draft_bytes(file, domain, departures)? else {
            return Ok(false);
        };
        // Under another name: the session that wrote it may still hold the old one, and takes
        // it away when it ends. Bounded across repeated leave/rejoin cycles and deterministic
        // for `departures`, so a crash makes no second copy.
        let name = rejoined_draft_name(file, departures);
        let Some(place) = self.place(file, Some(&name)) else {
            return Ok(false);
        };
        self.ensure_active_parent(&place)?;
        let mut staging = write_staged_file(&place, &bytes)?;
        if rename_no_replace(staging.path(), &place)? {
            staging.disarm();
            place.parent().map_or(Ok(()), sync_dir_if_exists)?;
            return Ok(true);
        }
        if file_equals_bytes(&place, &bytes)? {
            return Ok(true);
        }
        // Collision with differing bytes: disambiguate deterministically by content digest so a
        // crash-retry stays idempotent without overwriting either draft.
        let digest = hex::encode(&Sha256::digest(&bytes)[..4]);
        let alt_name = rejoined_draft_name_with(file, departures, &digest);
        let Some(alt_place) = self.place(file, Some(&alt_name)) else {
            return Ok(false);
        };
        if rename_no_replace(staging.path(), &alt_place)? {
            staging.disarm();
            alt_place.parent().map_or(Ok(()), sync_dir_if_exists)?;
            return Ok(true);
        }
        if file_equals_bytes(&alt_place, &bytes)? {
            return Ok(true);
        }
        // Astronomical 32-bit digest collision with differing bytes: fall back to a fresh ULID.
        let unique = ulid::Ulid::new().to_string();
        let unique_name = rejoined_draft_name_with(file, departures, &unique);
        let Some(unique_place) = self.place(file, Some(&unique_name)) else {
            return Ok(false);
        };
        if rename_no_replace(staging.path(), &unique_place)? {
            staging.disarm();
            unique_place.parent().map_or(Ok(()), sync_dir_if_exists)?;
            return Ok(true);
        }
        Err(FilesError::Storage(
            "laid by: could not pick an unused name for a rejoined draft".to_owned(),
        ))
    }

    fn place(&self, file: &Path, name: Option<&str>) -> Option<PathBuf> {
        let below = below(&self.dir, file)?;
        let place = self.from_state.join(below);
        Some(name.map_or_else(|| place.clone(), |name| place.with_file_name(name)))
    }

    /// How many changes are laid by. What does not read counts as one: something is there.
    pub(crate) fn count(&self) -> u32 {
        let puts = self.load_laid_queue();
        let drafts = files_in(&self.to.live_drafts_dir());
        let mut sent_as_put_stems: HashSet<String> = HashSet::new();
        let mut sent_as_put_entries: HashSet<&str> = HashSet::new();
        for put in puts.iter().flatten() {
            if let Some(PendingBody::Source(file)) = &put.body {
                if let Some(stem) = file.file_stem().and_then(|s| s.to_str()) {
                    sent_as_put_stems.insert(stem.to_owned());
                }
            }
            sent_as_put_entries.insert(put.entry_id());
        }
        let alone = |file: &&PathBuf| {
            if has_ending(file, "json") {
                return true;
            }
            if !has_ending(file, "copy") {
                return false;
            }
            let stem = file.file_stem().and_then(|s| s.to_str());
            !stem.is_some_and(|s| sent_as_put_stems.contains(s) || sent_as_put_entries.contains(s))
        };
        let draft_count = drafts
            .as_ref()
            .map_or(1, |files| files.iter().filter(alone).count());
        let waiting = puts.as_ref().map_or(1, Vec::len) + draft_count;
        u32::try_from(waiting).unwrap_or(u32::MAX)
    }
}

/// Every queue of puts that are laid by under the files state folder `state`, whichever domain's.
/// Ignores non-directory entries (such as macOS `.DS_Store`) and symlinks.
pub(crate) fn queues_under(state: &Path) -> Result<Vec<PathBuf>, FilesError> {
    let laid_root = state.join(LAID_BY);
    match std::fs::symlink_metadata(&laid_root) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    }
    let entries = match std::fs::read_dir(&laid_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut queues = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if entry.file_type().map_err(failed)?.is_dir() {
            queues.push(Layout::under(&entry.path()).queue_file);
        }
    }
    Ok(queues)
}

/// Every laid-by domain folder under the files state folder `state`, refusing symlinks.
/// Returns `Ok(Vec::new())` when `laid-by/` does not exist.
fn laid_dirs_under(state: &Path) -> Result<Vec<PathBuf>, FilesError> {
    let laid_root = state.join(LAID_BY);
    match std::fs::symlink_metadata(&laid_root) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => {
            return Err(FilesError::Storage(
                "laid by: laid-by root is not a real directory".to_owned(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    }
    let entries = match std::fs::read_dir(&laid_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let ft = entry.file_type().map_err(failed)?;
        if ft.is_symlink() {
            return Err(FilesError::Storage(
                "laid by: domain entry is a symlink".to_owned(),
            ));
        }
        if ft.is_dir() {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

/// Waiting (unlanded) put request ids still sitting in `laid-by/` under `state`.
/// Strictly read-only, never follows symlinks, fails closed on unreadable or symlinked entries.
pub(crate) fn waiting_requests_under(state: &Path) -> Result<Vec<String>, FilesError> {
    let mut ids = Vec::new();
    for dir in laid_dirs_under(state)? {
        let queue = Queue::new(Layout::under(&dir).queue_file);
        for put in queue.load_raw_nofollow()? {
            if !put.landed {
                ids.push(put.request_id);
            }
        }
    }
    Ok(ids)
}

/// Live draft and conflict-copy files still sitting in `laid-by/` under `state`.
/// Strictly read-only, never follows symlinks, fails closed on unreadable or symlinked entries.
pub(crate) fn waiting_draft_count_under(state: &Path) -> Result<usize, FilesError> {
    let mut count = 0;
    for dir in laid_dirs_under(state)? {
        let drafts_dir = Layout::under(&dir).live_drafts_dir();
        match std::fs::symlink_metadata(&drafts_dir) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Storage(
                    "laid by: live-drafts is not a real directory".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(error)),
        }
        let entries = match std::fs::read_dir(&drafts_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(error)),
        };
        for entry in entries {
            let entry = entry.map_err(failed)?;
            let ft = entry.file_type().map_err(failed)?;
            if ft.is_symlink() {
                return Err(FilesError::Storage(
                    "laid by: draft entry is a symlink".to_owned(),
                ));
            }
            if !ft.is_file() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy().to_ascii_lowercase();
            let plain = name.strip_suffix(keeper_ports::sealed::SEALED_ENDING);
            let (_, ending) = plain.unwrap_or(&name).rsplit_once('.').unwrap_or_default();
            count += usize::from(ending == "json" || ending == crate::LIVE_COPY_ENDING);
        }
    }
    Ok(count)
}

/// Where `path` lies below keeper's own places inside `base` (`cache/`, `live-drafts/`, or a
/// queue `*.handoff` sidecar), if it does. Another file — such as one a person chose to upload,
/// even if a test placed it beside the state folder — stays where it is.
fn below(base: &Path, path: &Path) -> Option<PathBuf> {
    let abs = abs_or_self(path);
    let rel = abs.strip_prefix(base).ok()?;
    let plain = rel
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)));
    let owned = rel.starts_with("cache")
        || rel.starts_with("live-drafts")
        || (rel.components().count() == 1 && has_ending(rel, "handoff"));
    (plain && owned && !rel.starts_with(LAID_BY)).then(|| rel.to_path_buf())
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn has_ending(file: &Path, ending: &str) -> bool {
    file.extension().is_some_and(|found| found == ending)
}

/// Base stem of `file` with any earlier `-r<digits>` or `-r<digits>-<8hex>` rejoin suffix stripped
/// so repeated leave/rejoin cycles stay bounded.
fn rejoined_draft_base(file: &Path) -> String {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let without_digest = match stem.rsplit_once('-') {
        Some((prefix, tail))
            if tail.len() == 8
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && has_rejoin_suffix(prefix) =>
        {
            prefix
        }
        _ => stem.as_ref(),
    };
    let base = without_digest
        .rsplit_once("-r")
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(without_digest, |(base, _)| base);
    base.to_owned()
}

fn has_rejoin_suffix(stem: &str) -> bool {
    stem.rsplit_once("-r")
        .is_some_and(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
}

/// Deterministic gen-stamped draft filename that replaces any earlier `-r<digits>` rejoin suffix so
/// repeated leave/rejoin cycles stay bounded while still differing from the departed session's path.
fn rejoined_draft_name(file: &Path, departures: i64) -> String {
    let base = rejoined_draft_base(file);
    format!("{base}-r{departures}.json")
}

fn rejoined_draft_name_with(file: &Path, departures: i64, suffix: &str) -> String {
    let base = rejoined_draft_base(file);
    format!("{base}-r{departures}-{suffix}.json")
}

/// Read a laid-by draft or conflict copy without following symlinks and restamp it for
/// `(domain, departures)`. Returns `Ok(None)` if the file does not parse as a JSON object (leaving
/// the unreadable file preserved in `laid-by/`).
fn stamp_draft_bytes(
    file: &Path,
    domain: &str,
    departures: i64,
) -> Result<Option<Vec<u8>>, FilesError> {
    let read = read_nofollow(file)?;
    let Ok(serde_json::Value::Object(mut draft)) = serde_json::from_slice(&read) else {
        tracing::warn!("files: a live draft that was laid by does not read; it stays there");
        return Ok(None);
    };
    draft.insert("domain".to_owned(), domain.into());
    draft.insert("membership".to_owned(), departures.into());
    draft.remove("membership_unverified");
    let bytes = serde_json::to_vec(&draft)
        .map_err(|_| FilesError::Storage("laid by: a draft was not written".to_owned()))?;
    Ok(Some(bytes))
}

/// The regular files that lie in `dir` itself; none where there is no such folder. Ignores symlinks
/// and subdirectories.
fn files_in(dir: &Path) -> Result<Vec<PathBuf>, FilesError> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        if entry.file_type().map_err(failed)?.is_file() {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

/// Create each normal component of `rel` below `base`, refusing any symlink or non-directory
/// component along `rel`. When `private` is true, creates new directories with `0o700` on Unix.
fn ensure_dir_under(base: &Path, rel: &Path, private: bool) -> Result<PathBuf, FilesError> {
    if !base.exists() {
        std::fs::create_dir_all(base).map_err(failed)?;
    }
    let mut cur = base.to_path_buf();
    for part in rel.components() {
        let std::path::Component::Normal(segment) = part else {
            return Err(FilesError::Storage(
                "laid by: path component is not plain".to_owned(),
            ));
        };
        cur.push(segment);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(FilesError::Storage(format!(
                    "laid by: {} is not a real directory",
                    cur.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut builder = std::fs::DirBuilder::new();
                #[cfg(unix)]
                if private {
                    use std::os::unix::fs::DirBuilderExt as _;
                    builder.mode(0o700);
                }
                #[cfg(not(unix))]
                let _ = private;
                match builder.create(&cur) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                        let meta = std::fs::symlink_metadata(&cur).map_err(failed)?;
                        if !meta.file_type().is_dir() {
                            return Err(FilesError::Storage(format!(
                                "laid by: {} is not a real directory",
                                cur.display()
                            )));
                        }
                    }
                    Err(err) => return Err(failed(err)),
                }
            }
            Err(error) => return Err(failed(error)),
        }
    }
    Ok(cur)
}

fn open_read_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
    }
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

fn read_nofollow(path: &Path) -> Result<Vec<u8>, FilesError> {
    let mut file = open_read_nofollow(path).map_err(failed)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(failed)?;
    Ok(bytes)
}

/// Read `path` without following symlinks; returns `Ok(None)` when missing.
pub(crate) fn read_nofollow_optional(path: &Path) -> Result<Option<Vec<u8>>, FilesError> {
    match open_read_nofollow(path) {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(failed)?;
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed(error)),
    }
}

fn open_staging_new(staging: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
    }
    opts.open(staging)
}

fn staging_path(target: &Path) -> PathBuf {
    target.with_added_extension(format!("{}.tmp", ulid::Ulid::new()))
}

/// Temporary staging file guard: unlinks on drop unless published via [`Self::disarm`].
struct Staged(Option<PathBuf>);

impl Staged {
    fn path(&self) -> &Path {
        self.0.as_deref().unwrap_or(Path::new(""))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Write `bytes` to a fresh unique `.tmp` beside `target`, fsynced, unlinking the temp on error.
fn write_staged_file(target: &Path, bytes: &[u8]) -> Result<Staged, FilesError> {
    let staging = staging_path(target);
    let mut file = open_staging_new(&staging).map_err(failed)?;
    let guard = Staged(Some(staging));
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(failed)?;
    Ok(guard)
}

/// Copy regular file `from` (never following symlinks) to a fresh unique `.tmp` beside `target`,
/// fsynced, unlinking the temp on error. Returns `Ok(None)` when `from` is missing or not a regular
/// file (such as a symlink).
fn copy_to_staged_file(from: &Path, target: &Path) -> Result<Option<Staged>, FilesError> {
    match std::fs::symlink_metadata(from) {
        Ok(found) if found.file_type().is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    }
    let mut src = match open_read_nofollow(from) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let staging = staging_path(target);
    let mut dst = open_staging_new(&staging).map_err(failed)?;
    let guard = Staged(Some(staging));
    std::io::copy(&mut src, &mut dst)
        .and_then(|_| dst.sync_all())
        .map_err(failed)?;
    Ok(Some(guard))
}

/// Atomically publish `from` to `to` without overwriting an existing destination.
fn rename_no_replace(from: &Path, to: &Path) -> Result<bool, FilesError> {
    if from == to {
        return Ok(true);
    }
    match crate::put::rename_no_clobber(from, to) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            match std::fs::hard_link(from, to) {
                Ok(()) => {
                    match std::fs::remove_file(from) {
                        Ok(()) => {}
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => return Err(failed(err)),
                    }
                    Ok(true)
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
                Err(err) => Err(failed(err)),
            }
        }
        Err(error) => Err(failed(error)),
    }
}

/// Whether regular files `a` and `b` hold identical bytes (refusing symlinks on either side).
fn files_have_same_bytes(a: &Path, b: &Path) -> Result<bool, FilesError> {
    let mut fa = open_read_nofollow(a).map_err(failed)?;
    let mut fb = open_read_nofollow(b).map_err(failed)?;
    if fa.metadata().map_err(failed)?.len() != fb.metadata().map_err(failed)?.len() {
        return Ok(false);
    }
    let mut buf_a = [0u8; 8192];
    let mut buf_b = [0u8; 8192];
    loop {
        let na = fa.read(&mut buf_a).map_err(failed)?;
        if na == 0 {
            return Ok(true);
        }
        fb.read_exact(&mut buf_b[..na]).map_err(failed)?;
        if buf_a[..na] != buf_b[..na] {
            return Ok(false);
        }
    }
}

/// Whether regular file `path` holds `bytes` exactly (refusing symlinks).
fn file_equals_bytes(path: &Path, bytes: &[u8]) -> Result<bool, FilesError> {
    let mut file = open_read_nofollow(path).map_err(failed)?;
    let Ok(expected_len) = u64::try_from(bytes.len()) else {
        return Ok(false);
    };
    if file.metadata().map_err(failed)?.len() != expected_len {
        return Ok(false);
    }
    let mut existing = Vec::with_capacity(bytes.len());
    file.read_to_end(&mut existing).map_err(failed)?;
    Ok(existing == bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::PendingOp;

    const SERVER: &str = "https://hq.example/";
    const DOMAIN: &str = "alpha";

    fn sample_put(
        request_id: &str,
        entry_id: &str,
        content_id: &str,
        body: Option<PendingBody>,
    ) -> Pending {
        Pending {
            request_id: request_id.to_owned(),
            drive: "notes".to_owned(),
            op: PendingOp::Create {
                entry_id: entry_id.to_owned(),
                parent_id: "root".to_owned(),
                name: "note.md".to_owned(),
            },
            content_id: content_id.to_owned(),
            size: 10,
            mtime_ms: None,
            body,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: true,
            landed: false,
            domain: Some(DOMAIN.to_owned()),
            membership: Some(0),
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        }
    }

    fn sample_draft(entry_id: &str, text: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "entry_id": entry_id,
            "actor": "ana",
            "opened_at_ms": 1,
            "opened_by_actor": "ana",
            "text": text,
            "synced_text": "",
            "ground_is_sure": true,
            "sent": [],
            "crdt": "",
            "commits": [],
            "domain": DOMAIN,
            "membership": 0
        }))
        .expect("json")
    }

    /// B3: a crash in `give_back` right before `puts_back` leaves every original intact in
    /// `laid-by/`, so an intervening `sweep` (deleting active cache, `.words`, and `.handoff`)
    /// cannot lose any byte and a subsequent `give_back` restores everything cleanly.
    #[test]
    fn crash_mid_give_back_followed_by_sweep_loses_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let hex = "a".repeat(64);
        let content_id = format!("sha256:{hex}");
        let cache_file = layout.cache_dir.join("sha256").join(&hex);
        std::fs::create_dir_all(cache_file.parent().expect("parent")).expect("mkdir cache");
        std::fs::write(&cache_file, b"cached-body-bytes").expect("write cache");

        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let copy_path = drafts_dir.join("copy-entry.copy");
        let words_path = drafts_dir.join("copy-entry.words");
        let draft_path = drafts_dir.join("page-entry-01ULID.json");
        std::fs::write(&words_path, b"conflict-copy-words").expect("write words");
        std::fs::write(
            &copy_path,
            sample_draft("copy-entry", "conflict-copy-words"),
        )
        .expect("write copy");
        std::fs::write(&draft_path, sample_draft("page-entry", "live-draft-words"))
            .expect("write draft");

        let queue = Queue::new(layout.queue_file.clone());
        let put = sample_put(
            "01REQ000000000000000000001",
            "copy-entry",
            &content_id,
            Some(PendingBody::Source(abs_or_self(&words_path))),
        );
        let handoff = queue.handoff(&put.request_id);
        std::fs::write(&handoff, b"handoff-state").expect("write handoff");
        queue.save(std::slice::from_ref(&put)).expect("save queue");

        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");
        let laid = LaidBy::of_store(&layout, &store);
        assert!(laid.is_there());
        assert_eq!(laid.count(), 2, "1 put (deduping copy) + 1 live draft");

        // Simulate crash in `give_back` after publishing queue prerequisites and right before
        // `puts_back`. Neither `.copy` nor `.json` drafts may have been published yet.
        let crashed = laid.give_back_with_hook(&store, 1, || {
            Err(FilesError::Storage(
                "simulated crash before puts_back".into(),
            ))
        });
        assert!(crashed.is_err());
        assert!(
            laid.is_there(),
            "laid-by originals remain until puts_back commits"
        );
        assert!(cache_file.is_file());
        assert!(words_path.is_file());
        assert!(handoff.is_file());
        assert!(
            !copy_path.exists(),
            "copy must not publish before puts_back"
        );
        assert!(
            !drafts_dir.join("page-entry-01ULID-r1.json").exists(),
            "draft must not publish before puts_back"
        );
        assert!(!layout.queue_file.exists());

        // An intervening `sweep` removes active `cache/`, deduplicates active `.words` and
        // `.handoff` against `laid-by/`, and keeps the full unsent count intact.
        crate::local::sweep(&layout, SERVER, DOMAIN).expect("sweep");
        assert!(!cache_file.exists(), "sweep wiped active cache");
        assert!(
            !words_path.exists(),
            "sweep cleaned active .words already preserved in laid-by"
        );
        assert!(
            !handoff.exists(),
            "sweep cleaned active .handoff into laid-by"
        );
        assert_eq!(crate::local::waiting_of_left(&layout, SERVER, DOMAIN), 2);

        // Next rejoin succeeds and restores every single file and queue entry.
        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("rejoin");
        assert!(!laid.is_there());
        assert_eq!(
            std::fs::read(&cache_file).expect("cache"),
            b"cached-body-bytes"
        );
        assert_eq!(
            std::fs::read(&words_path).expect("words"),
            b"conflict-copy-words"
        );
        assert!(copy_path.is_file());
        assert!(drafts_dir.join("page-entry-01ULID-r1.json").is_file());
        assert_eq!(std::fs::read(&handoff).expect("handoff"), b"handoff-state");
        let restored_q = queue.load_raw().expect("queue");
        assert_eq!(restored_q.len(), 1);
        assert_eq!(restored_q[0].request_id, put.request_id);
        assert_eq!(restored_q[0].membership, Some(1));
    }

    /// Blocker 1 (unshared): crash/error after `give_back()` finishes and before
    /// `clear_left_if_generation()` commits, followed by `sweep()`, must lay all gen-`departures`
    /// puts, cache bytes, handoffs, copies, and drafts back into `laid-by/` instead of deleting
    /// active `cache/` and stranding bodiless puts or exposed drafts.
    #[test]
    fn crash_after_give_back_before_clear_left_followed_by_sweep_loses_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let hex = "b".repeat(64);
        let content_id = format!("sha256:{hex}");
        let cache_file = layout.cache_dir.join("sha256").join(&hex);
        std::fs::create_dir_all(cache_file.parent().expect("parent")).expect("mkdir cache");
        std::fs::write(&cache_file, b"only-copy-of-put-bytes").expect("write cache");

        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let copy_path = drafts_dir.join("copy-entry.copy");
        let words_path = drafts_dir.join("copy-entry.words");
        let draft_path = drafts_dir.join("page-entry-01ULID.json");
        std::fs::write(&words_path, b"conflict-copy-words").expect("write words");
        std::fs::write(
            &copy_path,
            sample_draft("copy-entry", "conflict-copy-words"),
        )
        .expect("write copy");
        std::fs::write(&draft_path, sample_draft("page-entry", "live-draft-words"))
            .expect("write draft");

        let queue = Queue::new(layout.queue_file.clone());
        let put = sample_put(
            "01REQ000000000000000000010",
            "copy-entry",
            &content_id,
            Some(PendingBody::Source(abs_or_self(&words_path))),
        );
        let handoff = queue.handoff(&put.request_id);
        std::fs::write(&handoff, b"handoff-state").expect("write handoff");
        queue.save(std::slice::from_ref(&put)).expect("save queue");

        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");
        let laid = LaidBy::of_store(&layout, &store);
        assert!(laid.is_there());

        // Simulate `give_back` completing and deleting `laid-by/`, then crashing before
        // `store.clear_left_if_generation(1)` commits (`store.left()` is still `Some`).
        laid.give_back(&store, 1).expect("give_back");
        assert!(!laid.is_there());
        assert!(store.left().expect("left").is_some());
        assert!(cache_file.is_file());
        assert!(layout.queue_file.is_file());
        let rejoined_draft = drafts_dir.join("page-entry-01ULID-r1.json");
        assert!(rejoined_draft.is_file());

        // Restart runs `sweep`: must lay ALL active gen-1 puts, cache bytes, handoffs, copies,
        // and drafts back into `laid-by/` before wiping `cache/`.
        crate::local::sweep(&layout, SERVER, DOMAIN).expect("sweep");
        assert!(!cache_file.exists(), "active cache wiped");
        assert!(!layout.queue_file.exists(), "active queue cleared");
        assert!(!copy_path.exists(), "active copy hidden");
        assert!(!words_path.exists(), "active words hidden");
        assert!(!rejoined_draft.exists(), "active draft hidden");
        assert!(!handoff.exists(), "active handoff hidden");
        assert!(laid.is_there(), "work laid back by safely");
        assert_eq!(crate::local::waiting_of_left(&layout, SERVER, DOMAIN), 2);

        // Subsequent rejoin restores everything cleanly with bounded draft names.
        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("rejoin");
        assert!(!laid.is_there());
        assert_eq!(
            std::fs::read(&cache_file).expect("cache"),
            b"only-copy-of-put-bytes"
        );
        assert_eq!(
            std::fs::read(&words_path).expect("words"),
            b"conflict-copy-words"
        );
        assert!(copy_path.is_file());
        assert!(rejoined_draft.is_file());
        assert_eq!(std::fs::read(&handoff).expect("handoff"), b"handoff-state");
        let restored_q = queue.load_raw().expect("queue");
        assert_eq!(restored_q.len(), 1);
        assert_eq!(restored_q[0].request_id, put.request_id);
        assert_eq!(restored_q[0].membership, Some(1));
    }

    /// Blocker 1 (shared layout): if `give_back()` finishes before a crash prior to
    /// `clear_left_if_generation()` in a shared layout, `sweep()` hides this left domain's gen-1
    /// entries and drafts back into `laid-by/` while leaving sibling domains and shared `cache/`
    /// untouched.
    #[test]
    fn sweep_after_interrupted_give_back_in_shared_layout_hides_left_domain_and_keeps_sibling() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store_alpha = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("alpha");
        let _store_beta = LocalStore::open(&layout.local_db, SERVER, "beta").expect("beta");

        let hex_a = "1".repeat(64);
        let hex_b = "2".repeat(64);
        let cache_dir = layout.cache_dir.join("sha256");
        std::fs::create_dir_all(&cache_dir).expect("mkdir cache");
        let cache_a = cache_dir.join(&hex_a);
        let cache_b = cache_dir.join(&hex_b);
        std::fs::write(&cache_a, b"alpha-bytes").expect("write cache a");
        std::fs::write(&cache_b, b"beta-bytes").expect("write cache b");

        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let draft_a = drafts_dir.join("alpha-01ULID.json");
        let draft_b = drafts_dir.join("beta-01ULID.json");
        std::fs::write(&draft_a, sample_draft("ea", "alpha-words")).expect("write draft a");
        let mut beta_draft: serde_json::Value =
            serde_json::from_slice(&sample_draft("eb", "beta-words")).expect("json");
        beta_draft["domain"] = "beta".into();
        std::fs::write(
            &draft_b,
            serde_json::to_vec(&beta_draft).expect("serialize beta"),
        )
        .expect("write draft b");

        let put_a = sample_put(
            "01REQ000000000000000000011",
            "ea",
            &format!("sha256:{hex_a}"),
            None,
        );
        let mut put_b = sample_put(
            "01REQ000000000000000000012",
            "eb",
            &format!("sha256:{hex_b}"),
            None,
        );
        put_b.domain = Some("beta".to_owned());
        let queue = Queue::new(layout.queue_file.clone());
        queue.save(&[put_a.clone(), put_b.clone()]).expect("save");

        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave alpha");
        let laid_alpha = LaidBy::of_store(&layout, &store_alpha);
        assert_eq!(laid_alpha.count(), 2);

        // Crash after `give_back` before `clear_left_if_generation`.
        laid_alpha.give_back(&store_alpha, 1).expect("give_back");
        assert!(!laid_alpha.is_there());
        assert!(drafts_dir.join("alpha-01ULID-r1.json").is_file());

        // `sweep` must hide alpha's gen-1 work without touching beta or shared cache.
        crate::local::sweep(&layout, SERVER, DOMAIN).expect("sweep");
        assert!(laid_alpha.is_there());
        assert_eq!(crate::local::waiting_of_left(&layout, SERVER, DOMAIN), 2);
        assert!(!drafts_dir.join("alpha-01ULID-r1.json").exists());
        assert!(draft_b.is_file(), "beta draft kept");
        assert!(cache_b.is_file(), "shared cache kept");
        let active_q = queue.load_raw().expect("queue");
        assert_eq!(active_q.len(), 1);
        assert_eq!(active_q[0].request_id, put_b.request_id);
    }

    /// Blocker 2: if `puts_back` fails, zero drafts or copies are published; once `give_back`
    /// succeeds and the open domain consumes a live draft, a subsequent `give_back` call never
    /// replays the consumed draft.
    #[test]
    fn puts_back_failure_publishes_no_drafts_and_consumed_draft_never_replays() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let draft_path = drafts_dir.join("note-01ULID.json");
        std::fs::write(&draft_path, sample_draft("e1", "unsent-text")).expect("write draft");
        let put = sample_put("01REQ000000000000000000013", "e2", "sha256:aa", None);
        Queue::new(layout.queue_file.clone())
            .save(std::slice::from_ref(&put))
            .expect("save");

        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");
        let laid = LaidBy::of_store(&layout, &store);
        assert!(laid
            .give_back_with_hook(&store, 1, || Err(FilesError::Storage(
                "transient puts_back error".into()
            )))
            .is_err());
        assert!(
            files_in(&drafts_dir).expect("list").is_empty(),
            "no draft may be published when puts_back fails"
        );

        // Retry succeeds and retires the laid-by draft immediately.
        laid.give_back(&store, 1).expect("give_back retry");
        let active_draft = drafts_dir.join("note-01ULID-r1.json");
        assert!(active_draft.is_file());
        assert!(!laid.is_there());

        // Open domain consumes and removes the active draft; re-running give_back never replays it.
        std::fs::remove_file(&active_draft).expect("consume draft");
        laid.give_back(&store, 1).expect("second give_back");
        assert!(!active_draft.exists());
    }

    /// Blocker 3: `purge_single_domain_queue_sidecars` (invoked by departure purge and `sweep`)
    /// moves a late `.handoff` belonging to a laid-by put into `laid-by/` rather than deleting it,
    /// while removing unrelated stray `.handoff` sidecars.
    #[test]
    fn purge_single_domain_sidecars_preserves_late_handoff_for_laid_by_put() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let queue = Queue::new(layout.queue_file.clone());
        let put = sample_put("01REQ000000000000000000014", "e1", "sha256:aa", None);
        queue.save(std::slice::from_ref(&put)).expect("save");

        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");
        let laid = LaidBy::of_store(&layout, &store);
        assert!(laid.is_there());

        // Simulate `stage_put` writing its `.handoff` after `files-queue.json` was already laid by,
        // plus an unrelated stray `.handoff`, and invoke `purge_single_domain_queue_sidecars`
        // directly (the exact `purge_for_departure_locked` path, with no `cache/` dir present).
        let late_handoff = queue.handoff(&put.request_id);
        let stray_handoff = queue.handoff("01STRAY0000000000000000000");
        std::fs::write(&late_handoff, b"staged-multipart-upload").expect("write late handoff");
        std::fs::write(&stray_handoff, b"stray-handoff").expect("write stray handoff");

        crate::local::purge_single_domain_queue_sidecars(&layout, &store).expect("purge sidecars");
        assert!(!late_handoff.exists(), "moved out of active dir");
        assert!(!stray_handoff.exists(), "unrelated stray handoff deleted");

        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("rejoin");
        assert_eq!(
            std::fs::read(&late_handoff).expect("restored late handoff"),
            b"staged-multipart-upload"
        );
        assert!(!stray_handoff.exists());
    }

    /// B5A: relative / unnormalized `Layout` paths still match absolute `PendingBody::Source`
    /// paths stored by `put.rs`, so `.words` and cache files are laid by rather than orphaned.
    #[test]
    fn relative_layout_matches_absolute_source_paths() {
        let rel_layout = Layout::under(Path::new("rel-state-b5a"));
        let laid = LaidBy::of(&rel_layout, SERVER, DOMAIN);
        let abs_words = abs_or_self(Path::new("rel-state-b5a/live-drafts/entry1.words"));
        let abs_cache = abs_or_self(Path::new("rel-state-b5a/cache/sha256/deadbeef"));
        let abs_handoff = abs_or_self(Path::new("rel-state-b5a/files-queue.json.abc.handoff"));
        assert_eq!(
            below(&laid.from_state, &abs_words),
            Some(PathBuf::from("live-drafts/entry1.words"))
        );
        assert_eq!(
            below(&laid.from_state, &abs_cache),
            Some(PathBuf::from("cache/sha256/deadbeef"))
        );
        assert_eq!(
            below(&laid.from_state, &abs_handoff),
            Some(PathBuf::from("files-queue.json.abc.handoff"))
        );
        assert!(abs_or_self(&abs_cache).starts_with(&laid.from_cache));

        // End-to-end with `.` inside `Layout::under`.
        let dir = tempfile::tempdir().expect("dir");
        let unnorm = dir.path().join(".").join("state");
        let layout = Layout::under(&unnorm);
        let _store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir");
        let words = drafts_dir.join("e1.words");
        std::fs::write(&words, b"saved-words").expect("write words");
        let hex = "c".repeat(64);
        let put = sample_put(
            "01REQ000000000000000000002",
            "e1",
            &format!("sha256:{hex}"),
            Some(PendingBody::Source(abs_or_self(&words))),
        );
        Queue::new(layout.queue_file.clone())
            .save(std::slice::from_ref(&put))
            .expect("save");
        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");
        assert!(!words.exists());
        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("rejoin");
        assert_eq!(
            std::fs::read(&words).expect("restored words"),
            b"saved-words"
        );
    }

    /// B5B: colliding `<stem>.json` and `<stem>-r1.json` at departure 2 both survive with distinct
    /// names, and an occupied `.copy` with differing bytes is never overwritten.
    #[test]
    fn give_back_never_overwrites_colliding_drafts_or_occupied_copy() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let laid = LaidBy::of_store(&layout, &store);
        let laid_drafts = laid.to.live_drafts_dir();
        laid.make_sub(Path::new("live-drafts")).expect("make");

        // Two drafts whose base stems collide at departures = 2.
        std::fs::write(
            laid_drafts.join("abc-01ULID.json"),
            sample_draft("e1", "first-edit"),
        )
        .expect("write first");
        std::fs::write(
            laid_drafts.join("abc-01ULID-r1.json"),
            sample_draft("e1", "second-edit"),
        )
        .expect("write second");

        // An active `.copy` already occupies `live-drafts/occupied.copy` with different bytes.
        let active_drafts = layout.live_drafts_dir();
        std::fs::create_dir_all(&active_drafts).expect("mkdir active");
        let active_copy = active_drafts.join("occupied.copy");
        let existing_copy_bytes = sample_draft("occupied", "active-quarantined-copy");
        std::fs::write(&active_copy, &existing_copy_bytes).expect("write active copy");
        let laid_copy = laid_drafts.join("occupied.copy");
        std::fs::write(&laid_copy, sample_draft("occupied", "laid-by-copy"))
            .expect("write laid copy");

        laid.give_back(&store, 2).expect("give_back");

        // Both colliding drafts survived under distinct bounded filenames.
        let mut active_json_texts: Vec<String> = files_in(&active_drafts)
            .expect("list")
            .into_iter()
            .filter(|p| has_ending(p, "json"))
            .map(|p| {
                let v: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(p).expect("read")).expect("json");
                v["text"].as_str().expect("text").to_owned()
            })
            .collect();
        active_json_texts.sort();
        assert_eq!(active_json_texts, vec!["first-edit", "second-edit"]);

        // Occupied `.copy` was untouched and the laid-by `.copy` stayed preserved in `laid-by/`.
        assert_eq!(
            std::fs::read(&active_copy).expect("active copy"),
            existing_copy_bytes
        );
        let preserved_laid_bytes = std::fs::read(&laid_copy).expect("laid copy");
        assert!(
            laid_copy.is_file(),
            "laid-by copy preserved instead of clobbering"
        );

        // Nit B: a subsequent `take_draft` on the colliding active `.copy` must preserve both
        // copies instead of clobbering `laid-by/`'s preserved `.copy`.
        assert!(
            !laid
                .take_draft(&active_copy)
                .expect("take_draft no clobber"),
            "colliding active copy must not overwrite laid-by copy"
        );
        assert_eq!(
            std::fs::read(&active_copy).expect("active copy still intact"),
            existing_copy_bytes
        );
        assert_eq!(
            std::fs::read(&laid_copy).expect("laid copy still intact"),
            preserved_laid_bytes
        );

        // Cycle 3 strips `-r2-<8hex>` back to `abc-01ULID` so names stay bounded.
        for file in files_in(&active_drafts).expect("list") {
            if has_ending(&file, "json") {
                assert_eq!(rejoined_draft_name(&file, 3), "abc-01ULID-r3.json");
            }
        }
    }

    /// B6: `.DS_Store` in `laid-by/` does not break `queues_under`; `take_a_copy` keeps active
    /// cache intact, refuses symlinks, enforces `0o700`/`0o600`, and `give_back` cleans `*.tmp`.
    #[test]
    fn laid_by_handles_ds_store_symlinks_tmp_and_shared_copy() {
        let dir = tempfile::tempdir().expect("dir");
        let state = dir.path().join("state");
        let layout = Layout::under(&state);
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let laid = LaidBy::of_store(&layout, &store);

        let hex = "d".repeat(64);
        let cache_dir = layout.cache_dir.join("sha256");
        std::fs::create_dir_all(&cache_dir).expect("mkdir cache");
        let cache_file = cache_dir.join(&hex);
        std::fs::write(&cache_file, b"shared-cache-body").expect("write cache");
        let put = sample_put(
            "01REQ000000000000000000003",
            "e3",
            &format!("sha256:{hex}"),
            None,
        );

        // Shared layout: `cache_stays = true` copies the cache body out.
        laid.take_puts(std::slice::from_ref(&put), true)
            .expect("take_puts copy");
        assert!(
            cache_file.is_file(),
            "active cache body kept in shared layout"
        );
        let laid_cache = laid.to.cache_dir.join("sha256").join(&hex);
        assert_eq!(
            std::fs::read(&laid_cache).expect("laid copy"),
            b"shared-cache-body"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let root_mode = std::fs::symlink_metadata(state.join(LAID_BY))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(root_mode, 0o700, "laid-by root must be 0o700");
            let file_mode = std::fs::symlink_metadata(&laid_cache)
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600, "staged copy must be 0o600");

            // Symlink in cache/sha256/ must NEVER be followed by `take_a_copy`.
            let secret = dir.path().join("outside-secret");
            std::fs::write(&secret, b"top-secret").expect("secret");
            let link_hex = "e".repeat(64);
            let link_path = cache_dir.join(&link_hex);
            std::os::unix::fs::symlink(&secret, &link_path).expect("symlink");
            let link_put = sample_put(
                "01REQ000000000000000000004",
                "e4",
                &format!("sha256:{link_hex}"),
                None,
            );
            laid.take_puts(std::slice::from_ref(&link_put), true)
                .expect("take_puts skips symlink");
            assert!(
                !laid.to.cache_dir.join("sha256").join(&link_hex).exists(),
                "symlink target must not be copied into laid-by"
            );
        }

        // Stray `.DS_Store` regular file in `laid-by/` must be ignored by `queues_under`.
        std::fs::write(state.join(LAID_BY).join(".DS_Store"), b"mac").expect("ds_store");
        let queues = queues_under(&state).expect("queues_under");
        assert_eq!(queues, vec![laid.to.queue_file.clone()]);

        // Leftover `*.tmp` in `laid-by/<hash>/cache/sha256/` is deleted, not moved to active cache.
        let stray_tmp = laid.to.cache_dir.join("sha256").join(format!("{hex}.tmp"));
        std::fs::write(&stray_tmp, b"partial").expect("write tmp");

        // Rejoin while active cache already holds identical `<hex>` succeeds cleanly.
        laid.give_back(&store, 1).expect("give_back");
        assert!(!cache_dir.join(format!("{hex}.tmp")).exists());
        assert_eq!(
            std::fs::read(&cache_file).expect("cache intact"),
            b"shared-cache-body"
        );
    }

    /// B4 + Nit 3: `has_put_for_handoff` / `take_handoff` detect and move a late handoff into
    /// `laid-by/`, and `count()` deduplicates a `.copy` whose put already advanced to `body: None`.
    #[test]
    fn handoff_lookup_and_copy_count_dedup_when_body_is_none() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let laid = LaidBy::of_store(&layout, &store);
        let queue = Queue::new(layout.queue_file.clone());

        let put = sample_put("01REQ000000000000000000005", "copy-id-1", "sha256:aa", None);
        laid.take_puts(std::slice::from_ref(&put), false)
            .expect("take_puts");

        let laid_drafts = laid.to.live_drafts_dir();
        laid.make_sub(Path::new("live-drafts")).expect("make");
        std::fs::write(
            laid_drafts.join("copy-id-1.copy"),
            sample_draft("copy-id-1", "words"),
        )
        .expect("write copy");
        // Nit 3: put.entry_id() == "copy-id-1" even with body == None -> counted once, not twice.
        assert_eq!(laid.count(), 1);

        // B4: late handoff finished after `take_puts` is detected and moved into `laid-by/`.
        let handoff = queue.handoff(&put.request_id);
        std::fs::write(&handoff, b"late-handoff").expect("write handoff");
        assert!(laid.has_put_for_handoff(&handoff).expect("check"));
        laid.take_handoff(&handoff).expect("take_handoff");
        assert!(!handoff.exists());
        assert_eq!(
            std::fs::read(laid.dir.join(handoff.file_name().expect("name"))).expect("laid handoff"),
            b"late-handoff"
        );
        let other = queue.handoff("01OTHER0000000000000000000");
        assert!(!laid.has_put_for_handoff(&other).expect("other absent"));
    }

    /// Nit B regression 1: `Queue::cleanup_stale` must NEVER unlink an active `.words` file that
    /// `LaidBy::take_puts` (`take_no_clobber`) preserved because `laid-by/` held differing bytes.
    #[test]
    fn cleanup_stale_never_deletes_active_words_preserved_by_take_puts_collision() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let laid = LaidBy::of_store(&layout, &store);

        let laid_drafts = laid.to.live_drafts_dir();
        laid.make_sub(Path::new("live-drafts")).expect("make");
        let laid_words = laid_drafts.join("c1.words");
        std::fs::write(&laid_words, b"version-1-laid-by").expect("write laid words");

        let active_drafts = layout.live_drafts_dir();
        std::fs::create_dir_all(&active_drafts).expect("mkdir active");
        let active_words = active_drafts.join("c1.words");
        std::fs::write(&active_words, b"version-2-active").expect("write active words");

        let put = sample_put(
            "01REQ000000000000000000020",
            "c1",
            "sha256:aa",
            Some(PendingBody::Source(abs_or_self(&active_words))),
        );
        let queue = Queue::new(layout.queue_file.clone());
        queue.save(std::slice::from_ref(&put)).expect("save queue");

        let _lock = crate::queue::lock_queue_file(&layout.queue_file).expect("lock");
        let removed = queue
            .purge_domain_entries_locked(&store, false, None, false, true, &active_drafts)
            .expect("purge");
        assert_eq!(removed, 1);
        assert_eq!(
            std::fs::read(&active_words).expect("active words preserved"),
            b"version-2-active"
        );
        assert_eq!(
            std::fs::read(&laid_words).expect("laid-by words preserved"),
            b"version-1-laid-by"
        );
    }

    /// Nit B regression 2: `take_draft` must never cross-wire `.copy`/`.words` on a one-sided
    /// collision and must never move `.words` when laying by a `.json` draft sharing a stem.
    #[test]
    fn take_draft_never_cross_wires_copy_words_or_steals_words_for_json() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let laid = LaidBy::of_store(&layout, &store);
        let laid_drafts = laid.to.live_drafts_dir();
        let active_drafts = layout.live_drafts_dir();
        laid.make_sub(Path::new("live-drafts")).expect("make");
        std::fs::create_dir_all(&active_drafts).expect("mkdir active");

        // Case A: laid-by has cA.copy=V1 (no cA.words); active has cA.copy=V2 + cA.words=V2.
        let laid_a_copy = laid_drafts.join("cA.copy");
        let laid_a_words = laid_drafts.join("cA.words");
        let active_a_copy = active_drafts.join("cA.copy");
        let active_a_words = active_drafts.join("cA.words");
        let v1_a = sample_draft("cA", "v1");
        let v2_a = sample_draft("cA", "v2");
        std::fs::write(&laid_a_copy, &v1_a).expect("laid a copy");
        std::fs::write(&active_a_copy, &v2_a).expect("active a copy");
        std::fs::write(&active_a_words, b"words-v2-a").expect("active a words");

        assert!(!laid.take_draft(&active_a_copy).expect("case A"));
        assert!(
            !laid_a_words.exists(),
            "must not move cA.words into laid-by"
        );
        assert_eq!(std::fs::read(&laid_a_copy).expect("laid a"), v1_a);
        assert_eq!(std::fs::read(&active_a_copy).expect("active a"), v2_a);
        assert_eq!(
            std::fs::read(&active_a_words).expect("active a words intact"),
            b"words-v2-a"
        );

        // Case B: laid-by has cB.words=V1 (no cB.copy); active has cB.copy=V2 + cB.words=V2.
        let laid_b_copy = laid_drafts.join("cB.copy");
        let laid_b_words = laid_drafts.join("cB.words");
        let active_b_copy = active_drafts.join("cB.copy");
        let active_b_words = active_drafts.join("cB.words");
        let v2_b = sample_draft("cB", "v2");
        std::fs::write(&laid_b_words, b"words-v1-b").expect("laid b words");
        std::fs::write(&active_b_copy, &v2_b).expect("active b copy");
        std::fs::write(&active_b_words, b"words-v2-b").expect("active b words");

        assert!(!laid.take_draft(&active_b_copy).expect("case B"));
        assert!(!laid_b_copy.exists(), "must not move cB.copy into laid-by");
        assert_eq!(
            std::fs::read(&laid_b_words).expect("laid b words"),
            b"words-v1-b"
        );
        assert_eq!(std::fs::read(&active_b_copy).expect("active b copy"), v2_b);
        assert_eq!(
            std::fs::read(&active_b_words).expect("active b words intact"),
            b"words-v2-b"
        );

        // Case C: active `.json` shares stem with active `.copy` + `.words`.
        let shared_json = active_drafts.join("shared.json");
        let shared_copy = active_drafts.join("shared.copy");
        let shared_words = active_drafts.join("shared.words");
        std::fs::write(&shared_json, sample_draft("shared", "json")).expect("json");
        std::fs::write(&shared_copy, sample_draft("shared", "copy")).expect("copy");
        std::fs::write(&shared_words, b"copy-words").expect("words");

        assert!(laid.take_draft(&shared_json).expect("case C"));
        assert!(!shared_json.exists(), "json laid by");
        assert!(laid_drafts.join("shared.json").is_file());
        assert!(shared_copy.is_file(), "active .copy untouched");
        assert_eq!(
            std::fs::read(&shared_words).expect("active .words untouched"),
            b"copy-words"
        );
        assert!(!laid_drafts.join("shared.words").exists());
    }

    /// Medium regression: on an already-open domain with corrupt `laid-by/files-queue.json`,
    /// `clear_left`'s fast path must log and return `Ok(())` rather than locking CLI/callers out.
    #[test]
    fn clear_left_fast_path_with_corrupt_laid_by_never_locks_out_open_domain() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        assert!(store.left().expect("left").is_none());

        let laid = LaidBy::of_store(&layout, &store);
        laid.make().expect("make");
        std::fs::write(&laid.to.queue_file, b"{not valid json").expect("write corrupt");

        assert_eq!(crate::local::waiting_of_left(&layout, SERVER, DOMAIN), 1);
        crate::local::clear_left(&layout, SERVER, DOMAIN)
            .expect("fast path must not lock out an open domain on corrupt laid-by");
        assert!(
            laid.to.queue_file.is_file(),
            "corrupt laid-by file stays preserved"
        );
    }

    /// Post-stop hold snapshot preserves `held`, `unsure` (+ `seen` and `server_had` on restore),
    /// `unwalked`, `last_copy`, `own_save`, `stop_dirid:`/`stop_dirat:`, and `held_id:` across
    /// `leave()` + reboot + rejoin, normalizing `held_id:` `dev -> 0` on reboot, overriding
    /// post-stop `stop_dirid:`/`stop_dirat:` copied by `note_run`, and merging repeated departures.
    #[test]
    fn after_stop_snapshot_merges_and_normalizes_held_id_dev_across_reboot() {
        use crate::after_stop::HeldWhy;
        use crate::local::boot::seam::next_run;
        use crate::local::held::Hold;
        use crate::local::Seen;

        next_run();
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let folder = dir.path().join("drive-a");
        let other_folder = dir.path().join("drive-other");
        std::fs::create_dir_all(&folder).expect("mkdir");
        std::fs::create_dir_all(&other_folder).expect("mkdir other");
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        store.set_folder("main", &folder).expect("bind");
        store
            .set_folder("other", &other_folder)
            .expect("bind other");

        let held_seen = Seen {
            entry_id: "e-held".to_owned(),
            drive: "main".to_owned(),
            path: "a.md".to_owned(),
            content_id: "sha256:11".to_owned(),
            size: 12,
            mtime_ns: 1234,
            inode: 777,
        };
        let hold = Hold {
            file: held_seen,
            dev: 42,
            why: HeldWhy::Differs,
            failed: None,
        };
        store
            .looked_at(&[], std::slice::from_ref(&hold))
            .expect("record hold");
        store
            .set_own_save("e-own", Some("sha256:own"))
            .expect("own_save");
        // Seed an unsure row + synced materialized provenance (`server_had`), pre-stop `stop_dirid`,
        // a newer `dirid:` (to test that reboot `note_run` cannot shadow pre-stop `stop_dirid`),
        // `unwalked`, and `last_copy`.
        let stop_dirid_key = format!("stop_dirid:{SERVER}:{DOMAIN}:main:dir-1");
        let live_dirid_key = format!("dirid:{SERVER}:{DOMAIN}:main:dir-1");
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
            conn.execute(
                "INSERT INTO unsure VALUES (?1, ?2, 'e-unsure', 'main', 'u.md', 'sha256:uu', 5, '99', '888')",
                rusqlite::params![SERVER, DOMAIN],
            )
            .expect("unsure");
            conn.execute(
                "INSERT INTO materialized \
                 (server, domain, entry_id, drive, content_id, revision, at_ms, last_used_ms, \
                  synced_at_ms, local_origin, pinned, release_at_ms, size_bytes, fetch_tmp, fetch_done) \
                 VALUES (?1, ?2, 'e-unsure', 'main', 'sha256:uu', '1', 100, 100, 100, 0, 0, NULL, 5, NULL, NULL)",
                rusqlite::params![SERVER, DOMAIN],
            )
            .expect("materialized");
            conn.execute(
                "INSERT INTO unwalked VALUES (?1, ?2, 'main')",
                rusqlite::params![SERVER, DOMAIN],
            )
            .expect("unwalked");
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, 'sha256:last')",
                rusqlite::params![format!("last_copy:{SERVER}:{DOMAIN}:e-last")],
            )
            .expect("last_copy");
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, 'pre-stop-inode')",
                rusqlite::params![&stop_dirid_key],
            )
            .expect("stop_dirid");
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, 'post-stop-inode')",
                rusqlite::params![&live_dirid_key],
            )
            .expect("dirid");
        }

        // Departure 1: snapshots after-stop state into `laid-by/<hash>/after-stop.json`.
        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave 1");
        let laid = LaidBy::of_store(&layout, &store);
        assert!(laid.after_stop_path().is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(laid.after_stop_path())
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "after-stop.json must be 0o600");
        }
        assert_eq!(
            crate::local::waiting_of_left(&layout, SERVER, DOMAIN),
            0,
            "after-stop.json is not counted as an unsent put or draft"
        );
        assert!(store.holds("main").expect("holds").is_empty());
        assert!(store.unsure("main").expect("unsure").is_empty());
        assert!(!store.is_unwalked("main").expect("unwalked"));

        // Reboot while left, seed a second unwalked drive, and run a second departure to verify merge.
        next_run();
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
            conn.execute(
                "INSERT INTO unwalked VALUES (?1, ?2, 'other')",
                rusqlite::params![SERVER, DOMAIN],
            )
            .expect("unwalked other");
        }
        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave 2");

        // Rejoin in a new boot run: `note_run()` copies `post-stop-inode` into `stop_dirid:`,
        // then `restore_after_stop` restores the true `pre-stop-inode` and normalizes `dev -> 0`.
        next_run();
        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("rejoin");
        assert!(!laid.is_there(), "after-stop.json retired and dir removed");

        let reopened = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("reopen");
        let restored_holds = reopened.holds("main").expect("holds");
        assert_eq!(restored_holds.len(), 1);
        assert_eq!(restored_holds[0].file.path, "a.md");
        assert_eq!(restored_holds[0].why, HeldWhy::Differs);
        assert_eq!(reopened.unsure("main").expect("unsure").len(), 1);
        assert_eq!(
            reopened.seen("e-unsure").expect("seen").map(|s| s.path),
            Some("u.md".to_owned()),
            "matching seen row restored for unsure entry"
        );
        assert!(
            reopened
                .restored_server_had("e-unsure", "sha256:uu", 888)
                .expect("server_had"),
            "server_had provenance preserved across repeated departures"
        );
        assert!(reopened.is_unwalked("main").expect("unwalked main"));
        assert!(reopened.is_unwalked("other").expect("unwalked other"));
        assert_eq!(
            reopened.own_save("e-own").expect("own_save").as_deref(),
            Some("sha256:own")
        );
        assert_eq!(
            reopened.last_copies().expect("last_copies"),
            HashSet::from([("e-last".to_owned(), "sha256:last".to_owned())])
        );
        let remembered = reopened.remembered_holds().expect("remembered");
        assert_eq!(remembered.len(), 1);
        assert_eq!(remembered[0].inode, 777);
        assert_eq!(remembered[0].dev, 0, "dev normalized to 0 across reboot");
        let restored_stop_dirid: String = rusqlite::Connection::open(&layout.local_db)
            .expect("db")
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                rusqlite::params![&stop_dirid_key],
                |r| r.get(0),
            )
            .expect("stop_dirid restored");
        assert_eq!(
            restored_stop_dirid, "pre-stop-inode",
            "pre-stop stop_dirid must override note_run copy from left reboot"
        );
    }

    /// Malformed `after-stop.json` on rejoin marks every bound drive `unwalked`, quarantines the
    /// malformed file to `*.corrupt` (so subsequent discovery polls do not re-mark `unwalked` and
    /// subsequent `leave()`/`clear_left()` cycles do not lock out), and does not block rejoin.
    #[test]
    fn corrupt_after_stop_snapshot_marks_bound_drives_unwalked_and_preserves_laid_by() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let folder = dir.path().join("drive-main");
        std::fs::create_dir_all(&folder).expect("mkdir");
        let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        store.set_folder("main", &folder).expect("bind");

        let put = sample_put("01REQ000000000000000000099", "e99", "sha256:99", None);
        Queue::new(layout.queue_file.clone())
            .save(std::slice::from_ref(&put))
            .expect("save queue");
        crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");

        let laid = LaidBy::of_store(&layout, &store);
        std::fs::write(laid.after_stop_path(), b"{corrupt after-stop json").expect("corrupt");

        crate::local::clear_left(&layout, SERVER, DOMAIN)
            .expect("corrupt after-stop.json must not lock out rejoin");
        assert!(
            store.is_unwalked("main").expect("unwalked"),
            "bound drive marked unwalked fail-closed"
        );
        assert!(
            !laid.after_stop_path().exists(),
            "malformed after-stop.json quarantined away from active name"
        );
        let quarantined: Vec<_> = files_in(&laid.dir)
            .expect("list laid dir")
            .into_iter()
            .filter(|p| has_ending(p, "corrupt"))
            .collect();
        assert_eq!(
            quarantined.len(),
            1,
            "corrupt bytes preserved for forensics"
        );
        assert_eq!(
            std::fs::read(&quarantined[0]).expect("read corrupt"),
            b"{corrupt after-stop json"
        );
        assert_eq!(
            Queue::new(layout.queue_file.clone())
                .load_raw()
                .expect("queue")
                .len(),
            1,
            "put returned to queue while bound drive stays unwalked"
        );

        // Simulate post-stop walk finishing (`unwalked` cleared), then a subsequent discovery poll
        // calling `clear_left()`: must NOT re-mark `main` unwalked.
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
            conn.execute(
                "DELETE FROM unwalked WHERE server = ?1 AND domain = ?2",
                rusqlite::params![SERVER, DOMAIN],
            )
            .expect("clear unwalked");
        }
        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("second clear_left poll");
        assert!(
            !store.is_unwalked("main").expect("still walked"),
            "discovery poll must not re-mark unwalked after quarantine"
        );

        // Even if a fresh corrupt `after-stop.json` appears before the next `leave()`, departure
        // and rejoin must succeed without permanent lockout and preserve `unwalked`.
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
            conn.execute(
                "INSERT INTO unwalked VALUES (?1, ?2, 'main')",
                rusqlite::params![SERVER, DOMAIN],
            )
            .expect("seed unwalked");
        }
        std::fs::write(laid.after_stop_path(), b"{corrupt again").expect("corrupt 2");
        crate::local::leave(&layout, SERVER, DOMAIN).expect("subsequent leave succeeds");
        assert!(
            laid.after_stop_path().is_file(),
            "fresh valid snapshot written"
        );
        crate::local::clear_left(&layout, SERVER, DOMAIN).expect("subsequent rejoin succeeds");
        assert!(store.is_unwalked("main").expect("unwalked preserved"));
    }

    /// Rejoin never opens a domain fail-open when `laid-by/` is symlinked or `lay_by_late` fails
    /// on an unreadable active queue: symlinks keep `left` set, and `restore_after_stop` runs
    /// before `lay_by_late` so holds still restore even when queue/draft handling fails.
    #[test]
    fn rejoin_never_opens_fail_open_on_symlink_or_failed_lay_by_late() {
        use crate::after_stop::HeldWhy;
        use crate::local::held::Hold;
        use crate::local::Seen;

        // Case A: `lay_by_late` fails (unreadable active `files-queue.json`) while a valid
        // `after-stop.json` waits -> holds are still restored and retired before `left` clears.
        {
            let dir = tempfile::tempdir().expect("dir");
            let layout = Layout::under(&dir.path().join("state"));
            let folder = dir.path().join("drive-main");
            std::fs::create_dir_all(&folder).expect("mkdir");
            let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
            store.set_folder("main", &folder).expect("bind");

            let hold = Hold {
                file: Seen {
                    entry_id: "e-h".to_owned(),
                    drive: "main".to_owned(),
                    path: "a.md".to_owned(),
                    content_id: "sha256:aa".to_owned(),
                    size: 4,
                    mtime_ns: 10,
                    inode: 11,
                },
                dev: 1,
                why: HeldWhy::Differs,
                failed: None,
            };
            store
                .looked_at(&[], std::slice::from_ref(&hold))
                .expect("hold");
            crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");
            let laid = LaidBy::of_store(&layout, &store);
            assert!(laid.after_stop_path().is_file());

            // Plant an unreadable active queue so `lay_by_late` fails during rejoin.
            std::fs::create_dir_all(&layout.queue_file).expect("dir at queue_file");

            crate::local::clear_left(&layout, SERVER, DOMAIN)
                .expect("rejoin stays non-fatal on bad active queue once after-stop restored");
            assert!(
                !laid.after_stop_path().exists(),
                "after-stop.json retired before left cleared"
            );
            assert_eq!(
                store.holds("main").expect("holds").len(),
                1,
                "post-stop hold restored despite lay_by_late failure"
            );
        }

        // Case B: symlinked `laid-by/<hash>` directory must fail closed and keep `left` set.
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().expect("dir");
            let layout = Layout::under(&dir.path().join("state"));
            let folder = dir.path().join("drive-main");
            std::fs::create_dir_all(&folder).expect("mkdir");
            let store = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
            store.set_folder("main", &folder).expect("bind");
            crate::local::leave(&layout, SERVER, DOMAIN).expect("leave");

            let laid = LaidBy::of_store(&layout, &store);
            let outside = dir.path().join("outside");
            std::fs::create_dir_all(&outside).expect("outside");
            std::fs::create_dir_all(laid.from_state.join(LAID_BY)).expect("laid root");
            std::os::unix::fs::symlink(&outside, &laid.dir).expect("symlink domain dir");

            assert!(
                crate::local::clear_left(&layout, SERVER, DOMAIN).is_err(),
                "symlinked laid-by dir must fail rejoin"
            );
            assert!(
                store.left().expect("left").is_some(),
                "left marker must stay set on symlinked laid-by dir"
            );
            assert!(
                store.is_unwalked("main").expect("unwalked"),
                "bound drive marked unwalked fail-closed"
            );
        }
    }
}
