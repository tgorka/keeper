//! Deep post-copy database verifier (Story 3.2: `E03-REQ-06`, `E03-REQ-07`,
//! `E03-REQ-08`, `INV-1`, `INV-3`, `AD-23`, `Q5 = A`).
//!
//! Reads `staged_src` and `dst_path` in place through percent-encoded SQLite
//! URIs with `?immutable=1` (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_URI |
//! SQLITE_OPEN_NOFOLLOW`), so verification creates zero `-wal`/`-shm`/`-journal`
//! sidecars and zero unbudgeted disk clones in `/tmp` — even inside `0500`
//! read-only directories. When a database contains FTS5 virtual tables, only
//! that single destination file is cloned into the budgeted same-volume staging
//! directory to run `INSERT INTO "<fts>"("<fts>", rank) VALUES('integrity-check', 1)`.
//!
//! Verification covers six independent layers:
//! 1. Closedness (zero `-wal`/`-shm`/`-journal` sidecars beside BOTH
//!    `staged_src` and `dst_path` before and after verification), raw 20-byte
//!    header (including bytes 18–19 WAL/rollback mode on plain stores), minimum
//!    file size, and refusal of plain open without key (`Cipher`).
//! 2. Engine integrity (`PRAGMA integrity_check == ["ok"]`,
//!    `PRAGMA foreign_key_check == []`, `PRAGMA cipher_status`).
//! 3. Metadata parity (`user_version`, `application_id`, `auto_vacuum`,
//!    `page_size`, `journal_mode`).
//! 4. Schema parity (`sqlite_master` excluding `sqlite_*` — with escaped `_`
//!    so legal user tables like `sqliteX` are verified — and DDL-derived FTS5
//!    shadow tables, using token-aware SQL normalization that preserves literal
//!    whitespace verbatim).
//! 5. Deterministic type-tagged SHA-256 row digests + row counts for every real
//!    table (ordered by PK / `_rowid_`, handling `WITHOUT ROWID` and implicit
//!    `rowid` tables like `archive.db`'s `events`) plus explicit
//!    `sqlite_sequence` parity when present.
//! 6. Full FTS5 verification (`integrity-check` with `rank = 1` on the
//!    same-volume staging clone, shadow table `*_docsize` / `*_content` parity,
//!    virtual table `(rowid, <cols>)` parity, `events`/`recordings_fts_docs`
//!    join parity, and trigram `MATCH` parity) plus per-store semantic
//!    unsent-work identifier parity (`a2ui.db` `peer_id`, Matrix SDK
//!    `kv('cipher')`, outboxes, queues).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use keeper_vault::DatabaseKey;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest as _, Sha256};

use crate::db_copy::{
    assert_no_sidecars, canonical_parent_join, check_foreign_keys, check_integrity,
    copy_regular_file, discover_fts5_tables, fts5_shadow_table_names, has_integer_primary_key,
    paths_share_db_family, quote_ident, read_head_20, read_pragma_i64, restrict_dir_mode,
    table_columns, table_has_implicit_rowid, CopiedDatabase, DbCopyError, DbStoreKind, Fts5Table,
};
use crate::{DbKey, SqliteOpener, SQLITE_PLAIN_HEADER};

/// Per-table verification summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDigest {
    pub table: String,
    pub row_count: u64,
    pub sha256_hex: String,
}

