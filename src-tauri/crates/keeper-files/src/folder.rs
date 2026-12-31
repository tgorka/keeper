//! A drive's folder as keeper holds it (119.2): an open directory handle and
//! the folder's own identity.
//!
//! A path proves nothing about which directory it names: a disk unplugged
//! leaves an empty mount point, a folder renamed aside can have an empty one
//! put in its place, and a directory removed and made again can come back
//! with the same `(st_dev, st_ino)`. So when a drive's folder is chosen,
//! keeper writes a **generation** — a random ULID — into the folder itself
//! (`.keeper-sync/folder.<key>.json`, beside the AD-48 volume marker, and
//! never sent: the walk skips `.keeper-sync`), and records the same
//! generation in its store. A folder is the drive's only while the two agree.
//!
//! The check and the walk that follows it read through one handle
//! ([`DirHandle`]): on unix the marker is opened relative to the folder's
//! directory descriptor and every listing below it is too (`openat`,
//! `fstatat`, never following a symlink), so a folder replaced between the
//! check and the walk is not the one walked.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use keeper_folder::stability::FileSample;
use keeper_folder::volume::MARKER_DIR;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The largest marker keeper reads; a bigger file is not one it wrote.
const MARKER_LIMIT: u64 = 4096;

/// The name a copy is written under, beside where it goes, before it takes
/// that name: keeper's own, and never sent (every walk excludes `*.part`).
fn copy_temp_name() -> OsString {
    OsString::from(format!(".keeper-{}.part", ulid::Ulid::new()))
}

/// What a test makes of this thread's file system calls: a volume without
/// a no-clobber rename or hard links (exFAT), a look at a copy before it
/// takes its name, and which directories were flushed.
#[cfg(test)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) mod seam {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};

    /// A look at a copy's name, given its path.
    pub(crate) type Look = Box<dyn Fn(&Path)>;

    thread_local! {
        /// No rename here can refuse a taken name.
        pub(crate) static NO_CLOBBER: Cell<bool> = const { Cell::new(false) };
        /// No hard link can be made here.
        pub(crate) static NO_LINK: Cell<bool> = const { Cell::new(false) };
        /// A program serves the volumes, and nothing proves what they hold.
        pub(crate) static SERVED: Cell<bool> = const { Cell::new(false) };
        /// Runs once a copy's bytes are written and flushed, before they
        /// take their name; given the name's path.
        pub(crate) static MID_COPY: RefCell<Option<Look>> = const { RefCell::new(None) };
        /// Runs right after hard-linking in `link_and_unlink`, before unlinking
        /// the source; given the source path.
        #[cfg(unix)]
        pub(crate) static AFTER_LINK: RefCell<Option<Look>> = const { RefCell::new(None) };
        /// Makes the unlink half of `link_and_unlink` fail with PermissionDenied.
        #[cfg(unix)]
        pub(crate) static FAIL_UNLINK: Cell<bool> = const { Cell::new(false) };
        /// Each directory flushed, in order.
        pub(crate) static DIR_SYNCS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
        /// A rename into a directory at or below this path from one outside
        /// it crosses devices (EXDEV), as between two mounts.
        pub(crate) static CROSS_INTO: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// The error a rename from `from` into `to` meets: EXDEV across the
    /// [`CROSS_INTO`] boundary.
    pub(crate) fn crossing(from: &Path, to: &Path) -> std::io::Result<()> {
        CROSS_INTO.with(|cross| match cross.borrow().as_deref() {
            Some(apart) if to.starts_with(apart) && !from.starts_with(apart) => {
                Err(std::io::ErrorKind::CrossesDevices.into())
            }
            _ => Ok(()),
        })
    }

    pub(crate) fn no_clobber() -> bool {
        NO_CLOBBER.with(Cell::get)
    }

    pub(crate) fn no_link() -> bool {
        NO_LINK.with(Cell::get)
    }

    pub(crate) fn mid_copy(target: &Path) {
        MID_COPY.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook(target);
            }
        });
    }

    #[cfg(unix)]
    pub(crate) fn after_link(source: &Path) {
        AFTER_LINK.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook(source);
            }
        });
    }

    #[cfg(unix)]
    pub(crate) fn fail_unlink() -> bool {
        FAIL_UNLINK.with(Cell::get)
    }

    pub(crate) fn synced(dir: &Path) {
        DIR_SYNCS.with(|syncs| syncs.borrow_mut().push(dir.to_path_buf()));
    }
}

/// What an entry of a listed directory is (never through a symlink).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// One entry of a listed directory.
pub(crate) struct Item {
    pub(crate) name: OsString,
    pub(crate) kind: ItemKind,
    /// A regular file's identity when it was listed.
    pub(crate) sample: Option<FileSample>,
    /// The device it is on, and its inode there.
    pub(crate) dev: u64,
    pub(crate) ino: u64,
    /// Its status change time (ns since the epoch).
    pub(crate) ctime_ns: i128,
}

/// A folder keeper may not list, as its parent lists it: which folder it
/// is, when a name was last put into it or taken out of it, and whether
/// this user may put a name into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FolderStamp {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
    pub(crate) ctime_ns: i128,
    /// This user may write and search it: a file can be moved into it.
    pub(crate) writable: bool,
}

/// What the folder's own marker says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marker {
    /// The generation keeper wrote here, and the identity of the marker
    /// file that carries it ([`identity_of`]).
    Here {
        generation: String,
        identity: String,
    },
    /// No marker: not a folder keeper bound (or one whose marker went).
    Missing,
    /// Access to the marker or its folder was refused by the system.
    Denied,
    /// A marker that cannot be read or parsed: never taken as either.
    Unreadable,
}

/// The identity of a marker file: its inode and, where the platform keeps
/// one, its birth time. A rename keeps both, so a folder renamed aside and
/// back is still the one bound; a copy or a restore of the folder makes a
/// new marker file, and so a new identity, even when it carries the same
/// generation.
fn identity_of(meta: &std::fs::Metadata) -> String {
    let born = meta
        .created()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(|| "-".to_owned(), |since| since.as_nanos().to_string());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        format!("ino {} born {born}", meta.ino())
    }
    #[cfg(not(unix))]
    {
        format!("born {born}")
    }
}

/// Whether `name` is keeper's own folder (`.keeper-sync`) under any case:
/// on a case-insensitive disk `.Keeper-Sync` is the same folder.
pub(crate) fn is_marker_dir(name: &str) -> bool {
    keeper_paths::names::name_fold(name) == keeper_paths::names::name_fold(MARKER_DIR)
}

/// What the open marker `file` says.
fn marker_of(file: std::fs::File) -> Marker {
    let Ok(meta) = file.metadata() else {
        return Marker::Unreadable;
    };
    if !meta.is_file() {
        return Marker::Unreadable;
    }
    let mut bytes = Vec::new();
    if file.take(MARKER_LIMIT).read_to_end(&mut bytes).is_err() {
        return Marker::Unreadable;
    }
    match parse_marker(&bytes) {
        Some(generation) => Marker::Here {
            generation,
            identity: identity_of(&meta),
        },
        None => Marker::Unreadable,
    }
}

#[derive(Serialize, Deserialize)]
struct MarkerFile {
    generation: String,
}

