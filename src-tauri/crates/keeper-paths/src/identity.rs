//! The device identity file: one id per install, written once and never
//! rewritten (121.4). keeper-settings and keeper-sync both claim it through
//! [`claim_device_id`], so the two sides of a first launch end on one id.
//!
//! A claim holds an exclusive advisory lock on a sidecar ([`LOCK_FILE`]) for
//! its whole read-then-write, so claimants in any thread or process run one at
//! a time. Under the lock it reads the file; an id there is adopted. When the
//! file is absent or empty, the id is written to a temporary file in the same
//! directory, synced, renamed into place, and the directory is synced. The
//! file is therefore never seen empty by a claimant and never rewritten once
//! it holds an id. No hard link is made: Android forbids `link()` for apps.
//!
//! An older build created the file with `O_EXCL` and wrote the id after, so a
//! crash between the two left it empty; an empty file reads as absent. The
//! build before this one recovered an empty file through a create-once
//! [`LEGACY_RECOVERED`] name: when the file is empty and that name holds an
//! id, the id is adopted, and the name is removed once the file holds it.

use std::fs;
use std::io;
use std::path::Path;

/// Maximum byte size accepted when reading a device identity file.
const MAX_IDENTITY_BYTES: usize = 4096;

/// File name inside the app's data directory holding this install's device id.
pub const DEVICE_ID_FILE: &str = "settings-device-id";

/// Sidecar whose exclusive lock serialises claims. Never removed: removing a
/// lock file while another claimant waits on it would let two claims run.
pub const LOCK_FILE: &str = "settings-device-id.lock";

/// The create-once recovery name the previous build left beside an empty
/// [`DEVICE_ID_FILE`].
const LEGACY_RECOVERED: &str = "settings-device-id.recovered";

/// The temporary the id is written to before it is renamed into place. One
/// fixed name: only the lock holder writes it, and a crash's leftover is
/// overwritten by the next claim.
const TEMPORARY: &str = ".settings-device-id.tmp";

enum Found {
    Absent,
    Empty,
    Holds(String),
}

#[cfg(unix)]
mod unix_io {
    use std::fs::File;
    use std::io::{self, ErrorKind, Read as _, Write as _};
    use std::os::fd::OwnedFd;
    use std::path::Path;

    use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    use super::{Found, MAX_IDENTITY_BYTES};

