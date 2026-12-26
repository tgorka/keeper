//! The side of a device that is not protected.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt as _;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::folder::{make, open_folder, sync, sync_name, LinkedFolder};
use super::settled::Settled;
use super::{
    plain_names, Closed, Content, Kept, Place, Reading, Refused, SmallFiles, MOST_CONTENT,
};

/// The plain name and the caller's bytes, nothing else. Nobody can build one
/// but [`super::install_plain`].
///
/// It does look whether a sealed file stands under the name. Only a device
/// that was protected has one, and there "nothing yet" would be a lie.
pub(super) struct Plain<S = Real> {
    pub(super) steps: S,
    settled: Settled,
}

impl Plain {
    pub(super) fn new() -> Self {
        Self::over(Real)
    }
}

impl SmallFiles for Plain {
    fn read(&self, place: &Place<'_>) -> Reading {
        self.answer(place).unwrap_or_else(Reading::Closed)
    }

    fn write(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
        self.put(place, content)
    }

    fn list(&self, path: &Path) -> Result<Vec<String>, Closed> {
        self.names(path)
    }

    fn remove(&self, place: &Place<'_>) -> Result<bool, Refused> {
        self.take_away(place)
    }
}

fn unreadable(error: impl Into<io::Error>) -> Closed {
    Closed::Unreadable(error.into().kind())
}

fn failed(error: io::Error) -> Refused {
    Refused::Failed(error.kind())
}

fn folder(path: &Path) -> Result<Option<OwnedFd>, Closed> {
    open_folder(path, LinkedFolder::Followed).map_err(unreadable)
}

fn entries(folder: &OwnedFd) -> io::Result<Vec<OsString>> {
    fs::Dir::read_from(folder)?
        .map(|entry| Ok(OsString::from_vec(entry?.file_name().to_bytes().to_vec())))
        .collect()
}

/// The plain file at `place`, with its mode; `None` says that nothing at all
/// stands there. It is judged once it is open: what stood there a moment ago
/// says nothing.
fn open(folder: &OwnedFd, place: &Place<'_>) -> Result<Option<(File, Mode)>, Closed> {
    let is_sealed = match fs::statat(folder, place.sealed(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => true,
        Err(Errno::NOENT) => false,
        Err(error) => return Err(unreadable(error)),
    };
    // Not through a link, which may lead to the very file that a write clears.
    // Not blocking, for a pipe under this name must not hold keeper up.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let opened = fs::openat(folder, place.file(), flags, Mode::empty());
    match opened {
        Err(Errno::NOENT) if is_sealed => Err(Closed::StillSealed),
        // In a folder that was removed nothing is "not there".
        Err(Errno::NOENT) => match fs::fstat(folder).map_err(unreadable)?.st_nlink {
            0 => Err(Closed::Unreadable(ErrorKind::NotFound)),
            _ => Ok(None),
        },
        _ if is_sealed => Err(Closed::Both),
        Err(Errno::LOOP) => Err(Closed::Unreadable(ErrorKind::InvalidData)),
        Err(error) => Err(unreadable(error)),
        Ok(file) => {
            let found = fs::fstat(&file).map_err(unreadable)?.st_mode;
            match FileType::from_raw_mode(found) {
                FileType::RegularFile => {
                    let mode = Mode::from_raw_mode(found & 0o777);
                    Ok(Some((file.into(), mode)))
                }
                _ => Err(Closed::Unreadable(ErrorKind::InvalidData)),
            }
        }
    }
}

/// The mode of what stands at `place`, which is read to its end: a file that
/// breaks off half way is not one to write over.
fn look(folder: &OwnedFd, place: &Place<'_>) -> Result<Option<Mode>, Closed> {
    let Some((mut file, mode)) = open(folder, place)? else {
        return Ok(None);
    };
    io::copy(&mut file, &mut io::sink()).map_err(unreadable)?;
    Ok(Some(mode))
}

/// The steps that change the disk, in the order a write takes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    MakeFolder,
    /// The folder that a new folder was made in.
    SyncParent,
    Clear,
    Create,
    Write,
    Sync,
    Rename,
    Remove,
    SyncFolder,
}

/// Takes each step, so that a test can end the process between any two.
pub(super) trait Steps {
    fn take<T>(&self, step: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T>;

    fn write(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        self.take(Step::Write, || file.write_all(bytes))
    }
}

pub(super) struct Real;

impl Steps for Real {
    fn take<T>(&self, _: Step, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        act()
    }
}

/// One change at a time in this process, however a folder is spelled. These
/// files are few and small.
static CHANGING: Mutex<()> = Mutex::new(());

impl<S: Steps> Plain<S> {
    pub(super) fn over(steps: S) -> Self {
        Self {
            steps,
            settled: Settled::default(),
        }
    }

