//! Journalled local-data migration engine (D-118, AD-23).
//!
//! - [`journal`]: authenticated (`KMIG` + `JournalKey` HMAC-SHA256) migration
//!   state machine from `PLANNED` through `OLD_REMOVED`, with pre-allocated
//!   journal headroom and fail-closed verification.
//! - [`space`]: free-space and convertible-size calculator matching AD-23
//!   (`+10% + 1 GiB`, excluding derived stores and unnamed cache bodies).
//! - [`preflight`]: fail-early inventory against `STORES`, second-process open
//!   handle / `flock` detection, older-keeper checks, and non-blocking system
//!   warnings (snapshots, unencrypted swap, hibernation).
//! - [`db_copy`]: non-mutating staged SQLCipher export (the sole site in the
//!   workspace permitted to use `ATTACH`), including hot-WAL recovery,
//!   `archive.db` FTS5, and Matrix SDK stores.
//! - [`verify`]: deep post-copy comparison of closedness, engine integrity,
//!   pragmas, schema, type-tagged PK-ordered row digests, FTS5 search parity,
//!   and unsent-work identifiers.

use std::path::Path;

use keeper_vault::DatabaseKey;
use rusqlite::{Connection, OpenFlags};
use zeroize::Zeroizing;

pub mod db_copy;
pub mod journal;
pub mod preflight;
pub mod space;
pub mod verify;

/// First 16 bytes of every plain SQLite 3 database file.
pub(crate) const SQLITE_PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Key posture for opening or exporting a database during migration.
#[derive(Clone, Copy)]
pub enum DbKey<'a> {
    /// Plain SQLite (no SQLCipher key).
    Plain,
    /// SQLCipher 4 keyed with `DatabaseKey::raw()` (`x'<64 lower hex>'`).
    Cipher(&'a DatabaseKey),
}

/// Composition-root seam for opening SQLite databases during migration without
/// creating a `provider -> provider` dependency edge onto `keeper-keyed`.
///
/// In production (`keeperd`, `keeper`), the composition root supplies an
/// adapter backed by `keeper_keyed::{open_for_migration,
/// with_migration_attach_target}`. When `keeper-keyed` is inactive (`Never` or
/// standalone tests), [`DirectSqliteOpener`] opens SQLCipher directly.
pub trait SqliteOpener {
    /// Opens `path` with `flags` and `key`, enforcing `PRAGMA temp_store = MEMORY`.
    fn open(&self, path: &Path, flags: OpenFlags, key: DbKey<'_>) -> rusqlite::Result<Connection>;

    /// Runs `work` with `target` authorized as the `ATTACH` destination in
    /// `dst_key` mode on the current thread.
    fn with_attach_target<T>(
        &self,
        target: &Path,
        dst_key: DbKey<'_>,
        work: impl FnOnce() -> T,
    ) -> T;
}

/// Direct SQLCipher opener for processes without an active `keeper-keyed` hook.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectSqliteOpener;

impl SqliteOpener for DirectSqliteOpener {
    fn open(&self, path: &Path, flags: OpenFlags, key: DbKey<'_>) -> rusqlite::Result<Connection> {
        let conn = Connection::open_with_flags(path, flags)?;
        if let DbKey::Cipher(db_key) = key {
            const PREFIX: &str = "PRAGMA key = \"";
            const SUFFIX: &str = "\"; PRAGMA cipher_compatibility = 4;";
            let raw = db_key.raw();
            let cap = PREFIX.len() + raw.len() + SUFFIX.len();
            let mut pragma = Zeroizing::new(String::with_capacity(cap));
            let initial_cap = pragma.capacity();
            pragma.push_str(PREFIX);
            pragma.push_str(raw.as_str());
            pragma.push_str(SUFFIX);
            debug_assert_eq!(pragma.capacity(), initial_cap);
            conn.execute_batch(pragma.as_str())?;
        }
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        Ok(conn)
    }

    fn with_attach_target<T>(
        &self,
        _target: &Path,
        _dst_key: DbKey<'_>,
        work: impl FnOnce() -> T,
    ) -> T {
        work()
    }
}
