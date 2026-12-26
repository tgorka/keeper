//! Separate-process read-only SQLite/WAL inspector for account settings sync
//! dry-run previews.
//!
//! Copies SQLite databases (`keeper.db`, `wire/state.db`, `sync.db`, and a
//! personal domain replica) into a private `0700` staging directory strictly
//! inside the verified canonical data directory
//! (`<data_dir>/.settings-preview-staging/`, never `/tmp`), serialized via an
//! exclusive kernel lock (`.lock`) so concurrent previews never clobber one
//! another and stale crash leftovers are swept safely with error propagation
//! before opening copies read-only. WAL databases are never touched on disk
//! (zero `-shm` / `-wal` creation, zero mtime, directory, or byte mutation)
//! and private `keeper.db` content never leaves the data directory. On a
//! protected (encrypted) data directory or replica ancestor (`protection/`,
//! `<dir>.latch`, `*.kseal`), refuses immediately with one plain sentence.
//!
//! # Process Safety (Unix POSIX Locks)
//!
//! [`inspect_local_readonly`] and [`inspect_replica_readonly`] open and close
//! source files in order to snapshot them. On Unix, closing any file descriptor
//! for a file releases **all** POSIX (`fcntl`) byte-range locks held by the
//! same process on that inode — including live SQLite locks. Therefore these
//! copy-based helpers are **separate-process-only** (for the offline CLI and
//! tests). Live in-process previews inside `keeperd` (Story S2) MUST read from
//! the already-open `StateStore` and `Replica` handles, never through these
//! functions.
//!
//! All pure policy classification, fail-closed decoding, and diff logic lives
//! in [`crate::policy`] and is re-exported here for callers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keeper_settings_api::record::parse_id;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _};
use serde_json::Value;

pub use crate::policy::*;

/// Errors returned by read-only SQLite inspection.
#[derive(Debug, thiserror::Error)]
pub enum InspectError {
    #[error("{path}: {error}")]
    Sqlite {
        path: String,
        #[source]
        error: rusqlite::Error,
    },
    #[error("{path}: {error}")]
    Io {
        path: String,
        #[source]
        error: std::io::Error,
    },
    #[error("data directory does not exist or is not a directory: {0}")]
    DataDirMissing(String),
    #[error("no local settings store (keeper.db or wire/state.db) found under {0}")]
    NoLocalStore(String),
    #[error("{0} exists but has no `settings` table")]
    MissingSettingsTable(String),
    #[error("replica path does not exist: {0}")]
    ReplicaMissing(String),
    #[error("refusing to open symbolic link: {0}")]
    SymlinkRefused(String),
    #[error("database changed concurrently while copying {0}; retry when quiet")]
    ConcurrentModification(String),
    #[error("another settings preview is currently active in {0}; retry when it finishes")]
    ConcurrentPreview(String),
    #[error("multiple accounts found in keeper.db ({}); pass --account <id>", .0.join(", "))]
    AmbiguousAccount(Vec<String>),
    #[error("account `{requested}` was not found in keeper.db (found: {})", if found.is_empty() { "none".to_owned() } else { found.join(", ") })]
    UnknownAccount {
        requested: String,
        found: Vec<String>,
    },
    #[error("malformed JSON in local metadata key `{key}`: {error}")]
    MalformedMetadata { key: String, error: String },
    #[error("This data directory is protected by device encryption; run the live preview inside unlocked keeper instead of reading files offline.")]
    ProtectedDataDir,
}

/// Private staging directory placed strictly inside the verified canonical
/// data directory (never `/tmp`), serialized via [`STAGING_LOCK`] and swept of
/// dead crash leftovers while holding the lock.
const STAGING_DIR: &str = ".settings-preview-staging";
const STAGING_LOCK: &str = ".lock";
/// `wire/state.db` `meta` table key written once `AGENT_KEYS` are migrated from
/// `keeper.db` (`keeper_daemon::state::MIGRATED_AGENTS`).
const DAEMON_MIGRATED_AGENTS_KEY: &str = "migrated_agents";

