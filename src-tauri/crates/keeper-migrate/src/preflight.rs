//! Fail-early migration preflight (Story 3.1: `E03-REQ-03`, `INV-1`, `INV-2`,
//! `INV-5`, Screens #28 and #30).
//!
//! Strictly separates **blockers** (stop the plan with zero copying) from
//! **warnings** (informational risks shown to the owner before confirmation):
//! - Unknown file or unexpected symlink inside `data_dir` (against `STORES`) -> Blocker.
//! - Open file / memory map / working directory / held `flock` in `data_dir` or
//!   bound drives by another process (with program name) -> Blocker.
//! - Insufficient disk space (`space.rs`: `+10% + 1 GiB`) -> Blocker.
//! - Missing journal beside encrypted stores, or corrupt/foreign journal -> Blocker.
//! - Older keeper config/build risk (e.g. `~/.keeper/*.toml` setting `agents.server_url`) -> Blocker.
//! - Btrfs/ZFS snapshots (or unreadable snapshot dir), unencrypted swap, and
//!   unencrypted hibernation -> Warnings only.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use keeper_daemon_api::manifest::{
    find_sqlite_sidecar_owner, find_store, is_managed_tree_root, pattern_covers, Close, Kind,
    Store, STORES,
};
use keeper_paths::protection::envelope_folder;

use crate::journal::{Direction, JournalStore, MigrationRunLock};
use crate::space::{
    calculate_space, relative_slash, strip_sqlite_sidecar, ExtraRoots, FsSpaceProbe,
    SpaceBreakdown, SpaceProbe,
};

/// How another process is holding a store open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderKind {
    OpenFile,
    MemoryMapped,
    WorkingDir,
    FileLock,
}

/// One external process reference found by preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenHolder {
    pub pid: Option<u32>,
    pub program: String,
    pub path: PathBuf,
    pub kind: HolderKind,
}

/// Snapshot backend detected on Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotBackend {
    Btrfs,
    Zfs,
}

/// Blocking precondition failure (Screen #30): any non-empty blocker list
/// refuses the migration before a single byte is copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightBlocker {
    UnknownStore {
        relative_path: String,
    },
    OrphanedSidecar {
        relative_path: String,
    },
    UnexpectedSymlink {
        relative_path: String,
    },
    UnreadablePath {
        path: PathBuf,
        reason: String,
    },
    StoreHeldOpen(OpenHolder),
    HolderScanIncomplete {
        unreadable_same_uid: usize,
        proc_errors: usize,
    },
    InsufficientSpace {
        root: PathBuf,
        needed_bytes: u64,
        free_bytes: u64,
        shortfall_bytes: u64,
    },
    OlderKeeperCanStart {
        paths: Vec<PathBuf>,
        reason: String,
    },
    JournalRefused {
        reason: String,
    },
    CorruptQueue {
        path: PathBuf,
        reason: String,
    },
}

/// Non-blocking informational warning shown to the owner (Screen #28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightWarning {
    OldSnapshots {
        backend: SnapshotBackend,
        count: usize,
        latest_label: Option<String>,
        root: PathBuf,
    },
    SnapshotsUnavailable {
        backend: SnapshotBackend,
        root: PathBuf,
        reason: String,
    },
    UnencryptedSwap {
        devices: Vec<String>,
    },
    UnencryptedHibernation {
        resume_target: String,
    },
}

/// Classified stores discovered under `data_dir` during preflight.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanInventory {
    /// Convertible `Close::Database` paths relative to `data_dir` (excludes
    /// derived `*.search` and `private.db`).
    pub convertible_databases: Vec<String>,
    /// Derived `Close::Database` paths (`*.search`, `private.db`) skipped per AD-23.
    pub skipped_derived_databases: Vec<String>,
    /// Convertible `Close::Sealed` paths relative to `data_dir`.
    pub sealed_files: Vec<String>,
    /// Convertible `Close::Folder` entries relative to `data_dir`.
    pub folder_entries: Vec<String>,
    /// Lock files found under `data_dir`.
    pub lock_files: Vec<PathBuf>,
}

/// Complete preflight output (Screen #28 + Screen #30).
#[derive(Debug, Clone)]
pub struct PreflightReport {
    pub blockers: Vec<PreflightBlocker>,
    pub warnings: Vec<PreflightWarning>,
    pub space: SpaceBreakdown,
    pub inventory: PlanInventory,
}

impl PreflightReport {
    /// Whether the migration may proceed (`blockers.is_empty()`).
    #[must_use]
    pub fn may_proceed(&self) -> bool {
        self.blockers.is_empty()
    }
}

