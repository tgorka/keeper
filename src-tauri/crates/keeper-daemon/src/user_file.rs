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

/// Why `keeperd` is not a program the person's service manager may start at
/// every login.
#[derive(Debug)]
pub enum UntrustedError {
    /// It is missing, or its path cannot be resolved.
    Missing(PathBuf),
    /// It, or a folder on the way to it, lets another user change it.
    Untrusted { path: PathBuf, why: &'static str },
}

/// `keeperd` as the service manager will start it at every login, refused
/// unless only the person or the system can change it (Neon review of E03
/// S2). It is resolved first (symbolic links followed), so the plist or unit
/// names the real file. The file must be a regular file nobody else can
/// write, owned by the person or root. Every folder from it to `/` must also
/// be owned by the person or root and not writable by others. A
/// world-writable folder is refused even with its sticky bit (`/tmp`,
/// `/Users/Shared`), because another user could put a program at that path
/// once keeper is moved or deleted. A group-writable folder is allowed (macOS
/// `/Applications` is `root:admin` 0775).
pub fn trusted_executable(path: &Path) -> Result<PathBuf, UntrustedError> {
    trusted_executable_as(path, rustix::process::geteuid().as_raw())
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static VOUCHED: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Tests only (the `test-support` feature, which only keeper's
/// dev-dependency turns on): on this thread, [`trusted_executable`] checks the
/// folders down to `root` and stops there, leaving the folders above `root`
/// unchecked. A test's scratch folder lives under `/tmp` (1777), or under a
/// container's `/home` owned by an unmapped user. A release build has no such
/// switch.
#[cfg(any(test, feature = "test-support"))]
pub fn vouch_above_for_tests(root: &Path) {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    VOUCHED.with(|vouched| *vouched.borrow_mut() = Some(root));
}

/// The folder whose ancestors a test vouched for.
fn vouched() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    {
        VOUCHED.with(|vouched| vouched.borrow().clone())
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        None
    }
}

fn trusted_executable_as(path: &Path, uid: u32) -> Result<PathBuf, UntrustedError> {
    let stop = vouched();
    use std::os::unix::fs::MetadataExt as _;
    let real =
        std::fs::canonicalize(path).map_err(|_| UntrustedError::Missing(path.to_path_buf()))?;
    let untrusted = |at: &Path, why| UntrustedError::Untrusted {
        path: at.to_path_buf(),
        why,
    };
    let meta = std::fs::metadata(&real).map_err(|_| UntrustedError::Missing(real.clone()))?;
    if !meta.is_file() {
        return Err(UntrustedError::Missing(real));
    }
    if meta.mode() & 0o002 != 0 {
        return Err(untrusted(&real, "any user can write it"));
    }
    if meta.uid() != uid && meta.uid() != 0 {
        return Err(untrusted(&real, "another user owns it"));
    }
    for folder in real.ancestors().skip(1) {
        let meta = std::fs::metadata(folder).map_err(|error| UntrustedError::Untrusted {
            path: folder.to_path_buf(),
            why: if error.kind() == io::ErrorKind::PermissionDenied {
                "it cannot be read"
            } else {
                "it cannot be checked"
            },
        })?;
        if meta.mode() & 0o002 != 0 {
            return Err(untrusted(folder, "any user can write in it"));
        }
        if meta.uid() != uid && meta.uid() != 0 {
            return Err(untrusted(folder, "another user owns it"));
        }
        if stop.as_deref() == Some(folder) {
            break;
        }
    }
    Ok(real)
}

/// A scratch folder beside the test binary, whose ancestors this thread
/// vouches for ([`vouch_above_for_tests`]); the folders inside it are
/// checked as in a release build.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) fn scratch() -> tempfile::TempDir {
    let base = std::env::current_exe().unwrap();
    let root = tempfile::tempdir_in(base.parent().unwrap()).unwrap();
    vouch_above_for_tests(root.path());
    root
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

    use std::os::unix::fs::PermissionsExt as _;

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A `keeperd` (0755) in `<root>/<sub>/keeperd`.
    fn keeperd_in(root: &Path, sub: &str) -> PathBuf {
        let dir = root.join(sub);
        std::fs::create_dir_all(&dir).unwrap();
        let keeperd = dir.join(KEEPERD);
        std::fs::write(&keeperd, "#!/bin/sh\n").unwrap();
        chmod(&keeperd, 0o755);
        keeperd
    }

    fn uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    #[test]
    fn a_keeperd_only_the_person_can_change_is_trusted_and_resolved() {
        let root = scratch();
        let keeperd = keeperd_in(root.path(), "app");
        let real = trusted_executable(&keeperd).unwrap();
        assert_eq!(real, std::fs::canonicalize(&keeperd).unwrap());
        // A group-writable folder (macOS /Applications is root:admin 0775).
        chmod(&root.path().join("app"), 0o775);
        assert!(trusted_executable(&keeperd).is_ok());
    }

    #[test]
    fn a_world_writable_keeperd_is_refused() {
        let root = scratch();
        let keeperd = keeperd_in(root.path(), "app");
        chmod(&keeperd, 0o757);
        let refused = trusted_executable(&keeperd).unwrap_err();
        assert!(
            matches!(&refused, UntrustedError::Untrusted { path, .. } if *path == std::fs::canonicalize(&keeperd).unwrap()),
            "{refused:?}"
        );
    }

    #[test]
    fn a_world_writable_folder_on_the_way_is_refused() {
        let root = scratch();
        let keeperd = keeperd_in(root.path(), "open/app");
        chmod(&root.path().join("open"), 0o777);
        let refused = trusted_executable(&keeperd).unwrap_err();
        assert!(
            matches!(&refused, UntrustedError::Untrusted { path, .. } if path.ends_with("open")),
            "{refused:?}"
        );
    }

    /// `/tmp`, `/private/tmp`, `/var/tmp`, `/Users/Shared`: 01777.
    #[test]
    fn a_sticky_world_writable_folder_is_refused_too() {
        let root = scratch();
        let keeperd = keeperd_in(root.path(), "tmp/keeper.app/Contents/MacOS");
        chmod(&root.path().join("tmp"), 0o1777);
        let refused = trusted_executable(&keeperd).unwrap_err();
        assert!(
            matches!(&refused, UntrustedError::Untrusted { path, .. } if path.ends_with("tmp")),
            "{refused:?}"
        );
    }

    #[test]
    fn a_linked_keeperd_is_judged_where_it_leads() {
        let root = scratch();
        let target = keeperd_in(root.path(), "shared");
        chmod(&root.path().join("shared"), 0o1777);
        let good = root.path().join("app");
        std::fs::create_dir_all(&good).unwrap();
        let link = good.join(KEEPERD);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(matches!(
            trusted_executable(&link),
            Err(UntrustedError::Untrusted { .. })
        ));
    }

    #[test]
    fn another_owner_is_refused_and_a_missing_keeperd_is_missing() {
        let root = scratch();
        let keeperd = keeperd_in(root.path(), "app");
        let other = uid().wrapping_add(1).max(1);
        assert!(matches!(
            trusted_executable_as(&keeperd, other),
            Err(UntrustedError::Untrusted { .. })
        ));
        assert!(matches!(
            trusted_executable(&root.path().join("nowhere").join(KEEPERD)),
            Err(UntrustedError::Missing(_))
        ));
    }
}