/// Complete verification summary for one copied database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDatabase {
    pub kind: DbStoreKind,
    pub user_version: i64,
    pub application_id: i64,
    pub page_size: i64,
    pub journal_mode: String,
    pub table_digests: BTreeMap<String, TableDigest>,
    pub fts5_queries_checked: usize,
    /// Ordered, non-content unsent-work / critical state identifiers proven
    /// identical between source and copy.
    pub unsent_ids: BTreeMap<String, Vec<String>>,
    /// Compact SHA-256 over `unsent_ids` suitable for `JournalRecord` (zero
    /// message content or secrets).
    pub unsent_digest_hex: String,
}

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("source {src} aliases destination {dst}; refusing self-comparison")]
    SourceAliasesDestination { src: PathBuf, dst: PathBuf },
    #[error("copy {path} is not properly encrypted/plain: {reason}")]
    EncryptionCheckFailed { path: PathBuf, reason: String },
    #[error("copy {path} left unexpected SQLite sidecar {sidecar}")]
    UnexpectedSidecar { path: PathBuf, sidecar: PathBuf },
    #[error("integrity or foreign-key check failed on {path}: {reason}")]
    IntegrityFailed { path: PathBuf, reason: String },
    #[error("pragma `{pragma}` mismatch on {path}: source={source_val}, copy={copy_val}")]
    PragmaMismatch {
        path: PathBuf,
        pragma: &'static str,
        source_val: String,
        copy_val: String,
    },
    #[error("schema mismatch on {path}: {reason}")]
    SchemaMismatch { path: PathBuf, reason: String },
    #[error("table `{table}` mismatch on {path}: {reason}")]
    TableMismatch {
        path: PathBuf,
        table: String,
        reason: String,
    },
    #[error("FTS5 verification mismatch on `{table}` in {path}: {reason}")]
    Fts5Mismatch {
        path: PathBuf,
        table: String,
        reason: String,
    },
    #[error("unsent-work identifier mismatch on `{bucket}` in {path}: source={src_count}, copy={dst_count}")]
    UnsentMismatch {
        path: PathBuf,
        bucket: String,
        src_count: usize,
        dst_count: usize,
    },
    #[error("insufficient free space on {path} for verification scratch clone (need {needed} B, have {available} B)")]
    InsufficientScratchSpace {
        path: PathBuf,
        needed: u64,
        available: u64,
    },
    #[error("SQLite error on {path}: {source}")]
    Sqlite {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error("I/O error on {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
}

impl From<DbCopyError> for VerifyError {
    fn from(err: DbCopyError) -> Self {
        match err {
            DbCopyError::UnexpectedSidecar { path, sidecar } => {
                Self::UnexpectedSidecar { path, sidecar }
            }
            DbCopyError::CorruptSource { path, reason } => Self::IntegrityFailed { path, reason },
            DbCopyError::Sqlite { path, source } => Self::Sqlite { path, source },
            DbCopyError::Io { path, source } => Self::Io { path, source },
            other => Self::IntegrityFailed {
                path: PathBuf::new(),
                reason: other.to_string(),
            },
        }
    }
}

/// Convenience wrapper verifying a [`CopiedDatabase`] produced by
/// [`crate::db_copy::copy_database`].
pub fn verify_copied<O: SqliteOpener>(
    copied: &CopiedDatabase,
    src_key: DbKey<'_>,
    dst_key: DbKey<'_>,
    opener: &O,
) -> Result<VerifiedDatabase, VerifyError> {
    verify_database_inner(
        &copied.staged_src_path,
        src_key,
        &copied.dst_path,
        dst_key,
        copied.kind,
        Some(copied.staging_dir()),
        Some(copied.source_journal_mode.as_str()),
        opener,
    )
}

/// Proves that `dst_path` is a real non-empty SQLCipher database (never a
/// 0-byte or plain file), opens cleanly under `key` (for instance a
/// `DatabaseKey` derived from a `RecoveryKey` `R`), and passes
/// `PRAGMA integrity_check == ["ok"]` using SQLite URI `?immutable=1` with zero
/// disk clones and zero sidecars in `dst_path`'s directory.
pub fn verify_opens_with_key<O: SqliteOpener>(
    dst_path: &Path,
    key: &DatabaseKey,
    opener: &O,
) -> Result<(), VerifyError> {
    assert_no_sidecars(dst_path)?;
    validate_raw_file_header(dst_path, DbKey::Cipher(key))?;
    let canonical_dst = canonical_parent_join(dst_path).map_err(|source| VerifyError::Io {
        path: dst_path.to_path_buf(),
        source,
    })?;
    let uri_dst = sqlite_immutable_uri(&canonical_dst)?;
    verify_plain_open_refused(&uri_dst, dst_path, opener)?;
    {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = opener
            .open(&uri_dst, flags, DbKey::Cipher(key))
            .map_err(|source| VerifyError::Sqlite {
                path: dst_path.to_path_buf(),
                source,
            })?;
        conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000;")
            .map_err(|source| VerifyError::Sqlite {
                path: dst_path.to_path_buf(),
                source,
            })?;
        verify_cipher_status(&conn, dst_path, DbKey::Cipher(key))?;
        check_integrity(&conn, dst_path)?;
    }
    assert_no_sidecars(dst_path)?;
    Ok(())
}

/// Full six-layer verification comparing `staged_src` (`src_key`) against
/// `dst_path` (`dst_key`) using SQLite URI `?immutable=1` so no `-wal`/`-shm`
/// sidecar is ever created beside either path and no unbudgeted clone is
/// written to system `/tmp`.
pub fn verify_database<O: SqliteOpener>(
    staged_src: &Path,
    src_key: DbKey<'_>,
    dst_path: &Path,
    dst_key: DbKey<'_>,
    kind: DbStoreKind,
    opener: &O,
) -> Result<VerifiedDatabase, VerifyError> {
    verify_database_inner(
        staged_src, src_key, dst_path, dst_key, kind, None, None, opener,
    )
}

#[allow(clippy::too_many_arguments)]
fn verify_database_inner<O: SqliteOpener>(
    staged_src: &Path,
    src_key: DbKey<'_>,
    dst_path: &Path,
    dst_key: DbKey<'_>,
    kind: DbStoreKind,
    scratch_parent: Option<&Path>,
    expected_journal_mode: Option<&str>,
    opener: &O,
) -> Result<VerifiedDatabase, VerifyError> {
    // 1. Refuse self-comparison (`staged_src` aliasing `dst_path` or its sidecars),
    //    then check closedness and raw file headers on BOTH real paths.
    if paths_share_db_family(staged_src, dst_path) {
        return Err(VerifyError::SourceAliasesDestination {
            src: staged_src.to_path_buf(),
            dst: dst_path.to_path_buf(),
        });
    }
    assert_no_sidecars(staged_src)?;
    assert_no_sidecars(dst_path)?;
    let src_header_mode = validate_raw_file_header(staged_src, src_key)?;
    let dst_header_mode = validate_raw_file_header(dst_path, dst_key)?;

    // Canonicalize trusted parent directories so macOS `/tmp` -> `/private/tmp`
    // symlinks never trip `SQLITE_OPEN_NOFOLLOW`, then open read-only via
    // `?immutable=1` URI (zero disk clones, zero sidecars even in `0500` dirs).
    let canonical_src = canonical_parent_join(staged_src).map_err(|source| VerifyError::Io {
        path: staged_src.to_path_buf(),
        source,
    })?;
    let canonical_dst = canonical_parent_join(dst_path).map_err(|source| VerifyError::Io {
        path: dst_path.to_path_buf(),
        source,
    })?;
    let uri_src = sqlite_immutable_uri(&canonical_src)?;
    let uri_dst = sqlite_immutable_uri(&canonical_dst)?;

    if matches!(dst_key, DbKey::Cipher(_)) {
        verify_plain_open_refused(&uri_dst, dst_path, opener)?;
    }

    let ro_flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let (mut verified, src_fts) = {
        let src_conn =
            opener
                .open(&uri_src, ro_flags, src_key)
                .map_err(|source| VerifyError::Sqlite {
                    path: staged_src.to_path_buf(),
                    source,
                })?;
        let dst_conn =
            opener
                .open(&uri_dst, ro_flags, dst_key)
                .map_err(|source| VerifyError::Sqlite {
                    path: dst_path.to_path_buf(),
                    source,
                })?;

        src_conn
            .execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000;")
            .map_err(|source| VerifyError::Sqlite {
                path: staged_src.to_path_buf(),
                source,
            })?;
        dst_conn
            .execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000;")
            .map_err(|source| VerifyError::Sqlite {
                path: dst_path.to_path_buf(),
                source,
            })?;

        // 2. Cipher status, integrity, and foreign keys on both sides.
        verify_cipher_status(&dst_conn, dst_path, dst_key)?;
        check_integrity(&src_conn, staged_src)?;
        check_integrity(&dst_conn, dst_path)?;
        check_foreign_keys(&src_conn, staged_src)?;
        check_foreign_keys(&dst_conn, dst_path)?;

        // 3. Pragma metadata parity (including `page_size`). Real decrypted
        //    `journal_mode` for encrypted stores is verified via a sequential
        //    single-file scratch clone in step 8 below because `?immutable=1`
        //    always reports `delete` for WAL databases (`sqlcipher.c:64221`).
        let user_version = compare_i64_pragma(&src_conn, &dst_conn, dst_path, "user_version")?;
        let application_id = compare_i64_pragma(&src_conn, &dst_conn, dst_path, "application_id")?;
        let _auto_vacuum = compare_i64_pragma(&src_conn, &dst_conn, dst_path, "auto_vacuum")?;
        let page_size = compare_i64_pragma(&src_conn, &dst_conn, dst_path, "page_size")?;
        let immutable_jm = compare_str_pragma(&src_conn, &dst_conn, dst_path, "journal_mode")?;

        // 4. Schema parity (excluding `sqlite_*` with escaped `_` and exact
        //    DDL-derived FTS5 shadow tables so external-content FTS5 user
        //    tables like `ext_fts_content` are never misclassified as shadow).
        let src_fts = discover_fts5_tables(&src_conn, staged_src)?;
        let dst_fts = discover_fts5_tables(&dst_conn, dst_path)?;
        if src_fts != dst_fts {
            return Err(VerifyError::SchemaMismatch {
                path: dst_path.to_path_buf(),
                reason: "FTS5 virtual table list differs between source and copy".to_owned(),
            });
        }
        let src_shadows = fts5_shadow_table_names(&src_fts);
        let dst_shadows = fts5_shadow_table_names(&dst_fts);
        let src_schema = read_schema(&src_conn, staged_src, &src_shadows)?;
        let dst_schema = read_schema(&dst_conn, dst_path, &dst_shadows)?;
        if src_schema != dst_schema {
            return Err(VerifyError::SchemaMismatch {
                path: dst_path.to_path_buf(),
                reason: diff_schema(&src_schema, &dst_schema),
            });
        }

        // 5. Type-tagged deterministic row digests for every real table.
        //    Only tables referenced by an external-content FTS5 virtual table
        //    (like `archive.db`'s `events`) have semantic implicit `_rowid_`s
        //    preserved across copy; regular tables exported via
        //    `sqlcipher_export` renumber ephemeral `_rowid_`s (`OP_NewRowid`).
        let fts_content_tables: BTreeSet<String> = src_fts
            .iter()
            .filter_map(|t| t.external_content.as_ref().map(|c| c.to_ascii_lowercase()))
            .collect();
        let vtab_names: BTreeSet<&str> = src_fts.iter().map(|t| t.name.as_str()).collect();
        let real_tables: Vec<String> = src_schema
            .iter()
            .filter(|entry| {
                entry.obj_type == "table"
                    && !vtab_names.contains(entry.name.as_str())
                    && !src_shadows.contains(&entry.name.to_ascii_lowercase())
            })
            .map(|entry| entry.name.clone())
            .collect();

        let mut table_digests = BTreeMap::new();
        for table in &real_tables {
            let preserve_rowid = fts_content_tables.contains(&table.to_ascii_lowercase());
            let src_digest = compute_table_digest(&src_conn, table, staged_src, preserve_rowid)?;
            let dst_digest = compute_table_digest(&dst_conn, table, dst_path, preserve_rowid)?;
            if src_digest != dst_digest {
                return Err(VerifyError::TableMismatch {
                    path: dst_path.to_path_buf(),
                    table: table.clone(),
                    reason: format!(
                        "rows source={} copy={}, digest source={} copy={}",
                        src_digest.row_count,
                        dst_digest.row_count,
                        src_digest.sha256_hex,
                        dst_digest.sha256_hex
                    ),
                });
            }
            table_digests.insert(table.clone(), dst_digest);
        }

        // Explicitly compare `sqlite_sequence` when present on either side.
        verify_sqlite_sequence(&src_conn, &dst_conn, staged_src, dst_path)?;

        // 6. FTS5 full content, shadow-table, join, and trigram MATCH parity.
        let fts5_queries_checked = verify_fts5_tables(
            &src_conn,
            &dst_conn,
            &src_fts,
            &src_shadows,
            &dst_shadows,
            staged_src,
            dst_path,
        )?;

        // 7. Semantic unsent-work & critical state identifier parity.
        let src_unsent = extract_unsent_ids(&src_conn, kind, staged_src)?;
        let dst_unsent = extract_unsent_ids(&dst_conn, kind, dst_path)?;
        compare_unsent_maps(&src_unsent, &dst_unsent, dst_path)?;
        let unsent_digest_hex = hash_unsent_map(&dst_unsent);

        (
            VerifiedDatabase {
                kind,
                user_version,
                application_id,
                page_size,
                journal_mode: immutable_jm,
                table_digests,
                fts5_queries_checked,
                unsent_ids: dst_unsent,
                unsent_digest_hex,
            },
            src_fts,
        )
    };

    // 8. Independent `journal_mode` proof + FTS5 `integrity-check` (`rank = 1`)
    //    within a strict 1-file peak disk budget on the same-volume staging
    //    filesystem (NEVER 2 clones at once, NEVER unbudgeted system `/tmp`):
    //    - Plain stores: read WAL/rollback mode directly from raw header bytes
    //      18..20 (0 clones).
    //    - Encrypted stores (and/or FTS5 `dst`): clone at most ONE file at a
    //      time sequentially into a private `0700` dir on the verified staging
    //      volume, drop the first clone before creating the second, and check
    //      real decrypted `PRAGMA journal_mode` + FTS5 `rank = 1`.
    let needs_src_clone = matches!(src_key, DbKey::Cipher(_));
    let needs_dst_clone = matches!(dst_key, DbKey::Cipher(_)) || !src_fts.is_empty();
    let scratch_base = if needs_src_clone || needs_dst_clone {
        Some(choose_verify_scratch_parent(
            scratch_parent,
            &canonical_src,
            &canonical_dst,
        )?)
    } else {
        None
    };

    let src_real_jm = if let Some(mode) = src_header_mode {
        mode.to_owned()
    } else {
        let base = scratch_base.as_deref().ok_or_else(|| VerifyError::Io {
            path: staged_src.to_path_buf(),
            source: io::Error::other("missing scratch parent for encrypted source"),
        })?;
        inspect_via_single_scratch_clone(&canonical_src, staged_src, src_key, &[], base, opener)?
    };

    let dst_real_jm = if !needs_dst_clone {
        dst_header_mode.unwrap_or("delete").to_owned()
    } else {
        let base = scratch_base.as_deref().ok_or_else(|| VerifyError::Io {
            path: dst_path.to_path_buf(),
            source: io::Error::other("missing scratch parent for destination"),
        })?;
        inspect_via_single_scratch_clone(&canonical_dst, dst_path, dst_key, &src_fts, base, opener)?
    };

    verified.journal_mode = reconcile_real_journal_mode(
        &src_real_jm,
        &dst_real_jm,
        src_header_mode.is_some() || dst_header_mode.is_some(),
        expected_journal_mode,
        dst_path,
    )?;

    // 9. Post-close sidecar cleanliness check on BOTH untouched real paths.
    assert_no_sidecars(staged_src)?;
    assert_no_sidecars(dst_path)?;
    Ok(verified)
}

/// Clones ONE single database file into a private `0700` directory on the
/// budgeted `scratch_base` volume, opens it RW (so SQLCipher decrypts page 1
/// and reports real `PRAGMA journal_mode`, and FTS5 accepts `integrity-check`
/// with `rank = 1`), then closes the handle and deletes the clone BEFORE
/// returning — keeping peak scratch strictly `<= 1 × largest_database_bytes`.
fn inspect_via_single_scratch_clone<O: SqliteOpener>(
    canonical_file: &Path,
    logical_path: &Path,
    key: DbKey<'_>,
    fts_tables: &[Fts5Table],
    scratch_base: &Path,
    opener: &O,
) -> Result<String, VerifyError> {
    // Check live free space on the budgeted staging volume BEFORE cloning so
    // an unexpected concurrent consumer returns a clean `InsufficientScratchSpace`
    // error instead of failing mid-copy with raw `ENOSPC`.
    let file_len = std::fs::metadata(canonical_file)
        .map_err(|source| VerifyError::Io {
            path: canonical_file.to_path_buf(),
            source,
        })?
        .len();
    let needed = file_len.saturating_add(crate::space::VERIFY_SIDECAR_HEADROOM_BYTES);
    let available = fs4::available_space(scratch_base).map_err(|source| VerifyError::Io {
        path: scratch_base.to_path_buf(),
        source,
    })?;
    if available < needed {
        return Err(VerifyError::InsufficientScratchSpace {
            path: scratch_base.to_path_buf(),
            needed,
            available,
        });
    }

    let scratch_dir = tempfile::Builder::new()
        .prefix("verify-one-")
        .tempdir_in(scratch_base)
        .map_err(|source| VerifyError::Io {
            path: scratch_base.to_path_buf(),
            source,
        })?;
    restrict_dir_mode(scratch_dir.path())?;
    let clone_path = scratch_dir.path().join("db");
    copy_regular_file(canonical_file, &clone_path)?;

    let rw_flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let rw_conn =
        opener
            .open(&clone_path, rw_flags, key)
            .map_err(|source| VerifyError::Sqlite {
                path: logical_path.to_path_buf(),
                source,
            })?;
    rw_conn
        .execute_batch("PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000;")
        .map_err(|source| VerifyError::Sqlite {
            path: logical_path.to_path_buf(),
            source,
        })?;
    let rw_jm: String = rw_conn
        .pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
        .map_err(|source| VerifyError::Sqlite {
            path: logical_path.to_path_buf(),
            source,
        })?
        .to_ascii_lowercase();

    for fts in fts_tables {
        let quoted = quote_ident(&fts.name);
        rw_conn
            .execute(
                &format!("INSERT INTO {quoted}({quoted}, rank) VALUES('integrity-check', 1)"),
                [],
            )
            .map_err(|err| VerifyError::Fts5Mismatch {
                path: logical_path.to_path_buf(),
                table: fts.name.clone(),
                reason: format!("FTS5 integrity-check (rank=1) failed: {err}"),
            })?;
    }
    drop(rw_conn);
    scratch_dir.close().map_err(|source| VerifyError::Io {
        path: scratch_base.to_path_buf(),
        source,
    })?;
    Ok(rw_jm)
}

fn same_filesystem(a: &Path, b: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Ok(std::fs::metadata(a)?.dev() == std::fs::metadata(b)?.dev())
    }
    #[cfg(not(unix))]
    {
        Ok(a.components().next() == b.components().next())
    }
}

