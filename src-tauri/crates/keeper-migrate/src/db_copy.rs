//! Non-mutating staged SQLCipher database exporter (Story 3.2:
//! `E03-REQ-06`, `E03-REQ-07`, `E03-REQ-08`, `E03-REQ-09`, `INV-1`, `INV-3`,
//! `D-118`, `AD-23`, `Q5 = A`).
//!
//! This file is the **sole site in shipped code permitted to execute SQLite
//! `ATTACH`** (`keeper-keyed/tests/scans.rs`). `VACUUM INTO` remains forbidden
//! everywhere, including here.
//!
//! Safety properties:
//! - Rejects `dst_path == src_path` (by canonical path or Unix `(dev, ino)`)
//!   and rejects any pre-existing `dst_path` or sidecar before writing a byte.
//! - Original source databases (and their `-wal`/`-journal` sidecars) are
//!   copied as raw bytes (`O_NOFOLLOW`) into a private `0700` staging directory
//!   before SQLite ever opens them; the original file is re-fingerprinted
//!   **before** no-clobber publication and must remain byte-for-byte identical.
//! - Pre-creates a unique `0600` empty temp target (`O_CREAT | O_EXCL`) before
//!   `ATTACH` (required by SQLCipher 4.21 when the connection omits `CREATE`).
//! - Hot WAL files left by a crash are checkpointed (`TRUNCATE`) strictly on
//!   the staged copy; corrupt sources stop immediately (`integrity_check` and
//!   `foreign_key_check`).
//! - FTS5 virtual tables (`archive.db`'s `events_fts` and `recordings_fts`)
//!   preserve exact `rowid` / `doc_id` bindings across deleted-row gaps, run
//!   deterministic `events_fts` `'rebuild'`, and pass FTS5 `'integrity-check'`.
//! - Derived `Close::Database` stores (`*.search`, `private.db`) are refused
//!   and never copied.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use keeper_daemon_api::manifest::{find_store, Close, SQLITE_SIDECAR_SUFFIXES};
#[cfg(any(not(target_os = "linux"), test))]
use keeper_paths::names::same_entry_folded;
use keeper_paths::protection::real;
use rusqlite::{params, Connection, OpenFlags};
use sha2::{Digest as _, Sha256};

use crate::journal::{sync_directory, FileFingerprint};
use crate::{DbKey, SqliteOpener, SQLITE_PLAIN_HEADER};

/// Minimum valid SQLite / SQLCipher database file length (one 4 KiB page for
/// SQLCipher 4; plain SQLite may be smaller when empty, e.g. 512 B minimum).
const MIN_CIPHER_DB_BYTES: u64 = 4096;
const MIN_PLAIN_DB_BYTES: u64 = 512;

/// Classification of every `Close::Database` store declared in `STORES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DbStoreKind {
    WireState,
    A2ui,
    KeeperRegistry,
    Archive,
    LegacySync,
    MatrixSdk,
    SyncularReplica,
    SyncularBlobAccess,
    SyncularPrevContext,
    FilesLocal,
    GraphQueue,
    /// Rebuildable `Close::Database` stores (`hq/servers/*/*/*.search` and
    /// `private.db`): excluded from migration copying per AD-23 / Q4 = A.
    DerivedSkipped,
    /// Path not declared as a `Close::Database` in `STORES`.
    Unknown,
}

/// Classifies a `data_dir`-relative `/` path against the authoritative
/// `STORES` manifest.
#[must_use]
pub fn classify_database(relative_path: &str) -> DbStoreKind {
    let Some(store) = find_store(relative_path, false) else {
        return DbStoreKind::Unknown;
    };
    if store.close != Close::Database {
        return DbStoreKind::Unknown;
    }
    if store.can_rebuild() {
        return DbStoreKind::DerivedSkipped;
    }
    match store.path {
        "wire/state.db" => DbStoreKind::WireState,
        "a2ui/a2ui.db" => DbStoreKind::A2ui,
        "keeper.db" => DbStoreKind::KeeperRegistry,
        "archive.db" => DbStoreKind::Archive,
        "sync.db" => DbStoreKind::LegacySync,
        "accounts/*/sdk/" | "agents/*/sdk/" => DbStoreKind::MatrixSdk,
        "hq/local/local.sqlite" | "hq/servers/*/*/*.sqlite" => DbStoreKind::SyncularReplica,
        "hq/local/local.blob-access.sqlite" | "hq/servers/*/*/*.blob-access.sqlite" => {
            DbStoreKind::SyncularBlobAccess
        }
        "hq/local/local.sqlite.prev-context" | "hq/servers/*/*/*.sqlite.prev-context" => {
            DbStoreKind::SyncularPrevContext
        }
        "hq/servers/*/*/*.files/files.sqlite" => DbStoreKind::FilesLocal,
        "hq/servers/*/*.graph-queue" | "hq/servers/*/*/*.graph-queue" => DbStoreKind::GraphQueue,
        "private.db" | "hq/servers/*/*/*.search" => DbStoreKind::DerivedSkipped,
        _ => DbStoreKind::Unknown,
    }
}

/// Describes one FTS5 virtual table discovered inside a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fts5Table {
    pub name: String,
    pub create_sql: String,
    /// `Some(content_table)` for external-content FTS5 (`content='events'`),
    /// `None` for content-owning FTS5 (`recordings_fts`).
    pub external_content: Option<String>,
    /// Whether this FTS5 virtual table owns a `<name>_docsize` shadow table
    /// (`true` unless the DDL specifies `columnsize=0`).
    pub has_docsize: bool,
}

/// Result of exporting one database into `dst_path`.
///
/// Holds the private staging directory (`_staging_dir`) containing the
/// checkpointed source copy (`staged_src_path`) so [`crate::verify`] can
/// compare source and copy without ever touching the original file.
#[derive(Debug)]
pub struct CopiedDatabase {
    pub relative_path: String,
    pub kind: DbStoreKind,
    pub dst_path: PathBuf,
    pub staged_src_path: PathBuf,
    pub source_fingerprint: FileFingerprint,
    pub copy_sha256_hex: String,
    pub source_journal_mode: String,
    pub user_version: i64,
    pub application_id: i64,
    pub fts5_tables: Vec<Fts5Table>,
    /// For `MatrixSdk` databases: whether `kv('cipher')` is present (preserving
    /// an existing Matrix passphrase or its absence per AD-23).
    pub matrix_passphrase_present: Option<bool>,
    _staging_dir: tempfile::TempDir,
}

