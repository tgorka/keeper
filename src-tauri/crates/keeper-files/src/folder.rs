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
    /// The generation keeper wrote here, and the identity of the marker
    /// file that carries it ([`identity_of`]).
    Here {
        generation: String,
        identity: String,
    },
    /// No marker: not a folder keeper bound (or one whose marker went).
    Missing,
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
    }
    written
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

    /// The identity of the regular file `name` in this directory, stat'ed
    /// without following a link; `None` when it is anything else.
    pub(crate) fn sample(&self, name: &OsStr) -> io::Result<Option<FileSample>> {
        use rustix::fs::{statat, AtFlags};
        let stat = statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(of_stat(&stat).1)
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

    /// The identity of the regular file `name` in this directory, never
    /// through a symlink; `None` when it is anything else.
    pub(crate) fn sample(&self, name: &OsStr) -> io::Result<Option<FileSample>> {
        let meta = std::fs::symlink_metadata(self.path.join(name))?;
        Ok(meta.is_file().then(|| FileSample::from_metadata(&meta)))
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
        match std::fs::File::open(&path) {
            Ok(file) => marker_of(file),
            Err(_) => Marker::Unreadable,
        }
    }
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
}