/// The marker's file name for one drive of one domain: two drives sharing a
/// folder never overwrite each other's generation.
pub(crate) fn marker_name(server: &str, domain: &str, drive: &str) -> String {
    let digest = Sha256::digest(format!("{server}\n{domain}\n{drive}").as_bytes());
    let short = digest.get(..8).unwrap_or_default();
    format!("folder.{}.json", hex::encode(short))
}

/// Publish `generation` as `folder`'s marker `name`: staged beside it,
/// flushed, then renamed over it, so a reader sees the old marker or the
/// new one and never half of one.
pub(crate) fn write_marker(folder: &Path, name: &str, generation: &str) -> io::Result<()> {
    let dir = folder.join(MARKER_DIR);
    std::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec(&MarkerFile {
        generation: generation.to_owned(),
    })
    .map_err(io::Error::other)?;
    let staged = dir.join(format!("{name}.{}.tmp", ulid::Ulid::new()));
    let written = (|| {
        let mut file = std::fs::File::create_new(&staged)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&staged, dir.join(name))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
        return written;
    }
    // Its name as well, before the store goes by it: that one may be on another disk, and a stop
    // of the system that took the name from this one would leave the folder unproven for good.
    for dir in [dir.as_path(), folder] {
        if let Err(error) = crate::local::sync_dir(dir) {
            // Not every volume can: the folder is bound all the same.
            tracing::debug!(%error, "files: a folder's marker was not flushed with its name");
        }
    }
    Ok(())
}

fn parse_marker(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<MarkerFile>(bytes)
        .ok()
        .map(|marker| marker.generation)
        .filter(|generation| !generation.is_empty())
}

/// An open directory: what a walk lists and a marker is read through.
pub(crate) struct DirHandle {
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
    path: PathBuf,
}

/// `faccessat` by the effective ids. Bionic refuses `AT_EACCESS` (an app
/// never runs with an effective uid other than its real one, so the plain
/// check is the same question there), and rustix does not offer it.
#[cfg(all(unix, not(target_os = "android")))]
const BY_EFFECTIVE_IDS: rustix::fs::AtFlags = rustix::fs::AtFlags::EACCESS;
#[cfg(target_os = "android")]
const BY_EFFECTIVE_IDS: rustix::fs::AtFlags = rustix::fs::AtFlags::empty();