/// Selects a writable scratch parent strictly on the SAME filesystem (`dev`)
/// as the budgeted destination / staging volume — never silently falling back
/// to an unbudgeted mount or system `/tmp`.
fn choose_verify_scratch_parent(
    scratch_parent: Option<&Path>,
    canonical_src: &Path,
    canonical_dst: &Path,
) -> Result<PathBuf, VerifyError> {
    let dst_parent = canonical_dst.parent().ok_or_else(|| VerifyError::Io {
        path: canonical_dst.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"),
    })?;
    let dst_parent_canon = std::fs::canonicalize(dst_parent).map_err(|source| VerifyError::Io {
        path: dst_parent.to_path_buf(),
        source,
    })?;

    if let Some(parent) = scratch_parent {
        let canon = std::fs::canonicalize(parent).map_err(|source| VerifyError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
        let on_same_fs =
            same_filesystem(&canon, &dst_parent_canon).map_err(|source| VerifyError::Io {
                path: canon.clone(),
                source,
            })?;
        if !on_same_fs {
            return Err(VerifyError::Io {
                path: canon,
                source: io::Error::new(
                    io::ErrorKind::CrossesDevices,
                    "staging scratch directory does not lie on destination filesystem",
                ),
            });
        }
        return Ok(canon);
    }

    for candidate in [canonical_dst.parent(), canonical_src.parent()]
        .into_iter()
        .flatten()
    {
        let Ok(canon) = std::fs::canonicalize(candidate) else {
            continue;
        };
        if !same_filesystem(&canon, &dst_parent_canon).unwrap_or(false) {
            continue;
        }
        if let Ok(probe) = tempfile::Builder::new()
            .prefix("verify-probe-")
            .tempdir_in(&canon)
        {
            drop(probe);
            return Ok(canon);
        }
    }
    Err(VerifyError::Io {
        path: canonical_dst.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no writable same-volume staging parent available for verification scratch clone",
        ),
    })
}

