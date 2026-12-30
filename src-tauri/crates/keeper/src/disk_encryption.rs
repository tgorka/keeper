//! Unprivileged startup check of whether the disk holding keeper's data
//! directory is encrypted (Story 8.2, E08-REQ-02).
//!
//! Runs once at startup on a detached background thread on desktops — never
//! blocking `setup()`, never delaying the first window, and never running on
//! phones (iOS / Android).
//!
//! - **Linux:** reads `/proc/self/mountinfo` and `/sys/dev/block/<maj>:<min>/…`
//!   without root or external binaries, handling `btrfs` anonymous devices
//!   (`0:<minor>`), multi-device `btrfs`, LVM / RAID / thin-pool / partition
//!   stacks over LUKS / `dm-crypt`, and data directories mounted on another
//!   disk.
//! - **macOS:** queries `/bin/df -P`, `/usr/bin/fdesetup status` (boot volume),
//!   and `/usr/sbin/diskutil info` (non-boot volumes), all unprivileged and
//!   time-bounded.
//! - **Windows:** queries the unprivileged Windows Shell property
//!   `System.Volume.BitLockerProtection` for the volume root containing the
//!   data directory (never `manage-bde`, which requires Administrator), time-
//!   bounded and windowless.
//! - **iOS / Android:** skipped entirely; the shared IPC commands stay
//!   registered and answer `None`.
//!
//! When the disk is confirmed not encrypted, keeper surfaces a plain-words
//! notice once — and again only if the disk later changes from encrypted back
//! to not encrypted. When keeper cannot tell (`Unknown`), it stays silent and
//! says neither "encrypted" nor "not encrypted".

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use keeper_core::vm::IpcError;
use serde::{Deserialize, Serialize};
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tokio::sync::watch;
use ts_rs::TS;

/// State file under `<data_dir>` recording whether the unencrypted-disk notice
/// was already shown for the current unencrypted episode.
#[cfg(any(desktop, test))]
const STATE_FILE: &str = "disk-encryption.json";
/// Staged temporary file renamed atomically into [`STATE_FILE`].
#[cfg(any(desktop, test))]
const STATE_TMP_FILE: &str = "disk-encryption.json.tmp";

/// What the system answered about encryption below keeper's data directory.
#[cfg(any(desktop, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiskEncryptionStatus {
    /// Every backing block device below the data directory is encrypted.
    Encrypted,
    /// At least one backing block device below the data directory is not encrypted.
    NotEncrypted,
    /// Could not determine reliably (virtual/network/ZFS/unreadable mount or
    /// probe failure). Keeper must say neither "encrypted" nor "not encrypted".
    Unknown,
}

/// One-shot notice shown when keeper's data directory lies on an unencrypted disk (E08-REQ-02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiskEncryptionNoticeVm {
    pub id: String,
    pub title: String,
    pub detail: String,
}

/// The current run's disk-encryption notice, if one is due.
static NOTICE: LazyLock<watch::Sender<Option<DiskEncryptionNoticeVm>>> =
    LazyLock::new(|| watch::Sender::new(None));

/// Active webview subscriptions, aborted on unsubscribe.
static SUBSCRIPTIONS: LazyLock<Mutex<HashMap<String, JoinHandle<()>>>> =
    LazyLock::new(Mutex::default);

/// Stream the startup disk-encryption notice: the current value immediately —
/// so a check that finished before the webview attached is not lost — followed
/// by any update when the background probe settles.
#[tauri::command]
pub fn disk_encryption_subscribe(
    channel: Channel<Option<DiskEncryptionNoticeVm>>,
) -> Result<String, IpcError> {
    let mut state = NOTICE.subscribe();
    let current = state.borrow_and_update().clone();
    if let Err(error) = channel.send(current) {
        tracing::warn!(%error, "disk encryption: subscription could not start");
    }
    let task = tauri::async_runtime::spawn(async move {
        while state.changed().await.is_ok() {
            let current = state.borrow_and_update().clone();
            if channel.send(current).is_err() {
                return;
            }
        }
    });
    let id = ulid::Ulid::new().to_string();
    SUBSCRIPTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id.clone(), task);
    Ok(id)
}

/// End a [`disk_encryption_subscribe`] stream. An unknown id is a no-op.
#[tauri::command]
pub fn disk_encryption_unsubscribe(subscription_id: String) {
    if let Some(task) = SUBSCRIPTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&subscription_id)
    {
        task.abort();
    }
}

/// Spawn the one-shot startup disk-encryption probe off the setup path.
/// Returns immediately so the first window is never delayed.
#[cfg(desktop)]
pub(crate) fn start(app: &tauri::AppHandle) {
    use tauri::Manager as _;

    let platform = std::sync::Arc::clone(&app.state::<crate::ipc::AppState>().platform);
    let os = current_os_family();
    spawn_probe_into(&NOTICE, move || {
        let data_dir = match platform.data_dir() {
            Ok(dir) => dir,
            Err(error) => {
                tracing::debug!(
                    %error,
                    "disk encryption: data directory unavailable; skipping check"
                );
                return None;
            }
        };
        let status = probe_current_os(&data_dir);
        let notice = reconcile_in_dir(&data_dir, status, os);
        if let Some(ref vm) = notice {
            tracing::warn!(
                notice_id = %vm.id,
                "disk encryption: data directory lies on an unencrypted disk"
            );
        } else if status == DiskEncryptionStatus::Unknown {
            tracing::info!(
                "disk encryption: could not determine disk encryption state; staying silent"
            );
        }
        notice
    });
}

/// Spawn `run` on a detached background thread and publish its outcome to
/// `target`. Returns immediately without waiting for `run` to finish.
#[cfg(any(desktop, test))]
fn spawn_probe_into<F>(target: &'static watch::Sender<Option<DiskEncryptionNoticeVm>>, run: F)
where
    F: FnOnce() -> Option<DiskEncryptionNoticeVm> + Send + 'static,
{
    let spawned = std::thread::Builder::new()
        .name("disk-encryption-probe".to_owned())
        .spawn(move || {
            let notice = run();
            let _ = target.send(notice);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "disk encryption: could not start background probe thread");
    }
}

/// Desktop OS family used to tailor plain-words remediation guidance.
#[cfg(any(desktop, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OsFamily {
    Linux,
    MacOs,
    Windows,
    Other,
}

#[cfg(desktop)]
fn current_os_family() -> OsFamily {
    if cfg!(target_os = "linux") {
        OsFamily::Linux
    } else if cfg!(target_os = "macos") {
        OsFamily::MacOs
    } else if cfg!(target_os = "windows") {
        OsFamily::Windows
    } else {
        OsFamily::Other
    }
}

#[cfg(any(desktop, test))]
const NOTICE_TITLE: &str = "The disk holding keeper's data is not encrypted";

#[cfg(any(desktop, test))]
fn notice_detail_for(os: OsFamily) -> &'static str {
    match os {
        OsFamily::Linux => {
            "keeper keeps your messages, notes and local files in its data directory. \
             Turn on disk encryption (such as LUKS) for the disk that holds it, or move \
             keeper's data directory onto an encrypted volume."
        }
        OsFamily::MacOs => {
            "keeper keeps your messages, notes and local files in its data directory. \
             Turn on FileVault in System Settings › Privacy & Security, or move keeper's \
             data directory onto an encrypted volume."
        }
        OsFamily::Windows => {
            "keeper keeps your messages, notes and local files in its data directory. \
             Turn on BitLocker or Device Encryption in Windows Settings, or move keeper's \
             data directory onto an encrypted volume."
        }
        OsFamily::Other => {
            "keeper keeps your messages, notes and local files in its data directory. \
             Turn on disk encryption for the volume that holds it, or move keeper's data \
             directory onto an encrypted volume."
        }
    }
}

#[cfg(any(desktop, test))]
fn build_notice(generation: u64, os: OsFamily) -> DiskEncryptionNoticeVm {
    DiskEncryptionNoticeVm {
        id: format!("disk-encryption:{generation}"),
        title: NOTICE_TITLE.to_owned(),
        detail: notice_detail_for(os).to_owned(),
    }
}

/// Persisted status of the last definitive check.
#[cfg(any(desktop, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RecordedStatus {
    Encrypted,
    NotEncrypted,
}

/// Persisted state under `<data_dir>/disk-encryption.json`.
#[cfg(any(desktop, test))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskEncryptionState {
    last_status: Option<RecordedStatus>,
    generation: u64,
    notified_generation: u64,
}

/// Pure state transition for one startup check:
/// - `NotEncrypted` on a fresh install or after `Encrypted` -> increment
///   `generation`, mark `notified_generation = generation`, return `Some(notice)`.
/// - `NotEncrypted` when already notified for the current unencrypted episode ->
///   leave state unchanged, return `None`.
/// - `Encrypted` -> record `last_status = Some(Encrypted)`, return `None`.
/// - `Unknown` -> leave state completely unchanged (so a transient unknown
///   never triggers a spurious repeat on the next start), return `None`.
#[cfg(any(desktop, test))]
fn transition(
    mut state: DiskEncryptionState,
    status: DiskEncryptionStatus,
    os: OsFamily,
) -> (DiskEncryptionState, bool, Option<DiskEncryptionNoticeVm>) {
    match status {
        DiskEncryptionStatus::Unknown => (state, false, None),
        DiskEncryptionStatus::Encrypted => {
            let changed = state.last_status != Some(RecordedStatus::Encrypted);
            state.last_status = Some(RecordedStatus::Encrypted);
            (state, changed, None)
        }
        DiskEncryptionStatus::NotEncrypted => {
            let already_unencrypted = state.last_status == Some(RecordedStatus::NotEncrypted);
            if already_unencrypted
                && state.generation > 0
                && state.notified_generation >= state.generation
            {
                return (state, false, None);
            }
            let next_generation = if !already_unencrypted || state.generation == 0 {
                state.generation.saturating_add(1).max(1)
            } else {
                state.generation
            };
            state.last_status = Some(RecordedStatus::NotEncrypted);
            state.generation = next_generation;
            state.notified_generation = next_generation;
            let notice = build_notice(next_generation, os);
            (state, true, Some(notice))
        }
    }
}

#[cfg(any(desktop, test))]
fn load_state(data_dir: &std::path::Path) -> DiskEncryptionState {
    let path = data_dir.join(STATE_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DiskEncryptionState::default();
        }
        Err(error) => {
            tracing::warn!(%error, "disk encryption: could not read state file");
            return DiskEncryptionState::default();
        }
    };
    match serde_json::from_str::<DiskEncryptionState>(&raw) {
        Ok(state) => state,
        Err(error) => {
            tracing::warn!(%error, "disk encryption: ignoring unreadable state file");
            DiskEncryptionState::default()
        }
    }
}