#[cfg(unix)]
impl DirHandle {
    /// Open `path` as a directory (following a symlink the person chose).
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        use rustix::fs::{openat, Mode, OFlags, CWD};
        let fd = openat(
            CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            fd,
            path: path.to_path_buf(),
        })
    }

    /// The directory `name` inside this one, never through a symlink.
    pub(crate) fn child(&self, name: &OsStr) -> io::Result<Self> {
        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            fd,
            path: self.path.join(name),
        })
    }

    /// The directory `name` inside this one, made first when nothing is
    /// there, never through a symlink: a link at `name` is refused, not
    /// followed.
    pub(crate) fn child_or_make(&self, name: &OsStr) -> io::Result<Self> {
        use rustix::fs::{mkdirat, Mode};
        match mkdirat(&self.fd, name, Mode::from_raw_mode(0o777)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => self.child(name),
            Err(error) => Err(error.into()),
        }
    }

    /// The regular file `name` here, opened to read and write and made when
    /// it is not there, never through a symlink and never truncated: the
    /// bytes already in it are a resume point.
    pub(crate) fn open_resume(&self, name: &OsStr) -> io::Result<std::fs::File> {
        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?;
        let file = std::fs::File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        Ok(file)
    }

    /// This directory's entries, each stat'ed without following a link;
    /// `true` beside them when one could not be read.
    pub(crate) fn items(&self) -> io::Result<(Vec<Item>, bool)> {
        let (items, incomplete, _) = self.items_detailed()?;
        Ok((items, incomplete))
    }

    /// [`Self::items`] together with the first non-`NotFound` error that left
    /// the listing partial, so a directory that opened without search rights
    /// (`0444`) is distinguished from an entry that vanished mid-walk.
    pub(crate) fn items_detailed(&self) -> io::Result<(Vec<Item>, bool, Option<io::Error>)> {
        use std::os::unix::ffi::OsStrExt as _;

        use rustix::fs::{statat, AtFlags, Dir};
        let mut items = Vec::new();
        let mut incomplete = false;
        let mut fault: Option<io::Error> = None;
        for entry in Dir::read_from(&self.fd)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    incomplete = true;
                    if error != rustix::io::Errno::NOENT {
                        fault.get_or_insert_with(|| error.into());
                    }
                    continue;
                }
            };
            let name = entry.file_name();
            if name == c"." || name == c".." {
                continue;
            }
            match statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => {
                    #[cfg_attr(not(test), allow(unused_mut))]
                    let mut item =
                        item_of(OsStr::from_bytes(name.to_bytes()).to_os_string(), &stat);
                    #[cfg(test)]
                    {
                        item.dev = crate::local::held::effective_dev(
                            &self.path.join(&item.name),
                            item.dev,
                        );
                    }
                    items.push(item);
                }
                Err(error) => {
                    incomplete = true;
                    if error != rustix::io::Errno::NOENT {
                        fault.get_or_insert_with(|| error.into());
                    }
                }
            }
        }
        Ok((items, incomplete, fault))
    }

    /// The device and identity of the regular file `name` in this
    /// directory, stat'ed without following a link; `None` when it is
    /// anything else.
    pub(crate) fn file(&self, name: &OsStr) -> io::Result<Option<(u64, FileSample)>> {
        use rustix::fs::{statat, AtFlags};
        let stat = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let item = item_of(OsString::new(), &stat);
        #[cfg(test)]
        let dev = crate::local::held::effective_dev(&self.path.join(name), item.dev);
        #[cfg(not(test))]
        let dev = item.dev;
        Ok(item.sample.map(|sample| (dev, sample)))
    }

    /// The file `name` in this directory, opened to read, never through a
    /// symlink and never waiting on a pipe.
    pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<std::fs::File> {
        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(std::fs::File::from(fd))
    }

    /// The directory `name` inside this one, made when it is not there, and
    /// private to this user, never through a symlink: proven on the opened
    /// directory to be owned by the effective user and 0700. One already
    /// there with wider modes is narrowed on that descriptor (and checked
    /// again); one owned by another user is refused.
    pub(crate) fn private_child_or_make(&self, name: &OsStr) -> io::Result<Self> {
        use rustix::fs::{fchmod, fstat, mkdirat, Mode};
        match mkdirat(&self.fd, name, Mode::RWXU) {
            Ok(()) => {}
            Err(error) if error == rustix::io::Errno::EXIST => {}
            Err(error) => return Err(error.into()),
        }
        let child = self.child(name)?;
        let refused = |why: &str| io::Error::new(io::ErrorKind::PermissionDenied, why.to_owned());
        let shared = |child: &Self| -> io::Result<bool> {
            let stat = fstat(&child.fd)?;
            if stat.st_uid != rustix::process::geteuid().as_raw() {
                return Err(refused("another user's directory"));
            }
            Ok(Mode::from_raw_mode(stat.st_mode).intersects(Mode::RWXG | Mode::RWXO))
        };
        if shared(&child)? {
            fchmod(&child.fd, Mode::RWXU)?;
            if shared(&child)? {
                return Err(refused("its group or others keep access"));
            }
        }
        Ok(child)
    }

    /// Whether this user is refused listing the directory `name` here
    /// (read and search, by the effective ids): the system's own folders
    /// at a volume's root are. Any other failure is not a refusal.
    pub(crate) fn listing_denied(&self, name: &OsStr) -> bool {
        use rustix::fs::{accessat, Access};
        use rustix::io::Errno;
        matches!(
            accessat(
                &self.fd,
                name,
                Access::READ_OK | Access::EXEC_OK,
                BY_EFFECTIVE_IDS
            ),
            Err(Errno::ACCESS | Errno::PERM)
        )
    }

    /// Whether `name` here is the folder in which the system puts what a check of the disk finds:
    /// at the top of a disk, and root's, who alone may look into it. A person's folder of that
    /// name is a folder like any other.
    pub(crate) fn is_lost_and_found(&self, name: &OsStr) -> bool {
        use rustix::fs::{statat, AtFlags};
        name == "lost+found"
            && statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|found| found.st_uid == 0)
            && self.is_top_of_a_disk()
    }

    /// Whether what lies above this directory is on another disk, or nothing is.
    fn is_top_of_a_disk(&self) -> bool {
        use rustix::fs::{fstat, statat, AtFlags};
        let above = statat(&self.fd, "..", AtFlags::SYMLINK_NOFOLLOW);
        let (Ok(here), Ok(above)) = (fstat(&self.fd), above) else {
            return false;
        };
        here.st_dev != above.st_dev || here.st_ino == above.st_ino
    }

    /// The directory `name` here as its stamp; `None` when it is not one.
    pub(crate) fn stamp(&self, name: &OsStr) -> io::Result<Option<FolderStamp>> {
        use rustix::fs::{accessat, statat, Access, AtFlags};
        let stat = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let item = item_of(OsString::new(), &stat);
        if item.kind != ItemKind::Dir {
            return Ok(None);
        }
        let writable = accessat(
            &self.fd,
            name,
            Access::WRITE_OK | Access::EXEC_OK,
            BY_EFFECTIVE_IDS,
        )
        .is_ok();
        Ok(Some(FolderStamp {
            dev: item.dev,
            ino: item.ino,
            ctime_ns: item.ctime_ns,
            writable,
        }))
    }

    /// This directory's device and inode.
    pub(crate) fn id(&self) -> io::Result<(u64, u64)> {
        let item = item_of(OsString::new(), &rustix::fs::fstat(&self.fd)?);
        #[cfg(test)]
        let dev = crate::local::held::effective_dev(&self.path, item.dev);
        #[cfg(not(test))]
        let dev = item.dev;
        Ok((dev, item.ino))
    }

    /// Remove the file `name` in this directory, never through a link
    /// above it: the name is unlinked from the directory this handle opened.
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::unlinkat(&self.fd, name, rustix::fs::AtFlags::empty())?;
        Ok(())
    }

    /// Remove the empty directory `name` in this directory (never through
    /// a link): refused when anything is in it.
    pub(crate) fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::unlinkat(&self.fd, name, rustix::fs::AtFlags::REMOVEDIR)?;
        Ok(())
    }

    /// Move `name` here to `to_name` in `to`, refused when anything holds
    /// `to_name` there; [`no_clobber_unsupported`] when the system or the
    /// volume cannot refuse it.
    pub(crate) fn rename_no_clobber(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        #[cfg(test)]
        seam::crossing(&self.path, &to.path)?;
        #[cfg(test)]
        if seam::no_clobber() {
            let _ = (name, to, to_name);
            return Err(io::ErrorKind::Unsupported.into());
        }
        #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
        {
            use rustix::fs::{renameat_with, RenameFlags};
            renameat_with(&self.fd, name, &to.fd, to_name, RenameFlags::NOREPLACE)?;
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        {
            let _ = (name, to, to_name);
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    /// Move `name` here to `to_name` in `to`, over whatever holds it there:
    /// only for a name keeper owns.
    pub(crate) fn rename_over(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        #[cfg(test)]
        seam::crossing(&self.path, &to.path)?;
        rustix::fs::renameat(&self.fd, name, &to.fd, to_name)?;
        Ok(())
    }

    fn link_and_unlink(&self, name: &OsStr, to: &DirHandle, to_name: &OsStr) -> io::Result<()> {
        #[cfg(test)]
        if seam::no_link() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        use rustix::fs::{linkat, AtFlags};
        match linkat(&self.fd, name, &to.fd, to_name, AtFlags::empty()) {
            Ok(()) => {
                #[cfg(test)]
                seam::after_link(&self.path.join(name));
                #[cfg(test)]
                if seam::fail_unlink() {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                if let Err(error) = self.remove_file(name) {
                    if error.kind() != io::ErrorKind::NotFound {
                        return Err(error);
                    }
                }
                Ok(())
            }
            Err(rustix::io::Errno::EXIST) => Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) => Err(error.into()),
        }
    }

    /// Move keeper's private regular temp file `name` here to `to_name` in `to`
    /// atomically, only while nothing holds `to_name` there: a no-clobber
    /// rename, or an atomic hard link followed by unlinking the private source
    /// when the volume has no no-clobber rename. Never falls back to a
    /// non-atomic check-then-rename.
    pub(crate) fn publish_if_absent(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        match self.rename_no_clobber(name, to, to_name) {
            Err(error)
                if no_clobber_unsupported(&error)
                    && error.kind() != io::ErrorKind::CrossesDevices =>
            {
                self.link_and_unlink(name, to, to_name)
            }
            renamed => renamed,
        }
    }

    /// Move `name` here to `to_name` in `to` atomically only while nothing
    /// holds `to_name` there: requires an atomic no-clobber rename and refuses
    /// when unavailable rather than falling back to a non-atomic check-then-rename
    /// or hard-link-then-unlink. Never across volumes.
    pub(crate) fn rename_if_absent(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        self.rename_no_clobber(name, to, to_name)
    }

    /// Move the directory `name` here to `to_name` in `to` only while nothing
    /// holds `to_name` there: tries atomic `rename_no_clobber` first, and where
    /// the volume has none, verifies `name` is a real directory (never a file or
    /// symlink) and `to_name` is absent before `rename_over` (on POSIX, renaming
    /// a directory onto a regular file or non-empty directory fails atomically
    /// with `ENOTDIR`/`ENOTEMPTY`).
    pub(crate) fn rename_dir_if_absent(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        if self.stamp(name)?.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a directory",
            ));
        }
        match self.rename_no_clobber(name, to, to_name) {
            Err(error)
                if no_clobber_unsupported(&error)
                    && error.kind() != io::ErrorKind::CrossesDevices =>
            {
                use rustix::fs::{statat, AtFlags};
                match statat(&to.fd, to_name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
                    Err(rustix::io::Errno::NOENT) => self.rename_over(name, to, to_name),
                    Err(error) => Err(error.into()),
                }
            }
            renamed => renamed,
        }
    }

    /// The regular file `name` here as `to_name` in `to` too, never over
    /// anything there: a hard link (`true`), or a copy where the volume
    /// cannot link (`false`). A copy is written under a name of keeper's
    /// beside `to_name` and flushed, and only then takes `to_name` atomically
    /// ([`Self::publish_if_absent`]): nothing partial is ever at `to_name`.
    pub(crate) fn link_or_copy(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<bool> {
        use rustix::fs::{fstat, linkat, openat, AtFlags, FileType, Mode, OFlags};
        #[cfg(test)]
        let link = !seam::no_link();
        #[cfg(not(test))]
        let link = true;
        if link {
            match linkat(&self.fd, name, &to.fd, to_name, AtFlags::empty()) {
                Ok(()) => return Ok(true),
                Err(rustix::io::Errno::EXIST) => return Err(rustix::io::Errno::EXIST.into()),
                Err(_) => {}
            }
        }
        let source = openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let stat = fstat(&source)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        let mode = Mode::from_raw_mode(stat.st_mode) & Mode::from_bits_truncate(0o777);
        let temp = copy_temp_name();
        let target = openat(
            &to.fd,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            mode,
        )?;
        let mut source = std::fs::File::from(source);
        let mut target = std::fs::File::from(target);
        let copied = io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
        drop(target);
        #[cfg(test)]
        if copied.is_ok() {
            seam::mid_copy(&to.path.join(to_name));
        }
        let placed = copied.and_then(|()| to.publish_if_absent(&temp, to, to_name));
        if let Err(error) = placed {
            let _ = rustix::fs::unlinkat(&to.fd, &temp, AtFlags::empty());
            return Err(error);
        }
        Ok(false)
    }

    /// Put all that was written on this folder's volume on its disk; `false` where that
    /// is not known to do so: behind a program that serves the volume.
    pub(crate) fn flush_volume(&self) -> io::Result<bool> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            const FUSE: u64 = 0x6573_5546;
            let kind = rustix::fs::fstatfs(&self.fd)?.f_type;
            #[allow(clippy::unnecessary_fallible_conversions)]
            if u64::try_from(kind).is_ok_and(|kind| kind & 0xFFFF_FFFF == FUSE) {
                return Ok(false);
            }
            rustix::fs::syncfs(&self.fd)?;
            Ok(true)
        }
        #[cfg(target_vendor = "apple")]
        {
            // Every volume is told to write; the drive of this one then empties its cache.
            // A volume that cannot answers with an error.
            rustix::fs::sync();
            rustix::fs::fcntl_fullfsync(&self.fd)?;
            Ok(true)
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        Ok(false)
    }

    /// Flush this directory's entries to the disk: a name made or removed
    /// in it survives a crash.
    pub(crate) fn sync(&self) -> io::Result<()> {
        #[cfg(test)]
        seam::synced(&self.path);
        rustix::fs::fsync(&self.fd)?;
        Ok(())
    }

    /// Write `bytes` to a new file `name` here, never over anything there
    /// and never through a link, and flush it to the disk.
    pub(crate) fn write_new(&self, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write as _;

        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )?;
        let mut file = std::fs::File::from(fd);
        file.write_all(bytes)?;
        file.sync_all()
    }

    /// Copy what `from` holds from its start into a new file `name` here,
    /// private to this user, never over anything there and never through a
    /// link, and flush it to the disk.
    pub(crate) fn copy_new(&self, from: &mut std::fs::File, name: &OsStr) -> io::Result<()> {
        use std::io::Seek as _;

        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )?;
        let mut file = std::fs::File::from(fd);
        from.rewind()?;
        io::copy(from, &mut file)?;
        file.sync_all()?;
        #[cfg(test)]
        seam::mid_copy(&self.path.join(name));
        Ok(())
    }

    /// Open regular file `name` here once without following symbolic links,
    /// returning the open handle together with `(dev, FileSample)` read from
    /// `fstat` on that exact descriptor.
    pub(crate) fn open_regular_no_follow(
        &self,
        name: &OsStr,
    ) -> io::Result<(std::fs::File, u64, FileSample)> {
        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = std::fs::File::from(fd);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        let dev = crate::local::held::dev_of_metadata(&self.path.join(name), &meta);
        Ok((file, dev, FileSample::from_metadata(&meta)))
    }

    /// The regular file `name` here, at most `limit` bytes of it, never
    /// read through a link.
    pub(crate) fn read_small(&self, name: &OsStr, limit: u64) -> io::Result<Vec<u8>> {
        use std::io::Read as _;

        use rustix::fs::{openat, Mode, OFlags};
        let fd = openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = std::fs::File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// The marker `name`, read through this directory's handle.
    pub(crate) fn marker(&self, name: &str) -> Marker {
        use rustix::fs::{openat, Mode, OFlags};
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let opened = openat(
            &self.fd,
            MARKER_DIR,
            flags | OFlags::DIRECTORY,
            Mode::empty(),
        )
        .and_then(|dir| openat(&dir, name, flags | OFlags::NONBLOCK, Mode::empty()));
        match opened {
            Ok(fd) => marker_of(std::fs::File::from(fd)),
            Err(rustix::io::Errno::NOENT) => Marker::Missing,
            Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => Marker::Denied,
            Err(_) => Marker::Unreadable,
        }
    }
}

