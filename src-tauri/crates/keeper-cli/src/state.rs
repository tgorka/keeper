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
/// For the app's own data directory, it asks for the vault's files alone by
/// name and never opens any database there (a keeper may be at work there).
/// For an explicit `--state`/`--data-dir`/`--data` outside the app's directory,
/// it also probes known encrypted stores so a partial restore without envelope
/// or latch enters recovery rather than being claimed as plain (B1, INV-6).
pub fn tell(args: &[std::ffi::OsString]) -> Result<(), keeper_keyed::Failed> {
    let untold = keeper_keyed::begin()?;
    untold.without_a_key(&places(args)).map(drop)
}

/// Whether a directory stands closed under protection (`D-118`, `E02-REQ-14`,
/// `INV-6`), kept inside `state` so no other module of `keeper-cli` names
/// `keeper_keyed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosedState {
    /// Protected and locked; opening keeper unlocks this device.
    Locked,
    /// Protected but damaged or incomplete; recovery is needed before opening.
    Recovery,
}

fn device_for(dir: &Path) -> keeper_keyed::Device {
    let device = keeper_keyed::Device::new(dir, &[]);
    // Never open any database inside the app's own data directory; for explicit
    // standalone state dirs outside it, scan known encrypted stores (B1, INV-6).
    let inside_app = refuse_app_dir_beside(dir, app_data_dir().as_deref()).is_err();
    if inside_app {
        device
    } else {
        device.with_store_scan()
    }
}

/// Vault-filename-only protection check on `dir` (opens zero databases; safe
/// before acquiring `keeper.lock` so a second process never opens a database
/// while another process holds the lock).
#[must_use]
pub fn closed_vault_only(dir: &Path) -> Option<ClosedState> {
    match keeper_keyed::inspect(&keeper_keyed::Device::new(dir, &[])) {
        keeper_keyed::ProtectionStanding::Never => None,
        keeper_keyed::ProtectionStanding::Locked => Some(ClosedState::Locked),
        keeper_keyed::ProtectionStanding::Recovery => Some(ClosedState::Recovery),
    }
}

/// How protection stands on `dir` (`D-118`, `E02-REQ-14`, `INV-6`): vault
/// filenames only for the app's data directory; vault filenames plus known
/// encrypted-store headers for explicit standalone state directories outside it.
/// Returns `None` when unprotected (`INV-2`).
#[must_use]
pub fn closed(dir: &Path) -> Option<ClosedState> {
    match keeper_keyed::inspect(&device_for(dir)) {
        keeper_keyed::ProtectionStanding::Never => None,
        keeper_keyed::ProtectionStanding::Locked => Some(ClosedState::Locked),
        keeper_keyed::ProtectionStanding::Recovery => Some(ClosedState::Recovery),
    }
}

/// Root-directory flags whose value must be checked even when the directory
/// itself does not exist yet (a surviving `<dir>.latch` sibling still locks it).
const ROOT_FLAGS: [&[u8]; 3] = [b"--state", b"--data-dir", b"--data"];

/// The app's data directory, every root directory named by `--state`,
/// `--data-dir`, or `--data` (whether or not it exists yet), and any other
/// existing directory named by an argument.
fn places(args: &[std::ffi::OsString]) -> Vec<keeper_keyed::Device> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut dirs: Vec<PathBuf> = app_data_dir().into_iter().collect();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        let bytes = arg.as_bytes();
        if ROOT_FLAGS.contains(&bytes) {
            if let Some(next) = iter.next().filter(|value| !value.is_empty()) {
                dirs.push(PathBuf::from(next));
            }
            continue;
        }
        if let Some(at) = bytes
            .iter()
            .position(|byte| *byte == b'=')
            .filter(|_| bytes.starts_with(b"-"))
        {
            let flag = &bytes[..at];
            let value = &bytes[at + 1..];
            if !value.is_empty() {
                let path = PathBuf::from(std::ffi::OsStr::from_bytes(value));
                if ROOT_FLAGS.contains(&flag) || path.is_dir() {
                    dirs.push(path);
                }
            }
            continue;
        }
        let path = PathBuf::from(arg);
        if path.is_dir() {
            dirs.push(path);
        }
    }
    // Startup `tell` runs before any lock is taken; keep it vault-filename-only
    // so a second process never opens databases while another process holds
    // `keeper.lock`. Standalone commands run `closed()` (with store scan)
    // before claiming or opening a state.
    dirs.into_iter()
        .map(|dir| keeper_keyed::Device::new(dir, &[]))
        .collect()
}

