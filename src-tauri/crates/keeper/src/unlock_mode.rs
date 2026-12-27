//! Standalone unlock window process (`unlock_mode`, Story 2.5: `E02-REQ-23..26`,
//! `INV-3`, `INV-6`, `INV-7`, `AD-12`, `AD-13`, `AD-17`).
//!
//! Entered directly from `main.rs` when `keeperd` spawns `keeper` with
//! `KEEPER_UNLOCK_CTRL_FD` (and optional `KEEPER_UNLOCK_KEY_FD`). This process:
//! - Never enters `lib.rs::run_with`, never opens `AppState` or any database,
//!   never loads `keeper.db`/`archive.db`/`wire/state.db`, never writes a disk
//!   log, and makes zero network connections.
//! - Hardens itself with `RLIMIT_CORE = 0` and `PR_SET_DUMPABLE = 0` (unless
//!   debug-only `KEEPER_TEST_DUMPABLE=1`).
//! - Installs `keeper-keyed` locked (`without_a_key`) and a permanently locked
//!   `keeper-sealed::SealedPort` so no store can ever open here.
//! - Creates a single Tauri window `"unlock"` loading `unlock.html` with
//!   `.incognito(true)` (ephemeral WebKitGTK `WebContext::new_ephemeral()`,
//!   zero persistent webview data/cache directory), zero plugins, zero custom
//!   protocols, and strict `on_navigation`.
//! - Receives `P` or `R` only as raw IPC bytes (`InvokeBody::Raw`) with header
//!   `X-Keeper-Unlock-Method: entry|recovery`, unwraps `K` strictly read-only
//!   via [`keeper_vault::Protection::unwrap_read_only`] (zero disk writes),
//!   hands `K` directly to `keeper-key` over the lent socket (`Handing::give`),
//!   and waits for `keeperd`'s `CtrlToUnlock::Opened` before exiting `0` (or
//!   displays Screen 67 on `CtrlToUnlock::Failed { StoreDamaged }`).

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use keeper_key::{
    send_ctrl, CtrlReader, CtrlToUnlock, Handing, LineError, Refusal, UnlockDiag, UnlockToCtrl,
};
use keeper_vault::{
    Dir, EntryKey, Folder, Folders, PersonKey, Platform, Protection, RecoveryKey, RootInHand,
    TextError, VaultError,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager as _, State};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, Mutex};
use ts_rs::TS;

/// Window label scoped by `capabilities/unlock.json` (`permissions: []`).
pub const UNLOCK_WINDOW_LABEL: &str = "unlock";

/// Built HTML document loaded by the unlock window (`vite.config.ts`).
pub const UNLOCK_DOCUMENT: &str = "unlock.html";

/// Header naming whether the raw body carries `P` (`"entry"`) or `R` (`"recovery"`).
pub const UNLOCK_METHOD_HEADER: &str = "x-keeper-unlock-method";

/// Maximum accepted raw secret length in bytes (well above 69-char grouped `R`
/// and 43-char `P` + whitespace; bounds memory allocation on malformed pastes).
const MAX_SECRET_BYTES: usize = 512;

/// Screen displayed by `src/components/lock/unlock-screen.tsx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum UnlockScreenKind {
    /// Screens 01–06, 51–52: healthy locked vault, ready for `P` or `R`.
    Entry,
    /// Screen 07: `keeper-key.service` (`wire/key.sock`) unavailable.
    ServiceUnavailable,
    /// Screen 53: envelope missing while protection stands.
    EnvelopeMissing,
    /// Screen 58: envelope damaged.
    EnvelopeDamaged,
    /// Screen 59: envelope older than latch.
    EnvelopeOlder,
    /// Screen 59: latch differs from envelope or is damaged.
    LatchDiffers,
    /// Envelope or latch written by another/newer keeper version.
    OtherVersion,
    /// Screen 64: encrypted folder is older than the data directory.
    FolderOlder,
    /// Screen 65: data directory is older than the encrypted folder.
    DirectoryOlder,
    /// Screen 66: data directory and closed folder pair mismatch.
    PairMismatch,
    /// Screen 67: core store damaged or refused key after `keeper-key` opened.
    StoreDamaged,
    /// Screen 68: bare closed folder contains unexpected files.
    BareFolderNotEmpty,
    /// Bare closed folder missing sentinel or damaged.
    BareFolderDamaged,
    /// `gocryptfs` missing/too old or mount failed.
    MountUnavailable,
    /// No active login session to bind the key to.
    NoSession,
}

impl From<UnlockDiag> for UnlockScreenKind {
    fn from(diag: UnlockDiag) -> Self {
        match diag {
            UnlockDiag::Ready => Self::Entry,
            UnlockDiag::ServiceUnavailable => Self::ServiceUnavailable,
            UnlockDiag::EnvelopeMissing => Self::EnvelopeMissing,
            UnlockDiag::EnvelopeDamaged => Self::EnvelopeDamaged,
            UnlockDiag::EnvelopeOlder => Self::EnvelopeOlder,
            UnlockDiag::LatchDiffers => Self::LatchDiffers,
            UnlockDiag::OtherVersion => Self::OtherVersion,
            UnlockDiag::FolderOlder => Self::FolderOlder,
            UnlockDiag::DirectoryOlder => Self::DirectoryOlder,
            UnlockDiag::PairMismatch => Self::PairMismatch,
            UnlockDiag::StoreDamaged => Self::StoreDamaged,
            UnlockDiag::BareFolderNotEmpty => Self::BareFolderNotEmpty,
            UnlockDiag::BareFolderDamaged => Self::BareFolderDamaged,
            UnlockDiag::MountUnavailable => Self::MountUnavailable,
            UnlockDiag::NoSession => Self::NoSession,
        }
    }
}

/// Outcome returned by `unlock_submit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum UnlockOutcomeKind {
    /// `keeper-key` accepted `K` and `keeperd` confirmed `Opened`.
    Opened,
    /// Wrong or malformed password entry `P` (`screens.md` row 04).
    EntryRefused,
    /// Recovery key `R` failed its checksum (`TextError::Sum`, Q4 Option A).
    RecoveryChecksum,
    /// Recovery key `R` malformed or did not open the envelope (`screens.md` row 52).
    RecoveryRefused,
    /// Another unlock submission is already in flight.
    Busy,
    /// Switched to a diagnostic / recovery / service-unavailable screen.
    Diagnostic,
}

/// Current state of the unlock window (`unlock_state` / `unlock_retry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UnlockStateVm {
    pub screen: UnlockScreenKind,
    pub message: Option<String>,
}

/// Reply of `unlock_submit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UnlockSubmitVm {
    pub outcome: UnlockOutcomeKind,
    pub screen: UnlockScreenKind,
    pub message: Option<String>,
}

const ENTRY_REFUSED_MSG: &str = "That key did not open keeper. Check the entry and try again.";
const RECOVERY_CHECKSUM_MSG: &str =
    "A character of this key does not match its checksum. Check each group on the sheet and try again.";
const RECOVERY_REFUSED_MSG: &str = "That key did not open keeper. Check the sheet and try again.";

/// Read-only `keeper_vault::Folder` wrapper refusing every write or sync so
/// `unlock_mode` can never mutate a byte on disk (`INV-6`, `E02-REQ-24`).
struct ReadOnlyFolder(Option<Dir>);

impl ReadOnlyFolder {
    fn open(path: &Path) -> io::Result<Self> {
        match Dir::open(path) {
            Ok(dir) => Ok(Self(Some(dir))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(path) {
                    Err(meta) if meta.kind() == io::ErrorKind::NotFound => Ok(Self(None)),
                    Ok(_) => Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "protection folder is not a real directory",
                    )),
                    Err(meta) => Err(meta),
                }
            }
            Err(error) => Err(error),
        }
    }
}

