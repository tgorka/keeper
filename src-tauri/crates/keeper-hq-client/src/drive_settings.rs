//! A person's `settings/keeper.toml` on their own personal drive (story
//! home 4.4): the one live layer reader both modes run — the
//! embedded app and `keeperd` (which streams the resolved [`DriveLayers`] to
//! the window over `drive_settings`).
//!
//! - Reads only from the one personal domain (`DomainKind::Personal`); from
//!   none when the person holds several personal domains (and reports why in
//!   Settings); never from a group or general domain.
//! - Keeps the last good copy in `<data_dir>/hq/drive-settings.json` (private
//!   mode `0600`), tied to `(server, actor_id, domain)`. Loaded at start
//!   before the network answers and kept while the drive is out of reach or
//!   while the file does not parse; dropped on confirmed deletion, sign-out,
//!   account change, or when multiple personal domains are held.
//! - Never writes into the chosen-settings database (`keeper.db` /
//!   `wire/state.db`): taking a line out or deleting the file immediately
//!   restores the chosen value.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_accounts_api::DomainKind;
use keeper_core::config::{
    self, parse_drive_settings, DriveLayers, LayerFault, LayerFaultKind, LayerTier,
};
use keeper_core::org_account::layout::DeviceClass;
use keeper_files::{Files, FilesError, Target};
use keeper_files_api::ids::EMPTY_CONTENT_ID;
use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_settings_api::home::DeviceFacts;
use serde::{Deserialize, Serialize};

use crate::{databases, lock, Hq, LocalOpen};

/// Drive-relative path of the person's own keeper settings file.
pub const DRIVE_SETTINGS_PATH: &str = "settings/keeper.toml";

/// File name under `<data_dir>/hq/` holding the last good copy.
const CACHE_FILE: &str = "drive-settings.json";

/// Upper bound on `settings/keeper.toml` size so a pathological file cannot
/// exhaust memory.
const MAX_FILE_BYTES: u64 = 256 * 1024;

/// How long [`follow`] settles after a change before re-reading.
const SETTLE: Duration = Duration::from_millis(150);

/// Initial wait before [`follow`] retries after an unreachable / pending read
/// when no change ticks sooner; doubles up to [`RETRY_MAX`] so a stalled or
/// closed-keyring state never polls every 5 seconds indefinitely.
#[cfg(not(test))]
const RETRY: Duration = Duration::from_secs(5);
#[cfg(test)]
const RETRY: Duration = Duration::from_millis(200);

/// Longest wait between background [`follow`] retries when nothing changes.
#[cfg(not(test))]
const RETRY_MAX: Duration = Duration::from_secs(60);
#[cfg(test)]
const RETRY_MAX: Duration = Duration::from_millis(800);

/// The last good copy of `settings/keeper.toml` kept beside the device-local
/// replicas, tied to server, organisation account, actor, and personal domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedDriveSettings {
    pub server: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub actor_id: String,
    pub domain: String,
    pub drive: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
    pub text: String,
}

/// Path to the last good copy on disk (`<data_dir>/hq/drive-settings.json`).
#[must_use]
pub fn cache_path(data_dir: &Path) -> PathBuf {
    databases::root(data_dir).join(CACHE_FILE)
}

/// Display path shown in Settings (`<domain>/settings/keeper.toml`).
#[must_use]
pub fn display_path(domain: &str) -> PathBuf {
    PathBuf::from(format!("{domain}/{DRIVE_SETTINGS_PATH}"))
}

/// Device facts constructed at boot before `Hq` starts, using the same
/// device-id rule as `Hq::device_facts`.
#[must_use]
pub fn boot_device_facts(data_dir: &Path, device_name: &str, class: DeviceClass) -> DeviceFacts {
    let id = keeper_settings::identity::device_id(data_dir).unwrap_or_default();
    DeviceFacts {
        id,
        name: device_name.to_owned(),
        class: class.as_str().to_owned(),
    }
}

