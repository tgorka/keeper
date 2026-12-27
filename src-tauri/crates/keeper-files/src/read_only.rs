//! Strictly read-only, non-adopting drive binding checks and replica manifest
//! queries.
//!
//! Unlike [`crate::Files::new`] and [`crate::Files::folder_is_here`], nothing
//! in this module creates directories or SQLite files (nor WAL/SHM sidecars),
//! clears a domain's `left` flag, adopts pre-generation bindings, writes folder
//! markers, or mutates `seen` rows. Any incomplete or unavailable drive binding
//! is skipped and reported via [`ReadOnlyDrives::incomplete`].

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::SystemTime;

use keeper_files_api::rows::Entry as FileEntry;
use keeper_files_api::rules::is_reserved_drive_key;
use keeper_files_api::RESERVED_DRIVE;
use keeper_folder::volume::{self, VolumeStatus};
use keeper_ports::Source;
use rusqlite::{params, OpenFlags, TransactionBehavior};

use crate::folder::{DirHandle, Marker};
use crate::local::store::{db_err, LocalStore, BUSY_TIMEOUT};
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

/// Cheap, non-blocking monotonic revision bumped whenever an in-process
/// [`LocalStore`] opens a new/changed store or mutates drive bindings or
/// domain departure state.
#[must_use]
pub fn bindings_revision() -> u64 {
    BINDINGS_REVISION.load(Ordering::SeqCst)
}

fn bump_bindings_revision() {
    BINDINGS_REVISION.fetch_add(1, Ordering::SeqCst);
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ino_dev: (u64, u64),
}