impl Folder for ReadOnlyFolder {
    type New = ();

    fn names(&self) -> io::Result<Vec<OsString>> {
        match &self.0 {
            Some(dir) => dir.names(),
            None => Ok(Vec::new()),
        }
    }

    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        match &self.0 {
            Some(dir) => dir.read(name, most),
            None => Ok(None),
        }
    }

    fn create(&self, _: &str) -> io::Result<Self::New> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }

    fn write(&self, _: &mut Self::New, _: &[u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }

    fn sync(&self, _: Self::New) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }

    fn sync_file(&self, _: &str) -> io::Result<bool> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }

    fn rename(&self, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }

    fn remove(&self, _: &str) -> io::Result<bool> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }

    fn sync_folder(&self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "read-only"))
    }
}

#[derive(Clone, Copy)]
enum UnlockMethod {
    Entry,
    Recovery,
}

enum WaitOutcome {
    Opened,
    Failed(UnlockDiag),
    Closed,
}

enum CtrlWaiter {
    Retry(oneshot::Sender<(UnlockDiag, Option<OwnedFd>)>),
    Open(oneshot::Sender<WaitOutcome>),
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirIdentity {
    dev: u64,
    ino: u64,
    uid: u32,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParentIdentity {
    dev: u64,
    ino: u64,
}

static EPHEMERAL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Validate `$XDG_RUNTIME_DIR` (absolute, non-symlink directory owned by the
/// current effective UID with exact mode `0700`) or fall back cleanly to
/// `std::env::temp_dir()`.
///
/// Strips trailing `/` separators before `symlink_metadata` (and rejects `"/"`
/// itself) so a symlink spelled with a trailing slash (e.g. `"/tmp/link/"`) is
/// inspected as the symlink itself rather than traversing into its target.
#[cfg(unix)]
fn resolve_ephemeral_base(xdg_runtime_dir: Option<&OsStr>) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;

    let euid = rustix::process::geteuid().as_raw();
    xdg_runtime_dir
        .and_then(|raw| {
            let bytes = raw.as_bytes();
            if !bytes.starts_with(b"/") {
                return None;
            }
            let last_non_slash = bytes.iter().rposition(|&b| b != b'/')?;
            let trimmed = &bytes[..=last_non_slash];
            if trimmed.is_empty() {
                return None;
            }
            let dir = PathBuf::from(OsStr::from_bytes(trimmed));
            if !dir.is_absolute() {
                return None;
            }
            let meta = std::fs::symlink_metadata(&dir).ok()?;
            if meta.is_dir()
                && !meta.file_type().is_symlink()
                && meta.uid() == euid
                && (meta.mode() & 0o7777) == 0o700
            {
                Some(dir)
            } else {
                None
            }
        })
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(not(unix))]
fn resolve_ephemeral_base(_xdg_runtime_dir: Option<&OsStr>) -> PathBuf {
    std::env::temp_dir()
}

#[cfg(unix)]
fn stat_matches_parent(st: &rustix::fs::Stat, expected: ParentIdentity) -> bool {
    #[allow(clippy::useless_conversion)]
    let dev_ok = u64::try_from(st.st_dev).ok() == Some(expected.dev);
    #[allow(clippy::useless_conversion)]
    let ino_ok = u64::try_from(st.st_ino).ok() == Some(expected.ino);
    dev_ok && ino_ok
}

#[cfg(unix)]
fn stat_matches_leaf(st: &rustix::fs::Stat, expected: DirIdentity, euid: u32) -> bool {
    #[allow(clippy::useless_conversion)]
    let dev_ok = u64::try_from(st.st_dev).ok() == Some(expected.dev);
    #[allow(clippy::useless_conversion)]
    let ino_ok = u64::try_from(st.st_ino).ok() == Some(expected.ino);
    rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::Directory
        && dev_ok
        && ino_ok
        && st.st_uid == expected.uid
        && st.st_uid == euid
}

#[cfg(unix)]
fn remove_dir_contents_at(dir_fd: std::os::fd::BorrowedFd<'_>) -> io::Result<()> {
    use rustix::fs::{openat, statat, unlinkat, AtFlags, Dir as RustixDir, FileType, Mode, OFlags};

    let mut names = Vec::new();
    for entry in RustixDir::read_from(dir_fd).map_err(io::Error::from)? {
        let entry = entry.map_err(io::Error::from)?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        names.push(entry.file_name().to_owned());
    }
    for name in names {
        let st = match statat(dir_fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(err) => return Err(io::Error::from(err)),
        };
        if FileType::from_raw_mode(st.st_mode) == FileType::Directory {
            let child = openat(
                dir_fd,
                name.as_c_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?;
            remove_dir_contents_at(child.as_fd())?;
            drop(child);
            match unlinkat(dir_fd, name.as_c_str(), AtFlags::REMOVEDIR) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => {}
                Err(err) => return Err(io::Error::from(err)),
            }
        } else {
            match unlinkat(dir_fd, name.as_c_str(), AtFlags::empty()) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => {}
                Err(err) => return Err(io::Error::from(err)),
            }
        }
    }
    Ok(())
}

/// Ephemeral `0700` webview scratch directory placed under a validated
/// `$XDG_RUNTIME_DIR` (tmpfs / RAM on systemd Linux) or `std::env::temp_dir()`,
/// so `tauri-runtime-wry`'s pre-initialized `WebContext` never writes
/// `WebKitCache`, `hsts-storage.sqlite`, or `storage/salt` into the real
/// `data_dir` (`INV-6`, `INV-7`).
///
/// Cleanup is parent-FD anchored (`open`/`fstat` on parent, `openat`/`statat`/
/// `unlinkat` with `O_NOFOLLOW | O_DIRECTORY` on leaf) and marks `cleaned` ONLY
/// upon confirmed removal, already-absent leaf, or definitive identity refusal,
/// so transient errors while WebKit is still tearing down retry on exit/drop.
struct EphemeralWebviewDir {
    path: PathBuf,
    #[cfg(unix)]
    parent_path: PathBuf,
    #[cfg(unix)]
    parent_identity: ParentIdentity,
    #[cfg(unix)]
    leaf_name: std::ffi::CString,
    #[cfg(unix)]
    identity: DirIdentity,
    cleaned: AtomicBool,
}

impl EphemeralWebviewDir {
    fn create() -> io::Result<Self> {
        let env_val = std::env::var_os("XDG_RUNTIME_DIR");
        let base = resolve_ephemeral_base(env_val.as_deref());
        Self::create_in(&base)
    }