/// Outcome of reading `<data_dir>/hq/drive-settings.json`.
///
/// Only [`CacheRead::Absent`] means no cache file stands there. Unreadable,
/// symlinked, non-regular, sealed (`.kseal`), or corrupt-JSON files are never
/// treated as empty and never silently overwritten or deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheRead {
    /// Neither `drive-settings.json` nor `drive-settings.json.kseal` exists.
    Absent,
    /// A valid cached copy read from disk.
    Loaded(CachedDriveSettings),
    /// The file (or its `.kseal` companion, parent directory, symlink, or
    /// non-regular entry) could not be read safely.
    Unreadable(String),
    /// The file opened cleanly, but its JSON is malformed.
    Corrupt(String),
}

/// Read the last good copy from disk, distinguishing absent from unreadable or
/// corrupt files.
#[must_use]
pub fn load_cached(data_dir: &Path) -> CacheRead {
    cache_io::read(data_dir)
}

/// Write the last good copy atomically with private file permissions (`0600`
/// on Unix) inside a private (`0700`) directory. Refuses without modifying the
/// disk when an existing file is unreadable, symlinked, sealed (`.kseal`), or
/// corrupt JSON.
pub fn save_cached(data_dir: &Path, cached: &CachedDriveSettings) -> std::io::Result<()> {
    cache_io::write(data_dir, cached)
}

/// Remove a readable, valid cached copy from disk, ignoring `NotFound`.
/// Refuses without deleting when the file is unreadable, symlinked, sealed
/// (`.kseal`), or corrupt JSON.
pub fn clear_cached(data_dir: &Path) {
    if let Err(error) = cache_io::remove(data_dir) {
        tracing::warn!(%error, "could not remove cached drive settings; leaving file untouched");
    }
}

/// Single filesystem seam for `<data_dir>/hq/drive-settings.json`.
///
/// Ready for encryption story 1.8 to swap directly to
/// `keeper_ports::sealed::Store::DriveSettings` via `keeper_ports::sealed::files()`.
/// Intentionally does **not** call `keeper_ports::sealed::files()` yet (which
/// requires the startup side installer from 1.8), while already matching its
/// fail-closed guarantees:
/// - Uses `keeper_ports::sealed::open_folder` on Unix so dangling ancestor
///   symlinks and searchable-but-unlistable directories fail closed instead of
///   looking absent.
/// - Only an absent file (with no `.kseal` companion, checked case-insensitively)
///   returns [`CacheRead::Absent`].
/// - Unreadable, symlinked, non-regular, `.kseal`, or corrupt-JSON files are
///   **never** treated as empty, **never** overwritten, and **never** deleted.
/// - Note: before story 1.8 switches this seam to `keeper_ports::sealed::files()`
///   (which uses dirfd `openat(..., O_NOFOLLOW | O_NONBLOCK)`), pathname checks
///   cannot completely eliminate external out-of-process TOCTOU replacement.
mod cache_io {
    use std::io::{self, ErrorKind, Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, PoisonError};

    use keeper_ports::sealed::SEALED_ENDING;

    use super::{cache_path, CacheRead, CachedDriveSettings};

    static IO_LOCK: Mutex<()> = Mutex::new(());

    fn append_ending(path: &Path, ending: &str) -> PathBuf {
        let mut os = path.as_os_str().to_os_string();
        os.push(ending);
        PathBuf::from(os)
    }