/// The entry `name` as `stat` describes it: its kind, a regular file's
/// identity, its device and inode. The field widths of `struct stat`
/// differ by platform, hence the conversions.
#[cfg(unix)]
#[allow(clippy::useless_conversion)]
fn item_of(name: OsString, stat: &rustix::fs::Stat) -> Item {
    use rustix::fs::FileType;
    const NANOS_PER_SEC: i128 = 1_000_000_000;
    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => ItemKind::Dir,
        FileType::RegularFile => ItemKind::File,
        FileType::Symlink => ItemKind::Symlink,
        _ => ItemKind::Other,
    };
    let ctime_ns = i128::from(stat.st_ctime) * NANOS_PER_SEC + i128::from(stat.st_ctime_nsec);
    let sample = (kind == ItemKind::File).then(|| FileSample {
        size: u64::try_from(stat.st_size).unwrap_or_default(),
        mtime_ns: i128::from(stat.st_mtime) * NANOS_PER_SEC + i128::from(stat.st_mtime_nsec),
        ctime_ns,
        inode: u64::from(stat.st_ino),
    });
    Item {
        name,
        kind,
        sample,
        dev: u64::try_from(stat.st_dev).unwrap_or_default(),
        ino: u64::from(stat.st_ino),
        ctime_ns,
    }
}