impl CopiedDatabase {
    /// Returns the private same-volume staging directory held by this copy so
    /// FTS5 writable `integrity-check` verification can use budgeted staging
    /// space rather than unbudgeted system `/tmp`.
    #[must_use]
    pub(crate) fn staging_dir(&self) -> &Path {
        self._staging_dir.path()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DbCopyError {
    #[error("derived database {0} is rebuildable and must not be copied")]
    DerivedStoreSkipped(String),
    #[error("unregistered database path {0} is not a Close::Database store in manifest")]
    UnknownDatabase(String),
    #[error("destination {dst} aliases source {src}; refusing to overwrite source")]
    DestinationAliasesSource { src: PathBuf, dst: PathBuf },
    #[error("destination {path} already exists; refusing to overwrite existing file")]
    DestinationAlreadyExists { path: PathBuf },
    #[error("database source {path} is not a regular file")]
    NotRegularFile { path: PathBuf },
    #[error("database source {path} header does not match expected key posture: {reason}")]
    UnexpectedHeader { path: PathBuf, reason: String },
    #[error("database source {path} failed integrity check: {reason}")]
    CorruptSource { path: PathBuf, reason: String },
    #[error("staged WAL checkpoint did not flush cleanly for {path}: busy={busy}, log={log}, checkpointed={checkpointed}")]
    CheckpointIncomplete {
        path: PathBuf,
        busy: i64,
        log: i64,
        checkpointed: i64,
    },
    #[error("unsupported virtual table `{name}` in {path}: {reason}")]
    UnsupportedVirtualTable {
        path: PathBuf,
        name: String,
        reason: String,
    },
    #[error("exported copy {path} left unexpected sidecar file {sidecar}")]
    UnexpectedSidecar { path: PathBuf, sidecar: PathBuf },
    #[error("exported copy {path} header or size check failed: {reason}")]
    InvalidCopyHeader { path: PathBuf, reason: String },
    #[error("original database {path} changed while copying; refusing to publish copy")]
    SourceMutatedDuringCopy { path: PathBuf },
    #[error("SQLite error on {path}: {source}")]
    Sqlite {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error("I/O error on {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
}

/// Copies and converts one database from `src_path` (`src_key`) to `dst_path`
/// (`dst_key`) without mutating `src_path`, its sidecars, or any pre-existing
/// file at `dst_path`.
#[allow(clippy::too_many_arguments)]
pub fn copy_database<O: SqliteOpener>(
    relative_path: &str,
    src_path: &Path,
    src_key: DbKey<'_>,
    dst_path: &Path,
    dst_key: DbKey<'_>,
    staging_root: &Path,
    opener: &O,
) -> Result<CopiedDatabase, DbCopyError> {
    let kind = classify_database(relative_path);
    match kind {
        DbStoreKind::DerivedSkipped => {
            return Err(DbCopyError::DerivedStoreSkipped(relative_path.to_owned()));
        }
        DbStoreKind::Unknown => {
            return Err(DbCopyError::UnknownDatabase(relative_path.to_owned()));
        }
        _ => {}
    }

    // 1. Refuse alias (`dst == src`) and refuse any pre-existing `dst_path`
    //    or sidecar before touching a single byte on disk.
    reject_alias_or_existing_destination(src_path, dst_path)?;

    // 2. Fingerprint original file + sidecars without ever opening with SQLite.
    let pre_fingerprint = fingerprint_source(src_path)?;
    validate_source_header(src_path, pre_fingerprint.size, src_key)?;

    // 3. Stage raw copy (main + optional -wal + optional -journal; omit -shm)
    //    into a private 0700 directory under the canonicalized `staging_root`
    //    so SQLite never mutates the original AND macOS `/tmp` -> `/private/tmp`
    //    symlinks never trigger `SQLITE_CANTOPEN_SYMLINK` under `NOFOLLOW`.
    ensure_private_dir(staging_root)?;
    let staging_root_canon =
        std::fs::canonicalize(staging_root).map_err(|source| DbCopyError::Io {
            path: staging_root.to_path_buf(),
            source,
        })?;
    let staging_dir = tempfile::Builder::new()
        .prefix("db-stage-")
        .tempdir_in(&staging_root_canon)
        .map_err(|source| DbCopyError::Io {
            path: staging_root_canon.clone(),
            source,
        })?;
    restrict_dir_mode(staging_dir.path())?;
    let staged_src = staging_dir.path().join("source");
    copy_regular_file(src_path, &staged_src)?;
    for suffix in ["-wal", "-journal"] {
        let sidecar = append_suffix(src_path, suffix);
        if path_exists_nofollow(&sidecar)? {
            let staged_sidecar = append_suffix(&staged_src, suffix);
            copy_regular_file(&sidecar, &staged_sidecar)?;
        }
    }

    // 4. Open staged copy RW, checkpoint any crash-left WAL, verify integrity.
    let rw_flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let staged_conn = opener
        .open(&staged_src, rw_flags, src_key)
        .map_err(|source| DbCopyError::Sqlite {
            path: staged_src.clone(),
            source,
        })?;
    staged_conn
        .execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000;")
        .map_err(|source| DbCopyError::Sqlite {
            path: staged_src.clone(),
            source,
        })?;

    let source_journal_mode: String = staged_conn
        .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
        .map_err(|source| DbCopyError::Sqlite {
            path: staged_src.clone(),
            source,
        })?
        .to_ascii_lowercase();

    if source_journal_mode == "wal" || path_exists_nofollow(&append_suffix(&staged_src, "-wal"))? {
        let (busy, log, checkpointed): (i64, i64, i64) = staged_conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|source| DbCopyError::Sqlite {
                path: staged_src.clone(),
                source,
            })?;
        if busy != 0 || (log > 0 && checkpointed != log) {
            return Err(DbCopyError::CheckpointIncomplete {
                path: src_path.to_path_buf(),
                busy,
                log,
                checkpointed,
            });
        }
    }

    check_integrity(&staged_conn, src_path)?;
    check_foreign_keys(&staged_conn, src_path)?;

    let user_version = read_pragma_i64(&staged_conn, "user_version", &staged_src)?;
    let application_id = read_pragma_i64(&staged_conn, "application_id", &staged_src)?;
    let auto_vacuum = read_pragma_i64(&staged_conn, "auto_vacuum", &staged_src)?;
    let page_size = read_pragma_i64(&staged_conn, "page_size", &staged_src)?;

    let fts5_tables = discover_fts5_tables(&staged_conn, src_path)?;
    let matrix_passphrase_present = if kind == DbStoreKind::MatrixSdk {
        inspect_matrix_passphrase(&staged_conn, src_path)?
    } else {
        None
    };

    // 5. Pre-create a unique empty `0600` temp file in `dst_parent` (via
    //    `O_CREAT | O_EXCL`) BEFORE `ATTACH`: SQLCipher 4.21 inherits
    //    `db->openFlags` without `CREATE` on `ATTACH`, and unique creation
    //    never collides with or overwrites another file.
    let dst_parent = dst_path.parent().ok_or_else(|| DbCopyError::Io {
        path: dst_path.to_path_buf(),
        source: io::Error::new(ErrorKind::InvalidInput, "destination path has no parent"),
    })?;
    ensure_private_dir(dst_parent)?;
    // Canonicalize the already-verified parent directory so macOS `/tmp` and
    // `/var/folders` symlinks never trip `SQLITE_OPEN_NOFOLLOW` on `dst_part`.
    let dst_parent_canon = std::fs::canonicalize(dst_parent).map_err(|source| DbCopyError::Io {
        path: dst_parent.to_path_buf(),
        source,
    })?;
    let dst_part = create_unique_empty_temp(&dst_parent_canon)?;
    let mut part_guard = CleanupOnDrop::new(dst_part.clone());

    // 6. Export via `ATTACH DATABASE ?1 AS keeper_dst KEY ?2`.
    let dst_part_str = dst_part.to_str().ok_or_else(|| DbCopyError::Io {
        path: dst_part.clone(),
        source: io::Error::new(
            ErrorKind::InvalidInput,
            "destination path is not valid UTF-8",
        ),
    })?;

    let export_result: Result<(), DbCopyError> =
        opener.with_attach_target(&dst_part, dst_key, || {
            match dst_key {
                DbKey::Cipher(db_key) => {
                    let raw = db_key.raw();
                    staged_conn
                        .execute(
                            "ATTACH DATABASE ?1 AS keeper_dst KEY ?2",
                            params![dst_part_str, raw.as_str()],
                        )
                        .map_err(|source| DbCopyError::Sqlite {
                            path: dst_part.clone(),
                            source,
                        })?;
                    staged_conn
                        .execute_batch(
                            "PRAGMA keeper_dst.cipher_compatibility = 4; PRAGMA keeper_dst.temp_store = MEMORY;",
                        )
                        .map_err(|source| DbCopyError::Sqlite {
                            path: dst_part.clone(),
                            source,
                        })?;
                }
                DbKey::Plain => {
                    staged_conn
                        .execute(
                            "ATTACH DATABASE ?1 AS keeper_dst KEY ''",
                            params![dst_part_str],
                        )
                        .map_err(|source| DbCopyError::Sqlite {
                            path: dst_part.clone(),
                            source,
                        })?;
                    staged_conn
                        .execute_batch("PRAGMA keeper_dst.temp_store = MEMORY;")
                        .map_err(|source| DbCopyError::Sqlite {
                            path: dst_part.clone(),
                            source,
                        })?;
                    if matches!(
                        page_size,
                        512 | 1024 | 2048 | 4096 | 8192 | 16384 | 32768 | 65536
                    ) {
                        let _ =
                            staged_conn.pragma_update(Some("keeper_dst"), "page_size", page_size);
                    }
                }
            }
            let _ = staged_conn.pragma_update(Some("keeper_dst"), "auto_vacuum", auto_vacuum);

            let body = if fts5_tables.is_empty() {
                staged_conn
                    .query_row("SELECT sqlcipher_export('keeper_dst')", [], |_| Ok(()))
                    .map_err(|source| DbCopyError::Sqlite {
                        path: dst_part.clone(),
                        source,
                    })
            } else {
                export_with_fts5(&staged_conn, &fts5_tables, &dst_part)
            };

            let detach = staged_conn
                .execute_batch("DETACH DATABASE keeper_dst;")
                .map_err(|source| DbCopyError::Sqlite {
                    path: dst_part.clone(),
                    source,
                });
            body?;
            detach
        });
    export_result?;

    // Close staged source cleanly so WAL/SHM sidecars on staging are removed
    // and `verify.rs` opens it strictly read-only.
    drop(staged_conn);

    // 7. Reopen destination copy under `dst_key`: stamp metadata, deterministically
    //    rebuild/check FTS5 (Q5 = A), restore WAL mode, and verify cleanly closed.
    {
        let dst_conn = opener
            .open(&dst_part, rw_flags, dst_key)
            .map_err(|source| DbCopyError::Sqlite {
                path: dst_part.clone(),
                source,
            })?;
        dst_conn
            .execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000;")
            .map_err(|source| DbCopyError::Sqlite {
                path: dst_part.clone(),
                source,
            })?;
        dst_conn
            .pragma_update(None, "user_version", user_version)
            .map_err(|source| DbCopyError::Sqlite {
                path: dst_part.clone(),
                source,
            })?;
        dst_conn
            .pragma_update(None, "application_id", application_id)
            .map_err(|source| DbCopyError::Sqlite {
                path: dst_part.clone(),
                source,
            })?;

        for fts in &fts5_tables {
            let quoted = quote_ident(&fts.name);
            if fts.external_content.is_some() {
                dst_conn
                    .execute(
                        &format!("INSERT INTO {quoted}({quoted}) VALUES('rebuild')"),
                        [],
                    )
                    .map_err(|source| DbCopyError::Sqlite {
                        path: dst_part.clone(),
                        source,
                    })?;
            }
            dst_conn
                .execute(
                    &format!("INSERT INTO {quoted}({quoted}, rank) VALUES('integrity-check', 1)"),
                    [],
                )
                .map_err(|source| DbCopyError::Sqlite {
                    path: dst_part.clone(),
                    source,
                })?;
        }

        if source_journal_mode == "wal" {
            let mode: String = dst_conn
                .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
                .map_err(|source| DbCopyError::Sqlite {
                    path: dst_part.clone(),
                    source,
                })?;
            if !mode.eq_ignore_ascii_case("wal") {
                return Err(DbCopyError::InvalidCopyHeader {
                    path: dst_part.clone(),
                    reason: format!("expected WAL journal_mode, got {mode}"),
                });
            }
            let (busy, log, checkpointed): (i64, i64, i64) = dst_conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|source| DbCopyError::Sqlite {
                    path: dst_part.clone(),
                    source,
                })?;
            if busy != 0 || (log > 0 && checkpointed != log) {
                return Err(DbCopyError::CheckpointIncomplete {
                    path: dst_part.clone(),
                    busy,
                    log,
                    checkpointed,
                });
            }
        }

        check_integrity(&dst_conn, &dst_part)?;
        check_foreign_keys(&dst_conn, &dst_part)?;
    }

    // 8. Confirm zero sidecars remain after clean close, narrow permissions,
    //    validate output header, sync temp file, and re-fingerprint source
    //    BEFORE publishing no-clobber to `dst_path`.
    assert_no_sidecars(&dst_part)?;
    restrict_file_mode(&dst_part)?;
    validate_destination_header(&dst_part, dst_key)?;
    sync_regular_file(&dst_part)?;
    let copy_sha256_hex = hash_regular_file(&dst_part)?;

    let post_fingerprint = fingerprint_source(src_path)?;
    if post_fingerprint != pre_fingerprint {
        return Err(DbCopyError::SourceMutatedDuringCopy {
            path: src_path.to_path_buf(),
        });
    }

    publish_no_clobber(&dst_part, dst_path)?;
    part_guard.disarm();
    sync_directory(dst_parent).map_err(|source| DbCopyError::Io {
        path: dst_parent.to_path_buf(),
        source,
    })?;
    assert_no_sidecars(dst_path)?;

    tracing::debug!(
        store = relative_path,
        ?kind,
        fts5_count = fts5_tables.len(),
        "database copied cleanly"
    );

    Ok(CopiedDatabase {
        relative_path: relative_path.to_owned(),
        kind,
        dst_path: dst_path.to_path_buf(),
        staged_src_path: staged_src,
        source_fingerprint: pre_fingerprint,
        copy_sha256_hex,
        source_journal_mode,
        user_version,
        application_id,
        fts5_tables,
        matrix_passphrase_present,
        _staging_dir: staging_dir,
    })
}

/// Reads an integer SQLite/SQLCipher pragma value, tolerating SQLCipher 4.21
/// returning `PRAGMA page_size` (`cipher_page_size`) as `TEXT` (e.g. `"4096"`).
pub(crate) fn read_pragma_i64(
    conn: &Connection,
    pragma: &str,
    path: &Path,
) -> Result<i64, DbCopyError> {
    conn.pragma_query_value(None, pragma, |r| match r.get_ref(0)? {
        rusqlite::types::ValueRef::Integer(i) => Ok(i),
        rusqlite::types::ValueRef::Text(bytes) => {
            let text = std::str::from_utf8(bytes).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            text.trim().parse::<i64>().map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        }
        other => Err(rusqlite::Error::InvalidColumnType(
            0,
            pragma.to_owned(),
            other.data_type(),
        )),
    })
    .map_err(|source| DbCopyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })
}

/// Canonicalizes `path`'s parent directory while keeping the leaf file name
/// untouched, so SQLite's `SQLITE_OPEN_NOFOLLOW` does not reject macOS `/tmp`
/// -> `/private/tmp` or `/var/folders` ancestor symlinks while still refusing
/// a symlink at the leaf file itself.
pub(crate) fn canonical_parent_join(path: &Path) -> io::Result<PathBuf> {
    let Some(file_name) = path.file_name() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "path has no file name",
        ));
    };
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    Ok(std::fs::canonicalize(parent)?.join(file_name))
}