/// Check whether `dir` carries any trace of device encryption (`protection/`,
/// `<dir>.latch`, or `*.kseal`).
fn has_protection_trace(dir: &Path) -> Result<bool, InspectError> {
    if dir.join("protection").exists() {
        return Ok(true);
    }
    let mut latch = dir.as_os_str().to_os_string();
    latch.push(".latch");
    if PathBuf::from(latch).exists() {
        return Ok(true);
    }
    for entry in std::fs::read_dir(dir).map_err(|error| InspectError::Io {
        path: dir.display().to_string(),
        error,
    })? {
        let entry = entry.map_err(|error| InspectError::Io {
            path: dir.display().to_string(),
            error,
        })?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(crate::publish::has_sealed_ending)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Verify `data_dir` exists, is a non-symlink directory, resolve its canonical
/// path, and refuse protected/encrypted data directories immediately.
fn verify_canonical_data_dir(data_dir: &Path) -> Result<PathBuf, InspectError> {
    let meta = match std::fs::symlink_metadata(data_dir) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(InspectError::DataDirMissing(data_dir.display().to_string()));
        }
        Err(error) => {
            return Err(InspectError::Io {
                path: data_dir.display().to_string(),
                error,
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Err(InspectError::SymlinkRefused(data_dir.display().to_string()));
    }
    if !meta.is_dir() {
        return Err(InspectError::DataDirMissing(data_dir.display().to_string()));
    }
    let canonical = std::fs::canonicalize(data_dir).map_err(|error| InspectError::Io {
        path: data_dir.display().to_string(),
        error,
    })?;
    if has_protection_trace(&canonical)? {
        return Err(InspectError::ProtectedDataDir);
    }
    Ok(canonical)
}

/// Exclusive kernel file lock (`File::try_lock`) on
/// `<staging_root>/.lock`, with Unix inode-identity verification so unlinking
/// on clean exit never races with a concurrent opener.
struct StagingLock {
    staging_root: PathBuf,
    lock_path: PathBuf,
    file: Option<std::fs::File>,
}

impl StagingLock {
    fn acquire(staging_root: &Path) -> Result<Self, InspectError> {
        let lock_path = staging_root.join(STAGING_LOCK);
        for attempt in 0..10u64 {
            match std::fs::symlink_metadata(staging_root) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(InspectError::SymlinkRefused(
                            staging_root.display().to_string(),
                        ));
                    }
                    if !meta.is_dir() {
                        return Err(InspectError::Io {
                            path: staging_root.display().to_string(),
                            error: std::io::Error::new(
                                std::io::ErrorKind::AlreadyExists,
                                "staging path exists and is not a directory",
                            ),
                        });
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir_all(staging_root).map_err(|error| InspectError::Io {
                        path: staging_root.display().to_string(),
                        error,
                    })?;
                }
                Err(error) => {
                    return Err(InspectError::Io {
                        path: staging_root.display().to_string(),
                        error,
                    });
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                match std::fs::set_permissions(staging_root, std::fs::Permissions::from_mode(0o700))
                {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => {
                        return Err(InspectError::Io {
                            path: staging_root.display().to_string(),
                            error,
                        });
                    }
                }
            }

            if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
                if meta.file_type().is_symlink() {
                    return Err(InspectError::SymlinkRefused(
                        lock_path.display().to_string(),
                    ));
                }
            }

            let file = match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
            {
                Ok(f) => f,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // Concurrent preview just finished and removed empty staging_root.
                    continue;
                }
                Err(error) => {
                    return Err(InspectError::Io {
                        path: lock_path.display().to_string(),
                        error,
                    });
                }
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
            }

            match file.try_lock() {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt as _;
                        let fd_meta = file.metadata().map_err(|error| InspectError::Io {
                            path: lock_path.display().to_string(),
                            error,
                        })?;
                        let same_inode = match std::fs::symlink_metadata(&lock_path) {
                            Ok(path_meta) => {
                                !path_meta.file_type().is_symlink()
                                    && path_meta.dev() == fd_meta.dev()
                                    && path_meta.ino() == fd_meta.ino()
                            }
                            Err(_) => false,
                        };
                        if !same_inode {
                            drop(file);
                            continue;
                        }
                    }
                    return Ok(Self {
                        staging_root: staging_root.to_path_buf(),
                        lock_path,
                        file: Some(file),
                    });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    drop(file);
                    if attempt == 9 {
                        return Err(InspectError::ConcurrentPreview(
                            staging_root.display().to_string(),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(InspectError::Io {
                        path: lock_path.display().to_string(),
                        error,
                    });
                }
            }
        }
        Err(InspectError::ConcurrentPreview(
            staging_root.display().to_string(),
        ))
    }

    fn release_inner(&mut self) -> Result<(), InspectError> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        // Remove `.lock` and empty `staging_root` while STILL holding `file`
        // locked, then drop `file` to release the OS flock.
        let remove_lock_res = match std::fs::remove_file(&self.lock_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(InspectError::Io {
                path: self.lock_path.display().to_string(),
                error,
            }),
        };
        let remove_dir_res = match std::fs::remove_dir(&self.staging_root) {
            Ok(()) => Ok(()),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(InspectError::Io {
                path: self.staging_root.display().to_string(),
                error,
            }),
        };
        drop(file);
        remove_lock_res?;
        remove_dir_res
    }

    fn release(mut self) -> Result<(), InspectError> {
        self.release_inner()
    }
}

impl Drop for StagingLock {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

/// Sweep stale crash leftovers inside `<staging_root>` while holding the
/// exclusive [`StagingLock`]. Propagates every cleanup error.
fn sweep_stale_staging(staging_root: &Path, _lock: &StagingLock) -> Result<(), InspectError> {
    for entry in std::fs::read_dir(staging_root).map_err(|error| InspectError::Io {
        path: staging_root.display().to_string(),
        error,
    })? {
        let entry = entry.map_err(|error| InspectError::Io {
            path: staging_root.display().to_string(),
            error,
        })?;
        if entry.file_name() == STAGING_LOCK {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|error| InspectError::Io {
            path: path.display().to_string(),
            error,
        })?;
        if meta.is_dir() {
            std::fs::remove_dir_all(&path).map_err(|error| InspectError::Io {
                path: path.display().to_string(),
                error,
            })?;
        } else {
            std::fs::remove_file(&path).map_err(|error| InspectError::Io {
                path: path.display().to_string(),
                error,
            })?;
        }
    }
    Ok(())
}

/// Snapshot a SQLite database (plus its `-wal` if present) into a private
/// `0700` staging directory strictly inside the verified canonical data
/// directory (never `/tmp`), serialized via [`StagingLock`], so opening it
/// never creates `-shm` / `-wal` or mutates mtimes on live files (B6, R6).
///
/// Field drop order is deterministic in Rust (declaration order):
/// 1. `conn` closes SQLite cleanly,
/// 2. `run_dir` removes the copied database and WAL files,
/// 3. `lock` removes `.lock` and empty `.settings-preview-staging/` while
///    locked, then releases the OS flock.
struct CopiedDb {
    conn: Connection,
    run_dir: tempfile::TempDir,
    lock: StagingLock,
}

impl CopiedDb {
    fn close(self) -> Result<(), InspectError> {
        let Self {
            conn,
            run_dir,
            lock,
        } = self;
        drop(conn);
        let run_path = run_dir.path().to_path_buf();
        run_dir.close().map_err(|error| InspectError::Io {
            path: run_path.display().to_string(),
            error,
        })?;
        lock.release()
    }
}

fn file_stamp(path: &Path) -> Result<Option<(u64, std::time::SystemTime)>, InspectError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(InspectError::SymlinkRefused(path.display().to_string()));
            }
            let modified = meta.modified().map_err(|error| InspectError::Io {
                path: path.display().to_string(),
                error,
            })?;
            Ok(Some((meta.len(), modified)))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(InspectError::Io {
            path: path.display().to_string(),
            error,
        }),
    }
}

