//! The seam to the disk: one folder and the few steps this crate takes in it.
//! Everything that is written goes through here, step by step, so that a test
//! can end the process between any two of them.

use std::ffi::OsString;
use std::io;

/// One folder. A name is always a single segment, never a path.
pub trait Folder {
    /// A file that is being made and is not synced yet.
    type New;

    /// Everything that stands in the folder.
    fn names(&self) -> io::Result<Vec<OsString>>;

    /// At most `most` bytes of a regular file. `None` says that nothing stands
    /// under this name, and is never the answer to any other failure.
    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>>;

    /// Makes an empty file. Fails when anything stands under this name.
    fn create(&self, name: &str) -> io::Result<Self::New>;

    /// Writes all of `bytes`.
    fn write(&self, new: &mut Self::New, bytes: &[u8]) -> io::Result<()>;

    /// Returns when the bytes are on the disk.
    fn sync(&self, new: Self::New) -> io::Result<()>;

    /// Returns when the bytes of a file that stands there are on the disk;
    /// `false` says that there was none.
    fn sync_file(&self, name: &str) -> io::Result<bool>;

    /// Puts `from` in the place of `to`, whether something stands there or not.
    fn rename(&self, from: &str, to: &str) -> io::Result<()>;

    /// Removes a file; `false` says that there was none.
    fn remove(&self, name: &str) -> io::Result<bool>;

    /// Returns when names made, changed and removed before are on the disk.
    fn sync_folder(&self) -> io::Result<()>;
}

impl<F: Folder> Folder for &F {
    type New = F::New;

    fn names(&self) -> io::Result<Vec<OsString>> {
        (**self).names()
    }

    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        (**self).read(name, most)
    }

    fn create(&self, name: &str) -> io::Result<Self::New> {
        (**self).create(name)
    }

    fn write(&self, new: &mut Self::New, bytes: &[u8]) -> io::Result<()> {
        (**self).write(new, bytes)
    }

    fn sync(&self, new: Self::New) -> io::Result<()> {
        (**self).sync(new)
    }

    fn sync_file(&self, name: &str) -> io::Result<bool> {
        (**self).sync_file(name)
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        (**self).rename(from, to)
    }

    fn remove(&self, name: &str) -> io::Result<bool> {
        (**self).remove(name)
    }

    fn sync_folder(&self) -> io::Result<()> {
        (**self).sync_folder()
    }
}

/// The ending of a file that is being written. One that is found is an
/// interrupted write: never read, removed by the next write (paragraph 50).
pub(crate) const UNFINISHED: &str = ".new";

/// Writes a file beside its place and syncs it.
pub(crate) fn write_beside<F: Folder>(folder: &F, name: &str, bytes: &[u8]) -> io::Result<()> {
    folder.remove(name)?;
    let mut new = folder.create(name)?;
    folder.write(&mut new, bytes)?;
    folder.sync(new)
}

/// Makes what is seen under `name` count as written.
///
/// A process that ended between a rename and the sync of the folder leaves a
/// file that the next process sees and that a power cut still takes back. So
/// before anything durable is built on a file that was only read, this comes
/// first.
pub(crate) fn settle<F: Folder>(folder: &F, name: &str) -> io::Result<()> {
    folder.sync_file(name)?;
    folder.sync_folder()
}

/// Whether something stands under `name`, readable or not.
pub(crate) fn stands<F: Folder>(folder: &F, name: &str) -> io::Result<bool> {
    Ok(folder.names()?.iter().any(|other| other == name))
}
