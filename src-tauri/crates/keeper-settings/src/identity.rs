//! This install's device-local identity file.
//!
//! Kept beside the app's local data as [`IDENTITY_FILE`], written once and
//! never rewritten ([`keeper_paths::identity`], which keeper-sync's first
//! `device` row claims too). On first call, if a legacy `sync.db` already
//! holds a `device` row, that id is adopted read-only without migrating or
//! touching the database; otherwise a fresh ULID is minted.

use std::io;
use std::path::Path;

use keeper_paths::identity::claim_device_id;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::SettingsError;

/// File name inside `data_dir` holding this install's device id.
pub const IDENTITY_FILE: &str = keeper_paths::identity::DEVICE_ID_FILE;

/// Maximum byte size accepted for `settings-device-id`.
const MAX_IDENTITY_BYTES: usize = 4096;

const SYNC_DB_FILE: &str = "sync.db";

/// Reads `settings-device-id` strictly read-only without following symbolic
/// links (atomic `openat(O_NOFOLLOW)` + `fstat` on Unix), never creating
/// files on disk.
///
/// Returns `Ok(None)` when the file is absent or empty.
///
/// # Errors
///
/// Returns [`SettingsError::Identity`] if the identity path is a symbolic link
/// (live or dangling), is not a regular file, exceeds [`MAX_IDENTITY_BYTES`],
/// is not valid UTF-8, or cannot be read.
pub fn read_device_id_nofollow(data_dir: &Path) -> Result<Option<String>, SettingsError> {
    let io_err = |error: io::Error| {
        SettingsError::Identity(format!(
            "{}: {error}",
            data_dir.join(IDENTITY_FILE).display()
        ))
    };
    let Some(bytes) =
        keeper_ports::read_regular_file_nofollow(data_dir, IDENTITY_FILE, MAX_IDENTITY_BYTES)
            .map_err(io_err)?
    else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|error| {
        SettingsError::Identity(format!(
            "{}: invalid UTF-8: {error}",
            data_dir.join(IDENTITY_FILE).display()
        ))
    })?;
    let id = text.trim();
    if id.is_empty() {
        Ok(None)
    } else {
        Ok(Some(id.to_owned()))
    }
}

fn legacy_sync_db_id(data_dir: &Path) -> Result<Option<String>, SettingsError> {
    let db_path = data_dir.join(SYNC_DB_FILE);
    match std::fs::symlink_metadata(&db_path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(SettingsError::Identity(format!(
                "{}: {error}",
                db_path.display()
            )));
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            return Err(SettingsError::Identity(format!(
                "{}: symbolic link or non-regular file refused",
                db_path.display()
            )));
        }
        Ok(_) => {}
    }
    let db_err =
        |error: rusqlite::Error| SettingsError::Identity(format!("{}: {error}", db_path.display()));
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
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
/// minting a ULID once on first call. Refuses symbolic links on
/// `settings-device-id` (live or dangling) atomically before any read or claim.
///
/// # Errors
///
/// Returns [`SettingsError::Identity`] if the identity file or legacy `sync.db`
/// is a symbolic link or cannot be read, or if the identity file cannot be
/// created.
pub fn device_id(data_dir: &Path) -> Result<String, SettingsError> {
    let io_err = |error: io::Error| {
        SettingsError::Identity(format!(
            "{}: {error}",
            data_dir.join(IDENTITY_FILE).display()
        ))
    };
    if let Some(id) = read_device_id_nofollow(data_dir)? {
        return Ok(id);
    }
    // Also refuse symlinked sidecars before `claim_device_id` can touch them.
    for sidecar in [
        "settings-device-id.recovered",
        keeper_paths::identity::LOCK_FILE,
        ".settings-device-id.tmp",
    ] {
        let _ = keeper_ports::read_regular_file_nofollow(data_dir, sidecar, MAX_IDENTITY_BYTES)
            .map_err(|error| {
                SettingsError::Identity(format!("{}: {error}", data_dir.join(sidecar).display()))
            })?;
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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn nofollow_refuses_live_and_dangling_symlinks_on_both_read_and_claim() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside.path().join("secret");
        std::fs::write(&secret, "SECRET-OUTSIDE-CONTENT\n").expect("write secret");

        // Live symlink refused on both read_device_id_nofollow and device_id.
        symlink(&secret, dir.path().join(IDENTITY_FILE)).expect("live symlink");
        let read_err = read_device_id_nofollow(dir.path()).expect_err("live symlink read refused");
        assert!(!read_err.to_string().contains("SECRET-OUTSIDE-CONTENT"));
        let claim_err = device_id(dir.path()).expect_err("live symlink claim refused");
        assert!(!claim_err.to_string().contains("SECRET-OUTSIDE-CONTENT"));

        // Dangling symlink refused on both read_device_id_nofollow and device_id.
        std::fs::remove_file(dir.path().join(IDENTITY_FILE)).expect("unlink");
        symlink(
            outside.path().join("does-not-exist"),
            dir.path().join(IDENTITY_FILE),
        )
        .expect("dangling symlink");
        assert!(
            read_device_id_nofollow(dir.path()).is_err(),
            "dangling symlink read must fail"
        );
        assert!(
            device_id(dir.path()).is_err(),
            "dangling symlink claim must fail instead of overwriting"
        );
    }
}
