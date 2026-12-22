//! The disk, blocking (CO/AD-13 "never over someone's work"): every folder
//! below the drive's root is opened by descriptor without following a
//! symbolic link, and a file is written as a temp beside it
//! (`.keeper.<hex>.tmp`, which no drive uploads), synced, then put in place
//! in one step — exchanged with the file keeper wrote last, or renamed onto a
//! name nobody holds. When what came back from the exchange is not what
//! keeper wrote last, the two are exchanged back and the person's edit stands.
//! Whatever fails, the temp is removed.
//!
//! Run it off the runtime's workers. Where there is no `openat` family the
//! answer is [`std::io::ErrorKind::Unsupported`].

use sha2::{Digest, Sha256};

/// The SHA-256 of `bytes`, hex.
#[must_use]
pub fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// What a test does to a target before keeper's exchange.
#[cfg(test)]
pub type BeforeSwap = std::sync::Arc<dyn Fn(&std::path::Path) + Send + Sync>;

/// What a test does at the disk: something before an exchange, a write that
/// fails. Nothing outside tests.
#[derive(Clone, Default)]
pub struct Hooks {
    /// Runs with the target's path after the temp is synced and before it
    /// is exchanged.
    #[cfg(test)]
    pub before_swap: Option<BeforeSwap>,
    /// The temp's write fails, as on a full disk.
    #[cfg(test)]
    pub fail_write: bool,
    /// Every temp's write after this many fails ([`Hooks::writes`] counts).
    #[cfg(test)]
    pub fail_after: Option<usize>,
    /// The temps written so far, across clones.
    #[cfg(test)]
    pub writes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// The file system has no exchange, as exFAT.
    #[cfg(test)]
    pub no_exchange: bool,
}

/// How an exchange ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swapped {
    /// The file is keeper's new bytes.
    Done,
    /// The file was not what keeper wrote last: it stands, untouched.
    Theirs,
}