    #[cfg(unix)]
    fn check_parent(parent: &Path) -> Result<bool, String> {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        match open_folder(parent, LinkedFolder::Followed) {
            Ok(Some(_)) => Ok(true),
            Ok(None) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    #[cfg(not(unix))]
    fn check_parent(parent: &Path) -> Result<bool, String> {
        match std::fs::metadata(parent) {
            Ok(meta) if meta.is_dir() => {
                let _ = std::fs::read_dir(parent).map_err(|error| error.to_string())?;
                Ok(true)
            }
            Ok(_) => Err("cached drive settings folder is not a directory".to_owned()),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut cur = Some(parent);
                while let Some(path) = cur {
                    match std::fs::symlink_metadata(path) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            return Err("cached drive settings ancestor is a broken symbolic link"
                                .to_owned());
                        }
                        Ok(meta) if meta.is_dir() => {
                            let _ = std::fs::read_dir(path).map_err(|err| err.to_string())?;
                            return Ok(false);
                        }
                        Ok(_) => {
                            return Err(
                                "cached drive settings ancestor is not a directory".to_owned()
                            );
                        }
                        Err(err) if err.kind() == ErrorKind::NotFound => {
                            cur = path.parent();
                        }
                        Err(err) => return Err(err.to_string()),
                    }
                }
                Ok(false)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn has_sealed_companion(path: &Path) -> Result<bool, String> {
        let sealed = append_ending(path, SEALED_ENDING);
        match std::fs::symlink_metadata(&sealed) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        // Catch mixed-case & Unicode-folded `.kseal` companions (e.g. `.KSEAL`,
        // `.Kseal`, `.kſeal`) even on case-sensitive volumes.
        let (Some(parent), Some(plain_name)) =
            (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return Ok(false);
        };
        let entries = match std::fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| keeper_settings::publish::is_sealed_companion(name, plain_name))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn read_locked(data_dir: &Path) -> CacheRead {
        let path = cache_path(data_dir);
        if let Some(parent) = path.parent() {
            match check_parent(parent) {
                Ok(false) => return CacheRead::Absent,
                Ok(true) => {}
                Err(reason) => return CacheRead::Unreadable(reason),
            }
        }
        match has_sealed_companion(&path) {
            Ok(true) => {
                return CacheRead::Unreadable(
                    "a sealed drive-settings file stands here".to_owned(),
                );
            }
            Ok(false) => {}
            Err(reason) => return CacheRead::Unreadable(reason),
        }
        let lmeta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return CacheRead::Absent,
            Err(error) => return CacheRead::Unreadable(error.to_string()),
        };
        if lmeta.file_type().is_symlink() {
            return CacheRead::Unreadable("cached drive settings is a symbolic link".to_owned());
        }
        if !lmeta.file_type().is_file() {
            return CacheRead::Unreadable("cached drive settings is not a regular file".to_owned());
        }
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) => return CacheRead::Unreadable(error.to_string()),
        };
        let fmeta = match file.metadata() {
            Ok(meta) => meta,
            Err(error) => return CacheRead::Unreadable(error.to_string()),
        };
        if !fmeta.file_type().is_file() {
            return CacheRead::Unreadable("cached drive settings is not a regular file".to_owned());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
                return CacheRead::Unreadable(
                    "cached drive settings changed while opening".to_owned(),
                );
            }
        }
        let mut bytes = Vec::new();
        if let Err(error) = file.read_to_end(&mut bytes) {
            return CacheRead::Unreadable(error.to_string());
        }
        match serde_json::from_slice::<CachedDriveSettings>(&bytes) {
            Ok(cached) => CacheRead::Loaded(cached),
            Err(error) => CacheRead::Corrupt(error.to_string()),
        }
    }

    pub(super) fn read(data_dir: &Path) -> CacheRead {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        read_locked(data_dir)
    }

    pub(super) fn write(data_dir: &Path, cached: &CachedDriveSettings) -> io::Result<()> {
        let bytes = serde_json::to_vec(cached).map_err(io::Error::other)?;
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        match read_locked(data_dir) {
            CacheRead::Absent | CacheRead::Loaded(_) => {}
            CacheRead::Unreadable(reason) => {
                return Err(io::Error::new(ErrorKind::PermissionDenied, reason));
            }
            CacheRead::Corrupt(reason) => {
                return Err(io::Error::new(ErrorKind::InvalidData, reason));
            }
        }
        let path = cache_path(data_dir);
        if let Some(parent) = path.parent() {
            ensure_private_dir(parent)?;
        }
        let staged = path.with_extension("json.new");
        clear_stale_staged(&staged)?;
        let written =
            write_private_file(&staged, &bytes).and_then(|()| std::fs::rename(&staged, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        written?;
        if let Some(parent) = path.parent() {
            sync_dir(parent)?;
        }
        Ok(())
    }

    pub(super) fn remove(data_dir: &Path) -> io::Result<bool> {
        let _guard = IO_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        match read_locked(data_dir) {
            CacheRead::Absent => return Ok(false),
            CacheRead::Loaded(_) => {}
            CacheRead::Unreadable(reason) => {
                return Err(io::Error::new(ErrorKind::PermissionDenied, reason));
            }
            CacheRead::Corrupt(reason) => {
                return Err(io::Error::new(ErrorKind::InvalidData, reason));
            }
        }
        let path = cache_path(data_dir);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
        if let Some(parent) = path.parent() {
            sync_dir(parent)?;
        }
        Ok(true)
    }

    fn clear_stale_staged(staged: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(staged) {
            Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_file() => {
                match std::fs::remove_file(staged) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error),
                }
            }
            Ok(_) => Err(io::Error::new(
                ErrorKind::InvalidData,
                "staged drive settings path is not a regular file",
            )),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    #[cfg(unix)]
    fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;
        if dir.exists() {
            return Ok(());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }

    #[cfg(not(unix))]
    fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)
    }

    #[cfg(unix)]
    fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    #[cfg(not(unix))]
    fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    #[cfg(unix)]
    fn sync_dir(dir: &Path) -> io::Result<()> {
        std::fs::File::open(dir)?.sync_all()
    }

    #[cfg(not(unix))]
    fn sync_dir(_dir: &Path) -> io::Result<()> {
        Ok(())
    }
}

