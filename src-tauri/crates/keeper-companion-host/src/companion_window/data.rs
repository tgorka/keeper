//! What the companion window keeps on this device (CO/AD-8): its web data,
//! its sign-in among it, and beside it how the window stood last.
//!
//! **Each connection's web data is its own.** It is a directory with a name
//! made at random (mode 0700; on macOS the name is the identifier of WebKit's
//! data store), and which one is in use is kept beside them. A window that is
//! its connection's first is given a new one ([`make`]), so what an earlier
//! connection left, wherever its removal failed, is never met again. The ones
//! no longer in use ([`old`]) are removed whenever that can be done.
//!
//! Nothing here goes through a link: the folder all of it is in, and the one
//! the web data is in, are the person's own directories, or nothing is read,
//! written or removed there ([`own`]).

use std::io;
use std::path::{Path, PathBuf};

use crate::companion_process::messages::Geometry;

/// Where every connection's web data is, under the data directory
/// (`keeper_daemon::manifest` lists it as the shell's): its own, never
/// keeper's.
const STORES: &str = "companion/window";
/// The folder all of it is in.
const FOLDER: &str = "companion";
/// The name of the one in use.
const CURRENT: &str = "companion/window.current";
/// The conversation that stood in the window last, in its web data: it goes with it.
const LAST: &str = "last";
/// The longest it is kept or read: two ids and no more.
const LAST_MOST: u64 = 1024;
/// The longest `window.current` is read (a 32-char hex store id plus newline).
const CURRENT_MOST: u64 = 128;
/// How the window stood last.
const GEOMETRY: &str = "companion/window.json";
/// The longest `window.json` is read.
const GEOMETRY_MOST: u64 = 4096;

/// Sequence for unique same-directory staging files in [`whole`].
static TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One connection's web data, by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Store(u128);

impl Store {
    fn name(self) -> String {
        format!("{:032x}", self.0)
    }

    fn named(name: &str) -> Option<Self> {
        let store = Self(u128::from_str_radix(name, 16).ok()?);
        (store.name() == name).then_some(store)
    }

    /// WebKit's name for it on macOS.
    #[must_use]
    pub fn id(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    #[must_use]
    pub fn at(self, data_dir: &Path) -> PathBuf {
        data_dir.join(STORES).join(self.name())
    }
}

/// Whether `at` is there; an error when it is anything but a directory of the
/// person's own, a link to one among them.
fn own(at: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let found = match std::fs::symlink_metadata(at) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        found => found?,
    };
    if !found.is_dir() || found.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::Error::other("not a directory of the person's own"));
    }
    Ok(true)
}

/// Whether the folder all of it is in is there.
fn folder(data_dir: &Path) -> io::Result<bool> {
    own(&data_dir.join(FOLDER))
}

/// Where every connection's web data is, when it is there.
fn stores(data_dir: &Path) -> io::Result<Option<PathBuf>> {
    let at = data_dir.join(STORES);
    Ok((folder(data_dir)? && own(&at)?).then_some(at))
}

/// `at` is a directory of the person's own, of mode 0700 from here on.
fn private(at: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if !own(at)? {
        return Err(io::ErrorKind::NotFound.into());
    }
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o700))
}

/// Read a regular file (never following a symlink or blocking on a FIFO) up to
/// `limit` bytes; `Ok(None)` when it is not a regular file or exceeds `limit`.
fn read_bounded(at: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    use std::io::Read as _;

    use rustix::fs::{Mode, OFlags};

    let fd = match rustix::fs::open(
        at,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::ISDIR) => {
            return Ok(None);
        }
        Err(error) => {
            let io_err = io::Error::from(error);
            // Special files such as Unix sockets fail open() with ENXIO/EOPNOTSUPP
            // before handle metadata is available; classify confirmed non-regular
            // leaves as absent while preserving regular-file errors.
            if std::fs::symlink_metadata(at).is_ok_and(|meta| !meta.file_type().is_file()) {
                return Ok(None);
            }
            return Err(io_err);
        }
    };
    let file = std::fs::File::from(fd);
    if !file.metadata()?.file_type().is_file() {
        return Ok(None);
    }
    let mut text = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut text)?;
    Ok((text.len() as u64 <= limit).then_some(text))
}

