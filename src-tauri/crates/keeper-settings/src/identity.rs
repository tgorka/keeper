//! This install's device-local identity file.
//!
//! Kept beside the app's local data as [`IDENTITY_FILE`], written once and
//! never rewritten ([`keeper_paths::identity`], which keeper-sync's first
//! `device` row claims too). On first call, if a legacy `sync.db` already
//! holds a `device` row, that id is adopted read-only without migrating or
//! touching the database; otherwise a fresh ULID is minted.

use std::io;
use std::path::Path;

use keeper_paths::identity::{claim_device_id, read_device_id};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::SettingsError;

/// File name inside `data_dir` holding this install's device id.
pub const IDENTITY_FILE: &str = keeper_paths::identity::DEVICE_ID_FILE;

const SYNC_DB_FILE: &str = "sync.db";

fn legacy_sync_db_id(data_dir: &Path) -> Result<Option<String>, SettingsError> {
    let db_path = data_dir.join(SYNC_DB_FILE);
    if !db_path.exists() {
        return Ok(None);
    }
    let db_err =
        |error: rusqlite::Error| SettingsError::Identity(format!("{}: {error}", db_path.display()));
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;
    let has_table: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'device'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    if has_table.is_none() {
        return Ok(None);
    }
    let found: Option<String> = conn
        .query_row("SELECT id FROM device WHERE singleton = 0", [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(db_err)?;
    Ok(found
        .map(|text| text.trim().to_owned())
        .filter(|id| !id.is_empty()))
}

/// Return this install's device id from `data_dir`, adopting `sync.db`'s id or
/// minting a ULID once on first call.
///
/// # Errors
///
/// Returns [`SettingsError::Identity`] if the identity file or legacy `sync.db`
/// cannot be read, or if the identity file cannot be created.
pub fn device_id(data_dir: &Path) -> Result<String, SettingsError> {
    let io_err = |error: io::Error| {
        SettingsError::Identity(format!(
            "{}: {error}",
            data_dir.join(IDENTITY_FILE).display()
        ))
    };
    if let Some(id) = read_device_id(data_dir).map_err(io_err)? {
        return Ok(id);
    }
    let candidate = match legacy_sync_db_id(data_dir)? {
        Some(existing) => existing,
        None => ulid::Ulid::new().to_string(),
    };
    let claimed = claim_device_id(data_dir, &candidate).map_err(io_err)?;
    if let Some(error) = claimed.unsynced {
        tracing::warn!(%error, "the device id was placed but its directory was not synced");
    }
    Ok(claimed.id)
}
