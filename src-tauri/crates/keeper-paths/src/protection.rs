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

/// `<data directory>/protection`.
pub fn envelope_folder(data_dir: &Path) -> PathBuf {
    data_dir.join(PROTECTION)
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