/// The web data in use, private; `None` when there is none.
pub fn current(data_dir: &Path) -> io::Result<Option<Store>> {
    if stores(data_dir)?.is_none() {
        return Ok(None);
    }
    let bytes = match read_bounded(&data_dir.join(CURRENT), CURRENT_MOST) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(None) => return Ok(None),
        Ok(Some(bytes)) => bytes,
        Err(error) => return Err(error),
    };
    let Ok(name) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let Some(store) = Store::named(name.trim_end()) else {
        return Ok(None);
    };
    match private(&store.at(data_dir)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        done => done.map(|()| Some(store)),
    }
}

/// New web data, in use from here on.
pub fn make(data_dir: &Path) -> io::Result<Store> {
    use std::os::unix::fs::DirBuilderExt as _;
    let mut private_dir = std::fs::DirBuilder::new();
    private_dir.mode(0o700);
    for part in [FOLDER, STORES] {
        let at = data_dir.join(part);
        match private_dir.create(&at) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                own(&at)?;
            }
            done => done?,
        }
    }
    private(&data_dir.join(STORES))?;
    let store = Store(ulid::Ulid::new().0);
    private_dir.create(store.at(data_dir))?;
    whole(&data_dir.join(CURRENT), store.name().as_bytes())?;
    Ok(store)
}

/// No web data is in use from here on.
pub fn let_go(data_dir: &Path) -> io::Result<()> {
    if !folder(data_dir)? {
        return Ok(());
    }
    gone(std::fs::remove_file(data_dir.join(CURRENT)))
}

/// What is there and is not `kept`, each with the store it is, if it is one.
pub fn old(data_dir: &Path, kept: Option<Store>) -> io::Result<Vec<(PathBuf, Option<Store>)>> {
    let Some(stores) = stores(data_dir)? else {
        return Ok(Vec::new());
    };
    let mut old = Vec::new();
    for entry in std::fs::read_dir(stores)? {
        let entry = entry?;
        let store = entry.file_name().to_str().and_then(Store::named);
        if store.is_none() || store != kept {
            old.push((entry.path(), store));
        }
    }
    Ok(old)
}

