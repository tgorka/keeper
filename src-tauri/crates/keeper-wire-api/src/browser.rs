//! The browser door's fixed facts (KD/AD-6, story E04 S1): the
//! native-messaging host's name, the one extension id it admits, the
//! host-to-browser message limit, and the host manifests Chromium and Google
//! Chrome read.
//!
//! The limits and paths are Chrome's native-messaging documentation's
//! (developer.chrome.com/docs/extensions/develop/concepts/native-messaging):
//! a message from the host is at most 1 MB (`1024*1024` bytes), a message to
//! it at most 64 MiB; the host's `path` is absolute on Linux and macOS, and
//! `allowed_origins` takes no wildcard.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The native-messaging host's name: the manifest's `name` and its file's
/// stem, what the extension passes to `chrome.runtime.connectNative`.
pub const HOST_NAME: &str = "dev.tgorka.keeper";

/// The one extension id the host admits: `web-extension/extension-id`, the
/// one source (a test derives it from `web-extension/extension-key.txt`).
pub const EXTENSION_ID: &str = include_str!("../../../../web-extension/extension-id").trim_ascii();

/// The largest message the host may send the browser, in bytes, its JSON
/// whole (Chrome: "must not exceed 1024*1024").
pub const PART_LIMIT: usize = 1024 * 1024;

/// The manifest's `description`.
const DESCRIPTION: &str = "keeper's browser door";

/// The pinned extension's origin, as the browser passes it in `argv[1]` and
/// as `allowed_origins` names it.
#[must_use]
pub fn origin() -> String {
    format!("chrome-extension://{EXTENSION_ID}/")
}

/// The manifest's file name.
#[must_use]
pub fn manifest_file_name() -> String {
    format!("{HOST_NAME}.json")
}

/// The host manifest pointing at `host_exe` (an absolute path).
#[must_use]
pub fn manifest(host_exe: &Path) -> Value {
    json!({
        "name": HOST_NAME,
        "description": DESCRIPTION,
        "path": host_exe.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": [origin()],
    })
}

/// The system-wide manifest directories on Linux, the Nix module's.
pub const SYSTEM_PATHS: [&str; 2] = [
    "/etc/chromium/native-messaging-hosts",
    "/etc/opt/chrome/native-messaging-hosts",
];

/// The desktop systems whose user manifest directories differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
}

impl Os {
    /// The system this build runs on, where it has a browser door.
    #[must_use]
    pub const fn current() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::MacOs)
        } else if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else {
            None
        }
    }
}

/// The user-level manifest files for Chromium and Google Chrome under
/// `config_dir` (`dirs::config_dir()`: `$XDG_CONFIG_HOME` or `~/.config` on
/// Linux, `~/Library/Application Support` on macOS).
#[must_use]
pub fn user_manifest_paths_for(os: Os, config_dir: &Path) -> [PathBuf; 2] {
    let dirs: [&[&str]; 2] = match os {
        Os::Linux => [&["chromium"], &["google-chrome"]],
        Os::MacOs => [&["Chromium"], &["Google", "Chrome"]],
    };
    dirs.map(|parts| {
        let mut path = config_dir.to_path_buf();
        for part in parts {
            path.push(part);
        }
        path.push("NativeMessagingHosts");
        path.push(manifest_file_name());
        path
    })
}

/// [`user_manifest_paths_for`] this system; none where there is no browser
/// door.
#[must_use]
pub fn user_manifest_paths(config_dir: &Path) -> Vec<PathBuf> {
    Os::current().map_or_else(Vec::new, |os| {
        user_manifest_paths_for(os, config_dir).to_vec()
    })
}

/// Write (`on`) or remove (`off`) the user-level manifests under
/// `config_dir`, pointing at `host_exe` (E04-REQ-16). Nothing is touched on
/// a Nix install (`nix`): the module writes them. `on` with `host_exe`
/// missing or not absolute is an error and writes nothing. Directories are
/// created as needed and the files are 0644; removing a file that is not
/// there is no error. The answer is the files written or removed.
pub fn sync_user_manifests(
    on: bool,
    host_exe: &Path,
    config_dir: &Path,
    nix: bool,
) -> io::Result<Vec<PathBuf>> {
    sync_user_manifests_for(Os::current(), on, host_exe, config_dir, nix)
}

fn sync_user_manifests_for(
    os: Option<Os>,
    on: bool,
    host_exe: &Path,
    config_dir: &Path,
    nix: bool,
) -> io::Result<Vec<PathBuf>> {
    sync_named(os, on, host_exe, config_dir, nix, &mut || {
        ulid::Ulid::new().to_string()
    })
}