/// Drop the drive settings layer from memory and delete its cached copy on
/// disk (sign-out, account change, forget).
pub fn clear(data_dir: &Path) {
    clear_cached(data_dir);
    config::install_drive_layers(None);
}

/// Load and install the last good copy at process startup before `Hq` or the
/// network answers. Returns `true` when a cached copy was installed.
pub fn install_cached_at_boot(data_dir: &Path, device: &DeviceFacts) -> bool {
    install_cached_at_boot_lazy(data_dir, || device.clone())
}

/// Like [`install_cached_at_boot`], constructing [`DeviceFacts`] only when a
/// valid cached copy is present on disk so callers never probe `cache_path`
/// directly outside this module's single I/O seam.
pub fn install_cached_at_boot_lazy(data_dir: &Path, device: impl FnOnce() -> DeviceFacts) -> bool {
    let cached = match load_cached(data_dir) {
        CacheRead::Loaded(cached) => cached,
        CacheRead::Absent => return false,
        CacheRead::Unreadable(reason) | CacheRead::Corrupt(reason) => {
            tracing::warn!(
                %reason,
                "cached drive settings could not be read at boot; leaving file untouched"
            );
            return false;
        }
    };
    let facts = device();
    let parsed = parse_drive_settings(
        &display_path(&cached.domain),
        &cached.domain,
        &cached.text,
        &facts,
    );
    if !parsed.parsed {
        return false;
    }
    config::install_drive_layers(Some(parsed.layers));
    true
}

/// Outcome of one evaluation pass of `settings/keeper.toml` over `Hq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evaluation {
    /// Not settled yet (replicas still opening or first discovery in flight);
    /// leave whatever is currently installed (e.g. boot cache) untouched.
    KeepCurrent { retry: bool },
    /// Install this exact drive layer (`None` clears it). `retry` is true when
    /// the drive or file bytes were out of reach and should be checked again.
    Install {
        layers: Option<DriveLayers>,
        retry: bool,
    },
}

enum Snapshot {
    Pending,
    SignedOut,
    MultiplePersonal,
    NoPersonal,
    Personal {
        server: String,
        account_id: Option<String>,
        actor_id: String,
        domain: String,
        linked: bool,
        held: bool,
    },
}

fn snapshot(hq: &Hq) -> Snapshot {
    // Check `Hq`'s in-memory readiness BEFORE reading `hq.sign_in.account()`
    // so a closed keyring or still-opening startup never polls the OS keyring
    // while `Hq` has no open pairing yet. Release `hq.inner` before calling
    // `sign_in.account()`.
    {
        let inner = lock(&hq.inner);
        if inner.keyring_closed.is_some() {
            return Snapshot::Pending;
        }
        match inner.local_open {
            LocalOpen::Opening | LocalOpen::Failed(_) => return Snapshot::Pending,
            LocalOpen::Open => {}
        }
        if inner.server.is_none() || inner.pairing.is_none() {
            return Snapshot::SignedOut;
        }
    }
    let account_id = match hq.sign_in.account() {
        crate::signin::AccountState::SignedOut(_) => return Snapshot::SignedOut,
        crate::signin::AccountState::Unread(_) => return Snapshot::Pending,
        crate::signin::AccountState::SignedIn(acc) => Some(acc.account),
        crate::signin::AccountState::NoAccount => None,
    };
    let inner = lock(&hq.inner);
    if inner.keyring_closed.is_some() {
        return Snapshot::Pending;
    }
    match inner.local_open {
        LocalOpen::Opening | LocalOpen::Failed(_) => return Snapshot::Pending,
        LocalOpen::Open => {}
    }
    let (Some(server), Some(pairing)) = (inner.server.as_ref(), inner.pairing.as_ref()) else {
        return Snapshot::SignedOut;
    };
    let asking = inner.discovering && !inner.answered && !inner.offline;
    if asking && inner.domains.domains.is_empty() {
        return Snapshot::Pending;
    }
    let personal: Vec<&str> = inner
        .domains
        .domains
        .iter()
        .filter(|d| d.kind == DomainKind::Personal)
        .map(|d| d.name.as_str())
        .collect();
    match personal.as_slice() {
        [] => Snapshot::NoPersonal,
        [only] => {
            let db = inner.dbs.iter().find(|db| db.name == *only);
            Snapshot::Personal {
                server: server.as_str().to_owned(),
                account_id,
                actor_id: pairing.actor_id.clone(),
                domain: (*only).to_owned(),
                linked: db.is_some_and(|db| db.linked),
                held: db.is_some(),
            }
        }
        _ => Snapshot::MultiplePersonal,
    }
}

