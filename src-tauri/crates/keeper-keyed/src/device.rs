//! What is "below the data directory": the folder itself, not its spelling.

use std::path::{Path, PathBuf};

/// A data directory, and the databases that are always there on a protected
/// device.
#[derive(Clone, Debug)]
pub struct Device {
    pub(crate) dir: PathBuf,
    pub(crate) core: &'static [&'static str],
}

impl Device {
    /// `core`, with `/` between its parts: those whose absence is damage. A
    /// key is proven on them.
    pub fn new(dir: impl Into<PathBuf>, core: &'static [&'static str]) -> Self {
        Self {
            dir: dir.into(),
            core,
        }
    }
}

/// A data directory as it is on the disk.
#[derive(Clone, Debug)]
pub(crate) struct Root {
    dir: PathBuf,
    id: Option<Id>,
    core: &'static [&'static str],
}

type Id = (u64, u64);

#[cfg(unix)]
fn id(dir: &Path) -> Option<Id> {
    use std::os::unix::fs::MetadataExt as _;
    let told = std::fs::metadata(dir).ok()?;
    Some((told.dev(), told.ino()))
}

#[cfg(not(unix))]
fn id(_: &Path) -> Option<Id> {
    None
}

/// `path` as SQLite spells it: Windows' own form of a resolved path has a
/// prefix SQLite does not give.
fn spelled(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(text) if cfg!(windows) => text.into(),
        _ => path,
    }
}

impl Root {
    /// `device` as it stands. The directory is there.
    pub fn of(device: &Device) -> std::io::Result<Self> {
        let dir = std::fs::canonicalize(&device.dir)?;
        Ok(Self {
            id: id(&dir),
            dir: spelled(dir),
            core: device.core,
        })
    }

    /// Where in this directory `file` lies, or `None` where it is elsewhere.
    /// SQLite has made `file` absolute and followed its links. A folder of it
    /// that is this directory under another name (a bind mount, another case)
    /// counts too.
    pub fn inside<'a>(&self, file: &'a Path) -> Option<&'a Path> {
        if let Ok(rest) = file.strip_prefix(&self.dir) {
            return Some(rest);
        }
        let own = self.id?;
        file.ancestors()
            .skip(1)
            .find(|folder| id(folder) == Some(own))
            .and_then(|folder| file.strip_prefix(folder).ok())
    }

    pub fn core(&self) -> impl Iterator<Item = (&'static str, PathBuf)> + '_ {
        self.core.iter().map(|name| (*name, self.dir.join(name)))
    }

    /// Whether `rest`, a place inside, is a core database.
    pub fn is_core(&self, rest: &Path) -> bool {
        self.core.iter().any(|name| Path::new(name) == rest)
    }
}

/// What a store may be called in an error or a log. The names of a domain and a
/// person stand in many a file's name, so only the names keeper itself gives
/// are said, and of any other its ending.
pub(crate) fn said(rest: &Path) -> String {
    const OURS: [&str; 5] = [
        "keeper.db",
        "archive.db",
        "wire/state.db",
        "a2ui/a2ui.db",
        "agents.db",
    ];
    if let Some(ours) = OURS.iter().find(|ours| Path::new(ours) == rest) {
        return (*ours).to_owned();
    }
    let ending = rest.extension().and_then(|ending| ending.to_str());
    match ending.filter(|ending| ending.bytes().all(|byte| byte.is_ascii_alphanumeric())) {
        Some(ending) => format!("a *.{ending} file"),
        None => "a file".to_owned(),
    }
}
