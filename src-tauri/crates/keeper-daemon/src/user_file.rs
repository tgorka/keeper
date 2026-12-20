//! A file keeper writes for the person's own service manager (stories E03 S1
//! and S2): systemd's user unit (`service`, Linux) and launchd's per-user
//! agent (`launchd`, macOS). Both are written the same way, by
//! [`write_atomically`]: whole or not at all, never through a symbolic link
//! and never over a linked file (something else manages it then:
//! home-manager, a dotfiles checkout).

use std::io;
use std::path::{Path, PathBuf};

/// The background service's executable name beside `keeper`.
pub const KEEPERD: &str = "keeperd";

/// `keeperd` beside the executable `exe` (the running `keeper`; on macOS the
/// bundle's `Contents/MacOS/keeper`).
pub fn beside(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(|dir| dir.join(KEEPERD))
}

/// What a service manager's command (`systemctl --user`, `launchctl`)
/// answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Whether it exited 0.
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Why a file was not written.
#[derive(Debug)]
pub enum UserFileError {
    /// The file, or a directory on the way to it, is a symbolic link.
    Linked(PathBuf),
    /// The file could not be written.
    Io { path: PathBuf, error: io::Error },
}

/// Whether `path` itself is a symbolic link (not followed).
pub fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Refuse when a directory below `base` on the way to `path` is a symbolic
/// link, or `path` itself is one: the write would land where something else
/// manages the file. Directories not there yet are made as directories.
pub fn refuse_links(base: &Path, path: &Path) -> Result<(), UserFileError> {
    if let Some(below) = path.parent().and_then(|dir| dir.strip_prefix(base).ok()) {
        let mut at = base.to_path_buf();
        for part in below.components() {
            at.push(part);
            if is_link(&at) {
                return Err(UserFileError::Linked(at));
            }
        }
    }
    if is_link(path) {
        return Err(UserFileError::Linked(path.to_path_buf()));
    }
    Ok(())
}

/// How many temporary names [`write_atomically`] tries before it gives up.
const TEMP_TRIES: usize = 4;

/// Write `contents` to `path` whole or not at all (the pattern of
/// `keeper_wire_api::browser`'s manifests): refused through a linked
/// directory below `base` or over a linked file; a 0644 file made beside it
/// exclusively, never through a link, named `.<file name>.<unique>.tmp` and
/// tried again under a new name if one is taken; synced; checked again that
/// `path` is no link; then renamed over it.
pub fn write_atomically(
    base: &Path,
    path: &Path,
    contents: &str,
    unique: &mut dyn FnMut() -> String,
) -> Result<(), UserFileError> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Write as _;
    let io = |error| UserFileError::Io {
        path: path.to_path_buf(),
        error,
    };
    refuse_links(base, path)?;
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no parent directory or file name",
        )));
    };
    let name = name.to_string_lossy();
    std::fs::create_dir_all(dir).map_err(io)?;
    // `create_dir_all` follows links: a link made meanwhile is refused here.
    refuse_links(base, path)?;
    let mode = Mode::from_raw_mode(0o644);
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut tries = 0;
    let (temporary, fd) = loop {
        let temporary = dir.join(format!(".{name}.{}.tmp", unique()));
        match rustix::fs::open(&temporary, flags, mode) {
            Ok(fd) => break (temporary, fd),
            Err(rustix::io::Errno::EXIST) if tries + 1 < TEMP_TRIES => tries += 1,
            Err(error) => return Err(io(io::Error::from(error))),
        }
    };
    let written = (|| {
        // The umask may have narrowed it: the file is world-readable.
        rustix::fs::fchmod(&fd, mode).map_err(|error| io(io::Error::from(error)))?;
        let mut file = std::fs::File::from(fd);
        file.write_all(contents.as_bytes()).map_err(io)?;
        file.sync_all().map_err(io)?;
        if is_link(path) {
            return Err(UserFileError::Linked(path.to_path_buf()));
        }
        std::fs::rename(&temporary, path).map_err(io)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// A fresh name for [`write_atomically`]'s temporary file.
pub fn ulid_name() -> String {
    ulid::Ulid::new().to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn beside_names_keeperd_in_keepers_folder() {
        assert_eq!(
            beside(Path::new("/A/keeper.app/Contents/MacOS/keeper")),
            Some(PathBuf::from("/A/keeper.app/Contents/MacOS/keeperd"))
        );
    }

    #[test]
    fn the_temporary_file_is_named_after_the_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("d").join("x.plist");
        let mut seen = Vec::new();
        write_atomically(root.path(), &path, "hello", &mut || {
            let name = "n".to_owned();
            seen.push(name.clone());
            name
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello");
        assert_eq!(seen, ["n"]);
        assert!(!root.path().join("d").join(".x.plist.n.tmp").exists());
    }
}