#[cfg(any(desktop, test))]
fn save_state(data_dir: &std::path::Path, state: &DiskEncryptionState) -> std::io::Result<()> {
    use std::io::Write as _;

    std::fs::create_dir_all(data_dir)?;
    let tmp_path = data_dir.join(STATE_TMP_FILE);
    let final_path = data_dir.join(STATE_FILE);
    match std::fs::symlink_metadata(&tmp_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to write disk encryption state through a symbolic link",
            ));
        }
        Ok(_) => {
            // Remove any stale staged file so `create_new(true)` creates a
            // fresh 0o600 file rather than inheriting older permissions.
            std::fs::remove_file(&tmp_path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let bytes = serde_json::to_vec(state)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
    }
    let mut file = opts.open(&tmp_path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp_path, &final_path)?;
    Ok(())
}

/// Reconcile a probe outcome against `<data_dir>/disk-encryption.json`,
/// persisting state transitions atomically and returning a notice only when
/// one is due.
#[cfg(any(desktop, test))]
pub(crate) fn reconcile_in_dir(
    data_dir: &std::path::Path,
    status: DiskEncryptionStatus,
    os: OsFamily,
) -> Option<DiskEncryptionNoticeVm> {
    let before = load_state(data_dir);
    let (after, dirty, notice) = transition(before, status, os);
    if dirty {
        if let Err(error) = save_state(data_dir, &after) {
            tracing::warn!(%error, "disk encryption: could not persist state file");
        }
    }
    notice
}

/// Run the real unprivileged OS probe for `data_dir`.
#[cfg(desktop)]
fn probe_current_os(data_dir: &std::path::Path) -> DiskEncryptionStatus {
    #[cfg(target_os = "linux")]
    {
        linux::probe_with(&linux::SysfsReader::system(), data_dir)
    }
    #[cfg(target_os = "macos")]
    {
        macos::probe_system(data_dir)
    }
    #[cfg(target_os = "windows")]
    {
        windows::probe_system(data_dir)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = data_dir;
        DiskEncryptionStatus::Unknown
    }
}

/// Canonicalize `path`, or its nearest existing ancestor if `path` has not been
/// created yet. Follows dangling symlinks before popping so a pre-created link
/// pointing onto another disk resolves to that target's mount rather than the
/// link's parent directory.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
fn canonicalize_existing(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    const MAX_SYMLINK_HOPS: usize = 16;

    let mut current = path.to_path_buf();
    let mut symlink_hops = 0;
    loop {
        match std::fs::canonicalize(&current) {
            Ok(resolved) => return Ok(resolved),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::symlink_metadata(&current)
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    if symlink_hops >= MAX_SYMLINK_HOPS {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "too many symbolic links while resolving data directory",
                        ));
                    }
                    symlink_hops += 1;
                    let target = std::fs::read_link(&current)?;
                    current = if target.is_absolute() {
                        target
                    } else if let Some(parent) = current.parent() {
                        parent.join(target)
                    } else {
                        target
                    };
                    continue;
                }
                if !current.pop() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

/// Run an external OS probe command with a strict wall-clock timeout and bounded
/// stdout capture so a wedged mount or service never stalls the probe thread.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn run_command_with_timeout(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Option<String> {
    use std::io::Read as _;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const MAX_OUTPUT_BYTES: u64 = 64 * 1024;

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(MAX_OUTPUT_BYTES).read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let _ = reader.join();
                    return None;
                }
                let bytes = reader.join().ok()?;
                return String::from_utf8(bytes).ok();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Linux: unprivileged `/proc/self/mountinfo` + `/sys/dev/block` probe
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "linux", test))]
mod linux {
    use std::collections::{HashMap, HashSet};
    #[cfg(any(target_os = "linux", all(test, unix)))]
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use super::DiskEncryptionStatus;

    /// Maximum depth when walking `/sys/dev/block/<maj>:<min>/slaves/`.
    const MAX_SLAVE_DEPTH: usize = 32;
    /// Maximum hops when following loopback `loop/backing_file`.
    const MAX_LOOP_HOPS: usize = 4;

