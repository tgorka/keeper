//! A state directory of keeper-cli's own (story 123.3, DR-4, XR-11): the
//! app and keeper-cli never share a data directory, so the lock never stands
//! between them. The marker `<state>/.keeper-cli` is written the first time
//! keeper-cli opens a directory that holds only 113.5's layout; one that
//! holds the app's layout (`keeper.db` or `hq/`) and no marker is refused,
//! and so is any directory at or under the app's own data directory, before
//! anything there is created, opened or written.

use std::path::{Component, Path, PathBuf};

/// The marker's file name.
pub const MARKER: &str = ".keeper-cli";

/// The sentence a directory that is not keeper-cli's own is refused with.
pub const NOT_OURS: &str =
    "This directory was not written by keeper-cli. Use a state directory of keeper-cli's own.";

/// The app's data directory under the platform's data directory (the shell's
/// `DesktopPlatform::data_dir`, keeper-core's `container::DATA_DIR_NAME`).
const APP_DATA_DIR: &str = "dev.tgorka.keeper";

/// The app's data directory, when the platform has one.
pub fn app_data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|base| base.join(APP_DATA_DIR))
}

/// Tells how the data stands in every directory this call may reach: the app's,
/// and each one its arguments name (D-118). keeper-cli has no key, so where
/// anything of protection stands, or where that cannot be told, the databases
/// below are locked for it: nothing is opened, made or taken for damaged.
///
/// It asks for the vault's files alone, by their names. The first bytes of a
/// database would tell too, but keeper-cli opens nothing of the app's, not even
/// to look: a keeper may be at work there.
pub fn tell(args: &[std::ffi::OsString]) -> Result<(), keeper_keyed::Failed> {
    let untold = keeper_keyed::begin()?;
    untold.without_a_key(&places(args)).map(drop)
}

/// The app's data directory, and every directory an argument names, alone or
/// behind an option's `=`.
fn places(args: &[std::ffi::OsString]) -> Vec<keeper_keyed::Device> {
    use std::os::unix::ffi::OsStrExt as _;
    let named = args.iter().skip(1).map(|arg| {
        let bytes = arg.as_bytes();
        let value = bytes
            .iter()
            .position(|byte| *byte == b'=')
            .filter(|_| bytes.starts_with(b"-"))
            .map_or(bytes, |at| &bytes[at + 1..]);
        PathBuf::from(std::ffi::OsStr::from_bytes(value))
    });
    app_data_dir()
        .into_iter()
        .chain(named.filter(|path| path.is_dir()))
        .map(|dir| keeper_keyed::Device::new(dir, &[]))
        .collect()
}

/// Claim `state` for keeper-cli: create it (mode 0700) when absent, accept
/// it when it carries the marker, refuse it when it lies in the app's data
/// directory or holds the app's layout without a marker, and otherwise
/// write the marker.
pub fn claim(state: &Path) -> Result<(), String> {
    claim_beside(state, app_data_dir().as_deref())
}

/// [`claim`] against an explicit app data directory (`None`: the platform
/// has none).
fn claim_beside(state: &Path, app: Option<&Path>) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    if let Some(app) = app {
        let resolve = |p: &Path| resolved(p).map_err(|e| format!("{}: {e}", p.display()));
        if resolve(state)?.starts_with(resolve(app)?) {
            return Err(NOT_OURS.to_owned());
        }
    }
    if !state.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)
            .map_err(|e| format!("{}: {e}", state.display()))?;
    }
    let marker = state.join(MARKER);
    if marker.exists() {
        return Ok(());
    }
    if state.join("keeper.db").exists() || state.join("hq").exists() {
        return Err(NOT_OURS.to_owned());
    }
    std::fs::write(&marker, "keeper-cli state directory\n")
        .map_err(|e| format!("{}: {e}", marker.display()))
}

/// `path` with every symbolic link of its existing part resolved and its
/// missing part (which holds no link) normalised by its words, so `..` or a
/// link cannot lead a path into the app's data directory unseen. Only
/// metadata is read; nothing is opened.
fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut base = absolute.as_path();
    let mut missing = Vec::new();
    let mut out = loop {
        match base.canonicalize() {
            Ok(real) => break real,
            Err(_) => match (base.components().next_back(), base.parent()) {
                (Some(last), Some(parent)) => {
                    missing.push(last);
                    base = parent;
                }
                // Nothing of it exists, not even the root.
                _ => break PathBuf::new(),
            },
        }
    };
    for component in missing.into_iter().rev() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(word) => out.push(word),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every directory an argument names is asked about, however it is given.
    #[test]
    fn a_directory_is_found_in_any_argument() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_str().expect("text");
        let args = |words: &[&str]| -> Vec<std::ffi::OsString> {
            words.iter().map(std::ffi::OsString::from).collect()
        };
        let app = usize::from(app_data_dir().is_some());
        let found = |words: &[&str]| places(&args(words)).len() - app;
        assert_eq!(found(&["keeper-cli", "serve", "--state", path]), 1);
        assert_eq!(
            found(&["keeper-cli", "serve", &format!("--state={path}")]),
            1
        );
        assert_eq!(found(&["keeper-cli", "files", "ls", "a=b", "--json"]), 0);
    }

    fn names(dir: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .expect("ls")
            .map(|e| e.expect("entry").file_name())
            .collect();
        names.sort();
        names
    }

    /// DR-4: no directory at or under the app's data directory is adopted,
    /// however it is named, and nothing is written there.
    #[test]
    fn a_state_in_the_app_s_data_directory_is_refused_and_untouched() {
        let root = tempfile::tempdir().expect("tempdir");
        let app = root.path().join("data/dev.tgorka.keeper");
        let server = app.join("hq/servers/srv");
        std::fs::create_dir_all(&server).expect("app layout");
        std::os::unix::fs::symlink(&server, root.path().join("link")).expect("symlink");
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).expect("outside");

        for state in [
            app.clone(),
            server.clone(),
            app.join("new/deeper"),
            outside.join("../data/dev.tgorka.keeper/hq/servers/srv"),
            outside.join("missing/../../data/dev.tgorka.keeper/fresh"),
            root.path().join("link"),
            root.path().join("link/new"),
        ] {
            assert_eq!(
                claim_beside(&state, Some(&app)),
                Err(NOT_OURS.to_owned()),
                "{}",
                state.display()
            );
        }
        assert_eq!(names(&server), Vec::<std::ffi::OsString>::new());
        assert_eq!(names(&app), vec![std::ffi::OsString::from("hq")]);
        assert_eq!(names(&outside), Vec::<std::ffi::OsString>::new());
    }

    /// An empty directory, a missing one and 113.5's layout beside the app's
    /// data directory are still adopted (keeper-hq's driver needs them).
    #[test]
    fn empty_missing_and_113_5_states_beside_the_app_are_adopted() {
        let root = tempfile::tempdir().expect("tempdir");
        let app = root.path().join("data/dev.tgorka.keeper");
        std::fs::create_dir_all(&app).expect("app");
        let empty = root.path().join("empty");
        std::fs::create_dir(&empty).expect("empty");
        let layout = root.path().join("data/dev.tgorka.keeper-cli-state");
        std::fs::create_dir_all(layout.join("replica")).expect("113.5 layout");
        let missing = root.path().join("fresh/state");

        for state in [&empty, &layout, &missing] {
            assert_eq!(
                claim_beside(state, Some(&app)),
                Ok(()),
                "{}",
                state.display()
            );
            assert!(state.join(MARKER).is_file(), "{}", state.display());
        }
        assert_eq!(claim_beside(&empty, None), Ok(()));
    }
}