/// Configuration for [`run_preflight`].
#[derive(Debug, Clone)]
pub struct PreflightConfig {
    pub data_dir: PathBuf,
    pub direction: Direction,
    pub extra_roots: ExtraRoots,
    /// Optional `~/.keeper` directory to inspect for `agents.server_url` overrides (AD-22).
    pub user_keeper_dir: Option<PathBuf>,
    /// Optional directories containing older keeper builds (e.g. `before-*`) to flag.
    pub older_build_dirs: Vec<PathBuf>,
    /// PIDs intentionally excluded from open-handle checks (e.g. current process or parent harness).
    pub skip_pids: Vec<u32>,
    /// When `true`, skip the "missing journal beside encrypted stores" check (e.g. when
    /// resuming an already-verified journal).
    pub resuming_verified_journal: bool,
}

impl PreflightConfig {
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>, direction: Direction) -> Self {
        Self {
            data_dir: data_dir.into(),
            direction,
            extra_roots: ExtraRoots::default(),
            user_keeper_dir: None,
            older_build_dirs: Vec::new(),
            skip_pids: Vec::new(),
            resuming_verified_journal: false,
        }
    }
}

/// Injectable system-environment facts so warning probes and `/proc` scanning
/// are deterministically unit-testable on every platform.
pub trait EnvironmentProbe {
    fn scan_open_holders(&self, watch_roots: &[PathBuf], skip_pids: &[u32]) -> HolderScan;
    fn collect_warnings(&self, watch_roots: &[PathBuf]) -> Vec<PreflightWarning>;
}

/// Result of scanning OS process tables for open handles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HolderScan {
    pub holders: Vec<OpenHolder>,
    pub unreadable_same_uid: usize,
    pub proc_errors: usize,
    pub proc_unreadable: bool,
}

impl HolderScan {
    #[must_use]
    pub fn is_incomplete(&self) -> bool {
        self.proc_unreadable || self.unreadable_same_uid > 0 || self.proc_errors > 0
    }
}

/// Real OS environment probe (Linux `/proc`, `/sys/power`, `/proc/swaps`,
/// `/proc/self/mountinfo`; clean no-op stubs on non-Linux).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemEnvironmentProbe;

impl EnvironmentProbe for SystemEnvironmentProbe {
    fn scan_open_holders(&self, watch_roots: &[PathBuf], skip_pids: &[u32]) -> HolderScan {
        #[cfg(target_os = "linux")]
        {
            linux_proc::scan_proc_root(Path::new("/proc"), watch_roots, skip_pids)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (watch_roots, skip_pids);
            // Fail closed on platforms without an implemented open-holder probe
            // rather than falsely reporting zero open handles.
            HolderScan {
                proc_unreadable: true,
                ..HolderScan::default()
            }
        }
    }

    fn collect_warnings(&self, watch_roots: &[PathBuf]) -> Vec<PreflightWarning> {
        #[cfg(target_os = "linux")]
        {
            linux_warnings::collect_system_warnings(watch_roots)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = watch_roots;
            Vec::new()
        }
    }
}

/// Runs the full Story 3.1 preflight using real filesystem and OS probes.
pub fn run_preflight(config: &PreflightConfig) -> PreflightReport {
    run_preflight_with_lock(config, None, &FsSpaceProbe, &SystemEnvironmentProbe)
}

/// Runs the full Story 3.1 preflight with injectable space and environment probes.
pub fn run_preflight_with(
    config: &PreflightConfig,
    space_probe: &dyn SpaceProbe,
    env_probe: &dyn EnvironmentProbe,
) -> PreflightReport {
    run_preflight_with_lock(config, None, space_probe, env_probe)
}

