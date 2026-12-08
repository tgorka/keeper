//! This install's device-local identity file.
//!
//! Kept beside the app's local data as [`IDENTITY_FILE`], written once and
//! never rewritten. On first call, if a legacy `sync.db` already holds a
//! `device` row, that id is adopted read-only without migrating or touching
//! the database; otherwise a fresh ULID is minted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;
use std::thread;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::SettingsError;

/// File name inside `data_dir` holding this install's device id.
pub const IDENTITY_FILE: &str = "settings-device-id";

const SYNC_DB_FILE: &str = "sync.db";

fn write_and_sync(file: &mut File, id: &str) -> io::Result<()> {
    file.write_all(id.as_bytes())?;
    file.sync_all()
}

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
    let path = data_dir.join(IDENTITY_FILE);
    let io_err = |error: io::Error| SettingsError::Identity(format!("{}: {error}", path.display()));

    match fs::read_to_string(&path) {
        Ok(text) => {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_err(error)),
    }

    fs::create_dir_all(data_dir).map_err(io_err)?;
    let id = match legacy_sync_db_id(data_dir)? {
        Some(existing) => existing,
        None => ulid::Ulid::new().to_string(),
    };

    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            write_and_sync(&mut file, &id).map_err(io_err)?;
            Ok(id)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // Another launch or keeper-sync's first `device` row (which
            // claims this file the same way) created it and is writing its
            // id: adopt that one rather than mint a second.
            for _ in 0..50 {
                let text = fs::read_to_string(&path).map_err(io_err)?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Ok(trimmed.to_owned());
                }
                thread::sleep(Duration::from_millis(1));
            }
            let mut file = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .map_err(io_err)?;
            write_and_sync(&mut file, &id).map_err(io_err)?;
            Ok(id)
        }
        Err(error) => Err(io_err(error)),
    }
}
