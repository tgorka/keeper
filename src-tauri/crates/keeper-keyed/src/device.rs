//! What is "below the data directory": the folder itself, not its spelling.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use keeper_paths::names::same_entry_folded;
use keeper_paths::protection::{latch_folder, real};

/// A data directory, and the databases that are always there on a protected
/// device.
#[derive(Clone, Debug)]
pub struct Device {
    pub(crate) dir: PathBuf,
    pub(crate) core: &'static [&'static str],
    pub(crate) scan_stores: bool,
}

impl Device {
    /// `core`, with `/` between its parts: those whose absence is damage. A
    /// key is proven on them.
    pub fn new(dir: impl Into<PathBuf>, core: &'static [&'static str]) -> Self {
        Self {
            dir: dir.into(),
            core,
            scan_stores: false,
        }
    }

    /// Also inspect known non-core encrypted stores (other SQLite stores and
    /// `.kseal` sealed files) when neither envelope nor latch stands, so a
    /// partial restore without `CORE` databases still enters recovery instead
    /// of silently starting plain (AD-9, vault format §48 row 2, INV-6).
    #[must_use]
    pub fn with_store_scan(mut self) -> Self {
        self.scan_stores = true;
        self
    }
}

impl Device {
    /// Where the latch lies: `<data directory>.latch`, beside the real data
    /// directory and never beside a link to it, or each spelling would have a
    /// latch of its own.
    pub fn latch(&self) -> std::io::Result<PathBuf> {
        latch_folder(&self.dir)
    }
}

/// A data directory as it is on the disk.
#[derive(Clone, Debug)]
pub(crate) struct Root {
    dir: PathBuf,
    /// Which folder it is, from the first time it was there.
    id: Arc<OnceLock<Id>>,
    core: &'static [&'static str],
}

/// A device and a number on it.
pub(crate) type Id = (u64, u64);

#[cfg(unix)]
pub(crate) fn id(path: &Path) -> Option<Id> {
    use std::os::unix::fs::MetadataExt as _;
    let told = std::fs::metadata(path).ok()?;
    Some((told.dev(), told.ino()))
}

#[cfg(not(unix))]
pub(crate) fn id(_: &Path) -> Option<Id> {
    None
}

/// Strips Windows' `\\?\` extended-length prefix (converting `\\?\UNC\server\share`
/// back to `\\server\share`), as SQLite spells resolved paths without it.
fn strip_windows_prefix(text: &str) -> Cow<'_, str> {
    let Some(rest) = text.strip_prefix(r"\\?\") else {
        return Cow::Borrowed(text);
    };
    if rest
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case(r"UNC\"))
    {
        return Cow::Owned(format!(r"\\{}", &rest[4..]));
    }
    Cow::Borrowed(rest)
}

/// `path` as SQLite spells it: Windows' own form of a resolved path has a
/// prefix SQLite does not give.
pub(crate) fn spelled(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        if let Some(text) = path.to_str() {
            return match strip_windows_prefix(text) {
                Cow::Borrowed(stripped) if stripped.len() == text.len() => path,
                stripped => stripped.into_owned().into(),
            };
        }
    }
    path
}

pub(crate) fn same_path_folded(one: &Path, other: &Path) -> bool {
    let (mut one, mut other) = (one.components(), other.components());
    loop {
        match (one.next(), other.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => match (a.as_os_str().to_str(), b.as_os_str().to_str()) {
                (Some(a), Some(b)) if same_entry_folded(a, b) => {}
                _ => return false,
            },
            _ => return false,
        }
    }
}

impl Root {
    /// `device` as it stands, also where its directory is still to be made.
    pub fn of(device: &Device) -> std::io::Result<Self> {
        let dir = real(&device.dir)?;
        let root = Self {
            dir: spelled(dir),
            id: Arc::default(),
            core: device.core,
        };
        root.id();
        Ok(root)
    }

    /// Which folder this directory is, as soon as it is there.
    fn id(&self) -> Option<Id> {
        self.id.get().copied().or_else(|| {
            let found = id(&self.dir)?;
            Some(*self.id.get_or_init(|| found))
        })
    }