    /// Result of reading an optional sysfs attribute or directory.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum SysRead<T> {
        Found(T),
        NotFound,
        Unreadable,
    }

    /// Snapshot of the sysfs entries inspected for one block device.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct BlockDeviceInfo {
        pub(crate) name: Option<String>,
        pub(crate) dm_uuid: SysRead<String>,
        pub(crate) has_dm_dir: bool,
        pub(crate) slaves: SysRead<Vec<(u32, u32)>>,
        pub(crate) partition_parent: SysRead<(u32, u32)>,
        pub(crate) loop_backing_file: SysRead<String>,
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    impl BlockDeviceInfo {
        fn unreadable() -> Self {
            Self {
                name: None,
                dm_uuid: SysRead::Unreadable,
                has_dm_dir: false,
                slaves: SysRead::Unreadable,
                partition_parent: SysRead::Unreadable,
                loop_backing_file: SysRead::Unreadable,
            }
        }
    }

    /// Injectable system view for Linux mountinfo + sysfs inspection.
    pub(crate) trait LinuxSys {
        fn read_mountinfo(&self) -> io::Result<String>;
        fn canonicalize_existing(&self, path: &Path) -> io::Result<PathBuf>;
        fn block_dev_of_path(&self, path: &Path) -> io::Result<Option<(u32, u32)>>;
        fn block_device_info(&self, dev: (u32, u32)) -> Option<BlockDeviceInfo>;
        fn btrfs_sibling_devices(&self, dev: (u32, u32)) -> SysRead<Vec<(u32, u32)>>;
    }

    /// Real Linux sysfs/procfs reader, also constructible over a temp tree in tests.
    #[cfg(any(target_os = "linux", all(test, unix)))]
    pub(crate) struct SysfsReader {
        proc_mountinfo: PathBuf,
        sys_root: PathBuf,
        dev_nodes: HashMap<PathBuf, (u32, u32)>,
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    impl SysfsReader {
        #[cfg(target_os = "linux")]
        pub(crate) fn system() -> Self {
            Self {
                proc_mountinfo: PathBuf::from("/proc/self/mountinfo"),
                sys_root: PathBuf::from("/sys"),
                dev_nodes: HashMap::new(),
            }
        }

        #[cfg(all(test, unix))]
        pub(crate) fn with_roots(
            proc_mountinfo: PathBuf,
            sys_root: PathBuf,
            dev_nodes: HashMap<PathBuf, (u32, u32)>,
        ) -> Self {
            Self {
                proc_mountinfo,
                sys_root,
                dev_nodes,
            }
        }
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    impl LinuxSys for SysfsReader {
        fn read_mountinfo(&self) -> io::Result<String> {
            fs::read_to_string(&self.proc_mountinfo)
        }

        fn canonicalize_existing(&self, path: &Path) -> io::Result<PathBuf> {
            super::canonicalize_existing(path)
        }

        fn block_dev_of_path(&self, path: &Path) -> io::Result<Option<(u32, u32)>> {
            if let Some(&dev) = self.dev_nodes.get(path) {
                return Ok(Some(dev));
            }
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};

                let meta = fs::metadata(path)?;
                if !meta.file_type().is_block_device() {
                    return Ok(None);
                }
                let rdev = meta.rdev();
                Ok(Some((linux_dev_major(rdev), linux_dev_minor(rdev))))
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = path;
                Ok(None)
            }
        }

        fn block_device_info(&self, dev: (u32, u32)) -> Option<BlockDeviceInfo> {
            let link = self
                .sys_root
                .join("dev")
                .join("block")
                .join(format!("{}:{}", dev.0, dev.1));
            let canonical = fs::canonicalize(&link).ok()?;
            let name = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned);
            let dm_dir = canonical.join("dm");
            let has_dm_dir = match fs::metadata(&dm_dir) {
                Ok(meta) => meta.is_dir(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(_) => return Some(BlockDeviceInfo::unreadable()),
            };
            let dm_uuid = read_sys_trimmed(&dm_dir.join("uuid"));
            let slaves = read_sys_slaves(&canonical.join("slaves"));
            let partition_parent = read_sys_partition_parent(&canonical);
            let loop_backing_file = read_sys_trimmed(&canonical.join("loop").join("backing_file"));
            Some(BlockDeviceInfo {
                name,
                dm_uuid,
                has_dm_dir,
                slaves,
                partition_parent,
                loop_backing_file,
            })
        }

        fn btrfs_sibling_devices(&self, dev: (u32, u32)) -> SysRead<Vec<(u32, u32)>> {
            let btrfs_root = self.sys_root.join("fs").join("btrfs");
            let entries = match fs::read_dir(&btrfs_root) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return SysRead::NotFound,
                Err(_) => return SysRead::Unreadable,
            };
            let mut saw_unreadable = false;
            let mut saw_any_uuid_devices = false;
            for entry in entries {
                let Ok(entry) = entry else {
                    saw_unreadable = true;
                    continue;
                };
                let devices_dir = entry.path().join("devices");
                let dev_entries = match fs::read_dir(&devices_dir) {
                    Ok(entries) => entries,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        saw_unreadable = true;
                        continue;
                    }
                };
                saw_any_uuid_devices = true;
                let mut found = Vec::new();
                let mut incomplete = false;
                for dev_entry in dev_entries {
                    let Ok(dev_entry) = dev_entry else {
                        incomplete = true;
                        continue;
                    };
                    match read_sys_trimmed(&dev_entry.path().join("dev")) {
                        SysRead::Found(text) => match parse_major_minor(&text) {
                            Some(parsed) => found.push(parsed),
                            None => incomplete = true,
                        },
                        SysRead::NotFound | SysRead::Unreadable => incomplete = true,
                    }
                }
                if found.contains(&dev) {
                    return if incomplete {
                        SysRead::Unreadable
                    } else {
                        SysRead::Found(found)
                    };
                }
                if incomplete {
                    saw_unreadable = true;
                }
            }
            if saw_unreadable || saw_any_uuid_devices {
                SysRead::Unreadable
            } else {
                SysRead::NotFound
            }
        }
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    fn read_sys_trimmed(path: &Path) -> SysRead<String> {
        match fs::read_to_string(path) {
            Ok(text) => SysRead::Found(text.trim().to_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => SysRead::NotFound,
            Err(_) => SysRead::Unreadable,
        }
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    fn read_sys_slaves(slaves_dir: &Path) -> SysRead<Vec<(u32, u32)>> {
        let entries = match fs::read_dir(slaves_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return SysRead::NotFound,
            Err(_) => return SysRead::Unreadable,
        };
        let mut out = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                return SysRead::Unreadable;
            };
            match read_sys_trimmed(&entry.path().join("dev")) {
                SysRead::Found(text) => match parse_major_minor(&text) {
                    Some(dev) => out.push(dev),
                    None => return SysRead::Unreadable,
                },
                SysRead::NotFound | SysRead::Unreadable => return SysRead::Unreadable,
            }
        }
        SysRead::Found(out)
    }

    #[cfg(any(target_os = "linux", all(test, unix)))]
    fn read_sys_partition_parent(canonical: &Path) -> SysRead<(u32, u32)> {
        match fs::symlink_metadata(canonical.join("partition")) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return SysRead::NotFound,
            Err(_) => return SysRead::Unreadable,
        }
        let Some(parent) = canonical.parent() else {
            return SysRead::Unreadable;
        };
        match read_sys_trimmed(&parent.join("dev")) {
            SysRead::Found(text) => match parse_major_minor(&text) {
                Some(dev) => SysRead::Found(dev),
                None => SysRead::Unreadable,
            },
            SysRead::NotFound | SysRead::Unreadable => SysRead::Unreadable,
        }
    }

    /// Extract the Linux major device number from `st_rdev` (glibc `sys/sysmacros.h`).
    pub(crate) fn linux_dev_major(dev: u64) -> u32 {
        let low = ((dev >> 8) & 0xfff) as u32;
        let high = ((dev >> 32) as u32) & !0xfff;
        low | high
    }

    /// Extract the Linux minor device number from `st_rdev` (glibc `sys/sysmacros.h`).
    pub(crate) fn linux_dev_minor(dev: u64) -> u32 {
        let low = (dev & 0xff) as u32;
        let high = ((dev >> 12) as u32) & !0xff;
        low | high
    }

    /// Parse `"<major>:<minor>"`.
    pub(crate) fn parse_major_minor(raw: &str) -> Option<(u32, u32)> {
        let (maj, min) = raw.trim().split_once(':')?;
        Some((maj.parse().ok()?, min.parse().ok()?))
    }

    /// Decode octal escapes (`\040`, `\011`, `\012`, `\134`, …) produced by the
    /// Linux kernel in `/proc/self/mountinfo`.
    pub(crate) fn unescape_mountinfo_field(raw: &str) -> String {
        let bytes = raw.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 3 < bytes.len() {
                let (b1, b2, b3) = (bytes[i + 1], bytes[i + 2], bytes[i + 3]);
                if (b'0'..=b'7').contains(&b1)
                    && (b'0'..=b'7').contains(&b2)
                    && (b'0'..=b'7').contains(&b3)
                {
                    let val =
                        u16::from(b1 - b'0') * 64 + u16::from(b2 - b'0') * 8 + u16::from(b3 - b'0');
                    if let Ok(byte) = u8::try_from(val) {
                        out.push(byte);
                        i += 4;
                        continue;
                    }
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct MountEntry {
        pub(crate) major: u32,
        pub(crate) minor: u32,
        pub(crate) mount_point: String,
        pub(crate) fstype: String,
        pub(crate) mount_source: String,
    }

    /// Parse one line of `/proc/self/mountinfo`.
    pub(crate) fn parse_mountinfo_line(line: &str) -> Option<MountEntry> {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.len() < 9 {
            return None;
        }
        let (major, minor) = parse_major_minor(fields[2])?;
        let mount_point = unescape_mountinfo_field(fields[4]);
        let sep_rel = fields[6..].iter().position(|&field| field == "-")?;
        let sep = 6 + sep_rel;
        let fstype = unescape_mountinfo_field(fields.get(sep + 1)?);
        let mount_source = unescape_mountinfo_field(fields.get(sep + 2)?);
        Some(MountEntry {
            major,
            minor,
            mount_point,
            fstype,
            mount_source,
        })
    }

    pub(crate) fn parse_mountinfo(contents: &str) -> Vec<MountEntry> {
        contents.lines().filter_map(parse_mountinfo_line).collect()
    }

    fn normalize_mount_point(mp: &str) -> &str {
        if mp == "/" {
            "/"
        } else {
            mp.trim_end_matches('/')
        }
    }

    fn mount_matches_path(mount_point: &str, path: &str) -> bool {
        let mp = normalize_mount_point(mount_point);
        if mp.is_empty() {
            return false;
        }
        if mp == "/" {
            return path.starts_with('/');
        }
        path == mp
            || path
                .strip_prefix(mp)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    /// Select the longest matching mount point for `path`, breaking ties in
    /// favor of the later entry (which over-mounts an earlier one).
    pub(crate) fn match_mount<'a>(path: &str, entries: &'a [MountEntry]) -> Option<&'a MountEntry> {
        let mut best: Option<(usize, &MountEntry)> = None;
        for entry in entries {
            let mp = normalize_mount_point(&entry.mount_point);
            if !mount_matches_path(mp, path) {
                continue;
            }
            let len = mp.len();
            if best.is_none_or(|(best_len, _)| len >= best_len) {
                best = Some((len, entry));
            }
        }
        best.map(|(_, entry)| entry)
    }

    /// Filesystems whose encryption state cannot be determined from block
    /// `dm-crypt` layers alone (virtual, network, overlay, native-encrypted, or
    /// non-block FUSE filesystems).
    fn is_indeterminate_fstype(fstype: &str) -> bool {
        fstype.starts_with("fuse.")
            || matches!(
                fstype,
                "tmpfs"
                    | "ramfs"
                    | "overlay"
                    | "zfs"
                    | "ecryptfs"
                    | "nfs"
                    | "nfs4"
                    | "cifs"
                    | "smb3"
                    | "9p"
                    | "virtiofs"
                    | "vboxsf"
                    | "autofs"
                    | "squashfs"
                    | "erofs"
                    | "fuse"
                    | "proc"
                    | "sysfs"
                    | "devtmpfs"
                    | "cgroup"
                    | "cgroup2"
                    | "debugfs"
                    | "tracefs"
                    | "securityfs"
                    | "pstore"
                    | "efivarfs"
                    | "hugetlbfs"
                    | "mqueue"
                    | "bpf"
                    | "binfmt_misc"
                    | "configfs"
                    | "fusectl"
                    | "nsfs"
                    | "pipefs"
                    | "sockfs"
                    | "drvfs"
                    | "wslfs"
            )
    }

    fn resolve_mount_source_path(source: &str) -> Option<PathBuf> {
        if source.starts_with('/') {
            return Some(PathBuf::from(source));
        }
        let (dir, token) = if let Some(val) = source.strip_prefix("UUID=") {
            ("/dev/disk/by-uuid", val)
        } else if let Some(val) = source.strip_prefix("PARTUUID=") {
            ("/dev/disk/by-partuuid", val)
        } else {
            ("/dev/disk/by-label", source.strip_prefix("LABEL=")?)
        };
        if token.is_empty() || token == "." || token == ".." || token.contains('/') {
            return None;
        }
        Some(Path::new(dir).join(token))
    }

    /// Combine encryption verdicts across multiple backing devices (e.g. multi-PV
    /// LVM, RAID, or multi-device btrfs): every branch must be encrypted for the
    /// aggregate to be `Encrypted`, and any unencrypted leaf yields `NotEncrypted`.
    fn combine_branches(results: &[DiskEncryptionStatus]) -> DiskEncryptionStatus {
        if results.is_empty() {
            return DiskEncryptionStatus::Unknown;
        }
        if results.contains(&DiskEncryptionStatus::NotEncrypted) {
            return DiskEncryptionStatus::NotEncrypted;
        }
        if results
            .iter()
            .all(|&status| status == DiskEncryptionStatus::Encrypted)
        {
            return DiskEncryptionStatus::Encrypted;
        }
        DiskEncryptionStatus::Unknown
    }

    fn is_dm_crypt_uuid(uuid: &str) -> bool {
        uuid.starts_with("CRYPT-")
    }

    fn is_memory_block_device(dev: (u32, u32), name: Option<&str>) -> bool {
        dev.0 == 1 || name.is_some_and(|n| n.starts_with("zram") || n.starts_with("ram"))
    }

    struct WalkCtx<'a, S: LinuxSys> {
        sys: &'a S,
        mounts: &'a [MountEntry],
        visiting: HashSet<(u32, u32)>,
        memo: HashMap<(u32, u32), DiskEncryptionStatus>,
        loop_paths: HashSet<PathBuf>,
    }

    impl<'a, S: LinuxSys> WalkCtx<'a, S> {
        fn probe_path(&mut self, path: &Path, loop_hops: usize) -> DiskEncryptionStatus {
            let Ok(canonical) = self.sys.canonicalize_existing(path) else {
                return DiskEncryptionStatus::Unknown;
            };
            let Some(path_str) = canonical.to_str() else {
                return DiskEncryptionStatus::Unknown;
            };
            let Some(mount) = match_mount(path_str, self.mounts) else {
                return DiskEncryptionStatus::Unknown;
            };
            if is_indeterminate_fstype(&mount.fstype) {
                return DiskEncryptionStatus::Unknown;
            }
            let primary_dev = if mount.major != 0 {
                (mount.major, mount.minor)
            } else {
                let Some(source_path) = resolve_mount_source_path(&mount.mount_source) else {
                    return DiskEncryptionStatus::Unknown;
                };
                match self.sys.block_dev_of_path(&source_path) {
                    Ok(Some(dev)) if dev.0 != 0 => dev,
                    _ => return DiskEncryptionStatus::Unknown,
                }
            };

            let devices = if mount.fstype == "btrfs" {
                match self.sys.btrfs_sibling_devices(primary_dev) {
                    SysRead::Found(devs) if !devs.is_empty() => devs,
                    SysRead::Unreadable => return DiskEncryptionStatus::Unknown,
                    SysRead::Found(_) | SysRead::NotFound => vec![primary_dev],
                }
            } else {
                vec![primary_dev]
            };

            let statuses: Vec<DiskEncryptionStatus> = devices
                .into_iter()
                .map(|dev| self.walk_device(dev, 0, loop_hops))
                .collect();
            combine_branches(&statuses)
        }

        fn walk_device(
            &mut self,
            dev: (u32, u32),
            depth: usize,
            loop_hops: usize,
        ) -> DiskEncryptionStatus {
            if let Some(&cached) = self.memo.get(&dev) {
                return cached;
            }
            if depth >= MAX_SLAVE_DEPTH || !self.visiting.insert(dev) {
                return DiskEncryptionStatus::Unknown;
            }

            let status = self.evaluate_device(dev, depth, loop_hops);
            self.visiting.remove(&dev);
            self.memo.insert(dev, status);
            status
        }

        fn evaluate_device(
            &mut self,
            dev: (u32, u32),
            depth: usize,
            loop_hops: usize,
        ) -> DiskEncryptionStatus {
            let Some(info) = self.sys.block_device_info(dev) else {
                return DiskEncryptionStatus::Unknown;
            };

            match &info.dm_uuid {
                SysRead::Found(uuid) if is_dm_crypt_uuid(uuid) => {
                    return DiskEncryptionStatus::Encrypted;
                }
                SysRead::Unreadable => return DiskEncryptionStatus::Unknown,
                SysRead::Found(_) | SysRead::NotFound => {}
            }

            match &info.slaves {
                SysRead::Unreadable => return DiskEncryptionStatus::Unknown,
                SysRead::Found(slaves) if !slaves.is_empty() => {
                    let results: Vec<DiskEncryptionStatus> = slaves
                        .iter()
                        .map(|&slave| self.walk_device(slave, depth + 1, loop_hops))
                        .collect();
                    return combine_branches(&results);
                }
                SysRead::Found(_) | SysRead::NotFound => {}
            }

            match info.partition_parent {
                SysRead::Found(parent) if parent != dev => {
                    return self.walk_device(parent, depth + 1, loop_hops);
                }
                SysRead::Unreadable => return DiskEncryptionStatus::Unknown,
                SysRead::Found(_) | SysRead::NotFound => {}
            }

            match &info.loop_backing_file {
                SysRead::Found(backing) => {
                    if loop_hops >= MAX_LOOP_HOPS
                        || backing.is_empty()
                        || !backing.starts_with('/')
                        || backing.ends_with(" (deleted)")
                    {
                        return DiskEncryptionStatus::Unknown;
                    }
                    let backing_path = PathBuf::from(backing);
                    if !self.loop_paths.insert(backing_path.clone()) {
                        return DiskEncryptionStatus::Unknown;
                    }
                    let result = self.probe_path(&backing_path, loop_hops + 1);
                    self.loop_paths.remove(&backing_path);
                    return result;
                }
                SysRead::Unreadable => return DiskEncryptionStatus::Unknown,
                SysRead::NotFound => {}
            }

            if info.has_dm_dir || is_memory_block_device(dev, info.name.as_deref()) {
                return DiskEncryptionStatus::Unknown;
            }

            DiskEncryptionStatus::NotEncrypted
        }
    }

    /// Evaluate disk encryption below `data_dir` using `sys`.
    pub(crate) fn probe_with<S: LinuxSys>(sys: &S, data_dir: &Path) -> DiskEncryptionStatus {
        let Ok(raw_mountinfo) = sys.read_mountinfo() else {
            return DiskEncryptionStatus::Unknown;
        };
        let mounts = parse_mountinfo(&raw_mountinfo);
        if mounts.is_empty() {
            return DiskEncryptionStatus::Unknown;
        }
        let mut ctx = WalkCtx {
            sys,
            mounts: &mounts,
            visiting: HashSet::new(),
            memo: HashMap::new(),
            loop_paths: HashSet::new(),
        };
        ctx.probe_path(data_dir, 0)
    }
}

