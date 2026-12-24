//! The folder a bundle is written into (graph-modules E06 S6): which one is
//! taken, and the few things done in it.
//!
//! **Everything goes through the folder's own descriptor.** A folder below it is
//! opened from the one above, never through a link, and a file is made only
//! where nothing has its name. So whatever another program puts in the way while
//! the bundle is written, nothing is written beside the folder and nothing in it
//! is written over: the export stops.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use keeper_graph_api::DRIVE_MARK;
use rustix::fs::{AtFlags, Mode, OFlags};

const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const NO_PATH: &str = "Choose a folder of this computer.";
const NO_FOLDER: &str = "There is no such folder.";
const IN_A_DRIVE: &str =
    "This folder lies in a drive. A bundle is a copy for others: choose a folder outside your drives.";
const KEEPERS_OWN: &str = "keeper keeps its own things there: choose another folder.";

/// An open folder of the bundle.
pub(super) struct Dir(OwnedFd);

/// The folder a person chose, opened, and what it is really called; or why
/// nothing is written into it. `state` is where keeper keeps its own things.
pub(super) fn chosen(folder: &str, state: &Path) -> Result<(Dir, PathBuf), String> {
    let asked = Path::new(folder);
    if !asked.is_absolute() {
        return Err(NO_PATH.to_owned());
    }
    // Where it really lies: a link to a folder of a drive lies in the drive.
    let path = match std::fs::canonicalize(asked) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(NO_FOLDER.to_owned()),
        Err(error) => return Err(unopened(&error)),
    };
    let marked = |at: &Path| std::fs::symlink_metadata(at.join(DRIVE_MARK)).is_ok();
    if path.ancestors().any(marked) {
        return Err(IN_A_DRIVE.to_owned());
    }
    if std::fs::canonicalize(state).is_ok_and(|state| path.starts_with(state)) {
        return Err(KEEPERS_OWN.to_owned());
    }
    let dir = match rustix::fs::open(&path, FOLDER, Mode::empty()) {
        Ok(fd) => Dir(fd),
        Err(rustix::io::Errno::NOTDIR) => return Err(NO_FOLDER.to_owned()),
        Err(error) => return Err(unopened(&error.into())),
    };
    match dir.first().map_err(|error| unopened(&error))? {
        None => Ok((dir, path)),
        // Said by its name: a hidden one is seen by nobody.
        Some(name) => Err(format!(
            "The folder is not empty: it holds “{name}”. Choose an empty one."
        )),
    }
}

fn unopened(error: &io::Error) -> String {
    format!("This folder could not be opened: {error}.")
}

/// Why a file of the bundle does not stand there.
#[derive(Debug)]
pub(super) enum Lost {
    /// What it is a copy of could not be read, and nothing of it is left behind.
    Source(io::Error),
    /// The folder does not take it.
    Folder(io::Error),
}

impl Dir {
    /// The name of something in it; `None` where it is empty.
    pub(super) fn first(&self) -> io::Result<Option<String>> {
        for entry in rustix::fs::Dir::read_from(&self.0)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                return Ok(Some(String::from_utf8_lossy(name).into_owned()));
            }
        }
        Ok(None)
    }

    /// The folder `name` in it, refused where it is a link.
    pub(super) fn child(&self, name: &str) -> io::Result<Dir> {
        Ok(Dir(rustix::fs::openat(
            &self.0,
            one(name)?,
            FOLDER,
            Mode::empty(),
        )?))
    }

    /// A new folder `name` in it, refused where anything has the name.
    pub(super) fn make(&self, name: &str) -> io::Result<()> {
        let mode = Mode::from_bits_truncate(0o777);
        Ok(rustix::fs::mkdirat(&self.0, one(name)?, mode)?)
    }

    /// A new file `name` in it with all of `from`, or none of it.
    pub(super) fn put(&self, name: &str, from: &mut dyn Read) -> Result<(), Lost> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let made = one(name).and_then(|name| {
            let mode = Mode::from_bits_truncate(0o666);
            Ok(rustix::fs::openat(&self.0, name, flags, mode)?)
        });
        let mut file = File::from(made.map_err(Lost::Folder)?);
        let copied = copy(from, &mut file);
        if copied.is_err() {
            // It is this export's own, made a moment ago: half a file is none.
            let _ = rustix::fs::unlinkat(&self.0, name, AtFlags::empty());
        }
        copied
    }
}

fn copy(from: &mut dyn Read, to: &mut File) -> Result<(), Lost> {
    let mut held = vec![0; 128 * 1024];
    loop {
        let n = match from.read(&mut held) {
            Ok(0) => return to.flush().map_err(Lost::Folder),
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Lost::Source(error)),
        };
        to.write_all(&held[..n]).map_err(Lost::Folder)?;
    }
}