fn multiple_personal_layers() -> DriveLayers {
    DriveLayers {
        overrides: Default::default(),
        faults: vec![LayerFault {
            kind: LayerFaultKind::MultiplePersonalDomains,
            path: PathBuf::from(DRIVE_SETTINGS_PATH),
            tier: Some(LayerTier::DriveShared),
            folder: None,
            key: None,
            line: None,
            message: "This device opens more than one personal drive, so settings/keeper.toml is \
                      not read from any of them."
                .to_owned(),
        }],
    }
}

fn parse_cached(cached: Option<&CachedDriveSettings>, device: &DeviceFacts) -> Option<DriveLayers> {
    let cached = cached?;
    let parsed = parse_drive_settings(
        &display_path(&cached.domain),
        &cached.domain,
        &cached.text,
        device,
    );
    parsed.parsed.then_some(parsed.layers)
}

fn broken_with_fallback(
    cached: Option<&CachedDriveSettings>,
    device: &DeviceFacts,
    mut faults: Vec<LayerFault>,
) -> DriveLayers {
    let fallback = parse_cached(cached, device);
    if fallback.is_some() {
        for fault in &mut faults {
            if !fault.message.contains("last good copy") {
                if let Some((first, rest)) = fault.message.split_once('\n') {
                    fault.message = format!("{first}; the last good copy is kept in force\n{rest}");
                } else {
                    fault
                        .message
                        .push_str("; the last good copy is kept in force");
                }
            }
        }
    }
    DriveLayers {
        overrides: fallback.map(|l| l.overrides).unwrap_or_default(),
        faults,
    }
}

enum ReadBytes {
    Text(String),
    Unreachable,
    TooLarge(u64),
    InvalidUtf8,
}

fn read_entry_text(
    files: &Files,
    entry: &Entry,
    cached: Option<&CachedDriveSettings>,
    drive_name: &str,
) -> ReadBytes {
    let (Some(content_id), Some(size)) = (entry.content_id.as_deref(), entry.size) else {
        return ReadBytes::Unreachable;
    };
    if size > MAX_FILE_BYTES {
        return ReadBytes::TooLarge(size);
    }
    if content_id == EMPTY_CONTENT_ID {
        return ReadBytes::Text(String::new());
    }
    if let Some(c) = cached {
        if c.drive == drive_name && c.content_id.as_deref() == Some(content_id) {
            return ReadBytes::Text(c.text.clone());
        }
    }
    let bytes = match files.held_bytes(&entry.id, content_id, size) {
        Ok(Some(bytes)) => bytes,
        Ok(None) | Err(_) => match files.get(&Target::Entry(entry.id.clone()), &mut |_| {}) {
            Ok(fetched) => match std::fs::read(&fetched.file) {
                Ok(bytes) => bytes,
                Err(_) => return ReadBytes::Unreachable,
            },
            Err(_) => return ReadBytes::Unreachable,
        },
    };
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return ReadBytes::TooLarge(bytes.len() as u64);
    }
    match String::from_utf8(bytes) {
        Ok(text) => ReadBytes::Text(text),
        Err(_) => ReadBytes::InvalidUtf8,
    }
}