/// Builds a percent-encoded SQLite `file:` URI with `?immutable=1` so SQLite
/// opens `canonical_path` read-only with zero locks, zero `-wal`/`-shm`
/// sidecars, and zero disk clones even inside `0500` read-only directories.
fn sqlite_immutable_uri(canonical_path: &Path) -> Result<PathBuf, VerifyError> {
    use std::fmt::Write as _;

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let bytes = canonical_path.as_os_str().as_bytes();
        let mut out = String::from("file://");
        if !bytes.starts_with(b"/") {
            out.push('/');
        }
        for &b in bytes {
            if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(b));
            } else {
                let _ = write!(out, "%{b:02X}");
            }
        }
        out.push_str("?immutable=1");
        Ok(PathBuf::from(out))
    }
    #[cfg(not(unix))]
    {
        let raw = canonical_path.to_str().ok_or_else(|| VerifyError::Io {
            path: canonical_path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "path is not valid UTF-8"),
        })?;
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        let slashed = stripped.replace('\\', "/");
        let mut out = String::from("file://");
        if !slashed.starts_with('/') {
            out.push('/');
        }
        for b in slashed.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(b));
            } else {
                let _ = write!(out, "%{b:02X}");
            }
        }
        out.push_str("?immutable=1");
        Ok(PathBuf::from(out))
    }
}

fn reconcile_real_journal_mode(
    src_jm: &str,
    dst_jm: &str,
    any_plain_header: bool,
    expected_journal_mode: Option<&str>,
    dst_path: &Path,
) -> Result<String, VerifyError> {
    let matches = if any_plain_header {
        // Plain header bytes 18..20 distinguish WAL (`2, 2`) vs rollback (`1, 1`).
        src_jm.eq_ignore_ascii_case("wal") == dst_jm.eq_ignore_ascii_case("wal")
    } else {
        src_jm.eq_ignore_ascii_case(dst_jm)
    };
    if !matches {
        return Err(VerifyError::PragmaMismatch {
            path: dst_path.to_path_buf(),
            pragma: "journal_mode",
            source_val: src_jm.to_ascii_lowercase(),
            copy_val: dst_jm.to_ascii_lowercase(),
        });
    }
    if let Some(expected) = expected_journal_mode {
        if expected.eq_ignore_ascii_case("wal") != dst_jm.eq_ignore_ascii_case("wal") {
            return Err(VerifyError::PragmaMismatch {
                path: dst_path.to_path_buf(),
                pragma: "journal_mode",
                source_val: expected.to_ascii_lowercase(),
                copy_val: dst_jm.to_ascii_lowercase(),
            });
        }
    }
    Ok(dst_jm.to_ascii_lowercase())
}

/// Validates minimum file size, regular-file type, and 20-byte header for
/// `path`. For `DbKey::Plain`, also returns the journal mode encoded in header
/// bytes 18–19 (`[2, 2]` -> `Some("wal")`, `[1, 1]` -> `Some("delete")`).
fn validate_raw_file_header(
    path: &Path,
    key: DbKey<'_>,
) -> Result<Option<&'static str>, VerifyError> {
    let meta = std::fs::symlink_metadata(path).map_err(|source| VerifyError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(VerifyError::EncryptionCheckFailed {
            path: path.to_path_buf(),
            reason: "database path is not a regular file".to_owned(),
        });
    }
    if meta.len() == 0 {
        return Err(VerifyError::EncryptionCheckFailed {
            path: path.to_path_buf(),
            reason: "0-byte database file cannot prove key or contents".to_owned(),
        });
    }
    let head = read_head_20(path)?;
    match key {
        DbKey::Cipher(_) => {
            if meta.len() < 4096 {
                return Err(VerifyError::EncryptionCheckFailed {
                    path: path.to_path_buf(),
                    reason: format!(
                        "encrypted database smaller than 4096 bytes ({})",
                        meta.len()
                    ),
                });
            }
            if &head[..16] == SQLITE_PLAIN_HEADER {
                return Err(VerifyError::EncryptionCheckFailed {
                    path: path.to_path_buf(),
                    reason: "encrypted copy begins with plain SQLite header".to_owned(),
                });
            }
            Ok(None)
        }
        DbKey::Plain => {
            if meta.len() < 512 {
                return Err(VerifyError::EncryptionCheckFailed {
                    path: path.to_path_buf(),
                    reason: format!("plain database smaller than 512 bytes ({})", meta.len()),
                });
            }
            if &head[..16] != SQLITE_PLAIN_HEADER {
                return Err(VerifyError::EncryptionCheckFailed {
                    path: path.to_path_buf(),
                    reason: "plain copy does not begin with SQLite format 3 header".to_owned(),
                });
            }
            let mode = match (head[18], head[19]) {
                (2, 2) => "wal",
                (1, 1) => "delete",
                (w, r) => {
                    return Err(VerifyError::EncryptionCheckFailed {
                        path: path.to_path_buf(),
                        reason: format!("unexpected SQLite header format version ({w}, {r})"),
                    });
                }
            };
            Ok(Some(mode))
        }
    }
}

fn verify_plain_open_refused<O: SqliteOpener>(
    uri_copy: &Path,
    logical_path: &Path,
    opener: &O,
) -> Result<(), VerifyError> {
    let ro_flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    if let Ok(plain_conn) = opener.open(uri_copy, ro_flags, DbKey::Plain) {
        let _ = plain_conn.pragma_update(None, "temp_store", "MEMORY");
        let read_res: rusqlite::Result<i64> =
            plain_conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0));
        if read_res.is_ok() {
            return Err(VerifyError::EncryptionCheckFailed {
                path: logical_path.to_path_buf(),
                reason: "encrypted copy was unexpectedly readable without a key".to_owned(),
            });
        }
    }
    Ok(())
}