    pub(super) fn answer(&self, place: &Place<'_>) -> Result<Reading, Closed> {
        let Some(folder) = folder(place.folder())? else {
            return Ok(Reading::Absent);
        };
        let mut found = open(&folder, place)?;
        let mut bytes = Vec::new();
        if let Some((file, _)) = &mut found {
            file.read_to_end(&mut bytes).map_err(unreadable)?;
        }
        let file = found.map(|(file, _)| file);
        self.settle(&folder, place.folder(), &place.path(), file.as_ref())
            .map_err(unreadable)?;
        Ok(match file {
            Some(_) => Reading::Open(Content::new(bytes)),
            None => Reading::Absent,
        })
    }

    /// Before anything is built on what was seen at `place`. That nothing is
    /// there may be news to the disk as well.
    fn settle(
        &self,
        folder: &OwnedFd,
        path: &Path,
        place: &Path,
        file: Option<&File>,
    ) -> io::Result<()> {
        self.settled.once(place, || {
            if let Some(file) = file {
                self.steps.take(Step::Sync, || file.sync_all())?;
            }
            self.steps.take(Step::SyncFolder, || sync(folder))
        })?;
        self.settle_name(path)
    }

    fn settle_name(&self, folder: &Path) -> io::Result<()> {
        self.settled.once(folder, || sync_name(&self.steps, folder))
    }

    pub(super) fn names(&self, path: &Path) -> Result<Vec<String>, Closed> {
        let Some(folder) = folder(path)? else {
            return Ok(Vec::new());
        };
        let names = entries(&folder).map(plain_names).map_err(unreadable)?;
        self.settle(&folder, path, &Settled::listing_of(path), None)
            .map_err(unreadable)?;
        Ok(names)
    }

    pub(super) fn put(&self, place: &Place<'_>, content: &[u8]) -> Result<Kept, Refused> {
        let _alone = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let steps = &self.steps;
        let (folder, before) = match folder(place.folder())? {
            Some(folder) => {
                let before = look(&folder, place)?;
                self.settle_name(place.folder()).map_err(failed)?;
                (folder, before)
            }
            None => {
                let made = make(steps, place.folder(), LinkedFolder::Followed);
                (made.map_err(failed)?, None)
            }
        };
        let change = self.settled.change(place.path());
        let beside = place.unfinished();
        clear(steps, &folder, &beside).map_err(failed)?;
        write_beside(steps, &folder, place, before, content)
            .and_then(|()| {
                steps.take(Step::Rename, || {
                    Ok(fs::renameat(&folder, &beside, &folder, place.file())?)
                })
            })
            .inspect_err(|_| {
                // Best effort: the next write clears it too.
                let _ = clear(steps, &folder, &beside);
            })
            .and_then(|()| steps.take(Step::SyncFolder, || sync(&folder)))
            .map_err(failed)?;
        change.kept();
        Ok(match content.len() > MOST_CONTENT {
            true => Kept::Beyond,
            false => Kept::Within,
        })
    }

    pub(super) fn take_away(&self, place: &Place<'_>) -> Result<bool, Refused> {
        let _alone = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(folder) = folder(place.folder())? else {
            return Ok(false);
        };
        if look(&folder, place)?.is_none() {
            // An earlier removal may have ended before its last step.
            self.settle(&folder, place.folder(), &place.path(), None)
                .map_err(failed)?;
            return Ok(false);
        }
        let change = self.settled.change(place.path());
        self.steps
            .take(Step::Remove, || {
                Ok(fs::unlinkat(&folder, place.file(), AtFlags::empty())?)
            })
            .and_then(|()| self.steps.take(Step::SyncFolder, || sync(&folder)))
            .map_err(failed)?;
        change.kept();
        Ok(true)
    }
}

/// Removes what an interrupted write left.
fn clear(steps: &impl Steps, folder: &OwnedFd, beside: &str) -> io::Result<()> {
    steps.take(Step::Clear, || {
        match fs::unlinkat(folder, beside, AtFlags::empty()) {
            Err(error) if error != Errno::NOENT => Err(error.into()),
            _ => Ok(()),
        }
    })
}

fn write_beside(
    steps: &impl Steps,
    folder: &OwnedFd,
    place: &Place<'_>,
    before: Option<Mode>,
    content: &[u8],
) -> io::Result<()> {
    let mut file = steps.take(Step::Create, || create(folder, place, before))?;
    steps.write(&mut file, content)?;
    steps.take(Step::Sync, || file.sync_all())
}

/// An empty file with the mode it is to have: the one of what stands there, or
/// for a new file what the process' mask leaves.
fn create(folder: &OwnedFd, place: &Place<'_>, before: Option<Mode>) -> io::Result<File> {
    let owners = Mode::RUSR | Mode::WUSR;
    let kept = match place.store().is_owners_alone() {
        true => Some(owners),
        false => before,
    };
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let new = kept.map_or(Mode::from_raw_mode(0o666), |_| owners);
    let file = fs::openat(folder, place.unfinished(), flags, new)?;
    if let Some(mode) = kept {
        fs::fchmod(&file, mode)?;
    }
    Ok(file.into())
}