/// Runs the full Story 3.1 preflight while optionally recognizing this
/// process's own [`MigrationRunLock`] (verified against `config.data_dir`'s
/// canonical `protection/` folder) so preflight does not false-positive on its
/// own `protection/migration.lock`.
pub fn run_preflight_with_lock(
    config: &PreflightConfig,
    held_lock: Option<&MigrationRunLock>,
    space_probe: &dyn SpaceProbe,
    env_probe: &dyn EnvironmentProbe,
) -> PreflightReport {
    let mut blockers = Vec::new();
    let mut inventory = PlanInventory::default();

    // 1. Journal standing check (missing journal beside encrypted stores, or corrupt/foreign).
    if !config.resuming_verified_journal {
        let store = JournalStore::new(&config.data_dir);
        match store.read_raw() {
            Ok(Some(_)) => {
                // Existing journal present when starting fresh: caller must verify & resume it
                // rather than silently starting over.
                blockers.push(PreflightBlocker::JournalRefused {
                    reason: "an existing migration journal is present; verify and resume or abort it first".to_owned(),
                });
            }
            Ok(None) => {
                if let Err(err) = store.check_absent_journal_for_new_run(config.direction) {
                    blockers.push(PreflightBlocker::JournalRefused {
                        reason: err.to_string(),
                    });
                }
            }
            Err(err) => {
                blockers.push(PreflightBlocker::JournalRefused {
                    reason: err.to_string(),
                });
            }
        }
    }

    // 2. Exhaustive data_dir inventory walk against STORES (every unknown file blocks!).
    match std::fs::symlink_metadata(&config.data_dir) {
        Ok(meta) if meta.file_type().is_dir() => {
            walk_inventory(
                &config.data_dir,
                &config.data_dir,
                config.direction,
                &mut inventory,
                &mut blockers,
            );
        }
        Ok(meta) if meta.file_type().is_symlink() => {
            blockers.push(PreflightBlocker::UnexpectedSymlink {
                relative_path: config.data_dir.display().to_string(),
            });
        }
        Ok(_) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path: config.data_dir.clone(),
                reason: "data directory is not a directory".to_owned(),
            });
        }
        Err(err) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path: config.data_dir.clone(),
                reason: err.to_string(),
            });
        }
    }

    // 3. Second-process open handles (/proc on Linux) + non-blocking flock probes.
    let mut watch_roots = vec![config.data_dir.clone()];
    watch_roots.extend(config.extra_roots.drive_folders.iter().cloned());
    watch_roots.extend(config.extra_roots.recording_dirs.iter().cloned());

    let protection_dir = envelope_folder(&config.data_dir);

    let mut held_by_lock = false;
    for lock_path in &inventory.lock_files {
        if held_lock.is_some_and(|lock| lock.matches_lock_path(&protection_dir, lock_path)) {
            continue;
        }
        match probe_file_lock(lock_path) {
            Ok(Some(holder)) => {
                held_by_lock = true;
                blockers.push(PreflightBlocker::StoreHeldOpen(holder));
            }
            Ok(None) => {}
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path: lock_path.clone(),
                    reason: err.to_string(),
                });
            }
        }
    }

    let proc_scan = env_probe.scan_open_holders(&watch_roots, &config.skip_pids);
    for holder in proc_scan.holders.iter().cloned() {
        blockers.push(PreflightBlocker::StoreHeldOpen(holder));
    }
    if proc_scan.is_incomplete() && proc_scan.holders.is_empty() && !held_by_lock {
        blockers.push(PreflightBlocker::HolderScanIncomplete {
            unreadable_same_uid: proc_scan.unreadable_same_uid,
            proc_errors: proc_scan.proc_errors,
        });
    }

    // 4. Older-keeper hazard check (AD-22 / Review 3 B-4).
    check_older_keepers(config, &mut blockers);

    // 5. Disk space calculation & check (`space.rs`).
    let space = match calculate_space(
        &config.data_dir,
        config.direction,
        &config.extra_roots,
        space_probe,
    ) {
        Ok(breakdown) => {
            for pool in &breakdown.pools {
                if pool.shortfall_bytes > 0 {
                    blockers.push(PreflightBlocker::InsufficientSpace {
                        root: pool.root.clone(),
                        needed_bytes: pool.needed_bytes,
                        free_bytes: pool.free_bytes,
                        shortfall_bytes: pool.shortfall_bytes,
                    });
                }
            }
            breakdown
        }
        Err(crate::space::SpaceError::CorruptQueue { path, reason }) => {
            blockers.push(PreflightBlocker::CorruptQueue { path, reason });
            SpaceBreakdown::default()
        }
        Err(crate::space::SpaceError::UnexpectedSymlink { path }) => {
            let rel = if path.starts_with(&config.data_dir) {
                relative_slash(&config.data_dir, &path)
            } else {
                path.display().to_string()
            };
            let blocker = PreflightBlocker::UnexpectedSymlink { relative_path: rel };
            if !blockers.contains(&blocker) {
                blockers.push(blocker);
            }
            SpaceBreakdown::default()
        }
        Err(crate::space::SpaceError::Overflow { path }) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path,
                reason: "size calculation overflow".to_owned(),
            });
            SpaceBreakdown::default()
        }
        Err(crate::space::SpaceError::Io { path, source }) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path,
                reason: source.to_string(),
            });
            SpaceBreakdown::default()
        }
    };

    // 6. Informational warnings (Screen #28 — never added to blockers).
    let warnings = env_probe.collect_warnings(&watch_roots);

    inventory.convertible_databases.sort();
    inventory.skipped_derived_databases.sort();
    inventory.sealed_files.sort();
    inventory.folder_entries.sort();

    PreflightReport {
        blockers,
        warnings,
        space,
        inventory,
    }
}