    fn create_in(base: &Path) -> io::Result<Self> {
        let pid = std::process::id();
        let seq = EPHEMERAL_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();

        #[cfg(unix)]
        {
            use rustix::fs::{fstat, mkdirat, open, statat, AtFlags, FileType, Mode, OFlags};

            let parent_path = std::fs::canonicalize(base)?;
            let parent_fd = open(
                &parent_path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?;
            let parent_st = fstat(&parent_fd).map_err(io::Error::from)?;
            #[allow(clippy::useless_conversion)]
            let parent_dev = u64::try_from(parent_st.st_dev)
                .map_err(|_| io::Error::other("parent st_dev out of range"))?;
            #[allow(clippy::useless_conversion)]
            let parent_ino = u64::try_from(parent_st.st_ino)
                .map_err(|_| io::Error::other("parent st_ino out of range"))?;
            let parent_identity = ParentIdentity {
                dev: parent_dev,
                ino: parent_ino,
            };
            let euid = rustix::process::geteuid().as_raw();

            for attempt in 0..64u32 {
                let leaf_str = format!("keeper-unlock-{pid}-{seq:x}-{nonce:x}-{attempt}");
                let leaf_name = std::ffi::CString::new(leaf_str.as_bytes()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid ephemeral leaf name")
                })?;
                match mkdirat(
                    &parent_fd,
                    leaf_name.as_c_str(),
                    Mode::from_bits_truncate(0o700),
                ) {
                    Ok(()) => {
                        let st =
                            statat(&parent_fd, leaf_name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                                .map_err(io::Error::from)?;
                        if FileType::from_raw_mode(st.st_mode) != FileType::Directory
                            || st.st_uid != euid
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "created ephemeral unlock webview directory failed identity check",
                            ));
                        }
                        #[allow(clippy::useless_conversion)]
                        let leaf_dev = u64::try_from(st.st_dev)
                            .map_err(|_| io::Error::other("leaf st_dev out of range"))?;
                        #[allow(clippy::useless_conversion)]
                        let leaf_ino = u64::try_from(st.st_ino)
                            .map_err(|_| io::Error::other("leaf st_ino out of range"))?;
                        let identity = DirIdentity {
                            dev: leaf_dev,
                            ino: leaf_ino,
                            uid: st.st_uid,
                        };
                        return Ok(Self {
                            path: parent_path.join(&leaf_str),
                            parent_path,
                            parent_identity,
                            leaf_name,
                            identity,
                            cleaned: AtomicBool::new(false),
                        });
                    }
                    Err(rustix::io::Errno::EXIST) => continue,
                    Err(error) => return Err(io::Error::from(error)),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate ephemeral unlock webview directory",
            ))
        }

        #[cfg(not(unix))]
        {
            for attempt in 0..64u32 {
                let candidate =
                    base.join(format!("keeper-unlock-{pid}-{seq:x}-{nonce:x}-{attempt}"));
                match std::fs::DirBuilder::new().create(&candidate) {
                    Ok(()) => {
                        return Ok(Self {
                            path: candidate,
                            cleaned: AtomicBool::new(false),
                        });
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate ephemeral unlock webview directory",
            ))
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn cleanup(&self) {
        if self.cleaned.load(Ordering::Acquire) {
            return;
        }
        #[cfg(unix)]
        {
            use rustix::fs::{fstat, open, openat, statat, unlinkat, AtFlags, Mode, OFlags};

            let parent_fd = match open(
                &self.parent_path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(rustix::io::Errno::NOENT) => {
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
                    tracing::warn!(
                        path = %self.parent_path.display(),
                        "refusing to clean ephemeral unlock directory: parent replaced by symlink or non-directory"
                    );
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        path = %self.parent_path.display(),
                        "transient error opening ephemeral unlock parent directory; will retry"
                    );
                    return;
                }
            };

            let parent_st = match fstat(&parent_fd) {
                Ok(st) => st,
                Err(error) => {
                    tracing::warn!(%error, path = %self.parent_path.display(), "transient fstat error on ephemeral parent; will retry");
                    return;
                }
            };
            if !stat_matches_parent(&parent_st, self.parent_identity) {
                tracing::warn!(
                    path = %self.parent_path.display(),
                    "refusing to clean ephemeral unlock directory: parent (dev, ino) changed"
                );
                self.cleaned.store(true, Ordering::Release);
                return;
            }

            let euid = rustix::process::geteuid().as_raw();
            match statat(
                &parent_fd,
                self.leaf_name.as_c_str(),
                AtFlags::SYMLINK_NOFOLLOW,
            ) {
                Ok(st) => {
                    if !stat_matches_leaf(&st, self.identity, euid) {
                        tracing::warn!(
                            path = %self.path.display(),
                            "refusing to clean ephemeral unlock directory: leaf identity changed"
                        );
                        self.cleaned.store(true, Ordering::Release);
                        return;
                    }
                }
                Err(rustix::io::Errno::NOENT) => {
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "transient statat error on ephemeral leaf; will retry");
                    return;
                }
            }

            let leaf_fd = match openat(
                &parent_fd,
                self.leaf_name.as_c_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(rustix::io::Errno::NOENT) => {
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
                    tracing::warn!(
                        path = %self.path.display(),
                        "refusing to clean ephemeral unlock directory: leaf swapped for symlink or non-directory"
                    );
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "transient openat error on ephemeral leaf; will retry");
                    return;
                }
            };

            let leaf_st = match fstat(&leaf_fd) {
                Ok(st) => st,
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "transient fstat error on ephemeral leaf; will retry");
                    return;
                }
            };
            if !stat_matches_leaf(&leaf_st, self.identity, euid) {
                tracing::warn!(
                    path = %self.path.display(),
                    "refusing to clean ephemeral unlock directory: opened leaf fd identity mismatch"
                );
                self.cleaned.store(true, Ordering::Release);
                return;
            }

            if let Err(error) = remove_dir_contents_at(leaf_fd.as_fd()) {
                tracing::warn!(%error, path = %self.path.display(), "transient error emptying ephemeral unlock directory; will retry");
                return;
            }
            drop(leaf_fd);

            match statat(
                &parent_fd,
                self.leaf_name.as_c_str(),
                AtFlags::SYMLINK_NOFOLLOW,
            ) {
                Ok(st) => {
                    if !stat_matches_leaf(&st, self.identity, euid) {
                        tracing::warn!(
                            path = %self.path.display(),
                            "refusing to remove ephemeral unlock directory: leaf identity changed before unlinkat"
                        );
                        self.cleaned.store(true, Ordering::Release);
                        return;
                    }
                }
                Err(rustix::io::Errno::NOENT) => {
                    self.cleaned.store(true, Ordering::Release);
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "transient statat error before unlinkat; will retry");
                    return;
                }
            }

            match unlinkat(&parent_fd, self.leaf_name.as_c_str(), AtFlags::REMOVEDIR) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => {
                    self.cleaned.store(true, Ordering::Release);
                }
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "transient unlinkat error on ephemeral leaf; will retry");
                }
            }
        }
        #[cfg(not(unix))]
        {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => self.cleaned.store(true, Ordering::Release),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.cleaned.store(true, Ordering::Release);
                }
                Err(error) => {
                    tracing::warn!(%error, path = %self.path.display(), "transient error removing ephemeral unlock directory; will retry");
                }
            }
        }
    }
}

impl Drop for EphemeralWebviewDir {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Core state and protocol engine behind the unlock window's three IPC commands.
pub(crate) struct UnlockEngine {
    data_dir: PathBuf,
    scratch_dir: Option<Arc<EphemeralWebviewDir>>,
    build: String,
    screen: StdMutex<UnlockScreenKind>,
    handing: Mutex<Option<Handing>>,
    ctrl_out: mpsc::Sender<UnlockToCtrl>,
    waiter: StdMutex<Option<CtrlWaiter>>,
    submitting: AtomicBool,
    next_attempt: AtomicU64,
    app: StdMutex<Option<AppHandle>>,
}

struct OwnedSubmitGuard(Arc<UnlockEngine>);

impl Drop for OwnedSubmitGuard {
    fn drop(&mut self) {
        self.0.submitting.store(false, Ordering::Release);
    }
}

impl UnlockEngine {
    fn current_state(&self) -> UnlockStateVm {
        let screen = *self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        UnlockStateVm {
            screen,
            message: None,
        }
    }

    fn set_screen(&self, screen: UnlockScreenKind) {
        *self.screen.lock().unwrap_or_else(PoisonError::into_inner) = screen;
    }

    fn cleanup_scratch(&self) {
        if let Some(dir) = &self.scratch_dir {
            dir.cleanup();
        }
    }