/// [`sync_user_manifests_for`], each temporary file named by `unique`.
fn sync_named(
    os: Option<Os>,
    on: bool,
    host_exe: &Path,
    config_dir: &Path,
    nix: bool,
    unique: &mut dyn FnMut() -> String,
) -> io::Result<Vec<PathBuf>> {
    let Some(os) = os else {
        return Ok(Vec::new());
    };
    if nix {
        return Ok(Vec::new());
    }
    let all = user_manifest_paths_for(os, config_dir);
    // A directory between `config_dir` and a manifest that is a symbolic
    // link would carry the write or the removal somewhere else: refused,
    // before anything is touched.
    for path in &all {
        refuse_linked_dirs(config_dir, path)?;
    }
    // A manifest that is a symbolic link is managed elsewhere (home-manager
    // links its own into the Nix store): it is left as it is, either way.
    let paths: Vec<PathBuf> = all.into_iter().filter(|path| !is_link(path)).collect();
    if !on {
        let mut removed = Vec::new();
        for path in paths {
            match std::fs::remove_file(&path) {
                Ok(()) => removed.push(path),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        return Ok(removed);
    }
    if !host_exe.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not an absolute path", host_exe.display()),
        ));
    }
    if !host_exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("keeper's browser host is missing at {}", host_exe.display()),
        ));
    }
    let mut text = serde_json::to_vec_pretty(&manifest(host_exe)).map_err(io::Error::other)?;
    text.push(b'\n');
    // Each browser's manifest on its own: one that cannot be written does
    // not leave the other's stale; every failure is named at the end.
    let mut written = Vec::new();
    let mut failed = Vec::new();
    for path in paths {
        let done = match path.parent() {
            Some(dir) => std::fs::create_dir_all(dir),
            None => Ok(()),
        }
        .and_then(|()| replace_0644(&path, &text, unique));
        match done {
            Ok(true) => written.push(path),
            Ok(false) => {}
            Err(error) => failed.push(format!("{}: {error}", path.display())),
        }
    }
    if failed.is_empty() {
        Ok(written)
    } else {
        Err(io::Error::other(format!(
            "browser manifests not written: {}",
            failed.join("; ")
        )))
    }
}

/// Whether `path` itself is a symbolic link (not followed).
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Refuse when a directory from `base` (excluded) down to `path`'s parent
/// exists as a symbolic link: a write or removal there would land outside
/// the browser's own directory. Directories not there yet are made as
/// directories later.
fn refuse_linked_dirs(base: &Path, path: &Path) -> io::Result<()> {
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    let Ok(below) = dir.strip_prefix(base) else {
        return Ok(());
    };
    let mut at = base.to_path_buf();
    for part in below.components() {
        at.push(part);
        if is_link(&at) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is a symbolic link; keeper writes no browser manifest through it",
                    at.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Write `text` to `path` whole or not at all: a 0644 file made beside it
/// (created exclusively, never through a link), synced, then renamed over
/// `path` — a browser reading the manifest sees the old file or the new one,
/// never an empty or partial one. A symbolic link at `path` is managed
/// elsewhere and left as it is (`Ok(false)`).
/// How many temporary names [`replace_0644`] tries before it gives up.
const TEMP_TRIES: usize = 4;

/// Write `text` to `path` whole or not at all: a 0644 file made beside it
/// (created exclusively, never through a link, named by `unique` and tried
/// again under a new name if one is taken), synced, then renamed over
/// `path` — a browser reading the manifest sees the old file or the new one,
/// never an empty or partial one. A symbolic link at `path` is managed
/// elsewhere and left as it is (`Ok(false)`).
#[cfg(unix)]
fn replace_0644(path: &Path, text: &[u8], unique: &mut dyn FnMut() -> String) -> io::Result<bool> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Write as _;
    let Some(dir) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a manifest path names no directory",
        ));
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mode = Mode::from_raw_mode(0o644);
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut tries = 0;
    let (temp, fd) = loop {
        let temp = dir.join(format!(".{name}.{}.tmp", unique()));
        match rustix::fs::open(&temp, flags, mode) {
            Ok(fd) => break (temp, fd),
            Err(rustix::io::Errno::EXIST) if tries + 1 < TEMP_TRIES => tries += 1,
            Err(error) => return Err(io::Error::from(error)),
        }
    };
    let written = (|| {
        // The umask may have narrowed it: the manifest is world-readable,
        // as the browser's own directory expects.
        rustix::fs::fchmod(&fd, mode).map_err(io::Error::from)?;
        let mut file = std::fs::File::from(fd);
        file.write_all(text)?;
        file.sync_all()?;
        if is_link(path) {
            return Ok(false);
        }
        std::fs::rename(&temp, path)?;
        Ok(true)
    })();
    if !matches!(written, Ok(true)) {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(not(unix))]