/// `name` where it is one step down and nothing else: the names are made or
/// checked before ([`super::export::plain`]), and this is the last look.
fn one(name: &str) -> io::Result<&OsStr> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a name that is no name",
        ));
    }
    Ok(OsStr::new(name))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn refused(folder: &Path, state: &Path) -> String {
        match chosen(&folder.display().to_string(), state) {
            Ok(_) => panic!("taken: {}", folder.display()),
            Err(why) => why,
        }
    }

    /// E06-REQ-19: only an empty folder that is there, outside every drive and
    /// outside keeper's own, whatever way leads to it.
    #[test]
    fn only_an_empty_folder_outside_the_drives_is_taken() {
        let dir = tempfile::tempdir().expect("dir");
        let at = |name: &str| dir.path().join(name);
        for name in [
            "empty",
            "full",
            "drive/.keeper-sync",
            "drive/deep/er",
            "state/in",
        ] {
            std::fs::create_dir_all(at(name)).expect("made");
        }
        std::fs::write(at("full/.hidden"), "x").expect("a file");
        symlink(at("drive/deep/er"), at("way-in")).expect("a link");
        symlink(at("empty"), at("way")).expect("a link");
        let state = at("state");
        let (_, real) = chosen(&at("way").display().to_string(), &state).expect("taken");
        assert_eq!(real, std::fs::canonicalize(at("empty")).expect("real"));
        let full = "The folder is not empty: it holds “.hidden”. Choose an empty one.";
        assert_eq!(refused(&at("full"), &state), full);
        for name in ["drive", "drive/deep/er", "way-in"] {
            assert_eq!(refused(&at(name), &state), IN_A_DRIVE, "{name}");
        }
        assert_eq!(refused(&at("state/in"), &state), KEEPERS_OWN);
        for name in ["none", "full/.hidden"] {
            assert_eq!(refused(&at(name), &state), NO_FOLDER, "{name}");
        }
        assert_eq!(refused(Path::new("empty"), &state), NO_PATH);
        assert_eq!(refused(Path::new(""), &state), NO_PATH);
    }

    /// Nothing is followed and nothing is written over, whoever put it there.
    #[test]
    fn what_stands_in_the_way_stays_and_stops_it() {
        let dir = tempfile::tempdir().expect("dir");
        let (into, beside) = (dir.path().join("into"), dir.path().join("beside"));
        std::fs::create_dir(&into).expect("made");
        std::fs::create_dir(&beside).expect("made");
        let (root, _) = chosen(&into.display().to_string(), Path::new("/none")).expect("taken");
        std::fs::write(into.join("there.md"), "theirs").expect("a file");
        std::fs::write(beside.join("target.md"), "theirs").expect("a file");
        symlink(beside.join("target.md"), into.join("link.md")).expect("a link");
        symlink(beside.join("new.md"), into.join("nowhere.md")).expect("a link");
        symlink(&beside, into.join("folder")).expect("a link");
        for name in ["there.md", "link.md", "nowhere.md", "folder"] {
            let put = root.put(name, &mut &b"ours"[..]);
            assert!(matches!(put, Err(Lost::Folder(_))), "{name}");
            assert!(root.make(name).is_err(), "{name}");
        }
        assert!(root.child("folder").is_err(), "no link is a folder of it");
        for name in ["..", ".", "", "a/b", "../beside/x", "a\0"] {
            assert!(root.put(name, &mut &b"ours"[..]).is_err(), "{name:?}");
            assert!(root.make(name).is_err() && root.child(name).is_err());
        }
        let read = |path: PathBuf| std::fs::read_to_string(path).expect("read");
        assert_eq!(read(into.join("there.md")), "theirs");
        assert_eq!(read(beside.join("target.md")), "theirs");
        let left = std::fs::read_dir(&beside).expect("list").count();
        assert_eq!(left, 1, "nothing was made beside it");
    }

    /// Half a file is none, and what could not be read is told from a folder
    /// that takes nothing.
    #[test]
    fn a_file_is_whole_or_not_there() {
        struct Breaks(bool);
        impl Read for Breaks {
            fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
                if std::mem::replace(&mut self.0, true) {
                    return Err(io::Error::other("gone"));
                }
                to[0] = b'x';
                Ok(1)
            }
        }
        let dir = tempfile::tempdir().expect("dir");
        let (root, path) =
            chosen(&dir.path().display().to_string(), Path::new("/none")).expect("taken");
        assert!(matches!(
            root.put("a", &mut Breaks(false)),
            Err(Lost::Source(_))
        ));
        assert!(!path.join("a").exists());
        root.make("in").expect("made");
        let inside = root.child("in").expect("opened");
        inside.put("b", &mut &b"all\0of it"[..]).expect("written");
        assert_eq!(
            std::fs::read(path.join("in/b")).expect("read"),
            b"all\0of it"
        );
    }
}
