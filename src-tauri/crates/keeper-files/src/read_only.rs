//! Strictly read-only, non-adopting drive binding checks and replica manifest
//! queries.
//!
//! Unlike [`crate::Files::new`] and [`crate::Files::folder_is_here`], nothing
//! in this module creates directories or SQLite files (nor WAL/SHM sidecars),
//! clears a domain's `left` flag, adopts pre-generation bindings, writes folder
//! markers, or mutates `seen` rows. Any incomplete or unavailable drive binding
//! is skipped and reported via [`ReadOnlyDrives::incomplete`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::{Duration, SystemTime};

use keeper_files_api::rows::Entry as FileEntry;
use keeper_files_api::rules::is_reserved_drive_key;
use keeper_files_api::RESERVED_DRIVE;
use keeper_folder::volume::{self, VolumeStatus};
use keeper_ports::Source;
use rusqlite::{params, TransactionBehavior};

use crate::folder::{DirHandle, Marker};
use crate::local::store::{db_err, LocalStore};
use crate::local::{query_labelled_entries, DOMAIN_WIDE};
use crate::tree::{
    is_for_logs, path_through_in, query_drives, query_entry, resolve_path_in, Folders,
};
use crate::{FilesError, Layout};

/// A drive whose local folder binding is complete and verified against its
/// on-disk marker (and optional volume marker) without adopting or mutating
/// any local state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDrive {
    pub drive: String,
    pub folder: PathBuf,
    pub generation: String,
}

/// The verified local drives of one `(server, domain)` read from a single
/// read-only snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadOnlyDrives {
    pub drives: Vec<VerifiedDrive>,
    /// `true` when at least one non-reserved drive binding was incomplete
    /// (missing generation or marker identity) or unavailable on disk (directory
    /// unreadable, volume absent, or marker missing/foreign/unreadable).
    pub incomplete: bool,
}

/// The local binding state of one `(server, domain)` read strictly read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainBindings {
    /// This device recorded leaving this domain (`meta` key `left`).
    Left,
    /// Active domain; `drives` holds verified local mounts and `incomplete`
    /// marks incomplete or unavailable mounts.
    Active(ReadOnlyDrives),
}

static BINDINGS_REVISION: AtomicU64 = AtomicU64::new(0);
static CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);

fn bindings_revision_tx() -> &'static tokio::sync::watch::Sender<u64> {
    static TX: LazyLock<tokio::sync::watch::Sender<u64>> =
        LazyLock::new(|| tokio::sync::watch::Sender::new(BINDINGS_REVISION.load(Ordering::SeqCst)));
    &TX
}

/// Cheap, non-blocking monotonic revision bumped whenever an in-process
/// [`LocalStore`] opens a new/changed store, mutates drive bindings or domain
/// departure state, or invalidates the bindings cache.
#[must_use]
pub fn bindings_revision() -> u64 {
    BINDINGS_REVISION.load(Ordering::SeqCst)
}

/// Subscribe to notifications whenever [`bindings_revision`] advances.
#[must_use]
pub fn subscribe_bindings_revision() -> tokio::sync::watch::Receiver<u64> {
    bindings_revision_tx().subscribe()
}

pub(crate) fn current_cache_epoch() -> u64 {
    CACHE_EPOCH.load(Ordering::SeqCst)
}

fn bump_bindings_revision() {
    bindings_revision_tx().send_modify(|revision| {
        *revision = revision.wrapping_add(1);
        BINDINGS_REVISION.store(*revision, Ordering::SeqCst);
    });
}

/// Clear every cached [`LocalStore`] binding snapshot and advance both the
/// cache epoch and [`bindings_revision`]. Lifecycle callers invoke this on
/// lock or ownership transitions so no in-flight snapshot publication from an
/// earlier epoch can repopulate the cache.
pub fn clear_bindings_cache() {
    CACHE_EPOCH.fetch_add(1, Ordering::SeqCst);
    bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    bump_bindings_revision();
}

/// Invalidate any cached [`LocalStore`] binding snapshot for `db_path`, and
/// advance [`bindings_revision`] where there was one. Subsequent read-only lookups on an existing
/// store fail closed until an authorized store owner publishes a coherent
/// snapshot.
pub fn invalidate_bindings(db_path: &Path) {
    let key = cache_path_key(db_path);
    let lock = path_lock(&key);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    forget_locked(&key);
}

/// [`invalidate_bindings`] of `key` for whoever holds its [`path_lock`]. Where
/// nothing is published nothing is taken back, and nobody is told: whoever
/// asks again for a locked folder would be told by his own question to ask
/// again.
fn forget_locked(key: &Path) {
    let published = bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(key);
    if published.is_some() {
        bump_bindings_revision();
    }
}

/// How long between two looks at whether a writer of this program is done.
const WRITER_AGAIN: Duration = Duration::from_millis(1);

/// Waits for `lock`, a [`path_lock`], which is held as long as somebody writes
/// into the store; `None` once the deadline of this thread is over.
fn before_deadline<'a>(lock: &'a Mutex<()>, key: &Path) -> Option<MutexGuard<'a, ()>> {
    if !keeper_private::under_deadline() {
        return Some(lock.lock().unwrap_or_else(PoisonError::into_inner));
    }
    loop {
        match lock.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) if keeper_private::deadline_over() => return None,
            Err(TryLockError::WouldBlock) => wait_a_turn(key),
        }
    }
}