fn db_family_paths(base: &Path) -> [PathBuf; 4] {
    [
        base.to_path_buf(),
        append_suffix(base, "-wal"),
        append_suffix(base, "-shm"),
        append_suffix(base, "-journal"),
    ]
}

fn canonical_path_for_compare(path: &Path) -> PathBuf {
    real(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Component-wise APFS/Unicode canonical caseless path comparison using
/// [`keeper_paths::names::same_entry_folded`] (handles ASCII case, NFD/NFC
/// equivalence, and full Unicode case-folding like `sync.db` vs `ſync.db`).
#[cfg(any(not(target_os = "linux"), test))]
fn same_path_folded(a: &Path, b: &Path) -> bool {
    let (mut one, mut other) = (a.components(), b.components());
    loop {
        match (one.next(), other.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y => {}
            (Some(x), Some(y)) => match (x.as_os_str().to_str(), y.as_os_str().to_str()) {
                (Some(xs), Some(ys)) if same_entry_folded(xs, ys) => {}
                _ => return false,
            },
            _ => return false,
        }
    }
}

pub(crate) fn paths_share_db_family(a: &Path, b: &Path) -> bool {
    let a_family = db_family_paths(a);
    let b_family = db_family_paths(b);
    let a_real: Vec<PathBuf> = a_family
        .iter()
        .map(|p| canonical_path_for_compare(p))
        .collect();
    let b_real: Vec<PathBuf> = b_family
        .iter()
        .map(|p| canonical_path_for_compare(p))
        .collect();
    for (ap, ar) in a_family.iter().zip(a_real.iter()) {
        for (bp, br) in b_family.iter().zip(b_real.iter()) {
            if ap == bp || ar == br {
                return true;
            }
            #[cfg(not(target_os = "linux"))]
            if same_path_folded(ap, bp) || same_path_folded(ar, br) {
                return true;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                if let (Ok(am), Ok(bm)) =
                    (std::fs::symlink_metadata(ap), std::fs::symlink_metadata(bp))
                {
                    if am.dev() == bm.dev() && am.ino() == bm.ino() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn reject_alias_or_existing_destination(
    src_path: &Path,
    dst_path: &Path,
) -> Result<(), DbCopyError> {
    let src_meta = std::fs::symlink_metadata(src_path).map_err(|source| DbCopyError::Io {
        path: src_path.to_path_buf(),
        source,
    })?;
    if !src_meta.file_type().is_file() {
        return Err(DbCopyError::NotRegularFile {
            path: src_path.to_path_buf(),
        });
    }
    if paths_share_db_family(src_path, dst_path) {
        return Err(DbCopyError::DestinationAliasesSource {
            src: src_path.to_path_buf(),
            dst: dst_path.to_path_buf(),
        });
    }
    match std::fs::symlink_metadata(dst_path) {
        Ok(_) => {
            return Err(DbCopyError::DestinationAlreadyExists {
                path: dst_path.to_path_buf(),
            });
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(source) => {
            return Err(DbCopyError::Io {
                path: dst_path.to_path_buf(),
                source,
            });
        }
    }
    assert_no_sidecars(dst_path)?;
    Ok(())
}

fn create_unique_empty_temp(dir: &Path) -> Result<PathBuf, DbCopyError> {
    let temp = tempfile::Builder::new()
        .prefix(".keeper-mig-")
        .suffix(".migrating")
        .tempfile_in(dir)
        .map_err(|source| DbCopyError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
    restrict_file_mode(temp.path())?;
    let (file, path) = temp.keep().map_err(|err| DbCopyError::Io {
        path: dir.to_path_buf(),
        source: err.error,
    })?;
    drop(file);
    Ok(path)
}

/// Publishes `temp_path` to `dst_path` without ever clobbering an existing file.
fn publish_no_clobber(temp_path: &Path, dst_path: &Path) -> Result<(), DbCopyError> {
    #[cfg(unix)]
    {
        match std::fs::hard_link(temp_path, dst_path) {
            Ok(()) => {
                std::fs::remove_file(temp_path).map_err(|source| DbCopyError::Io {
                    path: temp_path.to_path_buf(),
                    source,
                })?;
                Ok(())
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                Err(DbCopyError::DestinationAlreadyExists {
                    path: dst_path.to_path_buf(),
                })
            }
            Err(err) => {
                #[cfg(target_os = "linux")]
                {
                    use rustix::fs::{renameat_with, RenameFlags, CWD};
                    use rustix::io::Errno;
                    if matches!(
                        err.raw_os_error(),
                        Some(code)
                            if code == Errno::PERM.raw_os_error()
                                || code == Errno::OPNOTSUPP.raw_os_error()
                                || code == Errno::NOSYS.raw_os_error()
                                || code == Errno::XDEV.raw_os_error()
                    ) {
                        return match renameat_with(
                            CWD,
                            temp_path,
                            CWD,
                            dst_path,
                            RenameFlags::NOREPLACE,
                        ) {
                            Ok(()) => Ok(()),
                            Err(Errno::EXIST) => Err(DbCopyError::DestinationAlreadyExists {
                                path: dst_path.to_path_buf(),
                            }),
                            Err(rename_err) => Err(DbCopyError::Io {
                                path: dst_path.to_path_buf(),
                                source: rename_err.into(),
                            }),
                        };
                    }
                }
                Err(DbCopyError::Io {
                    path: dst_path.to_path_buf(),
                    source: err,
                })
            }
        }
    }
    #[cfg(not(unix))]
    {
        // Atomic no-clobber publication via `hard_link` + unlink (never
        // check-then-rename, which can race and clobber an existing target).
        match std::fs::hard_link(temp_path, dst_path) {
            Ok(()) => std::fs::remove_file(temp_path).map_err(|source| DbCopyError::Io {
                path: temp_path.to_path_buf(),
                source,
            }),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                Err(DbCopyError::DestinationAlreadyExists {
                    path: dst_path.to_path_buf(),
                })
            }
            Err(source) => Err(DbCopyError::Io {
                path: dst_path.to_path_buf(),
                source,
            }),
        }
    }
}

/// Discovers every virtual table in `conn`; refuses any non-FTS5 or contentless
/// FTS5 virtual table fail-closed.
pub(crate) fn discover_fts5_tables(
    conn: &Connection,
    path: &Path,
) -> Result<Vec<Fts5Table>, DbCopyError> {
    let mut stmt = conn
        .prepare(
            "SELECT name, sql FROM main.sqlite_master \
             WHERE type = 'table' AND sql IS NOT NULL AND upper(sql) LIKE 'CREATE VIRTUAL TABLE %' \
             ORDER BY name ASC",
        )
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut out = Vec::new();
    for row in rows {
        let (name, create_sql) = row.map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        let (external_content, has_docsize) =
            parse_fts5_options(&create_sql).map_err(|reason| {
                DbCopyError::UnsupportedVirtualTable {
                    path: path.to_path_buf(),
                    name: name.clone(),
                    reason,
                }
            })?;
        out.push(Fts5Table {
            name,
            create_sql,
            external_content,
            has_docsize,
        });
    }
    Ok(out)
}

/// Extracts the `(...)` argument list following `USING <whitespace> fts5` in a
/// `CREATE VIRTUAL TABLE` statement, tolerating arbitrary ASCII whitespace
/// (spaces, tabs, newlines) between `USING`, `fts5`, and `(`, and skipping
/// quoted identifiers so a table name containing `fts5` or `using` never
/// confuses the scan.
fn extract_fts5_arg_list(sql: &str) -> Result<&str, String> {
    let bytes = sql.as_bytes();
    let mut i = 0_usize;
    let mut saw_using = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Skip SQLite line comments (`-- ...`) and block comments (`/* ... */`).
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        // Skip quoted identifiers/literals (`'...'`, `"..."`, `` `...` ``).
        if matches!(b, b'\'' | b'"' | b'`') {
            let q = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == q {
                    i += 1;
                    if i < bytes.len() && bytes[i] == q {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            saw_using = false;
            continue;
        }
        // Skip bracket-quoted identifiers (`[...]`).
        if b == b'[' {
            i += 1;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            saw_using = false;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &sql[start..i];
            if saw_using {
                if !word.eq_ignore_ascii_case("fts5") {
                    return Err(
                        "only FTS5 virtual tables are supported during migration".to_owned()
                    );
                }
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= bytes.len() || bytes[i] != b'(' {
                    return Err("malformed fts5 argument list".to_owned());
                }
                let open = i;
                let close = sql
                    .rfind(')')
                    .ok_or_else(|| "unclosed fts5 argument list".to_owned())?;
                if close <= open {
                    return Err("unclosed fts5 argument list".to_owned());
                }
                return Ok(&sql[open + 1..close]);
            }
            saw_using = word.eq_ignore_ascii_case("using");
            continue;
        }
        saw_using = false;
        i += 1;
    }

    Err("only FTS5 virtual tables are supported during migration".to_owned())
}

/// Splits an FTS5 argument list on top-level commas, respecting `'...'`, `"..."`,
/// `` `...` ``, `[...]`, and nested parentheses (e.g. `prefix='2,3'`).
fn split_fts5_args(args: &str) -> Vec<&str> {
    let bytes = args.as_bytes();
    let mut out = Vec::new();
    let mut start = 0_usize;
    let mut i = 0_usize;
    let mut depth = 0_usize;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b'\'' | b'"' | b'`') {
            let q = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == q {
                    i += 1;
                    if i < bytes.len() && bytes[i] == q {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'[' {
            i += 1;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            continue;
        }
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth = depth.saturating_sub(1);
        } else if b == b',' && depth == 0 {
            out.push(&args[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    if start <= args.len() {
        out.push(&args[start..]);
    }
    out
}

/// Unquotes a single SQLite FTS5 option value (`[...]`, `'...'`, `"..."`,
/// `` `...` ``, or bare token), unescaping doubled inner quotes.
fn unquote_fts5_value(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'[' && bytes[bytes.len() - 1] == b']' {
        return trimmed[1..trimmed.len() - 1].to_owned();
    }
    if bytes.len() >= 2
        && matches!(bytes[0], b'\'' | b'"' | b'`')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        let q = char::from(bytes[0]);
        let inner = &trimmed[1..trimmed.len() - 1];
        let doubled = format!("{q}{q}");
        return inner.replace(&doubled, &q.to_string());
    }
    trimmed.to_owned()
}

/// Parses `content` and `columnsize` options in a
/// `CREATE VIRTUAL TABLE ... USING fts5(...)` definition matching SQLite /
/// SQLCipher 4.21's `fts5ConfigParseSpecial` (`sqlcipher.c:253516, 253821,
/// 253866`):
/// - Arbitrary whitespace between `USING`, `fts5`, and `(`.
/// - Prefix matching in SQLite's exact check order: any non-empty prefix of
///   `"content"` (`c`, `co`, `con`, ..., `content`) binds `content`; otherwise
///   any non-empty prefix of `"columnsize"` (`col`, ..., `columnsize`) binds
///   `columnsize` (`content_rowid` has length > 7 so it does not match
///   `"content"`).
/// - Values quoted with `[...]`, `'...'`, `"..."`, `` `...` ``, or bare.
///
/// Returns `Ok((external_content, has_docsize))` or `Err(...)` for non-FTS5,
/// contentless (`content=''`), or malformed FTS5 DDL.
fn parse_fts5_options(sql: &str) -> Result<(Option<String>, bool), String> {
    let args_orig = extract_fts5_arg_list(sql)?;
    let mut external_content = None;
    let mut has_docsize = true;
    for raw_arg in split_fts5_args(args_orig) {
        let arg = raw_arg.trim();
        let Some((lhs, rhs)) = arg.split_once('=') else {
            continue;
        };
        let key_lower = lhs.trim().to_ascii_lowercase();
        if key_lower.is_empty() {
            continue;
        }
        let unquoted = unquote_fts5_value(rhs);
        // SQLite `fts5ConfigParseSpecial` checks `content` prefix BEFORE `columnsize`.
        if "content".starts_with(&key_lower) {
            if unquoted.is_empty() {
                return Err("contentless FTS5 virtual tables cannot be exported".to_owned());
            }
            external_content = Some(unquoted);
        } else if "columnsize".starts_with(&key_lower) {
            match unquoted.as_str() {
                "0" => has_docsize = false,
                "1" => has_docsize = true,
                other => {
                    return Err(format!("unexpected FTS5 columnsize option `{other}`"));
                }
            }
        }
    }
    Ok((external_content, has_docsize))
}

/// Computes the exact lowercase set of genuine FTS5 shadow tables owned by
/// `fts_tables` from their parsed `CREATE VIRTUAL TABLE ... USING fts5(...)`
/// DDL, rather than trusting SQLCipher 4.21's `PRAGMA table_list` (which marks
/// any `<vtab>_content` table as `type='shadow'` by suffix alone even when the
/// virtual table uses external `content='...'`).
///
/// Per SQLite FTS5 rules:
/// - `<v>_data`, `<v>_idx`, `<v>_config` are always FTS5 shadow tables.
/// - `<v>_content` is an FTS5 shadow table ONLY when `content=...` is absent.
/// - `<v>_docsize` is an FTS5 shadow table ONLY when `columnsize=0` is absent.
pub(crate) fn fts5_shadow_table_names(fts_tables: &[Fts5Table]) -> BTreeSet<String> {
    let mut shadows = BTreeSet::new();
    for fts in fts_tables {
        let base = fts.name.to_ascii_lowercase();
        shadows.insert(format!("{base}_data"));
        shadows.insert(format!("{base}_idx"));
        shadows.insert(format!("{base}_config"));
        if fts.external_content.is_none() {
            shadows.insert(format!("{base}_content"));
        }
        if fts.has_docsize {
            shadows.insert(format!("{base}_docsize"));
        }
    }
    shadows
}

/// Rowid-preserving FTS5-aware export into an already-attached `keeper_dst`.
fn export_with_fts5(
    conn: &Connection,
    fts5_tables: &[Fts5Table],
    dst_path: &Path,
) -> Result<(), DbCopyError> {
    let shadows = fts5_shadow_table_names(fts5_tables);
    let vtab_names: BTreeSet<&str> = fts5_tables.iter().map(|t| t.name.as_str()).collect();
    let sq_err = |source| DbCopyError::Sqlite {
        path: dst_path.to_path_buf(),
        source,
    };

    let prev_fk: i64 = conn
        .pragma_query_value(None, "foreign_keys", |r| r.get(0))
        .map_err(sq_err)?;
    conn.pragma_update(None, "foreign_keys", "OFF")
        .map_err(sq_err)?;

    let result = (|| -> Result<(), DbCopyError> {
        conn.execute_batch("BEGIN IMMEDIATE").map_err(sq_err)?;

        // 1. Collect and create all real non-shadow, non-virtual tables.
        //    Escape `_` in `LIKE` and filter `starts_with("sqlite_")` in Rust
        //    so legal user tables like `sqliteX` are NEVER skipped.
        let mut real_tables: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT name, sql FROM main.sqlite_master \
                     WHERE type = 'table' AND sql IS NOT NULL \
                       AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
                     ORDER BY rowid ASC",
                )
                .map_err(sq_err)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(sq_err)?;
            for row in rows {
                let (name, sql) = row.map_err(sq_err)?;
                if name.starts_with("sqlite_")
                    || vtab_names.contains(name.as_str())
                    || shadows.contains(&name.to_ascii_lowercase())
                {
                    continue;
                }
                real_tables.push((name, sql));
            }
        }

        for (name, sql) in &real_tables {
            let qualified = qualify_ddl_for_schema(sql, "keeper_dst").map_err(|reason| {
                DbCopyError::UnsupportedVirtualTable {
                    path: dst_path.to_path_buf(),
                    name: name.clone(),
                    reason,
                }
            })?;
            conn.execute_batch(&qualified).map_err(sq_err)?;
        }

        // 2. Copy rows of every real table, preserving exact `_rowid_` whenever
        //    the table has an implicit rowid (critical for `events` -> `events_fts`).
        for (name, _) in &real_tables {
            copy_table_rows(conn, name, dst_path)?;
        }

        // 3. Copy `sqlite_sequence` when both sides have one (`AUTOINCREMENT`).
        let main_has_seq: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM main.sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence'",
                [],
                |r| r.get(0),
            )
            .map_err(sq_err)?;
        let dst_has_seq: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM keeper_dst.sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence'",
                [],
                |r| r.get(0),
            )
            .map_err(sq_err)?;
        if main_has_seq > 0 && dst_has_seq > 0 {
            conn.execute_batch(
                "DELETE FROM keeper_dst.sqlite_sequence; \
                 INSERT INTO keeper_dst.sqlite_sequence(name, seq) \
                 SELECT name, seq FROM main.sqlite_sequence;",
            )
            .map_err(sq_err)?;
        }

        // 4. Create non-shadow indexes and views.
        let mut indexes_and_views: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT name, tbl_name, sql FROM main.sqlite_master \
                     WHERE type IN ('index', 'view') AND sql IS NOT NULL \
                       AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
                     ORDER BY CASE type WHEN 'index' THEN 0 ELSE 1 END, rowid ASC",
                )
                .map_err(sq_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(sq_err)?;
            for row in rows {
                let (name, tbl_name, sql) = row.map_err(sq_err)?;
                if name.starts_with("sqlite_") || shadows.contains(&tbl_name.to_ascii_lowercase()) {
                    continue;
                }
                indexes_and_views.push((name, sql));
            }
        }
        for (name, sql) in &indexes_and_views {
            let qualified = qualify_ddl_for_schema(sql, "keeper_dst").map_err(|reason| {
                DbCopyError::UnsupportedVirtualTable {
                    path: dst_path.to_path_buf(),
                    name: name.clone(),
                    reason,
                }
            })?;
            conn.execute_batch(&qualified).map_err(sq_err)?;
        }

        // 5. Create and populate FTS5 virtual tables.
        for fts in fts5_tables {
            let qualified =
                qualify_ddl_for_schema(&fts.create_sql, "keeper_dst").map_err(|reason| {
                    DbCopyError::UnsupportedVirtualTable {
                        path: dst_path.to_path_buf(),
                        name: fts.name.clone(),
                        reason,
                    }
                })?;
            conn.execute_batch(&qualified).map_err(sq_err)?;

            let qname = quote_ident(&fts.name);
            if fts.external_content.is_some() {
                // External-content FTS5 (`events_fts`): deterministic rebuild
                // against the rowid-preserved content table (`Q5 = A`).
                conn.execute(
                    &format!("INSERT INTO \"keeper_dst\".{qname}({qname}) VALUES('rebuild')"),
                    [],
                )
                .map_err(sq_err)?;
            } else {
                // Content-owning FTS5 (`recordings_fts`): preserve exact rowid
                // so `recordings_fts_docs.doc_id == recordings_fts.rowid` stays
                // unbroken across deleted-recording gaps.
                let cols = table_column_names(conn, &fts.name, dst_path)?;
                let col_list = cols
                    .iter()
                    .map(|c| quote_ident(c))
                    .collect::<Vec<_>>()
                    .join(", ");
                conn.execute(
                    &format!(
                        "INSERT INTO \"keeper_dst\".{qname}(rowid, {col_list}) \
                         SELECT rowid, {col_list} FROM main.{qname} ORDER BY rowid ASC"
                    ),
                    [],
                )
                .map_err(sq_err)?;
            }
        }

        // 6. Create triggers last so they never fire during bulk population.
        let mut triggers: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT name, tbl_name, sql FROM main.sqlite_master \
                     WHERE type = 'trigger' AND sql IS NOT NULL \
                       AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
                     ORDER BY rowid ASC",
                )
                .map_err(sq_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(sq_err)?;
            for row in rows {
                let (name, tbl_name, sql) = row.map_err(sq_err)?;
                if name.starts_with("sqlite_") || shadows.contains(&tbl_name.to_ascii_lowercase()) {
                    continue;
                }
                triggers.push((name, sql));
            }
        }
        for (name, sql) in &triggers {
            let qualified = qualify_ddl_for_schema(sql, "keeper_dst").map_err(|reason| {
                DbCopyError::UnsupportedVirtualTable {
                    path: dst_path.to_path_buf(),
                    name: name.clone(),
                    reason,
                }
            })?;
            conn.execute_batch(&qualified).map_err(sq_err)?;
        }

        conn.execute_batch("COMMIT").map_err(sq_err)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    let _ = conn.pragma_update(None, "foreign_keys", prev_fk);
    result
}

#[derive(Debug, Clone)]
pub(crate) struct ColumnInfo {
    pub name: String,
    pub col_type: String,
    pub pk: i64,
}

pub(crate) fn table_columns(
    conn: &Connection,
    table: &str,
    path: &Path,
) -> Result<Vec<ColumnInfo>, DbCopyError> {
    let qtable = quote_ident(table);
    let mut stmt = conn
        .prepare(&format!("PRAGMA main.table_info({qtable})"))
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ColumnInfo {
                name: r.get(1)?,
                col_type: r.get(2)?,
                pk: r.get(5)?,
            })
        })
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?);
    }
    Ok(out)
}

fn table_column_names(
    conn: &Connection,
    table: &str,
    path: &Path,
) -> Result<Vec<String>, DbCopyError> {
    Ok(table_columns(conn, table, path)?
        .into_iter()
        .map(|c| c.name)
        .collect())
}

/// Authoritative SQLite probe for whether `table` has an accessible `_rowid_`
/// (`false` for `WITHOUT ROWID` tables or tables shadowing `_rowid_`).
pub(crate) fn table_has_implicit_rowid(conn: &Connection, table: &str) -> bool {
    let qtable = quote_ident(table);
    conn.prepare(&format!("SELECT _rowid_ FROM main.{qtable} LIMIT 0"))
        .is_ok()
}

/// Whether `columns` has a single `INTEGER PRIMARY KEY` column (which already
/// aliases `rowid`, so explicit column copy preserves `rowid` verbatim).
pub(crate) fn has_integer_primary_key(columns: &[ColumnInfo]) -> bool {
    let pks: Vec<&ColumnInfo> = columns.iter().filter(|c| c.pk > 0).collect();
    pks.len() == 1 && pks[0].col_type.eq_ignore_ascii_case("INTEGER")
}

fn copy_table_rows(conn: &Connection, table: &str, dst_path: &Path) -> Result<(), DbCopyError> {
    let cols = table_columns(conn, table, dst_path)?;
    if cols.is_empty() {
        return Ok(());
    }
    let qtable = quote_ident(table);
    let col_list = cols
        .iter()
        .map(|c| quote_ident(&c.name))
        .collect::<Vec<_>>()
        .join(", ");
    let shadows_rowid_name = cols.iter().any(|c| {
        c.name.eq_ignore_ascii_case("_rowid_")
            || c.name.eq_ignore_ascii_case("rowid")
            || c.name.eq_ignore_ascii_case("oid")
    });
    let preserve_rowid = !has_integer_primary_key(&cols)
        && !shadows_rowid_name
        && table_has_implicit_rowid(conn, table);
    let sql = if preserve_rowid {
        format!(
            "INSERT INTO \"keeper_dst\".{qtable}(_rowid_, {col_list}) \
             SELECT _rowid_, {col_list} FROM main.{qtable} ORDER BY _rowid_ ASC"
        )
    } else {
        format!(
            "INSERT INTO \"keeper_dst\".{qtable}({col_list}) \
             SELECT {col_list} FROM main.{qtable}"
        )
    };
    conn.execute(&sql, [])
        .map_err(|source| DbCopyError::Sqlite {
            path: dst_path.to_path_buf(),
            source,
        })?;
    Ok(())
}

/// Qualifies the object name in a `CREATE ...` DDL statement with `"<schema>".`
/// so SQLite executes it against the attached destination schema.
fn qualify_ddl_for_schema(sql: &str, schema: &str) -> Result<String, String> {
    let mut idx = skip_ws(sql, 0);
    idx = expect_keyword(sql, idx, "CREATE")?;

    // Optional UNIQUE / VIRTUAL
    if let Some(next) = try_keyword(sql, idx, "UNIQUE") {
        idx = next;
    } else if let Some(next) = try_keyword(sql, idx, "VIRTUAL") {
        idx = next;
    }

    // Object type keyword: TABLE | INDEX | VIEW | TRIGGER
    let mut matched_obj = false;
    for kw in ["TABLE", "INDEX", "VIEW", "TRIGGER"] {
        if let Some(next) = try_keyword(sql, idx, kw) {
            idx = next;
            matched_obj = true;
            break;
        }
    }
    if !matched_obj {
        return Err(format!("unrecognized DDL header: {sql}"));
    }

    // Optional `IF NOT EXISTS`
    if let Some(after_if) = try_keyword(sql, idx, "IF") {
        let after_not = expect_keyword(sql, after_if, "NOT")?;
        idx = expect_keyword(sql, after_not, "EXISTS")?;
    }

    let name_start = skip_ws(sql, idx);
    if name_start >= sql.len() {
        return Err(format!("missing object name in DDL: {sql}"));
    }
    let qschema = quote_ident(schema);
    Ok(format!(
        "{}{qschema}.{}",
        &sql[..name_start],
        &sql[name_start..]
    ))
}

fn skip_ws(s: &str, mut idx: usize) -> usize {
    let bytes = s.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

fn try_keyword(s: &str, idx: usize, kw: &str) -> Option<usize> {
    let start = skip_ws(s, idx);
    let end = start + kw.len();
    if end > s.len() {
        return None;
    }
    if !s[start..end].eq_ignore_ascii_case(kw) {
        return None;
    }
    if end < s.len() {
        let next = s.as_bytes()[end];
        if next.is_ascii_alphanumeric() || next == b'_' {
            return None;
        }
    }
    Some(end)
}

fn expect_keyword(s: &str, idx: usize, kw: &str) -> Result<usize, String> {
    try_keyword(s, idx, kw).ok_or_else(|| format!("expected keyword {kw} in DDL: {s}"))
}

pub(crate) fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

pub(crate) fn check_integrity(conn: &Connection, path: &Path) -> Result<(), DbCopyError> {
    let mut stmt =
        conn.prepare("PRAGMA integrity_check")
            .map_err(|source| DbCopyError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut messages = Vec::new();
    for row in rows {
        messages.push(row.map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?);
    }
    if messages.len() == 1 && messages[0].eq_ignore_ascii_case("ok") {
        Ok(())
    } else {
        Err(DbCopyError::CorruptSource {
            path: path.to_path_buf(),
            reason: messages.join("; "),
        })
    }
}

pub(crate) fn check_foreign_keys(conn: &Connection, path: &Path) -> Result<(), DbCopyError> {
    let mut stmt =
        conn.prepare("PRAGMA foreign_key_check")
            .map_err(|source| DbCopyError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
    let mut rows = stmt.query([]).map_err(|source| DbCopyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    if let Some(row) = rows.next().map_err(|source| DbCopyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })? {
        let table: String = row.get(0).unwrap_or_default();
        return Err(DbCopyError::CorruptSource {
            path: path.to_path_buf(),
            reason: format!("foreign_key_check failed on table `{table}`"),
        });
    }
    Ok(())
}

/// Checks whether a Matrix SDK SQLite store currently has a `kv('cipher')`
/// entry (indicating store-level passphrase encryption is enabled).
pub(crate) fn inspect_matrix_passphrase(
    conn: &Connection,
    path: &Path,
) -> Result<Option<bool>, DbCopyError> {
    let has_kv: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'kv'",
            [],
            |r| r.get(0),
        )
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    if has_kv == 0 {
        return Ok(None);
    }
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kv WHERE key = X'636970686572' OR key = 'cipher'",
            [],
            |r| r.get(0),
        )
        .map_err(|source| DbCopyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(Some(count > 0))
}

fn validate_source_header(path: &Path, size: u64, key: DbKey<'_>) -> Result<(), DbCopyError> {
    if size == 0 {
        return Err(DbCopyError::CorruptSource {
            path: path.to_path_buf(),
            reason: "0-byte database file".to_owned(),
        });
    }
    let head = read_head_16(path)?;
    match key {
        DbKey::Plain => {
            if size < MIN_PLAIN_DB_BYTES || head.as_slice() != SQLITE_PLAIN_HEADER {
                return Err(DbCopyError::UnexpectedHeader {
                    path: path.to_path_buf(),
                    reason: "expected plain SQLite header".to_owned(),
                });
            }
        }
        DbKey::Cipher(_) => {
            if size < MIN_CIPHER_DB_BYTES || head.as_slice() == SQLITE_PLAIN_HEADER {
                return Err(DbCopyError::UnexpectedHeader {
                    path: path.to_path_buf(),
                    reason: "expected SQLCipher ciphertext header, not plain SQLite".to_owned(),
                });
            }
        }
    }
    Ok(())
}

fn validate_destination_header(path: &Path, key: DbKey<'_>) -> Result<(), DbCopyError> {
    let meta = std::fs::symlink_metadata(path).map_err(|source| DbCopyError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(DbCopyError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }
    let head = read_head_16(path)?;
    match key {
        DbKey::Cipher(_) => {
            if meta.len() < MIN_CIPHER_DB_BYTES {
                return Err(DbCopyError::InvalidCopyHeader {
                    path: path.to_path_buf(),
                    reason: format!("encrypted copy too small ({} bytes)", meta.len()),
                });
            }
            if head.as_slice() == SQLITE_PLAIN_HEADER {
                return Err(DbCopyError::InvalidCopyHeader {
                    path: path.to_path_buf(),
                    reason: "encrypted copy unexpectedly begins with plain SQLite header"
                        .to_owned(),
                });
            }
        }
        DbKey::Plain => {
            if meta.len() < MIN_PLAIN_DB_BYTES {
                return Err(DbCopyError::InvalidCopyHeader {
                    path: path.to_path_buf(),
                    reason: format!("plain copy too small ({} bytes)", meta.len()),
                });
            }
            if head.as_slice() != SQLITE_PLAIN_HEADER {
                return Err(DbCopyError::InvalidCopyHeader {
                    path: path.to_path_buf(),
                    reason: "plain copy does not begin with SQLite format 3 header".to_owned(),
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn assert_no_sidecars(path: &Path) -> Result<(), DbCopyError> {
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let sidecar = append_suffix(path, suffix);
        if path_exists_nofollow(&sidecar)? {
            return Err(DbCopyError::UnexpectedSidecar {
                path: path.to_path_buf(),
                sidecar,
            });
        }
    }
    Ok(())
}

fn remove_if_exists_with_sidecars(path: &Path) -> Result<(), DbCopyError> {
    for candidate in [
        path.to_path_buf(),
        append_suffix(path, "-wal"),
        append_suffix(path, "-shm"),
        append_suffix(path, "-journal"),
    ] {
        match std::fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(source) => {
                return Err(DbCopyError::Io {
                    path: candidate,
                    source,
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

pub(crate) fn path_exists_nofollow(path: &Path) -> Result<bool, DbCopyError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(source) => Err(DbCopyError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(crate) fn fingerprint_source(src_path: &Path) -> Result<FileFingerprint, DbCopyError> {
    let meta = std::fs::symlink_metadata(src_path).map_err(|source| DbCopyError::Io {
        path: src_path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(DbCopyError::NotRegularFile {
            path: src_path.to_path_buf(),
        });
    }
    let mtime_ns = meta.modified().ok().and_then(|t| {
        t.duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX))
    });
    let sha256_hex = hash_regular_file(src_path)?;
    let wal_path = append_suffix(src_path, "-wal");
    let wal_sha256_hex = if path_exists_nofollow(&wal_path)? {
        Some(hash_regular_file(&wal_path)?)
    } else {
        None
    };
    let journal_path = append_suffix(src_path, "-journal");
    let journal_sha256_hex = if path_exists_nofollow(&journal_path)? {
        Some(hash_regular_file(&journal_path)?)
    } else {
        None
    };
    Ok(FileFingerprint {
        size: meta.len(),
        mtime_ns,
        sha256_hex,
        wal_sha256_hex,
        journal_sha256_hex,
    })
}

pub(crate) fn open_regular_readonly(path: &Path) -> Result<File, DbCopyError> {
    #[cfg(unix)]
    {
        use rustix::fs::{fstat, open, FileType, Mode, OFlags};
        let fd = open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| DbCopyError::Io {
            path: path.to_path_buf(),
            source: err.into(),
        })?;
        let st = fstat(&fd).map_err(|err| DbCopyError::Io {
            path: path.to_path_buf(),
            source: err.into(),
        })?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(DbCopyError::NotRegularFile {
                path: path.to_path_buf(),
            });
        }
        Ok(File::from(fd))
    }
    #[cfg(not(unix))]
    {
        let meta = std::fs::symlink_metadata(path).map_err(|source| DbCopyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if !meta.file_type().is_file() {
            return Err(DbCopyError::NotRegularFile {
                path: path.to_path_buf(),
            });
        }
        File::open(path).map_err(|source| DbCopyError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

pub(crate) fn read_head_16(path: &Path) -> Result<[u8; 16], DbCopyError> {
    let head = read_head_20(path)?;
    let mut out = [0_u8; 16];
    out.copy_from_slice(&head[..16]);
    Ok(out)
}

pub(crate) fn read_head_20(path: &Path) -> Result<[u8; 20], DbCopyError> {
    let mut file = open_regular_readonly(path)?;
    let mut buf = [0_u8; 20];
    let mut read_total = 0_usize;
    while read_total < buf.len() {
        let n = file
            .read(&mut buf[read_total..])
            .map_err(|source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    Ok(buf)
}

pub(crate) fn hash_regular_file(path: &Path) -> Result<String, DbCopyError> {
    let mut file = open_regular_readonly(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|source| DbCopyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub(crate) fn copy_regular_file(src: &Path, dst: &Path) -> Result<(), DbCopyError> {
    let mut reader = open_regular_readonly(src)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut writer = opts.open(dst).map_err(|source| DbCopyError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|source| DbCopyError::Io {
            path: src.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|source| DbCopyError::Io {
                path: dst.to_path_buf(),
                source,
            })?;
    }
    writer.flush().map_err(|source| DbCopyError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    Ok(())
}

fn sync_regular_file(path: &Path) -> Result<(), DbCopyError> {
    #[cfg(unix)]
    {
        open_regular_readonly(path)?
            .sync_all()
            .map_err(|source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            })
    }
    #[cfg(not(unix))]
    {
        // On Windows, `FlushFileBuffers` requires write access (`GENERIC_WRITE`);
        // open read+write without truncating or creating.
        let meta = std::fs::symlink_metadata(path).map_err(|source| DbCopyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if !meta.file_type().is_file() {
            return Err(DbCopyError::NotRegularFile {
                path: path.to_path_buf(),
            });
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .sync_all()
            .map_err(|source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            })
    }
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), DbCopyError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => return Ok(()),
        Ok(_) => {
            return Err(DbCopyError::Io {
                path: path.to_path_buf(),
                source: io::Error::new(ErrorKind::InvalidData, "path is not a real directory"),
            });
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(source) => {
            return Err(DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path).map_err(|source| DbCopyError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    Ok(())
}

pub(crate) fn restrict_dir_mode(path: &Path) -> Result<(), DbCopyError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(
            |source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            },
        )?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn restrict_file_mode(path: &Path) -> Result<(), DbCopyError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
            |source| DbCopyError::Io {
                path: path.to_path_buf(),
                source,
            },
        )?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

struct CleanupOnDrop {
    path: Option<PathBuf>,
}

impl CleanupOnDrop {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for CleanupOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = remove_if_exists_with_sidecars(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{fts5_shadow_table_names, parse_fts5_options, same_path_folded, Fts5Table};

    #[test]
    fn parses_fts5_whitespace_brackets_and_abbreviated_options() {
        let (content, docsize) =
            parse_fts5_options("CREATE VIRTUAL TABLE t1 USING\n  fts5(body, columnsize=[0])")
                .expect("multiline + bracket columnsize");
        assert_eq!(content, None);
        assert!(!docsize);

        let (content, docsize) = parse_fts5_options(
            "CREATE VIRTUAL TABLE my_fts5_tbl USING\tFTS5(body, prefix='2,3', col=[0], con=[ext_base], content_rowid='id')",
        )
        .expect("tab + abbreviated options");
        assert_eq!(content.as_deref(), Some("ext_base"));
        assert!(!docsize);

        let shadows = fts5_shadow_table_names(&[Fts5Table {
            name: "my_fts5_tbl".to_owned(),
            create_sql: String::new(),
            external_content: content,
            has_docsize: docsize,
        }]);
        assert!(shadows.contains("my_fts5_tbl_data"));
        assert!(shadows.contains("my_fts5_tbl_idx"));
        assert!(shadows.contains("my_fts5_tbl_config"));
        assert!(!shadows.contains("my_fts5_tbl_content"));
        assert!(!shadows.contains("my_fts5_tbl_docsize"));

        // Contentless (`con=''`) and non-FTS5 (`rtree`) must be refused.
        assert!(parse_fts5_options("CREATE VIRTUAL TABLE t USING fts5(body, con='')").is_err());
        assert!(parse_fts5_options("CREATE VIRTUAL TABLE t USING rtree(id, x0, x1)").is_err());
    }

    #[test]
    fn apfs_folded_path_matching_catches_unicode_long_s_and_nfd_aliases() {
        // U+017F LATIN SMALL LETTER LONG S folds to 's' on APFS (D145).
        assert!(same_path_folded(
            Path::new("/data/sync.db-wal"),
            Path::new("/data/\u{017f}ync.db-wal")
        ));
        assert!(same_path_folded(
            Path::new("/data/caf\u{00e9}.db"),
            Path::new("/data/cafe\u{0301}.db")
        ));
        assert!(!same_path_folded(
            Path::new("/data/sync.db"),
            Path::new("/data/other.db")
        ));
    }
}