fn verify_cipher_status(conn: &Connection, path: &Path, key: DbKey<'_>) -> Result<(), VerifyError> {
    let status: Option<String> = conn
        .query_row("PRAGMA cipher_status", [], |r| match r.get_ref(0)? {
            ValueRef::Integer(i) => Ok(Some(i.to_string())),
            ValueRef::Text(bytes) => Ok(Some(String::from_utf8_lossy(bytes).into_owned())),
            _ => Ok(None),
        })
        .ok()
        .flatten();
    if let Some(status) = status {
        let expected = match key {
            DbKey::Cipher(_) => "1",
            DbKey::Plain => "0",
        };
        if status.trim() != expected {
            return Err(VerifyError::EncryptionCheckFailed {
                path: path.to_path_buf(),
                reason: format!("PRAGMA cipher_status returned `{status}`, expected `{expected}`"),
            });
        }
    }
    Ok(())
}

fn compare_i64_pragma(
    src: &Connection,
    dst: &Connection,
    dst_path: &Path,
    pragma: &'static str,
) -> Result<i64, VerifyError> {
    let s = read_pragma_i64(src, pragma, dst_path)?;
    let d = read_pragma_i64(dst, pragma, dst_path)?;
    if s != d {
        return Err(VerifyError::PragmaMismatch {
            path: dst_path.to_path_buf(),
            pragma,
            source_val: s.to_string(),
            copy_val: d.to_string(),
        });
    }
    Ok(d)
}