#[cfg(not(unix))]
impl DirHandle {
    /// Open `path` as a directory. Without descriptor-relative calls the
    /// handle is the path; a pass checks the marker again before it sends
    /// anything that follows from absence.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        if !std::fs::metadata(path)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "not a folder"));
        }
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    /// The directory `name` inside this one, never through a symlink.
    pub(crate) fn child(&self, name: &OsStr) -> io::Result<Self> {
        let path = self.path.join(name);
        if !std::fs::symlink_metadata(&path)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, "not a folder"));
        }
        Ok(Self { path })
    }

    /// The directory `name` inside this one, made first when nothing is
    /// there, never through a symlink.
    pub(crate) fn child_or_make(&self, name: &OsStr) -> io::Result<Self> {
        match std::fs::create_dir(self.path.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        self.child(name)
    }

    /// The regular file `name` here, opened to read and write and made when
    /// it is not there, never truncated.
    pub(crate) fn open_resume(&self, name: &OsStr) -> io::Result<std::fs::File> {
        let path = self.path.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
    }

    /// This directory's entries; `true` beside them when one could not be read.
    pub(crate) fn items(&self) -> io::Result<(Vec<Item>, bool)> {
        let (items, incomplete, _) = self.items_detailed()?;
        Ok((items, incomplete))
    }

    /// [`Self::items`] together with the first non-`NotFound` error that left
    /// the listing partial.
    pub(crate) fn items_detailed(&self) -> io::Result<(Vec<Item>, bool, Option<io::Error>)> {
        let mut items = Vec::new();
        let mut incomplete = false;
        let mut fault: Option<io::Error> = None;
        for entry in std::fs::read_dir(&self.path)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    incomplete = true;
                    if error.kind() != io::ErrorKind::NotFound && fault.is_none() {
                        fault = Some(error);
                    }
                    continue;
                }
            };
            let meta = match std::fs::symlink_metadata(entry.path()) {
                Ok(meta) => meta,
                Err(error) => {
                    incomplete = true;
                    if error.kind() != io::ErrorKind::NotFound && fault.is_none() {
                        fault = Some(error);
                    }
                    continue;
                }
            };
            let kind = if meta.is_symlink() {
                ItemKind::Symlink
            } else if meta.is_dir() {
                ItemKind::Dir
            } else if meta.is_file() {
                ItemKind::File
            } else {
                ItemKind::Other
            };
            items.push(Item {
                name: entry.file_name(),
                kind,
                sample: (kind == ItemKind::File).then(|| FileSample::from_metadata(&meta)),
                dev: 0,
                ino: 0,
                ctime_ns: changed_ns(&meta),
            });
        }
        Ok((items, incomplete, fault))
    }

    /// The device and identity of the regular file `name` in this
    /// directory, never through a symlink; `None` when it is anything else.
    /// Without device numbers every file is on device 0.
    pub(crate) fn file(&self, name: &OsStr) -> io::Result<Option<(u64, FileSample)>> {
        let meta = std::fs::symlink_metadata(self.path.join(name))?;
        Ok(meta
            .is_file()
            .then(|| (0, FileSample::from_metadata(&meta))))
    }

    /// The file `name` in this directory, opened to read, never through a
    /// symlink.
    pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<std::fs::File> {
        let path = self.path.join(name);
        if !std::fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        std::fs::File::open(path)
    }

    /// The directory `name` inside this one, made when it is not there
    /// (this platform's own access rules keep it).
    pub(crate) fn private_child_or_make(&self, name: &OsStr) -> io::Result<Self> {
        match std::fs::create_dir(self.path.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        self.child(name)
    }

    /// Whether this user is refused listing the directory `name` here.
    pub(crate) fn listing_denied(&self, name: &OsStr) -> bool {
        matches!(
            std::fs::read_dir(self.path.join(name)),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        )
    }

    /// No disk has such a folder here.
    #[allow(clippy::unused_self)]
    pub(crate) fn is_lost_and_found(&self, _name: &OsStr) -> bool {
        false
    }

    /// The directory `name` here as its stamp; `None` when it is not one.
    pub(crate) fn stamp(&self, name: &OsStr) -> io::Result<Option<FolderStamp>> {
        let meta = std::fs::symlink_metadata(self.path.join(name))?;
        Ok(meta.is_dir().then(|| FolderStamp {
            dev: 0,
            ino: 0,
            ctime_ns: changed_ns(&meta),
            writable: !meta.permissions().readonly(),
        }))
    }

    /// This directory's device and inode: unknown here, so always the same.
    pub(crate) fn id(&self) -> io::Result<(u64, u64)> {
        Ok((0, 0))
    }

    /// Remove the regular file `name` in this directory.
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        let path = self.path.join(name);
        if !std::fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        std::fs::remove_file(path)
    }

    /// Remove the empty directory `name` in this directory: refused when
    /// anything is in it, or when it is not a directory.
    pub(crate) fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        let path = self.path.join(name);
        if !std::fs::symlink_metadata(&path)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a folder"));
        }
        std::fs::remove_dir(path)
    }

    /// No rename here can refuse a name that is taken.
    pub(crate) fn rename_no_clobber(
        &self,
        _name: &OsStr,
        _to: &DirHandle,
        _to_name: &OsStr,
    ) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Move `name` here to `to_name` in `to`, over whatever holds it there:
    /// only for a name keeper owns.
    pub(crate) fn rename_over(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        let target = to.path.join(to_name);
        if std::fs::symlink_metadata(&target).is_ok() {
            std::fs::remove_file(&target)?;
        }
        std::fs::rename(self.path.join(name), target)
    }

    /// Move the regular file `name` here to `to_name` in `to` atomically, only
    /// while nothing holds `to_name` there: hard link + unlink, never falling
    /// back to a non-atomic check-then-rename.
    pub(crate) fn publish_if_absent(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        let from = self.path.join(name);
        let target = to.path.join(to_name);
        std::fs::hard_link(&from, &target)?;
        if let Err(error) = std::fs::remove_file(&from) {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Move `name` here to `to_name` in `to` atomically only while nothing
    /// holds `to_name` there: requires an atomic no-clobber rename and refuses
    /// cleanly where unavailable rather than doing a racy check-then-rename.
    pub(crate) fn rename_if_absent(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        self.rename_no_clobber(name, to, to_name)
    }

    /// Move the directory `name` here to `to_name` in `to` only while nothing
    /// holds `to_name` there: verifies `name` is a real directory (never a file
    /// or symlink) before renaming; on Windows `MoveFileExW` on a directory
    /// source never overwrites an existing file or directory.
    pub(crate) fn rename_dir_if_absent(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<()> {
        let from = self.path.join(name);
        if !std::fs::symlink_metadata(&from)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a directory",
            ));
        }
        let target = to.path.join(to_name);
        match std::fs::symlink_metadata(&target) {
            Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => std::fs::rename(from, target),
            Err(error) => Err(error),
        }
    }

    /// The regular file `name` here as `to_name` in `to` too, never over
    /// anything there: a hard link (`true`), or a copy (`false`), written
    /// under a name of keeper's beside `to_name`, flushed, and only then
    /// published atomically via [`Self::publish_if_absent`].
    pub(crate) fn link_or_copy(
        &self,
        name: &OsStr,
        to: &DirHandle,
        to_name: &OsStr,
    ) -> io::Result<bool> {
        let (from, target) = (self.path.join(name), to.path.join(to_name));
        match std::fs::hard_link(&from, &target) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
            Err(_) => {}
        }
        if !std::fs::symlink_metadata(&from)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        let temp = copy_temp_name();
        let mut source = std::fs::File::open(&from)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to.path.join(&temp))?;
        let copied = io::copy(&mut source, &mut file).and_then(|_| file.sync_all());
        drop(file);
        let placed = copied.and_then(|()| to.publish_if_absent(&temp, to, to_name));
        if let Err(error) = placed {
            let _ = std::fs::remove_file(to.path.join(&temp));
            return Err(error);
        }
        Ok(false)
    }

    /// Not known here.
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    pub(crate) fn flush_volume(&self) -> io::Result<bool> {
        Ok(false)
    }

    /// Directory entries are flushed with their files here.
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    pub(crate) fn sync(&self) -> io::Result<()> {
        Ok(())
    }

    /// Write `bytes` to a new file `name` here, never over anything there,
    /// and flush it to the disk.
    pub(crate) fn write_new(&self, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path.join(name))?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    /// Copy what `from` holds from its start into a new file `name` here,
    /// never over anything there, and flush it to the disk.
    pub(crate) fn copy_new(&self, from: &mut std::fs::File, name: &OsStr) -> io::Result<()> {
        use std::io::Seek as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path.join(name))?;
        from.rewind()?;
        io::copy(from, &mut file)?;
        file.sync_all()
    }

    /// Open regular file `name` here once without following symbolic links or
    /// reparse points, returning the open handle together with `(dev, FileSample)`
    /// queried on that exact handle.
    pub(crate) fn open_regular_no_follow(
        &self,
        name: &OsStr,
    ) -> io::Result<(std::fs::File, u64, FileSample)> {
        open_path_no_follow(&self.path.join(name))
    }

    /// The regular file `name` here, at most `limit` bytes of it, never
    /// read through a link.
    pub(crate) fn read_small(&self, name: &OsStr, limit: u64) -> io::Result<Vec<u8>> {
        let (file, _, _) = self.open_regular_no_follow(name)?;
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// The marker `name` in this folder.
    pub(crate) fn marker(&self, name: &str) -> Marker {
        let path = self.path.join(MARKER_DIR).join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Marker::Unreadable,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Marker::Missing,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Marker::Denied,
            Err(_) => return Marker::Unreadable,
        }
        match std::fs::File::open(&path) {
            Ok(file) => marker_of(file),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Marker::Denied,
            Err(_) => Marker::Unreadable,
        }
    }
}