/// One turn of waiting for the [`path_lock`] of `key`.
fn wait_a_turn(key: &Path) {
    #[cfg(test)]
    tests::invoke_waiting_hook(key);
    #[cfg(not(test))]
    let _ = key;
    std::thread::sleep(WRITER_AGAIN);
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStat {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    unix: (u64, u64, i64, i64, u32),
}

impl FileStat {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let unix = {
            use std::os::unix::fs::MetadataExt as _;
            (
                meta.ino(),
                meta.dev(),
                meta.ctime(),
                meta.ctime_nsec(),
                meta.mode(),
            )
        };
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbStat {
    db: FileStat,
    /// Non-empty `-wal` sidecar metadata (`None` when `-wal` is absent or
    /// 0 bytes, since a 0-byte WAL carries zero committed frames).
    wal: Option<FileStat>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DriveCandidate {
    drive: String,
    folder: PathBuf,
    generation: Option<String>,
    marker: Option<String>,
    volume: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RawFileBindings {
    left_keys: HashSet<String>,
    candidates: HashMap<(String, String), Vec<DriveCandidate>>,
}

impl RawFileBindings {
    fn for_domain(&self, server: &str, domain: &str) -> (bool, Vec<DriveCandidate>) {
        if self
            .left_keys
            .contains(&LocalStore::left_key_for(server, domain))
        {
            return (true, Vec::new());
        }
        let list = self
            .candidates
            .iter()
            .find(|((s, d), _)| s == server && d == domain)
            .map(|(_, list)| list.clone())
            .unwrap_or_default();
        (false, list)
    }
}

struct CachedFileBindings {
    epoch: u64,
    stat: DbStat,
    raw: RawFileBindings,
}

fn bindings_cache() -> &'static Mutex<HashMap<PathBuf, CachedFileBindings>> {
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedFileBindings>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    &CACHE
}

fn path_lock(key: &Path) -> Arc<Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut guard = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = guard.get(key).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(Mutex::new(()));
    guard.insert(key.to_path_buf(), Arc::downgrade(&lock));
    if guard.len() > 256 {
        guard.retain(|_, weak| weak.strong_count() > 0);
    }
    lock
}

pub(crate) fn cache_path_key(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            return canon_parent.join(name);
        }
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn sidecar_path(db: &Path, suffix: &str) -> PathBuf {
    let mut os = db.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Inspect `db_path` and its `-wal` sidecar using `std::fs::symlink_metadata`
/// alone — opening zero file descriptors so live SQLite POSIX `fcntl` locks
/// and WAL/SHM sidecars are never disturbed.
///
/// Returns `Ok(None)` ONLY when `db_path` itself does not exist (`NotFound`).
/// Permission errors, non-regular files, mode-000 files, and non-`NotFound`
/// `-wal` errors return `Err(FilesError::Storage(_))`.
fn read_db_stat(db_path: &Path) -> Result<Option<DbStat>, FilesError> {
    let db_meta = match std::fs::symlink_metadata(db_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FilesError::storage("local_db", &err)),
    };
    if !db_meta.is_file() {
        return Err(FilesError::Storage(
            "local_db is not a regular file".to_owned(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if (db_meta.mode() & 0o444) == 0 {
            return Err(FilesError::Storage("local_db is not readable".to_owned()));
        }
    }

    let wal_path = sidecar_path(db_path, "-wal");
    let wal = match std::fs::symlink_metadata(&wal_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(FilesError::storage("local_db_wal", &err)),
        Ok(wal_meta) => {
            if !wal_meta.is_file() {
                return Err(FilesError::Storage(
                    "local_db_wal is not a regular file".to_owned(),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                if (wal_meta.mode() & 0o444) == 0 {
                    return Err(FilesError::Storage(
                        "local_db_wal is not readable".to_owned(),
                    ));
                }
            }
            if wal_meta.len() == 0 {
                None
            } else {
                Some(FileStat::from_metadata(&wal_meta))
            }
        }
    };

    Ok(Some(DbStat {
        db: FileStat::from_metadata(&db_meta),
        wal,
    }))
}

struct ZeroBusyTimeoutGuard<'a> {
    conn: &'a mut rusqlite::Connection,
}

impl<'a> ZeroBusyTimeoutGuard<'a> {
    fn new(conn: &'a mut rusqlite::Connection) -> Result<Self, rusqlite::Error> {
        conn.busy_timeout(Duration::ZERO)?;
        Ok(Self { conn })
    }
}

impl Drop for ZeroBusyTimeoutGuard<'_> {
    fn drop(&mut self) {
        let _ = crate::local::store::install_busy_handler(self.conn);
    }
}

fn data_version(conn: &rusqlite::Connection) -> Result<i64, FilesError> {
    conn.pragma_query_value(None, "data_version", |row| row.get(0))
        .map_err(db_err)
}

fn capture_coherent_snapshot(
    key: &Path,
    owner_epoch: u64,
    conn: &mut rusqlite::Connection,
) -> Option<(DbStat, RawFileBindings)> {
    if keeper_private::deadline_over() || CACHE_EPOCH.load(Ordering::SeqCst) != owner_epoch {
        return None;
    }
    let guard = ZeroBusyTimeoutGuard::new(conn).ok()?;
    for _ in 0..2 {
        if keeper_private::deadline_over() || CACHE_EPOCH.load(Ordering::SeqCst) != owner_epoch {
            return None;
        }
        // Reserve SQLite's `WAL_WRITE_LOCK` without blocking so no external
        // writer can be mid-commit (including between writing WAL commit
        // frames and publishing `mxFrame` in the shared wal-index header)
        // while we capture both the rows and file metadata.
        let tx = guard
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .ok()?;
        if keeper_private::deadline_over() {
            let _ = tx.rollback();
            return None;
        }
        let dv_before = data_version(&tx).ok()?;
        if keeper_private::deadline_over() {
            let _ = tx.rollback();
            return None;
        }
        let raw = read_all_bindings_tx(&tx).ok()?;
        if keeper_private::deadline_over() {
            let _ = tx.rollback();
            return None;
        }
        let stat_before = read_db_stat(key).ok()??;
        // Read-only transaction: rollback writes zero bytes to the database or
        // WAL and immediately releases `WAL_WRITE_LOCK`.
        tx.rollback().ok()?;
        #[cfg(test)]
        tests::invoke_after_read_hook(key);
        if keeper_private::deadline_over() || CACHE_EPOCH.load(Ordering::SeqCst) != owner_epoch {
            return None;
        }
        let stat_after = read_db_stat(key).ok()??;
        if keeper_private::deadline_over() {
            return None;
        }
        let dv_after = data_version(guard.conn).ok()?;
        if keeper_private::deadline_over() || CACHE_EPOCH.load(Ordering::SeqCst) != owner_epoch {
            return None;
        }
        if dv_before == dv_after && stat_before == stat_after {
            return Some((stat_after, raw));
        }
    }
    None
}

fn read_all_bindings_tx(tx: &rusqlite::Transaction<'_>) -> Result<RawFileBindings, FilesError> {
    let too_long = || {
        FilesError::Replica(keeper_ports::ReplicaError::Client(
            "search_too_long".to_owned(),
        ))
    };
    if keeper_private::deadline_over() {
        return Err(too_long());
    }
    let left_keys: HashSet<String> = {
        let mut stmt = tx
            .prepare("SELECT key FROM meta WHERE key >= 'left:' AND key < 'left;'")
            .map_err(db_err)?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let mut rows = stmt.query([]).map_err(db_err)?;
        let mut out = HashSet::new();
        loop {
            if keeper_private::deadline_over() {
                return Err(too_long());
            }
            let Some(row) = rows.next().map_err(db_err)? else {
                break;
            };
            out.insert(row.get::<_, String>(0).map_err(db_err)?);
        }
        out
    };
    if keeper_private::deadline_over() {
        return Err(too_long());
    }

    let drive_rows: Vec<(String, String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT server, domain, drive, folder FROM drives \
                 WHERE folder IS NOT NULL \
                 ORDER BY server, domain, drive",
            )
            .map_err(db_err)?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let mut rows = stmt.query([]).map_err(db_err)?;
        let mut out = Vec::new();
        loop {
            if keeper_private::deadline_over() {
                return Err(too_long());
            }
            let Some(row) = rows.next().map_err(db_err)? else {
                break;
            };
            out.push((
                row.get(0).map_err(db_err)?,
                row.get(1).map_err(db_err)?,
                row.get(2).map_err(db_err)?,
                row.get(3).map_err(db_err)?,
            ));
        }
        out
    };

    let mut candidates: HashMap<(String, String), Vec<DriveCandidate>> = HashMap::new();
    for (server, domain, drive, folder) in drive_rows {
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        if drive == DOMAIN_WIDE || is_for_logs(&drive) || drive == RESERVED_DRIVE {
            continue;
        }
        if left_keys.contains(&LocalStore::left_key_for(&server, &domain)) {
            continue;
        }
        let (generation, marker, volume): (Option<String>, Option<String>, Option<String>) = tx
            .query_row(
                "SELECT \
                   (SELECT value FROM meta WHERE key = ?1), \
                   (SELECT value FROM meta WHERE key = ?2), \
                   (SELECT value FROM meta WHERE key = ?3)",
                params![
                    LocalStore::generation_key_for(&server, &domain, &drive),
                    LocalStore::marker_key_for(&server, &domain, &drive),
                    LocalStore::volume_key_for(&server, &domain, &drive),
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(db_err)?;
        candidates
            .entry((server, domain))
            .or_default()
            .push(DriveCandidate {
                drive,
                folder: PathBuf::from(folder),
                generation,
                marker,
                volume,
            });
    }

    Ok(RawFileBindings {
        left_keys,
        candidates,
    })
}

/// Refresh the in-memory bindings cache from an open [`LocalStore`] connection
/// after opening or committing a change. Bumps [`BINDINGS_REVISION`] when
/// `force_bump` is `true`, the cached bindings changed, or freshness could not
/// be verified (in which case the cached entry is invalidated). Under a
/// deadline that is over nothing is read and nothing taken back: opening wrote
/// nothing, and what is published counts only while it fits the file.
pub(crate) fn refresh_bindings_from_conn(
    path: &Path,
    owner_epoch: u64,
    conn: &mut rusqlite::Connection,
    force_bump: bool,
) {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let Some(_guard) = before_deadline(&lock, &key) else {
        return;
    };
    refresh_locked(key, owner_epoch, conn, force_bump, false);
}

/// `work` writes into the store at `path` through `conn`, and where `wrote`
/// says that it did, the bindings are read and published anew before anybody
/// who meets the changed file is answered: between the two it is not the file
/// the published ones were read from, and a drive would seem unreadable to
/// whoever asks just then. A storage error leaves nothing published. Once this
/// thread's deadline is over, nothing is written any more.
///
/// # Errors
///
/// `work`'s own, or `search_too_long` when the deadline was over before it.
pub(crate) fn write_and_publish<T>(
    path: &Path,
    owner_epoch: u64,
    conn: &mut rusqlite::Connection,
    force_bump: bool,
    wrote: impl FnOnce(&T) -> bool,
    work: impl FnOnce(&mut rusqlite::Connection) -> Result<T, FilesError>,
) -> Result<T, FilesError> {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let guard = before_deadline(&lock, &key);
    if guard.is_none() || keeper_private::deadline_over() {
        return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
            "search_too_long".to_owned(),
        )));
    }
    let done = work(conn);
    match &done {
        Ok(value) if wrote(value) => refresh_locked(key, owner_epoch, conn, force_bump, true),
        Err(FilesError::Storage(_)) => forget_locked(&key),
        Ok(_) | Err(_) => {}
    }
    done
}

/// [`refresh_bindings_from_conn`] of `key` for whoever holds its
/// [`path_lock`]. After a write of its own (`wrote`) what was published is
/// taken back when it cannot be read anew, whatever stopped it.
fn refresh_locked(
    key: PathBuf,
    owner_epoch: u64,
    conn: &mut rusqlite::Connection,
    force_bump: bool,
    wrote: bool,
) {
    let snapshot = capture_coherent_snapshot(&key, owner_epoch, conn);
    if snapshot.is_none() && !wrote && keeper_private::deadline_over() {
        return;
    }
    let mut cache = bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let changed = match snapshot {
        Some((stat, raw)) if CACHE_EPOCH.load(Ordering::SeqCst) == owner_epoch => {
            let changed = cache
                .get(&key)
                .is_none_or(|prev| prev.epoch != owner_epoch || prev.raw != raw);
            cache.insert(
                key,
                CachedFileBindings {
                    epoch: owner_epoch,
                    stat,
                    raw,
                },
            );
            changed
        }
        _ => cache.remove(&key).is_some(),
    };
    drop(cache);
    if force_bump || changed {
        bump_bindings_revision();
    }
}

/// Invalidate cached bindings after an error of a [`LocalStore`]'s opening,
/// where on-disk freshness is uncertain.
pub(crate) fn invalidate_bindings_on_error(path: &Path) {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let guard = before_deadline(&lock, &key);
    if guard.is_some() {
        forget_locked(&key);
    }
}

/// Fast close path for a [`LocalStore`] handle that performed no writes: when
/// the bindings cache already matches the file's current [`DbStat`] at
/// `owner_epoch`, drops `conn` without running `PRAGMA wal_checkpoint(TRUNCATE)`
/// or `BEGIN IMMEDIATE`, then verifies on-disk metadata did not move during
/// close (failing closed if an external writer changed the file). When the WAL
/// is already absent/empty, clears `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` before
/// dropping so SQLite unlinks empty `-wal`/`-shm` sidecars on last-connection
/// close with zero checkpoint I/O. Falls back to [`sync_bindings_on_close`]
/// whenever the cache is absent or out of date.
pub(crate) fn close_clean_conn(path: &Path, owner_epoch: u64, conn: rusqlite::Connection) {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let guard = before_deadline(&lock, &key);
    if guard.is_none() || keeper_private::deadline_over() {
        drop(conn);
        return;
    }
    if CACHE_EPOCH.load(Ordering::SeqCst) != owner_epoch {
        drop(conn);
        let mut cache = bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache
            .get(&key)
            .is_some_and(|entry| entry.epoch == owner_epoch)
        {
            cache.remove(&key);
            drop(cache);
            bump_bindings_revision();
        }
        return;
    }
    let stat_before = read_db_stat(&key).ok().flatten();
    let cache_matches = stat_before.as_ref().is_some_and(|stat| {
        bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .is_some_and(|entry| entry.epoch == owner_epoch && entry.stat == *stat)
    });
    if !cache_matches {
        drop(guard);
        let _ = conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            false,
        );
        sync_bindings_on_close(path, owner_epoch, conn);
        return;
    }
    let wal_was_empty = stat_before.as_ref().is_some_and(|stat| stat.wal.is_none());
    if wal_was_empty {
        let _ = conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            false,
        );
    }
    drop(conn);

    #[cfg(test)]
    tests::invoke_after_close_hook(&key);

    let stat_after = read_db_stat(&key).ok().flatten();
    let epoch_ok = CACHE_EPOCH.load(Ordering::SeqCst) == owner_epoch;
    let unchanged = match (&stat_before, &stat_after) {
        (Some(before), Some(after)) => {
            after == before || (wal_was_empty && after.db == before.db && after.wal.is_none())
        }
        _ => false,
    };
    if !epoch_ok || !unchanged {
        let removed = bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key)
            .is_some();
        if removed {
            bump_bindings_revision();
        }
    }
}