fn matches_sealed_kseal(relative: &str) -> Option<&'static Store> {
    let base = relative
        .strip_suffix(".kseal.new")
        .or_else(|| relative.strip_suffix(".kseal"))?;
    STORES
        .iter()
        .find(|store| store.close == Close::Sealed && pattern_covers(store.path, base, false))
}

fn is_known_entry(relative: &str, directory: bool, direction: Direction) -> Option<&'static Store> {
    if let Some(store) = find_store(relative, directory) {
        return Some(store);
    }
    if !directory {
        if let Some(owner) = find_sqlite_sidecar_owner(relative) {
            return Some(owner);
        }
        if matches!(direction, Direction::Back | Direction::RotateRoot) {
            if let Some(store) = matches_sealed_kseal(relative) {
                return Some(store);
            }
        }
    }
    None
}

fn walk_inventory(
    root: &Path,
    dir: &Path,
    direction: Direction,
    inventory: &mut PlanInventory,
    blockers: &mut Vec<PreflightBlocker>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path: dir.to_path_buf(),
                reason: err.to_string(),
            });
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path: dir.to_path_buf(),
                    reason: err.to_string(),
                });
                return;
            }
        };
        let path = entry.path();
        let rel = relative_slash(root, &path);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            blockers.push(PreflightBlocker::UnexpectedSymlink { relative_path: rel });
            continue;
        }
        let is_dir = meta.file_type().is_dir();
        let Some(store) = is_known_entry(&rel, is_dir, direction) else {
            blockers.push(PreflightBlocker::UnknownStore { relative_path: rel });
            continue;
        };
        if is_dir {
            if is_managed_tree_root(store, &rel) {
                if store.close == Close::Database {
                    // Matrix SDK store directory (`accounts/*/sdk/`, `agents/*/sdk/`):
                    // list every `.sqlite3` database inside and reject unknown files.
                    collect_sdk_databases(root, &path, inventory, blockers);
                } else if !store.can_rebuild() && store.close == Close::Sealed {
                    // Managed sealed directory trees (`*.settings/`, `*.files/plans/`):
                    // inventory every regular file inside and reject symlinks/unreadable paths.
                    collect_sealed_tree_files(root, &path, inventory, blockers);
                } else if !store.can_rebuild() && store.close == Close::Folder {
                    inventory.folder_entries.push(rel);
                }
            } else {
                walk_inventory(root, &path, direction, inventory, blockers);
            }
            continue;
        }
        if !meta.file_type().is_file() {
            blockers.push(PreflightBlocker::UnknownStore { relative_path: rel });
            continue;
        }
        if store.kind == Kind::Lock {
            inventory.lock_files.push(path);
            continue;
        }
        // SQLite sidecars are valid ONLY beside an existing regular base database;
        // orphaned `-wal`/`-shm`/`-journal` files block fail-closed.
        if find_sqlite_sidecar_owner(&rel).is_some() {
            let base_rel = strip_sqlite_sidecar(&rel);
            let base_path = root.join(base_rel);
            let base_ok =
                std::fs::symlink_metadata(&base_path).is_ok_and(|m| m.file_type().is_file());
            if !base_ok {
                blockers.push(PreflightBlocker::OrphanedSidecar { relative_path: rel });
            }
            continue;
        }
        match store.close {
            Close::Database => {
                if store.can_rebuild() {
                    inventory.skipped_derived_databases.push(rel);
                } else {
                    inventory.convertible_databases.push(rel);
                }
            }
            Close::Sealed => {
                if !store.can_rebuild() {
                    inventory.sealed_files.push(rel);
                }
            }
            Close::Folder => {
                if !store.can_rebuild() {
                    inventory.folder_entries.push(rel);
                }
            }
            Close::Plain(_) => {}
        }
    }
}

fn collect_sdk_databases(
    root: &Path,
    dir: &Path,
    inventory: &mut PlanInventory,
    blockers: &mut Vec<PreflightBlocker>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path: dir.to_path_buf(),
                reason: err.to_string(),
            });
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path: dir.to_path_buf(),
                    reason: err.to_string(),
                });
                return;
            }
        };
        let path = entry.path();
        let rel = relative_slash(root, &path);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            blockers.push(PreflightBlocker::UnexpectedSymlink { relative_path: rel });
            continue;
        }
        if meta.file_type().is_dir() {
            collect_sdk_databases(root, &path, inventory, blockers);
            continue;
        }
        if !meta.file_type().is_file() {
            blockers.push(PreflightBlocker::UnknownStore { relative_path: rel });
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            blockers.push(PreflightBlocker::UnknownStore { relative_path: rel });
            continue;
        };
        if name.ends_with(".sqlite3") || name.ends_with(".sqlite") || name.ends_with(".db") {
            inventory.convertible_databases.push(rel);
        } else if let Some(base_name) = ["-wal", "-shm", "-journal"]
            .iter()
            .find_map(|s| name.strip_suffix(s))
        {
            let is_db_base = base_name.ends_with(".sqlite3")
                || base_name.ends_with(".sqlite")
                || base_name.ends_with(".db");
            let base_exists = is_db_base
                && std::fs::symlink_metadata(dir.join(base_name))
                    .is_ok_and(|m| m.file_type().is_file());
            if !base_exists {
                blockers.push(PreflightBlocker::OrphanedSidecar { relative_path: rel });
            }
        } else {
            blockers.push(PreflightBlocker::UnknownStore { relative_path: rel });
        }
    }
}