/// When `meta`'s entry last changed (ns since the epoch), where the
/// platform keeps no status change time.
#[cfg(not(unix))]
fn changed_ns(meta: &std::fs::Metadata) -> i128 {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| {
            i128::try_from(since.as_nanos()).unwrap_or(i128::MAX)
        })
}

/// Open a regular file at `path` once without following a final symbolic link
/// or reparse point, returning the open handle together with `(dev, FileSample)`
/// inspected on that exact handle.
#[cfg(unix)]
pub(crate) fn open_path_no_follow(path: &Path) -> io::Result<(std::fs::File, u64, FileSample)> {
    use rustix::fs::{open, Mode, OFlags};

    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = std::fs::File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    let dev = crate::local::held::dev_of_metadata(path, &meta);
    Ok((file, dev, FileSample::from_metadata(&meta)))
}

#[cfg(windows)]
pub(crate) fn open_path_no_follow(path: &Path) -> io::Result<(std::fs::File, u64, FileSample)> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    let dev = crate::local::held::dev_of_metadata(path, &meta);
    Ok((file, dev, FileSample::from_metadata(&meta)))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn open_path_no_follow(path: &Path) -> io::Result<(std::fs::File, u64, FileSample)> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    let dev = crate::local::held::dev_of_metadata(path, &meta);
    Ok((file, dev, FileSample::from_metadata(&meta)))
}

/// Read at most `limit` bytes from an already-open regular file handle,
/// returning an error if the file grows beyond `limit`.
pub(crate) fn read_bounded(file: std::fs::File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
}

impl DirHandle {
    /// The path this directory was opened at.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// A second handle on the same directory.
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            fd: self.fd.try_clone()?,
            path: self.path.clone(),
        })
    }

    /// The folder `names` lead to below this one, each opened through the
    /// one above it and never through a link; with `make`, a folder that is
    /// not there is made first. The one walker every read, write and removal
    /// in a bound folder goes through: a folder swapped for a symlink fails
    /// the walk (`ELOOP`/`ENOTDIR`) and nothing is reached through it.
    pub(crate) fn descend<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
        make: bool,
    ) -> io::Result<Self> {
        let mut dir = self.try_clone()?;
        for name in names {
            let name = OsStr::new(name);
            dir = if make {
                dir.child_or_make(name)?
            } else {
                dir.child(name)?
            };
        }
        Ok(dir)
    }
}

/// Whether `error` is a walk or an open stopped by what is at a name: a
/// symlink (refused, never followed), or a folder where a file was expected
/// or the reverse. Keeper did not put such a thing there, and nothing is
/// written through it.
pub(crate) fn through_link(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        use rustix::io::Errno;
        matches!(
            Errno::from_io_error(error),
            Some(Errno::LOOP | Errno::NOTDIR | Errno::ISDIR)
        ) || error.kind() == io::ErrorKind::InvalidInput
    }
    #[cfg(not(unix))]
    {
        matches!(
            error.kind(),
            io::ErrorKind::NotADirectory | io::ErrorKind::InvalidInput
        )
    }
}

/// Whether a no-clobber rename failed for want of one (the system or the
/// volume has none, or the names lie on two volumes), not because the name
/// is taken.
pub(crate) fn no_clobber_unsupported(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput | io::ErrorKind::CrossesDevices
    )
}

/// The most directories a [`Descent`] holds open at once.
pub(crate) const HANDLE_BUDGET: usize = 32;

/// A depth-first descent below one directory that holds at most
/// [`HANDLE_BUDGET`] of them open, however wide or deep the tree is. The
/// directories queued below the current one wait as names and are opened
/// one at a time when the descent reaches them; one that is done is
/// closed. Past the budget the shallowest open ones are closed and, when
/// the descent comes back to them, opened again by name from the nearest
/// open one above, each checked to be the directory that was listed (its
/// device and inode).
pub(crate) struct Descent<T> {
    frames: Vec<Frame<T>>,
}

/// One directory on the descent's path.
struct Frame<T> {
    dir: Option<DirHandle>,
    name: OsString,
    id: (u64, u64),
    queued: Vec<Queued<T>>,
}

/// A directory waiting below a frame.
struct Queued<T> {
    name: OsString,
    id: (u64, u64),
    tag: T,
}

fn lost() -> io::Error {
    io::Error::other("a folder changed while it was walked")
}

impl<T> Descent<T> {
    /// A descent whose current directory is `start`.
    pub(crate) fn new(start: DirHandle) -> Self {
        Self {
            frames: vec![Frame {
                dir: Some(start),
                name: OsString::new(),
                id: (0, 0),
                queued: Vec::new(),
            }],
        }
    }

    /// The directory entered last; `None` once the descent is over.
    pub(crate) fn current(&self) -> Option<&DirHandle> {
        self.frames.last().and_then(|frame| frame.dir.as_ref())
    }

    /// Queue the directory `name` of the current one, listed with `dev`
    /// and `ino`, to be entered later with `tag`.
    pub(crate) fn queue(&mut self, name: OsString, dev: u64, ino: u64, tag: T) {
        if let Some(frame) = self.frames.last_mut() {
            frame.queued.push(Queued {
                name,
                id: (dev, ino),
                tag,
            });
        }
    }

    /// Enter the next queued directory, deepest first: its name, its tag,
    /// and whether it was opened. When it was not, the current directory
    /// is the one it is in.
    pub(crate) fn next(&mut self) -> Option<(OsString, T, io::Result<()>)> {
        loop {
            let depth = self.frames.len().checked_sub(1)?;
            let Some(queued) = self.frames.get_mut(depth)?.queued.pop() else {
                self.frames.pop();
                continue;
            };
            let opened = self.reopen(depth).and_then(|()| {
                self.frames
                    .get(depth)
                    .and_then(|frame| frame.dir.as_ref())
                    .ok_or_else(lost)?
                    .child(&queued.name)
            });
            return Some(match opened {
                Ok(dir) => {
                    self.make_room();
                    self.frames.push(Frame {
                        dir: Some(dir),
                        name: queued.name.clone(),
                        id: queued.id,
                        queued: Vec::new(),
                    });
                    (queued.name, queued.tag, Ok(()))
                }
                Err(error) => (queued.name, queued.tag, Err(error)),
            });
        }
    }