/// Checkpoint (non-blocking) and snapshot bindings from `conn` before closing
/// it, drop `conn`, and publish the post-close [`DbStat`] only when on-disk
/// metadata matches the pre-close snapshot (or an expected clean unlink of an
/// empty WAL) and `owner_epoch` is still current. Otherwise invalidate the
/// cached entry so subsequent reads fail closed. A search that was cut off
/// closes what it opened, and leaves what is published as it is: it wrote
/// nothing, and it counts only while it fits the file.
pub(crate) fn sync_bindings_on_close(
    path: &Path,
    owner_epoch: u64,
    mut conn: rusqlite::Connection,
) {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let guard = before_deadline(&lock, &key);
    if guard.is_none() || keeper_private::deadline_over() {
        drop(conn);
        return;
    }

    if CACHE_EPOCH.load(Ordering::SeqCst) != owner_epoch {
        drop(conn);
        let mut cache = bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache
            .get(&key)
            .is_some_and(|entry| entry.epoch == owner_epoch)
        {
            cache.remove(&key);
            drop(cache);
            bump_bindings_revision();
        }
        return;
    }

    let _ = conn.busy_timeout(Duration::ZERO);
    let (checkpoint_ok, busy, log) =
        match conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        }) {
            Ok((busy, log, _checkpointed)) => (true, busy, log),
            Err(_) => (false, 1, 1),
        };

    let Some((stat_mid, raw)) = capture_coherent_snapshot(&key, owner_epoch, &mut conn) else {
        drop(conn);
        if !keeper_private::deadline_over() {
            forget_locked(&key);
        }
        return;
    };

    let wal_was_empty = checkpoint_ok
        && busy == 0
        && log <= 0
        && stat_mid.wal.as_ref().is_none_or(|wal| wal.len == 0);

    drop(conn);

    #[cfg(test)]
    tests::invoke_after_close_hook(&key);

    let stat_after = read_db_stat(&key).ok().flatten();
    let mut cache = bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let epoch_ok = CACHE_EPOCH.load(Ordering::SeqCst) == owner_epoch;
    let changed = match stat_after {
        Some(after)
            if epoch_ok
                && (after == stat_mid
                    || (wal_was_empty && after.db == stat_mid.db && after.wal.is_none())) =>
        {
            let changed = cache
                .get(&key)
                .is_none_or(|prev| prev.epoch != owner_epoch || prev.raw != raw);
            cache.insert(
                key,
                CachedFileBindings {
                    epoch: owner_epoch,
                    stat: after,
                    raw,
                },
            );
            changed
        }
        _ => cache.remove(&key).is_some(),
    };
    drop(cache);
    if changed {
        bump_bindings_revision();
    }
}

/// What is published of the store `key`, of this domain, while it was read
/// from the very file `stat` tells of.
fn published(
    key: &Path,
    stat: &DbStat,
    server: &str,
    domain: &str,
) -> Option<(bool, Vec<DriveCandidate>)> {
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(key)
        .filter(|entry| entry.epoch == epoch && entry.stat == *stat)
        .map(|entry| entry.raw.for_domain(server, domain))
}