/// Remove `at`, one of [`old`]'s, whole; nothing there is as good. A link is
/// removed itself, never followed, and the way to it is looked at again.
pub fn remove(data_dir: &Path, at: &Path) -> io::Result<()> {
    if stores(data_dir)?.as_deref() != at.parent() {
        return Err(io::Error::other("no web data of the window's"));
    }
    match std::fs::symlink_metadata(at) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(found) if found.is_dir() => gone(std::fs::remove_dir_all(at)),
        Ok(_) => gone(std::fs::remove_file(at)),
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// How the window stood last, if it ever did.
pub(crate) fn geometry(data_dir: &Path) -> Option<Geometry> {
    if !folder(data_dir).ok()? {
        return None;
    }
    let text = read_bounded(&data_dir.join(GEOMETRY), GEOMETRY_MOST).ok()??;
    serde_json::from_slice(&text).ok()
}

/// Remember how the window stands.
pub(crate) fn remember(data_dir: &Path, geometry: &Geometry) -> io::Result<()> {
    write(data_dir, GEOMETRY, &serde_json::to_vec(geometry)?)
}

/// The ids of the conversation that stood in the window of this web data last,
/// its environment's first.
pub(super) fn last(web_data: &Path) -> Option<(String, String)> {
    let text = read_bounded(&web_data.join(LAST), LAST_MOST).ok()??;
    serde_json::from_slice(&text).ok()
}

/// Remember which conversation stands there now, or that none does.
pub(super) fn stands(web_data: &Path, now: Option<&(String, String)>) -> io::Result<()> {
    let at = web_data.join(LAST);
    let text = now.map(serde_json::to_vec).transpose()?;
    match text.filter(|text| text.len() as u64 <= LAST_MOST) {
        Some(text) => whole(&at, &text),
        None => gone(std::fs::remove_file(at)),
    }
}

/// `text` at `to`: whole, or what was there. Uses a unique same-directory
/// staging name so overlapping writers never clobber each other's temp file;
/// retries on collision and only unlinks a file this call created.
fn whole(to: &Path, text: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let (new, mut file) = {
        let mut created = None;
        for _ in 0..64 {
            let seq = TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut candidate = to.as_os_str().to_owned();
            candidate.push(format!(".{}.{seq}.new", std::process::id()));
            match std::fs::File::create_new(&candidate) {
                Ok(file) => {
                    created = Some((candidate, file));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        created.ok_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists))?
    };
    let written = file
        .write_all(text)
        .and_then(|()| std::fs::rename(&new, to));
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    written
}

/// `text` at `name` of the folder all of it is in, when that is the person's
/// own: whole, or what was there.
pub(crate) fn write(data_dir: &Path, name: &str, text: &[u8]) -> io::Result<()> {
    if !folder(data_dir)? {
        return Err(io::ErrorKind::NotFound.into());
    }
    whole(&data_dir.join(name), text)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn mode(at: &Path) -> u32 {
        std::fs::metadata(at).expect("meta").permissions().mode() & 0o777
    }

    /// Web data is a directory of mode 0700 with a name of its own, found
    /// again as the one in use, private again when it was made looser.
    #[test]
    fn each_web_data_is_private_and_its_own() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(current(dir.path()).expect("read"), None);
        let first = make(dir.path()).expect("made");
        let at = first.at(dir.path());
        assert_eq!((mode(&at), mode(at.parent().expect("in"))), (0o700, 0o700));
        assert_eq!(current(dir.path()).expect("read"), Some(first));
        assert_eq!(crate::companion_process::data_store(&at), Some(first.id()));
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).expect("755");
        assert_eq!(current(dir.path()).expect("read"), Some(first));
        assert_eq!(mode(&at), 0o700);

        let second = make(dir.path()).expect("made");
        assert!(first != second && at.exists());
        assert_eq!(current(dir.path()).expect("read"), Some(second));
        let_go(dir.path()).expect("let go");
        assert_eq!(current(dir.path()).expect("read"), None);
        let_go(dir.path()).expect("twice is once");
    }

    /// A link in its place, or in the place of all of them, is never
    /// followed; a name that is none is none.
    #[test]
    fn a_link_is_not_web_data() {
        let dir = tempfile::tempdir().expect("dir");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("made");
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).expect("755");
        let store = make(dir.path()).expect("made");
        std::fs::remove_dir(store.at(dir.path())).expect("gone");
        assert_eq!(current(dir.path()).expect("read"), None, "no longer there");
        std::os::unix::fs::symlink(&elsewhere, store.at(dir.path())).expect("linked");
        assert!(current(dir.path()).is_err());

        remove(dir.path(), &store.at(dir.path())).expect("the link goes");
        std::fs::remove_dir(dir.path().join(STORES)).expect("gone");
        std::os::unix::fs::symlink(&elsewhere, dir.path().join(STORES)).expect("linked");
        assert!(make(dir.path()).is_err());
        assert_eq!(mode(&elsewhere), 0o755);
        assert_eq!(std::fs::read_dir(&elsewhere).expect("read").count(), 0);

        std::fs::remove_file(dir.path().join(STORES)).expect("gone");
        make(dir.path()).expect("made");
        for name in ["", "../../elsewhere", "0", &"F".repeat(32)] {
            std::fs::write(dir.path().join(CURRENT), name).expect("written");
            assert_eq!(current(dir.path()).expect("read"), None, "{name}");
        }
    }

    /// Everything there but the one in use is old, whatever it is, and goes
    /// whole; nothing beside it does.
    #[test]
    fn only_old_web_data_is_removed() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(old(dir.path(), None).expect("read"), []);
        let first = make(dir.path()).expect("made");
        std::fs::create_dir_all(first.at(dir.path()).join("storage")).expect("made");
        std::fs::write(first.at(dir.path()).join("storage/cookies"), "c").expect("written");
        let second = make(dir.path()).expect("made");
        let stores = dir.path().join(STORES);
        std::fs::write(stores.join("cookies"), "c").expect("written");
        let beside = dir.path().join("companion/beside");
        std::fs::create_dir(&beside).expect("made");
        std::os::unix::fs::symlink(&beside, stores.join("link")).expect("linked");

        let mut found = old(dir.path(), Some(second)).expect("read");
        found.sort();
        let mut expected = vec![
            (first.at(dir.path()), Some(first)),
            (stores.join("cookies"), None),
            (stores.join("link"), None),
        ];
        expected.sort();
        assert_eq!(found, expected);
        for (at, _) in found {
            remove(dir.path(), &at).expect("removed");
            remove(dir.path(), &at).expect("twice is once");
        }
        assert!(
            remove(dir.path(), &beside).is_err(),
            "nothing beside them goes"
        );
        assert_eq!(old(dir.path(), Some(second)).expect("read"), []);
        assert!(second.at(dir.path()).exists() && beside.exists());
    }

    /// Which conversation stood there is kept by its ids in the web data, and
    /// goes with it; anything else there is none.
    #[test]
    fn the_last_conversation_is_the_web_datas() {
        let dir = tempfile::tempdir().expect("dir");
        let store = make(dir.path()).expect("made");
        let at = store.at(dir.path());
        assert_eq!(last(&at), None);
        let one = ("env-1".to_owned(), "t1".to_owned());
        stands(&at, Some(&one)).expect("kept");
        assert_eq!(last(&at), Some(one.clone()));
        stands(&at, None).expect("forgotten");
        stands(&at, None).expect("twice is once");
        assert_eq!(last(&at), None);
        let long = ("env-1".to_owned(), "t".repeat(2_000));
        stands(&at, Some(&one)).expect("kept");
        stands(&at, Some(&long)).expect("not kept");
        assert_eq!(last(&at), None, "nor what was there before it");
        for text in ["", "{", "[1,2]", "[\"a\"]"] {
            std::fs::write(at.join(LAST), text).expect("written");
            assert_eq!(last(&at), None, "{text}");
        }
        remove(dir.path(), &at).expect("removed");
        assert!(stands(&at, Some(&one)).is_err(), "nothing is made again");
    }

    /// How the window stood is read back; nothing, or anything else, is a
    /// window that never stood.
    #[test]
    fn how_the_window_stood_is_remembered() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(geometry(dir.path()), None);
        make(dir.path()).expect("made");
        let stood = Geometry {
            width: 900,
            height: 700,
            place: Some((10, 20)),
            maximized: true,
        };
        remember(dir.path(), &stood).expect("written");
        assert_eq!(geometry(dir.path()), Some(stood));
        std::fs::write(dir.path().join(GEOMETRY), "{").expect("written");
        assert_eq!(geometry(dir.path()), None);

        // Overflow past the size limit and symlinked files are rejected cleanly.
        let store = make(dir.path()).expect("store");
        let at = store.at(dir.path());
        let mut padded = br#"["env-1","t1"]"#.to_vec();
        padded.resize(usize::try_from(LAST_MOST).expect("usize"), b' ');
        padded.extend_from_slice(b"trailing-garbage");
        std::fs::write(at.join(LAST), &padded).expect("padded");
        assert_eq!(last(&at), None, "overflow past LAST_MOST rejected");

        // Core-M1: leaf symlinks pointing to valid files are never followed.
        let outside = tempfile::tempdir().expect("outside");
        let outside_last = outside.path().join("last");
        std::fs::write(&outside_last, br#"["env-1","t9"]"#).expect("write");
        let _ = std::fs::remove_file(at.join(LAST));
        std::os::unix::fs::symlink(&outside_last, at.join(LAST)).expect("symlink last");
        assert_eq!(last(&at), None, "leaf symlink for LAST rejected");

        let outside_geom = outside.path().join("geometry");
        std::fs::write(
            &outside_geom,
            serde_json::to_vec(&stood).expect("geom json"),
        )
        .expect("write");
        let _ = std::fs::remove_file(dir.path().join(GEOMETRY));
        std::os::unix::fs::symlink(&outside_geom, dir.path().join(GEOMETRY)).expect("symlink geom");
        assert_eq!(
            geometry(dir.path()),
            None,
            "leaf symlink for GEOMETRY rejected"
        );
        let _ = std::fs::remove_file(dir.path().join(GEOMETRY));

        let outside_current = outside.path().join("current");
        std::fs::write(&outside_current, store.name()).expect("write");
        let _ = std::fs::remove_file(dir.path().join(CURRENT));
        std::os::unix::fs::symlink(&outside_current, dir.path().join(CURRENT))
            .expect("symlink current");
        assert_eq!(
            current(dir.path()).expect("current"),
            None,
            "leaf symlink for CURRENT rejected"
        );
        let _ = std::fs::remove_file(dir.path().join(CURRENT));
        let _ = std::fs::remove_file(at.join(LAST));

        // Core-M1: a Unix-domain socket marker and a writerless FIFO are treated
        // as absent (`Ok(None)` / `None`), never blocking or aborting startup.
        let sock_path = dir.path().join(CURRENT);
        let _listener = std::os::unix::net::UnixListener::bind(&sock_path).expect("unix socket");
        assert_eq!(
            current(dir.path()).expect("socket current must not fail startup"),
            None,
            "unix socket for CURRENT treated as absent"
        );
        drop(_listener);
        let _ = std::fs::remove_file(&sock_path);

        let fifo_path = at.join(LAST);
        let mkfifo = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("mkfifo");
        assert!(mkfifo.success(), "mkfifo succeeded");
        assert_eq!(
            last(&at),
            None,
            "writerless FIFO for LAST returns None without blocking"
        );
        let _ = std::fs::remove_file(&fifo_path);

        // Core-S9: a pre-existing staging path collision is skipped, not deleted.
        let next_seq = TEMP.load(std::sync::atomic::Ordering::Relaxed);
        let mut collide = at.join(LAST).into_os_string();
        collide.push(format!(".{}.{next_seq}.new", std::process::id()));
        let collide = PathBuf::from(collide);
        std::fs::write(&collide, b"keep-me").expect("sentinel");
        stands(&at, Some(&("env-1".into(), "t3".into()))).expect("write past collision");
        assert_eq!(last(&at), Some(("env-1".into(), "t3".into())));
        assert_eq!(
            std::fs::read(&collide).expect("pre-existing file preserved"),
            b"keep-me"
        );
        let _ = std::fs::remove_file(&collide);

        // Concurrent writers use unique staging names and leave no temp files behind.
        std::thread::scope(|s| {
            for i in 0..8 {
                let at = &at;
                s.spawn(move || {
                    for j in 0..5 {
                        let pair = (format!("env-{i}"), format!("t-{j}"));
                        stands(at, Some(&pair)).expect("write");
                    }
                });
            }
        });
        assert!(last(&at).is_some());
        let leftover: Vec<_> = std::fs::read_dir(&at)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".new"))
            .collect();
        assert!(leftover.is_empty(), "leftover staging files: {leftover:?}");
    }
}
