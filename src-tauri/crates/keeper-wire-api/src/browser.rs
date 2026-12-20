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
    let Some(os) = os else {
        return Ok(Vec::new());
    };
    if nix {
        return Ok(Vec::new());
    }
    // A manifest that is a symbolic link is managed elsewhere (home-manager
    // links its own into the Nix store): it is left as it is, either way.
    let paths: Vec<PathBuf> = user_manifest_paths_for(os, config_dir)
        .into_iter()
        .filter(|path| {
            !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
        })
        .collect();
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
    let mut written = Vec::new();
    for path in paths {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_0644(&path, &text)?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(unix)]
fn write_0644(path: &Path, text: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
    file.write_all(text)?;
    file.sync_all()
}

#[cfg(not(unix))]
fn write_0644(path: &Path, text: &[u8]) -> io::Result<()> {
    std::fs::write(path, text)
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
        assert_eq!(EXTENSION_ID, "jdemncdipgfaehipjieehipahajnjeio");
        assert_eq!(
            origin(),
            "chrome-extension://jdemncdipgfaehipjieehipahajnjeio/"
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
                "allowed_origins": ["chrome-extension://jdemncdipgfaehipjieehipahajnjeio/"],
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