fn wal_path_of(db: &Path) -> PathBuf {
    let mut os = db.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

/// Separate-process-only helper (see module-level Process Safety note):
/// copies `src` and any sibling `-wal` into a private `0700` staging directory
/// under `canonical_data_dir/.settings-preview-staging/` (never `/tmp`),
/// serialized via [`StagingLock`], with short retry backoff, then opens the
/// copy read-only.
fn open_copied_readonly(src: &Path, canonical_data_dir: &Path) -> Result<CopiedDb, InspectError> {
    let staging_root = canonical_data_dir.join(STAGING_DIR);
    let lock = StagingLock::acquire(&staging_root)?;
    sweep_stale_staging(&staging_root, &lock)?;
    let wal_src = wal_path_of(src);
    for attempt in 0..3u64 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(50 * attempt));
        }
        let before_db = file_stamp(src)?;
        if before_db.is_none() {
            return Err(InspectError::ReplicaMissing(src.display().to_string()));
        }
        let before_wal = file_stamp(&wal_src)?;

        let run_dir = tempfile::tempdir_in(&staging_root).map_err(|error| InspectError::Io {
            path: staging_root.display().to_string(),
            error,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(run_dir.path(), std::fs::Permissions::from_mode(0o700))
                .map_err(|error| InspectError::Io {
                    path: run_dir.path().display().to_string(),
                    error,
                })?;
        }
        let dst = run_dir.path().join("copy.db");
        std::fs::copy(src, &dst).map_err(|error| InspectError::Io {
            path: src.display().to_string(),
            error,
        })?;
        if before_wal.is_some() {
            let wal_dst = wal_path_of(&dst);
            match std::fs::copy(&wal_src, &wal_dst) {
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    run_dir.close().map_err(|error| InspectError::Io {
                        path: staging_root.display().to_string(),
                        error,
                    })?;
                    continue;
                }
                Err(error) => {
                    return Err(InspectError::Io {
                        path: wal_src.display().to_string(),
                        error,
                    });
                }
            }
        }

        let after_db = file_stamp(src)?;
        let after_wal = file_stamp(&wal_src)?;
        if before_db != after_db || before_wal != after_wal {
            run_dir.close().map_err(|error| InspectError::Io {
                path: staging_root.display().to_string(),
                error,
            })?;
            continue;
        }

        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn =
            Connection::open_with_flags(&dst, flags).map_err(|error| InspectError::Sqlite {
                path: src.display().to_string(),
                error,
            })?;
        conn.execute_batch("PRAGMA query_only = ON;")
            .map_err(|error| InspectError::Sqlite {
                path: src.display().to_string(),
                error,
            })?;
        return Ok(CopiedDb {
            conn,
            run_dir,
            lock,
        });
    }
    Err(InspectError::ConcurrentModification(
        src.display().to_string(),
    ))
}

fn with_copied_readonly<T>(
    src: &Path,
    canonical_data_dir: &Path,
    f: impl FnOnce(&Connection) -> Result<T, InspectError>,
) -> Result<T, InspectError> {
    let copied = open_copied_readonly(src, canonical_data_dir)?;
    let value = f(&copied.conn)?;
    copied.close()?;
    Ok(value)
}

fn table_exists(conn: &Connection, path: &Path, table: &str) -> Result<bool, InspectError> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .map(|opt| opt.is_some())
    .map_err(|error| InspectError::Sqlite {
        path: path.display().to_string(),
        error,
    })
}

struct ReadSettingsStore {
    settings: BTreeMap<String, String>,
    migrated_agents: bool,
}

/// Read the `settings` table (and optionally `meta.migrated_agents` for
/// `wire/state.db`) from `path` (if `path` exists). Fails loudly if `path`
/// exists without a `settings` table (R4).
fn read_settings_table_readonly(
    path: &Path,
    canonical_data_dir: &Path,
    check_migrated_agents: bool,
) -> Result<Option<ReadSettingsStore>, InspectError> {
    if file_stamp(path)?.is_none() {
        return Ok(None);
    }
    with_copied_readonly(path, canonical_data_dir, |conn| {
        if !table_exists(conn, path, "settings")? {
            return Err(InspectError::MissingSettingsTable(
                path.display().to_string(),
            ));
        }
        let mut stmt = conn
            .prepare("SELECT key, value FROM settings")
            .map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?;
        let mut settings = BTreeMap::new();
        for pair in rows {
            let (k, v) = pair.map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?;
            settings.insert(k, v);
        }
        let migrated_agents = if check_migrated_agents && table_exists(conn, path, "meta")? {
            conn.query_row(
                "SELECT 1 FROM meta WHERE key = ?1",
                [DAEMON_MIGRATED_AGENTS_KEY],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?
            .is_some()
        } else {
            false
        };
        Ok(ReadSettingsStore {
            settings,
            migrated_agents,
        })
    })
    .map(Some)
}

fn read_legacy_sync_db_device_id(
    canonical_data_dir: &Path,
) -> Result<Option<String>, InspectError> {
    let db_path = canonical_data_dir.join("sync.db");
    if file_stamp(&db_path)?.is_none() {
        return Ok(None);
    }
    with_copied_readonly(&db_path, canonical_data_dir, |conn| {
        if !table_exists(conn, &db_path, "device")? {
            return Ok(None);
        }
        let found: Option<String> = conn
            .query_row("SELECT id FROM device WHERE singleton = 0", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|error| InspectError::Sqlite {
                path: db_path.display().to_string(),
                error,
            })?;
        Ok(found.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()))
    })
}