fn collect_sealed_tree_files(
    root: &Path,
    dir: &Path,
    inventory: &mut PlanInventory,
    blockers: &mut Vec<PreflightBlocker>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            blockers.push(PreflightBlocker::UnreadablePath {
                path: dir.to_path_buf(),
                reason: err.to_string(),
            });
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path: dir.to_path_buf(),
                    reason: err.to_string(),
                });
                return;
            }
        };
        let path = entry.path();
        let rel = relative_slash(root, &path);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path,
                    reason: err.to_string(),
                });
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            blockers.push(PreflightBlocker::UnexpectedSymlink { relative_path: rel });
            continue;
        }
        if meta.file_type().is_dir() {
            collect_sealed_tree_files(root, &path, inventory, blockers);
        } else if meta.file_type().is_file() {
            inventory.sealed_files.push(rel);
        } else {
            blockers.push(PreflightBlocker::UnknownStore { relative_path: rel });
        }
    }
}

/// Non-blocking `flock` probe on an existing lock file (zero `unsafe`).
/// Fails closed on any lock-probe error (including `ENOLCK`/`ENOSYS`).
fn probe_file_lock(path: &Path) -> io::Result<Option<OpenHolder>> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = match opts.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(None)
        }
        Err(TryLockError::WouldBlock) => {
            let line = read_lock_holder_line(&file);
            let (program, pid) = parse_holder_line(&line);
            Ok(Some(OpenHolder {
                pid,
                program,
                path: path.to_path_buf(),
                kind: HolderKind::FileLock,
            }))
        }
        Err(TryLockError::Error(err)) => Err(err),
    }
}

fn read_lock_holder_line(file: &File) -> String {
    use std::io::Read as _;
    let mut buf = [0_u8; 256];
    let mut handle = file;
    match handle.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n])
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned(),
        Err(_) => String::new(),
    }
}

fn parse_holder_line(line: &str) -> (String, Option<u32>) {
    if line.is_empty() {
        return ("another keeper process".to_owned(), None);
    }
    if let Some((name, rest)) = line.split_once(", pid ") {
        let pid = rest
            .split_whitespace()
            .next()
            .and_then(|digits| digits.parse::<u32>().ok());
        return (name.trim().to_owned(), pid);
    }
    (line.to_owned(), None)
}

fn check_older_keepers(config: &PreflightConfig, blockers: &mut Vec<PreflightBlocker>) {
    // 1. `~/.keeper/*.toml` setting `agents.server_url` lets an older keeper
    //    bypass `keeper.db` (AD-22, Review 3 B-4). Fail closed on any I/O error
    //    reading the directory or its `.toml` files (only `NotFound` is benign).
    if let Some(user_dir) = &config.user_keeper_dir {
        match std::fs::read_dir(user_dir) {
            Ok(entries) => {
                let mut offenders = Vec::new();
                for entry_res in entries {
                    let entry = match entry_res {
                        Ok(entry) => entry,
                        Err(err) => {
                            blockers.push(PreflightBlocker::UnreadablePath {
                                path: user_dir.clone(),
                                reason: err.to_string(),
                            });
                            continue;
                        }
                    };
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                        continue;
                    }
                    match std::fs::read_to_string(&path) {
                        Ok(text) => {
                            if toml_sets_agents_server_url(&text) {
                                offenders.push(path);
                            }
                        }
                        Err(err) => {
                            blockers.push(PreflightBlocker::UnreadablePath {
                                path,
                                reason: err.to_string(),
                            });
                        }
                    }
                }
                if !offenders.is_empty() {
                    offenders.sort();
                    blockers.push(PreflightBlocker::OlderKeeperCanStart {
                        paths: offenders,
                        reason: "configuration file sets agents.server_url, which can bypass keeper.db in older builds".to_owned(),
                    });
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path: user_dir.clone(),
                    reason: err.to_string(),
                });
            }
        }
    }

    // 2. Explicit older-build directories (e.g. kept `before-*` binaries).
    let mut old_builds = Vec::new();
    for dir in &config.older_build_dirs {
        match std::fs::read_dir(dir) {
            Ok(entries) => {
                for entry_res in entries {
                    match entry_res {
                        Ok(entry) => {
                            let name = entry.file_name();
                            if name.to_string_lossy().starts_with("before-") {
                                old_builds.push(entry.path());
                            }
                        }
                        Err(err) => {
                            blockers.push(PreflightBlocker::UnreadablePath {
                                path: dir.clone(),
                                reason: err.to_string(),
                            });
                        }
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                blockers.push(PreflightBlocker::UnreadablePath {
                    path: dir.clone(),
                    reason: err.to_string(),
                });
            }
        }
    }
    if !old_builds.is_empty() {
        old_builds.sort();
        blockers.push(PreflightBlocker::OlderKeeperCanStart {
            paths: old_builds,
            reason:
                "older keeper binaries are still installed and could start against encrypted data"
                    .to_owned(),
        });
    }
}

/// Detects `agents.server_url = ...` or `[agents] ... server_url = ...` in a
/// TOML file without requiring a full TOML parser dependency in `keeper-migrate`.
#[must_use]
pub fn toml_sets_agents_server_url(text: &str) -> bool {
    let mut in_agents_table = false;
    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = line.trim_matches(|c| c == '[' || c == ']').trim();
            in_agents_table = section == "agents";
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim().trim_matches('"');
            let val = val.trim();
            if val.is_empty() || val == "\"\"" {
                continue;
            }
            if key == "agents.server_url" || (in_agents_table && key == "server_url") {
                return true;
            }
        }
    }
    false
}

