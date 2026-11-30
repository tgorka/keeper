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
}

/// What the folder's own marker says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marker {
    /// The generation keeper wrote here.
    Here(String),
    /// No marker: not a folder keeper bound (or one whose marker went).
    Missing,
    /// A marker that cannot be read or parsed: never taken as either.
    Unreadable,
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
    }
    written
}

fn parse_marker(bytes: &[u8]) -> Marker {
    match serde_json::from_slice::<MarkerFile>(bytes) {
        Ok(marker) if !marker.generation.is_empty() => Marker::Here(marker.generation),
        _ => Marker::Unreadable,
    }
}

/// An open directory: what a walk lists and a marker is read through.
pub(crate) struct DirHandle {
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
    path: PathBuf,
}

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

    /// This directory's entries, each stat'ed without following a link;
    /// `true` beside them when one could not be read.
    pub(crate) fn items(&self) -> io::Result<(Vec<Item>, bool)> {
        use std::os::unix::ffi::OsStrExt as _;

        use rustix::fs::{statat, AtFlags, Dir};
        let mut items = Vec::new();
        let mut incomplete = false;
        for entry in Dir::read_from(&self.fd)? {
            let Ok(entry) = entry else {
                incomplete = true;
                continue;
            };
            let name = entry.file_name();
            if name == c"." || name == c".." {
                continue;
            }
            match statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => {
                    let (kind, sample) = of_stat(&stat);
                    items.push(Item {
                        name: OsStr::from_bytes(name.to_bytes()).to_os_string(),
                        kind,
                        sample,
                    });
                }
                Err(_) => incomplete = true,
            }
        }
        Ok((items, incomplete))
    }

    /// The marker `name`, read through this directory's handle.
    pub(crate) fn marker(&self, name: &str) -> Marker {
        use rustix::fs::{fstat, openat, FileType, Mode, OFlags};
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let opened = openat(
            &self.fd,
            MARKER_DIR,
            flags | OFlags::DIRECTORY,
            Mode::empty(),
        )
        .and_then(|dir| openat(&dir, name, flags | OFlags::NONBLOCK, Mode::empty()));
        let fd = match opened {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Marker::Missing,
            Err(_) => return Marker::Unreadable,
        };
        if !fstat(&fd)
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
        {
            return Marker::Unreadable;
        }
        let mut bytes = Vec::new();
        match std::fs::File::from(fd)
            .take(MARKER_LIMIT)
            .read_to_end(&mut bytes)
        {
            Ok(_) => parse_marker(&bytes),
            Err(_) => Marker::Unreadable,
        }
    }
}

/// The kind and, for a regular file, the identity `stat` describes. The
/// field widths of `struct stat` differ by platform, hence the conversions.
#[cfg(unix)]
#[allow(clippy::useless_conversion)]
fn of_stat(stat: &rustix::fs::Stat) -> (ItemKind, Option<FileSample>) {
    use rustix::fs::FileType;
    const NANOS_PER_SEC: i128 = 1_000_000_000;
    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => ItemKind::Dir,
        FileType::RegularFile => ItemKind::File,
        FileType::Symlink => ItemKind::Symlink,
        _ => ItemKind::Other,
    };
    let sample = (kind == ItemKind::File).then(|| FileSample {
        size: u64::try_from(stat.st_size).unwrap_or_default(),
        mtime_ns: i128::from(stat.st_mtime) * NANOS_PER_SEC + i128::from(stat.st_mtime_nsec),
        ctime_ns: i128::from(stat.st_ctime) * NANOS_PER_SEC + i128::from(stat.st_ctime_nsec),
        inode: u64::from(stat.st_ino),
    });
    (kind, sample)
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

    /// This directory's entries; `true` beside them when one could not be read.
    pub(crate) fn items(&self) -> io::Result<(Vec<Item>, bool)> {
        let mut items = Vec::new();
        let mut incomplete = false;
        for entry in std::fs::read_dir(&self.path)? {
            let Ok(entry) = entry else {
                incomplete = true;
                continue;
            };
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                incomplete = true;
                continue;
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
            });
        }
        Ok((items, incomplete))
    }

    /// The marker `name` in this folder.
    pub(crate) fn marker(&self, name: &str) -> Marker {
        let path = self.path.join(MARKER_DIR).join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Marker::Unreadable,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Marker::Missing,
            Err(_) => return Marker::Unreadable,
        }
        let mut bytes = Vec::new();
        match std::fs::File::open(&path)
            .and_then(|file| file.take(MARKER_LIMIT).read_to_end(&mut bytes))
        {
            Ok(_) => parse_marker(&bytes),
            Err(_) => Marker::Unreadable,
        }
    }
}

impl DirHandle {
    /// The path this directory was opened at.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::{marker_name, write_marker, DirHandle, ItemKind, Marker};
    use keeper_folder::volume::MARKER_DIR;

    #[test]
    fn a_written_marker_reads_back_through_the_handle() {
        let folder = tempfile::TempDir::new().expect("folder");
        let name = marker_name("s", "d", "notes");
        let dir = DirHandle::open(folder.path()).expect("open");
        assert_eq!(dir.marker(&name), Marker::Missing);
        write_marker(folder.path(), &name, "01GEN").expect("write");
        assert_eq!(dir.marker(&name), Marker::Here("01GEN".to_owned()));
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
}