fn compare_str_pragma(
    src: &Connection,
    dst: &Connection,
    dst_path: &Path,
    pragma: &'static str,
) -> Result<String, VerifyError> {
    let s: String = src
        .pragma_query_value(None, pragma, |r| r.get(0))
        .map_err(|source| VerifyError::Sqlite {
            path: dst_path.to_path_buf(),
            source,
        })?;
    let d: String = dst
        .pragma_query_value(None, pragma, |r| r.get(0))
        .map_err(|source| VerifyError::Sqlite {
            path: dst_path.to_path_buf(),
            source,
        })?;
    if !s.eq_ignore_ascii_case(&d) {
        return Err(VerifyError::PragmaMismatch {
            path: dst_path.to_path_buf(),
            pragma,
            source_val: s,
            copy_val: d,
        });
    }
    Ok(d.to_ascii_lowercase())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SchemaEntry {
    obj_type: String,
    name: String,
    tbl_name: String,
    sql: String,
}

fn read_schema(
    conn: &Connection,
    path: &Path,
    shadows: &BTreeSet<String>,
) -> Result<Vec<SchemaEntry>, VerifyError> {
    // Escape `_` in `LIKE` and also filter `starts_with("sqlite_")` in Rust so
    // legal user tables like `sqliteX` are included and verified.
    let mut stmt = conn
        .prepare(
            "SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master \
             WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             ORDER BY type ASC, name ASC",
        )
        .map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let rows = stmt
        .query_map([], |r| {
            Ok(SchemaEntry {
                obj_type: r.get(0)?,
                name: r.get(1)?,
                tbl_name: r.get(2)?,
                sql: normalize_sql_preserving_literals(&r.get::<_, String>(3)?),
            })
        })
        .map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut entries = Vec::new();
    for row in rows {
        let entry = row.map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        if entry.name.starts_with("sqlite_")
            || shadows.contains(&entry.name.to_ascii_lowercase())
            || shadows.contains(&entry.tbl_name.to_ascii_lowercase())
        {
            continue;
        }
        entries.push(entry);
    }
    entries.sort();
    Ok(entries)
}

/// Token-aware SQL whitespace normalizer: collapses runs of ASCII whitespace
/// outside quotes while preserving `'...'`, `"..."`, `` `...` ``, and `[...]`
/// literals/identifiers byte-for-byte verbatim.
fn normalize_sql_preserving_literals(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0_usize;
    let mut pending_space = false;

    while i < bytes.len() {
        let b = bytes[i];
        // Quoted SQLite string literal or identifier: copy verbatim!
        if matches!(b, b'\'' | b'"' | b'`') {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == quote {
                    i += 1;
                    // Doubled quote inside SQLite literal/identifier is an escape.
                    if i < bytes.len() && bytes[i] == quote {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // Bracketed SQLite identifier `[...]`: copy verbatim!
        if b == b'[' {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // SQLite `--` line comment: preserve comment body up to newline.
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&sql[start..i]);
            if i < bytes.len() {
                out.push('\n');
                i += 1;
            }
            continue;
        }
        if b.is_ascii_whitespace() {
            pending_space = true;
            i += 1;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        let ch = sql[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn diff_schema(src: &[SchemaEntry], dst: &[SchemaEntry]) -> String {
    let src_names: BTreeSet<&str> = src.iter().map(|e| e.name.as_str()).collect();
    let dst_names: BTreeSet<&str> = dst.iter().map(|e| e.name.as_str()).collect();
    let missing: Vec<&str> = src_names.difference(&dst_names).copied().collect();
    let extra: Vec<&str> = dst_names.difference(&src_names).copied().collect();
    if !missing.is_empty() || !extra.is_empty() {
        return format!("missing objects {missing:?}, extra objects {extra:?}");
    }
    for (a, b) in src.iter().zip(dst.iter()) {
        if a != b {
            return format!("definition differs for {} `{}`", a.obj_type, a.name);
        }
    }
    "schema differs".to_owned()
}

fn verify_sqlite_sequence(
    src: &Connection,
    dst: &Connection,
    src_path: &Path,
    dst_path: &Path,
) -> Result<(), VerifyError> {
    let src_has = table_exists(src, "sqlite_sequence", src_path)?;
    let dst_has = table_exists(dst, "sqlite_sequence", dst_path)?;
    if !src_has && !dst_has {
        return Ok(());
    }
    if src_has != dst_has {
        return Err(VerifyError::TableMismatch {
            path: dst_path.to_path_buf(),
            table: "sqlite_sequence".to_owned(),
            reason: format!("sqlite_sequence presence differs (source={src_has}, copy={dst_has})"),
        });
    }
    let sql = "SELECT name, seq FROM sqlite_sequence ORDER BY name ASC";
    let src_hash = hash_query_results(src, sql, src_path)?;
    let dst_hash = hash_query_results(dst, sql, dst_path)?;
    if src_hash != dst_hash {
        return Err(VerifyError::TableMismatch {
            path: dst_path.to_path_buf(),
            table: "sqlite_sequence".to_owned(),
            reason: format!("sqlite_sequence rows differ (source={src_hash:?}, copy={dst_hash:?})"),
        });
    }
    Ok(())
}

fn compute_table_digest(
    conn: &Connection,
    table: &str,
    path: &Path,
    preserve_implicit_rowid: bool,
) -> Result<TableDigest, VerifyError> {
    let cols = table_columns(conn, table, path)?;
    let qtable = quote_ident(table);

    let mut pk_cols: Vec<(i64, String)> = cols
        .iter()
        .filter(|c| c.pk > 0)
        .map(|c| (c.pk, c.name.clone()))
        .collect();
    pk_cols.sort_by_key(|(ord, _)| *ord);

    let shadows_rowid_name = cols.iter().any(|c| {
        c.name.eq_ignore_ascii_case("_rowid_")
            || c.name.eq_ignore_ascii_case("rowid")
            || c.name.eq_ignore_ascii_case("oid")
    });
    // Include implicit `_rowid_` ONLY when the table's rowid is semantically
    // bound to an external-content FTS5 virtual table (and preserved by
    // `export_with_fts5`). Regular tables exported via `sqlcipher_export`
    // renumber ephemeral `_rowid_`s (`OP_NewRowid`), so hashing `_rowid_` on
    // non-FTS5 tables with deleted-row gaps would reject a valid copy.
    let include_rowid = preserve_implicit_rowid
        && !has_integer_primary_key(&cols)
        && !shadows_rowid_name
        && table_has_implicit_rowid(conn, table);

    let mut select_cols = Vec::with_capacity(cols.len() + usize::from(include_rowid));
    if include_rowid {
        select_cols.push("_rowid_".to_owned());
    }
    for c in &cols {
        select_cols.push(quote_ident(&c.name));
    }
    let select_list = select_cols.join(", ");

    // Case 1: Table has an explicit PK or semantic FTS5 `_rowid_` -> stream in
    // deterministic PK / `_rowid_` order.
    if !pk_cols.is_empty() || include_rowid {
        let order_list = if !pk_cols.is_empty() {
            pk_cols
                .iter()
                .map(|(_, name)| format!("{} ASC", quote_ident(name)))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            "_rowid_ ASC".to_owned()
        };

        let sql = format!("SELECT {select_list} FROM {qtable} ORDER BY {order_list}");
        let mut stmt = conn.prepare(&sql).map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        let col_count = stmt.column_count();
        let mut rows = stmt.query([]).map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;

        let mut hasher = Sha256::new();
        let mut row_count = 0_u64;
        while let Some(row) = rows.next().map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })? {
            row_count += 1;
            hasher.update(b"R");
            for i in 0..col_count {
                let val = row.get_ref(i).map_err(|source| VerifyError::Sqlite {
                    path: path.to_path_buf(),
                    source,
                })?;
                hash_value_ref(&mut hasher, val);
            }
        }

        return Ok(TableDigest {
            table: table.to_owned(),
            row_count,
            sha256_hex: hex::encode(hasher.finalize()),
        });
    }

    // Case 2: Regular table without an explicit PK and not bound to an FTS5
    // external-content rowid -> hash the deterministically sorted multiset of
    // type-tagged per-row digests (immune to `OP_NewRowid` renumbering and free
    // of SQLite temp-sorter pressure while catching any cell, type, or
    // duplicate-count difference).
    let sql = format!("SELECT {select_list} FROM {qtable}");
    let mut stmt = conn.prepare(&sql).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let col_count = stmt.column_count();
    let mut rows = stmt.query([]).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;

    let mut row_digests: Vec<[u8; 32]> = Vec::new();
    while let Some(row) = rows.next().map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })? {
        let mut row_hasher = Sha256::new();
        row_hasher.update(b"R");
        for i in 0..col_count {
            let val = row.get_ref(i).map_err(|source| VerifyError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
            hash_value_ref(&mut row_hasher, val);
        }
        let digest: [u8; 32] = row_hasher.finalize().into();
        row_digests.push(digest);
    }
    row_digests.sort_unstable();

    let mut hasher = Sha256::new();
    for digest in &row_digests {
        hasher.update(digest);
    }

    Ok(TableDigest {
        table: table.to_owned(),
        row_count: row_digests.len() as u64,
        sha256_hex: hex::encode(hasher.finalize()),
    })
}

fn hash_value_ref(hasher: &mut Sha256, val: ValueRef<'_>) {
    match val {
        ValueRef::Null => {
            hasher.update([0x00]);
        }
        ValueRef::Integer(i) => {
            hasher.update([0x01]);
            hasher.update(i.to_be_bytes());
        }
        ValueRef::Real(f) => {
            hasher.update([0x02]);
            hasher.update(f.to_bits().to_be_bytes());
        }
        ValueRef::Text(bytes) => {
            hasher.update([0x03]);
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
        ValueRef::Blob(bytes) => {
            hasher.update([0x04]);
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
    }
}

fn verify_fts5_tables(
    src: &Connection,
    dst: &Connection,
    fts_tables: &[Fts5Table],
    src_shadows: &BTreeSet<String>,
    dst_shadows: &BTreeSet<String>,
    src_path: &Path,
    dst_path: &Path,
) -> Result<usize, VerifyError> {
    let mut queries_checked = 0_usize;

    for fts in fts_tables {
        // 1. Exact `(rowid, <cols>)` digest parity on the FTS5 virtual table.
        let cols = table_columns(src, &fts.name, src_path)?;
        let qname = quote_ident(&fts.name);
        let col_list = cols
            .iter()
            .map(|c| quote_ident(&c.name))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!("SELECT rowid, {col_list} FROM {qname} ORDER BY rowid ASC");
        let src_hash = hash_query_results(src, &sql, src_path)?;
        let dst_hash = hash_query_results(dst, &sql, dst_path)?;
        if src_hash != dst_hash {
            return Err(VerifyError::Fts5Mismatch {
                path: dst_path.to_path_buf(),
                table: fts.name.clone(),
                reason: format!("FTS5 rows/rowids differ: source={src_hash:?}, copy={dst_hash:?}"),
            });
        }

        // 2. Semantic FTS5 shadow-table parity across ALL indexed documents:
        //    - Only inspect genuine SQLite `shadow` tables (never a user table
        //      that happens to share an `_content` or `_docsize` suffix).
        //    - For external-content FTS5 (`events_fts`), incremental ingestion in
        //      `archive.db` skips empty bodies (`body.is_empty()`), whereas FTS5
        //      `'rebuild'` records 0-token rows (all-zero `sz` varints) for empty
        //      bodies. Skipping all-zero `sz` blobs proves exact `(rowid, sz)`
        //      parity across every searchable document for both single-column and
        //      multi-column external-content FTS5 tables.
        //    - For content-owning FTS5 (`recordings_fts`), both `*_docsize` and
        //      `*_content` match verbatim across every row.
        let docsize_tbl = format!("{}_docsize", fts.name);
        let docsize_key = docsize_tbl.to_ascii_lowercase();
        if src_shadows.contains(&docsize_key) || dst_shadows.contains(&docsize_key) {
            let (s_doc, d_doc) = if fts.external_content.is_some() {
                (
                    hash_nonempty_docsize(src, &docsize_tbl, src_path)?,
                    hash_nonempty_docsize(dst, &docsize_tbl, dst_path)?,
                )
            } else {
                let qdoc = quote_ident(&docsize_tbl);
                let doc_sql = format!("SELECT id, sz FROM {qdoc} ORDER BY id ASC");
                (
                    hash_query_results(src, &doc_sql, src_path)?,
                    hash_query_results(dst, &doc_sql, dst_path)?,
                )
            };
            if s_doc != d_doc {
                return Err(VerifyError::Fts5Mismatch {
                    path: dst_path.to_path_buf(),
                    table: fts.name.clone(),
                    reason: format!(
                        "FTS5 docsize shadow table differs: source={s_doc:?}, copy={d_doc:?}"
                    ),
                });
            }
        }
        if fts.external_content.is_none() {
            let content_tbl = format!("{}_content", fts.name);
            let content_key = content_tbl.to_ascii_lowercase();
            if src_shadows.contains(&content_key) || dst_shadows.contains(&content_key) {
                let s_cnt = compute_table_digest(src, &content_tbl, src_path, false)?;
                let d_cnt = compute_table_digest(dst, &content_tbl, dst_path, false)?;
                if s_cnt != d_cnt {
                    return Err(VerifyError::Fts5Mismatch {
                        path: dst_path.to_path_buf(),
                        table: fts.name.clone(),
                        reason: format!(
                            "FTS5 content shadow table differs: source={s_cnt:?}, copy={d_cnt:?}"
                        ),
                    });
                }
            }
        }

        // 3. Archive-specific join & trigram MATCH parity.
        if fts.name == "events_fts" && table_exists(src, "events", src_path)? {
            let join_sql = "SELECT e.rowid, e.account_id, e.event_id \
                            FROM events e JOIN events_fts f ON f.rowid = e.rowid \
                            ORDER BY e.rowid ASC";
            if hash_query_results(src, join_sql, src_path)?
                != hash_query_results(dst, join_sql, dst_path)?
            {
                return Err(VerifyError::Fts5Mismatch {
                    path: dst_path.to_path_buf(),
                    table: fts.name.clone(),
                    reason: "events <-> events_fts rowid join differs".to_owned(),
                });
            }
            let tokens = sample_trigram_tokens(
                src,
                "SELECT body FROM events WHERE length(body) >= 3 ORDER BY rowid ASC LIMIT 16",
                src_path,
            )?;
            for tok in &tokens {
                let quoted = format!("\"{}\"", tok.replace('"', "\"\""));
                let match_sql = "SELECT e.account_id, e.event_id \
                                 FROM events e JOIN events_fts f ON f.rowid = e.rowid \
                                 WHERE events_fts MATCH ?1 \
                                 ORDER BY e.account_id ASC, e.event_id ASC";
                let s_hits = query_string_pairs(src, match_sql, &quoted, src_path)?;
                let d_hits = query_string_pairs(dst, match_sql, &quoted, dst_path)?;
                if s_hits != d_hits {
                    return Err(VerifyError::Fts5Mismatch {
                        path: dst_path.to_path_buf(),
                        table: fts.name.clone(),
                        reason: format!(
                            "trigram MATCH hit count mismatch (source={}, copy={})",
                            s_hits.len(),
                            d_hits.len()
                        ),
                    });
                }
                queries_checked += 1;
            }
        } else if fts.name == "recordings_fts"
            && table_exists(src, "recordings_fts_docs", src_path)?
        {
            // Verify strict bijection `recordings_fts_docs.doc_id == recordings_fts.rowid`.
            let docs_count: i64 = dst
                .query_row("SELECT COUNT(*) FROM recordings_fts_docs", [], |r| r.get(0))
                .map_err(|source| VerifyError::Sqlite {
                    path: dst_path.to_path_buf(),
                    source,
                })?;
            let join_count: i64 = dst
                .query_row(
                    "SELECT COUNT(*) FROM recordings_fts_docs d JOIN recordings_fts f ON f.rowid = d.doc_id",
                    [],
                    |r| r.get(0),
                )
                .map_err(|source| VerifyError::Sqlite {
                    path: dst_path.to_path_buf(),
                    source,
                })?;
            if docs_count != join_count {
                return Err(VerifyError::Fts5Mismatch {
                    path: dst_path.to_path_buf(),
                    table: fts.name.clone(),
                    reason: format!(
                        "recordings_fts_docs doc_id/rowid binding broken (docs={docs_count}, joined={join_count})"
                    ),
                });
            }
            let join_sql = "SELECT d.doc_id, d.session_id, f.text \
                            FROM recordings_fts_docs d JOIN recordings_fts f ON f.rowid = d.doc_id \
                            ORDER BY d.doc_id ASC";
            if hash_query_results(src, join_sql, src_path)?
                != hash_query_results(dst, join_sql, dst_path)?
            {
                return Err(VerifyError::Fts5Mismatch {
                    path: dst_path.to_path_buf(),
                    table: fts.name.clone(),
                    reason: "recordings_fts_docs <-> recordings_fts join differs".to_owned(),
                });
            }
            let tokens = sample_trigram_tokens(
                src,
                "SELECT text FROM recordings_fts WHERE length(text) >= 3 ORDER BY rowid ASC LIMIT 16",
                src_path,
            )?;
            for tok in &tokens {
                let quoted = format!("\"{}\"", tok.replace('"', "\"\""));
                let match_sql = "SELECT d.session_id, CAST(d.doc_id AS TEXT) \
                                 FROM recordings_fts_docs d JOIN recordings_fts f ON f.rowid = d.doc_id \
                                 WHERE recordings_fts MATCH ?1 \
                                 ORDER BY d.doc_id ASC";
                let s_hits = query_string_pairs(src, match_sql, &quoted, src_path)?;
                let d_hits = query_string_pairs(dst, match_sql, &quoted, dst_path)?;
                if s_hits != d_hits {
                    return Err(VerifyError::Fts5Mismatch {
                        path: dst_path.to_path_buf(),
                        table: fts.name.clone(),
                        reason: format!(
                            "recordings_fts trigram MATCH mismatch (source={}, copy={})",
                            s_hits.len(),
                            d_hits.len()
                        ),
                    });
                }
                queries_checked += 1;
            }
        }
    }

    Ok(queries_checked)
}

/// Hashes `(id, sz)` rows from an external-content FTS5 `*_docsize` shadow
/// table, skipping rows whose `sz` varint blob is all zero bytes (0 indexed
/// tokens across all columns, e.g. empty-body events skipped by incremental
/// indexing but emitted with 0 tokens by FTS5 `'rebuild'`).
fn hash_nonempty_docsize(
    conn: &Connection,
    docsize_tbl: &str,
    path: &Path,
) -> Result<(u64, String), VerifyError> {
    let qdoc = quote_ident(docsize_tbl);
    let sql = format!("SELECT id, sz FROM {qdoc} ORDER BY id ASC");
    let mut stmt = conn.prepare(&sql).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let mut rows = stmt.query([]).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut count = 0_u64;
    while let Some(row) = rows.next().map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })? {
        let id = row.get_ref(0).map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        let sz = row.get_ref(1).map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        if let ValueRef::Blob(bytes) = sz {
            if bytes.iter().all(|&b| b == 0) {
                continue;
            }
        }
        count += 1;
        hasher.update(b"R");
        hash_value_ref(&mut hasher, id);
        hash_value_ref(&mut hasher, sz);
    }
    Ok((count, hex::encode(hasher.finalize())))
}

fn sample_trigram_tokens(
    conn: &Connection,
    sql: &str,
    path: &Path,
) -> Result<Vec<String>, VerifyError> {
    let mut stmt = conn.prepare(sql).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut tokens = BTreeSet::new();
    for row in rows {
        let text = row.map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        for word in text.split_whitespace() {
            let cleaned: String = word
                .chars()
                .filter(|c| c.is_alphanumeric())
                .take(12)
                .collect();
            if cleaned.chars().count() >= 3 {
                tokens.insert(cleaned);
                break;
            }
        }
        if tokens.len() >= 8 {
            break;
        }
    }
    Ok(tokens.into_iter().collect())
}

fn query_string_pairs(
    conn: &Connection,
    sql: &str,
    param: &str,
    path: &Path,
) -> Result<Vec<(String, String)>, VerifyError> {
    let mut stmt = conn.prepare(sql).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let rows = stmt
        .query_map([param], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?);
    }
    Ok(out)
}

fn hash_query_results(
    conn: &Connection,
    sql: &str,
    path: &Path,
) -> Result<(u64, String), VerifyError> {
    let mut stmt = conn.prepare(sql).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let col_count = stmt.column_count();
    let mut rows = stmt.query([]).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut count = 0_u64;
    while let Some(row) = rows.next().map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })? {
        count += 1;
        hasher.update(b"R");
        for i in 0..col_count {
            let val = row.get_ref(i).map_err(|source| VerifyError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
            hash_value_ref(&mut hasher, val);
        }
    }
    Ok((count, hex::encode(hasher.finalize())))
}

fn table_exists(conn: &Connection, table: &str, path: &Path) -> Result<bool, VerifyError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |r| r.get(0),
        )
        .map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(count > 0)
}