/// Pure parser for `/proc/swaps` (testable on every OS). Ignores in-RAM zram
/// devices and encrypted dm-crypt devices (where `is_encrypted_device` returns
/// `true`).
#[must_use]
pub fn parse_unencrypted_swaps(
    proc_swaps: &str,
    mut is_encrypted_device: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut unencrypted = Vec::new();
    for line in proc_swaps.lines().skip(1) {
        let Some(filename) = line.split_whitespace().next() else {
            continue;
        };
        if filename.is_empty() {
            continue;
        }
        if filename.starts_with("/dev/zram") {
            continue;
        }
        if is_encrypted_device(filename) {
            continue;
        }
        unencrypted.push(filename.to_owned());
    }
    unencrypted
}

/// Pure parser for Linux hibernation risk (`/sys/power/state`, `/sys/power/disk`,
/// `/proc/cmdline`), testable on every OS.
#[must_use]
pub fn parse_unencrypted_hibernation(
    power_state: &str,
    power_disk: &str,
    cmdline: &str,
    mut is_encrypted_device: impl FnMut(&str) -> bool,
) -> Option<String> {
    let supports_disk = power_state.split_whitespace().any(|w| w == "disk");
    if !supports_disk || power_disk.contains("[disabled]") {
        return None;
    }
    let resume = cmdline
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("resume="))?;
    if resume.is_empty() || is_encrypted_device(resume) {
        return None;
    }
    Some(resume.to_owned())
}

/// Pure parser for `/proc/self/mountinfo` finding the longest matching mount
/// point and its filesystem type for `target`.
#[must_use]
pub fn find_mount_fs_type(mountinfo: &str, target: &Path) -> Option<(PathBuf, String)> {
    let mut best: Option<(usize, PathBuf, String)> = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut left_fields = left.split_whitespace();
        let _mnt_id = left_fields.next()?;
        let _parent_id = left_fields.next()?;
        let _major_minor = left_fields.next()?;
        let _root = left_fields.next()?;
        let mount_point_raw = left_fields.next()?;
        let mount_point = PathBuf::from(unescape_mountinfo(mount_point_raw));
        if target != mount_point && !target.starts_with(&mount_point) {
            continue;
        }
        let fs_type = right.split_whitespace().next()?.to_owned();
        let len = mount_point.as_os_str().len();
        if best.as_ref().is_none_or(|(best_len, _, _)| len > *best_len) {
            best = Some((len, mount_point, fs_type));
        }
    }
    best.map(|(_, mp, fs)| (mp, fs))
}

fn unescape_mountinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            if let Ok(oct) = std::str::from_utf8(&bytes[i + 1..i + 4]) {
                if let Ok(val) = u8::from_str_radix(oct, 8) {
                    out.push(char::from(val));
                    i += 4;
                    continue;
                }
            }
        }
        out.push(char::from(bytes[i]));
        i += 1;
    }
    out
}