/// Separate-process-only helper (see module-level Process Safety note):
/// reads a device's local settings (`keeper.db`, `wire/state.db`,
/// `settings-device-id`, and legacy `sync.db` device id) strictly read-only
/// via private staging copies inside `<canonical_data_dir>/.settings-preview-staging/`
/// (never `/tmp`), serialized via an exclusive lock, refusing protected/encrypted
/// data directories immediately with one plain sentence, sweeping stale crash
/// leftovers safely, and never mutating live DB/WAL files. Fails loudly on
/// missing `--data-dir`, missing local stores, missing `settings` tables,
/// unknown or ambiguous `--account`, or malformed `account.<id>.changed` JSON
/// (R2, R4).
pub fn inspect_local_readonly(
    data_dir: &Path,
    account_id: Option<&str>,
) -> Result<LocalSnapshot, InspectError> {
    let canonical_data_dir = verify_canonical_data_dir(data_dir)?;

    let keeper_opt = read_settings_table_readonly(
        &canonical_data_dir.join("keeper.db"),
        &canonical_data_dir,
        false,
    )?;
    let daemon_opt = read_settings_table_readonly(
        &canonical_data_dir.join("wire").join("state.db"),
        &canonical_data_dir,
        true,
    )?;

    if keeper_opt.is_none() && daemon_opt.is_none() {
        return Err(InspectError::NoLocalStore(data_dir.display().to_string()));
    }

    let keeper_settings = keeper_opt.map(|s| s.settings).unwrap_or_default();
    let (daemon_settings, meta_migrated_agents) = daemon_opt
        .map(|s| (s.settings, s.migrated_agents))
        .unwrap_or_default();
    let daemon_agents_migrated = meta_migrated_agents
        || daemon_settings.get("daemon.mode").map(String::as_str) == Some("daemon");

    let mut seen_accounts: BTreeSet<String> = BTreeSet::new();
    for k in keeper_settings.keys() {
        if let Some(rest) = k.strip_prefix("account.") {
            if let Some((acct, _suffix)) = rest.split_once('.') {
                if !acct.is_empty() {
                    seen_accounts.insert(acct.to_owned());
                }
            }
        }
    }

    let selected_account: Option<String> = match account_id {
        Some(id) => {
            if !seen_accounts.contains(id) {
                return Err(InspectError::UnknownAccount {
                    requested: id.to_owned(),
                    found: seen_accounts.into_iter().collect(),
                });
            }
            Some(id.to_owned())
        }
        None if seen_accounts.len() > 1 => {
            return Err(InspectError::AmbiguousAccount(
                seen_accounts.into_iter().collect(),
            ));
        }
        None => seen_accounts.into_iter().next(),
    };

    let mut pending_changed = BTreeSet::new();
    let mut moved = false;
    let mut restored = false;
    let mut device_id = None;
    let mut client_id = None;

    if let Some(acct) = selected_account.as_deref() {
        let changed_key = format!("account.{acct}.changed");
        if let Some(raw) = keeper_settings.get(&changed_key) {
            let keys: BTreeSet<String> =
                serde_json::from_str(raw).map_err(|error| InspectError::MalformedMetadata {
                    key: changed_key,
                    error: error.to_string(),
                })?;
            pending_changed.extend(keys);
        }
        moved = keeper_settings
            .get(&format!("account.{acct}.moved"))
            .is_some_and(|v| v == "1");
        restored = keeper_settings
            .get(&format!("account.{acct}.restored"))
            .is_some_and(|v| v == "1");
        if let Some(v) = keeper_settings.get(&format!("account.{acct}.device_id")) {
            if !v.trim().is_empty() {
                device_id = Some(v.trim().to_owned());
            }
        }
        if let Some(v) = keeper_settings.get(&format!("account.{acct}.client_id")) {
            if !v.trim().is_empty() {
                client_id = Some(v.trim().to_owned());
            }
        }
    }

    if device_id.is_none() {
        let id_path = canonical_data_dir.join(crate::identity::IDENTITY_FILE);
        if file_stamp(&id_path)?.is_some() {
            let raw = std::fs::read_to_string(&id_path).map_err(|error| InspectError::Io {
                path: id_path.display().to_string(),
                error,
            })?;
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                device_id = Some(trimmed.to_owned());
            }
        }
    }
    if device_id.is_none() {
        device_id = read_legacy_sync_db_device_id(&canonical_data_dir)?;
    }

    let mut store_divergences = BTreeMap::new();
    for key in DAEMON_AGENT_KEYS {
        let k_val = keeper_settings.get(*key).cloned();
        let d_val = daemon_settings.get(*key).cloned();
        if k_val != d_val && (k_val.is_some() || d_val.is_some()) {
            store_divergences.insert((*key).to_owned(), (k_val, d_val));
        }
    }

    Ok(LocalSnapshot {
        keeper_settings,
        daemon_settings,
        daemon_agents_migrated,
        pending_changed,
        synced_base: BTreeMap::new(),
        file_layer_pins: BTreeMap::new(),
        file_layers_inspected: false,
        device_id,
        client_id,
        moved,
        restored,
        store_divergences,
    })
}

/// Check `_syncular_units` in `conn` for an active, pulled `settings_owner`
/// grant matching `owner_actor` (using the same predicate as
/// `keeper-replica`'s `PULLED_UNITS` / `granted`).
fn has_pulled_settings_owner(
    conn: &Connection,
    path: &Path,
    owner_actor: &str,
) -> Result<bool, InspectError> {
    if !table_exists(conn, path, "_syncular_units")? {
        return Ok(false);
    }
    let mut cols = BTreeSet::new();
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(_syncular_units)")
            .map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?;
        for n in names {
            cols.insert(n.map_err(|error| InspectError::Sqlite {
                path: path.display().to_string(),
                error,
            })?);
        }
    }
    let has_echo = cols.contains("echo");
    let has_bootstrap = cols.contains("bootstrap_state");

    let sql = match (has_echo, has_bootstrap) {
        (true, true) => {
            "SELECT scopes, echo FROM _syncular_units \
             WHERE status = 'active' AND (cursor IS NULL OR (cursor >= 0 AND bootstrap_state IS NULL))"
        }
        (false, true) => {
            "SELECT scopes, NULL FROM _syncular_units \
             WHERE status = 'active' AND (cursor IS NULL OR (cursor >= 0 AND bootstrap_state IS NULL))"
        }
        (true, false) => {
            "SELECT scopes, echo FROM _syncular_units \
             WHERE status = 'active' AND (cursor IS NULL OR cursor >= 0)"
        }
        (false, false) => {
            "SELECT scopes, NULL FROM _syncular_units \
             WHERE status = 'active' AND (cursor IS NULL OR cursor >= 0)"
        }
    };

    let mut stmt = conn.prepare(sql).map_err(|error| InspectError::Sqlite {
        path: path.display().to_string(),
        error,
    })?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|error| InspectError::Sqlite {
            path: path.display().to_string(),
            error,
        })?;

    let mut matched = false;
    for item in rows {
        let (scopes_raw, echo_raw) = item.map_err(|error| InspectError::Sqlite {
            path: path.display().to_string(),
            error,
        })?;
        let scopes =
            serde_json::from_str::<BTreeMap<String, String>>(&scopes_raw).map_err(|error| {
                InspectError::MalformedMetadata {
                    path: path.display().to_string(),
                    key: "_syncular_units.scopes".to_owned(),
                    detail: error.to_string(),
                }
            })?;
        // Match `keeper_replica`'s `Replica::granted`: `settings_values`
        // declares ONLY `settings_owner`, so units carrying any undeclared
        // scope variable never grant `settings_values`.
        if !scopes.keys().all(|held| held == "settings_owner") {
            continue;
        }
        // Fail closed on malformed `echo` JSON rather than treating it as
        // unrevoked (mirrors `keeper_replica`'s `json_column`).
        let echo: Vec<Value> = match echo_raw.as_deref() {
            None => Vec::new(),
            Some(raw) => serde_json::from_str::<Option<Vec<Value>>>(raw)
                .map_err(|error| InspectError::MalformedMetadata {
                    path: path.display().to_string(),
                    key: "_syncular_units.echo".to_owned(),
                    detail: error.to_string(),
                })?
                .unwrap_or_default(),
        };
        let fenced = echo
            .iter()
            .find(|rec| rec.get("table").and_then(Value::as_str) == Some("settings_values"));
        if fenced
            .and_then(|rec| rec.get("status"))
            .and_then(Value::as_str)
            == Some("revoked")
        {
            continue;
        }
        match scopes.get("settings_owner").map(String::as_str) {
            Some(actor) if actor == owner_actor => matched = true,
            Some(_) => {}
            None => {
                if fenced
                    .and_then(|rec| rec.pointer("/scopes/settings_owner"))
                    .and_then(Value::as_array)
                    .is_some_and(|vals| vals.iter().any(|v| v.as_str() == Some(owner_actor)))
                {
                    matched = true;
                }
            }
        }
    }
    Ok(matched)
}