// ---------------------------------------------------------------------------
// macOS: unprivileged `df` + `fdesetup status` / `diskutil` probe + parsers
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "macos", test))]
mod macos {
    use super::DiskEncryptionStatus;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct DfMount {
        pub(crate) filesystem: String,
        pub(crate) mount_point: String,
    }

    /// Parse POSIX `df -P <path>` output into `(filesystem, mount_point)`.
    pub(crate) fn parse_df_posix(output: &str) -> Option<DfMount> {
        let data_line = output
            .lines()
            .skip(1)
            .find(|line| !line.trim().is_empty())?;
        // POSIX `df -P`: Filesystem 512-blocks Used Available Capacity Mounted-on
        // The mount point may contain spaces (e.g. `/Volumes/My Disk`), so split
        // off the first 5 whitespace-delimited columns and keep the remainder.
        let mut rest = data_line.trim_start();
        let mut cols = Vec::with_capacity(5);
        for _ in 0..5 {
            let end = rest.find(char::is_whitespace)?;
            cols.push(&rest[..end]);
            rest = rest[end..].trim_start();
        }
        if rest.is_empty() {
            return None;
        }
        Some(DfMount {
            filesystem: cols[0].to_owned(),
            mount_point: rest.trim_end().to_owned(),
        })
    }

    /// Whether a macOS mount point belongs to the boot volume (covered by `fdesetup status`).
    pub(crate) fn is_boot_mount(mount_point: &str) -> bool {
        mount_point == "/"
            || mount_point == "/System/Volumes/Data"
            || mount_point.starts_with("/System/Volumes/")
    }

    /// Parse `/usr/bin/fdesetup status` output (unprivileged on macOS).
    pub(crate) fn parse_fdesetup_status(output: &str) -> DiskEncryptionStatus {
        let trimmed = output.trim();
        if trimmed.contains("Decryption in progress") || trimmed.contains("Encryption in progress")
        {
            return DiskEncryptionStatus::Unknown;
        }
        if trimmed
            .lines()
            .any(|line| line.trim().starts_with("FileVault is On."))
        {
            return DiskEncryptionStatus::Encrypted;
        }
        if trimmed
            .lines()
            .any(|line| line.trim().starts_with("FileVault is Off."))
        {
            return DiskEncryptionStatus::NotEncrypted;
        }
        DiskEncryptionStatus::Unknown
    }

    /// Parse `/usr/sbin/diskutil info <target>` output for a non-boot volume's
    /// encryption flag.
    pub(crate) fn parse_diskutil_encryption(output: &str) -> DiskEncryptionStatus {
        for line in output.lines() {
            let Some((raw_key, raw_val)) = line.split_once(':') else {
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            if key != "filevault" && key != "encrypted" {
                continue;
            }
            let val = raw_val.trim().to_ascii_lowercase();
            if val.contains("converting")
                || val.contains("encrypting")
                || val.contains("decrypting")
            {
                return DiskEncryptionStatus::Unknown;
            }
            if val == "yes" || val.starts_with("yes ") || val.starts_with("yes(") {
                return DiskEncryptionStatus::Encrypted;
            }
            if val == "no" || val.starts_with("no ") || val.starts_with("no(") {
                return DiskEncryptionStatus::NotEncrypted;
            }
            return DiskEncryptionStatus::Unknown;
        }
        DiskEncryptionStatus::Unknown
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn probe_system(data_dir: &std::path::Path) -> DiskEncryptionStatus {
        use std::process::Command;
        use std::time::Duration;

        use super::{canonicalize_existing, run_command_with_timeout};

        const TIMEOUT: Duration = Duration::from_secs(5);

        let Ok(canonical) = canonicalize_existing(data_dir) else {
            return DiskEncryptionStatus::Unknown;
        };
        let Some(df_out) =
            run_command_with_timeout(Command::new("/bin/df").arg("-P").arg(&canonical), TIMEOUT)
        else {
            return DiskEncryptionStatus::Unknown;
        };
        let Some(mount) = parse_df_posix(&df_out) else {
            return DiskEncryptionStatus::Unknown;
        };
        if !mount.filesystem.starts_with("/dev/") {
            return DiskEncryptionStatus::Unknown;
        }
        if is_boot_mount(&mount.mount_point) {
            return run_command_with_timeout(
                Command::new("/usr/bin/fdesetup").arg("status"),
                TIMEOUT,
            )
            .map_or(DiskEncryptionStatus::Unknown, |out| {
                parse_fdesetup_status(&out)
            });
        }
        run_command_with_timeout(
            Command::new("/usr/sbin/diskutil")
                .arg("info")
                .arg(&mount.filesystem),
            TIMEOUT,
        )
        .map_or(DiskEncryptionStatus::Unknown, |out| {
            parse_diskutil_encryption(&out)
        })
    }
}

// ---------------------------------------------------------------------------
// Windows: unprivileged `System.Volume.BitLockerProtection` Shell property
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "windows", test))]
mod windows {
    use super::DiskEncryptionStatus;