/// Pure helper extracting the latest `<date>...</date>` label from Snapper
/// `info.xml` texts.
#[must_use]
pub fn parse_snapper_date(info_xml: &str) -> Option<String> {
    let start = info_xml.find("<date>")? + "<date>".len();
    let rest = &info_xml[start..];
    let end = rest.find("</date>")?;
    let trimmed = rest[..end].trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Linux `/proc` open-handle scanner (zero `unsafe`, mirrors
/// `keeper-key/src/folder.rs` `scan_proc_root`).
#[cfg(target_os = "linux")]
pub mod linux_proc {
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::fs;
    use std::io;
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    use std::os::unix::fs::MetadataExt as _;
    use std::path::{Path, PathBuf};

    use rustix::io::Errno;
    use rustix::process::geteuid;

    use super::{HolderKind, HolderScan, OpenHolder};

    pub fn scan_proc_root(
        proc_root: &Path,
        watch_roots: &[PathBuf],
        skip_pids: &[u32],
    ) -> HolderScan {
        let own = std::process::id();
        let own_uid = geteuid().as_raw();
        let canonical_roots: Vec<PathBuf> = watch_roots
            .iter()
            .map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.clone()))
            .collect();
        let mut scan = HolderScan::default();
        let Ok(proc_dir) = fs::read_dir(proc_root) else {
            scan.proc_unreadable = true;
            return scan;
        };
        for entry_res in proc_dir {
            let entry = match entry_res {
                Ok(entry) => entry,
                Err(err) => {
                    if is_inspection_denial(&err) {
                        scan.proc_errors += 1;
                    }
                    continue;
                }
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if pid == own || skip_pids.contains(&pid) {
                continue;
            }
            let proc_pid = entry.path();
            let same_uid = match fs::symlink_metadata(&proc_pid) {
                Ok(meta) => meta.uid() == own_uid,
                Err(err) => {
                    if is_inspection_denial(&err) {
                        scan.proc_errors += 1;
                    }
                    continue;
                }
            };
            let comm = fs::read_to_string(proc_pid.join("comm"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            let mut denied_here = false;

            // 1. Working directory
            match fs::read_link(proc_pid.join("cwd")) {
                Ok(cwd) => {
                    if inside_any(&cwd, &canonical_roots) {
                        scan.holders.push(OpenHolder {
                            pid: Some(pid),
                            program: comm.clone(),
                            kind: HolderKind::WorkingDir,
                            path: cwd,
                        });
                    }
                }
                Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
                Err(_) => {}
            }

            // 2. Open file descriptors
            match fs::read_dir(proc_pid.join("fd")) {
                Ok(fds) => {
                    let mut seen = HashSet::new();
                    for fd_res in fds {
                        let fd = match fd_res {
                            Ok(fd) => fd,
                            Err(err) => {
                                if same_uid && is_inspection_denial(&err) {
                                    denied_here = true;
                                }
                                continue;
                            }
                        };
                        match fs::read_link(fd.path()) {
                            Ok(target) => {
                                let clean = strip_deleted(&target);
                                if inside_any(&clean, &canonical_roots)
                                    && seen.insert(clean.clone())
                                {
                                    scan.holders.push(OpenHolder {
                                        pid: Some(pid),
                                        program: comm.clone(),
                                        kind: HolderKind::OpenFile,
                                        path: clean,
                                    });
                                }
                            }
                            Err(err) if same_uid && is_inspection_denial(&err) => {
                                denied_here = true;
                            }
                            Err(_) => {}
                        }
                    }
                }
                Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
                Err(_) => {}
            }

            // 3. Memory-mapped files
            match fs::read_to_string(proc_pid.join("maps")) {
                Ok(maps) => {
                    let mut seen = HashSet::new();
                    for line in maps.lines() {
                        if let Some(mapped) = parse_maps_path(line) {
                            let clean = strip_deleted(Path::new(mapped));
                            if inside_any(&clean, &canonical_roots) && seen.insert(clean.clone()) {
                                scan.holders.push(OpenHolder {
                                    pid: Some(pid),
                                    program: comm.clone(),
                                    kind: HolderKind::MemoryMapped,
                                    path: clean,
                                });
                            }
                        }
                    }
                }
                Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
                Err(_) => {}
            }

            if denied_here {
                scan.unreadable_same_uid += 1;
            }
        }
        scan
    }

    fn is_inspection_denial(err: &io::Error) -> bool {
        !matches!(err.kind(), io::ErrorKind::NotFound)
            && err.raw_os_error() != Some(Errno::SRCH.raw_os_error())
    }

    fn inside_any(path: &Path, roots: &[PathBuf]) -> bool {
        roots
            .iter()
            .any(|root| path == root || path.starts_with(root))
    }

    fn strip_deleted(path: &Path) -> PathBuf {
        let bytes = path.as_os_str().as_bytes();
        if let Some(stripped) = bytes.strip_suffix(b" (deleted)") {
            PathBuf::from(OsString::from_vec(stripped.to_vec()))
        } else {
            path.to_path_buf()
        }
    }

    fn parse_maps_path(line: &str) -> Option<&str> {
        let mut parts = line.splitn(6, ' ');
        for _ in 0..5 {
            let _ = parts.next()?;
        }
        let rest = parts.next()?.trim_start();
        (!rest.is_empty() && rest.starts_with('/')).then_some(rest)
    }
}

#[cfg(target_os = "linux")]
mod linux_warnings {
    use std::collections::HashSet;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};

    use super::{
        find_mount_fs_type, parse_snapper_date, parse_unencrypted_hibernation,
        parse_unencrypted_swaps, PreflightWarning, SnapshotBackend,
    };

    pub(super) fn collect_system_warnings(watch_roots: &[PathBuf]) -> Vec<PreflightWarning> {
        let mut warnings = Vec::new();

        // 1. Unencrypted swap
        if let Ok(swaps) = fs::read_to_string("/proc/swaps") {
            let plain = parse_unencrypted_swaps(&swaps, is_dm_crypt_device);
            if !plain.is_empty() {
                warnings.push(PreflightWarning::UnencryptedSwap { devices: plain });
            }
        }

        // 2. Unencrypted hibernation
        if let (Ok(state), Ok(disk), Ok(cmdline)) = (
            fs::read_to_string("/sys/power/state"),
            fs::read_to_string("/sys/power/disk"),
            fs::read_to_string("/proc/cmdline"),
        ) {
            if let Some(resume_target) =
                parse_unencrypted_hibernation(&state, &disk, &cmdline, is_dm_crypt_device)
            {
                warnings.push(PreflightWarning::UnencryptedHibernation { resume_target });
            }
        }

        // 3. Btrfs / ZFS snapshots on mount points covering watch_roots
        if let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") {
            let mut checked_mounts = HashSet::new();
            for root in watch_roots {
                let resolved = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                let Some((mount_point, fs_type)) = find_mount_fs_type(&mountinfo, &resolved) else {
                    continue;
                };
                if !checked_mounts.insert(mount_point.clone()) {
                    continue;
                }
                match fs_type.as_str() {
                    "btrfs" => inspect_btrfs_snapshots(&mount_point, &mut warnings),
                    "zfs" => inspect_zfs_snapshots(&mount_point, &mut warnings),
                    _ => {}
                }
            }
        }

        warnings
    }

    fn is_dm_crypt_device(dev_spec: &str) -> bool {
        let resolved = fs::canonicalize(dev_spec).unwrap_or_else(|_| PathBuf::from(dev_spec));
        let Some(name) = resolved.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        if !name.starts_with("dm-") {
            return false;
        }
        let uuid_path = Path::new("/sys/block").join(name).join("dm/uuid");
        fs::read_to_string(uuid_path).is_ok_and(|uuid| uuid.trim().starts_with("CRYPT-"))
    }

    fn inspect_btrfs_snapshots(mount_point: &Path, warnings: &mut Vec<PreflightWarning>) {
        let snap_dir = mount_point.join(".snapshots");
        match fs::read_dir(&snap_dir) {
            Ok(entries) => {
                let mut count = 0_usize;
                let mut latest: Option<String> = None;
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                        continue;
                    }
                    count += 1;
                    if let Ok(xml) = fs::read_to_string(entry.path().join("info.xml")) {
                        if let Some(date) = parse_snapper_date(&xml) {
                            if latest.as_ref().is_none_or(|cur| date > *cur) {
                                latest = Some(date);
                            }
                        }
                    }
                }
                if count > 0 {
                    warnings.push(PreflightWarning::OldSnapshots {
                        backend: SnapshotBackend::Btrfs,
                        count,
                        latest_label: latest,
                        root: mount_point.to_path_buf(),
                    });
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                warnings.push(PreflightWarning::SnapshotsUnavailable {
                    backend: SnapshotBackend::Btrfs,
                    root: mount_point.to_path_buf(),
                    reason: err.to_string(),
                });
            }
        }
    }

    fn inspect_zfs_snapshots(mount_point: &Path, warnings: &mut Vec<PreflightWarning>) {
        let snap_dir = mount_point.join(".zfs/snapshot");
        match fs::read_dir(&snap_dir) {
            Ok(entries) => {
                let mut names: Vec<String> = entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|ft| ft.is_dir()))
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                if !names.is_empty() {
                    warnings.push(PreflightWarning::OldSnapshots {
                        backend: SnapshotBackend::Zfs,
                        count: names.len(),
                        latest_label: names.pop(),
                        root: mount_point.to_path_buf(),
                    });
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                warnings.push(PreflightWarning::SnapshotsUnavailable {
                    backend: SnapshotBackend::Zfs,
                    root: mount_point.to_path_buf(),
                    reason: err.to_string(),
                });
            }
        }
    }
}