    pub(super) fn open_dir(dir: &Path) -> io::Result<Option<OwnedFd>> {
        match fs::open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => Ok(Some(fd)),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn split(path: &Path) -> io::Result<(&Path, &std::ffi::OsStr)> {
        let name = path.file_name().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "path must end with a file name")
        })?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        Ok((parent, name))
    }

    fn ensure_regular(fd: &OwnedFd) -> io::Result<()> {
        let st = fs::fstat(fd)?;
        if !matches!(FileType::from_raw_mode(st.st_mode), FileType::RegularFile) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        Ok(())
    }

    pub(super) fn read_regular_file(path: &Path, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
        let (parent, name) = split(path)?;
        let parent_fd = match fs::open(
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "refusing symbolic link or non-directory parent",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match fs::openat(&parent_fd, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "refusing symbolic link",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        ensure_regular(&fd)?;
        let file = File::from(fd);
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut buf = Vec::new();
        file.take(limit).read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("file exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        Ok(Some(buf))
    }

    pub(super) fn found_in(dir_fd: Option<&OwnedFd>, path: &Path) -> io::Result<Found> {
        let (parent, name) = split(path)?;
        let opened_parent;
        let folder = match dir_fd {
            Some(fd) => fd,
            None => match open_dir(parent)? {
                Some(fd) => {
                    opened_parent = fd;
                    &opened_parent
                }
                None => return Ok(Found::Absent),
            },
        };
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match fs::openat(folder, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(Found::Absent),
            Err(Errno::LOOP) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "refusing symbolic link",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        ensure_regular(&fd)?;
        let file = File::from(fd);
        let limit = u64::try_from(MAX_IDENTITY_BYTES)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut buf = Vec::new();
        file.take(limit).read_to_end(&mut buf)?;
        if buf.len() > MAX_IDENTITY_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("identity file exceeds maximum size of {MAX_IDENTITY_BYTES} bytes"),
            ));
        }
        let text = String::from_utf8(buf)
            .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
        let id = text.trim();
        Ok(if id.is_empty() {
            Found::Empty
        } else {
            Found::Holds(id.to_owned())
        })
    }

    pub(super) fn lock_in(dir_fd: Option<&OwnedFd>, path: &Path) -> io::Result<File> {
        let (parent, name) = split(path)?;
        let opened_parent;
        let folder = match dir_fd {
            Some(fd) => fd,
            None => {
                opened_parent = open_dir(parent)?.ok_or_else(|| {
                    io::Error::new(ErrorKind::NotFound, "data directory does not exist")
                })?;
                &opened_parent
            }
        };
        let flags =
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match fs::openat(folder, name, flags, Mode::from_raw_mode(0o600)) {
            Ok(fd) => fd,
            Err(Errno::LOOP) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "refusing symbolic link for identity lock",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        ensure_regular(&fd)?;
        let file = File::from(fd);
        file.lock()?;
        Ok(file)
    }

    pub(super) fn write_synced_in(
        dir_fd: Option<&OwnedFd>,
        path: &Path,
        id: &str,
    ) -> io::Result<()> {
        let (parent, name) = split(path)?;
        let opened_parent;
        let folder = match dir_fd {
            Some(fd) => fd,
            None => {
                opened_parent = open_dir(parent)?.ok_or_else(|| {
                    io::Error::new(ErrorKind::NotFound, "data directory does not exist")
                })?;
                &opened_parent
            }
        };
        let flags = OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::TRUNC
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC;
        let fd = match fs::openat(folder, name, flags, Mode::from_raw_mode(0o600)) {
            Ok(fd) => fd,
            Err(Errno::LOOP) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "refusing symbolic link for identity temporary file",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        ensure_regular(&fd)?;
        let mut file = File::from(fd);
        file.write_all(id.as_bytes())?;
        file.sync_all()
    }

    pub(super) fn rename_in(dir_fd: Option<&OwnedFd>, from: &Path, to: &Path) -> io::Result<()> {
        let (from_parent, from_name) = split(from)?;
        let (_, to_name) = split(to)?;
        let opened_parent;
        let folder = match dir_fd {
            Some(fd) => fd,
            None => {
                opened_parent = open_dir(from_parent)?.ok_or_else(|| {
                    io::Error::new(ErrorKind::NotFound, "data directory does not exist")
                })?;
                &opened_parent
            }
        };
        fs::renameat(folder, from_name, folder, to_name).map_err(io::Error::from)
    }

    pub(super) fn remove_in(dir_fd: Option<&OwnedFd>, path: &Path) -> io::Result<()> {
        let (parent, name) = split(path)?;
        let opened_parent;
        let folder = match dir_fd {
            Some(fd) => fd,
            None => match open_dir(parent)? {
                Some(fd) => {
                    opened_parent = fd;
                    &opened_parent
                }
                None => return Err(io::Error::from(ErrorKind::NotFound)),
            },
        };
        fs::unlinkat(folder, name, AtFlags::empty()).map_err(io::Error::from)
    }

    pub(super) fn sync_dir_in(dir_fd: Option<&OwnedFd>, dir: &Path) -> io::Result<()> {
        match dir_fd {
            Some(fd) => File::from(fd.try_clone()?).sync_all(),
            None => File::open(dir)?.sync_all(),
        }
    }
}

#[cfg(not(unix))]
fn found(path: &Path) -> io::Result<Found> {
    use std::io::Read as _;

    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Found::Absent),
        Err(error) => return Err(error),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing symbolic link or non-regular file",
        ));
    }
    let file = fs::File::open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    let limit = u64::try_from(MAX_IDENTITY_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    if buf.len() > MAX_IDENTITY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("identity file exceeds maximum size of {MAX_IDENTITY_BYTES} bytes"),
        ));
    }
    let text = String::from_utf8(buf)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let id = text.trim();
    Ok(if id.is_empty() {
        Found::Empty
    } else {
        Found::Holds(id.to_owned())
    })
}

#[cfg(unix)]
fn found(path: &Path) -> io::Result<Found> {
    unix_io::found_in(None, path)
}

/// Reads a regular file strictly read-only without following symbolic links on
/// either the immediate parent directory or the target file, verifying via
/// `fstat` that the opened descriptor is a regular file and capping the read
/// at `max_bytes`.
///
/// Returns `Ok(None)` ONLY when the parent directory or file does not exist.
///
/// # Errors
///
/// Returns `Err` if the immediate parent directory or file is a symbolic link
/// (live or dangling), is not a regular file, exceeds `max_bytes`, or cannot
/// be read.
pub fn read_regular_file_nofollow(path: &Path, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    {
        unix_io::read_regular_file(path, max_bytes)
    }
    #[cfg(not(unix))]
    {
        use std::io::Read as _;

        if let Some(parent) = path.parent() {
            match fs::symlink_metadata(parent) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "refusing symbolic link or non-directory parent",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "refusing symbolic link or non-regular file",
            ));
        }
        let file = fs::File::open(path)?;
        if !file.metadata()?.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut buf = Vec::new();
        file.take(limit).read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("file exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        Ok(Some(buf))
    }
}