    /// Extract a strict ASCII drive-letter volume root (`"C:\\"`) from a Windows
    /// path (stripping any `\\?\` extended-length prefix). UNC paths and
    /// relative paths return `None`.
    pub(crate) fn volume_root_from_path(raw: &str) -> Option<String> {
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        if stripped.starts_with(r"\\") || stripped.starts_with("UNC\\") {
            return None;
        }
        let bytes = stripped.as_bytes();
        if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
            return None;
        }
        if bytes.len() >= 3 && bytes[2] != b'\\' && bytes[2] != b'/' {
            return None;
        }
        let letter = (bytes[0] as char).to_ascii_uppercase();
        Some(format!("{letter}:\\"))
    }

    /// Map the Windows Shell `System.Volume.BitLockerProtection` integer code:
    /// - `1` (On), `5` (Suspended / encrypted on disk), `6` (On, Locked) -> `Encrypted`
    /// - `2` (Off) -> `NotEncrypted`
    /// - `3` (Encrypting), `4` (Decrypting), `0`, `7`, `8` (waiting for
    ///   activation / unknown), or any other / unparseable value -> `Unknown`
    pub(crate) fn parse_bitlocker_protection(output: &str) -> DiskEncryptionStatus {
        let line = output
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        match line.parse::<u32>() {
            Ok(1 | 5 | 6) => DiskEncryptionStatus::Encrypted,
            Ok(2) => DiskEncryptionStatus::NotEncrypted,
            _ => DiskEncryptionStatus::Unknown,
        }
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn probe_system(data_dir: &std::path::Path) -> DiskEncryptionStatus {
        use std::os::windows::process::CommandExt as _;
        use std::process::Command;
        use std::time::Duration;

        use super::{canonicalize_existing, run_command_with_timeout};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const TIMEOUT: Duration = Duration::from_secs(5);

        let Ok(canonical) = canonicalize_existing(data_dir) else {
            return DiskEncryptionStatus::Unknown;
        };
        let Some(raw_path) = canonical.to_str() else {
            return DiskEncryptionStatus::Unknown;
        };
        let Some(root) = volume_root_from_path(raw_path) else {
            return DiskEncryptionStatus::Unknown;
        };
        // `root` is validated to be strictly `<ASCII letter>:\`, so formatting
        // into the single-quoted PowerShell literal cannot inject commands.
        let script = format!(
            "$s = New-Object -ComObject Shell.Application; \
             $n = $s.NameSpace('{root}'); \
             if ($null -ne $n) {{ $n.Self.ExtendedProperty('System.Volume.BitLockerProtection') }}"
        );
        let exe = std::env::var_os("SystemRoot")
            .map(|sys| {
                std::path::PathBuf::from(sys)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe")
            })
            .filter(|path| path.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from("powershell.exe"));

        let mut cmd = Command::new(exe);
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW);

        run_command_with_timeout(&mut cmd, TIMEOUT).map_or(DiskEncryptionStatus::Unknown, |out| {
            parse_bitlocker_protection(&out)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};

    use super::linux::{
        linux_dev_major, linux_dev_minor, match_mount, parse_major_minor, parse_mountinfo,
        probe_with, unescape_mountinfo_field, BlockDeviceInfo, LinuxSys, SysRead,
    };
    use super::macos::{
        is_boot_mount, parse_df_posix, parse_diskutil_encryption, parse_fdesetup_status,
    };
    use super::windows::{parse_bitlocker_protection, volume_root_from_path};
    use super::*;

    // -----------------------------------------------------------------------
    // Stand-in Linux sysfs/mountinfo harness
    // -----------------------------------------------------------------------

    type DevId = (u32, u32);

    struct FakeLinuxSys {
        mountinfo: Result<String, io::ErrorKind>,
        canonical: HashMap<PathBuf, PathBuf>,
        dev_nodes: HashMap<PathBuf, DevId>,
        blocks: HashMap<DevId, BlockDeviceInfo>,
        btrfs_siblings: HashMap<DevId, SysRead<Vec<DevId>>>,
    }

    impl Default for FakeLinuxSys {
        fn default() -> Self {
            Self {
                mountinfo: Ok(String::new()),
                canonical: HashMap::new(),
                dev_nodes: HashMap::new(),
                blocks: HashMap::new(),
                btrfs_siblings: HashMap::new(),
            }
        }
    }

    impl FakeLinuxSys {
        fn with_mountinfo(mountinfo: &str) -> Self {
            Self {
                mountinfo: Ok(mountinfo.to_owned()),
                ..Self::default()
            }
        }

        fn add_dev_node(&mut self, path: &str, dev: (u32, u32)) {
            self.dev_nodes.insert(PathBuf::from(path), dev);
        }

        fn add_plain_disk(&mut self, dev: (u32, u32), name: &str) {
            self.blocks.insert(
                dev,
                BlockDeviceInfo {
                    name: Some(name.to_owned()),
                    dm_uuid: SysRead::NotFound,
                    has_dm_dir: false,
                    slaves: SysRead::Found(Vec::new()),
                    partition_parent: SysRead::NotFound,
                    loop_backing_file: SysRead::NotFound,
                },
            );
        }

        fn add_partition(&mut self, dev: (u32, u32), name: &str, parent: (u32, u32)) {
            self.blocks.insert(
                dev,
                BlockDeviceInfo {
                    name: Some(name.to_owned()),
                    dm_uuid: SysRead::NotFound,
                    has_dm_dir: false,
                    slaves: SysRead::NotFound,
                    partition_parent: SysRead::Found(parent),
                    loop_backing_file: SysRead::NotFound,
                },
            );
        }

        fn add_dm(&mut self, dev: (u32, u32), name: &str, uuid: &str, slaves: Vec<(u32, u32)>) {
            self.blocks.insert(
                dev,
                BlockDeviceInfo {
                    name: Some(name.to_owned()),
                    dm_uuid: SysRead::Found(uuid.to_owned()),
                    has_dm_dir: true,
                    slaves: SysRead::Found(slaves),
                    partition_parent: SysRead::NotFound,
                    loop_backing_file: SysRead::NotFound,
                },
            );
        }

        fn add_md(&mut self, dev: (u32, u32), name: &str, slaves: Vec<(u32, u32)>) {
            self.blocks.insert(
                dev,
                BlockDeviceInfo {
                    name: Some(name.to_owned()),
                    dm_uuid: SysRead::NotFound,
                    has_dm_dir: false,
                    slaves: SysRead::Found(slaves),
                    partition_parent: SysRead::NotFound,
                    loop_backing_file: SysRead::NotFound,
                },
            );
        }
    }

    impl LinuxSys for FakeLinuxSys {
        fn read_mountinfo(&self) -> io::Result<String> {
            match &self.mountinfo {
                Ok(text) => Ok(text.clone()),
                Err(kind) => Err(io::Error::new(*kind, "injected error")),
            }
        }

        fn canonicalize_existing(&self, path: &Path) -> io::Result<PathBuf> {
            Ok(self
                .canonical
                .get(path)
                .cloned()
                .unwrap_or_else(|| path.to_path_buf()))
        }

        fn block_dev_of_path(&self, path: &Path) -> io::Result<Option<(u32, u32)>> {
            Ok(self.dev_nodes.get(path).copied())
        }

        fn block_device_info(&self, dev: (u32, u32)) -> Option<BlockDeviceInfo> {
            self.blocks.get(&dev).cloned()
        }

        fn btrfs_sibling_devices(&self, dev: (u32, u32)) -> SysRead<Vec<(u32, u32)>> {
            self.btrfs_siblings
                .get(&dev)
                .cloned()
                .unwrap_or(SysRead::NotFound)
        }
    }

    // -----------------------------------------------------------------------
    // Stand-in answers & one-shot persistence across restarts (E08-REQ-02)
    // -----------------------------------------------------------------------

    #[test]
    fn stand_in_answers_encrypted_not_encrypted_and_cannot_tell() {
        let dir = tempfile::tempdir().expect("temp data dir");

        // Encrypted: never emits a notice.
        assert_eq!(
            reconcile_in_dir(dir.path(), DiskEncryptionStatus::Encrypted, OsFamily::Linux),
            None
        );

        // Cannot tell: never emits a notice and never claims encrypted or not encrypted.
        let unknown_dir = tempfile::tempdir().expect("temp unknown dir");
        assert_eq!(
            reconcile_in_dir(
                unknown_dir.path(),
                DiskEncryptionStatus::Unknown,
                OsFamily::Linux,
            ),
            None
        );
        assert!(
            !unknown_dir.path().join(STATE_FILE).exists(),
            "unknown answer must not persist a fabricated status"
        );

        // Not encrypted: emits one plain-words notice with OS guidance.
        let plain_dir = tempfile::tempdir().expect("temp plain dir");
        let notice = reconcile_in_dir(
            plain_dir.path(),
            DiskEncryptionStatus::NotEncrypted,
            OsFamily::Linux,
        )
        .expect("notice due on first unencrypted start");
        assert_eq!(notice.id, "disk-encryption:1");
        assert_eq!(notice.title, NOTICE_TITLE);
        assert!(notice.detail.contains("LUKS"));

        // Generic OS guidance (`OsFamily::Other`) stays plain and accurate.
        let generic = build_notice(1, OsFamily::Other);
        assert!(generic.detail.contains("disk encryption"));
        assert!(!generic.detail.contains("LUKS"));
        assert!(!generic.detail.contains("FileVault"));
        assert!(!generic.detail.contains("BitLocker"));
    }

    #[test]
    fn notice_comes_once_not_again_after_restart_and_again_only_if_it_changes() {
        let dir = tempfile::tempdir().expect("temp data dir");

        // Start 1: not encrypted -> notice comes once.
        let first = reconcile_in_dir(
            dir.path(),
            DiskEncryptionStatus::NotEncrypted,
            OsFamily::MacOs,
        )
        .expect("first start warns");
        assert_eq!(first.id, "disk-encryption:1");
        assert!(first.detail.contains("FileVault"));

        // Start 2 (restart): still not encrypted -> no repeat.
        assert_eq!(
            reconcile_in_dir(
                dir.path(),
                DiskEncryptionStatus::NotEncrypted,
                OsFamily::MacOs,
            ),
            None
        );

        // Start 3: transient unknown -> stays silent and does not reset one-shot state.
        assert_eq!(
            reconcile_in_dir(dir.path(), DiskEncryptionStatus::Unknown, OsFamily::MacOs),
            None
        );
        assert_eq!(
            reconcile_in_dir(
                dir.path(),
                DiskEncryptionStatus::NotEncrypted,
                OsFamily::MacOs,
            ),
            None,
            "a transient unknown must not cause a repeat notice"
        );

        // Start 4: user turns on encryption -> quiet, records encrypted.
        assert_eq!(
            reconcile_in_dir(dir.path(), DiskEncryptionStatus::Encrypted, OsFamily::MacOs),
            None
        );

        // Start 5: another transient unknown while encrypted stays silent.
        assert_eq!(
            reconcile_in_dir(dir.path(), DiskEncryptionStatus::Unknown, OsFamily::MacOs),
            None
        );

        // Start 6: disk changes back to not encrypted -> notice comes again with a fresh id.
        let second = reconcile_in_dir(
            dir.path(),
            DiskEncryptionStatus::NotEncrypted,
            OsFamily::MacOs,
        )
        .expect("change from encrypted to not encrypted notifies again");
        assert_eq!(second.id, "disk-encryption:2");

        // Start 7: restart after second notice -> silent again.
        assert_eq!(
            reconcile_in_dir(
                dir.path(),
                DiskEncryptionStatus::NotEncrypted,
                OsFamily::MacOs,
            ),
            None
        );
    }

    #[test]
    fn corrupt_state_file_recovers_without_panicking() {
        let dir = tempfile::tempdir().expect("temp data dir");
        std::fs::write(dir.path().join(STATE_FILE), "{not valid json").expect("seed corrupt");
        let notice = reconcile_in_dir(
            dir.path(),
            DiskEncryptionStatus::NotEncrypted,
            OsFamily::Windows,
        )
        .expect("recovers cleanly");
        assert_eq!(notice.id, "disk-encryption:1");
        assert!(notice.detail.contains("BitLocker"));
        assert_eq!(
            reconcile_in_dir(
                dir.path(),
                DiskEncryptionStatus::NotEncrypted,
                OsFamily::Windows,
            ),
            None
        );
    }

    // -----------------------------------------------------------------------
    // Linux topologies (plain, LUKS, btrfs on LUKS, LVM on LUKS, other disk)
    // -----------------------------------------------------------------------

    #[test]
    fn linux_plain_ext4_partition_is_not_encrypted() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw\n",
        );
        sys.add_plain_disk((259, 0), "nvme0n1");
        sys.add_partition((259, 2), "nvme0n1p2", (259, 0));

        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
    }

    #[test]
    fn linux_ext4_directly_on_luks_is_encrypted() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 254:0 / / rw,relatime shared:1 - ext4 /dev/mapper/cryptroot rw\n",
        );
        sys.add_plain_disk((259, 0), "nvme0n1");
        sys.add_partition((259, 2), "nvme0n1p2", (259, 0));
        sys.add_dm(
            (254, 0),
            "dm-0",
            "CRYPT-LUKS2-0123456789abcdef-cryptroot",
            vec![(259, 2)],
        );

        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::Encrypted
        );
    }

    #[test]
    fn linux_btrfs_on_luks_resolves_anonymous_device_via_mount_source() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "27 1 0:38 /@home /home rw,relatime shared:1 \
             - btrfs /dev/mapper/cryptroot rw,subvol=/@home\n",
        );
        sys.add_dev_node("/dev/mapper/cryptroot", (254, 0));
        sys.add_dm(
            (254, 0),
            "dm-0",
            "CRYPT-LUKS2-abcdef0123456789-cryptroot",
            vec![(259, 2)],
        );

        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::Encrypted
        );
    }

    #[test]
    fn linux_btrfs_on_plain_partition_is_not_encrypted() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "27 1 0:38 /@home /home rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/@home\n",
        );
        sys.add_dev_node("/dev/nvme0n1p2", (259, 2));
        sys.add_plain_disk((259, 0), "nvme0n1");
        sys.add_partition((259, 2), "nvme0n1p2", (259, 0));

        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
    }

    #[test]
    fn linux_lvm_on_luks_and_btrfs_on_lvm_on_luks_are_encrypted() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 254:1 / / rw,relatime shared:1 - ext4 /dev/mapper/vg0-root rw\n\
             28 25 0:42 /@home /home rw,relatime shared:2 \
             - btrfs /dev/mapper/vg0-home rw,subvol=/@home\n",
        );
        sys.add_dev_node("/dev/mapper/vg0-home", (254, 2));
        sys.add_plain_disk((259, 0), "nvme0n1");
        sys.add_partition((259, 2), "nvme0n1p2", (259, 0));
        sys.add_dm(
            (254, 0),
            "dm-0",
            "CRYPT-LUKS2-deadbeef-cryptpv",
            vec![(259, 2)],
        );
        sys.add_dm((254, 1), "dm-1", "LVM-vg0-root", vec![(254, 0)]);
        sys.add_dm((254, 2), "dm-2", "LVM-vg0-home", vec![(254, 0)]);

        assert_eq!(
            probe_with(&sys, Path::new("/var/lib/keeper")),
            DiskEncryptionStatus::Encrypted
        );
        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::Encrypted
        );
    }

    #[test]
    fn linux_lvm_thin_pool_diamond_dag_on_luks_is_encrypted() {
        // dm-5 (LV) -> dm-4 (tpool) -> {dm-2 (tmeta), dm-3 (tdata)} -> both share dm-0 (LUKS).
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 254:5 / / rw,relatime - ext4 /dev/mapper/vg0-thinroot rw\n",
        );
        sys.add_dm((254, 0), "dm-0", "CRYPT-LUKS2-sharedpv", vec![(259, 2)]);
        sys.add_dm((254, 2), "dm-2", "LVM-vg0-pool_tmeta", vec![(254, 0)]);
        sys.add_dm((254, 3), "dm-3", "LVM-vg0-pool_tdata", vec![(254, 0)]);
        sys.add_dm(
            (254, 4),
            "dm-4",
            "LVM-vg0-pool-tpool",
            vec![(254, 2), (254, 3)],
        );
        sys.add_dm((254, 5), "dm-5", "LVM-vg0-thinroot", vec![(254, 4)]);

        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::Encrypted
        );
    }

    #[test]
    fn linux_data_directory_on_another_disk_follows_longest_mount_boundary() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 254:0 / / rw,relatime shared:1 - ext4 /dev/mapper/cryptroot rw\n\
             40 25 8:17 / /mnt/data rw,relatime shared:2 - ext4 /dev/sdb1 rw\n\
             41 25 254:1 / /mnt/secure rw,relatime shared:3 - ext4 /dev/mapper/cryptextra rw\n",
        );
        sys.add_dm((254, 0), "dm-0", "CRYPT-LUKS2-root", vec![(259, 2)]);
        sys.add_dm((254, 1), "dm-1", "CRYPT-LUKS2-extra", vec![(8, 33)]);
        sys.add_plain_disk((8, 16), "sdb");
        sys.add_partition((8, 17), "sdb1", (8, 16));

        // Root is LUKS, /mnt/data is plain -> NotEncrypted.
        assert_eq!(
            probe_with(&sys, Path::new("/mnt/data/keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
        // /mnt/data-other does NOT match /mnt/data; falls back to / (LUKS) -> Encrypted.
        assert_eq!(
            probe_with(&sys, Path::new("/mnt/data-other/keeper")),
            DiskEncryptionStatus::Encrypted
        );
        // Symlink from /home/user/.local/share/dev.tgorka.keeper -> /mnt/data/keeper.
        sys.canonical.insert(
            PathBuf::from("/home/user/.local/share/dev.tgorka.keeper"),
            PathBuf::from("/mnt/data/keeper"),
        );
        assert_eq!(
            probe_with(&sys, Path::new("/home/user/.local/share/dev.tgorka.keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
        // Reverse: root plain, separate mount encrypted.
        let mut sys2 = FakeLinuxSys::with_mountinfo(
            "25 1 8:2 / / rw,relatime - ext4 /dev/sda2 rw\n\
             41 25 254:1 / /mnt/secure rw,relatime - ext4 /dev/mapper/cryptextra rw\n",
        );
        sys2.add_plain_disk((8, 0), "sda");
        sys2.add_partition((8, 2), "sda2", (8, 0));
        sys2.add_dm((254, 1), "dm-1", "CRYPT-LUKS2-extra", vec![(8, 33)]);
        assert_eq!(
            probe_with(&sys2, Path::new("/mnt/secure/keeper")),
            DiskEncryptionStatus::Encrypted
        );
        assert_eq!(
            probe_with(
                &sys2,
                Path::new("/home/user/.local/share/dev.tgorka.keeper")
            ),
            DiskEncryptionStatus::NotEncrypted
        );
    }

    #[test]
    fn linux_multi_slave_lvm_and_btrfs_require_every_branch_encrypted() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 254:1 / / rw,relatime - ext4 /dev/mapper/vg0-mixed rw\n\
             30 25 0:44 / /mnt/btrfs rw,relatime - btrfs /dev/mapper/crypt0 rw\n",
        );
        sys.add_dm((254, 0), "dm-0", "CRYPT-LUKS2-pv1", vec![(8, 1)]);
        sys.add_plain_disk((8, 16), "sdb");
        sys.add_partition((8, 17), "sdb1", (8, 16));
        // LVM spanning one LUKS PV and one plain PV -> NotEncrypted.
        sys.add_dm((254, 1), "dm-1", "LVM-vg0-mixed", vec![(254, 0), (8, 17)]);

        // Multi-device btrfs spanning one LUKS device and one plain partition -> NotEncrypted.
        sys.add_dev_node("/dev/mapper/crypt0", (254, 0));
        sys.btrfs_siblings
            .insert((254, 0), SysRead::Found(vec![(254, 0), (8, 17)]));

        assert_eq!(
            probe_with(&sys, Path::new("/var/lib/keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
        assert_eq!(
            probe_with(&sys, Path::new("/mnt/btrfs/keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
    }

    #[test]
    fn linux_partitioned_raid_over_luks_and_escaped_overmounted_paths() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 8:1 / /mnt/my\\040disk rw,relatime - ext4 /dev/sda1 rw\n\
             26 1 259:1 / /mnt/my\\040disk rw,relatime shared:2 master:1 - ext4 /dev/md0p1 rw\n",
        );
        sys.add_dm((254, 0), "dm-0", "CRYPT-LUKS2-leg0", vec![(8, 1)]);
        sys.add_dm((254, 1), "dm-1", "CRYPT-LUKS2-leg1", vec![(8, 17)]);
        sys.add_md((9, 0), "md0", vec![(254, 0), (254, 1)]);
        sys.add_partition((259, 1), "md0p1", (9, 0));

        assert_eq!(
            probe_with(&sys, Path::new("/mnt/my disk/keeper")),
            DiskEncryptionStatus::Encrypted
        );
    }

    #[test]
    fn linux_unknown_cases_return_unknown_never_wrong_answer() {
        // Virtual / network / ZFS / directory-encryption FUSE mounts -> Unknown.
        for (line, target) in [
            ("25 1 0:30 / /tmp rw - tmpfs tmpfs rw\n", "/tmp/keeper"),
            ("25 1 0:31 / / rw - overlay overlay rw\n", "/keeper"),
            (
                "25 1 0:32 / /mnt/nas rw - nfs4 nas.example:/export rw\n",
                "/mnt/nas/keeper",
            ),
            (
                "25 1 0:33 / /mnt/pool rw - zfs tank/home rw\n",
                "/mnt/pool/keeper",
            ),
            (
                "25 1 0:34 / /mnt/vault rw - fuse.gocryptfs /var/cipher rw\n",
                "/mnt/vault/keeper",
            ),
            (
                "25 1 0:35 / /home/user rw - ecryptfs /home/.ecryptfs/user rw\n",
                "/home/user/keeper",
            ),
        ] {
            let sys = FakeLinuxSys::with_mountinfo(line);
            assert_eq!(
                probe_with(&sys, Path::new(target)),
                DiskEncryptionStatus::Unknown,
                "expected Unknown for {line}"
            );
        }

        // Unreadable mountinfo -> Unknown.
        let unreadable = FakeLinuxSys {
            mountinfo: Err(io::ErrorKind::PermissionDenied),
            ..FakeLinuxSys::default()
        };
        assert_eq!(
            probe_with(&unreadable, Path::new("/home/user/keeper")),
            DiskEncryptionStatus::Unknown
        );

        // Permission denied reading dm/uuid -> Unknown (never NotEncrypted!).
        let mut restricted =
            FakeLinuxSys::with_mountinfo("25 1 254:0 / / rw - ext4 /dev/mapper/cryptroot rw\n");
        restricted.blocks.insert(
            (254, 0),
            BlockDeviceInfo {
                name: Some("dm-0".to_owned()),
                dm_uuid: SysRead::Unreadable,
                has_dm_dir: true,
                slaves: SysRead::Found(Vec::new()),
                partition_parent: SysRead::NotFound,
                loop_backing_file: SysRead::NotFound,
            },
        );
        assert_eq!(
            probe_with(&restricted, Path::new("/home/user/keeper")),
            DiskEncryptionStatus::Unknown
        );

        // Adversarial slave cycle -> Unknown (terminates cleanly).
        let mut cyclic =
            FakeLinuxSys::with_mountinfo("25 1 254:0 / / rw - ext4 /dev/mapper/loop rw\n");
        cyclic.add_dm((254, 0), "dm-0", "LVM-a", vec![(254, 1)]);
        cyclic.add_dm((254, 1), "dm-1", "LVM-b", vec![(254, 0)]);
        assert_eq!(
            probe_with(&cyclic, Path::new("/home/user/keeper")),
            DiskEncryptionStatus::Unknown
        );
    }

    #[test]
    fn linux_mountinfo_helpers_and_rdev_decoding() {
        assert_eq!(
            unescape_mountinfo_field(r"/mnt/my\040disk\134name\011tab"),
            "/mnt/my disk\\name\ttab"
        );
        assert_eq!(parse_major_minor("254:0"), Some((254, 0)));
        assert_eq!(parse_major_minor("bad"), None);

        // Standard Linux makedev encoding round-trip including minor >= 256 and major >= 4096.
        let makedev = |maj: u32, min: u32| -> u64 {
            let maj = u64::from(maj);
            let min = u64::from(min);
            (min & 0xff) | ((maj & 0xfff) << 8) | ((min & !0xff) << 12) | ((maj & !0xfff) << 32)
        };
        for (maj, min) in [(8, 17), (254, 0), (259, 2), (254, 300), (0x12345, 0x23456)] {
            let dev = makedev(maj, min);
            assert_eq!(linux_dev_major(dev), maj);
            assert_eq!(linux_dev_minor(dev), min);
        }

        let entries = parse_mountinfo(
            "25 1 254:0 / / rw - ext4 /dev/mapper/root rw\n\
             30 25 8:1 / /mnt/a rw - ext4 /dev/sda1 rw\n",
        );
        assert_eq!(
            match_mount("/mnt/a/file", &entries).map(|e| e.major),
            Some(8)
        );
        assert_eq!(
            match_mount("/mnt/ab/file", &entries).map(|e| e.major),
            Some(254)
        );
    }

    #[cfg(unix)]
    #[test]
    fn linux_sysfs_reader_walks_real_temp_sysfs_tree() {
        use std::os::unix::fs::symlink;

        use super::linux::SysfsReader;

        let root = tempfile::tempdir().expect("temp sysfs root");
        let data_dir = root.path().join("data").join("keeper");
        std::fs::create_dir_all(&data_dir).expect("create data dir");
        let canonical_data = std::fs::canonicalize(&data_dir).expect("canonical data dir");
        let mount_point = canonical_data
            .parent()
            .expect("parent")
            .to_str()
            .expect("utf-8 mount point");

        let sys_root = root.path().join("sys");
        let dm0 = sys_root.join("devices/virtual/block/dm-0");
        let dm1 = sys_root.join("devices/virtual/block/dm-1");
        std::fs::create_dir_all(dm0.join("dm")).expect("dm0 dm");
        std::fs::create_dir_all(dm0.join("slaves")).expect("dm0 slaves");
        std::fs::write(dm0.join("dev"), "254:0\n").expect("dm0 dev");
        std::fs::write(dm0.join("dm/uuid"), "CRYPT-LUKS2-real-sysfs-test\n").expect("dm0 uuid");

        std::fs::create_dir_all(dm1.join("dm")).expect("dm1 dm");
        std::fs::create_dir_all(dm1.join("slaves")).expect("dm1 slaves");
        std::fs::write(dm1.join("dev"), "254:1\n").expect("dm1 dev");
        std::fs::write(dm1.join("dm/uuid"), "LVM-vg0-lv0\n").expect("dm1 uuid");
        symlink(&dm0, dm1.join("slaves/dm-0")).expect("slave symlink");

        let dev_block = sys_root.join("dev/block");
        std::fs::create_dir_all(&dev_block).expect("dev/block");
        symlink(&dm0, dev_block.join("254:0")).expect("254:0 link");
        symlink(&dm1, dev_block.join("254:1")).expect("254:1 link");

        let mountinfo_path = root.path().join("mountinfo");
        std::fs::write(
            &mountinfo_path,
            format!(
                "27 1 0:38 /@data {mount_point} rw,relatime shared:1 \
                 - btrfs /dev/mapper/vg0-lv0 rw\n"
            ),
        )
        .expect("write mountinfo");

        let mut dev_nodes = HashMap::new();
        dev_nodes.insert(PathBuf::from("/dev/mapper/vg0-lv0"), (254, 1));
        let reader = SysfsReader::with_roots(mountinfo_path, sys_root, dev_nodes);

        // Even if the leaf directory does not exist yet, ancestor canonicalization works.
        assert_eq!(
            probe_with(&reader, &data_dir.join("not-created-yet")),
            DiskEncryptionStatus::Encrypted
        );
    }

    #[cfg(unix)]
    #[test]
    fn linux_sysfs_reader_checks_multiple_btrfs_filesystems_and_fails_closed() {
        use std::os::unix::fs::symlink;

        use super::linux::SysfsReader;

        let root = tempfile::tempdir().expect("temp sysfs root");
        let enc_dir = root.path().join("mnt-enc").join("keeper");
        let mix_dir = root.path().join("mnt-mix").join("keeper");
        let stale_dir = root.path().join("mnt-stale").join("keeper");
        std::fs::create_dir_all(&enc_dir).expect("create enc dir");
        std::fs::create_dir_all(&mix_dir).expect("create mix dir");
        std::fs::create_dir_all(&stale_dir).expect("create stale dir");
        let enc_mp = std::fs::canonicalize(root.path().join("mnt-enc"))
            .expect("canon enc")
            .to_str()
            .expect("utf-8")
            .to_owned();
        let mix_mp = std::fs::canonicalize(root.path().join("mnt-mix"))
            .expect("canon mix")
            .to_str()
            .expect("utf-8")
            .to_owned();
        let stale_mp = std::fs::canonicalize(root.path().join("mnt-stale"))
            .expect("canon stale")
            .to_str()
            .expect("utf-8")
            .to_owned();

        let sys_root = root.path().join("sys");
        let dev_block = sys_root.join("dev/block");
        std::fs::create_dir_all(&dev_block).expect("dev/block");

        // Three LUKS devices (dm-0, dm-1, dm-2) + one plain partition (sdb1 under sdb).
        for (idx, uuid) in [
            (0u32, "CRYPT-LUKS2-fs1-a"),
            (1u32, "CRYPT-LUKS2-fs1-b"),
            (2u32, "CRYPT-LUKS2-fs2-a"),
            (9u32, "CRYPT-LUKS2-stale"),
        ] {
            let dm = sys_root.join(format!("devices/virtual/block/dm-{idx}"));
            std::fs::create_dir_all(dm.join("dm")).expect("dm dir");
            std::fs::create_dir_all(dm.join("slaves")).expect("slaves dir");
            std::fs::write(dm.join("dev"), format!("254:{idx}\n")).expect("dm dev");
            std::fs::write(dm.join("dm/uuid"), format!("{uuid}\n")).expect("dm uuid");
            symlink(&dm, dev_block.join(format!("254:{idx}"))).expect("dm block link");
        }

        let sdb = sys_root.join("devices/pci0/block/sdb");
        let sdb1 = sdb.join("sdb1");
        std::fs::create_dir_all(sdb.join("slaves")).expect("sdb slaves");
        std::fs::write(sdb.join("dev"), "8:16\n").expect("sdb dev");
        std::fs::create_dir_all(&sdb1).expect("sdb1 dir");
        std::fs::write(sdb1.join("dev"), "8:17\n").expect("sdb1 dev");
        std::fs::write(sdb1.join("partition"), "1\n").expect("sdb1 partition");
        symlink(&sdb, dev_block.join("8:16")).expect("8:16 link");
        symlink(&sdb1, dev_block.join("8:17")).expect("8:17 link");

        // Real kernels expose `/sys/fs/btrfs/features` with no `devices/` subdir.
        std::fs::create_dir_all(sys_root.join("fs/btrfs/features")).expect("btrfs features");

        // Filesystem 1: all-LUKS (dm-0 + dm-1).
        let fs1_devs = sys_root.join("fs/btrfs/11111111-1111-1111-1111-111111111111/devices");
        std::fs::create_dir_all(&fs1_devs).expect("fs1 devices");
        symlink(
            sys_root.join("devices/virtual/block/dm-0"),
            fs1_devs.join("dm-0"),
        )
        .expect("fs1 dm-0");
        symlink(
            sys_root.join("devices/virtual/block/dm-1"),
            fs1_devs.join("dm-1"),
        )
        .expect("fs1 dm-1");

        // Filesystem 2: mixed LUKS (dm-2) + plain (sdb1).
        let fs2_devs = sys_root.join("fs/btrfs/22222222-2222-2222-2222-222222222222/devices");
        std::fs::create_dir_all(&fs2_devs).expect("fs2 devices");
        symlink(
            sys_root.join("devices/virtual/block/dm-2"),
            fs2_devs.join("dm-2"),
        )
        .expect("fs2 dm-2");
        symlink(&sdb1, fs2_devs.join("sdb1")).expect("fs2 sdb1");

        let mountinfo_path = root.path().join("mountinfo");
        std::fs::write(
            &mountinfo_path,
            format!(
                "27 1 0:38 /@enc {enc_mp} rw,relatime - btrfs /dev/mapper/fs1-a rw\n\
                 28 1 0:39 /@mix {mix_mp} rw,relatime - btrfs /dev/mapper/fs2-a rw\n\
                 29 1 0:40 /@stale {stale_mp} rw,relatime - btrfs /dev/mapper/stale rw\n"
            ),
        )
        .expect("write mountinfo");

        let mut dev_nodes = HashMap::new();
        dev_nodes.insert(PathBuf::from("/dev/mapper/fs1-a"), (254, 0));
        dev_nodes.insert(PathBuf::from("/dev/mapper/fs2-a"), (254, 2));
        dev_nodes.insert(PathBuf::from("/dev/mapper/stale"), (254, 9));
        let reader = SysfsReader::with_roots(mountinfo_path, sys_root, dev_nodes);

        assert_eq!(
            probe_with(&reader, &enc_dir),
            DiskEncryptionStatus::Encrypted
        );
        assert_eq!(
            probe_with(&reader, &mix_dir),
            DiskEncryptionStatus::NotEncrypted
        );
        // Stale mount_source (dm-9 absent from all mounted UUIDs) fails closed to Unknown.
        assert_eq!(
            probe_with(&reader, &stale_dir),
            DiskEncryptionStatus::Unknown
        );
    }

    #[cfg(unix)]
    #[test]
    fn canonicalize_existing_follows_dangling_symlink_and_save_state_hardens_tmp() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let root = tempfile::tempdir().expect("temp root");
        let other_disk = root.path().join("other-disk");
        std::fs::create_dir_all(&other_disk).expect("create other disk");
        let canonical_other = std::fs::canonicalize(&other_disk).expect("canonical other");

        // Pre-created dangling symlink pointing to a not-yet-created dir on another disk.
        let dangling = root.path().join("data-link");
        symlink(other_disk.join("keeper"), &dangling).expect("create dangling symlink");
        assert_eq!(
            canonicalize_existing(&dangling).expect("resolve dangling symlink"),
            canonical_other
        );

        // Symlink loop terminates cleanly with an error instead of spinning.
        let loop_a = root.path().join("loop-a");
        let loop_b = root.path().join("loop-b");
        symlink(&loop_b, &loop_a).expect("loop a");
        symlink(&loop_a, &loop_b).expect("loop b");
        assert!(canonicalize_existing(&loop_a).is_err());

        // `save_state` removes any stale permissive `.tmp` and creates a fresh 0o600 file.
        let state_dir = root.path().join("state");
        std::fs::create_dir_all(&state_dir).expect("create state dir");
        let tmp = state_dir.join(STATE_TMP_FILE);
        std::fs::write(&tmp, "stale").expect("seed stale tmp");
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))
            .expect("chmod stale tmp");
        save_state(&state_dir, &DiskEncryptionState::default()).expect("save state");
        let mode = std::fs::metadata(state_dir.join(STATE_FILE))
            .expect("stat state file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        // Symlink at `.tmp` is refused and never writes through to its target.
        let victim = root.path().join("victim.txt");
        std::fs::write(&victim, "untouched").expect("seed victim");
        symlink(&victim, &tmp).expect("symlink tmp");
        assert!(save_state(&state_dir, &DiskEncryptionState::default()).is_err());
        assert_eq!(
            std::fs::read_to_string(&victim).expect("read victim"),
            "untouched"
        );
    }

    // -----------------------------------------------------------------------
    // macOS parsers (FileVault boot volume & non-boot diskutil volumes)
    // -----------------------------------------------------------------------

    #[test]
    fn macos_df_and_fdesetup_and_diskutil_parsers() {
        let df_boot = "\
Filesystem   512-blocks      Used Available Capacity  Mounted on
/dev/disk3s5  965595304 412345678 520123456    45%    /System/Volumes/Data
";
        let boot = parse_df_posix(df_boot).expect("parse boot df");
        assert_eq!(boot.filesystem, "/dev/disk3s5");
        assert_eq!(boot.mount_point, "/System/Volumes/Data");
        assert!(is_boot_mount(&boot.mount_point));
        assert!(is_boot_mount("/"));

        let df_ext = "\
Filesystem   512-blocks      Used Available Capacity  Mounted on
/dev/disk5s1  965595304 100000000 865595304    11%    /Volumes/My External Drive
";
        let ext = parse_df_posix(df_ext).expect("parse external df");
        assert_eq!(ext.filesystem, "/dev/disk5s1");
        assert_eq!(ext.mount_point, "/Volumes/My External Drive");
        assert!(!is_boot_mount(&ext.mount_point));

        assert_eq!(
            parse_fdesetup_status("FileVault is On.\n"),
            DiskEncryptionStatus::Encrypted
        );
        assert_eq!(
            parse_fdesetup_status("FileVault is Off.\n"),
            DiskEncryptionStatus::NotEncrypted
        );
        assert_eq!(
            parse_fdesetup_status(
                "FileVault is On.\nEncryption in progress: Percent completed = 42\n"
            ),
            DiskEncryptionStatus::Unknown
        );
        assert_eq!(
            parse_fdesetup_status(
                "FileVault is Off.\nDecryption in progress: Percent completed = 12\n"
            ),
            DiskEncryptionStatus::Unknown
        );
        assert_eq!(
            parse_fdesetup_status("unexpected output"),
            DiskEncryptionStatus::Unknown
        );

        let diskutil_enc = "\
   Device Identifier:         disk5s1
   FileVault:                 Yes (Unlocked)
";
        assert_eq!(
            parse_diskutil_encryption(diskutil_enc),
            DiskEncryptionStatus::Encrypted
        );
        let diskutil_plain = "\
   Device Identifier:         disk5s1
   FileVault:                 No
";
        assert_eq!(
            parse_diskutil_encryption(diskutil_plain),
            DiskEncryptionStatus::NotEncrypted
        );
        let diskutil_corestorage = "   Encrypted: Yes\n";
        assert_eq!(
            parse_diskutil_encryption(diskutil_corestorage),
            DiskEncryptionStatus::Encrypted
        );
        for converting in [
            "   FileVault:                 No (Converting)\n",
            "   FileVault:                 Yes (Converting)\n",
            "   Encrypted:                 Yes (Encrypting)\n",
            "   Encrypted:                 No (Decrypting)\n",
        ] {
            assert_eq!(
                parse_diskutil_encryption(converting),
                DiskEncryptionStatus::Unknown,
                "converting state {converting:?}"
            );
        }
        assert_eq!(
            parse_diskutil_encryption("   Device Identifier: disk5s1\n"),
            DiskEncryptionStatus::Unknown
        );
    }

    // -----------------------------------------------------------------------
    // Windows parsers (unprivileged BitLocker Shell property)
    // -----------------------------------------------------------------------

    #[test]
    fn windows_volume_root_and_bitlocker_protection_parsers() {
        assert_eq!(
            volume_root_from_path(r"C:\Users\alice\AppData\Roaming\dev.tgorka.keeper"),
            Some(r"C:\".to_owned())
        );
        assert_eq!(
            volume_root_from_path(r"\\?\d:\keeper\data"),
            Some(r"D:\".to_owned())
        );
        assert_eq!(volume_root_from_path(r"\\server\share\keeper"), None);
        assert_eq!(volume_root_from_path(r"\\?\UNC\server\share\keeper"), None);
        assert_eq!(volume_root_from_path("relative\\path"), None);
        assert_eq!(volume_root_from_path("C:relative"), None);

        for code in ["1\r\n", " 5 ", "6\n"] {
            assert_eq!(
                parse_bitlocker_protection(code),
                DiskEncryptionStatus::Encrypted,
                "code {code:?}"
            );
        }
        assert_eq!(
            parse_bitlocker_protection("2\r\n"),
            DiskEncryptionStatus::NotEncrypted
        );
        for code in ["0\n", "3\n", "4\n", "7\n", "8\n", "", "Access denied"] {
            assert_eq!(
                parse_bitlocker_protection(code),
                DiskEncryptionStatus::Unknown,
                "code {code:?}"
            );
        }
    }

    #[test]
    fn linux_loop_device_follows_backing_file_mount() {
        let mut sys = FakeLinuxSys::with_mountinfo(
            "25 1 254:0 / / rw - ext4 /dev/mapper/cryptroot rw\n\
             26 25 8:17 / /mnt/plain rw - ext4 /dev/sdb1 rw\n\
             27 25 7:0 / /mnt/enc-img rw - ext4 /dev/loop0 rw\n\
             28 25 7:1 / /mnt/plain-img rw - ext4 /dev/loop1 rw\n",
        );
        sys.add_dm((254, 0), "dm-0", "CRYPT-LUKS2-root", vec![(259, 2)]);
        sys.add_plain_disk((8, 16), "sdb");
        sys.add_partition((8, 17), "sdb1", (8, 16));
        sys.blocks.insert(
            (7, 0),
            BlockDeviceInfo {
                name: Some("loop0".to_owned()),
                dm_uuid: SysRead::NotFound,
                has_dm_dir: false,
                slaves: SysRead::Found(Vec::new()),
                partition_parent: SysRead::NotFound,
                loop_backing_file: SysRead::Found("/var/lib/vault.img".to_owned()),
            },
        );
        sys.blocks.insert(
            (7, 1),
            BlockDeviceInfo {
                name: Some("loop1".to_owned()),
                dm_uuid: SysRead::NotFound,
                has_dm_dir: false,
                slaves: SysRead::Found(Vec::new()),
                partition_parent: SysRead::NotFound,
                loop_backing_file: SysRead::Found("/mnt/plain/disk.img".to_owned()),
            },
        );

        assert_eq!(
            probe_with(&sys, Path::new("/mnt/enc-img/keeper")),
            DiskEncryptionStatus::Encrypted
        );
        assert_eq!(
            probe_with(&sys, Path::new("/mnt/plain-img/keeper")),
            DiskEncryptionStatus::NotEncrypted
        );
    }

    #[tokio::test]
    async fn background_probe_spawn_returns_immediately_without_blocking_caller() {
        static TEST_CHANNEL: LazyLock<watch::Sender<Option<DiskEncryptionNoticeVm>>> =
            LazyLock::new(|| watch::Sender::new(None));

        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let mut rx = TEST_CHANNEL.subscribe();
        let dir = tempfile::tempdir().expect("temp data dir");
        let dir_path = dir.path().to_path_buf();

        // Spawn blocks internally on `gate_rx`, proving `spawn_probe_into` returns immediately
        // before the OS probe completes (the first window is never delayed by it).
        spawn_probe_into(&TEST_CHANNEL, move || {
            let _ = gate_rx.recv();
            reconcile_in_dir(
                &dir_path,
                DiskEncryptionStatus::NotEncrypted,
                OsFamily::Linux,
            )
        });

        // Caller reached here while probe is still blocked on `gate_rx`.
        assert!(rx.borrow_and_update().is_none());

        gate_tx.send(()).expect("release probe");
        rx.changed().await.expect("probe publishes notice");
        let published = rx.borrow_and_update().clone().expect("notice published");
        assert_eq!(published.id, "disk-encryption:1");
        assert_eq!(published.title, NOTICE_TITLE);
    }
}