fn replace_0644(path: &Path, text: &[u8], _unique: &mut dyn FnMut() -> String) -> io::Result<bool> {
    std::fs::write(path, text).map(|()| true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const KEY: &str = include_str!("../../../../web-extension/extension-key.txt");

    /// Chromium's id of an extension: the SHA-256 of its public key's DER,
    /// the first 16 bytes, each nibble written as `a`..`p`.
    fn id_of(key_base64: &str) -> String {
        use base64::Engine as _;
        use sha2::Digest as _;
        let der = base64::engine::general_purpose::STANDARD
            .decode(key_base64.trim())
            .expect("base64 DER");
        let digest = sha2::Sha256::digest(&der);
        digest[..16]
            .iter()
            .flat_map(|byte| [byte >> 4, byte & 0x0f])
            .map(|nibble| char::from(b'a' + nibble))
            .collect()
    }

    #[test]
    fn the_pinned_id_is_the_keys() {
        assert_eq!(EXTENSION_ID.len(), 32);
        assert_eq!(id_of(KEY), EXTENSION_ID);
        assert_eq!(EXTENSION_ID, "lebdgneckmnncgjalmcdhkpcncbmjfhh");
        assert_eq!(
            origin(),
            "chrome-extension://lebdgneckmnncgjalmcdhkpcncbmjfhh/"
        );
    }

    #[test]
    fn the_manifest_names_the_host_and_the_one_origin() {
        let value = manifest(Path::new("/opt/keeper/keeper-web-host"));
        assert_eq!(
            value,
            json!({
                "name": "dev.tgorka.keeper",
                "description": "keeper's browser door",
                "path": "/opt/keeper/keeper-web-host",
                "type": "stdio",
                "allowed_origins": ["chrome-extension://lebdgneckmnncgjalmcdhkpcncbmjfhh/"],
            })
        );
    }

    #[test]
    fn user_paths_per_system() {
        let config = Path::new("/home/me/.config");
        assert_eq!(
            user_manifest_paths_for(Os::Linux, config),
            [
                PathBuf::from(
                    "/home/me/.config/chromium/NativeMessagingHosts/dev.tgorka.keeper.json"
                ),
                PathBuf::from(
                    "/home/me/.config/google-chrome/NativeMessagingHosts/dev.tgorka.keeper.json"
                ),
            ]
        );
        let support = Path::new("/Users/me/Library/Application Support");
        assert_eq!(
            user_manifest_paths_for(Os::MacOs, support),
            [
                PathBuf::from(
                    "/Users/me/Library/Application Support/Chromium/NativeMessagingHosts/dev.tgorka.keeper.json"
                ),
                PathBuf::from(
                    "/Users/me/Library/Application Support/Google/Chrome/NativeMessagingHosts/dev.tgorka.keeper.json"
                ),
            ]
        );
        assert_eq!(
            SYSTEM_PATHS,
            [
                "/etc/chromium/native-messaging-hosts",
                "/etc/opt/chrome/native-messaging-hosts"
            ]
        );
    }

    fn host_in(dir: &Path) -> PathBuf {
        let host = dir.join("bin").join("keeper-web-host");
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(&host, b"#!/bin/sh\n").unwrap();
        host
    }

    #[test]
    fn on_writes_both_off_removes_both() {
        use std::os::unix::fs::PermissionsExt as _;
        for os in [Os::Linux, Os::MacOs] {
            let tmp = tempfile::tempdir().unwrap();
            let config = tmp.path().join("config");
            let host = host_in(tmp.path());
            let written = sync_user_manifests_for(Some(os), true, &host, &config, false).unwrap();
            assert_eq!(written, user_manifest_paths_for(os, &config));
            for path in &written {
                let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(value, manifest(&host));
                let mode = std::fs::metadata(path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o644, "{}", path.display());
            }
            // Again: the same files, overwritten.
            sync_user_manifests_for(Some(os), true, &host, &config, false).unwrap();
            let removed = sync_user_manifests_for(Some(os), false, &host, &config, false).unwrap();
            assert_eq!(removed, written);
            assert!(written.iter().all(|path| !path.exists()));
            // Off again: nothing there, no error.
            let removed = sync_user_manifests_for(Some(os), false, &host, &config, false).unwrap();
            assert!(removed.is_empty());
        }
    }

    #[test]
    fn a_linked_manifest_is_left_as_it_is_both_ways() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let host = host_in(tmp.path());
        let [linked, plain] = user_manifest_paths_for(Os::Linux, &config);
        let managed = tmp.path().join("store-manifest.json");
        std::fs::write(&managed, b"managed").unwrap();
        std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&managed, &linked).unwrap();

        let written =
            sync_user_manifests_for(Some(Os::Linux), true, &host, &config, false).unwrap();
        assert_eq!(written, vec![plain.clone()]);
        assert!(std::fs::symlink_metadata(&linked)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&managed).unwrap(), b"managed");

        let removed =
            sync_user_manifests_for(Some(Os::Linux), false, &host, &config, false).unwrap();
        assert_eq!(removed, vec![plain]);
        assert!(std::fs::symlink_metadata(&linked)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&managed).unwrap(), b"managed");
    }

    #[test]
    fn a_linked_directory_on_the_way_is_refused_and_nothing_is_touched() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let host = host_in(tmp.path());
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        std::os::unix::fs::symlink(&elsewhere, config.join("chromium")).unwrap();
        let planted = elsewhere.join("NativeMessagingHosts");
        std::fs::create_dir_all(&planted).unwrap();
        std::fs::write(planted.join(manifest_file_name()), b"theirs").unwrap();
        for on in [true, false] {
            let error = sync_user_manifests_for(Some(Os::Linux), on, &host, &config, false)
                .expect_err("a linked directory is refused");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("symbolic link"), "{error}");
        }
        assert_eq!(
            std::fs::read(planted.join(manifest_file_name())).unwrap(),
            b"theirs"
        );
        let [_, chrome] = user_manifest_paths_for(Os::Linux, &config);
        assert!(!chrome.exists(), "nothing written when one path is refused");
    }

    #[test]
    fn a_manifest_is_replaced_whole_never_truncated_in_place() {
        use std::io::Read as _;
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let host = host_in(tmp.path());
        let [chromium, _] = user_manifest_paths_for(Os::Linux, &config);
        std::fs::create_dir_all(chromium.parent().unwrap()).unwrap();
        std::fs::write(&chromium, b"the old manifest").unwrap();
        let before = std::fs::metadata(&chromium).unwrap().ino();
        // A reader that opened the old manifest before the write.
        let mut reader = std::fs::File::open(&chromium).unwrap();

        sync_user_manifests_for(Some(Os::Linux), true, &host, &config, false).unwrap();

        let mut old = Vec::new();
        reader.read_to_end(&mut old).unwrap();
        assert_eq!(
            old, b"the old manifest",
            "the reader's file was not truncated"
        );
        let after = std::fs::metadata(&chromium).unwrap();
        assert_ne!(after.ino(), before, "renamed over, not rewritten in place");
        assert_eq!(after.permissions().mode() & 0o777, 0o644);
        let new: Value = serde_json::from_slice(&std::fs::read(&chromium).unwrap()).unwrap();
        assert_eq!(new, manifest(&host));
        let leftovers: Vec<_> = std::fs::read_dir(chromium.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_taken_temporary_name_is_tried_again_and_a_failing_browser_leaves_the_other_written() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let host = host_in(tmp.path());
        let [chromium, chrome] = user_manifest_paths_for(Os::Linux, &config);
        for path in [&chromium, &chrome] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let taken = |path: &Path, unique: &str| {
            let dir = path.parent().unwrap();
            let name = path.file_name().unwrap().to_string_lossy();
            std::fs::write(dir.join(format!(".{name}.{unique}.tmp")), b"someone's").unwrap();
        };
        // One taken name per browser: each is tried again under the next.
        taken(&chromium, "taken");
        taken(&chrome, "taken");
        let mut names = ["taken", "a", "taken", "b"].into_iter().map(str::to_owned);
        let written = sync_named(Some(Os::Linux), true, &host, &config, false, &mut || {
            names.next().unwrap()
        })
        .unwrap();
        assert_eq!(written, vec![chromium.clone(), chrome.clone()]);
        for path in [&chromium, &chrome] {
            let new: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(new, manifest(&host));
        }

        // Chromium's every try is taken: it fails, named, and Chrome's is
        // still written.
        std::fs::remove_file(&chrome).unwrap();
        let mut names = std::iter::repeat_n("taken".to_owned(), TEMP_TRIES)
            .chain(std::iter::once("c".to_owned()));
        let error = sync_named(Some(Os::Linux), true, &host, &config, false, &mut || {
            names.next().unwrap()
        })
        .unwrap_err();
        assert!(
            error.to_string().contains(&chromium.display().to_string()),
            "{error}"
        );
        assert!(chrome.exists(), "the other browser's manifest is written");
    }

    #[test]
    fn a_nix_install_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let host = host_in(tmp.path());
        for on in [true, false] {
            let touched =
                sync_user_manifests_for(Some(Os::Linux), on, &host, &config, true).unwrap();
            assert!(touched.is_empty());
        }
        assert!(!config.exists());
    }

    #[test]
    fn a_missing_host_is_an_error_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        let missing = tmp.path().join("bin").join("keeper-web-host");
        let error =
            sync_user_manifests_for(Some(Os::Linux), true, &missing, &config, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("keeper-web-host"), "{error}");
        assert!(!config.exists());
        let relative = Path::new("keeper-web-host");
        let error =
            sync_user_manifests_for(Some(Os::Linux), true, relative, &config, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
