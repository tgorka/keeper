//! The real folder: an open directory handle. Every step is relative to the
//! handle, so a folder that is renamed or replaced on the way is not mixed up
//! with another. A symbolic link is never followed.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::folder::Folder;

/// A folder on the disk, held open.
#[derive(Debug)]
pub struct Dir(OwnedFd);

impl From<OwnedFd> for Dir {
    fn from(directory: OwnedFd) -> Self {
        Self(directory)
    }
}

impl Dir {
    pub fn open(path: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(Self(fs::open(path, flags, Mode::empty())?))
    }

    /// A regular file, or `None` where nothing stands.
    fn regular(&self, name: &str) -> io::Result<Option<File>> {
        // Not blocking, for a pipe under this name must not hold keeper up.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match fs::openat(&self.0, name, flags, Mode::empty()) {
            Ok(file) => file,
            Err(Errno::NOENT) if !self.is_gone()? => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if FileType::from_raw_mode(fs::fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a regular file",
            ));
        }
        Ok(Some(file.into()))
    }

    /// Whether the folder was removed while it was held open. Then nothing in
    /// it is "not there": the folder itself is gone.
    fn is_gone(&self) -> io::Result<bool> {
        Ok(fs::fstat(&self.0)?.st_nlink == 0)
    }
}

impl Folder for Dir {
    type New = File;

    fn names(&self) -> io::Result<Vec<OsString>> {
        if self.is_gone()? {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mut names = Vec::new();
        for entry in fs::Dir::read_from(&self.0)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(name).to_os_string());
            }
        }
        Ok(names)
    }

    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        let Some(file) = self.regular(name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(u64::try_from(most).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn create(&self, name: &str) -> io::Result<File> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        Ok(fs::openat(&self.0, name, flags, mode)?.into())
    }

    fn write(&self, new: &mut File, bytes: &[u8]) -> io::Result<()> {
        new.write_all(bytes)
    }

    /// `sync_all`, because on Apple's systems it asks the drive to empty its
    /// cache, which `fsync` alone does not.
    fn sync(&self, new: File) -> io::Result<()> {
        new.sync_all()
    }

    fn sync_file(&self, name: &str) -> io::Result<bool> {
        match self.regular(name)? {
            Some(file) => file.sync_all().map(|()| true),
            None => Ok(false),
        }
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        Ok(fs::renameat(&self.0, from, &self.0, to)?)
    }

    fn remove(&self, name: &str) -> io::Result<bool> {
        match fs::unlinkat(&self.0, name, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn sync_folder(&self) -> io::Result<()> {
        File::from(self.0.try_clone()?).sync_all()
    }
}