fn collect_id_column(
    conn: &Connection,
    table: &str,
    expr: &str,
    order_by: &str,
    path: &Path,
) -> Result<Option<Vec<String>>, VerifyError> {
    if !table_exists(conn, table, path)? {
        return Ok(None);
    }
    let qtable = quote_ident(table);
    let sql = format!("SELECT {expr} FROM {qtable} ORDER BY {order_by}");
    let mut stmt = conn.prepare(&sql).map_err(|source| VerifyError::Sqlite {
        path: path.to_path_buf(),
        source,
    })?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
    let mut ids = Vec::new();
    for row in rows {
        ids.push(row.map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?);
    }
    Ok(Some(ids))
}

fn extract_unsent_ids(
    conn: &Connection,
    kind: DbStoreKind,
    path: &Path,
) -> Result<BTreeMap<String, Vec<String>>, VerifyError> {
    let mut map = BTreeMap::new();
    let specs: &[(&str, &str, &str, &str)] = match kind {
        DbStoreKind::WireState => &[
            (
                "messages_drafts",
                "messages_drafts",
                "id || ':' || state",
                "id ASC",
            ),
            ("settings", "settings", "key", "key ASC"),
        ],
        DbStoreKind::KeeperRegistry => &[
            ("accounts", "accounts", "account_id", "account_id ASC"),
            (
                "drafts",
                "drafts",
                "account_id || ':' || room_id",
                "account_id ASC, room_id ASC",
            ),
            ("outbox", "outbox", "id", "id ASC"),
            ("thread_outbox", "thread_outbox", "id", "id ASC"),
            ("sealed_outbox", "sealed_outbox", "id", "id ASC"),
        ],
        DbStoreKind::A2ui => &[
            (
                "meta_peer_id",
                "meta",
                "key || '=' || CAST(value AS TEXT)",
                "key ASC",
            ),
            ("surface", "surface", "surface_id", "surface_id ASC"),
            ("kept", "kept", "kept_id", "seq ASC"),
        ],
        DbStoreKind::Archive => &[
            (
                "events",
                "events",
                "CAST(_rowid_ AS TEXT) || ':' || account_id || ':' || event_id",
                "_rowid_ ASC",
            ),
            ("recordings", "recordings", "session_id", "session_id ASC"),
            (
                "recordings_fts_docs",
                "recordings_fts_docs",
                "CAST(doc_id AS TEXT) || ':' || session_id",
                "doc_id ASC",
            ),
        ],
        DbStoreKind::SyncularReplica => &[
            (
                "_syncular_outbox",
                "_syncular_outbox",
                "commit_id",
                "seq ASC",
            ),
            (
                "_syncular_failed_commits",
                "_syncular_failed_commits",
                "client_commit_id",
                "seq ASC",
            ),
            (
                "_syncular_commit_outcomes",
                "_syncular_commit_outcomes",
                "client_commit_id || ':' || status || ':' || resolution",
                "seq ASC",
            ),
            (
                "_syncular_blob_uploads",
                "_syncular_blob_uploads",
                "blob_id",
                "blob_id ASC",
            ),
            (
                "_syncular_blob_commit_refs",
                "_syncular_blob_commit_refs",
                "commit_id || ':' || blob_id",
                "commit_id ASC, blob_id ASC",
            ),
        ],
        DbStoreKind::SyncularBlobAccess => &[
            (
                "unfinished_commit",
                "unfinished_commit",
                "blob_id",
                "blob_id ASC",
            ),
            (
                "upload_refusals",
                "upload_refusals",
                "commit_id || ':' || blob_id",
                "commit_id ASC, blob_id ASC",
            ),
            (
                "superseded_waiting",
                "superseded_waiting",
                "commit_id || ':' || replacement",
                "commit_id ASC",
            ),
        ],
        DbStoreKind::SyncularPrevContext => &[(
            "prev_context_meta",
            "_syncular_prev_context_meta",
            "CAST(id AS TEXT)",
            "id ASC",
        )],
        DbStoreKind::FilesLocal => &[
            (
                "pending",
                "pending",
                "server || ':' || domain || ':' || request_id",
                "server ASC, domain ASC, request_id ASC",
            ),
            (
                "mark_cleanups",
                "mark_cleanups",
                "server || ':' || domain || ':' || id",
                "server ASC, domain ASC, id ASC",
            ),
            (
                "drives",
                "drives",
                "server || ':' || domain || ':' || drive",
                "server ASC, domain ASC, drive ASC",
            ),
        ],
        DbStoreKind::GraphQueue => &[
            (
                "graph_intents",
                "graph_intents",
                "request_id || ':' || state",
                "request_id ASC",
            ),
            (
                "graph_fence",
                "graph_fence",
                "state || ':' || cause",
                "only ASC",
            ),
        ],
        DbStoreKind::MatrixSdk => &[],
        DbStoreKind::LegacySync | DbStoreKind::DerivedSkipped | DbStoreKind::Unknown => &[],
    };

    for &(bucket, table, expr, order_by) in specs {
        if let Some(ids) = collect_id_column(conn, table, expr, order_by, path)? {
            map.insert(bucket.to_owned(), ids);
        }
    }

    // Matrix SDK: verify `kv('cipher')` presence and value digest (AD-23).
    if kind == DbStoreKind::MatrixSdk && table_exists(conn, "kv", path)? {
        let mut stmt = conn
            .prepare(
                "SELECT value FROM kv WHERE key = X'636970686572' OR key = 'cipher' ORDER BY rowid ASC",
            )
            .map_err(|source| VerifyError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
        let mut rows = stmt.query([]).map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })?;
        let mut cipher_digests = Vec::new();
        while let Some(row) = rows.next().map_err(|source| VerifyError::Sqlite {
            path: path.to_path_buf(),
            source,
        })? {
            let mut hasher = Sha256::new();
            let val = row.get_ref(0).map_err(|source| VerifyError::Sqlite {
                path: path.to_path_buf(),
                source,
            })?;
            hash_value_ref(&mut hasher, val);
            cipher_digests.push(hex::encode(hasher.finalize()));
        }
        map.insert("matrix_kv_cipher".to_owned(), cipher_digests);
    }

    Ok(map)
}