/// The device id `data_dir`'s identity file holds, or `None` when the file is
/// absent or empty (an empty file is what a crashed older build left).
///
/// Opens without following symbolic links (`O_NOFOLLOW` + `fstat` regular-file
/// verification on Unix) and never creates files on disk.
///
/// # Errors
///
/// The file is a symbolic link (live or dangling), is not a regular file,
/// exceeds the identity size bound, or cannot be read.
pub fn read_device_id(data_dir: &Path) -> io::Result<Option<String>> {
    Ok(match found(&data_dir.join(DEVICE_ID_FILE))? {
        Found::Holds(id) => Some(id),
        Found::Absent | Found::Empty => None,
    })
}

/// What [`claim_device_id`] settled on.
#[derive(Debug)]
pub struct Claimed {
    /// The id the identity file holds.
    pub id: String,
    /// Set when this call placed the id but syncing the directory failed:
    /// the id is in the file, and a power loss could still drop it. The
    /// caller logs it and keeps `id`; it is never a reason to use another id.
    pub unsynced: Option<io::Error>,
}

/// The device id `data_dir`'s identity file holds, creating the file with
/// `candidate` when it has none. The id is `candidate` only when this call put
/// it there; otherwise the id the file already held.
///
/// Every file open during the claim refuses symbolic links and non-regular
/// files atomically against a pinned descriptor of `data_dir` on Unix.
///
/// # Errors
///
/// `candidate` is blank or has surrounding whitespace, or `data_dir`, the
/// lock, temporary file, recovery sidecar, or identity file is a symbolic link
/// / non-regular file or cannot be read or written before the id is placed.
pub fn claim_device_id(data_dir: &Path, candidate: &str) -> io::Result<Claimed> {
    if candidate.is_empty() || candidate.trim() != candidate {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a device id is a non-blank token",
        ));
    }
    fs::create_dir_all(data_dir)?;
    #[cfg(unix)]
    let std = {
        let dir_fd = unix_io::open_dir(data_dir)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "data directory disappeared"))?;
        Std { dir: Some(dir_fd) }
    };
    #[cfg(not(unix))]
    let std = Std;
    claim(&std, data_dir, candidate)
}

/// The file operations a claim makes, a seam for tests. It has no `link`:
/// the claim must work where `link()` is forbidden (Android apps).
trait Disk {
    /// Open `path` (creating it) and hold an exclusive lock on it until the
    /// returned file is dropped.
    fn lock(&self, path: &Path) -> io::Result<fs::File>;
    fn read(&self, path: &Path) -> io::Result<Found>;
    /// Write `id` to `path`, replacing it, and sync it.
    fn write_synced(&self, path: &Path, id: &str) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
}

#[cfg(unix)]
#[derive(Default)]
struct Std {
    dir: Option<std::os::fd::OwnedFd>,
}

#[cfg(not(unix))]
#[derive(Default)]
struct Std;

#[cfg(unix)]
impl Disk for Std {
    fn lock(&self, path: &Path) -> io::Result<fs::File> {
        unix_io::lock_in(self.dir.as_ref(), path)
    }

    fn read(&self, path: &Path) -> io::Result<Found> {
        unix_io::found_in(self.dir.as_ref(), path)
    }

    fn write_synced(&self, path: &Path, id: &str) -> io::Result<()> {
        unix_io::write_synced_in(self.dir.as_ref(), path, id)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        unix_io::rename_in(self.dir.as_ref(), from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        unix_io::remove_in(self.dir.as_ref(), path)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        unix_io::sync_dir_in(self.dir.as_ref(), dir)
    }
}

#[cfg(not(unix))]
impl Disk for Std {
    fn lock(&self, path: &Path) -> io::Result<fs::File> {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "refusing symbolic link for identity lock",
                ));
            }
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(file)
    }

    fn read(&self, path: &Path) -> io::Result<Found> {
        found(path)
    }

    fn write_synced(&self, path: &Path, id: &str) -> io::Result<()> {
        use std::io::Write as _;
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "refusing symbolic link for identity temporary file",
                ));
            }
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.write_all(id.as_bytes())?;
        file.sync_all()
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn sync_dir(&self, _dir: &Path) -> io::Result<()> {
        Ok(())
    }
}