    fn unwrap_root(&self, method: UnlockMethod, raw: &[u8]) -> Result<RootInHand, UnlockSubmitVm> {
        let refused = |outcome: UnlockOutcomeKind, msg: &str| UnlockSubmitVm {
            outcome,
            screen: UnlockScreenKind::Entry,
            message: Some(msg.to_owned()),
        };

        if raw.is_empty() || raw.len() > MAX_SECRET_BYTES {
            return Err(match method {
                UnlockMethod::Entry => refused(UnlockOutcomeKind::EntryRefused, ENTRY_REFUSED_MSG),
                UnlockMethod::Recovery => {
                    refused(UnlockOutcomeKind::RecoveryRefused, RECOVERY_REFUSED_MSG)
                }
            });
        }
        let Ok(text) = std::str::from_utf8(raw) else {
            return Err(match method {
                UnlockMethod::Entry => refused(UnlockOutcomeKind::EntryRefused, ENTRY_REFUSED_MSG),
                UnlockMethod::Recovery => {
                    refused(UnlockOutcomeKind::RecoveryRefused, RECOVERY_REFUSED_MSG)
                }
            });
        };

        let env_path = keeper_paths::protection::envelope_folder(&self.data_dir);
        let envelopes = match ReadOnlyFolder::open(&env_path) {
            Ok(folder) => folder,
            Err(_) => {
                self.set_screen(UnlockScreenKind::EnvelopeDamaged);
                return Err(UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen: UnlockScreenKind::EnvelopeDamaged,
                    message: None,
                });
            }
        };
        let latch_path = match keeper_paths::protection::latch_folder(&self.data_dir) {
            Ok(path) => path,
            Err(_) => {
                self.set_screen(UnlockScreenKind::LatchDiffers);
                return Err(UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen: UnlockScreenKind::LatchDiffers,
                    message: None,
                });
            }
        };
        let latches = match ReadOnlyFolder::open(&latch_path) {
            Ok(folder) => folder,
            Err(_) => {
                self.set_screen(UnlockScreenKind::LatchDiffers);
                return Err(UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen: UnlockScreenKind::LatchDiffers,
                    message: None,
                });
            }
        };
        let protection = Protection::new(Platform::Linux, Folders { envelopes, latches });

        let unwrapped = match method {
            UnlockMethod::Entry => {
                let entry = EntryKey::read(text)
                    .map_err(|_| refused(UnlockOutcomeKind::EntryRefused, ENTRY_REFUSED_MSG))?;
                protection.unwrap_read_only(&PersonKey::Entry(&entry))
            }
            UnlockMethod::Recovery => {
                // `vault-format §§5, 37`: whitespace trimming is permitted only
                // for `P`, never for `R`; pass the raw input straight to the parser.
                let recovery = RecoveryKey::read(text).map_err(|err| match err {
                    TextError::Sum => {
                        refused(UnlockOutcomeKind::RecoveryChecksum, RECOVERY_CHECKSUM_MSG)
                    }
                    TextError::Form => {
                        refused(UnlockOutcomeKind::RecoveryRefused, RECOVERY_REFUSED_MSG)
                    }
                })?;
                protection.unwrap_read_only(&PersonKey::Recovery(&recovery))
            }
        };

        match unwrapped {
            Ok(root) => Ok(root),
            Err(VaultError::KeyRefused) => Err(match method {
                UnlockMethod::Entry => refused(UnlockOutcomeKind::EntryRefused, ENTRY_REFUSED_MSG),
                UnlockMethod::Recovery => {
                    refused(UnlockOutcomeKind::RecoveryRefused, RECOVERY_REFUSED_MSG)
                }
            }),
            Err(error) => {
                let screen = UnlockScreenKind::from(UnlockDiag::from_vault_error(&error));
                self.set_screen(screen);
                Err(UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen,
                    message: None,
                })
            }
        }
    }

    async fn hand_over_and_wait(&self, method: UnlockMethod, root: RootInHand) -> UnlockSubmitVm {
        let mut guard = self.handing.lock().await;
        let Some(handing) = guard.as_mut() else {
            self.set_screen(UnlockScreenKind::ServiceUnavailable);
            return UnlockSubmitVm {
                outcome: UnlockOutcomeKind::Diagnostic,
                screen: UnlockScreenKind::ServiceUnavailable,
                message: None,
            };
        };

        // Arm the `keeperd` outcome waiter BEFORE sending `K` so a fast
        // `CtrlToUnlock::Opened` or `CtrlToUnlock::Failed` can never race ahead.
        let (tx, rx) = oneshot::channel();
        *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = Some(CtrlWaiter::Open(tx));

        let given = handing.give(root).await;
        match given {
            Ok(()) => {
                let attempt_id = self.next_attempt.fetch_add(1, Ordering::Relaxed);
                let _ = self
                    .ctrl_out
                    .send(UnlockToCtrl::KeyAccepted { attempt_id })
                    .await;
            }
            Err(LineError::Refused(Refusal::KeyRefused)) => {
                *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = None;
                let (outcome, msg) = match method {
                    UnlockMethod::Entry => (UnlockOutcomeKind::EntryRefused, ENTRY_REFUSED_MSG),
                    UnlockMethod::Recovery => {
                        (UnlockOutcomeKind::RecoveryRefused, RECOVERY_REFUSED_MSG)
                    }
                };
                return UnlockSubmitVm {
                    outcome,
                    screen: UnlockScreenKind::Entry,
                    message: Some(msg.to_owned()),
                };
            }
            Err(LineError::Refused(refusal)) => {
                *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = None;
                let screen = UnlockDiag::from_refusal(refusal)
                    .map(UnlockScreenKind::from)
                    .unwrap_or(UnlockScreenKind::ServiceUnavailable);
                self.set_screen(screen);
                return UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen,
                    message: None,
                };
            }
            Err(_) => {
                *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = None;
                *guard = None;
                self.set_screen(UnlockScreenKind::ServiceUnavailable);
                return UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen: UnlockScreenKind::ServiceUnavailable,
                    message: None,
                };
            }
        }
        drop(guard);

        // Wait for `keeperd` to prove DB keys, start the real window, and send
        // `Opened` (or `Failed { StoreDamaged }` after atomic rollback).
        let waited = tokio::time::timeout(std::time::Duration::from_secs(60), rx).await;
        match waited {
            Ok(Ok(WaitOutcome::Opened)) => {
                if let Some(app) = self
                    .app
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
                {
                    let scratch = self.scratch_dir.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                        if let Some(dir) = scratch {
                            dir.cleanup();
                        }
                        app.exit(0);
                    });
                }
                UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Opened,
                    screen: UnlockScreenKind::Entry,
                    message: None,
                }
            }
            Ok(Ok(WaitOutcome::Failed(diag))) => {
                // `keeper-key` renewed after rollback, so our old `Handing` is
                // no longer usable; clear it so `Check again` requests a fresh fd.
                *self.handing.lock().await = None;
                let screen = UnlockScreenKind::from(diag);
                self.set_screen(screen);
                UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen,
                    message: None,
                }
            }
            _ => {
                *self.handing.lock().await = None;
                self.set_screen(UnlockScreenKind::ServiceUnavailable);
                UnlockSubmitVm {
                    outcome: UnlockOutcomeKind::Diagnostic,
                    screen: UnlockScreenKind::ServiceUnavailable,
                    message: None,
                }
            }
        }
    }

    async fn retry(&self) -> UnlockStateVm {
        let current = *self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        let msg = match current {
            UnlockScreenKind::ServiceUnavailable => UnlockToCtrl::RetryService,
            _ => UnlockToCtrl::CheckAgain,
        };
        let (tx, rx) = oneshot::channel();
        *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = Some(CtrlWaiter::Retry(tx));
        if self.ctrl_out.send(msg).await.is_err() {
            *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = None;
            self.set_screen(UnlockScreenKind::ServiceUnavailable);
            return self.current_state();
        }
        let Ok(Ok((diag, new_fd))) =
            tokio::time::timeout(std::time::Duration::from_secs(10), rx).await
        else {
            *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = None;
            self.set_screen(UnlockScreenKind::ServiceUnavailable);
            return self.current_state();
        };

        if diag == UnlockDiag::Ready {
            if let Some(fd) = new_fd {
                match Handing::over(StdStream::from(fd), &self.build).await {
                    Ok(connected) => {
                        *self.handing.lock().await = Some(connected);
                        self.set_screen(UnlockScreenKind::Entry);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "keeper-key handshake failed after retry");
                        *self.handing.lock().await = None;
                        self.set_screen(UnlockScreenKind::ServiceUnavailable);
                    }
                }
            } else if self.handing.lock().await.is_some() {
                self.set_screen(UnlockScreenKind::Entry);
            } else {
                self.set_screen(UnlockScreenKind::ServiceUnavailable);
            }
        } else {
            *self.handing.lock().await = None;
            self.set_screen(UnlockScreenKind::from(diag));
        }
        self.current_state()
    }
}