impl FileFingerprint {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let ino_dev = {
            use std::os::unix::fs::MetadataExt as _;
            (meta.ino(), meta.dev())
        };
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            ino_dev,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WalFingerprint {
    file: FileFingerprint,
    header_len: usize,
    header: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DbFingerprint {
    db: FileFingerprint,
    /// First up-to-100 bytes of `files.sqlite` (covers SQLite's change counter
    /// and header as well as SQLCipher's page-1 salt/ciphertext) to catch
    /// same-size writes within a single filesystem mtime tick.
    db_header_len: usize,
    db_header: [u8; 100],
    /// Non-empty `-wal` sidecar fingerprint (`None` when absent or 0 bytes,
    /// since a 0-byte WAL carries zero frames).
    wal: Option<WalFingerprint>,
}

struct DbProbe {
    fingerprint: DbFingerprint,
    wal_exists: bool,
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
    fingerprint: DbFingerprint,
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

/// Build a percent-encoded SQLite `file:` URI for strictly read-only access
/// with `readonly_shm=1` so SQLite never opens `-shm` with `O_RDWR|O_CREAT`.
fn readonly_sqlite_uri(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(abs.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = format!("/{}", abs.to_string_lossy().replace('\\', "/")).into_bytes();
    // Empty authority (`file://`) for leading `/` so a path beginning with two
    // slashes does not have its first segment parsed as an authority.
    let mut uri = match bytes.first() {
        Some(b'/') => "file://",
        _ => "file:",
    }
    .to_owned();
    for byte in bytes {
        match byte {
            b'/' | b':' | b'-' | b'_' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                uri.push(char::from(byte));
            }
            _ => {
                let _ = write!(uri, "%{byte:02X}");
            }
        }
    }
    uri.push_str("?mode=ro&readonly_shm=1");
    uri
}

fn read_prefix(file: &mut File, buf: &mut [u8]) -> Result<usize, std::io::Error> {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(total)
}

/// Probe `db_path` (pure `O_RDONLY`) and its `-wal` sidecar (`symlink_metadata`)
/// without creating or writing any file.
///
/// Returns `Ok(None)` ONLY when `db_path` itself does not exist (`NotFound`).
/// Permission errors, non-regular files, and non-`NotFound` `-wal` errors
/// return `Err(FilesError::Storage(_))`.
fn read_db_probe(db_path: &Path) -> Result<Option<DbProbe>, FilesError> {
    let wal_path = sidecar_path(db_path, "-wal");
    for _ in 0..2 {
        let mut db_file = match File::open(db_path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(FilesError::storage("local_db", &err)),
        };
        let db_meta = db_file
            .metadata()
            .map_err(|err| FilesError::storage("local_db", &err))?;
        if !db_meta.is_file() {
            return Err(FilesError::Storage(
                "local_db is not a regular file".to_owned(),
            ));
        }
        let mut db_header = [0_u8; 100];
        let db_header_len = read_prefix(&mut db_file, &mut db_header)
            .map_err(|err| FilesError::storage("local_db", &err))?;
        drop(db_file);

        let (wal_exists, wal) = match std::fs::symlink_metadata(&wal_path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (false, None),
            Err(err) => return Err(FilesError::storage("local_db_wal", &err)),
            Ok(wal_meta) => {
                if !wal_meta.is_file() {
                    return Err(FilesError::Storage(
                        "local_db_wal is not a regular file".to_owned(),
                    ));
                }
                if wal_meta.len() == 0 {
                    (true, None)
                } else {
                    let mut wal_file = match File::open(&wal_path) {
                        Ok(file) => file,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(err) => return Err(FilesError::storage("local_db_wal", &err)),
                    };
                    let open_meta = wal_file
                        .metadata()
                        .map_err(|err| FilesError::storage("local_db_wal", &err))?;
                    if !open_meta.is_file() {
                        return Err(FilesError::Storage(
                            "local_db_wal is not a regular file".to_owned(),
                        ));
                    }
                    let mut wal_header = [0_u8; 32];
                    let wal_header_len = read_prefix(&mut wal_file, &mut wal_header)
                        .map_err(|err| FilesError::storage("local_db_wal", &err))?;
                    (
                        true,
                        Some(WalFingerprint {
                            file: FileFingerprint::from_metadata(&open_meta),
                            header_len: wal_header_len,
                            header: wal_header,
                        }),
                    )
                }
            }
        };

        return Ok(Some(DbProbe {
            fingerprint: DbFingerprint {
                db: FileFingerprint::from_metadata(&db_meta),
                db_header_len,
                db_header,
                wal,
            },
            wal_exists,
        }));
    }
    Err(FilesError::Storage(
        "local_db_wal changed concurrently during probe".to_owned(),
    ))
}

fn read_all_bindings(conn: &mut rusqlite::Connection) -> Result<RawFileBindings, FilesError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(db_err)?;

    let left_keys: HashSet<String> = {
        let mut stmt = tx
            .prepare("SELECT key FROM meta WHERE key >= 'left:' AND key < 'left;'")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<HashSet<_>, _>>().map_err(db_err)?
    };

    let drive_rows: Vec<(String, String, String, String)> = {
        let mut stmt = tx
            .prepare(
                "SELECT server, domain, drive, folder FROM drives \
                 WHERE folder IS NOT NULL \
                 ORDER BY server, domain, drive",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
    };

    let mut candidates: HashMap<(String, String), Vec<DriveCandidate>> = HashMap::new();
    for (server, domain, drive, folder) in drive_rows {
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
/// `force_bump` is `true` or the cached bindings changed.
pub(crate) fn refresh_bindings_from_conn(
    path: &Path,
    conn: &mut rusqlite::Connection,
    force_bump: bool,
) {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let raw = read_all_bindings(conn).ok();
    let probe = read_db_probe(&key).ok().flatten();
    let mut cache = bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let changed = match (raw, probe) {
        (Some(raw), Some(probe)) => {
            let changed = cache.get(&key).is_none_or(|prev| prev.raw != raw);
            cache.insert(
                key,
                CachedFileBindings {
                    fingerprint: probe.fingerprint,
                    raw,
                },
            );
            changed
        }
        _ => {
            cache.remove(&key);
            true
        }
    };
    drop(cache);
    if force_bump || changed {
        bump_bindings_revision();
    }
}

/// Snapshot bindings from `conn` before closing it, drop `conn` (allowing
/// SQLite to checkpoint and unlink `-wal`/`-shm` when it is the last handle),
/// and store the post-close [`DbFingerprint`] so subsequent read-only checks
/// hit the in-memory cache without reopening SQLite or creating sidecars.
pub(crate) fn sync_bindings_on_close(path: &Path, mut conn: rusqlite::Connection) {
    let key = cache_path_key(path);
    let lock = path_lock(&key);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let raw = read_all_bindings(&mut conn).ok();
    drop(conn);
    let probe = read_db_probe(&key).ok().flatten();
    let mut cache = bindings_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let changed = match (raw, probe) {
        (Some(raw), Some(probe)) => {
            let changed = cache.get(&key).is_none_or(|prev| prev.raw != raw);
            cache.insert(
                key,
                CachedFileBindings {
                    fingerprint: probe.fingerprint,
                    raw,
                },
            );
            changed
        }
        _ => {
            cache.remove(&key);
            true
        }
    };
    drop(cache);
    if changed {
        bump_bindings_revision();
    }
}

fn load_domain_bindings(
    db_path: &Path,
    server: &str,
    domain: &str,
) -> Result<Option<(bool, Vec<DriveCandidate>)>, FilesError> {
    let key = cache_path_key(db_path);
    let lock = path_lock(&key);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);

    let Some(probe) = read_db_probe(db_path)? else {
        let mut cache = bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        cache.remove(&key);
        return Ok(None);
    };

    {
        let cache = bindings_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = cache
            .get(&key)
            .filter(|entry| entry.fingerprint == probe.fingerprint)
        {
            return Ok(Some(entry.raw.for_domain(server, domain)));
        }
    }

    // Cache miss: refuse to open a WAL (or encrypted) store whose `-wal` or
    // `-shm` sidecar is absent so SQLite can never create sidecars during a
    // read-only check. Plain rollback-journal SQLite files touch neither.
    let is_plain_rollback_journal = probe.fingerprint.db_header_len >= 20
        && &probe.fingerprint.db_header[..16] == b"SQLite format 3\0"
        && probe.fingerprint.db_header[18] != 2
        && probe.fingerprint.db_header[19] != 2;

    if !is_plain_rollback_journal {
        if !probe.wal_exists {
            return Err(FilesError::Storage(
                "local_db: WAL sidecar absent; refusing read-only sidecar creation".to_owned(),
            ));
        }
        let shm_path = sidecar_path(db_path, "-shm");
        match std::fs::symlink_metadata(&shm_path) {
            Ok(shm_meta) if shm_meta.is_file() => {}
            Ok(_) => {
                return Err(FilesError::Storage(
                    "local_db_shm is not a regular file".to_owned(),
                ));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(FilesError::Storage(
                    "local_db: SHM sidecar absent; refusing read-only sidecar creation".to_owned(),
                ));
            }
            Err(err) => return Err(FilesError::storage("local_db_shm", &err)),
        }
    }

    let uri = readonly_sqlite_uri(db_path);
    let mut conn = rusqlite::Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(db_err)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(db_err)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA temp_store = MEMORY;")
        .map_err(db_err)?;

    let raw = read_all_bindings(&mut conn)?;
    drop(conn);

    if let Ok(Some(after_probe)) = read_db_probe(db_path) {
        if after_probe.fingerprint == probe.fingerprint {
            let mut cache = bindings_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.insert(
                key,
                CachedFileBindings {
                    fingerprint: after_probe.fingerprint,
                    raw: raw.clone(),
                },
            );
        }
    }

    Ok(Some(raw.for_domain(server, domain)))
}

/// Inspect `layout.local_db` strictly read-only and verify every non-reserved
/// bound drive folder for `(server, domain)` without creating stores, WAL/SHM
/// sidecars, clearing `left`, adopting generations, or writing markers.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] if `layout.local_db` cannot be opened (other
/// than `NotFound`), is not a regular file, is a closed WAL store outside the
/// in-memory bindings cache, or fails to query read-only.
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
    let Some((left, candidates)) = load_domain_bindings(&layout.local_db, server, domain)? else {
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
            Marker::Here { .. } | Marker::Missing | Marker::Unreadable => {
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

    use std::sync::atomic::AtomicBool;

    use tempfile::TempDir;

    use super::{
        bindings_revision, sidecar_path, verified_drives, verified_drives_cancellable,
        DomainBindings, ReadOnlyDrives,
    };
    use crate::local::LocalStore;
    use crate::{FilesError, Layout};

    #[test]
    fn absent_local_db_returns_active_empty() {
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

        let result = verified_drives(&layout, "https://srv.example", "work");
        assert!(
            matches!(result, Err(FilesError::Storage(_))),
            "closed WAL store outside cache must error without creating sidecars: {result:?}"
        );
        assert!(!wal.exists(), "verified_drives must not create -wal");
        assert!(!shm.exists(), "verified_drives must not create -shm");
    }

    #[test]
    fn local_store_lifecycle_caches_closed_wal_tracks_left_and_respects_cancel() {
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
}