fn load_domain_bindings(
    db_path: &Path,
    server: &str,
    domain: &str,
    cancelled: &AtomicBool,
) -> Result<Option<(bool, Vec<DriveCandidate>)>, FilesError> {
    let key = cache_path_key(db_path);
    let lock = path_lock(&key);
    let _guard = loop {
        // The published bindings fit the file nearly always, and then nobody
        // is waited for. They do not while this program is between a write and
        // what it publishes of it ([`write_and_publish`]), and are looked at
        // again on every turn: one write may follow another at once, and the
        // lock between them is seldom to be had.
        if let Some(found) =
            read_db_stat(db_path)?.and_then(|stat| published(&key, &stat, server, domain))
        {
            return Ok(Some(found));
        }
        match lock.try_lock() {
            Ok(guard) => break guard,
            Err(TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(TryLockError::WouldBlock) if cancelled.load(Ordering::Acquire) => return Ok(None),
            Err(TryLockError::WouldBlock) => wait_a_turn(&key),
        }
    };

    let Some(stat) = read_db_stat(db_path)? else {
        bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        return Ok(None);
    };
    if let Some(found) = published(&key, &stat, server, domain) {
        return Ok(Some(found));
    }

    Err(FilesError::Storage(
        "local_db: no verified in-process binding snapshot".to_owned(),
    ))
}

/// Inspect `layout.local_db` strictly read-only and verify every non-reserved
/// bound drive folder for `(server, domain)` without opening file descriptors
/// or SQLite connections on `layout.local_db`, creating stores or WAL/SHM
/// sidecars, clearing `left`, adopting generations, or writing markers.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] if `layout.local_db` (or its `-wal` sidecar)
/// cannot be stat'ed (other than `NotFound`), is not a regular readable file,
/// or has no matching verified in-process binding snapshot.
pub fn verified_drives(
    layout: &Layout,
    server: &str,
    domain: &str,
) -> Result<DomainBindings, FilesError> {
    let never = AtomicBool::new(false);
    match verified_drives_cancellable(layout, server, domain, &never)? {
        Some(bindings) => Ok(bindings),
        None => Err(FilesError::Storage("verified_drives cancelled".to_owned())),
    }
}

/// Like [`verified_drives`], checking `cancelled` cooperatively before the
/// store lookup and between every drive folder / volume / marker check.
/// Returns `Ok(None)` when cancelled.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] under the same conditions as
/// [`verified_drives`].
pub fn verified_drives_cancellable(
    layout: &Layout,
    server: &str,
    domain: &str,
    cancelled: &AtomicBool,
) -> Result<Option<DomainBindings>, FilesError> {
    if cancelled.load(Ordering::Acquire) {
        return Ok(None);
    }
    let loaded = load_domain_bindings(&layout.local_db, server, domain, cancelled)?;
    if cancelled.load(Ordering::Acquire) {
        return Ok(None);
    }
    let Some((left, candidates)) = loaded else {
        return Ok(Some(DomainBindings::Active(ReadOnlyDrives::default())));
    };
    if left {
        return Ok(Some(DomainBindings::Left));
    }

    let mut drives = Vec::with_capacity(candidates.len());
    let mut incomplete = false;
    for candidate in candidates {
        if cancelled.load(Ordering::Acquire) {
            return Ok(None);
        }
        let (Some(generation), Some(marker)) = (candidate.generation, candidate.marker) else {
            incomplete = true;
            continue;
        };
        if generation.is_empty() || marker.is_empty() {
            incomplete = true;
            continue;
        }
        let Ok(dir) = DirHandle::open(&candidate.folder) else {
            incomplete = true;
            continue;
        };
        if cancelled.load(Ordering::Acquire) {
            return Ok(None);
        }
        if let Some(vol) = candidate.volume {
            if !matches!(
                volume::scan(&candidate.folder, Some(&vol)),
                Ok(VolumeStatus::Present { .. })
            ) {
                incomplete = true;
                continue;
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return Ok(None);
        }
        let marker_name = crate::folder::marker_name(server, domain, &candidate.drive);
        match dir.marker(&marker_name) {
            Marker::Here {
                generation: found,
                identity: file,
            } if found == generation && file == marker => {
                let folder = candidate.folder.canonicalize().unwrap_or(candidate.folder);
                drives.push(VerifiedDrive {
                    drive: candidate.drive,
                    folder,
                    generation,
                });
            }
            Marker::Here { .. } | Marker::Missing | Marker::Denied | Marker::Unreadable => {
                incomplete = true;
            }
        }
    }
    if cancelled.load(Ordering::Acquire) {
        return Ok(None);
    }
    drives.sort_by(|a, b| {
        (&a.drive, &a.folder, &a.generation).cmp(&(&b.drive, &b.folder, &b.generation))
    });

    Ok(Some(DomainBindings::Active(ReadOnlyDrives {
        drives,
        incomplete,
    })))
}

/// Strictly read-only manifest view over a single domain's replica. Holds no
/// [`LocalStore`], cache, or put queue, and creates no files or directories.
pub struct ManifestView {
    domain: String,
    source: Source,
    logs_hidden: bool,
}

impl ManifestView {
    /// Open a read-only manifest view over `source`'s replica.
    #[must_use]
    pub fn new(source: Source) -> Self {
        Self {
            domain: source.database.clone(),
            source,
            logs_hidden: false,
        }
    }

    /// Hide the reserved logs drive (matching [`crate::Files::without_logs`]).
    #[must_use]
    pub fn without_logs(mut self) -> Self {
        self.logs_hidden = true;
        self
    }

    /// Non-reserved drive names listed in `files_head.drives`, sorted by name.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Replica`] or [`FilesError::Row`] on replica failure.
    pub fn person_drives(&self) -> Result<Vec<String>, FilesError> {
        Ok(query_drives(&self.source, &self.domain)?
            .into_iter()
            .filter(|drive| !is_for_logs(&drive.name))
            .map(|drive| drive.name)
            .collect())
    }

    /// Entry ids whose `files_entry_sources` row names a source.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Replica`] on non-absent-table replica failure.
    pub fn labelled_entries(&self) -> Result<HashSet<String>, FilesError> {
        query_labelled_entries(&self.source, &self.domain)
    }

    /// Resolve a typed drive-relative path under the stored fold.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::PathRefused`], [`FilesError::NotFound`],
    /// [`FilesError::Row`], or [`FilesError::Replica`].
    pub fn resolve_path(&self, drive: &str, path: &str) -> Result<FileEntry, FilesError> {
        resolve_path_in(&self.source, &self.domain, self.logs_hidden, drive, path)
    }

    /// Look up one `files_entries` row by `id`, hiding reserved logs entries
    /// when [`Self::without_logs`] is set.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Row`] or [`FilesError::Replica`].
    pub fn entry(&self, id: &str) -> Result<Option<FileEntry>, FilesError> {
        let found = query_entry(&self.source, id)?;
        Ok(found.filter(|entry| !self.logs_hidden || !is_reserved_drive_key(&entry.drive_key)))
    }

    /// Derive the drive name and drive-relative path of `entry` by walking
    /// `parent_id` to its drive's root.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Row`] or [`FilesError::Replica`].
    pub fn path_of(&self, entry: &FileEntry) -> Result<(String, String), FilesError> {
        path_through_in(&self.source, entry, &mut Folders::default())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    use rusqlite::params;
    use tempfile::TempDir;

    use super::{
        bindings_revision, cache_path_key, clear_bindings_cache, invalidate_bindings, sidecar_path,
        subscribe_bindings_revision, verified_drives, verified_drives_cancellable, DomainBindings,
        ReadOnlyDrives,
    };
    use crate::folder::{marker_name, write_marker, DirHandle, Marker};
    use crate::local::{LocalStore, PendingRow, Row, Seen};
    use crate::{FilesError, Layout};

    fn test_serial_lock() -> &'static Mutex<()> {
        static SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
        &SERIAL
    }

    type PathHook = Arc<dyn Fn(&Path) + Send + Sync>;

    fn after_read_slots() -> &'static Mutex<HashMap<PathBuf, PathHook>> {
        static SLOTS: LazyLock<Mutex<HashMap<PathBuf, PathHook>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        &SLOTS
    }

    fn after_close_slots() -> &'static Mutex<HashMap<PathBuf, PathHook>> {
        static SLOTS: LazyLock<Mutex<HashMap<PathBuf, PathHook>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        &SLOTS
    }

    fn waiting_slots() -> &'static Mutex<HashMap<PathBuf, PathHook>> {
        static SLOTS: LazyLock<Mutex<HashMap<PathBuf, PathHook>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        &SLOTS
    }

    struct HookGuard {
        key: PathBuf,
        slots: &'static Mutex<HashMap<PathBuf, PathHook>>,
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            self.slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.key);
        }
    }

    fn on_after_read(path: &Path, hook: PathHook) -> HookGuard {
        let key = cache_path_key(path);
        after_read_slots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), hook);
        HookGuard {
            key,
            slots: after_read_slots(),
        }
    }

    fn on_after_close(path: &Path, hook: PathHook) -> HookGuard {
        let key = cache_path_key(path);
        after_close_slots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), hook);
        HookGuard {
            key,
            slots: after_close_slots(),
        }
    }

    /// `hook` at every turn somebody waits for a writer of `path`.
    fn on_waiting(path: &Path, hook: PathHook) -> HookGuard {
        let key = cache_path_key(path);
        waiting_slots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), hook);
        HookGuard {
            key,
            slots: waiting_slots(),
        }
    }

    pub(super) fn invoke_waiting_hook(key: &Path) {
        let hook = waiting_slots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned();
        if let Some(hook) = hook {
            hook(key);
        }
    }

    pub(super) fn invoke_after_read_hook(key: &Path) {
        let hook = after_read_slots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned();
        if let Some(hook) = hook {
            hook(key);
        }
    }

    pub(super) fn invoke_after_close_hook(key: &Path) {
        let hook = after_close_slots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned();
        if let Some(hook) = hook {
            hook(key);
        }
    }

    fn bind_verified_drive(
        store: &LocalStore,
        server: &str,
        domain: &str,
        drive: &str,
        folder: &Path,
    ) -> String {
        std::fs::create_dir_all(folder).expect("create drive folder");
        let name = marker_name(server, domain, drive);
        write_marker(folder, &name, "gen-1").expect("write marker");
        let dir = DirHandle::open(folder).expect("open dir handle");
        let Marker::Here {
            generation,
            identity,
        } = dir.marker(&name)
        else {
            panic!("expected written marker");
        };
        store
            .rebind_folder(drive, folder, &generation, &identity)
            .expect("rebind_folder");
        generation
    }

    #[test]
    fn absent_local_db_returns_active_empty() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        assert_eq!(
            verified_drives(&layout, "https://srv.example", "work").expect("absent is active"),
            DomainBindings::Active(ReadOnlyDrives::default())
        );
        assert!(!layout.local_db.exists());
    }

    #[test]
    fn non_regular_local_db_returns_error() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        std::fs::create_dir_all(&layout.local_db).expect("dir at local_db");
        let result = verified_drives(&layout, "https://srv.example", "work");
        assert!(
            matches!(result, Err(FilesError::Storage(_))),
            "directory at local_db must error, got: {result:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn permission_denied_local_db_returns_error() {
        use std::os::unix::fs::PermissionsExt as _;

        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if rustix::process::geteuid().as_raw() == 0 {
            return;
        }
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        {
            let store =
                LocalStore::open(&layout.local_db, "https://srv.example", "work").expect("open");
            store
                .set_folder("files", &dir.path().join("folder"))
                .expect("set_folder");
        }
        std::fs::set_permissions(&layout.local_db, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let result = verified_drives(&layout, "https://srv.example", "work");
        std::fs::set_permissions(&layout.local_db, std::fs::Permissions::from_mode(0o600))
            .expect("restore mode");
        assert!(
            matches!(result, Err(FilesError::Storage(_))),
            "permission error on local_db must fail closed instead of looking absent: {result:?}"
        );
    }

    #[test]
    fn closed_wal_store_outside_cache_refuses_sidecar_creation() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("open raw");
            conn.execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE drives (
                     server TEXT NOT NULL,
                     domain TEXT NOT NULL,
                     drive TEXT NOT NULL,
                     folder TEXT,
                     PRIMARY KEY (server, domain, drive)
                 );",
            )
            .expect("init wal schema");
        }
        let wal = sidecar_path(&layout.local_db, "-wal");
        let shm = sidecar_path(&layout.local_db, "-shm");
        assert!(!wal.exists(), "-wal must be absent after clean close");
        assert!(!shm.exists(), "-shm must be absent after clean close");
        let before_bytes = std::fs::read(&layout.local_db).expect("read db before");

        let result = verified_drives(&layout, "https://srv.example", "work");
        assert!(
            matches!(result, Err(FilesError::Storage(_))),
            "closed WAL store outside cache must error without creating sidecars: {result:?}"
        );
        assert!(!wal.exists(), "verified_drives must not create -wal");
        assert!(!shm.exists(), "verified_drives must not create -shm");
        assert_eq!(
            std::fs::read(&layout.local_db).expect("read db after"),
            before_bytes,
            "local_db bytes must remain unchanged"
        );
    }

    #[test]
    fn local_store_lifecycle_caches_closed_wal_tracks_left_and_respects_cancel() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let server = "https://srv.example";
        let domain = "work";
        let folder = dir.path().join("drive-files");
        std::fs::create_dir_all(&folder).expect("folder");

        let rev0 = bindings_revision();
        {
            let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
            assert!(bindings_revision() > rev0, "first open bumps revision");
            let rev1 = bindings_revision();
            store.set_folder("files", &folder).expect("set_folder");
            assert!(bindings_revision() > rev1, "set_folder bumps revision");
        }

        let wal = sidecar_path(&layout.local_db, "-wal");
        let shm = sidecar_path(&layout.local_db, "-shm");
        assert!(!wal.exists(), "-wal unlinked on LocalStore drop");
        assert!(!shm.exists(), "-shm unlinked on LocalStore drop");

        let DomainBindings::Active(ro) = verified_drives(&layout, server, domain).expect("hit")
        else {
            panic!("expected active domain");
        };
        assert!(
            ro.incomplete,
            "folder without generation/marker is incomplete"
        );
        assert!(ro.drives.is_empty());
        assert!(!wal.exists(), "cache hit must not create -wal");
        assert!(!shm.exists(), "cache hit must not create -shm");

        let cancelled = AtomicBool::new(true);
        assert_eq!(
            verified_drives_cancellable(&layout, server, domain, &cancelled).expect("cancel"),
            None
        );

        let rev_before_left = bindings_revision();
        {
            let store = LocalStore::open(&layout.local_db, server, domain).expect("reopen");
            store.mark_left().expect("mark_left");
        }
        assert!(
            bindings_revision() > rev_before_left,
            "mark_left bumps revision"
        );
        assert_eq!(
            verified_drives(&layout, server, domain).expect("left domain"),
            DomainBindings::Left
        );
        assert!(!wal.exists(), "left cache hit must not create -wal");
        assert!(!shm.exists(), "left cache hit must not create -shm");

        let rev_before_clear = bindings_revision();
        {
            let store = LocalStore::open(&layout.local_db, server, domain).expect("reopen");
            assert!(store.clear_left().expect("clear_left"));
        }
        assert!(
            bindings_revision() > rev_before_clear,
            "clear_left bumps revision"
        );
        assert!(matches!(
            verified_drives(&layout, server, domain).expect("active again"),
            DomainBindings::Active(_)
        ));
    }

    #[test]
    fn live_writer_normal_writes_keep_shm_read_marks_and_wal_unchanged() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let server = "https://srv.example";
        let domain = "work";
        let folder = dir.path().join("drive-files");

        let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
        let generation = bind_verified_drive(&store, server, domain, "files", &folder);
        let rev_after_bind = bindings_revision();

        // Advance the live WAL via ordinary non-binding store writes.
        store
            .upsert(&Row {
                entry_id: "e-live".to_owned(),
                drive: "files".to_owned(),
                content_id: "sha256:live".to_owned(),
                revision: "rev-1".to_owned(),
                at_ms: 1_000,
                last_used_ms: None,
                synced_at_ms: None,
                local_origin: true,
                pinned: false,
                release_at_ms: None,
                size_bytes: Some(128),
                fetch_tmp: None,
                fetch_done: None,
            })
            .expect("upsert");
        store
            .upsert_pending(&PendingRow {
                request_id: "req-live".to_owned(),
                entry_id: Some("e-live".to_owned()),
                parent_id: None,
                name: Some("doc.md".to_owned()),
                base_revision: None,
                content_id: "sha256:live".to_owned(),
                uploaded_at_ms: Some(1_000),
                outcome: None,
            })
            .expect("upsert_pending");
        assert!(
            store
                .set_seen(
                    &Seen {
                        entry_id: "e-live".to_owned(),
                        drive: "files".to_owned(),
                        path: "doc.md".to_owned(),
                        content_id: "sha256:live".to_owned(),
                        size: 128,
                        mtime_ns: 1_000_000,
                        inode: 42,
                    },
                    &generation,
                )
                .expect("set_seen"),
            "set_seen must match bound generation"
        );
        store.set_brought("sha256:live").expect("set_brought");
        assert_eq!(
            bindings_revision(),
            rev_after_bind,
            "non-binding writes keep cache fresh without bumping binding revision"
        );

        let wal = sidecar_path(&layout.local_db, "-wal");
        let shm = sidecar_path(&layout.local_db, "-shm");
        let wal_before = std::fs::read(&wal).expect("read -wal before");
        let shm_before = std::fs::read(&shm).expect("read -shm before");
        assert!(!wal_before.is_empty(), "-wal must contain live frames");
        assert!(
            shm_before.len() >= 136,
            "-shm must include the wal-index header and read marks"
        );

        let DomainBindings::Active(ro) =
            verified_drives(&layout, server, domain).expect("live verified_drives")
        else {
            panic!("expected active domain");
        };
        assert!(!ro.incomplete);
        assert_eq!(ro.drives.len(), 1);
        assert_eq!(ro.drives[0].drive, "files");
        assert_eq!(ro.drives[0].generation, generation);

        let wal_after = std::fs::read(&wal).expect("read -wal after");
        let shm_after = std::fs::read(&shm).expect("read -shm after");
        assert_eq!(
            shm_after, shm_before,
            "verified_drives must leave -shm (including read marks) byte-for-byte identical"
        );
        assert_eq!(
            wal_after, wal_before,
            "verified_drives must leave -wal byte-for-byte identical"
        );
    }

    #[test]
    fn closing_last_writer_and_unmanaged_stores_create_zero_sidecars_and_fail_closed() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let server = "https://srv.example";
        let domain = "work";
        let folder = dir.path().join("drive-files");

        let wal = sidecar_path(&layout.local_db, "-wal");
        let shm = sidecar_path(&layout.local_db, "-shm");

        let generation = {
            let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
            let gen = bind_verified_drive(&store, server, domain, "files", &folder);
            store.set_brought("sha256:closing").expect("set_brought");
            assert!(wal.exists() && shm.exists(), "sidecars exist while open");
            gen
        };
        assert!(!wal.exists(), "-wal unlinked on clean LocalStore drop");
        assert!(!shm.exists(), "-shm unlinked on clean LocalStore drop");
        let db_bytes_before = std::fs::read(&layout.local_db).expect("read db");

        let DomainBindings::Active(ro) =
            verified_drives(&layout, server, domain).expect("closed cache hit")
        else {
            panic!("expected active domain");
        };
        assert!(!ro.incomplete);
        assert_eq!(ro.drives.len(), 1);
        assert_eq!(ro.drives[0].drive, "files");
        assert_eq!(ro.drives[0].generation, generation);
        assert!(!wal.exists(), "cache hit must not create -wal");
        assert!(!shm.exists(), "cache hit must not create -shm");
        assert_eq!(
            std::fs::read(&layout.local_db).expect("read db after"),
            db_bytes_before
        );

        // Explicit invalidation and process-wide clear fail closed with zero sidecars.
        let rev_before_invalidate = bindings_revision();
        invalidate_bindings(&layout.local_db);
        assert!(bindings_revision() > rev_before_invalidate);
        assert!(matches!(
            verified_drives(&layout, server, domain),
            Err(FilesError::Storage(_))
        ));
        assert!(!wal.exists() && !shm.exists());

        {
            let _reopen = LocalStore::open(&layout.local_db, server, domain).expect("reopen");
        }
        assert!(matches!(
            verified_drives(&layout, server, domain),
            Ok(DomainBindings::Active(_))
        ));
        let rev_before_clear = bindings_revision();
        clear_bindings_cache();
        assert!(bindings_revision() > rev_before_clear);
        assert!(matches!(
            verified_drives(&layout, server, domain),
            Err(FilesError::Storage(_))
        ));
        assert!(!wal.exists() && !shm.exists());

        // External write landing right after `drop(conn)` during `LocalStore::drop`
        // invalidates the close snapshot so subsequent admission fails closed.
        let held_writer: Arc<Mutex<Option<rusqlite::Connection>>> = Arc::new(Mutex::new(None));
        {
            let store = LocalStore::open(&layout.local_db, server, domain).expect("reopen 2");
            let held_clone = Arc::clone(&held_writer);
            let left_key = LocalStore::left_key_for(server, domain);
            let _hook = on_after_close(
                &layout.local_db,
                Arc::new(move |db_path| {
                    let conn = rusqlite::Connection::open(db_path).expect("after-close open");
                    conn.execute(
                        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                        params![&left_key, domain],
                    )
                    .expect("after-close departure");
                    *held_clone.lock().unwrap_or_else(PoisonError::into_inner) = Some(conn);
                }),
            );
            drop(store);
        }
        assert!(
            matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ),
            "post-close external mutation must invalidate cache and fail closed"
        );
        held_writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();

        // An unmanaged rollback-journal database must also fail closed with zero sidecars.
        let rb_dir = TempDir::new().expect("rb tempdir");
        let rb_layout = Layout::under(rb_dir.path());
        {
            let conn = rusqlite::Connection::open(&rb_layout.local_db).expect("open rollback");
            conn.execute_batch(
                "PRAGMA journal_mode=DELETE;
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE drives (
                     server TEXT NOT NULL,
                     domain TEXT NOT NULL,
                     drive TEXT NOT NULL,
                     folder TEXT,
                     PRIMARY KEY (server, domain, drive)
                 );",
            )
            .expect("init rollback schema");
        }
        let rb_wal = sidecar_path(&rb_layout.local_db, "-wal");
        let rb_shm = sidecar_path(&rb_layout.local_db, "-shm");
        let rb_before = std::fs::read(&rb_layout.local_db).expect("read rollback db");
        assert!(!rb_wal.exists() && !rb_shm.exists());
        assert!(
            matches!(
                verified_drives(&rb_layout, server, domain),
                Err(FilesError::Storage(_))
            ),
            "unmanaged rollback-journal store must fail closed"
        );
        assert!(!rb_wal.exists(), "rollback check must not create -wal");
        assert!(!rb_shm.exists(), "rollback check must not create -shm");
        assert_eq!(
            std::fs::read(&rb_layout.local_db).expect("read rollback db after"),
            rb_before
        );
    }

    #[cfg(unix)]
    #[test]
    fn lock_probe_child_helper() {
        let Some(db_path) = std::env::var_os("KEEPER_TEST_LOCK_PROBE_DB") else {
            return;
        };
        let mode =
            std::env::var("KEEPER_TEST_LOCK_PROBE_MODE").unwrap_or_else(|_| "wal".to_owned());
        let conn = rusqlite::Connection::open(Path::new(&db_path)).expect("child open local_db");
        conn.busy_timeout(std::time::Duration::ZERO)
            .expect("child busy_timeout(0)");

        let begin_err = conn
            .execute_batch("BEGIN IMMEDIATE;")
            .expect_err("child BEGIN IMMEDIATE must observe parent's POSIX lock (SQLITE_BUSY)");
        assert_eq!(
            begin_err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy),
            "expected SQLITE_BUSY on BEGIN IMMEDIATE, got: {begin_err:?}"
        );

        if mode == "wal" {
            let mode_err = conn
                .query_row("PRAGMA journal_mode = DELETE;", [], |row| {
                    row.get::<_, String>(0)
                })
                .expect_err(
                    "child PRAGMA journal_mode=DELETE must observe parent's main-db POSIX SHARED_LOCK",
                );
            assert_eq!(
                mode_err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy),
                "expected SQLITE_BUSY on PRAGMA journal_mode=DELETE, got: {mode_err:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn second_process_observes_posix_fcntl_locks() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let run_child_probe = |db_path: &Path, mode: &str| {
            let exe = std::env::current_exe().expect("current_exe");
            let output = std::process::Command::new(exe)
                .args([
                    "--exact",
                    "read_only::tests::lock_probe_child_helper",
                    "--nocapture",
                ])
                .env("KEEPER_TEST_LOCK_PROBE_DB", db_path)
                .env("KEEPER_TEST_LOCK_PROBE_MODE", mode)
                .output()
                .expect("spawn lock probe child");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "lock probe child ({mode}) failed (status={:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
                output.status.code(),
            );
        };

        let server = "https://srv.example";
        let domain = "work";

        // 1. WAL store with live `LocalStore` + active `BEGIN IMMEDIATE` write lock.
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let folder = dir.path().join("drive-files");
        let store_a = LocalStore::open(&layout.local_db, server, domain).expect("open store_a");
        bind_verified_drive(&store_a, server, domain, "files", &folder);

        let writer = rusqlite::Connection::open(&layout.local_db).expect("open writer");
        writer
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("parent BEGIN IMMEDIATE");

        assert!(matches!(
            verified_drives(&layout, server, domain),
            Ok(DomainBindings::Active(ro)) if ro.drives.len() == 1
        ));
        {
            let _store_b =
                LocalStore::open(&layout.local_db, server, domain).expect("open store_b");
        }
        assert!(
            matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ),
            "contended publication while another writer holds BEGIN IMMEDIATE must fail closed"
        );

        run_child_probe(&layout.local_db, "wal");

        let wal = sidecar_path(&layout.local_db, "-wal");
        let shm = sidecar_path(&layout.local_db, "-shm");
        assert!(
            wal.exists() && shm.exists(),
            "child exit must not unlink parent's live WAL/SHM sidecars"
        );
        writer.execute_batch("ROLLBACK;").expect("rollback wal");
        drop(writer);
        drop(store_a);

        // 2. Rollback-journal store holding a direct POSIX `RESERVED_LOCK` on `files.sqlite`.
        let rb_dir = TempDir::new().expect("rb tempdir");
        let rb_layout = Layout::under(rb_dir.path());
        let rb_conn = rusqlite::Connection::open(&rb_layout.local_db).expect("open rollback");
        rb_conn
            .execute_batch("PRAGMA journal_mode = DELETE; CREATE TABLE t (n INTEGER);")
            .expect("init rollback");
        rb_conn
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO t VALUES (1);")
            .expect("rollback BEGIN IMMEDIATE");

        assert!(matches!(
            verified_drives(&rb_layout, server, domain),
            Err(FilesError::Storage(_))
        ));

        run_child_probe(&rb_layout.local_db, "rollback");

        rb_conn
            .execute_batch("ROLLBACK;")
            .expect("rollback rollback-db");
    }

    #[test]
    fn departure_during_cache_publication_never_serves_stale_active() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let server = "https://srv.example";
        let domain = "work";

        // 1. One-shot departure between `read_all_bindings` and `stat_after`:
        //    retry must observe `Left` and never publish stale pre-departure `Active`.
        {
            let dir = TempDir::new().expect("tempdir");
            let layout = Layout::under(dir.path());
            let folder = dir.path().join("drive-files");
            let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
            bind_verified_drive(&store, server, domain, "files", &folder);
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Ok(DomainBindings::Active(ro)) if ro.drives.len() == 1
            ));

            let fire_once = AtomicBool::new(true);
            let fired = Arc::new(AtomicUsize::new(0));
            let fired_clone = Arc::clone(&fired);
            let left_key = LocalStore::left_key_for(server, domain);
            let hook = on_after_read(
                &layout.local_db,
                Arc::new(move |db_path| {
                    if fire_once.swap(false, Ordering::AcqRel) {
                        let conn =
                            rusqlite::Connection::open(db_path).expect("concurrent departure conn");
                        conn.execute(
                            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                            params![&left_key, domain],
                        )
                        .expect("commit concurrent departure");
                        fired_clone.fetch_add(1, Ordering::SeqCst);
                    }
                }),
            );

            store
                .set_cursor("files", Some("cursor-1"))
                .expect("set_cursor");
            drop(hook);

            assert_eq!(fired.load(Ordering::SeqCst), 1);
            assert_eq!(
                verified_drives(&layout, server, domain).expect("retry published Left"),
                DomainBindings::Left
            );
            drop(store);
            assert_eq!(
                verified_drives(&layout, server, domain).expect("closed Left"),
                DomainBindings::Left
            );
        }

        // 2. Persistent contention across all publication retries:
        //    publication must invalidate the cache so `verified_drives` fails closed.
        {
            let dir = TempDir::new().expect("tempdir");
            let layout = Layout::under(dir.path());
            let folder = dir.path().join("drive-files");
            let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
            bind_verified_drive(&store, server, domain, "files", &folder);
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Ok(DomainBindings::Active(ro)) if ro.drives.len() == 1
            ));

            let rev_before = bindings_revision();
            let attempts = Arc::new(AtomicUsize::new(0));
            let attempts_clone = Arc::clone(&attempts);
            let left_key = LocalStore::left_key_for(server, domain);
            let hook = on_after_read(
                &layout.local_db,
                Arc::new(move |db_path| {
                    let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
                    let conn = rusqlite::Connection::open(db_path).expect("contention conn");
                    if n == 0 {
                        conn.execute(
                            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                            params![&left_key, domain],
                        )
                        .expect("commit departure");
                    } else {
                        conn.execute(
                            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                            params![format!("contention:{n}"), "1"],
                        )
                        .expect("commit contention write");
                    }
                }),
            );

            store
                .set_cursor("files", Some("cursor-2"))
                .expect("set_cursor");
            drop(hook);

            assert_eq!(attempts.load(Ordering::SeqCst), 2);
            assert!(
                bindings_revision() > rev_before,
                "cache invalidation on unstable publication must bump binding revision"
            );
            assert!(
                matches!(
                    verified_drives(&layout, server, domain),
                    Err(FilesError::Storage(_))
                ),
                "persistent contention must invalidate cache and fail closed"
            );
        }
    }

    #[test]
    fn conflicting_wal_writer_prevents_publication_and_post_commit_cannot_report_active() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let server = "https://srv.example";
        let domain = "work";
        let folder = dir.path().join("drive-files");

        let store_a = LocalStore::open(&layout.local_db, server, domain).expect("open store_a");
        bind_verified_drive(&store_a, server, domain, "files", &folder);
        assert!(matches!(
            verified_drives(&layout, server, domain),
            Ok(DomainBindings::Active(ro)) if ro.drives.len() == 1
        ));

        // Second WAL connection simulates an external departure writer holding
        // `WAL_WRITE_LOCK` after staging the departure row and before
        // committing (`mxFrame` publication).
        let writer = rusqlite::Connection::open(&layout.local_db).expect("open writer");
        let left_key = LocalStore::left_key_for(server, domain);
        writer
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("writer BEGIN IMMEDIATE");
        writer
            .execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![&left_key, domain],
            )
            .expect("writer stage departure");

        // Attempting to refresh via another `LocalStore` handle must observe
        // contention on `BEGIN IMMEDIATE`, invalidate the cache, and fail
        // closed rather than publishing stale `Active`.
        let rev_before = bindings_revision();
        let store_b = LocalStore::open(&layout.local_db, server, domain).expect("open store_b");
        assert!(
            bindings_revision() > rev_before,
            "contended publication must invalidate cache and bump binding revision"
        );
        assert!(
            matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ),
            "conflicting WAL writer must prevent publication and fail closed"
        );

        // Commit the departure and keep the writer open without checkpointing.
        // Subsequent lookups must still fail closed and never report `Active`.
        writer.execute_batch("COMMIT;").expect("writer COMMIT");
        assert!(
            matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ),
            "post-commit lookup with open writer must fail closed, never Active"
        );

        drop(store_b);
        drop(store_a);
        drop(writer);
    }

    #[test]
    fn clear_bindings_cache_invalidates_old_owner_drop_and_mid_capture_clear() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let server = "https://srv.example";
        let domain = "work";

        // (a) Clearing the cache while a `LocalStore` is open must prevent the
        // old handle's drop from republishing under the new cache epoch.
        {
            let dir = TempDir::new().expect("tempdir a");
            let layout = Layout::under(dir.path());
            let folder = dir.path().join("drive-files");

            let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
            bind_verified_drive(&store, server, domain, "files", &folder);
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Ok(DomainBindings::Active(ro)) if ro.drives.len() == 1
            ));

            clear_bindings_cache();
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ));

            drop(store);
            assert!(
                matches!(
                    verified_drives(&layout, server, domain),
                    Err(FilesError::Storage(_))
                ),
                "dropping an old-epoch LocalStore must not republish under the new epoch"
            );
        }

        // (b) Clearing the cache mid-capture must abort without retrying under
        // the new epoch and leave the store uncached.
        {
            let dir = TempDir::new().expect("tempdir b");
            let layout = Layout::under(dir.path());
            let folder = dir.path().join("drive-files");

            let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
            bind_verified_drive(&store, server, domain, "files", &folder);
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Ok(DomainBindings::Active(ro)) if ro.drives.len() == 1
            ));

            let calls = Arc::new(AtomicUsize::new(0));
            let calls_clone = Arc::clone(&calls);
            let hook = on_after_read(
                &layout.local_db,
                Arc::new(move |_| {
                    calls_clone.fetch_add(1, Ordering::SeqCst);
                    clear_bindings_cache();
                }),
            );

            store
                .set_cursor("files", Some("cursor-mid-clear"))
                .expect("set_cursor");
            drop(hook);

            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "mid-capture cache clear must not retry under the new epoch"
            );
            assert!(
                matches!(
                    verified_drives(&layout, server, domain),
                    Err(FilesError::Storage(_))
                ),
                "mid-capture cache clear must leave the store uncached and fail closed"
            );

            // Subsequent writes and drop on that stale handle must also refuse
            // to republish.
            store
                .set_cursor("files", Some("cursor-after-clear"))
                .expect("set_cursor after clear");
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ));
            drop(store);
            assert!(matches!(
                verified_drives(&layout, server, domain),
                Err(FilesError::Storage(_))
            ));
        }
    }

    #[test]
    fn subscribe_bindings_revision_wakes_on_local_invalidation() {
        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());

        let mut rx = subscribe_bindings_revision();
        let rev0 = *rx.borrow_and_update();
        assert!(
            !rx.has_changed().expect("watch open"),
            "fresh subscriber starts without pending change"
        );

        clear_bindings_cache();
        assert!(
            rx.has_changed().expect("watch open"),
            "clear_bindings_cache must mark subscriber changed immediately"
        );
        let rev1 = *rx.borrow_and_update();
        assert!(rev1 > rev0);
        assert!(!rx.has_changed().expect("watch open"));

        // Something is published, and taken back: that is told, once.
        let publish = || {
            drop(
                LocalStore::open(&layout.local_db, "https://srv.example", "work").expect("a store"),
            );
        };
        publish();
        let _ = *rx.borrow_and_update();
        invalidate_bindings(&layout.local_db);
        assert!(
            rx.has_changed().expect("watch open"),
            "invalidate_bindings must mark subscriber changed immediately"
        );
        let _ = *rx.borrow_and_update();
        invalidate_bindings(&layout.local_db);
        assert!(
            !rx.has_changed().expect("watch open"),
            "with nothing published nothing is taken back, and nobody is told"
        );
        let rev2 = *rx.borrow_and_update();
        assert!(rev2 > rev1);
        assert!(bindings_revision() >= rev2);
        assert!(!rx.has_changed().expect("watch open"));

        // Verify a parked async waiter also wakes immediately on invalidation.
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        publish();
        rt.block_on(async {
            let mut waiter = subscribe_bindings_revision();
            let task = tokio::spawn(async move {
                waiter.changed().await.expect("watch open");
                *waiter.borrow_and_update()
            });
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            assert!(
                !task.is_finished(),
                "waiter must remain parked before invalidation"
            );
            let rev_before = bindings_revision();
            invalidate_bindings(&layout.local_db);
            let observed = task.await.expect("waiter task");
            assert!(observed > rev_before);
        });
    }

    #[test]
    fn sync_bindings_on_close_runs_zero_sqlite_statements_when_deadline_over() {
        use super::{current_cache_epoch, sync_bindings_on_close};
        use rusqlite::hooks::Authorization;
        use std::time::{Duration, Instant};

        let dir = TempDir::new().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = crate::local::LocalStore::open(&layout.local_db, "https://hq.example", "mine")
            .expect("open");
        drop(store);

        // Control: uncancelled close executes SQLite checkpoint + snapshot reads.
        let control_stmts = Arc::new(AtomicUsize::new(0));
        {
            let mut conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
            let counter = Arc::clone(&control_stmts);
            conn.authorizer(Some(move |_ctx: rusqlite::hooks::AuthContext<'_>| {
                counter.fetch_add(1, Ordering::SeqCst);
                Authorization::Allow
            }))
            .expect("authorizer");
            sync_bindings_on_close(&layout.local_db, current_cache_epoch(), conn);
        }
        assert!(
            control_stmts.load(Ordering::SeqCst) > 0,
            "uncancelled sync_bindings_on_close control must execute SQLite statements"
        );

        // Cancelled close must execute ZERO SQLite statements, and take back
        // nothing of what is published.
        let published = bindings_revision();
        let known = verified_drives(&layout, "https://hq.example", "mine").expect("published");
        let cancelled_stmts = Arc::new(AtomicUsize::new(0));
        {
            let mut conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
            let counter = Arc::clone(&cancelled_stmts);
            conn.authorizer(Some(move |_ctx: rusqlite::hooks::AuthContext<'_>| {
                counter.fetch_add(1, Ordering::SeqCst);
                Authorization::Allow
            }))
            .expect("authorizer");
            let expired = Arc::new(AtomicBool::new(true));
            keeper_private::with_deadline(
                Instant::now() + Duration::from_secs(60),
                expired,
                || {
                    sync_bindings_on_close(&layout.local_db, current_cache_epoch(), conn);
                },
            );
        }
        assert_eq!(
            cancelled_stmts.load(Ordering::SeqCst),
            0,
            "cancelled sync_bindings_on_close must execute ZERO SQLite statements"
        );
        assert_eq!(bindings_revision(), published);
        assert_eq!(
            verified_drives(&layout, "https://hq.example", "mine").expect("still published"),
            known
        );
    }

    /// One pass writes again and again and has the store's lock again at once.
    /// Whoever asks between two of its writes is answered by what was published
    /// after the first, and waits for no gap in the lock.
    #[test]
    fn a_reader_is_answered_while_writes_follow_one_another() {
        use super::{current_cache_epoch, path_lock, refresh_locked};
        use std::sync::mpsc;
        use std::time::Duration;

        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let (server, domain) = ("https://srv.example", "work");
        let store = LocalStore::open(&layout.local_db, server, domain).expect("open");
        bind_verified_drive(&store, server, domain, "files", &dir.path().join("files"));
        let known = verified_drives(&layout, server, domain).expect("published");

        let key = cache_path_key(&layout.local_db);
        let lock = path_lock(&key);
        let writing = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut conn = rusqlite::Connection::open(&layout.local_db).expect("the writer");
        conn.execute("INSERT INTO meta (key, value) VALUES ('first', '1')", [])
            .expect("the first write");
        let (waits, waiting) = mpsc::channel();
        let _hook = on_waiting(
            &layout.local_db,
            Arc::new(move |_| {
                let _ = waits.send(());
            }),
        );
        std::thread::scope(|scope| {
            let (answer, answered) = mpsc::channel();
            let layout = &layout;
            scope.spawn(move || {
                let _ = answer.send(verified_drives(layout, server, domain));
            });
            waiting
                .recv_timeout(Duration::from_secs(10))
                .expect("it waits for what is written to be published");
            refresh_locked(key.clone(), current_cache_epoch(), &mut conn, false, true);
            // The lock is not let go before the answer.
            let given = answered.recv_timeout(Duration::from_secs(10));
            drop(writing);
            assert_eq!(given.expect("answered").expect("read"), known);
        });
    }

    /// A search that is cut off waits out nobody's write, whether it opens a
    /// store, writes into one or closes it, and writes nothing any more. What
    /// is published stays, and so does what everybody was told.
    #[test]
    fn who_is_cut_off_waits_for_no_writer_and_takes_nothing_back() {
        use super::{current_cache_epoch, path_lock, refresh_bindings_from_conn};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let _serial = test_serial_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let dir = TempDir::new().expect("tempdir");
        let layout = Layout::under(dir.path());
        let (server, domain) = ("https://srv.example", "work");
        let open = || LocalStore::open(&layout.local_db, server, domain);
        let store = open().expect("open");
        bind_verified_drive(&store, server, domain, "files", &dir.path().join("files"));
        let known = verified_drives(&layout, server, domain).expect("published");
        let told = bindings_revision();
        let too_long = |error: FilesError| {
            matches!(
                error,
                FilesError::Replica(keeper_ports::ReplicaError::Client(ref code))
                    if code == "search_too_long"
            )
        };

        let closing = Mutex::new(Some(open().expect("another")));
        let opens: &(dyn Fn() -> bool + Sync) = &|| open().is_err_and(too_long);
        let writes: &(dyn Fn() -> bool + Sync) = &|| store.set_brought("late").is_err_and(too_long);
        let closes: &(dyn Fn() -> bool + Sync) = &|| {
            drop(
                closing
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take(),
            );
            true
        };
        let lock = path_lock(&cache_path_key(&layout.local_db));
        for (what, act) in [("open", opens), ("write", writes), ("close", closes)] {
            let writing = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let off = Arc::new(AtomicBool::new(false));
            let (waits, waiting) = mpsc::channel();
            let _hook = on_waiting(
                &layout.local_db,
                Arc::new(move |_| {
                    let _ = waits.send(());
                }),
            );
            std::thread::scope(|scope| {
                let (end, ended) = mpsc::channel();
                let under = Arc::clone(&off);
                scope.spawn(move || {
                    let at = Instant::now() + Duration::from_secs(600);
                    let _ = end.send(keeper_private::with_deadline(at, under, act));
                });
                let waited = waiting.recv_timeout(Duration::from_secs(10));
                off.store(true, Ordering::SeqCst);
                // The writer goes on until it is over.
                let over = ended.recv_timeout(Duration::from_secs(10));
                drop(writing);
                waited.unwrap_or_else(|_| panic!("{what} waits for the writer"));
                assert!(
                    over.unwrap_or_else(|_| panic!("{what} is cut off")),
                    "{what}"
                );
            });
        }
        assert!(
            store.brought().expect("read").is_empty(),
            "nothing was written late"
        );

        // Cut off with nobody in the way: while it opens, and as it closes.
        let cut_off = |act: &dyn Fn()| {
            let at = Instant::now() + Duration::from_secs(600);
            keeper_private::with_deadline(at, Arc::new(AtomicBool::new(true)), act);
        };
        cut_off(&|| {
            let mut conn = rusqlite::Connection::open(&layout.local_db).expect("opened");
            refresh_bindings_from_conn(&layout.local_db, current_cache_epoch(), &mut conn, false);
        });
        let closing = std::cell::Cell::new(Some(open().expect("another")));
        cut_off(&|| drop(closing.take()));

        assert_eq!(bindings_revision(), told, "nobody was told of a change");
        assert_eq!(
            verified_drives(&layout, server, domain).expect("still published"),
            known
        );
    }

    #[test]
    fn capture_coherent_snapshot_aborts_after_data_version_with_only_rollback() {
        use super::{capture_coherent_snapshot, current_cache_epoch};
        use rusqlite::hooks::{AuthAction, Authorization};
        use std::time::{Duration, Instant};

        let dir = TempDir::new().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = crate::local::LocalStore::open(&layout.local_db, "https://hq.example", "mine")
            .expect("open");
        for i in 0..3 {
            let folder = dir.path().join(format!("drive-{i}"));
            std::fs::create_dir_all(&folder).expect("folder");
            store.set_folder(&format!("d{i}"), &folder).expect("bind");
        }
        drop(store);

        let off = Arc::new(AtomicBool::new(false));
        let non_rollback_after_cancel = Arc::new(AtomicUsize::new(0));
        let mut conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
        {
            let off_hook = Arc::clone(&off);
            let after_hook = Arc::clone(&non_rollback_after_cancel);
            conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                let is_rollback = matches!(
                    ctx.action,
                    AuthAction::Transaction {
                        operation: rusqlite::hooks::TransactionOperation::Rollback,
                        ..
                    }
                );
                if off_hook.load(Ordering::SeqCst) && !is_rollback {
                    after_hook.fetch_add(1, Ordering::SeqCst);
                }
                if matches!(
                    ctx.action,
                    AuthAction::Pragma {
                        pragma_name: "data_version",
                        ..
                    }
                ) {
                    off_hook.store(true, Ordering::SeqCst);
                }
                Authorization::Allow
            }))
            .expect("authorizer");
        }

        let snap = keeper_private::with_deadline(
            Instant::now() + Duration::from_secs(60),
            Arc::clone(&off),
            || capture_coherent_snapshot(&layout.local_db, current_cache_epoch(), &mut conn),
        );
        assert!(snap.is_none(), "cancelled snapshot capture must abort");
        assert!(off.load(Ordering::SeqCst), "data_version trigger fired");
        assert_eq!(
            non_rollback_after_cancel.load(Ordering::SeqCst),
            0,
            "zero reads or pragmas may run after data_version cancellation (only ROLLBACK cleanup)"
        );
        assert!(
            conn.is_autocommit(),
            "transaction must be cleanly rolled back so WAL_WRITE_LOCK is released"
        );
    }

    #[test]
    fn read_all_bindings_tx_aborts_after_prepare_and_between_rows() {
        use super::read_all_bindings_tx;
        use rusqlite::hooks::{AuthAction, Authorization};
        use std::time::{Duration, Instant};

        let dir = TempDir::new().expect("dir");
        let layout = Layout::under(&dir.path().join("state"));
        let store = crate::local::LocalStore::open(&layout.local_db, "https://hq.example", "mine")
            .expect("open");
        for i in 0..50 {
            let folder = dir.path().join(format!("drive-{i:03}"));
            std::fs::create_dir_all(&folder).expect("folder");
            store
                .set_folder(&format!("d{i:03}"), &folder)
                .expect("bind");
        }
        drop(store);

        // 1. Cancel during `SELECT key FROM meta` preparation: `drives` SELECT
        // must never even be prepared or executed.
        for target_table in ["meta", "drives"] {
            let off = Arc::new(AtomicBool::new(false));
            let after_cancel_auths = Arc::new(AtomicUsize::new(0));
            let mut conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
            {
                let off_hook = Arc::clone(&off);
                let after_hook = Arc::clone(&after_cancel_auths);
                let target = target_table.to_owned();
                conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                    let is_rollback = matches!(
                        ctx.action,
                        AuthAction::Transaction {
                            operation: rusqlite::hooks::TransactionOperation::Rollback,
                            ..
                        }
                    );
                    let is_read_of_target = matches!(
                        ctx.action,
                        AuthAction::Read { table_name, .. } if table_name == target
                    );
                    if off_hook.load(Ordering::SeqCst) && !is_rollback && !is_read_of_target {
                        after_hook.fetch_add(1, Ordering::SeqCst);
                    }
                    if is_read_of_target {
                        off_hook.store(true, Ordering::SeqCst);
                    }
                    Authorization::Allow
                }))
                .expect("authorizer");
            }
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .expect("tx");
            let err = keeper_private::with_deadline(
                Instant::now() + Duration::from_secs(60),
                Arc::clone(&off),
                || read_all_bindings_tx(&tx),
            )
            .expect_err("prepare-time cancellation must abort");
            tx.rollback().expect("rollback");
            assert!(
                matches!(
                    err,
                    FilesError::Replica(keeper_ports::ReplicaError::Client(ref msg))
                        if msg == "search_too_long"
                ),
                "{target_table}: unexpected error {err:?}"
            );
            assert!(off.load(Ordering::SeqCst), "{target_table}: trigger fired");
            assert_eq!(
                after_cancel_auths.load(Ordering::SeqCst),
                0,
                "{target_table}: zero subsequent statements after prepare cancellation"
            );
        }

        // 2. Cancel on the first row stepped in `drives` via progress_handler:
        // remaining rows must not be stepped (verified via progress step count).
        let mut conn = rusqlite::Connection::open(&layout.local_db).expect("conn");
        let off = Arc::new(AtomicBool::new(false));
        let steps_after_cancel = Arc::new(AtomicUsize::new(0));
        let rows_started = Arc::new(AtomicBool::new(false));
        {
            let off_hook = Arc::clone(&off);
            let started = Arc::clone(&rows_started);
            let after = Arc::clone(&steps_after_cancel);
            conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                if matches!(
                    ctx.action,
                    AuthAction::Read {
                        table_name: "drives",
                        ..
                    }
                ) {
                    started.store(true, Ordering::SeqCst);
                }
                if off_hook.load(Ordering::SeqCst)
                    && !matches!(
                        ctx.action,
                        AuthAction::Transaction {
                            operation: rusqlite::hooks::TransactionOperation::Rollback,
                            ..
                        }
                    )
                {
                    after.fetch_add(1, Ordering::SeqCst);
                }
                Authorization::Allow
            }))
            .expect("authorizer");
        }
        {
            let off_prog = Arc::clone(&off);
            let started = Arc::clone(&rows_started);
            conn.progress_handler(
                1,
                Some(move || {
                    if started.load(Ordering::SeqCst) {
                        off_prog.store(true, Ordering::SeqCst);
                    }
                    false
                }),
            )
            .expect("progress");
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .expect("tx");
        let err = keeper_private::with_deadline(
            Instant::now() + Duration::from_secs(60),
            Arc::clone(&off),
            || read_all_bindings_tx(&tx),
        )
        .expect_err("mid-iteration cancellation must abort");
        tx.rollback().expect("rollback");
        assert!(matches!(
            err,
            FilesError::Replica(keeper_ports::ReplicaError::Client(ref msg))
                if msg == "search_too_long"
        ));
        assert_eq!(steps_after_cancel.load(Ordering::SeqCst), 0);
    }
}