fn compare_unsent_maps(
    src: &BTreeMap<String, Vec<String>>,
    dst: &BTreeMap<String, Vec<String>>,
    dst_path: &Path,
) -> Result<(), VerifyError> {
    let all_keys: BTreeSet<&String> = src.keys().chain(dst.keys()).collect();
    for key in all_keys {
        let s = src.get(key);
        let d = dst.get(key);
        if s != d {
            return Err(VerifyError::UnsentMismatch {
                path: dst_path.to_path_buf(),
                bucket: key.clone(),
                src_count: s.map_or(0, Vec::len),
                dst_count: d.map_or(0, Vec::len),
            });
        }
    }
    Ok(())
}

fn hash_unsent_map(map: &BTreeMap<String, Vec<String>>) -> String {
    let mut hasher = Sha256::new();
    for (bucket, ids) in map {
        hasher.update(b"B");
        hasher.update((bucket.len() as u64).to_be_bytes());
        hasher.update(bucket.as_bytes());
        hasher.update((ids.len() as u64).to_be_bytes());
        for id in ids {
            hasher.update((id.len() as u64).to_be_bytes());
            hasher.update(id.as_bytes());
        }
    }
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::normalize_sql_preserving_literals;

    #[test]
    fn sql_normalization_preserves_literal_whitespace_and_collapses_outside() {
        assert_eq!(
            normalize_sql_preserving_literals("CREATE   TABLE\n t (a TEXT DEFAULT 'a  b')"),
            "CREATE TABLE t (a TEXT DEFAULT 'a  b')"
        );
        assert_ne!(
            normalize_sql_preserving_literals("CREATE TABLE t (a TEXT DEFAULT 'a  b')"),
            normalize_sql_preserving_literals("CREATE TABLE t (a TEXT DEFAULT 'a b')")
        );
        assert_eq!(
            normalize_sql_preserving_literals(
                "CREATE TABLE \"my  tbl\" (c TEXT DEFAULT 'it''s  ok')"
            ),
            "CREATE TABLE \"my  tbl\" (c TEXT DEFAULT 'it''s  ok')"
        );
    }

    #[cfg(unix)]
    #[test]
    fn immutable_uri_percent_encodes_reserved_characters() {
        use std::path::Path;

        use super::sqlite_immutable_uri;

        let uri = sqlite_immutable_uri(Path::new("/tmp/a%b?c#d e/keeper.db")).expect("uri");
        assert_eq!(
            uri.to_str().expect("utf8"),
            "file:///tmp/a%25b%3Fc%23d%20e/keeper.db?immutable=1"
        );
    }
}