/// Evaluate `settings/keeper.toml` once over `hq` and update the cached copy
/// on disk accordingly. Blocking: reads replica and cache files, and may fetch
/// `settings/keeper.toml` through `open_files` when linked.
pub fn evaluate(
    hq: &Hq,
    class: DeviceClass,
    open_files: &dyn Fn(&Hq, &str) -> Result<Files, String>,
    open_files_here: &dyn Fn(&Hq, &str) -> Result<Files, String>,
) -> Evaluation {
    let Ok(data_dir) = hq.data_dir() else {
        return Evaluation::KeepCurrent { retry: false };
    };
    match snapshot(hq) {
        Snapshot::Pending => Evaluation::KeepCurrent { retry: true },
        Snapshot::SignedOut | Snapshot::NoPersonal => {
            clear_cached(&data_dir);
            Evaluation::Install {
                layers: None,
                retry: false,
            }
        }
        Snapshot::MultiplePersonal => {
            clear_cached(&data_dir);
            Evaluation::Install {
                layers: Some(multiple_personal_layers()),
                retry: false,
            }
        }
        Snapshot::Personal {
            server,
            account_id,
            actor_id,
            domain,
            linked,
            held,
        } => {
            let device = hq.device_facts(class);
            let (cached, cache_blocked) = match load_cached(&data_dir) {
                CacheRead::Loaded(c)
                    if c.server == server
                        && c.account_id == account_id
                        && c.actor_id == actor_id
                        && c.domain == domain =>
                {
                    (Some(c), false)
                }
                CacheRead::Loaded(_) => {
                    clear_cached(&data_dir);
                    (None, false)
                }
                CacheRead::Absent => (None, false),
                CacheRead::Unreadable(reason) | CacheRead::Corrupt(reason) => {
                    tracing::warn!(
                        %reason,
                        "cached drive settings cannot be read; leaving file untouched"
                    );
                    (None, true)
                }
            };
            let keep_cached = |retry: bool| Evaluation::Install {
                layers: parse_cached(cached.as_ref(), &device),
                retry,
            };

            if !held {
                return keep_cached(true);
            }
            let files = if linked {
                open_files(hq, &domain).or_else(|_| open_files_here(hq, &domain))
            } else {
                open_files_here(hq, &domain)
            };
            let Ok(files) = files else {
                return keep_cached(true);
            };
            let Ok(drives) = files.person_drives() else {
                return keep_cached(true);
            };
            if drives.is_empty() {
                return keep_cached(true);
            }

            let mut any_root_missing = false;
            let mut found: Option<(String, Entry)> = None;
            for drive in &drives {
                match files.entry(&drive.root_id) {
                    Ok(Some(root)) if root.lifecycle == Lifecycle::Live => {
                        match files.resolve_path(&drive.name, DRIVE_SETTINGS_PATH) {
                            Ok(entry) if entry.kind == Kind::File => {
                                if files
                                    .path_of(&entry)
                                    .is_ok_and(|(_, path)| path == DRIVE_SETTINGS_PATH)
                                {
                                    found = Some((drive.name.clone(), entry));
                                    break;
                                }
                            }
                            Ok(_) | Err(FilesError::NotFound(_)) => {}
                            Err(_) => {
                                any_root_missing = true;
                            }
                        }
                    }
                    Ok(_) | Err(_) => {
                        any_root_missing = true;
                    }
                }
            }

            let Some((drive_name, entry)) = found else {
                if any_root_missing {
                    return keep_cached(true);
                }
                // Every drive's manifest is synced here and none has
                // `settings/keeper.toml`: the file does not exist or was deleted.
                if !cache_blocked {
                    clear_cached(&data_dir);
                }
                return Evaluation::Install {
                    layers: None,
                    retry: false,
                };
            };

            let path = display_path(&domain);
            let text = match read_entry_text(&files, &entry, cached.as_ref(), &drive_name) {
                ReadBytes::Text(text) => text,
                ReadBytes::Unreachable => return keep_cached(true),
                ReadBytes::TooLarge(size) => {
                    let fault = LayerFault {
                        kind: LayerFaultKind::Malformed,
                        path,
                        tier: Some(LayerTier::DriveShared),
                        folder: Some(domain),
                        key: None,
                        line: None,
                        message: format!(
                            "this file is {size} bytes, larger than the {MAX_FILE_BYTES}-byte limit"
                        ),
                    };
                    return Evaluation::Install {
                        layers: Some(broken_with_fallback(cached.as_ref(), &device, vec![fault])),
                        retry: false,
                    };
                }
                ReadBytes::InvalidUtf8 => {
                    let fault = LayerFault {
                        kind: LayerFaultKind::Malformed,
                        path,
                        tier: Some(LayerTier::DriveShared),
                        folder: Some(domain),
                        key: None,
                        line: None,
                        message: "this file is not valid UTF-8 text".to_owned(),
                    };
                    return Evaluation::Install {
                        layers: Some(broken_with_fallback(cached.as_ref(), &device, vec![fault])),
                        retry: false,
                    };
                }
            };

            let parsed = parse_drive_settings(&path, &domain, &text, &device);
            if !parsed.parsed {
                return Evaluation::Install {
                    layers: Some(broken_with_fallback(
                        cached.as_ref(),
                        &device,
                        parsed.layers.faults,
                    )),
                    retry: false,
                };
            }

            let next_cache = CachedDriveSettings {
                server,
                account_id,
                actor_id,
                domain,
                drive: drive_name,
                content_id: entry.content_id.clone(),
                text,
            };
            if !cache_blocked && cached.as_ref() != Some(&next_cache) {
                if let Err(error) = save_cached(&data_dir, &next_cache) {
                    tracing::warn!(%error, "could not save last good copy of settings/keeper.toml");
                }
            }
            Evaluation::Install {
                layers: Some(parsed.layers),
                retry: false,
            }
        }
    }
}