/// Separate-process-only helper (see module-level Process Safety note):
/// reads synced `settings_values` and `settings_devices` from a Syncular SQLite
/// replica strictly read-only by staging inside the verified canonical
/// `data_dir/.settings-preview-staging/` (NEVER `/tmp` and never escaping
/// `data_dir`!). Validates canonical paths and checks `protection/`,
/// `<dir>.latch`, and `*.kseal` across `data_dir` and all canonical replica
/// ancestors before copying. Fails loudly on missing, symlinked, busy, corrupt,
/// or encrypted files, and returns [`AccountState::UnknownNotSynced`] whenever
/// `settings_owner` has not been granted and pulled for `owner_actor` (B5, R6).
pub fn inspect_replica_readonly(
    replica_path: &Path,
    data_dir: &Path,
    owner_actor: &str,
) -> Result<ReplicaSnapshot, InspectError> {
    let canonical_data_dir = verify_canonical_data_dir(data_dir)?;

    if file_stamp(replica_path)?.is_none() {
        return Err(InspectError::ReplicaMissing(
            replica_path.display().to_string(),
        ));
    }
    let _ = file_stamp(&wal_path_of(replica_path))?;

    let canonical_replica =
        std::fs::canonicalize(replica_path).map_err(|error| InspectError::Io {
            path: replica_path.display().to_string(),
            error,
        })?;
    let replica_meta = std::fs::metadata(&canonical_replica).map_err(|error| InspectError::Io {
        path: canonical_replica.display().to_string(),
        error,
    })?;
    if !replica_meta.is_file() {
        return Err(InspectError::ReplicaMissing(
            replica_path.display().to_string(),
        ));
    }

    // Walk the complete canonical ancestor chain of `canonical_replica`
    // (checking `*.kseal`, `protection/`, and `<dir>.latch` at every level)
    // up to `canonical_data_dir`, stopping only at filesystem roots or the
    // canonical system temp directory — never silently truncating by depth.
    let canonical_sys_tmp = std::fs::canonicalize(std::env::temp_dir()).ok();
    let mut anc = canonical_replica.parent();
    while let Some(dir) = anc {
        if dir.parent().is_none() || canonical_sys_tmp.as_deref() == Some(dir) {
            break;
        }
        if has_protection_trace(dir)? {
            return Err(InspectError::ProtectedDataDir);
        }
        if dir == canonical_data_dir {
            break;
        }
        anc = dir.parent();
    }

    with_copied_readonly(&canonical_replica, &canonical_data_dir, |conn| {
        if !table_exists(conn, replica_path, "settings_values")? {
            return Ok(ReplicaSnapshot {
                account_state: AccountState::UnknownNotSynced(
                    "Replica has no settings_values table; account state cannot be verified."
                        .to_owned(),
                ),
                records: Vec::new(),
                bound_devices: BTreeMap::new(),
            });
        }
        let granted = has_pulled_settings_owner(conn, replica_path, owner_actor)?;
        let account_state = if granted {
            AccountState::Synced
        } else {
            AccountState::UnknownNotSynced(format!(
                "settings_owner:{owner_actor} has not been granted and pulled in this replica; account state is unknown (cannot approve rollout from an unpulled replica)."
            ))
        };

        let mut bound_devices = BTreeMap::new();
        if table_exists(conn, replica_path, "settings_devices")? {
            let mut has_client_id = false;
            {
                let mut info = conn
                    .prepare("PRAGMA table_info(settings_devices)")
                    .map_err(|error| InspectError::Sqlite {
                        path: replica_path.display().to_string(),
                        error,
                    })?;
                let cols = info
                    .query_map([], |row| row.get::<_, String>(1))
                    .map_err(|error| InspectError::Sqlite {
                        path: replica_path.display().to_string(),
                        error,
                    })?;
                for col in cols {
                    if col.map_err(|error| InspectError::Sqlite {
                        path: replica_path.display().to_string(),
                        error,
                    })? == "client_id"
                    {
                        has_client_id = true;
                    }
                }
            }
            let sql = if has_client_id {
                "SELECT device_id, COALESCE(client_id, '') FROM settings_devices WHERE owner_actor = ?1"
            } else {
                "SELECT device_id, '' FROM settings_devices WHERE owner_actor = ?1"
            };
            let mut stmt = conn.prepare(sql).map_err(|error| InspectError::Sqlite {
                path: replica_path.display().to_string(),
                error,
            })?;
            let rows = stmt
                .query_map([owner_actor], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| InspectError::Sqlite {
                    path: replica_path.display().to_string(),
                    error,
                })?;
            for item in rows {
                let (dev_id, cli_id) = item.map_err(|error| InspectError::Sqlite {
                    path: replica_path.display().to_string(),
                    error,
                })?;
                bound_devices.insert(dev_id, cli_id);
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT id, value, value_blob, revision, updated_by_client, updated_at_ms \
                 FROM settings_values WHERE owner_actor = ?1",
            )
            .map_err(|error| InspectError::Sqlite {
                path: replica_path.display().to_string(),
                error,
            })?;
        let rows = stmt
            .query_map([owner_actor], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3).unwrap_or(0),
                    row.get::<_, String>(4).unwrap_or_default(),
                    row.get::<_, i64>(5).unwrap_or(0),
                ))
            })
            .map_err(|error| InspectError::Sqlite {
                path: replica_path.display().to_string(),
                error,
            })?;
        let mut records = Vec::new();
        for item in rows {
            let (id, value, value_blob, revision, updated_by_client, updated_at_ms) = item
                .map_err(|error| InspectError::Sqlite {
                    path: replica_path.display().to_string(),
                    error,
                })?;
            let Ok((device, key)) = parse_id(&id) else {
                continue;
            };
            let is_blob = value.is_none() && value_blob.is_some();
            if value.is_none() && !is_blob {
                continue;
            }
            records.push(AccountRecord {
                device,
                key,
                value,
                is_blob,
                updated_by_client,
                updated_at_ms,
                revision,
            });
        }
        Ok(ReplicaSnapshot {
            account_state,
            records,
            bound_devices,
        })
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_settings_api::record::Device;
    use sha2::{Digest as _, Sha256};

    use super::*;

    fn person_record(key: &str, value: &str) -> AccountRecord {
        AccountRecord::inline(Device::Person, key, value, "desk.1", 1_000, 1)
    }

    #[derive(Debug, PartialEq, Eq)]
    enum FsEntry {
        Dir,
        File(Vec<u8>, std::time::SystemTime),
    }

    fn dir_fingerprint(root: &Path) -> BTreeMap<PathBuf, FsEntry> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read_dir") {
                let entry = entry.expect("entry");
                let path = entry.path();
                let meta = std::fs::symlink_metadata(&path).expect("meta");
                let rel = path.strip_prefix(root).expect("rel").to_path_buf();
                if meta.is_dir() {
                    out.insert(rel, FsEntry::Dir);
                    stack.push(path);
                } else {
                    let bytes = std::fs::read(&path).expect("read");
                    let digest = Sha256::digest(&bytes).to_vec();
                    out.insert(rel, FsEntry::File(digest, meta.modified().expect("mtime")));
                }
            }
        }
        out
    }

    /// R3: Once `wire/state.db` has `meta.migrated_agents` (or daemon mode),
    /// `wire/state.db` is authoritative for `DAEMON_AGENT_KEYS` INCLUDING
    /// explicit absence (deletions) — stale `keeper.db` rows must NEVER be
    /// resurrected!
    #[test]
    fn migrated_daemon_store_is_authoritative_including_explicit_deletions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wire_dir = dir.path().join("wire");
        std::fs::create_dir_all(&wire_dir).expect("wire dir");

        {
            let conn = Connection::open(dir.path().join("keeper.db")).expect("keeper.db");
            conn.execute_batch(
                "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO settings VALUES ('agents.default', 'stale-agent');
                 INSERT INTO settings VALUES ('agents.view_mode', 'normal');
                 INSERT INTO settings VALUES ('account.acct.moved', '1');",
            )
            .expect("seed keeper.db");
        }
        {
            let conn = Connection::open(wire_dir.join("state.db")).expect("state.db");
            conn.execute_batch(
                "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta VALUES ('migrated_agents', '1');
                 INSERT INTO settings VALUES ('agents.view_mode', 'thinking');",
            )
            .expect("seed state.db with explicit deletion of agents.default");
        }

        let local = inspect_local_readonly(dir.path(), Some("acct")).expect("inspect local");
        assert!(
            local.daemon_agents_migrated,
            "meta.migrated_agents marks wire/state.db authoritative"
        );

        // With empty account: `agents.default` MUST NOT be resurrected as LocalOnlyUnpublished!
        let rep_empty = diff(
            &local,
            &[],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        assert!(
            rep_empty.entries.iter().all(|e| e.key != "agents.default"),
            "explicitly deleted agents.default must not be resurrected from stale keeper.db"
        );
        let view = rep_empty
            .entries
            .iter()
            .find(|e| e.key == "agents.view_mode")
            .expect("agents.view_mode");
        assert_eq!(view.value_here, "thinking");

        // With account still holding 'stale-agent': `value_here` is absent and
        // flags ConflictNeedsChoice rather than falsely reporting Unchanged!
        let rep_account = diff(
            &local,
            &[person_record("agents.default", "stale-agent")],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let def = rep_account
            .entries
            .iter()
            .find(|e| e.key == "agents.default")
            .expect("agents.default");
        assert_eq!(def.value_here, "absent");
        assert_eq!(def.outcome, DiffOutcome::ConflictNeedsChoice);
    }

    /// R3 (pre-migration): Before `meta.migrated_agents` (and outside daemon
    /// mode), `keeper.db` takes precedence over unmigrated `wire/state.db` for
    /// `DAEMON_AGENT_KEYS` (including explicit absence), matching the R3
    /// migration specification.
    #[test]
    fn unmigrated_daemon_store_never_overrides_keeper_db_agent_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wire_dir = dir.path().join("wire");
        std::fs::create_dir_all(&wire_dir).expect("wire dir");

        {
            let conn = Connection::open(dir.path().join("keeper.db")).expect("keeper.db");
            conn.execute_batch(
                "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO settings VALUES ('agents.view_mode', 'normal');
                 INSERT INTO settings VALUES ('account.acct.moved', '1');",
            )
            .expect("seed keeper.db");
        }
        {
            let conn = Connection::open(wire_dir.join("state.db")).expect("state.db");
            conn.execute_batch(
                "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO settings VALUES ('daemon.mode', 'embedded');
                 INSERT INTO settings VALUES ('agents.view_mode', 'thinking');
                 INSERT INTO settings VALUES ('agents.default', 'unmigrated-agent');",
            )
            .expect("seed unmigrated state.db");
        }

        let local = inspect_local_readonly(dir.path(), Some("acct")).expect("inspect local");
        assert!(
            !local.daemon_agents_migrated,
            "without meta.migrated_agents or daemon.mode=daemon, keeper.db is authoritative"
        );

        let rep_empty = diff(
            &local,
            &[],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let view = rep_empty
            .entries
            .iter()
            .find(|e| e.key == "agents.view_mode")
            .expect("agents.view_mode");
        assert_eq!(
            view.value_here, "normal",
            "keeper.db must win over unmigrated wire/state.db"
        );
        assert!(
            rep_empty.entries.iter().all(|e| e.key != "agents.default"),
            "unmigrated wire/state.db agent key must not leak when absent from keeper.db"
        );

        let rep_matching = diff(
            &local,
            &[person_record("agents.view_mode", "normal")],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let view_match = rep_matching
            .entries
            .iter()
            .find(|e| e.key == "agents.view_mode")
            .expect("agents.view_mode");
        assert_eq!(view_match.outcome, DiffOutcome::Unchanged);

        let rep_conflicting = diff(
            &local,
            &[person_record("agents.view_mode", "thinking")],
            FirstSyncPolicy::AccountWinsDefault,
            RedactionMode::Strict,
        );
        let view_conflict = rep_conflicting
            .entries
            .iter()
            .find(|e| e.key == "agents.view_mode")
            .expect("agents.view_mode");
        assert_eq!(view_conflict.value_here, "normal");
        assert_eq!(view_conflict.outcome, DiffOutcome::ConflictNeedsChoice);
    }

    /// B5, B6 & R6: real WAL databases (BOTH cleanly closed AND with
    /// uncheckpointed `-wal` frames left on disk via
    /// `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` with ZERO open in-process SQLite
    /// connections!) experience ZERO disk writes (including directory tree!),
    /// uncheckpointed WAL rows ARE read, replica staging stays strictly inside
    /// `data_dir` (never `/tmp`!), concurrent previews never clobber an active
    /// staging run, ancestor `*.kseal` is refused, and unpulled / missing /
    /// corrupt replicas fail closed.
    #[test]
    fn wal_clean_and_uncheckpointed_have_zero_disk_writes_and_unpulled_fails_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let external_replica_dir = tempfile::tempdir().expect("external replica dir");
        let keeper_db = dir.path().join("keeper.db");
        let wire_dir = dir.path().join("wire");
        std::fs::create_dir_all(&wire_dir).expect("wire dir");
        let state_db = wire_dir.join("state.db");
        let replica_db = external_replica_dir.path().join("alpha.db");

        // 1. Cleanly closed WAL keeper.db.
        {
            let conn = Connection::open(&keeper_db).expect("keeper.db");
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO settings VALUES ('favorites_collapsed', 'false');
                 INSERT INTO settings VALUES ('account.acct.moved', '1');
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .expect("seed keeper.db WAL");
        }
        // 2. WAL state.db closed with `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` so
        //    real uncheckpointed frames sit on disk in `-wal` with ZERO open
        //    in-process SQLite connections when `inspect_local_readonly` runs!
        {
            let conn = Connection::open(&state_db).expect("state.db");
            conn.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .expect("disable checkpoint on close");
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO settings VALUES ('agents.view_mode', 'normal');
                 PRAGMA wal_checkpoint(TRUNCATE);
                 UPDATE settings SET value = 'thinking' WHERE key = 'agents.view_mode';",
            )
            .expect("seed uncheckpointed WAL state.db");
        }
        assert!(
            wal_path_of(&state_db).exists()
                && std::fs::metadata(wal_path_of(&state_db)).unwrap().len() > 0,
            "precondition: uncheckpointed frames exist in state.db-wal after close"
        );

        // 3. Cleanly closed WAL replica outside `data_dir` without settings_owner grant.
        {
            let conn = Connection::open(&replica_db).expect("replica WAL");
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE _syncular_units(id TEXT PRIMARY KEY, scopes TEXT, status TEXT, cursor INTEGER, bootstrap_state TEXT, echo TEXT);
                 CREATE TABLE settings_values(
                    id TEXT PRIMARY KEY, owner_actor TEXT, device TEXT, key TEXT,
                    value TEXT, value_blob TEXT, revision INTEGER,
                    updated_by_client TEXT, updated_at_ms INTEGER
                 );
                 CREATE TABLE settings_devices(device_id TEXT PRIMARY KEY, owner_actor TEXT, client_id TEXT);
                 INSERT INTO _syncular_units VALUES ('dir-alpha', '{\"dir\":\"alpha\"}', 'active', 1, NULL, NULL);
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .expect("seed replica WAL");
        }

        let before_data = dir_fingerprint(dir.path());
        let before_replica = dir_fingerprint(external_replica_dir.path());

        let local = inspect_local_readonly(dir.path(), Some("acct")).expect("inspect local");
        let unpulled =
            inspect_replica_readonly(&replica_db, dir.path(), "ana").expect("inspect unpulled");

        let after_data = dir_fingerprint(dir.path());
        let after_replica = dir_fingerprint(external_replica_dir.path());
        assert_eq!(
            before_data, after_data,
            "B6/R6: WAL inspection MUST leave data_dir (files AND directories) bit-for-bit identical"
        );
        assert_eq!(
            before_replica, after_replica,
            "R6: replica inspection MUST stage inside data_dir and NEVER create staging in replica's parent!"
        );
        assert!(
            !external_replica_dir.path().join(STAGING_DIR).exists(),
            "R6: staging must never be created in replica's parent directory"
        );
        // Proves the uncheckpointed `-wal` update WAS read!
        assert_eq!(
            local
                .daemon_settings
                .get("agents.view_mode")
                .map(String::as_str),
            Some("thinking"),
            "uncheckpointed -wal frame must be visible in copied snapshot"
        );
        assert!(matches!(
            unpulled.account_state,
            AccountState::UnknownNotSynced(_)
        ));

        // Grant validation must fail closed on malformed `echo` JSON and reject
        // undeclared extra scope variables (matching `keeper-replica::granted`).
        let bad_scope_db = external_replica_dir.path().join("bad-scope.db");
        {
            let conn = Connection::open(&bad_scope_db).expect("bad-scope.db");
            conn.execute_batch(
                "CREATE TABLE _syncular_units(id TEXT, status TEXT, scopes TEXT, cursor INTEGER, bootstrap_state TEXT, echo TEXT);
                 CREATE TABLE settings_values(id TEXT PRIMARY KEY, owner_actor TEXT, device TEXT, key TEXT, value TEXT, value_blob TEXT, revision INTEGER, updated_at_ms INTEGER, updated_by_client TEXT);
                 INSERT INTO _syncular_units VALUES ('u1', 'active', '{\"settings_owner\":\"ana\",\"extra\":\"x\"}', 1, NULL, NULL);",
            )
            .expect("seed undeclared scope");
        }
        let bad_scope =
            inspect_replica_readonly(&bad_scope_db, dir.path(), "ana").expect("inspect bad scope");
        assert!(
            matches!(bad_scope.account_state, AccountState::UnknownNotSynced(_)),
            "undeclared scope variable must not grant Synced"
        );

        // Both row orders (malformed before valid AND valid before malformed)
        // must validate every eligible row and fail closed on malformed `echo`.
        for (name, sql_rows) in [
            (
                "bad-echo-first.db",
                "INSERT INTO _syncular_units VALUES ('u1', 'active', '{\"settings_owner\":\"ana\"}', 1, NULL, '{malformed echo');
                 INSERT INTO _syncular_units VALUES ('u2', 'active', '{\"settings_owner\":\"ana\"}', 1, NULL, NULL);",
            ),
            (
                "valid-before-bad-echo.db",
                "INSERT INTO _syncular_units VALUES ('u1', 'active', '{\"settings_owner\":\"ana\"}', 1, NULL, NULL);
                 INSERT INTO _syncular_units VALUES ('u2', 'active', '{\"settings_owner\":\"ana\"}', 1, NULL, '{malformed echo');",
            ),
        ] {
            let bad_echo_db = external_replica_dir.path().join(name);
            {
                let conn = Connection::open(&bad_echo_db).expect("bad-echo.db");
                conn.execute_batch(&format!(
                    "CREATE TABLE _syncular_units(id TEXT, status TEXT, scopes TEXT, cursor INTEGER, bootstrap_state TEXT, echo TEXT);
                     CREATE TABLE settings_values(id TEXT PRIMARY KEY, owner_actor TEXT, device TEXT, key TEXT, value TEXT, value_blob TEXT, revision INTEGER, updated_at_ms INTEGER, updated_by_client TEXT);
                     {sql_rows}"
                ))
                .expect("seed malformed echo");
            }
            assert!(
                matches!(
                    inspect_replica_readonly(&bad_echo_db, dir.path(), "ana"),
                    Err(InspectError::MalformedMetadata { .. })
                ),
                "malformed echo JSON must fail closed regardless of row order ({name})"
            );
        }

        // Concurrent preview lock protection: an active preview holding
        // StagingLock MUST NOT have its working directory deleted by a second
        // concurrent preview!
        {
            let staging_root = dir.path().join(STAGING_DIR);
            let active_lock = StagingLock::acquire(&staging_root).expect("acquire active lock");
            let active_work = staging_root.join("active-peer-run");
            std::fs::create_dir_all(&active_work).expect("active work dir");
            let marker = active_work.join("copy.db");
            std::fs::write(&marker, b"in-use").expect("marker");

            assert!(
                matches!(
                    inspect_local_readonly(dir.path(), Some("acct")),
                    Err(InspectError::ConcurrentPreview(_))
                ),
                "concurrent preview must fail with ConcurrentPreview instead of sweeping active run"
            );
            assert!(
                marker.exists(),
                "active concurrent preview's working directory must remain untouched"
            );
            std::fs::remove_dir_all(&active_work).expect("clean active work");
            active_lock.release().expect("release active lock");
        }

        // Deep ancestor `*.kseal` check (>16 levels deep!) on replica path:
        // walking the complete canonical ancestor chain refuses ProtectedDataDir
        // even far deeper than 16 directories.
        {
            let mut nested = external_replica_dir.path().to_path_buf();
            for depth in 0..20 {
                nested.push(format!("d{depth}"));
            }
            std::fs::create_dir_all(&nested).expect("deep nested");
            let nested_rep = nested.join("alpha.db");
            std::fs::copy(&replica_db, &nested_rep).expect("copy replica");
            std::fs::write(external_replica_dir.path().join("vault.kseal"), b"sealed")
                .expect("write kseal");
            assert!(
                matches!(
                    inspect_replica_readonly(&nested_rep, dir.path(), "ana"),
                    Err(InspectError::ProtectedDataDir)
                ),
                "R6: *.kseal in any canonical replica ancestor (even >16 levels up) must refuse with ProtectedDataDir"
            );
            std::fs::remove_file(external_replica_dir.path().join("vault.kseal"))
                .expect("remove kseal");
        }

        assert!(matches!(
            inspect_replica_readonly(&dir.path().join("does-not-exist.db"), dir.path(), "ana"),
            Err(InspectError::ReplicaMissing(_))
        ));

        let corrupt = dir.path().join("corrupt.db");
        std::fs::write(&corrupt, b"not a sqlite database").expect("write corrupt");
        assert!(matches!(
            inspect_replica_readonly(&corrupt, dir.path(), "ana"),
            Err(InspectError::Sqlite { .. })
        ));
    }

    /// R2, R4 & I4: local side fails closed on mistyped `--data-dir`, missing
    /// `settings` table, unknown/ambiguous `--account`, and malformed
    /// `account.<id>.changed` JSON; reads legacy `sync.db` device id.
    #[test]
    fn local_inspection_fails_closed_on_bad_paths_tables_accounts_and_malformed_changed() {
        let dir = tempfile::tempdir().expect("tempdir");

        // 1. Mistyped `--data-dir` fails loudly.
        assert!(matches!(
            inspect_local_readonly(&dir.path().join("no-such-dir"), None),
            Err(InspectError::DataDirMissing(_))
        ));

        // 2. Empty data dir with no stores fails loudly.
        assert!(matches!(
            inspect_local_readonly(dir.path(), None),
            Err(InspectError::NoLocalStore(_))
        ));

        // 3. `keeper.db` with missing `settings` table fails loudly.
        {
            let conn = Connection::open(dir.path().join("keeper.db")).expect("keeper.db");
            conn.execute("CREATE TABLE unrelated(x INTEGER)", [])
                .expect("unrelated");
        }
        assert!(matches!(
            inspect_local_readonly(dir.path(), None),
            Err(InspectError::MissingSettingsTable(_))
        ));

        // 4. Multi-account ambiguity + unknown `--account` + legacy `sync.db`.
        {
            let conn = Connection::open(dir.path().join("keeper.db")).expect("keeper.db");
            conn.execute_batch(
                "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO settings VALUES ('account.work.moved', '1');
                 INSERT INTO settings VALUES ('account.home.moved', '1');
                 INSERT INTO settings VALUES ('account.home.changed', '{not-json');",
            )
            .expect("seed multi-account");
        }
        {
            let conn = Connection::open(dir.path().join("sync.db")).expect("sync.db");
            conn.execute_batch(
                "CREATE TABLE device(singleton INTEGER PRIMARY KEY, id TEXT NOT NULL);
                 INSERT INTO device VALUES (0, '01JLEGACYID000000000000000');",
            )
            .expect("seed sync.db");
        }

        assert!(matches!(
            inspect_local_readonly(dir.path(), None),
            Err(InspectError::AmbiguousAccount(_))
        ));
        assert!(matches!(
            inspect_local_readonly(dir.path(), Some("typo")),
            Err(InspectError::UnknownAccount { .. })
        ));
        // R2: malformed `account.home.changed` JSON fails loudly!
        assert!(matches!(
            inspect_local_readonly(dir.path(), Some("home")),
            Err(InspectError::MalformedMetadata { .. })
        ));
        let chosen = inspect_local_readonly(dir.path(), Some("work")).expect("with --account work");
        assert_eq!(
            chosen.device_id.as_deref(),
            Some("01JLEGACYID000000000000000")
        );

        // 5. Stale staging leftovers from a prior crash are swept and cleaned up.
        let stale = dir.path().join(STAGING_DIR).join("crashed-run");
        std::fs::create_dir_all(&stale).expect("create stale");
        std::fs::write(stale.join("copy.db"), b"stale").expect("write stale");
        inspect_local_readonly(dir.path(), Some("work")).expect("sweeps stale");
        assert!(
            !dir.path().join(STAGING_DIR).exists(),
            "staging directory is swept and removed when empty"
        );

        // 6. Protected (encrypted) data directory refuses with one plain sentence.
        std::fs::create_dir_all(dir.path().join("protection")).expect("protection dir");
        assert!(matches!(
            inspect_local_readonly(dir.path(), Some("work")),
            Err(InspectError::ProtectedDataDir)
        ));
    }
}