/// Non-mutating check that `path` does not lie at or under `app` once links
/// and `..` are resolved.
fn refuse_app_dir_beside(path: &Path, app: Option<&Path>) -> Result<(), String> {
    if let Some(app) = app {
        let resolve = |p: &Path| resolved(p).map_err(|e| format!("{}: {e}", p.display()));
        if resolve(path)?.starts_with(resolve(app)?) {
            return Err(NOT_OURS.to_owned());
        }
    }
    Ok(())
}

/// Non-mutating guard for `debug app-start`: refuses any directory at or under
/// the app's data directory and any directory locked by protection, without
/// creating directories or writing `.keeper-cli`.
pub fn check_debug_dir(dir: &Path) -> Result<(), String> {
    refuse_app_dir_beside(dir, app_data_dir().as_deref())?;
    if keeper_keyed::is_dir_shut(dir) {
        return Err(keeper_keyed::Why::Locked.sentence().to_owned());
    }
    Ok(())
}

/// Claim `state` for keeper-cli: create it (mode 0700) when absent, accept
/// it when it carries the marker, refuse it when it lies in the app's data
/// directory, is locked by protection, or holds the app's layout without a
/// marker, and otherwise write the marker.
pub fn claim(state: &Path) -> Result<(), String> {
    claim_beside(state, app_data_dir().as_deref())
}

/// [`claim`] against an explicit app data directory (`None`: the platform
/// has none).
fn claim_beside(state: &Path, app: Option<&Path>) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    refuse_app_dir_beside(state, app)?;
    if keeper_keyed::is_dir_shut(state) {
        return Err(keeper_keyed::Why::Locked.sentence().to_owned());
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

/// `path` with every symbolic link of its existing part resolved (including
/// dangling links) and its missing part (which holds no link) normalised by
/// its words, so `..` or a link cannot lead a path into the app's data
/// directory unseen. Only metadata is read; nothing is opened.
fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    resolved_depth(path, 0)
}

fn resolved_depth(path: &Path, depth: u8) -> std::io::Result<PathBuf> {
    if depth > 40 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "too many levels of symbolic links",
        ));
    }
    let absolute = std::path::absolute(path)?;
    let mut base = absolute.as_path();
    let mut missing = Vec::new();
    let mut out = loop {
        match base.canonicalize() {
            Ok(real) => break real,
            Err(_) => {
                // Follow a dangling symlink instead of treating it as a plain
                // missing name, so a link into a not-yet-created app dir is caught.
                if let Ok(target) = std::fs::read_link(base) {
                    let next = if target.is_absolute() {
                        target
                    } else {
                        base.parent().unwrap_or(Path::new("/")).join(target)
                    };
                    break resolved_depth(&next, depth + 1)?;
                }
                match (base.components().next_back(), base.parent()) {
                    (Some(last), Some(parent)) => {
                        missing.push(last);
                        base = parent;
                    }
                    // Nothing of it exists, not even the root.
                    _ => break PathBuf::new(),
                }
            }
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

    /// Every directory an argument names is asked about, however it is given,
    /// including absent roots passed to `--state`, `--data-dir`, or `--data`.
    #[test]
    fn a_directory_is_found_in_any_argument() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_str().expect("text");
        let absent = dir.path().join("absent-root");
        let absent_str = absent.to_str().expect("text");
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
        assert_eq!(found(&["keeper-cli", "serve", "--state", absent_str]), 1);
        assert_eq!(
            found(&["keeper-cli", "serve", &format!("--state={absent_str}")]),
            1
        );
        assert_eq!(
            found(&[
                "keeper-cli",
                "accounts",
                "domains",
                "--data-dir",
                absent_str
            ]),
            1
        );
        assert_eq!(
            found(&[
                "keeper-cli",
                "debug",
                "app-start",
                &format!("--data={absent_str}")
            ]),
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
