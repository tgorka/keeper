//! Device-local SQLite store for one `(server, domain)` of `keeper-files`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{params, OptionalExtension, TransactionBehavior};

use crate::moved::NamedPlaces;
use crate::FilesError;

const LOCAL_STORE_SCHEMA_VERSION: i64 = 4;
pub(crate) const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(5_000);
/// How long between two looks at a store that another opener is creating.
const BUSY_AGAIN: std::time::Duration = std::time::Duration::from_millis(10);

const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS drives (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    drive TEXT NOT NULL,
    folder TEXT,
    release_setting TEXT,
    release_ttl_ms INTEGER,
    cursor TEXT,
    last_scheduled_ms INTEGER,
    PRIMARY KEY (server, domain, drive)
);
CREATE TABLE IF NOT EXISTS materialized (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    drive TEXT NOT NULL,
    content_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    last_used_ms INTEGER,
    synced_at_ms INTEGER,
    local_origin INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    release_at_ms INTEGER,
    size_bytes INTEGER,
    fetch_tmp TEXT,
    fetch_done INTEGER,
    PRIMARY KEY (server, domain, entry_id)
);
CREATE TABLE IF NOT EXISTS pins (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    drive TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (server, domain, entry_id)
);
CREATE TABLE IF NOT EXISTS pin_rules (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    drive TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    pattern TEXT NOT NULL,
    PRIMARY KEY (server, domain, drive, ordinal)
);
CREATE TABLE IF NOT EXISTS pending (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    request_id TEXT NOT NULL,
    entry_id TEXT,
    parent_id TEXT,
    name TEXT,
    base_revision TEXT,
    content_id TEXT NOT NULL,
    uploaded_at_ms INTEGER,
    outcome TEXT,
    PRIMARY KEY (server, domain, request_id)
);
CREATE TABLE IF NOT EXISTS seen (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    drive TEXT NOT NULL,
    path TEXT NOT NULL,
    content_id TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    mtime_ns TEXT NOT NULL,
    inode TEXT NOT NULL,
    PRIMARY KEY (server, domain, entry_id)
);
CREATE TABLE IF NOT EXISTS drive_roles (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    drive TEXT NOT NULL,
    role TEXT NOT NULL,
    folder TEXT NOT NULL,
    PRIMARY KEY (server, domain, drive, role)
);
CREATE TABLE IF NOT EXISTS brought (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    content_id TEXT NOT NULL,
    unnamed_since_ms INTEGER,
    PRIMARY KEY (server, domain, content_id)
);
CREATE TABLE IF NOT EXISTS mark_cleanups (
    server TEXT NOT NULL,
    domain TEXT NOT NULL,
    id TEXT NOT NULL,
    entry_id TEXT NOT NULL,
    descriptor TEXT NOT NULL,
    request_id TEXT NOT NULL,
    expected_revision TEXT NOT NULL,
    confirmed INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (server, domain, id)
);
CREATE INDEX IF NOT EXISTS materialized_drive ON materialized(server, domain, drive);
CREATE INDEX IF NOT EXISTS pins_drive ON pins(server, domain, drive);
CREATE INDEX IF NOT EXISTS seen_drive ON seen(server, domain, drive);
";

/// One durable mark-cleanup obligation tracked outside the byte-upload queue
/// (`files-queue.json`): staged before sending `files.reverse` or
/// `Files::restore`'s `files.put`, reconciled against `files_receipts` (and
/// `files.history` if `expected_revision` was superseded), and deleted only
/// once the command is known not to have landed or its file's mark is off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkCleanup {
    pub id: String,
    pub entry_id: String,
    pub descriptor: String,
    pub request_id: String,
    pub expected_revision: String,
    /// `true` once the command is known to have been accepted and only taking
    /// the mark off `entry_id` remains.
    pub confirmed: bool,
}

/// One `seen` row (119.2): the file in a drive's folder whose bytes this
/// device last knew to be `content_id`, where it was and its identity then.
/// Write-back compares the disk with it: an unchanged identity is not read
/// again, a different one is looked at, and a missing file is a candidate
/// delete or move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// The entry the file is.
    pub entry_id: String,
    /// Its drive.
    pub drive: String,
    /// Drive-relative path where it was.
    pub path: String,
    /// The bytes it held.
    pub content_id: String,
    /// Its size when it held them.
    pub size: u64,
    /// Its mtime (ns since the epoch) when it held them.
    pub mtime_ns: i128,
    /// Its inode when it held them.
    pub inode: u64,
}

/// A folder's device and inode.
pub type FolderId = (u64, u64);

/// One `materialized` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Entry identifier.
    pub entry_id: String,
    /// Drive name.
    pub drive: String,
    /// Content identifier.
    pub content_id: String,
    /// Entry revision.
    pub revision: String,
    /// Materialization timestamp in milliseconds.
    pub at_ms: i64,
    /// Last-use timestamp in milliseconds.
    pub last_used_ms: Option<i64>,
    /// Sync timestamp in milliseconds for locally originated entries.
    pub synced_at_ms: Option<i64>,
    /// Whether this entry originated locally on this device.
    pub local_origin: bool,
    /// Whether this entry is pinned locally.
    pub pinned: bool,
    /// Scheduled release timestamp in milliseconds.
    pub release_at_ms: Option<i64>,
    /// Size of the entry content in bytes.
    pub size_bytes: Option<u64>,
    /// The temporary file of a fetch in flight (its file name only), or `None`.
    pub fetch_tmp: Option<String>,
    /// Number of bytes fetched so far for an in-flight fetch.
    pub fetch_done: Option<u64>,
}

/// One `drives` row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DriveRow {
    /// Drive name.
    pub drive: String,
    /// Local folder path for the drive.
    pub folder: Option<PathBuf>,
    /// Release policy setting for the drive.
    pub release_setting: Option<String>,
    /// Release time-to-live in milliseconds.
    pub release_ttl_ms: Option<u64>,
    /// Sync cursor for the drive.
    pub cursor: Option<String>,
    /// Timestamp of the last scheduled run in milliseconds.
    pub last_scheduled_ms: Option<i64>,
}

/// A drive's folder binding as one snapshot (119.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderBinding {
    /// The folder chosen for the drive.
    pub folder: Option<PathBuf>,
    /// The generation written into the folder's marker when it was chosen.
    pub generation: Option<String>,
    /// The identity of the marker file that carries the generation.
    pub marker: Option<String>,
}

/// One `pending` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRow {
    /// Request identifier.
    pub request_id: String,
    /// Target entry identifier, if any.
    pub entry_id: Option<String>,
    /// Parent entry identifier, if any.
    pub parent_id: Option<String>,
    /// Entry name, if any.
    pub name: Option<String>,
    /// Base revision expected for the update, if any.
    pub base_revision: Option<String>,
    /// Content identifier being uploaded.
    pub content_id: String,
    /// Timestamp when the content was uploaded, in milliseconds.
    pub uploaded_at_ms: Option<i64>,
    /// Recorded outcome of the pending operation.
    pub outcome: Option<String>,
}

/// Device-local SQLite store scoped to one `(server, domain)`.
#[derive(Debug)]
pub struct LocalStore {
    path: PathBuf,
    owner_epoch: u64,
    conn: Option<Mutex<rusqlite::Connection>>,
    /// Whether this handle wrote (or failed a write) to the SQLite file.
    /// Read-only handles avoid redundant `PRAGMA wal_checkpoint(TRUNCATE)`
    /// on drop when the in-process bindings cache already matches the file.
    dirty: AtomicBool,
    server: String,
    domain: String,
}

impl Drop for LocalStore {
    fn drop(&mut self) {
        let Some(mutex) = self.conn.take() else {
            return;
        };
        let conn = mutex.into_inner().unwrap_or_else(PoisonError::into_inner);
        if !self.dirty.load(Ordering::Acquire) && conn.total_changes() == 0 {
            crate::read_only::close_clean_conn(&self.path, self.owner_epoch, conn);
        } else {
            crate::read_only::sync_bindings_on_close(&self.path, self.owner_epoch, conn);
        }
    }
}

/// Install a deadline-aware SQLite busy handler bounded by [`BUSY_TIMEOUT`]:
/// sleeps in [`BUSY_AGAIN`] slices and stops immediately when an active search
/// deadline expires instead of blocking inside SQLite's default busy sleep.
pub(crate) fn install_busy_handler(conn: &mut rusqlite::Connection) -> rusqlite::Result<()> {
    let mut until: Option<std::time::Instant> = None;
    conn.busy_handler(Some(move |tries: i32| {
        if keeper_private::deadline_over() {
            return false;
        }
        let now = std::time::Instant::now();
        let end = if tries == 0 {
            let end = now + BUSY_TIMEOUT;
            until = Some(end);
            end
        } else {
            until.unwrap_or(now)
        };
        if now >= end {
            return false;
        }
        let sleep_for = end.saturating_duration_since(now).min(BUSY_AGAIN);
        std::thread::sleep(sleep_for);
        !keeper_private::deadline_over()
    }))
}

/// A transaction of `conn` that writes. It has the store from the beginning: one that reads
/// first is turned away at once, however long it would wait, if another handle wrote since.
pub(super) fn to_write(
    conn: &rusqlite::Connection,
) -> Result<rusqlite::Transaction<'_>, FilesError> {
    rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(db_err)
}