fn claim(disk: &impl Disk, data_dir: &Path, candidate: &str) -> io::Result<Claimed> {
    if candidate.is_empty() || candidate.trim() != candidate {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a device id is a non-blank token",
        ));
    }
    fs::create_dir_all(data_dir)?;
    let _lock = disk.lock(&data_dir.join(LOCK_FILE))?;
    let path = data_dir.join(DEVICE_ID_FILE);
    let recovered = data_dir.join(LEGACY_RECOVERED);
    let id = match disk.read(&path)? {
        Found::Holds(id) => {
            return Ok(Claimed { id, unsynced: None });
        }
        Found::Absent => candidate.to_owned(),
        Found::Empty => match disk.read(&recovered)? {
            Found::Holds(id) => id,
            Found::Absent | Found::Empty => candidate.to_owned(),
        },
    };
    let temporary = data_dir.join(TEMPORARY);
    disk.write_synced(&temporary, &id)?;
    disk.rename(&temporary, &path)?;
    // The id is placed: from here nothing may make the caller use another.
    // A recovery name left by the previous build is inert once the file
    // holds the id, so failing to remove it (or its absence) changes nothing.
    let _ = disk.remove(&recovered);
    let unsynced = disk.sync_dir(data_dir).err();
    Ok(Claimed { id, unsynced })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// The real disk, recording each operation and the name it touched, and
    /// optionally failing the directory sync.
    #[derive(Default)]
    struct Recording {
        ops: RefCell<Vec<String>>,
        fail_dir_sync: bool,
    }

    impl Recording {
        fn note(&self, op: &str, path: &Path) {
            let name = path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            self.ops.borrow_mut().push(format!("{op} {name}"));
        }

        fn ops(&self) -> Vec<String> {
            self.ops.borrow().clone()
        }
    }

    impl Disk for Recording {
        fn lock(&self, path: &Path) -> io::Result<fs::File> {
            self.note("lock", path);
            Std::default().lock(path)
        }
        fn read(&self, path: &Path) -> io::Result<Found> {
            self.note("read", path);
            Std::default().read(path)
        }
        fn write_synced(&self, path: &Path, id: &str) -> io::Result<()> {
            self.note("write+sync", path);
            Std::default().write_synced(path, id)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.note("rename", from);
            self.note("  to", to);
            Std::default().rename(from, to)
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.note("remove", path);
            Std::default().remove(path)
        }
        fn sync_dir(&self, dir: &Path) -> io::Result<()> {
            self.ops.borrow_mut().push("sync dir".into());
            if self.fail_dir_sync {
                return Err(io::Error::other("injected"));
            }
            Std::default().sync_dir(dir)
        }
    }

    const PLACE: [&str; 5] = [
        "write+sync .settings-device-id.tmp",
        "rename .settings-device-id.tmp",
        "  to settings-device-id",
        "remove settings-device-id.recovered",
        "sync dir",
    ];

    fn expect(reads: &[&str], placed: bool) -> Vec<String> {
        let mut ops = vec!["lock settings-device-id.lock".to_owned()];
        ops.extend(reads.iter().map(|name| format!("read {name}")));
        if placed {
            ops.extend(PLACE.iter().map(|&op| op.to_owned()));
        }
        ops
    }

    #[test]
    fn the_first_claim_writes_and_later_claims_adopt_it() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(read_device_id(dir.path()).expect("read"), None);
        assert_eq!(claim_device_id(dir.path(), "01A").expect("claim").id, "01A");
        assert_eq!(claim_device_id(dir.path(), "01B").expect("adopt").id, "01A");
        assert_eq!(
            read_device_id(dir.path()).expect("read"),
            Some("01A".into())
        );
        assert_eq!(
            entries(dir.path()),
            [DEVICE_ID_FILE, LOCK_FILE],
            "no temporary is left"
        );
    }

    /// Every claim runs under the lock and places the id by a synced write and
    /// a rename, then syncs the directory: the only operations it has are the
    /// seam's, and the seam has no link (Android forbids `link()` for apps).
    #[test]
    fn a_claim_locks_then_writes_renames_and_syncs_without_a_link() {
        let dir = tempfile::tempdir().expect("dir");
        let disk = Recording::default();
        assert_eq!(claim(&disk, dir.path(), "01A").expect("claim").id, "01A");
        assert_eq!(disk.ops(), expect(&["settings-device-id"], true));

        let disk = Recording::default();
        assert_eq!(claim(&disk, dir.path(), "01B").expect("adopt").id, "01A");
        assert_eq!(disk.ops(), expect(&["settings-device-id"], false));
    }

    #[test]
    fn an_empty_file_is_replaced_with_the_candidate() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(DEVICE_ID_FILE);
        fs::write(&path, b"").expect("empty file");
        assert_eq!(read_device_id(dir.path()).expect("read"), None);
        let disk = Recording::default();
        assert_eq!(claim(&disk, dir.path(), "01A").expect("recover").id, "01A");
        assert_eq!(
            disk.ops(),
            expect(
                &["settings-device-id", "settings-device-id.recovered"],
                true
            )
        );
        assert_eq!(fs::read_to_string(&path).expect("file"), "01A");
        assert_eq!(claim_device_id(dir.path(), "01B").expect("adopt").id, "01A");
    }

    /// The previous build recovered an empty file through a create-once
    /// name; a claim that finds the file still empty adopts that name's id
    /// and removes the name once the file holds it.
    #[test]
    fn an_empty_file_beside_a_previous_recovery_adopts_its_id() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join(DEVICE_ID_FILE);
        fs::write(&path, b"").expect("empty file");
        fs::write(dir.path().join(LEGACY_RECOVERED), b"01OLD").expect("recovered");
        assert_eq!(
            claim_device_id(dir.path(), "01A").expect("adopt").id,
            "01OLD"
        );
        assert_eq!(fs::read_to_string(&path).expect("file"), "01OLD");
        assert_eq!(entries(dir.path()), [DEVICE_ID_FILE, LOCK_FILE]);
    }

    /// A failed directory sync after the id is placed is reported, never an
    /// error: an error would make keeper-sync keep a different id.
    #[test]
    fn a_failed_directory_sync_after_placing_still_returns_the_placed_id() {
        let dir = tempfile::tempdir().expect("dir");
        let disk = Recording {
            fail_dir_sync: true,
            ..Recording::default()
        };
        let claimed = claim(&disk, dir.path(), "01A").expect("placed");
        assert_eq!(claimed.id, "01A");
        assert!(claimed.unsynced.is_some());
        assert_eq!(
            read_device_id(dir.path()).expect("read"),
            Some("01A".into())
        );
    }

    #[test]
    fn a_blank_candidate_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        for blank in ["", " ", "01A\n"] {
            assert!(claim_device_id(dir.path(), blank).is_err(), "{blank:?}");
        }
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn claim_and_read_refuse_symlinks_and_directories_atomically() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().expect("outside");
        let target = outside.path().join("outside-secret");
        fs::write(&target, "OUTSIDE-SECRET").expect("write target");

        // 1. Live symlink on settings-device-id.
        let dir = tempfile::tempdir().expect("live");
        symlink(&target, dir.path().join(DEVICE_ID_FILE)).expect("symlink");
        assert!(read_device_id(dir.path()).is_err());
        assert!(claim_device_id(dir.path(), "01NEW").is_err());
        assert_eq!(
            fs::read_to_string(&target).expect("untouched"),
            "OUTSIDE-SECRET"
        );

        // 2. Dangling symlink on settings-device-id.
        let dir = tempfile::tempdir().expect("dangling");
        symlink(
            outside.path().join("missing"),
            dir.path().join(DEVICE_ID_FILE),
        )
        .expect("dangling");
        assert!(read_device_id(dir.path()).is_err());
        assert!(claim_device_id(dir.path(), "01NEW").is_err());

        // 3. Symlink on lock file.
        let dir = tempfile::tempdir().expect("lock-link");
        symlink(&target, dir.path().join(LOCK_FILE)).expect("lock symlink");
        assert!(claim_device_id(dir.path(), "01NEW").is_err());
        assert_eq!(
            fs::read_to_string(&target).expect("untouched"),
            "OUTSIDE-SECRET"
        );

        // 4. Symlink on temporary file.
        let dir = tempfile::tempdir().expect("tmp-link");
        symlink(&target, dir.path().join(TEMPORARY)).expect("tmp symlink");
        assert!(claim_device_id(dir.path(), "01NEW").is_err());
        assert_eq!(
            fs::read_to_string(&target).expect("untouched"),
            "OUTSIDE-SECRET"
        );

        // 5. Symlink on legacy recovered file beside empty identity file.
        let dir = tempfile::tempdir().expect("recovered-link");
        fs::write(dir.path().join(DEVICE_ID_FILE), b"").expect("empty id");
        symlink(&target, dir.path().join(LEGACY_RECOVERED)).expect("recovered symlink");
        assert!(claim_device_id(dir.path(), "01NEW").is_err());

        // 6. Directory at settings-device-id.
        let dir = tempfile::tempdir().expect("dir-at-id");
        fs::create_dir(dir.path().join(DEVICE_ID_FILE)).expect("mkdir");
        assert!(read_device_id(dir.path()).is_err());
        assert!(claim_device_id(dir.path(), "01NEW").is_err());
    }
}
