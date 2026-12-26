//! Folders, held open. A file is reached from the folder that was opened, so
//! one that is renamed or replaced on the way is not mixed up with another.
//! Both sides of the port open and make theirs here.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{self, Mode, OFlags};
use rustix::io::Errno;

use super::plain::{Real, Step, Steps};

/// Whether the folder itself may be a symbolic link. What leads to it may
/// always hold some.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedFolder {
    Followed,
    Refused,
}

/// The folder at `path`; `None` says that it is not there.
///
/// That is said only where the way to it was walked: the nearest folder above
/// it opens, and in it the next name on the way does not stand. A link on the
/// way that leads nowhere, to a disk that is away perhaps, is an error.
///
/// # Errors
///
/// The folder is not open, and nobody can tell whether it is there.
pub fn open_folder(path: &Path, linked: LinkedFolder) -> io::Result<Option<OwnedFd>> {
    let path = &bare(path);
    match open(path, linked) {
        Err(Errno::NOENT) if is_missing(path) => Ok(None),
        // Another thread may have made it since.
        Err(Errno::NOENT) => Ok(Some(open(path, linked)?)),
        opened => Ok(Some(opened?)),
    }
}

/// The folder at `path`, made where there is none, with every folder on the
/// way to it. Each one made is on the disk, by its name, when this returns.
///
/// # Errors
///
/// It could not be opened or made.
pub fn make_folder(path: &Path, linked: LinkedFolder) -> io::Result<OwnedFd> {
    make(&Real, path, linked)
}

pub(super) fn make(steps: &impl Steps, path: &Path, linked: LinkedFolder) -> io::Result<OwnedFd> {
    let path = &bare(path);
    match open(path, linked) {
        Err(Errno::NOENT) => {}
        opened => return Ok(opened?),
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::NotFound.into());
    };
    let above = match open(parent, LinkedFolder::Followed) {
        // Whoever made it may have ended before its name was on the disk.
        Ok(above) => {
            sync_name(steps, parent)?;
            above
        }
        Err(Errno::NOENT) => make(steps, parent, LinkedFolder::Followed)?,
        Err(error) => return Err(error.into()),
    };
    steps.take(Step::MakeFolder, || {
        match fs::mkdirat(&above, name, Mode::RWXU | Mode::RWXG | Mode::RWXO) {
            Err(error) if error != Errno::EXIST => Err(error.into()),
            _ => Ok(()),
        }
    })?;
    steps.take(Step::SyncParent, || sync(&above))?;
    Ok(fs::openat(&above, name, flags(linked), Mode::empty())?)
}

/// Returns when the name of the folder at `path` is on the disk. The folder
/// above it may be one that this program cannot open; then it made nothing
/// there either.
///
/// # Errors
///
/// The sync failed.
pub fn settle_folder(path: &Path) -> io::Result<()> {
    sync_name(&Real, path)
}

pub(super) fn sync_name(steps: &impl Steps, path: &Path) -> io::Result<()> {
    let Some(above) = path.parent() else {
        return Ok(());
    };
    match open(above, LinkedFolder::Followed) {
        Err(Errno::ACCESS | Errno::PERM) => Ok(()),
        above => {
            let above = above?;
            steps.take(Step::SyncParent, || sync(&above))
        }
    }
}

/// Returns when names made, changed and removed in it before are on the disk.
pub(super) fn sync(folder: &OwnedFd) -> io::Result<()> {
    // `sync_all`, because on Apple's systems it asks the drive to empty its
    // cache, which `fsync` alone does not.
    std::fs::File::from(folder.try_clone()?).sync_all()
}

fn flags(linked: LinkedFolder) -> OFlags {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    match linked {
        LinkedFolder::Followed => flags,
        LinkedFolder::Refused => flags | OFlags::NOFOLLOW,
    }
}

/// `path` without a `/` or `/.` at its end: with one the system follows a last
/// link, whatever it was asked, and looks behind it instead of at it.
fn bare(path: &Path) -> PathBuf {
    path.components().collect()
}

fn open(path: &Path, linked: LinkedFolder) -> Result<OwnedFd, Errno> {
    let path = match path.as_os_str().is_empty() {
        true => Path::new("."),
        false => path,
    };
    fs::open(path, flags(linked), Mode::empty())
}

/// Whether nothing at all stands at `path`, and what is above it is there.
fn is_missing(path: &Path) -> bool {
    if !matches!(fs::lstat(path), Err(Errno::NOENT)) {
        return false;
    }
    path.parent()
        .is_some_and(|parent| match open(parent, LinkedFolder::Followed) {
            Ok(_) => true,
            Err(Errno::NOENT) => is_missing(parent),
            Err(_) => false,
        })
}