    /// Where in this directory `file` lies, or `None` where it is elsewhere.
    /// SQLite has made `file` absolute and followed its links. A folder of it
    /// that is this directory under another name (a bind mount, another case)
    /// counts too.
    pub fn inside<'a>(&self, file: &'a Path) -> Option<&'a Path> {
        // Capture the folder's identity as soon as it exists, even when the
        // first lookup matches by spelling.
        let own = self.id();
        if let Ok(rest) = file.strip_prefix(&self.dir) {
            return Some(rest);
        }
        let Some(own) = own else {
            // Nothing is there yet: the name counts, in any case.
            return file.ancestors().skip(1).find_map(|folder| {
                same_path_folded(folder, &self.dir).then(|| file.strip_prefix(folder).ok())?
            });
        };
        file.ancestors()
            .skip(1)
            .find(|folder| id(folder) == Some(own))
            .and_then(|folder| file.strip_prefix(folder).ok())
    }

    /// Whether `dir` is this root itself or lies inside it.
    pub fn covers(&self, dir: &Path) -> bool {
        let resolved = real(dir).map(spelled).unwrap_or_else(|_| dir.to_path_buf());
        let own = self.id();
        if resolved == self.dir || resolved.strip_prefix(&self.dir).is_ok() {
            return true;
        }
        if let Some(own) = own {
            if id(&resolved) == Some(own) {
                return true;
            }
            return resolved
                .ancestors()
                .skip(1)
                .any(|folder| id(folder) == Some(own));
        }
        same_path_folded(&resolved, &self.dir)
            || resolved
                .ancestors()
                .skip(1)
                .any(|folder| same_path_folded(folder, &self.dir))
    }

    /// Canonical/spelled root directory path.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn core(&self) -> impl Iterator<Item = (&'static str, PathBuf)> + '_ {
        self.core.iter().map(|name| (*name, self.dir.join(name)))
    }

    /// Whether `rest`, a place inside, is a core database, under any name that
    /// is the same one on a disk that tells no case apart.
    pub fn is_core(&self, rest: &Path) -> bool {
        self.core.iter().any(|name| {
            let mut parts = rest.components();
            name.split('/').all(|part| {
                let found = parts.next().and_then(|found| found.as_os_str().to_str());
                found.is_some_and(|found| same_entry_folded(found, part))
            }) && parts.next().is_none()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_core_database_is_known_by_every_name_a_mac_gives_it() {
        let dir = tempfile::tempdir().expect("a directory");
        let core = &["keeper.db", "wire/state.db"];
        let root = Root::of(&Device::new(dir.path(), core)).expect("there");
        // The last begins with the sign for degrees Kelvin.
        for name in [
            "keeper.db",
            "Keeper.DB",
            "WIRE/State.db",
            "\u{212a}eeper.db",
        ] {
            assert!(root.is_core(Path::new(name)), "{name}");
        }
        for name in [
            "state.db",
            "wire",
            "wire/state.db/x",
            "keeper.db-wal",
            "a/keeper.db",
        ] {
            assert!(!root.is_core(Path::new(name)), "{name}");
        }
    }

    /// The folder itself counts: here it has another name by now, as it has
    /// under a bind mount or in another case on a Mac.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_known_by_itself_under_another_name() {
        let dir = tempfile::tempdir().expect("a directory");
        let (data, moved) = (dir.path().join("data"), dir.path().join("moved"));
        std::fs::create_dir_all(data.join("wire")).expect("made");
        let root = Root::of(&Device::new(&data, &[])).expect("there");
        std::fs::rename(&data, &moved).expect("moved");
        let inside = moved.join("wire/state.db");
        assert_eq!(root.inside(&inside), Some(Path::new("wire/state.db")));
        assert_eq!(root.inside(&dir.path().join("a.db")), None);
    }

    /// Told before the directory was made, as at the very first start: the
    /// first lookup matches by spelling (`strip_prefix`), with no unrelated
    /// lookup in between, and still captures the folder's identity before a
    /// rename.
    #[cfg(unix)]
    #[test]
    fn a_folder_made_after_it_was_named_is_known_by_itself_too() {
        let dir = tempfile::tempdir().expect("a directory");
        let real = dir.path().canonicalize().expect("there");
        let (data, moved) = (real.join("data"), real.join("moved"));
        let root = Root::of(&Device::new(&data, &[])).expect("told");
        // Nothing is there: the name counts, in any case.
        let other_case = real.join("DATA/a.db");
        assert_eq!(root.inside(&other_case), Some(Path::new("a.db")));
        assert_eq!(root.inside(&real.join("date/a.db")), None);
        std::fs::create_dir(&data).expect("made");
        // Fast path matches by spelling; no unrelated lookup before rename.
        assert_eq!(root.inside(&data.join("a.db")), Some(Path::new("a.db")));
        std::fs::rename(&data, &moved).expect("moved");
        assert_eq!(root.inside(&moved.join("a.db")), Some(Path::new("a.db")));
        assert_eq!(root.inside(&real.join("a.db")), None);
    }

    #[test]
    fn windows_extended_and_unc_prefixes_are_stripped() {
        assert_eq!(
            strip_windows_prefix(r"\\?\C:\Users\alice\data"),
            r"C:\Users\alice\data"
        );
        assert_eq!(
            strip_windows_prefix(r"\\?\UNC\server\share\data"),
            r"\\server\share\data"
        );
        assert_eq!(
            strip_windows_prefix(r"\\?\unc\server\share\data"),
            r"\\server\share\data"
        );
        assert_eq!(
            strip_windows_prefix(r"C:\Users\alice\data"),
            r"C:\Users\alice\data"
        );
        assert_eq!(
            strip_windows_prefix(r"\\server\share\data"),
            r"\\server\share\data"
        );
    }
}