/// Opener closure for reading a domain's files (with or without transfer).
pub type FilesOpener = Arc<dyn Fn(&Hq, &str) -> Result<Files, String> + Send + Sync>;

/// Follow `hq` for changes to the person's `settings/keeper.toml`, installing
/// the resolved [`DriveLayers`] into `keeper_core::config` whenever it changes
/// and calling `on_update` with the new snapshot; what that begins is part of this task,
/// and nothing of it goes on without it. Ends once `quit` settles: it begins nothing
/// after that, and what it has begun by then it waits for, a reading and a change of the
/// service alike. Both run on threads that nobody can stop, so dropping them would only
/// lose sight of them.
pub async fn follow<Done: std::future::Future<Output = ()> + Send>(
    hq: Arc<Hq>,
    class: DeviceClass,
    open_files: FilesOpener,
    open_files_here: FilesOpener,
    mut on_update: impl FnMut(&Option<DriveLayers>) -> Done + Send + 'static,
    quit: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let mut quit = std::pin::pin!(quit);
    let mut changes = hq.changes();
    let mut account_moved = hq.account_moved.subscribe();
    let mut installed: Option<Option<DriveLayers>> = None;
    let mut retry_wait = RETRY;
    loop {
        changes.borrow_and_update();
        account_moved.borrow_and_update();
        let reading = Arc::clone(&hq);
        let open = Arc::clone(&open_files);
        let open_here = Arc::clone(&open_files_here);
        let eval = tokio::task::spawn_blocking(move || {
            evaluate(&reading, class, open.as_ref(), open_here.as_ref())
        })
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "drive settings evaluation failed");
            Evaluation::KeepCurrent { retry: true }
        });

        let retry = match eval {
            Evaluation::KeepCurrent { retry } => retry,
            Evaluation::Install { layers, retry } => {
                if installed.as_ref() != Some(&layers) {
                    tokio::select! {
                        biased;
                        () = &mut quit => return,
                        () = std::future::ready(()) => {}
                    }
                    config::install_drive_layers(layers.clone());
                    on_update(&layers).await;
                    installed = Some(layers);
                }
                retry
            }
        };
        if !retry {
            retry_wait = RETRY;
        }

        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                retry_wait = RETRY;
            }
            changed = account_moved.changed() => {
                if changed.is_err() {
                    return;
                }
                retry_wait = RETRY;
            }
            () = tokio::time::sleep(retry_wait), if retry => {
                retry_wait = (retry_wait * 2).min(RETRY_MAX);
                continue;
            }
            () = &mut quit => return,
        }
        if installed.is_some() {
            tokio::select! {
                () = tokio::time::sleep(SETTLE) => {}
                () = &mut quit => return,
            }
        }
    }
}