/// Only the unlock document itself is allowed to load in the unlock webview.
pub(crate) fn navigation_allowed(url: &url::Url) -> bool {
    let path = url.path();
    if path != format!("/{UNLOCK_DOCUMENT}") {
        return false;
    }
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => {
            let host = url.host_str();
            if host == Some("tauri.localhost") {
                return true;
            }
            #[cfg(dev)]
            if matches!(host, Some("localhost" | "127.0.0.1")) {
                return true;
            }
            false
        }
        _ => false,
    }
}

#[tauri::command]
fn unlock_state(engine: State<'_, Arc<UnlockEngine>>) -> UnlockStateVm {
    engine.current_state()
}

/// Handle `unlock_submit` directly from the Tauri `Invoke` so we borrow the
/// raw bytes with zero extra clone and immediately drop `InvokeMessage`
/// (freeing its `InvokeBody::Raw` buffer) BEFORE spawning the async
/// `hand_over_and_wait` future.
///
/// Note on Tauri 2.11.5: `InvokeMessage::payload` is `pub(crate)` with only
/// read-only `payload(&self) -> &InvokeBody` exposed under `#![deny(unsafe_code)]`;
/// zero-clone synchronous unwrap followed by immediate `drop(message)` ensures
/// raw secret bytes never get duplicated on the heap and never outlive the
/// synchronous unwrap step across any `.await`.
fn handle_unlock_submit<R: tauri::Runtime>(
    invoke: tauri::ipc::Invoke<R>,
    engine: Arc<UnlockEngine>,
) {
    let tauri::ipc::Invoke {
        message, resolver, ..
    } = invoke;
    if engine.submitting.swap(true, Ordering::AcqRel) {
        drop(message);
        resolver.resolve(UnlockSubmitVm {
            outcome: UnlockOutcomeKind::Busy,
            screen: engine.current_state().screen,
            message: None,
        });
        return;
    }
    let guard = OwnedSubmitGuard(Arc::clone(&engine));

    let method = match message
        .headers()
        .get(UNLOCK_METHOD_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        Some("entry") => UnlockMethod::Entry,
        Some("recovery") => UnlockMethod::Recovery,
        _ => {
            drop(message);
            drop(guard);
            resolver.resolve(UnlockSubmitVm {
                outcome: UnlockOutcomeKind::EntryRefused,
                screen: engine.current_state().screen,
                message: Some(ENTRY_REFUSED_MSG.to_owned()),
            });
            return;
        }
    };

    let tauri::ipc::InvokeBody::Raw(borrowed) = message.payload() else {
        drop(message);
        drop(guard);
        let (outcome, msg) = match method {
            UnlockMethod::Entry => (UnlockOutcomeKind::EntryRefused, ENTRY_REFUSED_MSG),
            UnlockMethod::Recovery => (UnlockOutcomeKind::RecoveryRefused, RECOVERY_REFUSED_MSG),
        };
        resolver.resolve(UnlockSubmitVm {
            outcome,
            screen: engine.current_state().screen,
            message: Some(msg.to_owned()),
        });
        return;
    };

    let unwrapped = engine.unwrap_root(method, borrowed);
    // Drop `InvokeMessage` immediately after synchronous unwrap so raw secret
    // bytes never survive into the async `hand_over_and_wait` task.
    drop(message);

    let root = match unwrapped {
        Ok(root) => root,
        Err(reply) => {
            drop(guard);
            tracing::info!(
                outcome = ?reply.outcome,
                screen = ?reply.screen,
                "unlock.submit"
            );
            resolver.resolve(reply);
            return;
        }
    };

    resolver.respond_async(async move {
        let _guard = guard;
        let reply = engine.hand_over_and_wait(method, root).await;
        tracing::info!(
            outcome = ?reply.outcome,
            screen = ?reply.screen,
            "unlock.submit"
        );
        Ok(reply)
    });
}

#[tauri::command]
async fn unlock_retry(engine: State<'_, Arc<UnlockEngine>>) -> Result<UnlockStateVm, String> {
    let state = engine.retry().await;
    tracing::info!(screen = ?state.screen, "unlock.retry");
    Ok(state)
}