/// A temp's name beside a target: random enough that two writers never
/// meet, and `O_EXCL` makes sure.
pub(crate) fn temp_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let seed = format!(
        "{}-{now}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let digest = Sha256::digest(seed.as_bytes());
    format!(".keeper.{}.tmp", hex::encode(&digest[..8]))
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::{self, Read as _, Write as _};
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::{Path, PathBuf};

    use rustix::fs::{self as fs, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    use super::{sha, temp_name, Hooks, Swapped};

    const DIR: OFlags = OFlags::DIRECTORY
        .union(OFlags::RDONLY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    /// A folder, open, and its path for what is said of it.
    pub struct Folder {
        fd: OwnedFd,
        path: PathBuf,
    }

    impl Folder {
        /// The drive's root. The root itself may be a link the person made;
        /// nothing below it is followed.
        pub fn root(path: &Path) -> io::Result<Self> {
            let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC;
            let fd = fs::openat(fs::CWD, path, flags, Mode::empty())?;
            Ok(Self {
                fd,
                path: path.to_owned(),
            })
        }

        #[must_use]
        pub fn path(&self) -> &Path {
            &self.path
        }

        /// The folder at `relative` below this one, each step opened without
        /// following a link; made where missing when `make`.
        pub fn open(&self, relative: &str, make: bool) -> io::Result<Self> {
            let segments = keeper_paths::plain_segments(relative).map_err(|refusal| {
                io::Error::new(io::ErrorKind::InvalidInput, refusal.to_string())
            })?;
            let mut fd = self.fd.try_clone()?;
            let mut path = self.path.clone();
            for segment in segments {
                let next = match fs::openat(&fd, segment, DIR, Mode::empty()) {
                    Err(Errno::NOENT) if make => {
                        match fs::mkdirat(&fd, segment, Mode::from_raw_mode(0o755)) {
                            Ok(()) | Err(Errno::EXIST) => {}
                            Err(error) => return Err(error.into()),
                        }
                        fs::openat(&fd, segment, DIR, Mode::empty())?
                    }
                    other => other?,
                };
                fd = next;
                path.push(segment);
            }
            Ok(Self { fd, path })
        }

        /// Make the folder `name` here; `false` when the name is taken.
        pub fn make(&self, name: &str) -> io::Result<bool> {
            match fs::mkdirat(&self.fd, name, Mode::from_raw_mode(0o755)) {
                Ok(()) => Ok(true),
                Err(Errno::EXIST) => Ok(false),
                Err(error) => Err(error.into()),
            }
        }

        /// Remove the folder `name` here and what is in it, never following
        /// a link: only a session keeper has just begun to make.
        pub fn remove_tree(&self, name: &str) -> io::Result<()> {
            let inner = self.open(name, false)?;
            let fd = fs::openat(&inner.fd, ".", DIR, Mode::empty())?;
            let mut names = Vec::new();
            for entry in fs::Dir::read_from(&fd)? {
                let entry = entry?;
                if let Ok(child) = entry.file_name().to_str() {
                    if child != "." && child != ".." {
                        names.push((child.to_owned(), entry.file_type()));
                    }
                }
            }
            for (child, kind) in names {
                let kind = match kind {
                    FileType::Unknown => FileType::from_raw_mode(
                        fs::statat(&inner.fd, child.as_str(), AtFlags::SYMLINK_NOFOLLOW)?.st_mode,
                    ),
                    kind => kind,
                };
                if kind == FileType::Directory {
                    inner.remove_tree(&child)?;
                } else {
                    fs::unlinkat(&inner.fd, child.as_str(), AtFlags::empty())?;
                }
            }
            fs::unlinkat(&self.fd, name, AtFlags::REMOVEDIR)?;
            Ok(())
        }

        /// The names of the folders here that are folders, not links.
        pub fn folders(&self) -> io::Result<Vec<String>> {
            let fd = fs::openat(&self.fd, ".", DIR, Mode::empty())?;
            let mut names = Vec::new();
            for entry in fs::Dir::read_from(&fd)? {
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else {
                    continue;
                };
                if name == "." || name == ".." {
                    continue;
                }
                let kind = match entry.file_type() {
                    FileType::Unknown => {
                        let stat = fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
                        FileType::from_raw_mode(stat.st_mode)
                    }
                    kind => kind,
                };
                if kind == FileType::Directory {
                    names.push(name.to_owned());
                }
            }
            Ok(names)
        }

        /// The bytes of the regular file `name` here; `None` when there is
        /// none. A link, or anything but a file, is an error.
        pub fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
            let fd = match fs::openat(&self.fd, name, flags, Mode::empty()) {
                Err(Errno::NOENT) => return Ok(None),
                other => other?,
            };
            if FileType::from_raw_mode(fs::fstat(&fd)?.st_mode) != FileType::RegularFile {
                return Err(io::Error::other(format!("{name} is not a file")));
            }
            let mut bytes = Vec::new();
            File::from(fd).read_to_end(&mut bytes)?;
            Ok(Some(bytes))
        }

        /// A temp beside the targets, holding `bytes`, synced.
        fn temp(&self, bytes: &[u8], hooks: &Hooks) -> io::Result<String> {
            let name = temp_name();
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let fd = fs::openat(&self.fd, name.as_str(), flags, Mode::from_raw_mode(0o644))?;
            let written = (|| {
                #[cfg(test)]
                {
                    let n = hooks
                        .writes
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if hooks.fail_write || hooks.fail_after.is_some_and(|after| n >= after) {
                        return Err(io::Error::other("no space left on the device (a test's)"));
                    }
                }
                let _ = hooks;
                let mut file = File::from(fd);
                file.write_all(bytes)?;
                file.sync_all()
            })();
            match written {
                Ok(()) => Ok(name),
                Err(error) => {
                    self.remove(&name);
                    Err(error)
                }
            }
        }

        fn remove(&self, name: &str) {
            if let Err(error) = fs::unlinkat(&self.fd, name, AtFlags::empty()) {
                tracing::warn!(%error, "companion: a temp file could not be removed");
            }
        }

        fn sync(&self) {
            // What a crash may lose here is a name, not bytes: best effort.
            let _ = fs::fsync(self.fd.as_fd());
        }

        /// Write `bytes` as the file `name`, which nobody holds; `false`, and
        /// nothing written, when the name is taken.
        pub fn create(&self, name: &str, bytes: &[u8], hooks: &Hooks) -> io::Result<bool> {
            let temp = self.temp(bytes, hooks)?;
            let placed = no_replace(&self.fd, &temp, name);
            match placed {
                Ok(()) => {
                    self.sync();
                    Ok(true)
                }
                Err(error) => {
                    self.remove(&temp);
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        Ok(false)
                    } else {
                        Err(error)
                    }
                }
            }
        }

        /// Put `bytes` in place of the file `name`, only while it holds what
        /// keeper wrote last (`ours`, its SHA-256).
        pub fn replace(
            &self,
            name: &str,
            bytes: &[u8],
            ours: &str,
            hooks: &Hooks,
        ) -> io::Result<Swapped> {
            let temp = self.temp(bytes, hooks)?;
            #[cfg(test)]
            if let Some(before) = &hooks.before_swap {
                before(&self.path.join(name));
            }
            #[cfg(test)]
            let exchanged = if hooks.no_exchange {
                Err(io::ErrorKind::Unsupported.into())
            } else {
                exchange(&self.fd, &temp, name)
            };
            #[cfg(not(test))]
            let exchanged = exchange(&self.fd, &temp, name);
            match exchanged {
                Ok(()) => {}
                Err(error) if unsupported(&error) => {
                    // No exchange on this file system: look, then rename. A
                    // write between the two is lost; it is the one race left.
                    let theirs = match self.read(name) {
                        Ok(now) => now.is_none_or(|now| sha(&now) != ours),
                        Err(error) => {
                            self.remove(&temp);
                            return Err(error);
                        }
                    };
                    if theirs {
                        self.remove(&temp);
                        return Ok(Swapped::Theirs);
                    }
                    if let Err(error) = fs::renameat(&self.fd, temp.as_str(), &self.fd, name) {
                        self.remove(&temp);
                        return Err(error.into());
                    }
                    self.sync();
                    return Ok(Swapped::Done);
                }
                Err(error) => {
                    self.remove(&temp);
                    return Err(error);
                }
            }
            // The temp's name now holds what the file held.
            match self.read(&temp) {
                Ok(Some(was)) if sha(&was) == ours => {
                    self.remove(&temp);
                    self.sync();
                    Ok(Swapped::Done)
                }
                Ok(_) => self.swap_back(&temp, name).map(|()| Swapped::Theirs),
                Err(error) => {
                    self.swap_back(&temp, name)?;
                    Err(error)
                }
            }
        }

        /// Exchange back what [`Folder::replace`] exchanged, and remove
        /// keeper's bytes. Should that fail, the person's bytes stay under
        /// the temp's name rather than be removed.
        fn swap_back(&self, temp: &str, name: &str) -> io::Result<()> {
            match exchange(&self.fd, temp, name) {
                Ok(()) => {
                    self.remove(temp);
                    self.sync();
                    Ok(())
                }
                Err(error) => {
                    tracing::error!(%error, "companion: an edit could not be put back; it is kept beside the conversation");
                    Err(error)
                }
            }
        }
    }

    fn unsupported(error: &io::Error) -> bool {
        matches!(
            error.raw_os_error().map(Errno::from_raw_os_error),
            Some(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS)
        ) || error.kind() == io::ErrorKind::Unsupported
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    fn exchange(dir: &OwnedFd, from: &str, to: &str) -> io::Result<()> {
        fs::renameat_with(dir, from, dir, to, fs::RenameFlags::EXCHANGE).map_err(Into::into)
    }

    /// Where the file system has no rename that refuses a taken name (NFS,
    /// FUSE), a link, which never replaces one.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    fn no_replace(dir: &OwnedFd, from: &str, to: &str) -> io::Result<()> {
        match fs::renameat_with(dir, from, dir, to, fs::RenameFlags::NOREPLACE) {
            Ok(()) => Ok(()),
            Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => link_then_drop(dir, from, to),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    fn exchange(_dir: &OwnedFd, _from: &str, _to: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    fn no_replace(dir: &OwnedFd, from: &str, to: &str) -> io::Result<()> {
        link_then_drop(dir, from, to)
    }

    /// A hard link never replaces a name: link, then drop the temp's. The
    /// file is in place once the link is; a temp name left over is said.
    fn link_then_drop(dir: &OwnedFd, from: &str, to: &str) -> io::Result<()> {
        fs::linkat(dir, from, dir, to, AtFlags::empty())?;
        if let Err(error) = fs::unlinkat(dir, from, AtFlags::empty()) {
            tracing::warn!(%error, "companion: a temp file's name could not be removed");
        }
        Ok(())
    }
}

#[cfg(unix)]
pub use unix::Folder;

/// Where there is no `openat` family, nothing is written.
#[cfg(not(unix))]
pub struct Folder(std::path::PathBuf);

#[cfg(not(unix))]
use std::{io, path::Path};

#[cfg(not(unix))]
impl Folder {
    fn no<T>() -> io::Result<T> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "conversations are written only where folders open without following links",
        ))
    }
    pub fn root(_path: &Path) -> io::Result<Self> {
        Self::no()
    }
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn open(&self, _relative: &str, _make: bool) -> io::Result<Self> {
        Self::no()
    }
    pub fn make(&self, _name: &str) -> io::Result<bool> {
        Self::no()
    }
    pub fn remove_tree(&self, _name: &str) -> io::Result<()> {
        Self::no()
    }
    pub fn folders(&self) -> io::Result<Vec<String>> {
        Self::no()
    }
    pub fn read(&self, _name: &str) -> io::Result<Option<Vec<u8>>> {
        Self::no()
    }
    pub fn create(&self, _name: &str, _bytes: &[u8], _hooks: &Hooks) -> io::Result<bool> {
        Self::no()
    }
    pub fn replace(
        &self,
        _name: &str,
        _bytes: &[u8],
        _ours: &str,
        _hooks: &Hooks,
    ) -> io::Result<Swapped> {
        Self::no()
    }
}
