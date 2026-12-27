//! Where the protection of a data directory lies: the envelope inside of it,
//! the latch beside it (AD-9, vault format 82). One rule for every program that
//! looks there, also for those that must not link the vault.

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// The envelope's folder, below the data directory.
pub const PROTECTION: &str = "protection";
/// What the latch's folder adds to the data directory's name.
pub const LATCH: &str = ".latch";
/// Plain non-secret folder layout descriptor inside `protection/` (AD-5).
/// Absent when no closed folder is configured.
pub const FOLDER_CONFIG: &str = "folder.json";
/// Single sentinel file inside the bare mount point (`~/keeper`) when closed
/// (AD-5): prevents deleting an empty directory and proves the bare folder has
/// not been replaced or written to while closed.
pub const BARE_SENTINEL: &str = ".keeper-closed";
/// Hidden subfolder inside the mounted closed folder (AD-5) holding keeper's
/// own closed-folder state (excluded from every drive).
pub const HIDDEN_DIR: &str = ".keeper-internal";
/// File name of the closed folder's pair marker inside [`HIDDEN_DIR`] (AD-24).
pub const PAIR_MARKER: &str = "pair";
/// Logical file stem of the directory's pair half inside `protection/`
/// (`pair.kseal`, purpose `pair`, AD-24).
pub const PAIR_SEALED: &str = "pair";
/// Authenticated migration journal inside `protection/` (AD-23).
pub const MIGRATION_JOURNAL: &str = "migration.json";
/// Staged replacement for [`MIGRATION_JOURNAL`] during atomic writes (AD-23).
pub const MIGRATION_JOURNAL_NEW: &str = "migration.json.new";
/// Pre-allocated disk headroom file inside `protection/` reserved for journal
/// updates during switching and rollback (AD-23).
pub const MIGRATION_RESERVE: &str = "migration.reserve";
/// Exclusive run lock inside `protection/` preventing concurrent migrations.
pub const MIGRATION_LOCK: &str = "migration.lock";

/// `<data directory>/protection`.
pub fn envelope_folder(data_dir: &Path) -> PathBuf {
    data_dir.join(PROTECTION)
}

/// `<data directory>/protection/folder.json`.
pub fn folder_config(data_dir: &Path) -> PathBuf {
    envelope_folder(data_dir).join(FOLDER_CONFIG)
}

/// `<data directory>/protection/migration.json`.
pub fn migration_journal(data_dir: &Path) -> PathBuf {
    envelope_folder(data_dir).join(MIGRATION_JOURNAL)
}

/// `<data directory>/protection/migration.reserve`.
pub fn migration_reserve(data_dir: &Path) -> PathBuf {
    envelope_folder(data_dir).join(MIGRATION_RESERVE)
}

/// `<data directory>/protection/migration.lock`.
pub fn migration_lock(data_dir: &Path) -> PathBuf {
    envelope_folder(data_dir).join(MIGRATION_LOCK)
}

/// `<mount point>/.keeper-closed`.
pub fn bare_sentinel(mount_point: &Path) -> PathBuf {
    mount_point.join(BARE_SENTINEL)
}

/// `<mount point>/.keeper-internal`.
pub fn hidden_dir(mount_point: &Path) -> PathBuf {
    mount_point.join(HIDDEN_DIR)
}

/// `<data directory>.latch`, beside the real data directory and never beside a
/// link to it, or each spelling would have a latch of its own. Put back to an
/// earlier day, the data directory alone does not take the latch along.
///
/// An error never means "never protected": nobody could say where to look.
pub fn latch_folder(data_dir: &Path) -> io::Result<PathBuf> {
    let mut beside = OsString::from(real(data_dir)?);
    beside.push(LATCH);
    Ok(beside.into())
}

/// `dir` with its links followed. What of it is not there yet has none, and is
/// added as it is written.
pub fn real(dir: &Path) -> io::Result<PathBuf> {
    let dir = std::path::absolute(dir)?;
    match std::fs::canonicalize(&dir) {
        // A link that leads nowhere is there, and nobody can say where to.
        Err(error)
            if error.kind() == ErrorKind::NotFound && std::fs::symlink_metadata(&dir).is_err() =>
        {
            match (dir.parent(), dir.file_name()) {
                (Some(parent), Some(name)) => Ok(real(parent)?.join(name)),
                _ => Err(error),
            }
        }
        found => found,
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn every_spelling_of_a_directory_has_one_latch() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap().join("data");
        let latch = data.with_file_name("data.latch");
        let link = dir.path().join("link");
        symlink(dir.path(), &link).unwrap();
        // Also before the directory is made.
        for made in [false, true] {
            if made {
                std::fs::create_dir(&data).unwrap();
                symlink(&data, dir.path().join("other")).unwrap();
                assert_eq!(latch_folder(&dir.path().join("other")).unwrap(), latch);
            }
            assert_eq!(latch_folder(&link.join("data")).unwrap(), latch);
            assert_eq!(latch_folder(&data).unwrap(), latch);
        }
        std::fs::remove_dir(&data).unwrap();
        let nowhere = latch_folder(&dir.path().join("other"));
        assert!(nowhere.is_err(), "it leads nowhere");
    }
}
