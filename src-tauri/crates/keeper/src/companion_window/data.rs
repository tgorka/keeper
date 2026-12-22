//! What the companion window keeps on this device (CO/AD-8): its web data,
//! its sign-in among it, and beside it how the window stood last.
//!
//! **Each connection's web data is its own.** It is a directory with a name
//! made at random (mode 0700; on macOS the name is the identifier of WebKit's
//! data store), and which one is in use is kept beside them. A window that is
//! its connection's first is given a new one ([`make`]), so what an earlier
//! connection left, wherever its removal failed, is never met again. The ones
//! no longer in use ([`old`]) are removed whenever that can be done.

use std::io;
use std::path::{Path, PathBuf};

use crate::companion_process::messages::Geometry;

/// Where every connection's web data is, under the data directory
/// (`keeper_daemon::manifest` lists it as the shell's): its own, never
/// keeper's.
const STORES: &str = "companion/window";
/// The name of the one in use.
const CURRENT: &str = "companion/window.current";
/// How the window stood last.
const GEOMETRY: &str = "companion/window.json";

/// One connection's web data, by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Store(u128);

impl Store {
    fn name(self) -> String {
        format!("{:032x}", self.0)
    }

    fn named(name: &str) -> Option<Self> {
        let store = Self(u128::from_str_radix(name, 16).ok()?);
        (store.name() == name).then_some(store)
    }

    /// WebKit's name for it on macOS.
    pub(crate) fn id(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    pub(crate) fn at(self, data_dir: &Path) -> PathBuf {
        data_dir.join(STORES).join(self.name())
    }
}

/// `at` is a directory, no link to one, of mode 0700 from here on.
fn private(at: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if !std::fs::symlink_metadata(at)?.is_dir() {
        return Err(io::Error::other("the window's web data is not a directory"));
    }
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o700))
}

/// The web data in use, private; `None` when there is none.
pub(crate) fn current(data_dir: &Path) -> io::Result<Option<Store>> {
    let name = match std::fs::read_to_string(data_dir.join(CURRENT)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        name => name?,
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
pub(crate) fn make(data_dir: &Path) -> io::Result<Store> {
    use std::os::unix::fs::DirBuilderExt as _;
    let mut private_dir = std::fs::DirBuilder::new();
    private_dir.mode(0o700);
    let stores = data_dir.join(STORES);
    std::fs::create_dir_all(stores.parent().unwrap_or(data_dir))?;
    match private_dir.create(&stores) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => private(&stores)?,
        done => done?,
    }
    let store = Store(ulid::Ulid::new().0);
    private_dir.create(store.at(data_dir))?;
    whole(&data_dir.join(CURRENT), store.name().as_bytes())?;
    Ok(store)
}

/// No web data is in use from here on.
pub(crate) fn let_go(data_dir: &Path) -> io::Result<()> {
    gone(std::fs::remove_file(data_dir.join(CURRENT)))
}

/// What is there and is not `kept`, each with the store it is, if it is one.
pub(crate) fn old(
    data_dir: &Path,
    kept: Option<Store>,
) -> io::Result<Vec<(PathBuf, Option<Store>)>> {
    let entries = match std::fs::read_dir(data_dir.join(STORES)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut old = Vec::new();
    for entry in entries {
        let entry = entry?;
        let store = entry.file_name().to_str().and_then(Store::named);
        if store.is_none() || store != kept {
            old.push((entry.path(), store));
        }
    }
    Ok(old)
}

/// Remove `at` whole; nothing there is as good. A link is removed itself,
/// never followed.
pub(crate) fn remove(at: &Path) -> io::Result<()> {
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
    let text = std::fs::read(data_dir.join(GEOMETRY)).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Remember how the window stands.
pub(crate) fn remember(data_dir: &Path, geometry: &Geometry) -> io::Result<()> {
    whole(&data_dir.join(GEOMETRY), &serde_json::to_vec(geometry)?)
}

/// `text` at `to`: whole, or what was there.
fn whole(to: &Path, text: &[u8]) -> io::Result<()> {
    let mut new = to.as_os_str().to_owned();
    new.push(".new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, to)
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

        remove(&store.at(dir.path())).expect("the link goes");
        std::fs::remove_dir(dir.path().join(STORES)).expect("gone");
        std::os::unix::fs::symlink(&elsewhere, dir.path().join(STORES)).expect("linked");
        assert!(make(dir.path()).is_err());
        assert_eq!(mode(&elsewhere), 0o755);
        assert_eq!(std::fs::read_dir(&elsewhere).expect("read").count(), 0);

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
            remove(&at).expect("removed");
            remove(&at).expect("twice is once");
        }
        assert_eq!(old(dir.path(), Some(second)).expect("read"), []);
        assert!(second.at(dir.path()).exists() && beside.exists());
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
    }
}