/// Supplies the concrete `Invoke<Wry>` signature so `tauri::generate_handler!`'s
/// closure infers `R = tauri::Wry` when wrapped inside our custom `.invoke_handler`.
#[inline]
fn dispatch_standard(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
    #[inline]
    fn run_handler<F>(handler: F, invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool
    where
        F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool,
    {
        handler(invoke)
    }
    run_handler(tauri::generate_handler![unlock_state, unlock_retry], invoke)
}

/// Entry point called directly from `main.rs` before `lib.rs::run_with`.
pub fn run(adopted: crate::shell_fd::AdoptedUnlock) -> i32 {
    use keeper_core::platform::Platform as _;

    // Minimal stderr-only logger: zero disk logs, zero secret fields.
    let subscriber = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);

    // Harden process defensively (`RLIMIT_CORE=0`, `PR_SET_DUMPABLE=0`).
    if let Err(error) = crate::shell_fd::harden_process() {
        tracing::error!(%error, "unlock window could not disable core dumps");
        return 1;
    }

    // Lock SQLite and sealed files before touching anything else: zero stores
    // can ever open in this process.
    let Ok(data_dir) = crate::ipc::DesktopPlatform.data_dir() else {
        tracing::error!("unlock window could not resolve data directory");
        return 1;
    };
    let device = keeper_keyed::Device::new(&data_dir, keeper_daemon::state::CORE).with_store_scan();
    match keeper_keyed::begin().and_then(|untold| untold.without_a_key(&[device])) {
        Ok(keeper_keyed::Standing::Nothing) => {
            tracing::error!("unlock window started on unprotected data directory; refusing");
            return 1;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!(%error, "unlock window could not lock SQLite");
            return 1;
        }
    }
    keeper_ports::sealed::install_side(Arc::new(keeper_sealed::SealedPort::locked()));

    let build = option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned();

    // Perform initial control handshake and `Handing::over` on Tauri's single
    // live Tokio runtime (`tauri::async_runtime::block_on`) BEFORE showing the
    // window so `Handing`'s `UnixStream` + `Peer` `AsyncFd` stay bound to a
    // live reactor for subsequent `handing.give(...)` calls (Bloker 1).
    let std_ctrl = StdStream::from(adopted.ctrl);
    if let Err(error) = std_ctrl.set_nonblocking(true) {
        tracing::error!(%error, "unlock control socket failed set_nonblocking");
        return 1;
    }

    let (ctrl, ctrl_reader, initial_screen, initial_handing) =
        tauri::async_runtime::block_on(async move {
            let ctrl = match UnixStream::from_std(std_ctrl) {
                Ok(stream) => stream,
                Err(error) => {
                    tracing::error!(%error, "unlock control stream failed");
                    return (
                        None,
                        CtrlReader::default(),
                        UnlockScreenKind::ServiceUnavailable,
                        None,
                    );
                }
            };
            let mut ctrl_reader = CtrlReader::default();
            let initial_diag = match tokio::time::timeout(
                std::time::Duration::from_secs(5),
                ctrl_reader.recv::<CtrlToUnlock>(&ctrl),
            )
            .await
            {
                Ok(Ok(Some((CtrlToUnlock::State { diag, .. }, _)))) => diag,
                Ok(Ok(Some(_))) => {
                    tracing::error!("unlock control handshake received unexpected initial message");
                    return (
                        None,
                        ctrl_reader,
                        UnlockScreenKind::ServiceUnavailable,
                        None,
                    );
                }
                Ok(Ok(None)) => {
                    tracing::error!("unlock control socket closed before initial state");
                    return (
                        None,
                        ctrl_reader,
                        UnlockScreenKind::ServiceUnavailable,
                        None,
                    );
                }
                Ok(Err(error)) => {
                    tracing::error!(%error, "unlock control handshake read failed");
                    return (
                        None,
                        ctrl_reader,
                        UnlockScreenKind::ServiceUnavailable,
                        None,
                    );
                }
                Err(_) => {
                    tracing::error!("unlock control handshake timed out; closing control stream");
                    return (
                        None,
                        ctrl_reader,
                        UnlockScreenKind::ServiceUnavailable,
                        None,
                    );
                }
            };
            let (screen, handing) = if initial_diag == UnlockDiag::Ready {
                if let Some(key_fd) = adopted.key_fd {
                    match Handing::over(StdStream::from(key_fd), &build).await {
                        Ok(handing) => (UnlockScreenKind::Entry, Some(handing)),
                        Err(error) => {
                            tracing::warn!(%error, "keeper-key handshake failed at unlock start");
                            (UnlockScreenKind::ServiceUnavailable, None)
                        }
                    }
                } else {
                    (UnlockScreenKind::ServiceUnavailable, None)
                }
            } else {
                (UnlockScreenKind::from(initial_diag), None)
            };
            (Some(ctrl), ctrl_reader, screen, handing)
        });

    let Some(ctrl) = ctrl else {
        return 1;
    };
    let mut ctrl_reader = ctrl_reader;

    let scratch_dir = match EphemeralWebviewDir::create() {
        Ok(dir) => Arc::new(dir),
        Err(error) => {
            tracing::error!(%error, "unlock window could not allocate ephemeral webview scratch dir");
            return 1;
        }
    };

    let (ctrl_out_tx, mut ctrl_out_rx) = mpsc::channel::<UnlockToCtrl>(8);
    let engine = Arc::new(UnlockEngine {
        data_dir,
        scratch_dir: Some(Arc::clone(&scratch_dir)),
        build: option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned(),
        screen: StdMutex::new(initial_screen),
        handing: Mutex::new(initial_handing),
        ctrl_out: ctrl_out_tx,
        waiter: StdMutex::new(None),
        submitting: AtomicBool::new(false),
        next_attempt: AtomicU64::new(1),
        app: StdMutex::new(None),
    });

    // Clear all static windows from `tauri.conf.json` so neither `"main"` nor
    // `"quick-capture"` is ever created in `unlock_mode`.
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();

    let engine_setup = Arc::clone(&engine);
    let engine_invoke = Arc::clone(&engine);
    let builder = tauri::Builder::default().manage(engine);

    #[cfg(debug_assertions)]
    let builder = builder.on_page_load(|webview, payload| {
        if webview.label() != UNLOCK_WINDOW_LABEL
            || payload.event() != tauri::webview::PageLoadEvent::Finished
        {
            return;
        }
        if let Some(signal_path) = std::env::var_os("KEEPER_TEST_UNLOCK_CLOSE_ON_SIGNAL") {
            let close_signal = PathBuf::from(signal_path);
            let close_win = webview.clone();
            tauri::async_runtime::spawn(async move {
                for _ in 0..400u32 {
                    if close_signal.exists() {
                        tracing::warn!("debug build closes unlock window via ordinary close()");
                        let _ = close_win.window().close();
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            });
        }
        let Some(path) = std::env::var_os("KEEPER_TEST_UNLOCK_SCRIPT") else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(script) => {
                tracing::warn!("debug build evaluates KEEPER_TEST_UNLOCK_SCRIPT in unlock window");
                if let Err(error) = webview.eval(script) {
                    tracing::warn!(%error, "KEEPER_TEST_UNLOCK_SCRIPT failed");
                }
            }
            Err(error) => tracing::warn!(%error, "KEEPER_TEST_UNLOCK_SCRIPT unreadable"),
        }
    });

    let app = builder
        .invoke_handler(move |invoke: tauri::ipc::Invoke<tauri::Wry>| {
            if invoke.message.command() == "unlock_submit" {
                handle_unlock_submit(invoke, Arc::clone(&engine_invoke));
                true
            } else {
                dispatch_standard(invoke)
            }
        })
        .setup(move |app| {
            *engine_setup
                .app
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(app.handle().clone());

            // One single ephemeral webview window (`incognito(true)` ->
            // WebKitGTK `WebContext::new_ephemeral()`, plus a private `0700`
            // runtime/tmpfs `data_directory` so `tauri-runtime-wry`'s
            // pre-initialized WebContext never writes cache/HSTS files into
            // `data_dir`).
            let mut win_builder = tauri::WebviewWindowBuilder::new(
                app,
                UNLOCK_WINDOW_LABEL,
                tauri::WebviewUrl::App(UNLOCK_DOCUMENT.into()),
            )
            .title("Unlock keeper")
            .inner_size(460.0, 520.0)
            .resizable(false)
            .center()
            .incognito(true)
            .on_navigation(navigation_allowed);
            if let Some(dir) = &engine_setup.scratch_dir {
                win_builder = win_builder.data_directory(dir.path().to_path_buf());
            }
            if let Err(error) = win_builder.build() {
                engine_setup.cleanup_scratch();
                return Err(error.into());
            }

            tracing::info!(screen = ?initial_screen, "unlock.ready");

            let handle = app.handle().clone();
            let engine_bg = Arc::clone(&engine_setup);
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::select! {
                        maybe_out = ctrl_out_rx.recv() => {
                            let Some(msg) = maybe_out else { break };
                            if let Err(error) = send_ctrl(&ctrl, &msg, None).await {
                                tracing::warn!(%error, "unlock control write failed; exiting unlock window");
                                engine_bg.cleanup_scratch();
                                handle.exit(1);
                                break;
                            }
                        }
                        inbound = ctrl_reader.recv::<CtrlToUnlock>(&ctrl) => {
                            match inbound {
                                Ok(Some((CtrlToUnlock::Focus, _))) => {
                                    if let Some(win) = handle.get_webview_window(UNLOCK_WINDOW_LABEL) {
                                        let _ = win.unminimize();
                                        let _ = win.show();
                                        let _ = win.set_focus();
                                    }
                                }
                                Ok(Some((CtrlToUnlock::Opened, _))) => {
                                    let waiter = engine_bg
                                        .waiter
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .take();
                                    match waiter {
                                        Some(CtrlWaiter::Open(tx)) => {
                                            let _ = tx.send(WaitOutcome::Opened);
                                        }
                                        _ => {
                                            engine_bg.cleanup_scratch();
                                            handle.exit(0);
                                        }
                                    }
                                    break;
                                }
                                Ok(Some((CtrlToUnlock::Failed { diag }, _))) => {
                                    let waiter = engine_bg
                                        .waiter
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .take();
                                    match waiter {
                                        Some(CtrlWaiter::Open(tx)) => {
                                            let _ = tx.send(WaitOutcome::Failed(diag));
                                        }
                                        _ => engine_bg.set_screen(UnlockScreenKind::from(diag)),
                                    }
                                }
                                Ok(Some((CtrlToUnlock::State { diag, .. }, opt_fd))) => {
                                    let waiter = engine_bg
                                        .waiter
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .take();
                                    if let Some(CtrlWaiter::Retry(tx)) = waiter {
                                        let _ = tx.send((diag, opt_fd));
                                    } else {
                                        engine_bg.set_screen(UnlockScreenKind::from(diag));
                                    }
                                }
                                Ok(Some((CtrlToUnlock::Close, _))) | Ok(None) | Err(_) => {
                                    let waiter = engine_bg
                                        .waiter
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .take();
                                    if let Some(CtrlWaiter::Open(tx)) = waiter {
                                        let _ = tx.send(WaitOutcome::Closed);
                                    }
                                    engine_bg.cleanup_scratch();
                                    handle.exit(0);
                                    break;
                                }
                            }
                        }
                    }
                }
            });
            Ok(())
        })
        .build(context);

    let exit_code = match app {
        Ok(app) => {
            let scratch_run = Arc::clone(&scratch_dir);
            app.run_return(move |_handle, event| {
                if matches!(event, tauri::RunEvent::Exit) {
                    scratch_run.cleanup();
                }
            })
        }
        Err(error) => {
            scratch_dir.cleanup();
            tracing::error!(%error, "unlock window failed to start");
            1
        }
    };
    scratch_dir.cleanup();
    exit_code
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn navigation_allows_only_unlock_html() {
        assert!(navigation_allowed(
            &url::Url::parse("tauri://localhost/unlock.html").unwrap()
        ));
        assert!(navigation_allowed(
            &url::Url::parse("http://tauri.localhost/unlock.html").unwrap()
        ));
        assert!(navigation_allowed(
            &url::Url::parse("https://tauri.localhost/unlock.html").unwrap()
        ));
        for forbidden in [
            "tauri://localhost/index.html",
            "tauri://localhost/journey.html",
            "https://example.com/unlock.html",
            "file:///etc/passwd",
            "data:text/html,hi",
            "javascript:alert(1)",
        ] {
            assert!(
                !navigation_allowed(&url::Url::parse(forbidden).unwrap()),
                "{forbidden}"
            );
        }
    }

    #[test]
    fn unwrap_root_distinguishes_checksum_from_form_and_writes_zero_bytes() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let env_dir = keeper_paths::protection::envelope_folder(&data_dir);
        let latch_dir = keeper_paths::protection::latch_folder(&data_dir).unwrap();
        for dir in [&env_dir, &latch_dir] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut prot = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&env_dir).unwrap(),
                latches: Dir::open(&latch_dir).unwrap(),
            },
        );
        let entry = EntryKey::generate().unwrap();
        let recovery = RecoveryKey::generate().unwrap();
        let unlocked = prot.create(&entry, &recovery, false).unwrap();
        let env_before = std::fs::read(env_dir.join("envelope")).unwrap();
        let latch_before = std::fs::read(latch_dir.join("latch")).unwrap();

        let (tx, _rx) = mpsc::channel(1);
        let engine = UnlockEngine {
            data_dir: data_dir.clone(),
            scratch_dir: None,
            build: "test".to_owned(),
            screen: StdMutex::new(UnlockScreenKind::Entry),
            handing: Mutex::new(None),
            ctrl_out: tx,
            waiter: StdMutex::new(None),
            submitting: AtomicBool::new(false),
            next_attempt: AtomicU64::new(1),
            app: StdMutex::new(None),
        };

        // 1. Valid P and R unwrap cleanly.
        let p_text = entry.text();
        let k_p = engine
            .unwrap_root(UnlockMethod::Entry, p_text.as_bytes())
            .unwrap();
        assert!(unlocked.vault.holds(&k_p));

        let r_text = recovery.text();
        let k_r = engine
            .unwrap_root(UnlockMethod::Recovery, r_text.as_bytes())
            .unwrap();
        assert!(unlocked.vault.holds(&k_r));

        // 2. Wrong P -> EntryRefused.
        let wrong_p = EntryKey::generate().unwrap().text();
        let err = engine
            .unwrap_root(UnlockMethod::Entry, wrong_p.as_bytes())
            .err()
            .unwrap();
        assert_eq!(err.outcome, UnlockOutcomeKind::EntryRefused);
        assert_eq!(err.message.as_deref(), Some(ENTRY_REFUSED_MSG));

        // 3. Misspelt R (1 character flipped -> bad checksum) -> RecoveryChecksum (Q4 Option A).
        let mut bad_r = r_text.as_bytes().to_vec();
        bad_r[0] = if bad_r[0] == b'A' { b'B' } else { b'A' };
        let err = engine
            .unwrap_root(UnlockMethod::Recovery, &bad_r)
            .err()
            .unwrap();
        assert_eq!(err.outcome, UnlockOutcomeKind::RecoveryChecksum);
        assert_eq!(err.message.as_deref(), Some(RECOVERY_CHECKSUM_MSG));

        // 4. Malformed R (wrong length) and valid-checksum wrong R -> RecoveryRefused (screen 52).
        let err = engine
            .unwrap_root(UnlockMethod::Recovery, b"NOT-A-VALID-KEY")
            .err()
            .unwrap();
        assert_eq!(err.outcome, UnlockOutcomeKind::RecoveryRefused);
        assert_eq!(err.message.as_deref(), Some(RECOVERY_REFUSED_MSG));

        let wrong_r = RecoveryKey::generate().unwrap().text();
        let err = engine
            .unwrap_root(UnlockMethod::Recovery, wrong_r.as_bytes())
            .err()
            .unwrap();
        assert_eq!(err.outcome, UnlockOutcomeKind::RecoveryRefused);
        assert_eq!(err.message.as_deref(), Some(RECOVERY_REFUSED_MSG));

        // 4b. `vault-format §§5, 37`: whitespace around `R` is NEVER trimmed and
        // is refused without touching a single byte on disk.
        for padded in [format!(" {}", *r_text), format!("{} ", *r_text)] {
            let err = engine
                .unwrap_root(UnlockMethod::Recovery, padded.as_bytes())
                .err()
                .unwrap();
            assert_eq!(err.outcome, UnlockOutcomeKind::RecoveryRefused);
            assert_eq!(err.message.as_deref(), Some(RECOVERY_REFUSED_MSG));
        }
        assert_eq!(std::fs::read(env_dir.join("envelope")).unwrap(), env_before);
        assert_eq!(
            std::fs::read(latch_dir.join("latch")).unwrap(),
            latch_before
        );

        // 5. Missing latch directory still unwraps read-only with 0 disk mutations.
        std::fs::remove_dir_all(&latch_dir).unwrap();
        let k_missing_latch = engine
            .unwrap_root(UnlockMethod::Entry, p_text.as_bytes())
            .unwrap();
        assert!(unlocked.vault.holds(&k_missing_latch));
        assert!(
            !latch_dir.exists(),
            "unwrap_read_only must not recreate missing latch directory"
        );
        assert_eq!(std::fs::read(env_dir.join("envelope")).unwrap(), env_before);
        std::fs::create_dir_all(&latch_dir).unwrap();
        std::fs::set_permissions(&latch_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(latch_dir.join("latch"), &latch_before).unwrap();
    }

    #[test]
    fn ephemeral_base_rejects_invalid_xdg_runtime_dir_and_accepts_valid_0700() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let fallback = std::env::temp_dir();
        let tmp = tempfile::tempdir().unwrap();

        // 1. Missing, root ("/"), or relative $XDG_RUNTIME_DIR -> falls back to temp_dir.
        assert_eq!(resolve_ephemeral_base(None), fallback);
        assert_eq!(resolve_ephemeral_base(Some(OsStr::new("/"))), fallback);
        assert_eq!(resolve_ephemeral_base(Some(OsStr::new("///"))), fallback);
        assert_eq!(
            resolve_ephemeral_base(Some(OsStr::new("relative/runtime"))),
            fallback
        );

        // 2. Permissive modes (0777, 0755, 01700) -> rejected.
        for (name, mode) in [
            ("open777", 0o777),
            ("group755", 0o755),
            ("sticky1700", 0o1700),
        ] {
            let dir = tmp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                resolve_ephemeral_base(Some(dir.as_os_str())),
                fallback,
                "mode {mode:o} must be rejected"
            );
        }

        // 3. Regular file with mode 0700 -> rejected.
        let file = tmp.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(resolve_ephemeral_base(Some(file.as_os_str())), fallback);

        // 4. Valid absolute 0700 directory owned by current euid -> accepted
        //    (both with and without a trailing slash, normalized cleanly).
        let good = tmp.path().join("good-runtime");
        std::fs::create_dir(&good).unwrap();
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(resolve_ephemeral_base(Some(good.as_os_str())), good);
        let good_with_slash = format!("{}/", good.display());
        assert_eq!(
            resolve_ephemeral_base(Some(OsStr::new(&good_with_slash))),
            good
        );

        // 5. Symlink pointing to the valid 0700 directory -> rejected BOTH
        //    without and with trailing slashes (must never traverse symlink!).
        let link = tmp.path().join("runtime-link");
        symlink(&good, &link).unwrap();
        assert_eq!(resolve_ephemeral_base(Some(link.as_os_str())), fallback);
        let link_with_slash = format!("{}/", link.display());
        assert_eq!(
            resolve_ephemeral_base(Some(OsStr::new(&link_with_slash))),
            fallback,
            "trailing-slash symlink must not traverse into target"
        );
        let link_with_slashes = format!("{}///", link.display());
        assert_eq!(
            resolve_ephemeral_base(Some(OsStr::new(&link_with_slashes))),
            fallback
        );
    }

    #[test]
    fn ephemeral_cleanup_refuses_swapped_leaf_retries_transient_and_is_idempotent() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("run");
        std::fs::create_dir(&base).unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();

        // 1. Normal cleanup deletes nested subdirs/files and removes leaf via
        //    parent-FD `unlinkat`, WITHOUT following an internal symlink.
        let outside = tmp.path().join("outside-target");
        std::fs::create_dir(&outside).unwrap();
        let outside_sentinel = outside.join("keep.txt");
        std::fs::write(&outside_sentinel, b"must survive").unwrap();

        let dir1 = EphemeralWebviewDir::create_in(&base).unwrap();
        let leaf1 = dir1.path().to_path_buf();
        std::fs::create_dir_all(leaf1.join("WebKitCache/Version 17")).unwrap();
        std::fs::write(leaf1.join("WebKitCache/Version 17/salt"), b"s").unwrap();
        symlink(&outside, leaf1.join("evil-link")).unwrap();

        dir1.cleanup();
        assert!(!leaf1.exists(), "owned leaf should be removed");
        assert!(
            outside_sentinel.is_file(),
            "internal symlink target must never be traversed or deleted"
        );

        // 2. Idempotent cleanup / Drop: recreating another directory at the
        //    already-cleaned path must NOT be deleted when `dir1` is dropped.
        std::fs::create_dir(&leaf1).unwrap();
        let reused_sentinel = leaf1.join("new-owner.txt");
        std::fs::write(&reused_sentinel, b"stay").unwrap();
        drop(dir1);
        assert!(
            reused_sentinel.is_file(),
            "Drop after cleanup() must never re-resolve or delete a reused path"
        );
        std::fs::remove_dir_all(&leaf1).unwrap();

        // 3. Transient failure retry: if a nested directory temporarily blocks
        //    removal (e.g. WebKit still active / read-only subdir), `cleanup()`
        //    must NOT permanently latch `cleaned = true`, so a subsequent
        //    `cleanup()` / `Drop` retries and removes the leaf cleanly.
        let dir_retry = EphemeralWebviewDir::create_in(&base).unwrap();
        let leaf_retry = dir_retry.path().to_path_buf();
        let busy_sub = leaf_retry.join("busy-sub");
        std::fs::create_dir(&busy_sub).unwrap();
        std::fs::write(busy_sub.join("in-flight.tmp"), b"busy").unwrap();
        std::fs::set_permissions(&busy_sub, std::fs::Permissions::from_mode(0o500)).unwrap();

        dir_retry.cleanup();
        assert!(
            leaf_retry.exists(),
            "leaf should remain after transient EACCES on busy subdir"
        );

        // Clear the transient blocker and retry cleanup.
        std::fs::set_permissions(&busy_sub, std::fs::Permissions::from_mode(0o700)).unwrap();
        dir_retry.cleanup();
        assert!(
            !leaf_retry.exists(),
            "second cleanup() must retry after transient error and remove the leaf"
        );
        // Once succeeded, `cleaned` is latched so recreating at the path stays safe.
        std::fs::create_dir(&leaf_retry).unwrap();
        let post_retry_sentinel = leaf_retry.join("reused-after-retry.txt");
        std::fs::write(&post_retry_sentinel, b"stay").unwrap();
        drop(dir_retry);
        assert!(post_retry_sentinel.is_file());
        std::fs::remove_dir_all(&leaf_retry).unwrap();

        // 4. Swapped directory identity ((dev, ino) changed under parent-FD):
        //    cleanup refuses and latches `cleaned = true` so Drop also refuses.
        let dir2 = EphemeralWebviewDir::create_in(&base).unwrap();
        let leaf2 = dir2.path().to_path_buf();
        let moved_away = tmp.path().join("moved-orig");
        std::fs::rename(&leaf2, &moved_away).unwrap();
        std::fs::create_dir(&leaf2).unwrap();
        let swapped_sentinel = leaf2.join("victim.txt");
        std::fs::write(&swapped_sentinel, b"do not delete").unwrap();

        dir2.cleanup();
        drop(dir2);
        assert!(
            swapped_sentinel.is_file(),
            "cleanup must refuse to delete a directory whose (dev, ino) changed"
        );
        std::fs::remove_dir_all(&leaf2).unwrap();
        std::fs::remove_dir_all(&moved_away).unwrap();

        // 5. Leaf replaced by a symlink under parent-FD: cleanup refuses and
        //    leaves both symlink and outside target intact.
        let dir3 = EphemeralWebviewDir::create_in(&base).unwrap();
        let leaf3 = dir3.path().to_path_buf();
        std::fs::remove_dir(&leaf3).unwrap();
        symlink(&outside, &leaf3).unwrap();

        dir3.cleanup();
        assert!(
            outside_sentinel.is_file(),
            "cleanup must refuse to follow a swapped leaf symlink"
        );
        assert!(
            std::fs::symlink_metadata(&leaf3).is_ok(),
            "swapped leaf symlink must be left untouched"
        );
        std::fs::remove_file(&leaf3).unwrap();
    }
}