    /// Open the frame at `index` again when the budget closed it.
    fn reopen(&mut self, index: usize) -> io::Result<()> {
        let open = |frame: Option<&Frame<T>>| frame.is_some_and(|frame| frame.dir.is_some());
        if open(self.frames.get(index)) {
            return Ok(());
        }
        let from = (0..index)
            .rev()
            .find(|&at| open(self.frames.get(at)))
            .ok_or_else(lost)?;
        let mut dir: Option<DirHandle> = None;
        for step in from + 1..=index {
            let frame = self.frames.get(step).ok_or_else(lost)?;
            let parent = match &dir {
                Some(dir) => dir,
                None => self
                    .frames
                    .get(from)
                    .and_then(|frame| frame.dir.as_ref())
                    .ok_or_else(lost)?,
            };
            let child = parent.child(&frame.name)?;
            if child.id()? != frame.id {
                return Err(lost());
            }
            dir = Some(child);
        }
        self.make_room();
        if let Some(frame) = self.frames.get_mut(index) {
            frame.dir = dir;
        }
        Ok(())
    }

    /// Close the shallowest open directories (never the first) until one
    /// more fits the budget.
    fn make_room(&mut self) {
        let mut open = self
            .frames
            .iter()
            .filter(|frame| frame.dir.is_some())
            .count();
        for frame in self.frames.iter_mut().skip(1) {
            if open < HANDLE_BUDGET {
                break;
            }
            if frame.dir.take().is_some() {
                open -= 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::ItemKind;
    use super::{marker_name, write_marker, DirHandle, Marker};
    use keeper_folder::volume::MARKER_DIR;

    /// ext4's own `lost+found` lies at the top of a disk and is root's. One that a person made is
    /// a folder like any other, wherever it lies.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_systems_lost_and_found_is_known_by_its_place_and_its_owner() {
        let open = |path: &str| DirHandle::open(path.as_ref()).expect("opens");
        assert!(open("/proc").is_top_of_a_disk() && open("/").is_top_of_a_disk());
        assert!(!open("/proc/self").is_top_of_a_disk());
        let folder = tempfile::TempDir::new().expect("folder");
        std::fs::create_dir(folder.path().join("lost+found")).expect("a person's");
        let dir = DirHandle::open(folder.path()).expect("opens");
        assert!(!dir.is_top_of_a_disk());
        assert!(!dir.is_lost_and_found("lost+found".as_ref()));
    }

    /// Where a volume cannot link (exFAT with `RENAME_NOREPLACE`), the copy is
    /// written beside its name and takes it only whole: a crash mid-copy never
    /// leaves a part of the file at the name, and a name taken meanwhile is
    /// never written over nor left with keeper's part beside it.
    #[cfg(unix)]
    #[test]
    fn a_copy_reaches_its_name_only_whole() {
        use super::seam::{MID_COPY, NO_LINK};
        let folder = tempfile::TempDir::new().expect("folder");
        std::fs::create_dir(folder.path().join("from")).expect("from");
        std::fs::create_dir(folder.path().join("to")).expect("to");
        std::fs::write(folder.path().join("from/a.txt"), b"all of it").expect("a");
        let from = DirHandle::open(&folder.path().join("from")).expect("from");
        let to = DirHandle::open(&folder.path().join("to")).expect("to");
        NO_LINK.with(|on| on.set(true));
        let partial = std::rc::Rc::new(std::cell::Cell::new(None));
        let seen = std::rc::Rc::clone(&partial);
        MID_COPY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |target: &std::path::Path| {
                seen.set(Some(target.exists()));
            }));
        });
        let copied = from
            .link_or_copy("a.txt".as_ref(), &to, "a.txt".as_ref())
            .expect("copy");
        assert!(!copied, "a copy, not a link");
        assert_eq!(partial.get(), Some(false), "nothing at the name mid-copy");
        assert_eq!(
            std::fs::read(folder.path().join("to/a.txt")).expect("copied"),
            b"all of it"
        );
        std::fs::write(folder.path().join("to/b.txt"), b"a save").expect("b");
        let taken = from.link_or_copy("a.txt".as_ref(), &to, "b.txt".as_ref());
        NO_LINK.with(|on| on.set(false));
        assert!(taken.is_err_and(|error| error.kind() == std::io::ErrorKind::AlreadyExists));
        assert_eq!(
            std::fs::read(folder.path().join("to/b.txt")).expect("b"),
            b"a save"
        );
        let names: Vec<_> = std::fs::read_dir(folder.path().join("to"))
            .expect("to")
            .map(|item| item.expect("item").file_name())
            .collect();
        assert_eq!(names.len(), 2, "no part left beside them: {names:?}");
    }

    #[test]
    fn a_written_marker_reads_back_through_the_handle() {
        let folder = tempfile::TempDir::new().expect("folder");
        let name = marker_name("s", "d", "notes");
        let dir = DirHandle::open(folder.path()).expect("open");
        assert_eq!(dir.marker(&name), Marker::Missing);
        write_marker(folder.path(), &name, "01GEN").expect("write");
        assert!(
            matches!(dir.marker(&name), Marker::Here { generation, .. } if generation == "01GEN")
        );
        assert_eq!(
            dir.marker(&marker_name("s", "d", "other")),
            Marker::Missing,
            "another drive's marker is not this one's"
        );
    }

    #[test]
    fn a_corrupt_marker_is_unreadable_not_missing() {
        let folder = tempfile::TempDir::new().expect("folder");
        let name = marker_name("s", "d", "notes");
        std::fs::create_dir_all(folder.path().join(MARKER_DIR)).expect("dir");
        std::fs::write(folder.path().join(MARKER_DIR).join(&name), b"{not json").expect("plant");
        let dir = DirHandle::open(folder.path()).expect("open");
        assert_eq!(dir.marker(&name), Marker::Unreadable);
    }

    #[test]
    fn a_marker_keeps_its_identity_through_a_rename_and_not_through_a_copy() {
        let base = tempfile::TempDir::new().expect("base");
        let folder = base.path().join("Drive");
        let name = marker_name("s", "d", "notes");
        write_marker(&folder, &name, "01GEN").expect("write");
        let identity = |at: &std::path::Path| match DirHandle::open(at).expect("open").marker(&name)
        {
            Marker::Here { identity, .. } => identity,
            other => panic!("no marker: {other:?}"),
        };
        let bound = identity(&folder);
        let aside = base.path().join("Drive.aside");
        std::fs::rename(&folder, &aside).expect("aside");
        std::fs::rename(&aside, &folder).expect("back");
        assert_eq!(identity(&folder), bound, "renamed aside and back");
        let copy = base.path().join("Drive.copy");
        std::fs::create_dir_all(copy.join(MARKER_DIR)).expect("copy dir");
        std::fs::copy(
            folder.join(MARKER_DIR).join(&name),
            copy.join(MARKER_DIR).join(&name),
        )
        .expect("copy");
        assert_ne!(
            identity(&copy),
            bound,
            "a copy carries the generation, not the file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_handle_lists_the_folder_it_opened_after_the_path_is_replaced() {
        let base = tempfile::TempDir::new().expect("base");
        let folder = base.path().join("Drive");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("a.txt"), b"a").expect("a");
        let dir = DirHandle::open(&folder).expect("open");
        std::fs::rename(&folder, base.path().join("Drive.old")).expect("aside");
        std::fs::create_dir_all(&folder).expect("replacement");
        let (items, incomplete) = dir.items().expect("items");
        assert!(!incomplete);
        let names: Vec<_> = items
            .iter()
            .map(|item| (item.name.to_string_lossy().into_owned(), item.kind))
            .collect();
        assert_eq!(names, vec![("a.txt".to_owned(), ItemKind::File)]);
    }

    #[cfg(unix)]
    #[test]
    fn publish_if_absent_uses_atomic_link_and_refuses_non_atomic_fallback() {
        use super::seam::{NO_CLOBBER, NO_LINK};
        let folder = tempfile::TempDir::new().expect("folder");
        let dir = DirHandle::open(folder.path()).expect("open");
        std::fs::write(folder.path().join("tmp1"), b"from server").expect("tmp1");
        NO_CLOBBER.with(|on| on.set(true));
        NO_LINK.with(|on| on.set(false));
        dir.publish_if_absent("tmp1".as_ref(), &dir, "a.txt".as_ref())
            .expect("atomic link+unlink succeeds");
        assert_eq!(
            std::fs::read(folder.path().join("a.txt")).expect("a"),
            b"from server"
        );
        assert!(!folder.path().join("tmp1").exists());
        // Already exists: refused without overwriting.
        std::fs::write(folder.path().join("tmp2"), b"other").expect("tmp2");
        let existing = dir.publish_if_absent("tmp2".as_ref(), &dir, "a.txt".as_ref());
        assert!(existing.is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists));
        assert_eq!(
            std::fs::read(folder.path().join("a.txt")).expect("a"),
            b"from server"
        );
        // Neither no-clobber rename nor hard link supported: refused rather than racy rename.
        NO_LINK.with(|on| on.set(true));
        let unsupported = dir.publish_if_absent("tmp2".as_ref(), &dir, "b.txt".as_ref());
        NO_CLOBBER.with(|on| on.set(false));
        NO_LINK.with(|on| on.set(false));
        assert!(unsupported.is_err());
        assert!(!folder.path().join("b.txt").exists());
        assert!(folder.path().join("tmp2").exists());
    }

    #[cfg(unix)]
    #[test]
    fn rename_if_absent_does_not_unlink_replaced_source_and_publish_reports_unlink_error() {
        use super::seam::{AFTER_LINK, FAIL_UNLINK, NO_CLOBBER};
        let folder = tempfile::TempDir::new().expect("folder");
        let dir = DirHandle::open(folder.path()).expect("open");
        std::fs::write(folder.path().join("a.txt"), b"old bytes").expect("a");
        let fresh = b"fresh save arriving right after link";
        let root = folder.path().to_path_buf();
        let link_ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_ran = std::sync::Arc::clone(&link_ran);
        AFTER_LINK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |source: &std::path::Path| {
                hook_ran.store(true, std::sync::atomic::Ordering::SeqCst);
                let tmp = root.join(".editor.tmp");
                std::fs::write(&tmp, fresh).expect("editor tmp");
                std::fs::rename(&tmp, source).expect("atomic save over source");
            }));
        });
        NO_CLOBBER.with(|on| on.set(true));
        let _ = dir.rename_if_absent("a.txt".as_ref(), &dir, ".keeper.aside".as_ref());
        NO_CLOBBER.with(|on| on.set(false));
        AFTER_LINK.with(|hook| *hook.borrow_mut() = None);
        if link_ran.load(std::sync::atomic::Ordering::SeqCst) {
            let preserved = [
                folder.path().join("a.txt"),
                folder.path().join(".keeper.aside"),
            ]
            .into_iter()
            .any(|p| std::fs::read(p).ok().as_deref() == Some(fresh));
            assert!(
                preserved,
                "fresh save was deleted by link+unlink fallback on rename_if_absent"
            );
        }
        assert!(
            !link_ran.load(std::sync::atomic::Ordering::SeqCst),
            "rename_if_absent must not use link_and_unlink fallback"
        );

        // publish_if_absent must report an unlink failure rather than silently returning Ok.
        std::fs::write(folder.path().join("tmp3"), b"body").expect("tmp3");
        NO_CLOBBER.with(|on| on.set(true));
        FAIL_UNLINK.with(|on| on.set(true));
        let unlink_res = dir.publish_if_absent("tmp3".as_ref(), &dir, "c.txt".as_ref());
        FAIL_UNLINK.with(|on| on.set(false));
        NO_CLOBBER.with(|on| on.set(false));
        assert!(
            unlink_res.is_err(),
            "publish_if_absent must propagate unlink errors"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rename_if_absent_refuses_without_atomic_no_clobber() {
        use super::seam::NO_CLOBBER;
        let folder = tempfile::TempDir::new().expect("folder");
        let dir = DirHandle::open(folder.path()).expect("open");
        std::fs::write(folder.path().join("a.txt"), b"user file").expect("a");
        NO_CLOBBER.with(|on| on.set(true));
        let res = dir.rename_if_absent("a.txt".as_ref(), &dir, "b.txt".as_ref());
        NO_CLOBBER.with(|on| on.set(false));
        assert!(
            res.is_err(),
            "rename_if_absent must refuse rather than falling back to statat+rename_over"
        );
        assert_eq!(
            std::fs::read(folder.path().join("a.txt")).expect("a intact"),
            b"user file"
        );
        assert!(!folder.path().join("b.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn link_or_copy_refuses_without_atomic_no_clobber() {
        use super::seam::{NO_CLOBBER, NO_LINK};
        let folder = tempfile::TempDir::new().expect("folder");
        std::fs::create_dir(folder.path().join("from")).expect("from");
        std::fs::create_dir(folder.path().join("to")).expect("to");
        std::fs::write(folder.path().join("from/a.txt"), b"copy body").expect("a");
        let from = DirHandle::open(&folder.path().join("from")).expect("from");
        let to = DirHandle::open(&folder.path().join("to")).expect("to");
        NO_LINK.with(|on| on.set(true));
        NO_CLOBBER.with(|on| on.set(true));
        let res = from.link_or_copy("a.txt".as_ref(), &to, "c.txt".as_ref());
        NO_CLOBBER.with(|on| on.set(false));
        NO_LINK.with(|on| on.set(false));
        assert!(
            res.is_err(),
            "link_or_copy must refuse rather than publishing via non-atomic statat+rename_over"
        );
        assert!(!folder.path().join("to/c.txt").exists());
        let left: Vec<_> = std::fs::read_dir(folder.path().join("to"))
            .expect("to")
            .collect();
        assert!(left.is_empty(), "temp copy must be cleaned up: {left:?}");
    }

    #[cfg(unix)]
    #[test]
    fn rename_dir_if_absent_refuses_regular_file_and_symlink() {
        use super::seam::NO_CLOBBER;
        let folder = tempfile::TempDir::new().expect("folder");
        let dir = DirHandle::open(folder.path()).expect("open");
        std::fs::write(folder.path().join("regular.txt"), b"user").expect("file");
        std::fs::create_dir(folder.path().join("real_dir")).expect("dir");
        std::os::unix::fs::symlink(
            folder.path().join("real_dir"),
            folder.path().join("dir_link"),
        )
        .expect("symlink");
        NO_CLOBBER.with(|on| on.set(true));
        let file_res = dir.rename_dir_if_absent("regular.txt".as_ref(), &dir, "out".as_ref());
        let link_res = dir.rename_dir_if_absent("dir_link".as_ref(), &dir, "out2".as_ref());
        NO_CLOBBER.with(|on| on.set(false));
        assert!(file_res.is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidInput));
        assert!(link_res.is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidInput));
        assert!(!folder.path().join("out").exists());
        assert!(!folder.path().join("out2").exists());
    }
}