impl LocalStore {
    /// Open (creating the parent directory and the schema) the store at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the parent directory cannot be created,
    /// the database cannot be opened, or schema initialization fails.
    pub fn open(path: &Path, server: &str, domain: &str) -> Result<Self, FilesError> {
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| FilesError::Storage(format!("local: {e}")))?;
            }
        }
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        let written = Self::last_written(path);
        let owner_epoch = crate::read_only::current_cache_epoch();
        let mut conn = rusqlite::Connection::open(path).map_err(db_err)?;
        // Prevent SQLite's implicit WAL checkpoint on close while this handle
        // remains read-only; cleared before any write or fallback close.
        let _ = conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        );
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        let too_long = || {
            FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            ))
        };
        install_busy_handler(&mut conn).map_err(db_err)?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        if let Err(error) = conn.execute_batch("PRAGMA synchronous = NORMAL;") {
            return Err(if keeper_private::deadline_over() {
                too_long()
            } else {
                db_err(error)
            });
        }
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        if let Err(error) = conn.execute_batch("PRAGMA cache_size = -16384;") {
            return Err(if keeper_private::deadline_over() {
                too_long()
            } else {
                db_err(error)
            });
        }
        // Turning a new store to WAL answers busy at once while another opener
        // looks at it: SQLite does not wait there, whatever its timeout. Two
        // parts of keeper open a domain's files as it starts, so wait here.
        let cache_path = crate::read_only::cache_path_key(path);
        let until = std::time::Instant::now() + BUSY_TIMEOUT;
        // Interrupt even blocked DDL / busy_timeout waits while preparing if
        // the caller's deadline expires; cleared immediately afterwards so
        // transaction cleanup (`ROLLBACK`) is never interrupted.
        let _ = conn.progress_handler(1, Some(keeper_private::deadline_over));
        let mut prepared_wrote = false;
        let prepared = loop {
            if keeper_private::deadline_over() {
                break Err(too_long());
            }
            match Self::prepare(&conn, written, &mut prepared_wrote) {
                Ok(()) => break Ok(()),
                Err(error) => {
                    if keeper_private::deadline_over() {
                        break Err(too_long());
                    }
                    if !is_busy(&error) || std::time::Instant::now() >= until {
                        break Err(db_err(error));
                    }
                    std::thread::sleep(BUSY_AGAIN);
                }
            }
        };
        let _ = conn.progress_handler(0, None::<fn() -> bool>);
        // Cut off, an opening has nothing to take back of what is published:
        // that counts only while it fits the file.
        if let Err(error) = prepared {
            if !keeper_private::deadline_over() {
                crate::read_only::invalidate_bindings_on_error(&cache_path);
            }
            return Err(error);
        }
        if prepared_wrote {
            let _ = conn.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                false,
            );
        }
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        crate::read_only::refresh_bindings_from_conn(&cache_path, owner_epoch, &mut conn, false);
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        Ok(Self {
            path: cache_path,
            owner_epoch,
            conn: Some(Mutex::new(conn)),
            dirty: AtomicBool::new(prepared_wrote),
            server: server.to_owned(),
            domain: domain.to_owned(),
        })
    }

    /// When the store at `path`, or its log, was written last.
    fn last_written(path: &Path) -> Option<i128> {
        let mut log = path.as_os_str().to_owned();
        log.push("-wal");
        let written = |file: &Path| {
            let sample = keeper_folder::stability::FileSample::of(file).ok()??;
            Some(sample.mtime_ns)
        };
        written(path).max(written(Path::new(&log)))
    }

    /// Bring the store to this schema; nothing where it has it. Sets `*wrote`
    /// to `true` as soon as schema initialization or `note_run` writes to the
    /// store so retry attempts never forget an earlier partial DDL commit.
    fn prepare(
        conn: &rusqlite::Connection,
        written: Option<i128>,
        wrote: &mut bool,
    ) -> rusqlite::Result<()> {
        let interrupted = || {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
                None,
            )
        };
        if keeper_private::deadline_over() {
            return Err(interrupted());
        }
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if keeper_private::deadline_over() {
            return Err(interrupted());
        }
        if version < LOCAL_STORE_SCHEMA_VERSION {
            *wrote = true;
            for batch in [SCHEMA, super::held::SCHEMA] {
                for stmt in batch.split(';') {
                    let stmt = stmt.trim();
                    if stmt.is_empty() {
                        continue;
                    }
                    if keeper_private::deadline_over() {
                        return Err(interrupted());
                    }
                    conn.execute_batch(stmt)?;
                }
            }
            if keeper_private::deadline_over() {
                return Err(interrupted());
            }
            conn.execute_batch(&Self::unmark_on_write())?;
            if keeper_private::deadline_over() {
                return Err(interrupted());
            }
            conn.pragma_update(None, "user_version", LOCAL_STORE_SCHEMA_VERSION)?;
        }
        if keeper_private::deadline_over() {
            return Err(interrupted());
        }
        if Self::note_run(conn, written)? {
            *wrote = true;
        }
        Ok(())
    }

    /// The domain this device left, if `mark_left` was called (`meta` key `left`).
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn left(&self) -> Result<Option<String>, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![self.left_key()],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)
    }

    /// The domain this store belongs to.
    pub(crate) fn domain(&self) -> &str {
        &self.domain
    }

    /// The server its domain is of.
    pub(crate) fn server(&self) -> &str {
        &self.server
    }

    /// How often the domain was left on this device, by whichever process.
    pub(crate) fn departures(&self) -> Result<i64, FilesError> {
        departures(&*self.conn()?, &self.departures_key()).map_err(db_err)
    }

    /// Whether the domain is still held at `departures_then` (not marked left, and `departures`
    /// has not moved). Read-only and never held across disk I/O or `sync_all`.
    pub(crate) fn is_held(&self, departures_then: i64) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        let marked: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1)",
                params![self.left_key()],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        if marked {
            return Ok(false);
        }
        let now = departures(&conn, &self.departures_key()).map_err(db_err)?;
        Ok(now == departures_then)
    }

    /// The `meta` key that counts the departures: unlike the mark it stays when the domain is
    /// joined again.
    fn departures_key(&self) -> String {
        format!("departures:{}:{}", self.server, self.domain)
    }

    /// The `meta` key recording that a full directory purge for this departure has not finished.
    fn purge_key(&self) -> String {
        format!("purge_pending:{}:{}", self.server, self.domain)
    }

    /// The `meta` key recording that a shared-layout domain-scoped departure cleanup (`fence_left`)
    /// has not finished yet; while set, this domain's local ownership rows stay intact so cleanup
    /// can classify and mark ambiguous unstamped entries before deleting them.
    fn fence_key(&self) -> String {
        format!("fence_pending:{}:{}", self.server, self.domain)
    }

    /// The departure generation recorded by an unfinished full directory purge, if any.
    pub(crate) fn purge_pending(&self) -> Result<Option<i64>, FilesError> {
        let conn = self.conn()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.purge_key()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        match value {
            None => Ok(None),
            Some(text) => text
                .parse::<i64>()
                .map(Some)
                .map_err(|_| FilesError::Storage("local: bad purge_pending value".into())),
        }
    }

    /// The departure generation recorded by an unfinished domain-scoped `fence_left` cleanup, if any.
    pub(crate) fn fence_pending(&self) -> Result<Option<i64>, FilesError> {
        let conn = self.conn()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.fence_key()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        match value {
            None => Ok(None),
            Some(text) => text
                .parse::<i64>()
                .map(Some)
                .map_err(|_| FilesError::Storage("local: bad fence_pending value".into())),
        }
    }

    /// Record that the full directory purge for departure generation `expected` finished:
    /// atomically deletes this domain's local ownership rows and clears `purge_pending` only if
    /// it still names `expected`.
    pub(crate) fn finish_purge_rows(&self, expected: i64) -> Result<bool, FilesError> {
        self.with_write_if(
            true,
            |&finished| finished,
            |conn| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                let pending: Option<String> = tx
                    .query_row(
                        "SELECT value FROM meta WHERE key = ?1",
                        params![self.purge_key()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(db_err)?;
                if pending.as_deref() != Some(expected.to_string().as_str()) {
                    return Ok(false);
                }
                self.delete_domain_rows(&tx)?;
                tx.execute(
                    "DELETE FROM meta WHERE key = ?1 AND value = ?2",
                    params![self.purge_key(), expected.to_string()],
                )
                .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    /// Record that the full directory purge for departure generation `expected` finished.
    /// Clears the marker and deletes this domain's local ownership rows only if `purge_pending`
    /// still names `expected`.
    #[cfg(all(test, feature = "module"))]
    pub(crate) fn clear_purge_pending(&self, expected: i64) -> Result<(), FilesError> {
        self.finish_purge_rows(expected).map(|_| ())
    }

    /// Clear the `left` marker only if `departures == expected` and neither `purge_pending` nor
    /// `fence_pending` is set. Prevents a concurrent `leave()` or `fence_left()` that advanced
    /// `departures` from having its fresh `left` marker accidentally cleared by an in-flight
    /// rejoin of an earlier generation.
    pub(crate) fn clear_left_if_generation(&self, expected: i64) -> Result<bool, FilesError> {
        self.with_write_if(
            true,
            |&removed| removed,
            |conn| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                let has_pending: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1 OR key = ?2)",
                        params![self.purge_key(), self.fence_key()],
                        |row| row.get(0),
                    )
                    .map_err(db_err)?;
                let current = departures(&tx, &self.departures_key()).map_err(db_err)?;
                if has_pending || current != expected {
                    return Ok(false);
                }
                let removed = tx
                    .execute("DELETE FROM meta WHERE key = ?1", params![self.left_key()])
                    .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                Ok(removed > 0)
            },
        )
    }

    /// Whether any table or domain-scoped `meta` key in this SQLite file belongs to another
    /// `(server, domain)`. Never swallows SQLite errors so callers treat unreadable stores
    /// conservatively as potentially shared.
    pub(crate) fn has_other_domain(&self) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        for table in [
            "drives",
            "materialized",
            "pins",
            "pin_rules",
            "pending",
            "seen",
            "brought",
            "mark_cleanups",
            "unsure",
            "unwalked",
            "held",
        ] {
            let exists: bool = conn
                .query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM {table} WHERE server != ?1 OR domain != ?2)"
                    ),
                    params![&self.server, &self.domain],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if exists {
                return Ok(true);
            }
        }
        let mut stmt = conn.prepare("SELECT key FROM meta").map_err(db_err)?;
        let keys = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        let exact_tags = ["left", "departures", "purge_pending", "fence_pending"];
        let prefix_tags = [
            "volume",
            "pin_floor",
            "split_move",
            "own_save",
            "blind",
            "asides",
            "zones",
            "named",
            "dirat",
            "dirid",
            "folder_gen",
            "folder_marker",
            "stop_dirid",
            "stop_dirat",
            "held_id",
            "last_copy",
            "conflict_copy",
            "server_had",
        ];
        for key in keys {
            let key = key.map_err(db_err)?;
            for tag in exact_tags {
                let tag_prefix = format!("{tag}:");
                if key.starts_with(&tag_prefix)
                    && key != format!("{tag}:{}:{}", self.server, self.domain)
                {
                    return Ok(true);
                }
            }
            for tag in prefix_tags {
                let tag_prefix = format!("{tag}:");
                if key.starts_with(&tag_prefix)
                    && !key.starts_with(&format!("{tag}:{}:{}:", self.server, self.domain))
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Whether this `(server, domain)` has a `pending` row for `request_id`.
    pub(crate) fn own_domain_owns_request(&self, request_id: &str) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending \
             WHERE server = ?1 AND domain = ?2 AND request_id = ?3)",
            params![&self.server, &self.domain, request_id],
            |row| row.get(0),
        )
        .map_err(db_err)
    }

    /// Whether another `(server, domain)` in this store has a `pending` row for `request_id`.
    pub(crate) fn other_domain_owns_request(&self, request_id: &str) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending \
             WHERE (server != ?1 OR domain != ?2) AND request_id = ?3)",
            params![&self.server, &self.domain, request_id],
            |row| row.get(0),
        )
        .map_err(db_err)
    }

    /// Whether this `(server, domain)` positively owns `id` in any domain-scoped local table.
    pub(crate) fn own_domain_owns_id(&self, id: &str) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        for table in ["materialized", "pins", "seen", "unsure", "held"] {
            let exists: bool = conn
                .query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM {table} \
                         WHERE server = ?1 AND domain = ?2 AND entry_id = ?3)"
                    ),
                    params![&self.server, &self.domain, id],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if exists {
                return Ok(true);
            }
        }
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending \
             WHERE server = ?1 AND domain = ?2 AND (entry_id = ?3 OR parent_id = ?3))",
            params![&self.server, &self.domain, id],
            |row| row.get(0),
        )
        .map_err(db_err)
    }

    /// Whether another `(server, domain)` in this store positively owns `id` in any domain-scoped
    /// local table.
    pub(crate) fn other_domain_owns_id(&self, id: &str) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        for table in ["materialized", "pins", "seen", "unsure", "held"] {
            let exists: bool = conn
                .query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM {table} \
                         WHERE (server != ?1 OR domain != ?2) AND entry_id = ?3)"
                    ),
                    params![&self.server, &self.domain, id],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if exists {
                return Ok(true);
            }
        }
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending \
             WHERE (server != ?1 OR domain != ?2) AND (entry_id = ?3 OR parent_id = ?3))",
            params![&self.server, &self.domain, id],
            |row| row.get(0),
        )
        .map_err(db_err)
    }

    /// Upgrade a legacy pre-generation `left` marker (`left` set, no `purge_pending`, and
    /// `departures == 0`) by atomically advancing `departures` to `1` without recording
    /// `purge_pending`. Because pre-generation `30232adf5` used the same `left` marker for both
    /// `leave` and shared-layout `fence_left`, callers follow up with a domain-scoped purge of
    /// this domain's queue entries and drafts rather than whole-directory `purge_layout`.
    pub(crate) fn upgrade_legacy_left(&self) -> Result<Option<i64>, FilesError> {
        self.with_write_if(true, Option::is_some, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let marked: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1)",
                    params![self.left_key()],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if !marked {
                return Ok(None);
            }
            let has_pending: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM meta WHERE key = ?1 OR key = ?2)",
                    params![self.purge_key(), self.fence_key()],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if has_pending {
                return Ok(None);
            }
            let current = departures(&tx, &self.departures_key()).map_err(db_err)?;
            if current > 0 {
                return Ok(None);
            }
            let next = 1_i64;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.departures_key(), next.to_string()],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(Some(next))
        })
    }

    /// In one transaction: delete this server and domain's rows of `materialized`,
    /// `pins`, `pin_rules`, `pending`, `seen`, and `brought`, set `meta` key `left` to `domain`,
    /// and advance the departure counter.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the transaction fails.
    pub fn mark_left(&self) -> Result<(), FilesError> {
        self.with_write(true, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            self.delete_domain_rows(&tx)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.left_key(), &self.domain],
            )
            .map_err(db_err)?;
            let left = departures(&tx, &self.departures_key()).map_err(db_err)? + 1;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.departures_key(), left.to_string()],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)
        })
    }

    /// Durably record a departure (`left` + incremented `departures` +
    /// `purge_pending = <new departures>`) BEFORE any fallible filesystem cleanup, while retaining
    /// this domain's local ownership rows until [`Self::finish_purge_rows`] runs after cleanup
    /// succeeds. Returns the committed departure generation.
    pub(crate) fn mark_left_and_purge(&self) -> Result<i64, FilesError> {
        self.with_write(true, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.left_key(), &self.domain],
            )
            .map_err(db_err)?;
            let left = departures(&tx, &self.departures_key()).map_err(db_err)? + 1;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.departures_key(), left.to_string()],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.purge_key(), left.to_string()],
            )
            .map_err(db_err)?;
            super::held::clear_ended_whole_tx(&tx)?;
            tx.commit().map_err(db_err)?;
            Ok(left)
        })
    }

    /// Durably record a shared-layout departure (`left` + incremented `departures` +
    /// `fence_pending = <new departures>`) BEFORE any fallible filesystem cleanup, while retaining
    /// this domain's local ownership rows until [`Self::finish_fence_rows`] runs after cleanup
    /// succeeds.
    pub(crate) fn mark_fence_pending(&self) -> Result<i64, FilesError> {
        self.with_write(true, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.left_key(), &self.domain],
            )
            .map_err(db_err)?;
            let left = departures(&tx, &self.departures_key()).map_err(db_err)? + 1;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.departures_key(), left.to_string()],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.fence_key(), left.to_string()],
            )
            .map_err(db_err)?;
            super::held::clear_ended_whole_tx(&tx)?;
            tx.commit().map_err(db_err)?;
            Ok(left)
        })
    }

    /// Delete this domain's local ownership rows and clear `fence_pending` once domain-scoped
    /// filesystem cleanup for generation `expected` has succeeded.
    pub(crate) fn finish_fence_rows(&self, expected: i64) -> Result<bool, FilesError> {
        self.with_write_if(
            true,
            |&finished| finished,
            |conn| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                let pending: Option<String> = tx
                    .query_row(
                        "SELECT value FROM meta WHERE key = ?1",
                        params![self.fence_key()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(db_err)?;
                if pending.as_deref() != Some(expected.to_string().as_str()) {
                    return Ok(false);
                }
                self.delete_domain_rows(&tx)?;
                tx.execute(
                    "DELETE FROM meta WHERE key = ?1 AND value = ?2",
                    params![self.fence_key(), expected.to_string()],
                )
                .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    fn delete_domain_rows(&self, tx: &rusqlite::Transaction<'_>) -> Result<(), FilesError> {
        tx.execute(
            "DELETE FROM materialized WHERE server = ?1 AND domain = ?2",
            params![&self.server, &self.domain],
        )
        .map_err(db_err)?;
        tx.execute(
            "DELETE FROM pins WHERE server = ?1 AND domain = ?2",
            params![&self.server, &self.domain],
        )
        .map_err(db_err)?;
        tx.execute(
            "DELETE FROM pin_rules WHERE server = ?1 AND domain = ?2",
            params![&self.server, &self.domain],
        )
        .map_err(db_err)?;
        for table in [
            "pending",
            "seen",
            "brought",
            "mark_cleanups",
            "unsure",
            "unwalked",
            "held",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE server = ?1 AND domain = ?2"),
                params![&self.server, &self.domain],
            )
            .map_err(db_err)?;
        }
        for prefix in [
            format!("volume:{}:{}:", self.server, self.domain),
            format!("folder_gen:{}:{}:", self.server, self.domain),
            format!("folder_marker:{}:{}:", self.server, self.domain),
            format!("blind:{}:{}:", self.server, self.domain),
            format!("pin_floor:{}:{}:", self.server, self.domain),
            format!("stop_dirid:{}:{}:", self.server, self.domain),
            format!("stop_dirat:{}:{}:", self.server, self.domain),
            format!("held_id:{}:{}:", self.server, self.domain),
            format!("last_copy:{}:{}:", self.server, self.domain),
            format!("own_save:{}:{}:", self.server, self.domain),
            format!("conflict_copy:{}:{}:", self.server, self.domain),
            format!("server_had:{}:{}:", self.server, self.domain),
        ] {
            tx.execute(
                "DELETE FROM meta WHERE substr(key, 1, length(?1)) = ?1",
                params![prefix],
            )
            .map_err(db_err)?;
        }
        super::held::clear_ended_whole_tx(tx)?;
        Ok(())
    }

    /// The `seen` row of `entry_id`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn seen(&self, entry_id: &str) -> Result<Option<Seen>, FilesError> {
        let conn = self.conn()?;
        // Asked of every file here, each round.
        conn.prepare_cached(
            "SELECT entry_id, drive, path, content_id, size_bytes, mtime_ns, inode FROM seen \
             WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
        )
        .and_then(|mut stmt| {
            stmt.query_row(params![&self.server, &self.domain, entry_id], map_seen)
        })
        .optional()
        .map_err(db_err)
    }

    /// Every `seen` row of `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn seen_in(&self, drive: &str) -> Result<Vec<Seen>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT entry_id, drive, path, content_id, size_bytes, mtime_ns, inode FROM seen \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 ORDER BY path",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain, drive], map_seen)
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Insert or replace `seen`'s row, only while `seen.drive`'s folder is
    /// still at `generation` (fenced in the same statement): work that began
    /// under a folder since chosen again records nothing. Whether it wrote.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_seen(&self, seen: &Seen, generation: &str) -> Result<bool, FilesError> {
        let size = u64_to_i64(seen.size)?;
        let written = self.with_write_if(
            false,
            |&written| written > 0,
            |conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO seen \
                     (server, domain, entry_id, drive, path, content_id, size_bytes, mtime_ns, inode) \
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9 \
                     WHERE EXISTS (SELECT 1 FROM meta WHERE key = ?10 AND value = ?11)",
                    params![
                        &self.server,
                        &self.domain,
                        &seen.entry_id,
                        &seen.drive,
                        &seen.path,
                        &seen.content_id,
                        size,
                        seen.mtime_ns.to_string(),
                        seen.inode.to_string(),
                        self.generation_key(&seen.drive),
                        generation,
                    ],
                )
                .map_err(db_err)
            },
        )?;
        Ok(written > 0)
    }

    /// Delete `entry_id`'s `seen` row.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn forget_seen(&self, entry_id: &str) -> Result<(), FilesError> {
        self.with_write_if(
            false,
            |&deleted| deleted > 0,
            |conn| {
                conn.execute(
                    "DELETE FROM seen WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
                    params![&self.server, &self.domain, entry_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// The volume id `drive`'s folder is bound to (119.2, AD-48), if any.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn volume(&self, drive: &str) -> Result<Option<String>, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![self.volume_key(drive)],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)
    }

    /// Bind `drive`'s folder to volume `volume_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_volume(&self, drive: &str, volume_id: &str) -> Result<(), FilesError> {
        self.with_write(true, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.volume_key(drive), volume_id],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub(crate) fn volume_key_for(server: &str, domain: &str, drive: &str) -> String {
        format!("volume:{server}:{domain}:{drive}")
    }

    fn volume_key(&self, drive: &str) -> String {
        Self::volume_key_for(&self.server, &self.domain, drive)
    }

    /// `drive`'s size floor (119.6): a file smaller than it is pinned, as a
    /// pin rule pins its path; `None` when the drive has none.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure or a stored value
    /// that is not a whole number.
    pub fn pin_floor(&self, drive: &str) -> Result<Option<u64>, FilesError> {
        let conn = self.conn()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.pin_floor_key(drive)],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        value
            .map(|text| {
                text.parse::<u64>()
                    .map_err(|_| FilesError::Storage(format!("local: pin floor `{text}`")))
            })
            .transpose()
    }

    /// Set (`Some`) or remove (`None`) `drive`'s size floor.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_pin_floor(&self, drive: &str, below: Option<u64>) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            match below {
                Some(bytes) => conn.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![self.pin_floor_key(drive), bytes.to_string()],
                ),
                None => conn.execute(
                    "DELETE FROM meta WHERE key = ?1",
                    params![self.pin_floor_key(drive)],
                ),
            }
            .map_err(db_err)?;
            Ok(())
        })
    }

    fn pin_floor_key(&self, drive: &str) -> String {
        format!("pin_floor:{}:{}:{drive}", self.server, self.domain)
    }

    /// The destination folder id recorded for an in-flight cross-drive split
    /// move of `source_id`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn split_target(&self, source_id: &str) -> Result<Option<String>, FilesError> {
        let conn = self.conn()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.split_target_key(source_id)],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(value)
    }

    /// Record `target_id` as the destination folder id for a cross-drive split
    /// move of `source_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_split_target(&self, source_id: &str, target_id: &str) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.split_target_key(source_id), target_id],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Remove any recorded destination folder id for `source_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn clear_split_target(&self, source_id: &str) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "DELETE FROM meta WHERE key = ?1",
                params![self.split_target_key(source_id)],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    fn split_target_key(&self, source_id: &str) -> String {
        format!("split_move:{}:{}:{source_id}", self.server, self.domain)
    }

    /// The content of the save of `entry_id` that a newer one took the place of before it was sent,
    /// where keeper's own editor alone had led the file to it from what the drive has.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub(crate) fn own_save(&self, entry_id: &str) -> Result<Option<String>, FilesError> {
        self.conn()?
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.own_save_key(entry_id)],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// Note [`LocalStore::own_save`] of `entry_id`, or that there is none.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub(crate) fn set_own_save(
        &self,
        entry_id: &str,
        content_id: Option<&str>,
    ) -> Result<(), FilesError> {
        let key = self.own_save_key(entry_id);
        self.with_write(false, |conn| {
            match content_id {
                Some(content_id) => conn.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![key, content_id],
                ),
                None => conn.execute("DELETE FROM meta WHERE key = ?1", params![key]),
            }
            .map(|_| ())
            .map_err(db_err)
        })
    }

    fn own_save_key(&self, entry_id: &str) -> String {
        format!("own_save:{}:{}:{entry_id}", self.server, self.domain)
    }

    /// The conflict-copy entry id this device already minted for
    /// `(drive, parent_id, base_fold, content_id)`, if any.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn conflict_copy_recorded(
        &self,
        drive: &str,
        parent_id: &str,
        base_fold: &str,
        content_id: &str,
    ) -> Result<Option<String>, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![self.conflict_copy_key(drive, parent_id, base_fold, content_id)],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)
    }

    /// Record that this device minted `copy_entry_id` as a conflict copy of
    /// `(drive, parent_id, base_fold, content_id)` so a replica hole cannot
    /// cause a second copy of the same bytes from the same place.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn record_conflict_copy(
        &self,
        drive: &str,
        parent_id: &str,
        base_fold: &str,
        content_id: &str,
        copy_entry_id: &str,
    ) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![
                    self.conflict_copy_key(drive, parent_id, base_fold, content_id),
                    copy_entry_id,
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    fn conflict_copy_drive_prefix(&self, drive: &str) -> String {
        format!("conflict_copy:{}:{}:{drive}:", self.server, self.domain)
    }

    fn conflict_copy_key(
        &self,
        drive: &str,
        parent_id: &str,
        base_fold: &str,
        content_id: &str,
    ) -> String {
        format!(
            "conflict_copy:{}:{}:{drive}:{parent_id}:{base_fold}:{content_id}",
            self.server, self.domain
        )
    }

    fn clear_conflict_copies(
        &self,
        tx: &rusqlite::Transaction<'_>,
        drive: &str,
    ) -> rusqlite::Result<()> {
        let prefix = self.conflict_copy_drive_prefix(drive);
        let upper = prefix
            .strip_suffix(':')
            .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
        tx.execute(
            "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
            params![prefix, upper],
        )?;
        Ok(())
    }

    /// The change time (ns) a folder write-back cannot list (`dev`, `ino`)
    /// had on a pass when nothing this device had on its disk was missing
    /// (119.2), if any.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn blind_clean(&self, dev: u64, ino: u64) -> Result<Option<i128>, FilesError> {
        let conn = self.conn()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.blind_key(dev, ino)],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(value.and_then(|value| value.parse().ok()))
    }

    /// Record `ctime_ns` as [`Self::blind_clean`] of (`dev`, `ino`).
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_blind_clean(&self, dev: u64, ino: u64, ctime_ns: i128) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.blind_key(dev, ino), ctime_ns.to_string()],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    fn blind_key(&self, dev: u64, ino: u64) -> String {
        format!("blind:{}:{}:{dev}:{ino}", self.server, self.domain)
    }

    /// Each folder of `drive` keeper made on this disk, or a walk found
    /// live there (119.3), by its entry: its device and inode. A folder
    /// keeps them wherever it is moved, so a folder the drive deleted is
    /// known as that folder here, and a new one under its name is not.
    ///
    /// A folder on the bound folder's own volume is stored as on "the bound
    /// folder's device", never by that device's number, and read back on
    /// `root_dev`, the device the bound folder has now: a volume attached
    /// again under another device number keeps its folders' records.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn folder_ids(
        &self,
        drive: &str,
        root_dev: u64,
    ) -> Result<HashMap<String, FolderId>, FilesError> {
        self.read_folder_ids(self.folder_id_key(drive, ""), root_dev)
    }

    /// Pre-stop folder ids snapshotted when the unclean stop was noted, untouched
    /// by pre-walk folder creation, pinning, or materialization until the walk ends.
    pub(crate) fn stop_folder_ids(
        &self,
        drive: &str,
        root_dev: u64,
    ) -> Result<HashMap<String, FolderId>, FilesError> {
        self.read_folder_ids(self.stop_folder_id_key(drive, ""), root_dev)
    }

    fn read_folder_ids(
        &self,
        prefix: String,
        root_dev: u64,
    ) -> Result<HashMap<String, FolderId>, FilesError> {
        // `prefix` ends with `':'` (0x3A); replacing that single trailing byte with `';'` (0x3B)
        // gives the exact exclusive upper bound for every string starting with `prefix`.
        let upper = prefix
            .strip_suffix(':')
            .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
        let conn = self.conn()?;
        let mut statement = conn
            .prepare("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2")
            .map_err(db_err)?;
        let rows = statement
            .query_map(params![prefix, upper], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        let mut found = HashMap::new();
        for row in rows {
            let (key, value) = row.map_err(db_err)?;
            let Some(entry) = key
                .strip_prefix(prefix.as_str())
                .filter(|entry| !entry.contains(':'))
            else {
                continue;
            };
            if let Some(id) = parse_folder_id(&value, root_dev) {
                found.insert(entry.to_owned(), id);
            }
        }
        Ok(found)
    }

    /// Record each (`entry`, `id`) of `set` as one of [`Self::folder_ids`]
    /// — an `id` on `root_dev`, the bound folder's device now, as on the
    /// bound folder's device — and forget each entry of `forget`, in one
    /// transaction.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn update_folder_ids(
        &self,
        drive: &str,
        root_dev: u64,
        set: &[(String, FolderId)],
        forget: &[String],
    ) -> Result<(), FilesError> {
        if set.is_empty() && forget.is_empty() {
            return Ok(());
        }
        self.with_write(false, |conn| {
            let tx = conn.unchecked_transaction().map_err(db_err)?;
            for (entry, id) in set {
                tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![
                        self.folder_id_key(drive, entry),
                        folder_id_value(*id, root_dev)
                    ],
                )
                .map_err(db_err)?;
            }
            for entry in forget {
                tx.execute(
                    "DELETE FROM meta WHERE key IN (?1, ?2)",
                    params![
                        self.folder_id_key(drive, entry),
                        self.folder_place_key(drive, entry)
                    ],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// Where each folder of [`Self::folder_ids`] was in `drive`'s folder when
    /// keeper last looked, by its entry: the place it is found at as long as
    /// nobody moved it here.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn folder_places(&self, drive: &str) -> Result<HashMap<String, String>, FilesError> {
        self.read_folder_places(self.folder_place_key(drive, ""))
    }

    /// Pre-stop folder places snapshotted when the unclean stop was noted.
    pub(crate) fn stop_folder_places(
        &self,
        drive: &str,
    ) -> Result<HashMap<String, String>, FilesError> {
        self.read_folder_places(self.stop_folder_place_key(drive, ""))
    }

    fn read_folder_places(&self, prefix: String) -> Result<HashMap<String, String>, FilesError> {
        let upper = prefix
            .strip_suffix(':')
            .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
        let conn = self.conn()?;
        let mut statement = conn
            .prepare("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2")
            .map_err(db_err)?;
        let rows = statement
            .query_map(params![prefix, upper], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        let mut found = HashMap::new();
        for row in rows {
            let (key, value) = row.map_err(db_err)?;
            if let Some(entry) = key
                .strip_prefix(prefix.as_str())
                .filter(|entry| !entry.contains(':'))
            {
                found.insert(entry.to_owned(), value);
            }
        }
        Ok(found)
    }

    /// Record each (`entry`, `place`) of `set` as one of
    /// [`Self::folder_places`], in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_folder_places(
        &self,
        drive: &str,
        set: &[(String, String)],
    ) -> Result<(), FilesError> {
        if set.is_empty() {
            return Ok(());
        }
        self.with_write(false, |conn| {
            let tx = conn.unchecked_transaction().map_err(db_err)?;
            for (entry, place) in set {
                tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![self.folder_place_key(drive, entry), place],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// The folder at `from` in `drive`'s folder is at `to` now, with all that
    /// was in it: each `seen` row and each of [`Self::folder_places`] below it
    /// says so, in one transaction and only while the folder is bound at
    /// `generation`. Whether it was.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn carry_below(
        &self,
        drive: &str,
        from: &str,
        to: &str,
        generation: &str,
    ) -> Result<bool, FilesError> {
        use crate::writeback::{fold_path, under};
        let top = fold_path(from);
        let carried =
            |at: &str| under(&fold_path(at), &top).then(|| crate::moved::carried(at, from, to));
        let seen: Vec<(String, String)> = self
            .seen_in(drive)?
            .into_iter()
            .filter_map(|row| Some((carried(&row.path)?, row.entry_id)))
            .collect();
        let places: Vec<(String, String)> = self
            .folder_places(drive)?
            .into_iter()
            .filter_map(|(entry, at)| Some((carried(&at)?, entry)))
            .collect();
        self.with_write_if(
            false,
            |&done| done,
            |conn| {
                let tx = to_write(conn)?;
                let bound: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1 AND value = ?2)",
                        params![self.generation_key(drive), generation],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !bound {
                    return Ok(false);
                }
                for (path, entry) in &seen {
                    tx.execute(
                        "UPDATE seen SET path = ?1 \
                         WHERE server = ?2 AND domain = ?3 AND entry_id = ?4 AND drive = ?5",
                        params![path, &self.server, &self.domain, entry, drive],
                    )
                    .map_err(db_err)?;
                }
                for table in ["unsure", "held"] {
                    tx.execute(
                        &format!(
                            "UPDATE OR REPLACE {table} SET path = ?1 || substr(path, length(?2) + 1) \
                             WHERE server = ?3 AND domain = ?4 AND drive = ?5 \
                             AND substr(path, 1, length(?2) + 1) = ?2 || '/'"
                        ),
                        params![to, from, &self.server, &self.domain, drive],
                    )
                    .map_err(db_err)?;
                }
                for (place, entry) in &places {
                    tx.execute(
                        "UPDATE meta SET value = ?1 WHERE key = ?2",
                        params![place, self.folder_place_key(drive, entry)],
                    )
                    .map_err(db_err)?;
                }
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    /// The entry that was at each path of `drive` this device names a folder
    /// by, its roles' and its pin rules', when a round last looked.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn named_places(&self, drive: &str) -> Result<NamedPlaces, FilesError> {
        self.read_named_places(&*self.conn()?, drive)
    }

    fn read_named_places(
        &self,
        conn: &rusqlite::Connection,
        drive: &str,
    ) -> Result<NamedPlaces, FilesError> {
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.named_places_key(drive)],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        // What does not read is as if nobody had looked yet.
        Ok(value
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default())
    }

    /// The folders that were `drive`'s sessions folder before the one it has,
    /// the oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure, and for a list that
    /// does not read: what stays on this device is not to be guessed.
    pub fn former_zones(&self, drive: &str) -> Result<Vec<String>, FilesError> {
        self.read_list(&self.former_zones_key(drive))
    }

    fn read_list(&self, key: &str) -> Result<Vec<String>, FilesError> {
        let value: Option<String> = self
            .conn()?
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_err)?;
        value.map_or(Ok(Vec::new()), |value| {
            serde_json::from_str(&value)
                .map_err(|error| FilesError::Storage(format!("local: {error}")))
        })
    }

    /// The entries of `drive` whose files were stepping aside for others when
    /// keeper last wrote it down; none once each is recorded where it lies.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure, and for a list that
    /// does not read.
    pub fn asides(&self, drive: &str) -> Result<Vec<String>, FilesError> {
        self.read_list(&self.asides_key(drive))
    }

    /// Replace [`Self::asides`] of `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_asides(&self, drive: &str, entries: &[String]) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            self.write_json(conn, &self.asides_key(drive), &entries)
        })
    }

    /// Add `zone` to [`Self::former_zones`] of `drive`, once.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn add_former_zone(&self, drive: &str, zone: &str) -> Result<(), FilesError> {
        let mut zones = self.former_zones(drive)?;
        if zones.iter().any(|known| known == zone) {
            return Ok(());
        }
        zones.push(zone.to_owned());
        self.with_write(false, |conn| {
            self.write_json(conn, &self.former_zones_key(drive), &zones)
        })
    }

    fn write_json(
        &self,
        conn: &rusqlite::Connection,
        key: &str,
        value: &impl serde::Serialize,
    ) -> Result<(), FilesError> {
        let value = serde_json::to_string(value)
            .map_err(|error| FilesError::Storage(format!("local: {error}")))?;
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        )
        .map_err(db_err)?;
        Ok(())
    }

    fn asides_key(&self, drive: &str) -> String {
        format!("asides:{}:{}:{drive}", self.server, self.domain)
    }

    fn former_zones_key(&self, drive: &str) -> String {
        format!("zones:{}:{}:{drive}", self.server, self.domain)
    }

    fn named_places_key(&self, drive: &str) -> String {
        format!("named:{}:{}:{drive}", self.server, self.domain)
    }

    fn folder_place_key(&self, drive: &str, entry: &str) -> String {
        format!("dirat:{}:{}:{drive}:{entry}", self.server, self.domain)
    }

    fn folder_id_key(&self, drive: &str, entry: &str) -> String {
        format!("dirid:{}:{}:{drive}:{entry}", self.server, self.domain)
    }

    fn stop_folder_place_key(&self, drive: &str, entry: &str) -> String {
        format!("stop_dirat:{}:{}:{drive}:{entry}", self.server, self.domain)
    }

    fn stop_folder_id_key(&self, drive: &str, entry: &str) -> String {
        format!("stop_dirid:{}:{}:{drive}:{entry}", self.server, self.domain)
    }

    pub(super) fn clear_stop_folders(
        &self,
        tx: &rusqlite::Transaction<'_>,
        drive: &str,
    ) -> rusqlite::Result<()> {
        for prefix in [
            self.stop_folder_id_key(drive, ""),
            self.stop_folder_place_key(drive, ""),
        ] {
            let upper = prefix
                .strip_suffix(':')
                .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
            tx.execute(
                "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
                params![prefix, upper],
            )?;
        }
        Ok(())
    }

    /// The generation `drive`'s folder is bound at (119.2): the one keeper
    /// wrote into the folder's own marker when it was chosen, if any.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn folder_generation(&self, drive: &str) -> Result<Option<String>, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![self.generation_key(drive)],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)
    }

    /// `drive`'s folder, the generation it is bound at and the identity of
    /// the marker file that carries it, read in one statement: a folder and
    /// a generation from two reads may belong to two bindings.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn folder_binding(&self, drive: &str) -> Result<FolderBinding, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT \
               (SELECT folder FROM drives WHERE server = ?1 AND domain = ?2 AND drive = ?3), \
               (SELECT value FROM meta WHERE key = ?4), \
               (SELECT value FROM meta WHERE key = ?5)",
            params![
                &self.server,
                &self.domain,
                drive,
                self.generation_key(drive),
                self.marker_key(drive)
            ],
            |r| {
                Ok(FolderBinding {
                    folder: r.get::<_, Option<String>>(0)?.map(PathBuf::from),
                    generation: r.get(1)?,
                    marker: r.get(2)?,
                })
            },
        )
        .map_err(db_err)
    }

    /// Record `identity` as the marker file's of `drive`'s binding while it
    /// is still at `generation`; whether it was recorded.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_marker_identity(
        &self,
        drive: &str,
        generation: &str,
        identity: &str,
    ) -> Result<bool, FilesError> {
        let written = self.with_write_if(
            true,
            |&written| written > 0,
            |conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO meta (key, value) SELECT ?1, ?2 \
                     WHERE EXISTS (SELECT 1 FROM meta WHERE key = ?3 AND value = ?4)",
                    params![
                        self.marker_key(drive),
                        identity,
                        self.generation_key(drive),
                        generation
                    ],
                )
                .map_err(db_err)
            },
        )?;
        Ok(written > 0)
    }

    /// In one transaction: `drive`'s folder becomes `folder` at
    /// `generation`, carried by the marker file `marker` names (its
    /// identity), and what this device knew of its previous folder goes —
    /// its `seen` rows (the baseline a delete is judged against), its
    /// `materialized` rows and its volume binding.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if `folder` is not valid UTF-8 or the
    /// transaction fails.
    pub fn rebind_folder(
        &self,
        drive: &str,
        folder: &Path,
        generation: &str,
        marker: &str,
    ) -> Result<(), FilesError> {
        let folder_str = folder.to_str().ok_or_else(|| {
            FilesError::Storage("local: folder path is not valid UTF-8".to_owned())
        })?;
        self.with_write(true, |conn| {
            let tx = conn.transaction().map_err(db_err)?;
            self.drop_rows(&tx, drive, &["seen", "materialized"])
                .map_err(db_err)?;
            self.clear_stop_folders(&tx, drive).map_err(db_err)?;
            self.clear_conflict_copies(&tx, drive).map_err(db_err)?;
            tx.execute(
                "DELETE FROM meta WHERE key = ?1",
                params![self.volume_key(drive)],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.generation_key(drive), generation],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![self.marker_key(drive), marker],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO drives (server, domain, drive, folder) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(server, domain, drive) DO UPDATE SET folder = excluded.folder",
                params![&self.server, &self.domain, drive, folder_str],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)
        })
    }

    /// In one transaction, `drive` has no folder on this device any more:
    /// its recorded folder, the generation and marker it was bound at, its
    /// volume, its `seen` baseline and its `materialized` rows go. Nothing on
    /// disk is touched; the folder keeps every file in it.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the transaction fails.
    pub fn unbind_folder(&self, drive: &str) -> Result<(), FilesError> {
        self.with_write(true, |conn| {
            let tx = conn.transaction().map_err(db_err)?;
            self.drop_rows(&tx, drive, &["seen", "materialized"])
                .map_err(db_err)?;
            self.clear_stop_folders(&tx, drive).map_err(db_err)?;
            self.clear_conflict_copies(&tx, drive).map_err(db_err)?;
            for key in [
                self.volume_key(drive),
                self.generation_key(drive),
                self.marker_key(drive),
            ] {
                tx.execute("DELETE FROM meta WHERE key = ?1", params![key])
                    .map_err(db_err)?;
            }
            tx.execute(
                "UPDATE drives SET folder = NULL WHERE server = ?1 AND domain = ?2 AND drive = ?3",
                params![&self.server, &self.domain, drive],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)
        })
    }

    /// Move `drive`'s recorded folder from `from` to `to` and nothing else,
    /// only while its binding is still `from` at `generation` carried by the
    /// marker file `marker` names: its baseline, its materialized rows and
    /// its volume stay. Whether it moved.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if a path is not valid UTF-8 or on
    /// SQLite failure.
    pub fn relocate_folder(
        &self,
        drive: &str,
        from: &Path,
        to: &Path,
        generation: &str,
        marker: &str,
    ) -> Result<bool, FilesError> {
        let utf8 = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| FilesError::Storage("local: folder path is not valid UTF-8".into()))
        };
        let (from, to) = (utf8(from)?, utf8(to)?);
        let moved = self.with_write_if(
            true,
            |&moved| moved > 0,
            |conn| {
                conn.execute(
                    "UPDATE drives SET folder = ?4 \
                     WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND folder = ?5 \
                     AND EXISTS (SELECT 1 FROM meta WHERE key = ?6 AND value = ?7) \
                     AND EXISTS (SELECT 1 FROM meta WHERE key = ?8 AND value = ?9)",
                    params![
                        &self.server,
                        &self.domain,
                        drive,
                        to,
                        from,
                        self.generation_key(drive),
                        generation,
                        self.marker_key(drive),
                        marker
                    ],
                )
                .map_err(db_err)
            },
        )?;
        Ok(moved > 0)
    }

    /// Bind a folder whose binding is not complete — chosen before folders
    /// carried a generation and a marker identity, or left half bound by a
    /// cut — at `generation`. In one transaction `generation` replaces any
    /// recorded one, the marker identity goes until
    /// [`Self::set_marker_identity`] records the new marker's, and `drive`'s
    /// `seen` rows go except those backing active `unsure` entries so the
    /// post-stop look still inspects them against disk (no delete follows from
    /// a baseline older than the binding). `false`, changing nothing, when the
    /// binding is complete.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the transaction fails.
    pub fn adopt_generation(&self, drive: &str, generation: &str) -> Result<bool, FilesError> {
        self.with_write_if(
            true,
            |&adopted| adopted,
            |conn| {
                let tx = conn.transaction().map_err(db_err)?;
                let complete: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1) \
                            AND EXISTS (SELECT 1 FROM meta WHERE key = ?2)",
                        params![self.generation_key(drive), self.marker_key(drive)],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if complete {
                    return Ok(false);
                }
                tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![self.generation_key(drive), generation],
                )
                .map_err(db_err)?;
                tx.execute(
                    "DELETE FROM meta WHERE key = ?1",
                    params![self.marker_key(drive)],
                )
                .map_err(db_err)?;
                // Preserve `seen` rows that back active `unsure` entries (for example restored
                // from `laid-by/<hash>/after-stop.json` on rejoin) so `look_at_rows` still
                // inspects them against disk rather than treating them as newly written.
                tx.execute(
                    "DELETE FROM seen WHERE server = ?1 AND domain = ?2 AND drive = ?3 \
                     AND NOT EXISTS (SELECT 1 FROM unsure AS u WHERE u.server = seen.server \
                      AND u.domain = seen.domain AND u.entry_id = seen.entry_id)",
                    params![&self.server, &self.domain, drive],
                )
                .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    pub(crate) fn generation_key_for(server: &str, domain: &str, drive: &str) -> String {
        format!("folder_gen:{server}:{domain}:{drive}")
    }

    pub(crate) fn marker_key_for(server: &str, domain: &str, drive: &str) -> String {
        format!("folder_marker:{server}:{domain}:{drive}")
    }

    pub(crate) fn left_key_for(server: &str, domain: &str) -> String {
        format!("left:{server}:{domain}")
    }

    pub(super) fn generation_key(&self, drive: &str) -> String {
        Self::generation_key_for(&self.server, &self.domain, drive)
    }

    fn marker_key(&self, drive: &str) -> String {
        Self::marker_key_for(&self.server, &self.domain, drive)
    }

    /// Clear the domain-left marker on rejoin; returns whether a marker was removed.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the delete fails.
    pub fn clear_left(&self) -> Result<bool, FilesError> {
        let removed = self.with_write_if(
            true,
            |&removed| removed > 0,
            |conn| {
                conn.execute("DELETE FROM meta WHERE key = ?1", params![self.left_key()])
                    .map_err(db_err)
            },
        )?;
        Ok(removed > 0)
    }

    /// The `meta` key recording that this server's domain was left.
    fn left_key(&self) -> String {
        Self::left_key_for(&self.server, &self.domain)
    }

    /// Read a single `drives` row for `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn drive(&self, drive: &str) -> Result<Option<DriveRow>, FilesError> {
        let conn = self.conn()?;
        // Asked for the folder of every pinned file, each round.
        conn.prepare_cached(
            "SELECT drive, folder, release_setting, release_ttl_ms, cursor, last_scheduled_ms \
             FROM drives WHERE server = ?1 AND domain = ?2 AND drive = ?3",
        )
        .and_then(|mut stmt| {
            stmt.query_row(params![&self.server, &self.domain, drive], map_drive_row)
        })
        .optional()
        .map_err(db_err)
    }

    /// Every `drives` row for this `(server, domain)`, ordered by `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn drives(&self) -> Result<Vec<DriveRow>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT drive, folder, release_setting, release_ttl_ms, cursor, last_scheduled_ms \
                 FROM drives WHERE server = ?1 AND domain = ?2 ORDER BY drive",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain], map_drive_row)
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Whether any drive of this `(server, domain)` has a local folder bound on
    /// disk. Used to short-circuit local folder lookups when no drive has a
    /// folder configured.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn has_any_folder(&self) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        conn.prepare_cached(
            "SELECT 1 FROM drives WHERE server = ?1 AND domain = ?2 AND folder IS NOT NULL LIMIT 1",
        )
        .and_then(|mut stmt| stmt.exists(params![&self.server, &self.domain]))
        .map_err(db_err)
    }

    /// Upsert the `folder` column of the `drives` row for `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if `folder` is not valid UTF-8 or on SQLite failure.
    pub fn set_folder(&self, drive: &str, folder: &Path) -> Result<(), FilesError> {
        let folder_str = folder.to_str().ok_or_else(|| {
            FilesError::Storage("local: folder path is not valid UTF-8".to_owned())
        })?;
        self.with_write(true, |conn| {
            conn.execute(
                "INSERT INTO drives (server, domain, drive, folder) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(server, domain, drive) DO UPDATE SET folder = excluded.folder",
                params![&self.server, &self.domain, drive, folder_str],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Upsert the `release_setting` column of the `drives` row for `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_release_setting(
        &self,
        drive: &str,
        setting: Option<&str>,
    ) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT INTO drives (server, domain, drive, release_setting) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(server, domain, drive) \
                 DO UPDATE SET release_setting = excluded.release_setting",
                params![&self.server, &self.domain, drive, setting],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Upsert the `release_ttl_ms` column of the `drives` row for `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if `ttl_ms` exceeds `i64::MAX` or on SQLite failure.
    pub fn set_release_ttl(&self, drive: &str, ttl_ms: u64) -> Result<(), FilesError> {
        let ttl_ms = u64_to_i64(ttl_ms)?;
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT INTO drives (server, domain, drive, release_ttl_ms) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(server, domain, drive) \
                 DO UPDATE SET release_ttl_ms = excluded.release_ttl_ms",
                params![&self.server, &self.domain, drive, ttl_ms],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Upsert the `cursor` column of the `drives` row for `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_cursor(&self, drive: &str, cursor: Option<&str>) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT INTO drives (server, domain, drive, cursor) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(server, domain, drive) DO UPDATE SET cursor = excluded.cursor",
                params![&self.server, &self.domain, drive, cursor],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Upsert the `last_scheduled_ms` column of the `drives` row for `drive`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_last_scheduled(&self, drive: &str, at_ms: i64) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT INTO drives (server, domain, drive, last_scheduled_ms) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(server, domain, drive) \
                 DO UPDATE SET last_scheduled_ms = excluded.last_scheduled_ms",
                params![&self.server, &self.domain, drive, at_ms],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Read one `materialized` row by `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn row(&self, entry_id: &str) -> Result<Option<Row>, FilesError> {
        let conn = self.conn()?;
        // Asked of every file here, each round.
        conn.prepare_cached(
            "SELECT entry_id, drive, content_id, revision, at_ms, last_used_ms, synced_at_ms, \
                    local_origin, pinned, release_at_ms, size_bytes, fetch_tmp, fetch_done \
             FROM materialized WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
        )
        .and_then(|mut stmt| stmt.query_row(params![&self.server, &self.domain, entry_id], map_row))
        .optional()
        .map_err(db_err)
    }

    /// The drive's `materialized` rows ordered by `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn rows(&self, drive: &str) -> Result<Vec<Row>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT entry_id, drive, content_id, revision, at_ms, last_used_ms, synced_at_ms, \
                        local_origin, pinned, release_at_ms, size_bytes, fetch_tmp, fetch_done \
                 FROM materialized WHERE server = ?1 AND domain = ?2 AND drive = ?3 \
                 ORDER BY entry_id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain, drive], map_row)
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Read `materialized` rows for `entry_ids` in chunks of 500, keyed by `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn rows_by_ids(&self, entry_ids: &[&str]) -> Result<HashMap<String, Row>, FilesError> {
        if entry_ids.is_empty() {
            return Ok(HashMap::new());
        }
        const CHUNK_SIZE: usize = 500;
        let conn = self.conn()?;
        let mut found = HashMap::with_capacity(entry_ids.len());
        for chunk in entry_ids.chunks(CHUNK_SIZE) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT entry_id, drive, content_id, revision, at_ms, last_used_ms, synced_at_ms, \
                        local_origin, pinned, release_at_ms, size_bytes, fetch_tmp, fetch_done \
                 FROM materialized WHERE server = ? AND domain = ? AND entry_id IN ({placeholders})"
            );
            let mut stmt = conn.prepare(&sql).map_err(db_err)?;
            let mut bound: Vec<&str> = Vec::with_capacity(chunk.len() + 2);
            bound.push(self.server.as_str());
            bound.push(self.domain.as_str());
            bound.extend_from_slice(chunk);
            let rows = stmt
                .query_map(rusqlite::params_from_iter(bound), map_row)
                .map_err(db_err)?;
            for row in rows {
                let row = row.map_err(db_err)?;
                found.insert(row.entry_id.clone(), row);
            }
        }
        Ok(found)
    }

    /// Entry IDs of `drive` that are completely materialized (`fetch_tmp IS NULL`).
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn materialized_complete_ids(&self, drive: &str) -> Result<HashSet<String>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT entry_id FROM materialized \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND fetch_tmp IS NULL",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain, drive], |r| r.get(0))
            .map_err(db_err)?;
        rows.collect::<Result<HashSet<_>, _>>().map_err(db_err)
    }

    /// Aggregate holdings for `drive`: `(materialized_count, materialized_bytes, pinned_count)`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn drive_card_stats(&self, drive: &str) -> Result<(u32, u64, u32), FilesError> {
        let conn = self.conn()?;
        let (mat_count, mat_bytes): (i64, i64) = conn
            .prepare_cached(
                "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM materialized \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND fetch_tmp IS NULL",
            )
            .and_then(|mut stmt| {
                stmt.query_row(params![&self.server, &self.domain, drive], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
            })
            .map_err(db_err)?;
        let pin_count: i64 = conn
            .prepare_cached(
                "SELECT COUNT(*) FROM pins \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3",
            )
            .and_then(|mut stmt| {
                stmt.query_row(params![&self.server, &self.domain, drive], |r| r.get(0))
            })
            .map_err(db_err)?;
        let materialized = u32::try_from(mat_count.max(0)).unwrap_or(u32::MAX);
        let materialized_bytes = u64::try_from(mat_bytes.max(0)).unwrap_or(u64::MAX);
        let pinned = u32::try_from(pin_count.max(0)).unwrap_or(u32::MAX);
        Ok((materialized, materialized_bytes, pinned))
    }

    /// Insert or replace the whole `materialized` row.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if a `u64` field exceeds `i64::MAX` or on SQLite failure.
    pub fn upsert(&self, row: &Row) -> Result<(), FilesError> {
        self.put_row(row, None).map(|_| ())
    }

    /// [`Self::upsert`], only while `row.drive`'s folder is still at
    /// `generation` (fenced in the same statement); whether it wrote.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if a `u64` field exceeds `i64::MAX` or on SQLite failure.
    pub fn upsert_in(&self, row: &Row, generation: &str) -> Result<bool, FilesError> {
        self.put_row(row, Some(generation))
    }

    fn put_row(&self, row: &Row, generation: Option<&str>) -> Result<bool, FilesError> {
        let size_bytes = opt_u64_to_i64(row.size_bytes)?;
        let fetch_done = opt_u64_to_i64(row.fetch_done)?;
        let local_origin = i64::from(row.local_origin);
        let pinned = i64::from(row.pinned);
        let written = self.with_write_if(
            false,
            |&written| written > 0,
            |conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO materialized ( \
                        server, domain, entry_id, drive, content_id, revision, at_ms, \
                        last_used_ms, synced_at_ms, local_origin, pinned, release_at_ms, \
                        size_bytes, fetch_tmp, fetch_done \
                     ) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15 \
                     WHERE ?16 IS NULL \
                        OR EXISTS (SELECT 1 FROM meta WHERE key = ?17 AND value = ?16)",
                    params![
                        &self.server,
                        &self.domain,
                        &row.entry_id,
                        &row.drive,
                        &row.content_id,
                        &row.revision,
                        row.at_ms,
                        row.last_used_ms,
                        row.synced_at_ms,
                        local_origin,
                        pinned,
                        row.release_at_ms,
                        size_bytes,
                        &row.fetch_tmp,
                        fetch_done,
                        generation,
                        self.generation_key(&row.drive),
                    ],
                )
                .map_err(db_err)
            },
        )?;
        if written > 0 && row.fetch_tmp.is_none() {
            crate::readers::arrived(&self.server, &self.domain, &row.entry_id);
        }
        Ok(written > 0)
    }

    /// Delete one `materialized` row by `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn delete_row(&self, entry_id: &str) -> Result<(), FilesError> {
        self.with_write_if(
            false,
            |&deleted| deleted > 0,
            |conn| {
                conn.execute(
                    "DELETE FROM materialized WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
                    params![&self.server, &self.domain, entry_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// Update `fetch_done` for `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if `done` exceeds `i64::MAX` or on SQLite failure.
    pub fn set_progress(&self, entry_id: &str, done: u64) -> Result<(), FilesError> {
        let done = u64_to_i64(done)?;
        self.with_write_if(
            false,
            |&changed| changed > 0,
            |conn| {
                conn.execute(
                    "UPDATE materialized SET fetch_done = ?1 \
                     WHERE server = ?2 AND domain = ?3 AND entry_id = ?4",
                    params![done, &self.server, &self.domain, entry_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// Update `last_used_ms` for `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn note_use(&self, entry_id: &str, at_ms: i64) -> Result<(), FilesError> {
        self.with_write_if(
            false,
            |&changed| changed > 0,
            |conn| {
                conn.execute(
                    "UPDATE materialized SET last_used_ms = ?1 \
                     WHERE server = ?2 AND domain = ?3 AND entry_id = ?4",
                    params![at_ms, &self.server, &self.domain, entry_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// Set `synced_at_ms` for a `local_origin` row matching `entry_id` and `content_id`
    /// whose `synced_at_ms` is `NULL`; returns whether a row changed.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_synced(
        &self,
        entry_id: &str,
        content_id: &str,
        at_ms: i64,
    ) -> Result<bool, FilesError> {
        let changed = self.with_write_if(
            false,
            |&changed| changed > 0,
            |conn| {
                conn.execute(
                    "UPDATE materialized SET synced_at_ms = ?1 \
                     WHERE server = ?2 AND domain = ?3 AND entry_id = ?4 AND content_id = ?5 \
                       AND local_origin = 1 AND synced_at_ms IS NULL",
                    params![at_ms, &self.server, &self.domain, entry_id, content_id],
                )
                .map_err(db_err)
            },
        )?;
        Ok(changed > 0)
    }

    /// Set `materialized.pinned` for `entry_id` (no-op when absent).
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_entry_pinned(&self, entry_id: &str, pinned: bool) -> Result<(), FilesError> {
        let pinned = i64::from(pinned);
        self.with_write_if(
            false,
            |&changed| changed > 0,
            |conn| {
                conn.execute(
                    "UPDATE materialized SET pinned = ?1 \
                     WHERE server = ?2 AND domain = ?3 AND entry_id = ?4",
                    params![pinned, &self.server, &self.domain, entry_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// Insert or replace a row in `pins`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn pin(&self, drive: &str, entry_id: &str, at_ms: i64) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO pins (server, domain, entry_id, drive, at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&self.server, &self.domain, entry_id, drive, at_ms],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// Delete a pin for `entry_id`, returning whether one existed.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn unpin(&self, entry_id: &str) -> Result<bool, FilesError> {
        let deleted = self.with_write_if(
            false,
            |&deleted| deleted > 0,
            |conn| {
                conn.execute(
                    "DELETE FROM pins WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
                    params![&self.server, &self.domain, entry_id],
                )
                .map_err(db_err)
            },
        )?;
        Ok(deleted > 0)
    }

    /// The drive's pinned entry IDs, ordered by `entry_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn pins(&self, drive: &str) -> Result<Vec<String>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT entry_id FROM pins \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 \
                 ORDER BY entry_id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain, drive], |r| r.get(0))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Replace the drive's `pin_rules` (`ordinal` = index) in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if an ordinal overflows `i64` or on SQLite failure.
    pub fn set_pin_rules(&self, drive: &str, rules: &[String]) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = conn.transaction().map_err(db_err)?;
            self.write_pin_rules(&tx, drive, rules)?;
            tx.commit().map_err(db_err)
        })
    }

    /// [`Self::set_pin_rules`], and the entry each of `chosen` stood for
    /// forgotten ([`Self::named_places`]), together.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_pin_rules_anew(
        &self,
        drive: &str,
        rules: &[String],
        chosen: &[String],
    ) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            self.write_pin_rules(&tx, drive, rules)?;
            self.forget_named(&tx, drive, chosen)?;
            tx.commit().map_err(db_err)
        })
    }

    /// [`Self::set_roles`], and the entry each of `chosen` stood for forgotten
    /// ([`Self::named_places`]), together.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_roles_anew(
        &self,
        drive: &str,
        roles: &keeper_files_api::roles::DriveRoles,
        chosen: &[String],
    ) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            self.write_roles(&tx, drive, roles)?;
            self.forget_named(&tx, drive, chosen)?;
            tx.commit().map_err(db_err)
        })
    }

    fn forget_named(
        &self,
        conn: &rusqlite::Connection,
        drive: &str,
        places: &[String],
    ) -> Result<(), FilesError> {
        let mut named = self.read_named_places(conn, drive)?;
        let before = named.len();
        named.retain(|place, _| !places.contains(place));
        if named.len() == before {
            return Ok(());
        }
        self.write_json(conn, &self.named_places_key(drive), &named)
    }

    fn write_pin_rules(
        &self,
        tx: &rusqlite::Transaction<'_>,
        drive: &str,
        rules: &[String],
    ) -> Result<(), FilesError> {
        tx.execute(
            "DELETE FROM pin_rules WHERE server = ?1 AND domain = ?2 AND drive = ?3",
            params![&self.server, &self.domain, drive],
        )
        .map_err(db_err)?;
        let mut stmt = tx
            .prepare(
                "INSERT INTO pin_rules (server, domain, drive, ordinal, pattern) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .map_err(db_err)?;
        for (idx, pattern) in rules.iter().enumerate() {
            let ordinal = usize_to_i64(idx)?;
            stmt.execute(params![&self.server, &self.domain, drive, ordinal, pattern])
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// The drive's `pin_rules` in `ordinal` order.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn pin_rules(&self, drive: &str) -> Result<Vec<String>, FilesError> {
        self.read_pin_rules(&*self.conn()?, drive)
    }

    fn read_pin_rules(
        &self,
        conn: &rusqlite::Connection,
        drive: &str,
    ) -> Result<Vec<String>, FilesError> {
        let mut stmt = conn
            .prepare(
                "SELECT pattern FROM pin_rules \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 \
                 ORDER BY ordinal",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain, drive], |r| r.get(0))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Replace `drive`'s roles (119.4): each role's name and the
    /// drive-relative folder it names, stored and never interpreted.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_roles(
        &self,
        drive: &str,
        roles: &keeper_files_api::roles::DriveRoles,
    ) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = conn.transaction().map_err(db_err)?;
            self.write_roles(&tx, drive, roles)?;
            tx.commit().map_err(db_err)
        })
    }

    fn write_roles(
        &self,
        tx: &rusqlite::Transaction<'_>,
        drive: &str,
        roles: &keeper_files_api::roles::DriveRoles,
    ) -> Result<(), FilesError> {
        tx.execute(
            "DELETE FROM drive_roles WHERE server = ?1 AND domain = ?2 AND drive = ?3",
            params![&self.server, &self.domain, drive],
        )
        .map_err(db_err)?;
        for (role, folder) in &roles.0 {
            tx.execute(
                "INSERT INTO drive_roles (server, domain, drive, role, folder) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&self.server, &self.domain, drive, role, folder],
            )
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Replace `drive`'s roles and pin rules by `after` and
    /// [`Self::named_places`] by `named`, together, only while the first two
    /// are `before`; whether they were.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn rename_places(
        &self,
        drive: &str,
        before: (&keeper_files_api::roles::DriveRoles, &[String]),
        after: (&keeper_files_api::roles::DriveRoles, &[String]),
        named: &NamedPlaces,
    ) -> Result<bool, FilesError> {
        self.with_write_if(
            false,
            |&renamed| renamed,
            |conn| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                if self.read_roles(&tx, drive)? != *before.0
                    || self.read_pin_rules(&tx, drive)? != before.1
                {
                    return Ok(false);
                }
                if after.0 != before.0 {
                    self.write_roles(&tx, drive, after.0)?;
                }
                if after.1 != before.1 {
                    self.write_pin_rules(&tx, drive, after.1)?;
                }
                self.write_json(&tx, &self.named_places_key(drive), named)?;
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    /// `drive`'s roles (119.4); empty if it carries none.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn roles(&self, drive: &str) -> Result<keeper_files_api::roles::DriveRoles, FilesError> {
        self.read_roles(&*self.conn()?, drive)
    }

    fn read_roles(
        &self,
        conn: &rusqlite::Connection,
        drive: &str,
    ) -> Result<keeper_files_api::roles::DriveRoles, FilesError> {
        let mut stmt = conn
            .prepare(
                "SELECT role, folder FROM drive_roles \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain, drive], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        Ok(keeper_files_api::roles::DriveRoles(
            rows.collect::<Result<_, _>>().map_err(db_err)?,
        ))
    }

    /// Insert or replace a `pending` row.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn upsert_pending(&self, row: &PendingRow) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO pending ( \
                    server, domain, request_id, entry_id, parent_id, name, \
                    base_revision, content_id, uploaded_at_ms, outcome \
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    &self.server,
                    &self.domain,
                    &row.request_id,
                    &row.entry_id,
                    &row.parent_id,
                    &row.name,
                    &row.base_revision,
                    &row.content_id,
                    row.uploaded_at_ms,
                    &row.outcome,
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// All `pending` rows for this `(server, domain)`, ordered by `request_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite query failure.
    pub fn pending_rows(&self) -> Result<Vec<PendingRow>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT request_id, entry_id, parent_id, name, base_revision, \
                        content_id, uploaded_at_ms, outcome \
                 FROM pending WHERE server = ?1 AND domain = ?2 ORDER BY request_id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain], map_pending_row)
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Delete one `pending` row by `request_id`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn delete_pending(&self, request_id: &str) -> Result<(), FilesError> {
        self.with_write_if(
            false,
            |&deleted| deleted > 0,
            |conn| {
                conn.execute(
                    "DELETE FROM pending WHERE server = ?1 AND domain = ?2 AND request_id = ?3",
                    params![&self.server, &self.domain, request_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// Writes down that the cached body `content_id` is brought for this
    /// device's own reading, and that a file has it.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_brought(&self, content_id: &str) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT INTO brought (server, domain, content_id) VALUES (?1, ?2, ?3) \
                 ON CONFLICT DO UPDATE SET unnamed_since_ms = NULL",
                params![&self.server, &self.domain, content_id],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    /// The bodies [`LocalStore::set_brought`] wrote down, each with when it was
    /// first seen that no file has it.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn brought(&self) -> Result<Vec<(String, Option<i64>)>, FilesError> {
        let conn = self.conn()?;
        let mut rows = conn
            .prepare(
                "SELECT content_id, unnamed_since_ms FROM brought \
                 WHERE server = ?1 AND domain = ?2 ORDER BY content_id",
            )
            .map_err(db_err)?;
        let rows = rows
            .query_map(params![&self.server, &self.domain], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Since when no file has each of `bodies`, of those still written down;
    /// `None`, that one has.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn set_unnamed_since(&self, bodies: &[(String, Option<i64>)]) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = conn.transaction().map_err(db_err)?;
            for (content_id, since) in bodies {
                tx.execute(
                    "UPDATE brought SET unnamed_since_ms = ?1 \
                     WHERE server = ?2 AND domain = ?3 AND content_id = ?4",
                    params![since, &self.server, &self.domain, content_id],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// The body `content_id` is somebody's from now on, not one that was brought
    /// for nobody. Once this has returned, [`LocalStore::let_go`] deletes it no
    /// more, unless it is brought anew; it may have before.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn forget_brought(&self, content_id: &str) -> Result<(), FilesError> {
        self.with_write_if(
            false,
            |&deleted| deleted > 0,
            |conn| {
                conn.execute(
                    "DELETE FROM brought WHERE server = ?1 AND domain = ?2 AND content_id = ?3",
                    params![&self.server, &self.domain, content_id],
                )
                .map_err(db_err)
            },
        )
        .map(|_| ())
    }

    /// Has `delete` delete each of `bodies` that is still written down as no
    /// file's since the time given, and forgets it; how many. Nobody else changes
    /// what is written down meanwhile, in whatever process.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn let_go(
        &self,
        bodies: &[(String, i64)],
        delete: impl Fn(&str) -> bool,
    ) -> Result<usize, FilesError> {
        self.with_write_if(
            false,
            |&gone| gone > 0,
            |conn| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(db_err)?;
                let mut gone = 0;
                for (content_id, since) in bodies {
                    let body = params![&self.server, &self.domain, content_id, since];
                    let unnamed: bool = tx
                        .query_row(
                            "SELECT EXISTS (SELECT 1 FROM brought WHERE server = ?1 AND domain = ?2 \
                             AND content_id = ?3 AND unnamed_since_ms = ?4)",
                            body,
                            |r| r.get(0),
                        )
                        .map_err(db_err)?;
                    if unnamed && delete(content_id) {
                        gone += tx
                            .execute(
                                "DELETE FROM brought WHERE server = ?1 AND domain = ?2 \
                                 AND content_id = ?3 AND unnamed_since_ms = ?4",
                                body,
                            )
                            .map_err(db_err)?;
                    }
                }
                tx.commit().map_err(db_err)?;
                Ok(gone)
            },
        )
    }

    /// Persist durable mark-cleanup obligations in one transaction before
    /// sending the command. Refuses if this `(server, domain)` has already been
    /// marked left.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Local`] (`Left`) if the domain was left, or
    /// [`FilesError::Storage`] on SQLite failure.
    pub fn stage_mark_cleanups(&self, items: &[MarkCleanup]) -> Result<(), FilesError> {
        if items.is_empty() {
            return Ok(());
        }
        self.with_write(false, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let left: Option<String> = tx
                .query_row(
                    "SELECT value FROM meta WHERE key = ?1",
                    params![self.left_key()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if let Some(domain) = left {
                return Err(FilesError::Local(
                    keeper_files_api::local::LocalRefusal::Left { domain },
                ));
            }
            for item in items {
                tx.execute(
                    "INSERT OR REPLACE INTO mark_cleanups \
                     (server, domain, id, entry_id, descriptor, request_id, expected_revision, confirmed) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        &self.server,
                        &self.domain,
                        &item.id,
                        &item.entry_id,
                        &item.descriptor,
                        &item.request_id,
                        &item.expected_revision,
                        i64::from(item.confirmed),
                    ],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// Every pending mark-cleanup obligation for this `(server, domain)`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn mark_cleanups(&self) -> Result<Vec<MarkCleanup>, FilesError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, entry_id, descriptor, request_id, expected_revision, confirmed \
                 FROM mark_cleanups WHERE server = ?1 AND domain = ?2 ORDER BY id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![&self.server, &self.domain], |r| {
                Ok(MarkCleanup {
                    id: r.get(0)?,
                    entry_id: r.get(1)?,
                    descriptor: r.get(2)?,
                    request_id: r.get(3)?,
                    expected_revision: r.get(4)?,
                    confirmed: r.get::<_, i64>(5)? != 0,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Whether any mark-cleanup obligation waits for this `(server, domain)`.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn has_mark_cleanups(&self) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT 1 FROM mark_cleanups WHERE server = ?1 AND domain = ?2 LIMIT 1",
            params![&self.server, &self.domain],
            |_| Ok(()),
        )
        .optional()
        .map(|row| row.is_some())
        .map_err(db_err)
    }

    /// Delete the mark-cleanup obligations whose `id` is in `ids`, in one
    /// transaction.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn delete_mark_cleanups(&self, ids: &[String]) -> Result<(), FilesError> {
        if ids.is_empty() {
            return Ok(());
        }
        self.with_write(false, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            for id in ids {
                tx.execute(
                    "DELETE FROM mark_cleanups WHERE server = ?1 AND domain = ?2 AND id = ?3",
                    params![&self.server, &self.domain, id],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// Mark the obligations whose `id` is in `ids` as confirmed accepted
    /// (`confirmed = 1`), in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn confirm_mark_cleanups(&self, ids: &[String]) -> Result<(), FilesError> {
        if ids.is_empty() {
            return Ok(());
        }
        self.with_write(false, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            for id in ids {
                tx.execute(
                    "UPDATE mark_cleanups SET confirmed = 1 \
                     WHERE server = ?1 AND domain = ?2 AND id = ?3",
                    params![&self.server, &self.domain, id],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// In one transaction after an accepted command: delete obligations whose
    /// mark was cleared (`delete_ids`) and mark the rest `confirmed = 1`
    /// (`confirm_ids`).
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] on SQLite failure.
    pub fn finish_mark_cleanups(
        &self,
        delete_ids: &[&str],
        confirm_ids: &[&str],
    ) -> Result<(), FilesError> {
        if delete_ids.is_empty() && confirm_ids.is_empty() {
            return Ok(());
        }
        self.with_write(false, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_err)?;
            for id in delete_ids {
                tx.execute(
                    "DELETE FROM mark_cleanups WHERE server = ?1 AND domain = ?2 AND id = ?3",
                    params![&self.server, &self.domain, id],
                )
                .map_err(db_err)?;
            }
            for id in confirm_ids {
                tx.execute(
                    "UPDATE mark_cleanups SET confirmed = 1 \
                     WHERE server = ?1 AND domain = ?2 AND id = ?3",
                    params![&self.server, &self.domain, id],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    pub(super) fn with_write<T>(
        &self,
        force_bump: bool,
        work: impl FnOnce(&mut rusqlite::Connection) -> Result<T, FilesError>,
    ) -> Result<T, FilesError> {
        self.with_write_if(force_bump, |_| true, work)
    }

    pub(super) fn with_write_if<T>(
        &self,
        force_bump: bool,
        wrote: impl FnOnce(&T) -> bool,
        work: impl FnOnce(&mut rusqlite::Connection) -> Result<T, FilesError>,
    ) -> Result<T, FilesError> {
        let mut conn = self.conn()?;
        let before_changes = conn.total_changes();
        let mut did_write = false;
        let result = crate::read_only::write_and_publish(
            &self.path,
            self.owner_epoch,
            &mut conn,
            force_bump,
            |value| {
                let changed = wrote(value);
                did_write = changed;
                changed
            },
            work,
        );
        if did_write
            || conn.total_changes() != before_changes
            || matches!(result, Err(FilesError::Storage(_)))
        {
            self.dirty.store(true, Ordering::Release);
            let _ = conn.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                false,
            );
        }
        result
    }

    pub(super) fn conn(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, FilesError> {
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        let guard = self
            .conn
            .as_ref()
            .map(|conn| conn.lock().unwrap_or_else(PoisonError::into_inner))
            .ok_or_else(|| FilesError::Storage("local: store is closed".to_owned()))?;
        if keeper_private::deadline_over() {
            return Err(FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            )));
        }
        Ok(guard)
    }
}

fn departures(conn: &rusqlite::Connection, key: &str) -> rusqlite::Result<i64> {
    let count: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(count.and_then(|count| count.parse().ok()).unwrap_or(0))
}

/// What stands for "the bound folder's device" in a stored [`FolderId`].
const ROOT_DEV: &str = "root";

/// `id` as [`LocalStore::update_folder_ids`] writes it: a folder on
/// `root_dev` (the bound folder's device) by its inode alone, any other
/// (a volume mounted inside the folder) by its device and inode.
fn folder_id_value((dev, ino): FolderId, root_dev: u64) -> String {
    if dev == root_dev {
        format!("{ROOT_DEV}:{ino}")
    } else {
        format!("{dev}:{ino}")
    }
}

/// A [`FolderId`] as [`folder_id_value`] wrote it, read on `root_dev`.
fn parse_folder_id(value: &str, root_dev: u64) -> Option<FolderId> {
    let (dev, ino) = value.split_once(':')?;
    let dev = if dev == ROOT_DEV {
        root_dev
    } else {
        dev.parse().ok()?
    };
    Some((dev, ino.parse().ok()?))
}

/// Whether another connection held the store at that moment.
fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

/// What a [`FilesError::Storage`] says where another handle had the store for longer than
/// [`BUSY_TIMEOUT`]: nothing is broken, and the same goes through when it is asked again.
pub(crate) const BUSY_STORE: &str = "local: database is locked";

pub(crate) fn db_err(e: rusqlite::Error) -> FilesError {
    match is_busy(&e) {
        true => FilesError::Storage(BUSY_STORE.to_owned()),
        false => FilesError::Storage(format!("local: {e}")),
    }
}

pub(super) fn u64_to_i64(value: u64) -> Result<i64, FilesError> {
    i64::try_from(value).map_err(|e| FilesError::Storage(format!("local: {e}")))
}

fn opt_u64_to_i64(value: Option<u64>) -> Result<Option<i64>, FilesError> {
    value.map(u64_to_i64).transpose()
}

fn opt_i64_to_u64(value: Option<i64>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

fn usize_to_i64(value: usize) -> Result<i64, FilesError> {
    i64::try_from(value).map_err(|e| FilesError::Storage(format!("local: {e}")))
}

fn map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let local_origin: i64 = r.get(7)?;
    let pinned: i64 = r.get(8)?;
    let size_bytes: Option<i64> = r.get(10)?;
    let fetch_done: Option<i64> = r.get(12)?;
    Ok(Row {
        entry_id: r.get(0)?,
        drive: r.get(1)?,
        content_id: r.get(2)?,
        revision: r.get(3)?,
        at_ms: r.get(4)?,
        last_used_ms: r.get(5)?,
        synced_at_ms: r.get(6)?,
        local_origin: local_origin != 0,
        pinned: pinned != 0,
        release_at_ms: r.get(9)?,
        size_bytes: opt_i64_to_u64(size_bytes),
        fetch_tmp: r.get(11)?,
        fetch_done: opt_i64_to_u64(fetch_done),
    })
}

fn map_drive_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DriveRow> {
    let folder: Option<String> = r.get(1)?;
    let release_ttl_ms: Option<i64> = r.get(3)?;
    Ok(DriveRow {
        drive: r.get(0)?,
        folder: folder.map(PathBuf::from),
        release_setting: r.get(2)?,
        release_ttl_ms: opt_i64_to_u64(release_ttl_ms),
        cursor: r.get(4)?,
        last_scheduled_ms: r.get(5)?,
    })
}

fn map_pending_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PendingRow> {
    Ok(PendingRow {
        request_id: r.get(0)?,
        entry_id: r.get(1)?,
        parent_id: r.get(2)?,
        name: r.get(3)?,
        base_revision: r.get(4)?,
        content_id: r.get(5)?,
        uploaded_at_ms: r.get(6)?,
        outcome: r.get(7)?,
    })
}

pub(super) fn map_seen(r: &rusqlite::Row<'_>) -> rusqlite::Result<Seen> {
    let size: i64 = r.get(4)?;
    let mtime: String = r.get(5)?;
    let inode: String = r.get(6)?;
    let bad = |column: usize| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            "seen identity".into(),
        )
    };
    Ok(Seen {
        entry_id: r.get(0)?,
        drive: r.get(1)?,
        path: r.get(2)?,
        content_id: r.get(3)?,
        size: u64::try_from(size).map_err(|_| bad(4))?,
        mtime_ns: mtime.parse().map_err(|_| bad(5))?,
        inode: inode.parse().map_err(|_| bad(6))?,
    })
}

#[cfg(test)]
mod tests {
    use rusqlite::OptionalExtension;
    use tempfile::TempDir;

    use super::{LocalStore, MarkCleanup, PendingRow, Row, LOCAL_STORE_SCHEMA_VERSION};

    fn sample_row(entry_id: &str, drive: &str) -> Row {
        Row {
            entry_id: entry_id.to_owned(),
            drive: drive.to_owned(),
            content_id: format!("cid-{entry_id}"),
            revision: "rev-1".to_owned(),
            at_ms: 1_000,
            last_used_ms: Some(1_500),
            synced_at_ms: None,
            local_origin: true,
            pinned: true,
            release_at_ms: Some(2_000),
            size_bytes: Some(4_096),
            fetch_tmp: Some("fetch.tmp".to_owned()),
            fetch_done: Some(1_024),
        }
    }

    /// A domain's files are opened by the index and by a view as keeper starts:
    /// where that makes the store, nobody hears that it is locked.
    #[test]
    fn those_who_open_a_new_store_together_all_open_it() {
        let dir = TempDir::new().expect("local store");
        for round in 0..40 {
            let db = dir.path().join(format!("{round}.sqlite"));
            let start = std::sync::Barrier::new(6);
            std::thread::scope(|scope| {
                for _ in 0..6 {
                    scope.spawn(|| {
                        start.wait();
                        let store = LocalStore::open(&db, "https://srv.example", "dom-a");
                        assert_eq!(store.expect("it opens").left().expect("it reads"), None);
                    });
                }
            });
        }
    }

    /// Between a write of the store and the publication of its bindings the file
    /// is not the one they were read from. Whoever asks for them then waits for
    /// the writer instead of finding the drives unreadable; before the write has
    /// touched the file, they are answered at once.
    #[test]
    fn bindings_asked_for_during_a_write_are_not_unreadable() {
        use std::sync::mpsc;
        use std::time::Duration;

        use crate::read_only::{verified_drives, DomainBindings};

        let dir = TempDir::new().expect("local store");
        let layout = crate::Layout::under(dir.path());
        let server = "https://srv.example";
        let store = LocalStore::open(&layout.local_db, server, "dom-a").expect("local store");
        store
            .set_folder("docs", &dir.path().join("docs"))
            .expect("a folder");
        let known = verified_drives(&layout, server, "dom-a").expect("they are read");

        std::thread::scope(|scope| {
            let ask = || {
                let (answer, answered) = mpsc::channel();
                let layout = &layout;
                scope.spawn(move || {
                    let _ = answer.send(verified_drives(layout, server, "dom-a"));
                });
                answered
            };
            let during = store
                .with_write(false, |conn| {
                    let before = ask().recv_timeout(Duration::from_secs(10));
                    assert_eq!(before.expect("answered at once").expect("read"), known);
                    conn.execute("INSERT INTO meta (key, value) VALUES ('beside', '1')", [])
                        .expect("written");
                    let asked = ask();
                    // Room for an answer that would come too early.
                    let early = asked.recv_timeout(Duration::from_millis(200));
                    assert!(early.is_err(), "it waits for the writer: {early:?}");
                    Ok(asked)
                })
                .expect("the write");
            let after = during.recv_timeout(Duration::from_secs(10));
            assert_eq!(after.expect("answered").expect("read"), known);
        });
        assert!(matches!(known, DomainBindings::Active(_)));
    }

    #[test]
    fn row_round_trips_through_upsert_row_and_rows() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("nested").join("local.sqlite");
        let store = LocalStore::open(&db, "https://srv.example", "dom-a").expect("local store");

        let row_b = sample_row("entry-b", "docs");
        let row_a = Row {
            entry_id: "entry-a".to_owned(),
            drive: "docs".to_owned(),
            content_id: "cid-a".to_owned(),
            revision: "rev-2".to_owned(),
            at_ms: 500,
            last_used_ms: None,
            synced_at_ms: Some(700),
            local_origin: false,
            pinned: false,
            release_at_ms: None,
            size_bytes: None,
            fetch_tmp: None,
            fetch_done: None,
        };
        let other_drive = sample_row("entry-c", "photos");

        store.upsert(&row_b).expect("local store");
        store.upsert(&row_a).expect("local store");
        store.upsert(&other_drive).expect("local store");

        assert_eq!(
            store.row("entry-b").expect("local store"),
            Some(row_b.clone())
        );
        assert_eq!(
            store.row("entry-a").expect("local store"),
            Some(row_a.clone())
        );
        assert_eq!(store.row("missing").expect("local store"), None);
        assert_eq!(store.rows("docs").expect("local store"), vec![row_a, row_b]);
        assert_eq!(
            store.rows("photos").expect("local store"),
            vec![other_drive]
        );
    }

    /// What was opened, named again or marked anew since it was looked at stays,
    /// and so does what could not be deleted.
    #[test]
    fn only_what_is_still_unnamed_since_then_is_let_go() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("shared.sqlite");
        let store = LocalStore::open(&db, "https://srv.example", "dom-a").expect("local store");
        let other = LocalStore::open(&db, "https://srv.example", "dom-a").expect("local store");
        let ids = ["goes", "stuck", "opened", "named", "anew", "unmarked"].map(str::to_owned);
        for id in &ids {
            store.set_brought(id).expect("local store");
        }
        let marked: Vec<_> = ids[..5].iter().map(|id| (id.clone(), Some(7))).collect();
        store.set_unnamed_since(&marked).expect("local store");
        let going: Vec<_> = ids.iter().map(|id| (id.clone(), 7)).collect();

        other.forget_brought("opened").expect("local store");
        other.set_brought("named").expect("local store");
        other
            .set_unnamed_since(&[("anew".to_owned(), Some(9)), ("opened".to_owned(), Some(7))])
            .expect("local store");
        let asked = std::cell::RefCell::new(Vec::new());
        let gone = store.let_go(&going, |id| {
            asked.borrow_mut().push(id.to_owned());
            id != "stuck"
        });
        assert_eq!(gone.expect("local store"), 1);
        assert_eq!(*asked.borrow(), ["goes", "stuck"]);
        let left = |id: &str, since| (id.to_owned(), since);
        assert_eq!(
            store.brought().expect("local store"),
            [
                left("anew", Some(9)),
                left("named", None),
                left("stuck", Some(7)),
                left("unmarked", None),
            ]
        );
    }

    #[test]
    fn mark_left_empties_own_domain_and_keeps_other_domain() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("shared.sqlite");
        let store_a = LocalStore::open(&db, "https://srv.example", "dom-a").expect("local store");
        let store_b = LocalStore::open(&db, "https://srv.example", "dom-b").expect("local store");

        let pending_a = PendingRow {
            request_id: "req-1".to_owned(),
            entry_id: Some("e-1".to_owned()),
            parent_id: None,
            name: Some("file.txt".to_owned()),
            base_revision: Some("rev-0".to_owned()),
            content_id: "cid-1".to_owned(),
            uploaded_at_ms: Some(3_000),
            outcome: None,
        };
        let pending_b = PendingRow {
            request_id: "req-1".to_owned(),
            entry_id: Some("e-2".to_owned()),
            parent_id: None,
            name: Some("keep.txt".to_owned()),
            base_revision: None,
            content_id: "cid-2".to_owned(),
            uploaded_at_ms: None,
            outcome: Some("queued".to_owned()),
        };

        store_a
            .upsert(&sample_row("e-1", "work"))
            .expect("local store");
        store_a.pin("work", "e-1", 10).expect("local store");
        store_a
            .set_pin_rules("work", &["*.pdf".to_owned()])
            .expect("local store");
        store_a.upsert_pending(&pending_a).expect("local store");
        store_a.set_brought("cid-1").expect("local store");
        store_b.set_brought("cid-1").expect("local store");
        store_a
            .stage_mark_cleanups(&[MarkCleanup {
                id: "mc-a".to_owned(),
                entry_id: "e-1".to_owned(),
                descriptor: "files.reverse".to_owned(),
                request_id: "req-a".to_owned(),
                expected_revision: "2".to_owned(),
                confirmed: false,
            }])
            .expect("stage mark cleanup a");
        store_b
            .stage_mark_cleanups(&[MarkCleanup {
                id: "mc-b".to_owned(),
                entry_id: "e-2".to_owned(),
                descriptor: "files.reverse".to_owned(),
                request_id: "req-b".to_owned(),
                expected_revision: "2".to_owned(),
                confirmed: false,
            }])
            .expect("stage mark cleanup b");

        store_b
            .upsert(&sample_row("e-2", "work"))
            .expect("local store");
        store_b.pin("work", "e-2", 20).expect("local store");
        store_b
            .set_pin_rules("work", &["*.md".to_owned()])
            .expect("local store");
        store_b.upsert_pending(&pending_b).expect("local store");

        assert_eq!(store_a.left().expect("local store"), None);
        store_a.mark_left().expect("local store");

        assert_eq!(
            store_a.left().expect("local store").as_deref(),
            Some("dom-a")
        );
        assert!(store_a.rows("work").expect("local store").is_empty());
        assert!(store_a.pins("work").expect("local store").is_empty());
        assert!(store_a.pin_rules("work").expect("local store").is_empty());
        assert!(store_a.pending_rows().expect("local store").is_empty());
        assert!(store_a.brought().expect("local store").is_empty());
        assert!(store_a.mark_cleanups().expect("local store").is_empty());

        assert_eq!(store_b.mark_cleanups().expect("local store").len(), 1);
        assert_eq!(
            store_b.brought().expect("local store"),
            vec![("cid-1".to_owned(), None)]
        );
        assert_eq!(store_b.rows("work").expect("local store").len(), 1);
        assert_eq!(
            store_b.pins("work").expect("local store"),
            vec!["e-2".to_owned()]
        );
        assert_eq!(
            store_b.pin_rules("work").expect("local store"),
            vec!["*.md".to_owned()]
        );
        assert_eq!(
            store_b.pending_rows().expect("local store"),
            vec![pending_b]
        );
        // Leaving one domain says nothing of another held in the same file.
        assert_eq!(store_b.left().expect("local store"), None);
    }

    #[test]
    fn set_synced_updates_only_unsynced_local_origin_matching_content_id() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("sync.sqlite");
        let store = LocalStore::open(&db, "https://srv.example", "dom-a").expect("local store");

        let mut remote = sample_row("remote-entry", "work");
        remote.local_origin = false;
        remote.synced_at_ms = None;
        store.upsert(&remote).expect("local store");

        let mut local = sample_row("local-entry", "work");
        local.local_origin = true;
        local.content_id = "cid-expected".to_owned();
        local.synced_at_ms = None;
        store.upsert(&local).expect("local store");

        assert!(!store
            .set_synced("remote-entry", &remote.content_id, 5_000)
            .expect("local store"));
        assert_eq!(
            store
                .row("remote-entry")
                .expect("local store")
                .expect("local store")
                .synced_at_ms,
            None
        );

        assert!(!store
            .set_synced("local-entry", "cid-different", 5_000)
            .expect("local store"));
        assert_eq!(
            store
                .row("local-entry")
                .expect("local store")
                .expect("local store")
                .synced_at_ms,
            None
        );

        assert!(store
            .set_synced("local-entry", "cid-expected", 5_000)
            .expect("local store"));
        assert_eq!(
            store
                .row("local-entry")
                .expect("local store")
                .expect("local store")
                .synced_at_ms,
            Some(5_000)
        );

        assert!(!store
            .set_synced("local-entry", "cid-expected", 6_000)
            .expect("local store"));
        assert_eq!(
            store
                .row("local-entry")
                .expect("local store")
                .expect("local store")
                .synced_at_ms,
            Some(5_000)
        );
    }

    /// N1 (119.3): a folder on the bound folder's device is recorded
    /// relative to it, so the volume coming back under another device
    /// number keeps the record; a folder on a volume mounted inside keeps
    /// its own device.
    #[test]
    fn folder_ids_follow_the_bound_folders_device() {
        let dir = TempDir::new().expect("local store");
        let store = LocalStore::open(&dir.path().join("local.sqlite"), "https://srv.example", "d")
            .expect("local store");
        let set = vec![("sub".to_owned(), (7, 42)), ("mnt".to_owned(), (5, 9))];
        store
            .update_folder_ids("docs", 7, &set, &[])
            .expect("record");
        let after = store.folder_ids("docs", 8).expect("read");
        assert_eq!(
            after.get("sub"),
            Some(&(8, 42)),
            "on the bound folder's device now"
        );
        assert_eq!(
            after.get("mnt"),
            Some(&(5, 9)),
            "a sub-mount keeps its device"
        );
        store
            .update_folder_ids("docs", 8, &[], &["sub".to_owned()])
            .expect("forget");
        assert_eq!(store.folder_ids("docs", 8).expect("read").len(), 1);
    }

    #[test]
    fn user_version_gates_schema_batch_on_reopen() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("files.sqlite");
        {
            let store = LocalStore::open(&db, "https://srv.example", "d").expect("first open");
            store.set_volume("docs", "vol-1").expect("write row");
            let v: i64 = store
                .conn()
                .expect("conn")
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .expect("user_version");
            assert_eq!(v, LOCAL_STORE_SCHEMA_VERSION);
        }
        // Drop a non-meta table in the already-v1 file to prove a subsequent
        // `LocalStore::open` skips `execute_batch(SCHEMA)`.
        {
            let raw = rusqlite::Connection::open(&db).expect("raw");
            raw.execute("DROP TABLE brought", []).expect("drop brought");
        }
        let reopened = LocalStore::open(&db, "https://srv.example", "d").expect("reopen");
        assert_eq!(
            reopened.volume("docs").expect("read volume").as_deref(),
            Some("vol-1")
        );
        let brought_exists: Option<i64> = reopened
            .conn()
            .expect("conn")
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'brought'",
                [],
                |r| r.get(0),
            )
            .optional()
            .expect("check brought");
        assert_eq!(
            brought_exists, None,
            "already-current store must skip the SCHEMA DDL batch"
        );
    }

    #[test]
    fn v1_store_upgrades_to_v2_with_drive_indexes_and_fast_queries() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("v1.sqlite");
        {
            let store = LocalStore::open(&db, "https://srv.example", "dom").expect("open");
            // Simulate a v1 database without the three v2 indexes.
            store
                .conn()
                .expect("conn")
                .execute_batch(
                    "DROP INDEX IF EXISTS materialized_drive;
                     DROP INDEX IF EXISTS pins_drive;
                     DROP INDEX IF EXISTS seen_drive;
                     PRAGMA user_version = 1;",
                )
                .expect("downgrade to v1");
        }
        let store = LocalStore::open(&db, "https://srv.example", "dom").expect("upgrade");
        let version: i64 = store
            .conn()
            .expect("conn")
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, LOCAL_STORE_SCHEMA_VERSION);
        for index in ["materialized_drive", "pins_drive", "seen_drive"] {
            let exists: Option<i64> = store
                .conn()
                .expect("conn")
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    [index],
                    |r| r.get(0),
                )
                .optional()
                .expect("check index");
            assert_eq!(exists, Some(1), "missing upgraded index {index}");
        }

        let mut complete_a = sample_row("e-1", "docs");
        complete_a.fetch_tmp = None;
        complete_a.fetch_done = None;
        complete_a.size_bytes = Some(100);
        let mut complete_b = sample_row("e-2", "docs");
        complete_b.fetch_tmp = None;
        complete_b.fetch_done = None;
        complete_b.size_bytes = Some(250);
        let in_flight = sample_row("e-3", "docs");
        let mut other = sample_row("e-4", "photos");
        other.fetch_tmp = None;
        other.size_bytes = Some(999);

        for row in [&complete_a, &complete_b, &in_flight, &other] {
            store.upsert(row).expect("upsert");
        }
        store.pin("docs", "e-1", 10).expect("pin 1");
        store.pin("docs", "e-2", 20).expect("pin 2");
        store.pin("photos", "e-4", 30).expect("pin 4");

        let batch = store
            .rows_by_ids(&["e-1", "e-3", "missing"])
            .expect("rows_by_ids");
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.get("e-1"), Some(&complete_a));
        assert_eq!(batch.get("e-3"), Some(&in_flight));
        assert!(store.rows_by_ids(&[]).expect("empty batch").is_empty());

        let complete = store
            .materialized_complete_ids("docs")
            .expect("complete ids");
        assert_eq!(complete.len(), 2);
        assert!(complete.contains("e-1"));
        assert!(complete.contains("e-2"));
        assert!(!complete.contains("e-3"));

        assert_eq!(
            store.drive_card_stats("docs").expect("card stats"),
            (2, 350, 2)
        );
        assert_eq!(
            store.drive_card_stats("photos").expect("card stats"),
            (1, 999, 1)
        );
        assert_eq!(
            store.drive_card_stats("empty").expect("card stats"),
            (0, 0, 0)
        );
    }

    #[test]
    fn v2_store_upgrades_to_v3_with_mark_cleanups_and_survives_v2_reopen() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("v2.sqlite");
        {
            let store = LocalStore::open(&db, "https://srv.example", "dom").expect("open");
            store
                .conn()
                .expect("conn")
                .execute_batch(
                    "DROP TABLE IF EXISTS mark_cleanups;
                     PRAGMA user_version = 2;",
                )
                .expect("downgrade to v2");
        }
        let store = LocalStore::open(&db, "https://srv.example", "dom").expect("upgrade to v3");
        let version: i64 = store
            .conn()
            .expect("conn")
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, LOCAL_STORE_SCHEMA_VERSION);
        let ob = MarkCleanup {
            id: "mc-1".to_owned(),
            entry_id: "e-1".to_owned(),
            descriptor: "files.reverse".to_owned(),
            request_id: "req-1".to_owned(),
            expected_revision: "2".to_owned(),
            confirmed: false,
        };
        store
            .stage_mark_cleanups(std::slice::from_ref(&ob))
            .expect("stage");
        assert!(store.has_mark_cleanups().expect("has"));
        assert_eq!(store.mark_cleanups().expect("list"), vec![ob.clone()]);

        // Simulated v2 client opening the v3 DB skips DDL (3 < 2 is false) and
        // leaves mark_cleanups intact.
        {
            let raw = rusqlite::Connection::open(&db).expect("raw");
            let v: i64 = raw
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .expect("version");
            assert!(v >= 2);
        }
        let reopened = LocalStore::open(&db, "https://srv.example", "dom").expect("reopen");
        assert_eq!(
            reopened.mark_cleanups().expect("still there"),
            vec![ob.clone()]
        );

        // Leave fence inside stage_mark_cleanups: after mark_left(), staging
        // through a retained handle is rejected and writes zero rows.
        reopened.mark_left().expect("mark left");
        let err = reopened
            .stage_mark_cleanups(std::slice::from_ref(&ob))
            .expect_err("left domain must reject staging");
        assert!(matches!(
            err,
            crate::FilesError::Local(keeper_files_api::local::LocalRefusal::Left { .. })
        ));
        assert!(reopened.mark_cleanups().expect("empty").is_empty());
    }
    #[test]
    fn v3_store_upgrades_to_v4_preserving_mark_cleanups_and_adding_hold_tables() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("v3.sqlite");
        let ob = MarkCleanup {
            id: "mc-v3".to_owned(),
            entry_id: "e-v3".to_owned(),
            descriptor: "files.reverse".to_owned(),
            request_id: "req-v3".to_owned(),
            expected_revision: "3".to_owned(),
            confirmed: true,
        };
        {
            let store = LocalStore::open(&db, "https://srv.example", "dom").expect("open");
            store
                .stage_mark_cleanups(std::slice::from_ref(&ob))
                .expect("stage");
            // Simulate a pure v3 store: has mark_cleanups, lacks v4 hold tables and triggers.
            store
                .conn()
                .expect("conn")
                .execute_batch(
                    "DROP TABLE IF EXISTS held;
                     DROP TABLE IF EXISTS unsure;
                     DROP TABLE IF EXISTS unwalked;
                     DROP TRIGGER IF EXISTS seen_INSERT_unmarks;
                     DROP TRIGGER IF EXISTS seen_UPDATE_unmarks;
                     DROP TRIGGER IF EXISTS seen_DELETE_unmarks;
                     DROP TRIGGER IF EXISTS materialized_INSERT_unmarks;
                     DROP TRIGGER IF EXISTS materialized_UPDATE_unmarks;
                     DROP TRIGGER IF EXISTS materialized_DELETE_unmarks;
                     DROP TRIGGER IF EXISTS pending_INSERT_unmarks;
                     DROP TRIGGER IF EXISTS pending_UPDATE_unmarks;
                     DROP TRIGGER IF EXISTS pending_DELETE_unmarks;
                     DROP TRIGGER IF EXISTS held_INSERT_unmarks;
                     DROP TRIGGER IF EXISTS held_UPDATE_unmarks;
                     DROP TRIGGER IF EXISTS held_DELETE_unmarks;
                     PRAGMA user_version = 3;",
                )
                .expect("downgrade to v3");
        }
        let upgraded = LocalStore::open(&db, "https://srv.example", "dom").expect("upgrade to v4");
        let version: i64 = upgraded
            .conn()
            .expect("conn")
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, LOCAL_STORE_SCHEMA_VERSION);
        assert_eq!(version, 4);
        assert_eq!(
            upgraded.mark_cleanups().expect("preserved cleanups"),
            vec![ob]
        );
        for table in ["mark_cleanups", "unsure", "unwalked", "held"] {
            let exists: Option<i64> = upgraded
                .conn()
                .expect("conn")
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |r| r.get(0),
                )
                .optional()
                .expect("check table");
            assert_eq!(exists, Some(1), "missing table {table} after v3 -> v4");
        }
        for trigger in [
            "seen_INSERT_unmarks",
            "materialized_UPDATE_unmarks",
            "pending_DELETE_unmarks",
            "held_INSERT_unmarks",
        ] {
            let exists: Option<i64> = upgraded
                .conn()
                .expect("conn")
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
                    [trigger],
                    |r| r.get(0),
                )
                .optional()
                .expect("check trigger");
            assert_eq!(exists, Some(1), "missing trigger {trigger} after v3 -> v4");
        }
    }

    #[test]
    fn open_and_prepare_abort_on_deadline_without_advancing_user_version() {
        use rusqlite::hooks::{AuthAction, Authorization};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        // 1. Real SQLite writer holding `BEGIN EXCLUSIVE` schema lock: cancelling
        // while `LocalStore::open` is preparing aborts cleanly and leaves
        // `user_version == 0`.
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("locked.sqlite");
        let writer = rusqlite::Connection::open(&db).expect("writer");
        writer
            .execute_batch("BEGIN EXCLUSIVE;")
            .expect("exclusive lock");

        let off = Arc::new(AtomicBool::new(false));
        let entering = Arc::new(AtomicBool::new(false));
        let worker_db = db.clone();
        let worker_off = Arc::clone(&off);
        let worker_entering = Arc::clone(&entering);
        let handle = std::thread::spawn(move || {
            keeper_private::with_deadline(
                Instant::now() + Duration::from_secs(60),
                worker_off,
                move || {
                    worker_entering.store(true, Ordering::Release);
                    LocalStore::open(&worker_db, "https://srv.example", "dom")
                },
            )
        });
        while !entering.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let started = Instant::now();
        std::thread::sleep(Duration::from_millis(80));
        off.store(true, Ordering::SeqCst);

        // Join BEFORE releasing the exclusive writer lock: proves the busy
        // handler aborts promptly instead of waiting out the 5s BUSY_TIMEOUT.
        let err = handle
            .join()
            .expect("joined")
            .expect_err("cancelled open under schema lock must fail");
        let elapsed = started.elapsed();
        writer.execute_batch("ROLLBACK;").expect("release lock");
        assert!(
            elapsed < Duration::from_secs(1),
            "cancelled SQLite lock wait must abort promptly, took {elapsed:?}"
        );
        assert!(
            matches!(
                err,
                crate::FilesError::Replica(keeper_ports::ReplicaError::Client(ref msg))
                    if msg == "search_too_long"
            ),
            "unexpected error: {err:?}"
        );
        let version: i64 = writer
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(
            version, 0,
            "cancelled schema preparation must not advance user_version"
        );
        drop(writer);

        // 2. Cancelling during the first `CREATE TABLE` statement in `prepare`
        // executes ZERO subsequent DDL or `user_version` statements.
        let db2 = dir.path().join("mid-ddl.sqlite");
        let mut conn = rusqlite::Connection::open(&db2).expect("conn");
        let off2 = Arc::new(AtomicBool::new(false));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        {
            let off_hook = Arc::clone(&off2);
            let after_hook = Arc::clone(&after_cancel);
            conn.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
                if off_hook.load(Ordering::SeqCst) {
                    after_hook.fetch_add(1, Ordering::SeqCst);
                }
                if matches!(
                    ctx.action,
                    AuthAction::CreateTable {
                        table_name: "meta",
                        ..
                    }
                ) {
                    off_hook.store(true, Ordering::SeqCst);
                }
                Authorization::Allow
            }))
            .expect("authorizer");
        }
        let mut prepared_wrote = false;
        let err = keeper_private::with_deadline(
            Instant::now() + Duration::from_secs(60),
            Arc::clone(&off2),
            || LocalStore::prepare(&conn, None, &mut prepared_wrote),
        )
        .expect_err("prepare must stop after first CREATE TABLE cancellation");
        assert!(prepared_wrote, "partial DDL start must mark prepared_wrote");
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::OperationInterrupted)
        );
        assert!(off2.load(Ordering::SeqCst), "CREATE TABLE trigger fired");
        // Verify ZERO subsequent statements after `meta` finished (allow only
        // internal authorizer checks belonging to that same `CREATE TABLE meta`).
        let version2: i64 = {
            conn.authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> Authorization>)
                .expect("clear authorizer");
            conn.pragma_query_value(None, "user_version", |r| r.get(0))
                .expect("user_version")
        };
        assert_eq!(version2, 0, "mid-DDL cancel must leave user_version at 0");
        let drives_exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='drives')",
                [],
                |r| r.get(0),
            )
            .expect("check drives");
        assert!(
            !drives_exists,
            "second CREATE TABLE (drives) must not run after cancellation during first table"
        );
    }

    #[test]
    fn conflict_copy_guard_uses_v4_meta_and_prunes_on_unbind_and_leave() {
        let dir = TempDir::new().expect("local store");
        let db = dir.path().join("files.sqlite");
        let server = "https://hq.example:8443/path";
        let alpha = LocalStore::open(&db, server, "alpha").expect("alpha");
        let beta = LocalStore::open(&db, server, "beta").expect("beta");
        let version: i64 = alpha
            .conn()
            .expect("conn")
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("user_version");
        assert_eq!(version, 4);

        alpha
            .record_conflict_copy("notes", "p1", "a.md", "sha256:11", "copy-1")
            .expect("record notes");
        alpha
            .record_conflict_copy("other", "p2", "b.md", "sha256:22", "copy-2")
            .expect("record other");
        assert_eq!(
            alpha
                .conflict_copy_recorded("notes", "p1", "a.md", "sha256:11")
                .expect("read"),
            Some("copy-1".to_owned())
        );
        assert!(beta.has_other_domain().expect("other domain"));

        alpha.unbind_folder("notes").expect("unbind notes");
        assert_eq!(
            alpha
                .conflict_copy_recorded("notes", "p1", "a.md", "sha256:11")
                .expect("pruned on unbind"),
            None
        );
        assert_eq!(
            alpha
                .conflict_copy_recorded("other", "p2", "b.md", "sha256:22")
                .expect("other drive intact"),
            Some("copy-2".to_owned())
        );

        alpha.mark_left().expect("leave alpha");
        assert_eq!(
            alpha
                .conflict_copy_recorded("other", "p2", "b.md", "sha256:22")
                .expect("pruned on domain leave"),
            None
        );
    }
}
