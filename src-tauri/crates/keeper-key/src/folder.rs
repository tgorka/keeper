//! One closed `gocryptfs` folder owned by `keeper-key` (AD-5, AD-12, AD-17,
//! AD-24, `research/spike-folder-and-restart.md`).
//!
//! - Switched off unless `<data_dir>/protection/folder.json` exists.
//! - Bare mount point stays `0000` at rest and holds only `.keeper-closed`;
//!   empty `{}` or any extra entry refuses the mount (`E02-REQ-10, 11`).
//!   Bare-folder verification uses mode `0400` (read without search `x`) so
//!   concurrent lookups never observe `ENOENT` outside the mount window.
//! - Mounting opens the bare folder with `O_PATH`, raises it to `0300` only
//!   around `fusermount3` (`_FUSE_COMMFD` + `SCM_RIGHTS`), verifies `.keeper-closed`
//!   ownership inside that window, and restores & verifies `0000` on the
//!   covered fd BEFORE any async error cleanup or starting `gocryptfs` on
//!   `/dev/fd/N`.
//! - The `gocryptfs` binary is staged into the validated `0700`
//!   `RuntimeDirectory` as mode `0111` (execute-only, `dumpable = 0` across
//!   `execve`) FIRST, and `--version` (`>= 2.7.0`, `Q-9`) is checked on that
//!   exact staged binary to eliminate TOCTOU (`E02-REQ-08`).
//! - Password (`FolderPassword::line()`) goes through piped stdin alone and is
//!   wiped immediately (`INV-3`). Child `stderr` is drained immediately after
//!   spawn and never copied verbatim into logs. Zero `unsafe` code.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::future::Future;
use std::io::{self, IoSliceMut, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use command_fds::CommandFdExt as _;
use keeper_paths::protection::{folder_config, hidden_dir, real, BARE_SENTINEL, PAIR_MARKER};
use keeper_vault::FolderPassword;
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, StatFs};
use rustix::io::Errno;
use rustix::net::{
    recvmsg, socketpair, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags,
    ReturnFlags, SocketFlags, SocketType,
};
use rustix::process::{geteuid, kill_process, Pid, Signal};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, Interest};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{sleep, timeout, timeout_at, Instant};

use crate::durability;

const CONFIG_VERSION: u8 = 1;
const MOST_CONFIG: usize = 16 * 1024;
const SENTINEL_TEXT: &[u8] = b"keeper's closed folder is locked; do not put files here\n";
const MIN_GOCRYPTFS: (u64, u64, u64) = (2, 7, 0);
const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;
pub(crate) const FUSE_FS_TYPE: &str = "fuse.gocryptfs";
pub(crate) const FUSE_FSNAME: &str = "keeper-folder";
const MOUNT_READY: Duration = Duration::from_secs(15);
const UNMOUNT_GRACE: Duration = Duration::from_secs(5);
const UNMOUNT_POLL: Duration = Duration::from_millis(200);
const CHILD_WAIT: Duration = Duration::from_secs(3);
const HELPER_WAIT: Duration = Duration::from_secs(5);
const FUSE_COMM_WAIT: Duration = Duration::from_secs(10);
const CTL_NAME: &str = "gocryptfs.ctl";
const EXEC_COPY_NAME: &str = "gocryptfs";
const EXEC_STAGE_NAME: &str = "gocryptfs-stage";
const EXEC_SRC_NAME: &str = "gocryptfs.src";

/// Plain non-secret folder layout descriptor stored at
/// `<data_dir>/protection/folder.json`. Never holds keys or `folder_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderConfig {
    pub version: u8,
    pub mount_point: PathBuf,
    pub cipher_dir: PathBuf,
}

impl FolderConfig {
    /// Reads `<real(data_dir)>/protection/folder.json`, returning `Ok(None)`
    /// when absent (closed folder switched off).
    pub fn load(data_dir: &Path) -> Result<Option<Self>, FolderError> {
        let real_data = real(data_dir)?;
        let path = folder_config(&real_data);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match rfs::open(&path, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::NOTDIR) => return Ok(None),
            Err(err) => return Err(FolderError::Config(err.to_string())),
        };
        let stat = rfs::fstat(&fd)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(FolderError::Config(
                "folder.json is not a regular file".into(),
            ));
        }
        if stat.st_uid != geteuid().as_raw() {
            return Err(FolderError::Config(
                "folder.json is not owned by this user".into(),
            ));
        }
        let mut bytes = Vec::new();
        {
            use std::io::Read as _;
            File::from(fd)
                .take((MOST_CONFIG + 1) as u64)
                .read_to_end(&mut bytes)?;
        }
        if bytes.len() > MOST_CONFIG {
            return Err(FolderError::Config("folder.json is too large".into()));
        }
        let config: Self =
            serde_json::from_slice(&bytes).map_err(|err| FolderError::Config(err.to_string()))?;
        config.validate(&real_data)?;
        Ok(Some(config))
    }

    /// Validates path invariants (strict canonical byte spelling with no
    /// trailing `/`, `//`, `/.`, `/..`, distinct, non-nesting, disjoint from
    /// `real_data`, symlink-free parent and target).
    pub fn validate(&self, real_data: &Path) -> Result<(), FolderError> {
        if self.version != CONFIG_VERSION {
            return Err(FolderError::Config(format!(
                "unsupported folder.json version {}",
                self.version
            )));
        }
        for (label, path) in [
            ("mount_point", &self.mount_point),
            ("cipher_dir", &self.cipher_dir),
        ] {
            if !is_clean_absolute(path) {
                return Err(FolderError::Config(format!(
                    "{label} must be a canonical absolute path with no trailing slash or dot segments"
                )));
            }
        }
        if overlaps(&self.mount_point, &self.cipher_dir) {
            return Err(FolderError::Config(
                "mount_point and cipher_dir must be distinct and non-nesting".into(),
            ));
        }
        if overlaps(&self.mount_point, real_data) || overlaps(&self.cipher_dir, real_data) {
            return Err(FolderError::Config(
                "mount_point and cipher_dir must not overlap the data directory".into(),
            ));
        }
        for (label, path) in [
            ("mount_point", &self.mount_point),
            ("cipher_dir", &self.cipher_dir),
        ] {
            let parent = path
                .parent()
                .ok_or_else(|| FolderError::Config(format!("{label} has no parent")))?;
            let real_parent = real(parent)
                .map_err(|err| FolderError::Config(format!("{label} parent: {err}")))?;
            if real_parent != parent {
                return Err(FolderError::Config(format!(
                    "{label} traverses a symbolic link"
                )));
            }
            if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
                return Err(FolderError::Config(format!(
                    "{label} must not be a symbolic link"
                )));
            }
        }
        Ok(())
    }

    /// Writes `folder.json` atomically inside `<real(data_dir)>/protection/`
    /// (setup / test helper only).
    pub fn write(&self, data_dir: &Path) -> Result<(), FolderError> {
        let real_data = real(data_dir)?;
        self.validate(&real_data)?;
        let path = folder_config(&real_data);
        let parent = path
            .parent()
            .ok_or_else(|| FolderError::Config("no protection folder".into()))?;
        let bytes =
            serde_json::to_vec_pretty(self).map_err(|err| FolderError::Config(err.to_string()))?;
        let tmp = parent.join("folder-config-stage");
        let _ = fs::remove_file(&tmp);
        {
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut file = File::from(rfs::open(&tmp, flags, Mode::RUSR | Mode::WUSR)?);
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        let dir_fd = rfs::open(
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        File::from(dir_fd).sync_all()?;
        Ok(())
    }
}

/// Checks raw path bytes so non-canonical spellings like trailing `/`, `//`,
/// `/.`, and `/..` (which `Path::components()` normalizes away) are refused
/// before any `/proc/self/mountinfo` comparison or `lstat` check.
pub(crate) fn is_clean_absolute(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() <= 1 || bytes[0] != b'/' || bytes.contains(&0) {
        return false;
    }
    for segment in bytes[1..].split(|&b| b == b'/') {
        if segment.is_empty() || segment == b"." || segment == b".." {
            return false;
        }
    }
    true
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn is_fuse_magic(stat: &StatFs) -> bool {
    u64::try_from(stat.f_type).ok() == Some(FUSE_SUPER_MAGIC)
}

/// Why a closed-folder operation failed.
#[derive(Debug, thiserror::Error)]
pub enum FolderError {
    #[error("closed folder configuration is invalid: {0}")]
    Config(String),
    #[error("bare folder holds unexpected files; refusing to mount over it")]
    BareFolderNotEmpty,
    #[error("bare folder is missing its closed sentinel or is damaged: {0}")]
    BareFolderDamaged(String),
    #[error("mount point is already mounted")]
    AlreadyMounted,
    #[error("gocryptfs 2.7.0 or newer is required (found: {found})")]
    GocryptfsTooOld { found: String },
    #[error("required tool is missing: {0}")]
    MissingTool(String),
    #[error("no valid runtime directory available for staging non-dumpable gocryptfs: {0}")]
    InvalidRuntimeDir(String),
    #[error("closed folder mount failed: {0}")]
    MountFailed(String),
    #[error("closed folder unmount failed: {0}")]
    UnmountFailed(String),
    #[error("bare folder could not be locked back to 0000: {0}")]
    RelockFailed(String),
    #[error("closed folder I/O failed: {0}")]
    Io(#[from] io::Error),
}

impl FolderError {
    /// True when teardown, unmount, or restoring `0000` on the bare folder
    /// could not be positively confirmed; callers must NEVER answer
    /// `Tell::Done` for a lock or stay silently in `State::Locked`.
    pub(crate) fn is_teardown_failure(&self) -> bool {
        matches!(self, Self::UnmountFailed(_) | Self::RelockFailed(_))
    }
}

impl From<Errno> for FolderError {
    fn from(errno: Errno) -> Self {
        Self::Io(errno.into())
    }
}

/// Whether `mount_point` currently has no mount, a live mount (including
/// foreign/bind/nested mounts), or a single keeper-owned dead FUSE mount
/// (`ENOTCONN` only), carrying the observed `mount_id` so subsequent lazy
/// unmount pins that exact mount instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountStatus {
    None,
    Live,
    Dead(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MountEntry {
    pub mount_id: u64,
    pub mount_root: Vec<u8>,
    pub mount_point: Vec<u8>,
    pub fs_type: String,
    pub source: String,
}

impl MountEntry {
    /// Matches ONLY a root mount (`mount_root == "/"`) created by `keeper-key`
    /// (`fuse.gocryptfs` with `fsname=keeper-folder`), rejecting foreign FUSE
    /// mounts, bind mounts, and subdirectory bind-mounts of the same FUSE
    /// filesystem (`mount_root != "/"`).
    pub(crate) fn is_expected_keeper_fuse(&self) -> bool {
        self.fs_type == FUSE_FS_TYPE
            && self.source == FUSE_FSNAME
            && self.mount_root.as_slice() == b"/"
    }
}

/// Parses `/proc/self/mountinfo` lines into structured mount entries, keeping
/// `mount_id` (field 1), `mount_root` (field 4), `mount_point` (field 5),
/// `fs_type`, and `source`.
pub(crate) fn parse_mountinfo_entries(contents: &str) -> Vec<MountEntry> {
    let mut entries = Vec::new();
    for line in contents.lines() {
        let Some((before, after)) = line.split_once(" - ") else {
            continue;
        };
        let mut left = before.split(' ');
        let Some(id_str) = left.next() else {
            continue;
        };
        let Ok(mount_id) = id_str.parse::<u64>() else {
            continue;
        };
        let _parent_id = left.next();
        let _major_minor = left.next();
        let Some(root_field) = left.next() else {
            continue;
        };
        let Some(point_field) = left.next() else {
            continue;
        };
        let mut right = after.split(' ');
        let fs_type = right.next().unwrap_or("").to_owned();
        let source = right.next().unwrap_or("").to_owned();
        entries.push(MountEntry {
            mount_id,
            mount_root: unescape_mountinfo(root_field),
            mount_point: unescape_mountinfo(point_field),
            fs_type,
            source,
        });
    }
    entries
}

/// Checks whether `target` is an exact mount point in `/proc/self/mountinfo`.
#[cfg(test)]
pub(crate) fn parse_mountinfo(contents: &str, target: &Path) -> bool {
    let want = target.as_os_str().as_bytes();
    parse_mountinfo_entries(contents)
        .iter()
        .any(|entry| entry.mount_point.as_slice() == want)
}

/// Inspects parsed `/proc/self/mountinfo` entries, returning ALL mounts at the
/// exact `target` path (never collapsing stacked mounts into one) plus whether
/// any nested mount sits strictly underneath `target`.
pub(crate) fn inspect_mountinfo(contents: &str, target: &Path) -> (Vec<MountEntry>, bool) {
    let want = target.as_os_str().as_bytes();
    let mut prefix = Vec::with_capacity(want.len() + 1);
    prefix.extend_from_slice(want);
    prefix.push(b'/');

    let mut exact = Vec::new();
    let mut nested = false;
    for entry in parse_mountinfo_entries(contents) {
        if entry.mount_point.as_slice() == want {
            exact.push(entry);
        } else if entry.mount_point.starts_with(&prefix) {
            nested = true;
        }
    }
    (exact, nested)
}

fn unescape_mountinfo(field: &str) -> Vec<u8> {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let (a, b, c) = (bytes[i + 1], bytes[i + 2], bytes[i + 3]);
            if (b'0'..=b'3').contains(&a)
                && (b'0'..=b'7').contains(&b)
                && (b'0'..=b'7').contains(&c)
            {
                let val = ((a - b'0') << 6) | ((b - b'0') << 3) | (c - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Classifies the mount state from `/proc/self/mountinfo` (`exact`, `nested`)
/// and the `statfs` result (`Ok(is_fuse_magic)` or `Err(errno)`).
///
/// ONLY `Errno::NOTCONN` on a single, unstacked, root (`mount_root == "/"`)
/// keeper-owned `fuse.gocryptfs` (`keeper-folder`) mount with no nested mounts
/// is classified as [`MountStatus::Dead`]. Foreign dead FUSE mounts, stacked
/// mounts, subdirectory bind-mounts (`mount_root != "/"`), and all other
/// `statfs` errors propagate as `Err` rather than triggering lazy unmount.
pub(crate) fn classify_mount_status(
    exact: &[MountEntry],
    nested: bool,
    statfs_magic: Result<bool, Errno>,
) -> io::Result<MountStatus> {
    match statfs_magic {
        Ok(is_fuse) => {
            if !exact.is_empty() || nested || is_fuse {
                Ok(MountStatus::Live)
            } else {
                Ok(MountStatus::None)
            }
        }
        Err(Errno::NOTCONN) => {
            if !nested && exact.len() == 1 && exact[0].is_expected_keeper_fuse() {
                Ok(MountStatus::Dead(exact[0].mount_id))
            } else {
                Err(Errno::NOTCONN.into())
            }
        }
        Err(err) => Err(err.into()),
    }
}

/// Checks whether `exact`/`nested`/`statfs_magic` represent the single,
/// unstacked, live `keeper-key` FUSE mount (`fuse.gocryptfs`, `keeper-folder`,
/// `mount_root == "/"`, optional expected `mount_id`, no nested mount
/// underneath, and live `FUSE_SUPER_MAGIC`), rejecting foreign FUSE, stacked
/// mounts, and subdirectory bind-mounts (`mount_root != "/"`).
pub(crate) fn classify_expected_fuse_mount(
    exact: &[MountEntry],
    nested: bool,
    expected_mount_id: Option<u64>,
    statfs_magic: Result<bool, Errno>,
) -> io::Result<Option<u64>> {
    if nested || exact.len() != 1 || !exact[0].is_expected_keeper_fuse() {
        return Ok(None);
    }
    if let Some(want_id) = expected_mount_id {
        if exact[0].mount_id != want_id {
            return Ok(None);
        }
    }
    match statfs_magic {
        Ok(true) => Ok(Some(exact[0].mount_id)),
        Ok(false) | Err(Errno::NOTCONN) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// Inspects `mount_point` via `/proc/self/mountinfo` (exact + nested mounts)
/// and `statfs` (`FUSE_SUPER_MAGIC` + keeper-owned `ENOTCONN`-only dead FUSE
/// detection). Refuses non-canonical path spellings.
pub fn mount_status(target: &Path) -> io::Result<MountStatus> {
    if !is_clean_absolute(target) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mount_point must be a canonical absolute path",
        ));
    }
    let contents = fs::read_to_string("/proc/self/mountinfo")?;
    let (exact, nested) = inspect_mountinfo(&contents, target);
    let statfs_magic = rfs::statfs(target).map(|st| is_fuse_magic(&st));
    classify_mount_status(&exact, nested, statfs_magic)
}

/// Offloads [`mount_status`] onto a blocking worker thread so a stalled FUSE
/// daemon can never block a `current_thread` Tokio runtime.
pub(crate) async fn mount_status_async(target: PathBuf) -> io::Result<MountStatus> {
    tokio::task::spawn_blocking(move || mount_status(&target))
        .await
        .map_err(|err| io::Error::other(err.to_string()))?
}

/// Synchronous helper returning `Ok(Some(mount_id))` ONLY when `target` hosts
/// our single unstacked live `fuse.gocryptfs` (`keeper-folder`, `mount_root == "/"`)
/// mount matching `expected_mount_id` (if given). Callers on async runtimes
/// should use [`expected_fuse_mount_async`] so `statfs` never blocks
/// `current_thread`.
pub(crate) fn expected_fuse_mount(
    target: &Path,
    expected_mount_id: Option<u64>,
) -> io::Result<Option<u64>> {
    if !is_clean_absolute(target) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mount_point must be a canonical absolute path",
        ));
    }
    let contents = fs::read_to_string("/proc/self/mountinfo")?;
    let (exact, nested) = inspect_mountinfo(&contents, target);
    let statfs_magic = rfs::statfs(target).map(|st| is_fuse_magic(&st));
    classify_expected_fuse_mount(&exact, nested, expected_mount_id, statfs_magic)
}

/// Offloads [`expected_fuse_mount`] onto a blocking worker thread so FUSE
/// `statfs` never stalls a `current_thread` Tokio runtime.
pub(crate) async fn expected_fuse_mount_async(
    target: PathBuf,
    expected_mount_id: Option<u64>,
) -> io::Result<Option<u64>> {
    tokio::task::spawn_blocking(move || expected_fuse_mount(&target, expected_mount_id))
        .await
        .map_err(|err| io::Error::other(err.to_string()))?
}

/// Pure `/proc/self/mountinfo` check (NEVER invokes FUSE `statfs`) used on the
/// synchronous commit point inside `Keeping::finish_opening` after
/// [`expected_fuse_mount_async`] already ran on a blocking thread.
pub(crate) fn expected_mountinfo_present(
    target: &Path,
    expected_mount_id: u64,
) -> io::Result<bool> {
    if !is_clean_absolute(target) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mount_point must be a canonical absolute path",
        ));
    }
    let contents = fs::read_to_string("/proc/self/mountinfo")?;
    let (exact, nested) = inspect_mountinfo(&contents, target);
    Ok(!nested
        && exact.len() == 1
        && exact[0].is_expected_keeper_fuse()
        && exact[0].mount_id == expected_mount_id)
}

/// Pure `/proc/self/mountinfo` authorization decision before any
/// `fusermount3 -u` or `fusermount3 -u -z` call (never blocks on FUSE `statfs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnmountTarget {
    /// No mount at or underneath `mount_point` — nothing to unmount.
    Absent,
    /// Single unstacked root `fuse.gocryptfs` (`keeper-folder`,
    /// `mount_root == "/"`) mount matching `expected_mount_id` (when known),
    /// with no nested mounts underneath — safe to unmount.
    Owned(u64),
    /// Foreign mount, stacked mounts (`exact.len() > 1`), nested mount
    /// underneath, subdirectory bind-mount (`mount_root != "/"`), or replaced
    /// `mount_id` — NEVER invoke `fusermount3`!
    ForeignOrStacked,
}

pub(crate) fn classify_unmount_target(
    exact: &[MountEntry],
    nested: bool,
    expected_mount_id: Option<u64>,
) -> UnmountTarget {
    if exact.is_empty() && !nested {
        return UnmountTarget::Absent;
    }
    match exact {
        [entry] if !nested && entry.is_expected_keeper_fuse() => {
            if let Some(want_id) = expected_mount_id {
                if entry.mount_id != want_id {
                    return UnmountTarget::ForeignOrStacked;
                }
            }
            UnmountTarget::Owned(entry.mount_id)
        }
        _ => UnmountTarget::ForeignOrStacked,
    }
}

pub(crate) fn inspect_unmount_target(
    target: &Path,
    expected_mount_id: Option<u64>,
) -> io::Result<UnmountTarget> {
    if !is_clean_absolute(target) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mount_point must be a canonical absolute path",
        ));
    }
    let contents = fs::read_to_string("/proc/self/mountinfo")?;
    let (exact, nested) = inspect_mountinfo(&contents, target);
    Ok(classify_unmount_target(&exact, nested, expected_mount_id))
}

/// Parses `gocryptfs --version` output and returns `(major, minor, patch)` if
/// it meets the `>= 2.7.0` minimum (`Q-9`).
///
/// Accepted forms:
/// - `gocryptfs [v]M.m[.p][+build]` where `(M, m, p) >= (2, 7, 0)` and core
///   numeric components have no leading zeroes (`SemVer 2.0.0 §2`).
/// - Post-release git-describe builds on `2.7.0` itself:
///   `2.7.0-<commits>-g<hex>[+build]` (decimal commit count with no leading
///   zero and hexadecimal commit prefix).
/// - Higher versions `> (2, 7, 0)` with well-formed SemVer `-prerelease`
///   (no leading zeroes on purely numeric identifiers, `SemVer 2.0.0 §9`) and
///   optional `+build` metadata.
///
/// Refused forms:
/// - Any version `< 2.7.0` (e.g. `2.6.1`).
/// - Leading zeros in core numbers or numeric prerelease identifiers
///   (e.g. `02.7.0`, `2.07.0`, `2.7.00`, `2.8.0-01`, `2.8.0-rc.01`).
/// - Prereleases of `2.7.0` itself (e.g. `2.7.0-rc1`, `2.7.0-beta2`).
/// - Empty or malformed `-suffix` / `+build` tokens (e.g. `2.7.0-`, `2.7.0+`,
///   `2.7.0-3-gxyz`, `2.8.0-`).
pub(crate) fn parse_gocryptfs_version(stdout: &str) -> Option<(u64, u64, u64)> {
    let mut tokens = stdout.split_whitespace();
    let first = tokens.next()?;
    if first != "gocryptfs" {
        return None;
    }
    let raw = tokens.next()?.trim_end_matches(';');
    let raw = raw.strip_prefix('v').unwrap_or(raw);

    // Optional SemVer `+build` metadata: must be non-empty valid identifier chars.
    let (without_build, build) = match raw.split_once('+') {
        Some((before, meta)) => (before, Some(meta)),
        None => (raw, None),
    };
    if let Some(meta) = build {
        if !is_valid_build_meta(meta) {
            return None;
        }
    }

    let (core, suffix) = match without_build.split_once('-') {
        Some((core, rest)) => (core, Some(rest)),
        None => (without_build, None),
    };
    if let Some(tag) = suffix {
        if !is_valid_prerelease(tag) {
            return None;
        }
    }

    let mut parts = core.split('.');
    let major = parse_semver_num(parts.next()?)?;
    let minor = parse_semver_num(parts.next()?)?;
    let patch = match parts.next() {
        Some(p) => parse_semver_num(p)?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let version = (major, minor, patch);
    if version < MIN_GOCRYPTFS {
        return None;
    }
    if version == MIN_GOCRYPTFS {
        if let Some(tag) = suffix {
            // Only git-describe post-release builds `<commits>-g<hex>` are
            // accepted on 2.7.0 itself; prereleases (`2.7.0-rc1`) are refused.
            let post_release = tag.split_once('-').is_some_and(|(commits, rev)| {
                parse_semver_num(commits).is_some()
                    && rev.strip_prefix('g').is_some_and(|hex| {
                        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            });
            if !post_release {
                return None;
            }
        }
    }
    Some(version)
}

fn parse_semver_num(part: &str) -> Option<u64> {
    if part.is_empty()
        || !part.bytes().all(|b| b.is_ascii_digit())
        || (part.len() > 1 && part.starts_with('0'))
    {
        return None;
    }
    part.parse().ok()
}

fn is_valid_build_meta(meta: &str) -> bool {
    !meta.is_empty()
        && meta.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn is_valid_prerelease(tag: &str) -> bool {
    !tag.is_empty()
        && tag.split('.').all(|part| {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return false;
            }
            let all_digits = part.bytes().all(|b| b.is_ascii_digit());
            !(all_digits && part.len() > 1 && part.starts_with('0'))
        })
}

/// Resolves an executable from explicit candidates first, then `PATH`.
pub(crate) fn find_tool(name: &str, preferred: &[&str]) -> Option<PathBuf> {
    for candidate in preferred {
        let path = Path::new(candidate);
        if is_executable_file(path) {
            return Some(path.to_path_buf());
        }
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
}

pub(crate) fn find_fusermount3() -> Result<PathBuf, FolderError> {
    find_tool(
        "fusermount3",
        &["/run/wrappers/bin/fusermount3", "/usr/bin/fusermount3"],
    )
    .ok_or_else(|| FolderError::MissingTool("fusermount3".into()))
}

pub(crate) fn find_gocryptfs() -> Result<PathBuf, FolderError> {
    find_tool(
        "gocryptfs",
        &["/run/current-system/sw/bin/gocryptfs", "/usr/bin/gocryptfs"],
    )
    .ok_or_else(|| FolderError::MissingTool("gocryptfs".into()))
}

/// Staged `0111` (execute-only, non-dumpable) `gocryptfs` binary pinned by an
/// `O_PATH | O_NOFOLLOW | O_CLOEXEC` descriptor so `--version` verification
/// and `gocryptfs` spawn execute the exact same inode via `/proc/self/fd/<fd>`
/// with zero TOCTOU and zero inherited extra fds (`E02-REQ-08`).
pub(crate) struct StagedBinary {
    pub(crate) path: PathBuf,
    pub(crate) fd: OwnedFd,
}

impl StagedBinary {
    pub(crate) fn proc_fd_path(&self) -> String {
        format!("/proc/self/fd/{}", self.fd.as_raw_fd())
    }

    pub(crate) fn verify_fd(&self) -> Result<(), FolderError> {
        let stat = rfs::fstat(&self.fd)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_uid != geteuid().as_raw()
            || (stat.st_mode & 0o777) != 0o111
        {
            return Err(FolderError::MountFailed(
                "staged gocryptfs fd is not a 0111 regular file owned by this user".into(),
            ));
        }
        Ok(())
    }
}

/// Runs `<staged> --version` via its pinned `/proc/self/fd/<fd>` descriptor
/// with `arg0(&staged.path)`, `kill_on_drop(true)`, and explicit kill+reap on
/// timeout, refusing any binary older than `2.7.0`.
pub(crate) async fn check_gocryptfs_version(
    staged: &StagedBinary,
) -> Result<(u64, u64, u64), FolderError> {
    staged.verify_fd()?;
    let mut cmd = Command::new(staged.proc_fd_path());
    cmd.arg0(&staged.path)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| FolderError::MountFailed("version helper stdout unavailable".into()))?;
    let read_task = async {
        let mut buf = Vec::new();
        stdout_pipe.take(4096).read_to_end(&mut buf).await?;
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Vec<u8>), io::Error>((status, buf))
    };
    let (status, bytes) = match timeout(HELPER_WAIT, read_task).await {
        Ok(res) => res?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = timeout(CHILD_WAIT, child.wait()).await;
            return Err(FolderError::MountFailed(
                "gocryptfs --version timed out".into(),
            ));
        }
    };
    let stdout = String::from_utf8_lossy(&bytes).trim().to_owned();
    if !status.success() {
        return Err(FolderError::GocryptfsTooOld {
            found: format!("exit {status}"),
        });
    }
    parse_gocryptfs_version(&stdout).ok_or(FolderError::GocryptfsTooOld { found: stdout })
}

/// Validates `runtime_dir` (clean absolute, symlink-free, regular directory
/// owned by current UID, restrictive mode with no group/other bits, and
/// `-ctlsock` path fitting within Linux `sun_path`).
pub(crate) fn validate_runtime_dir(runtime_dir: &Path) -> Result<(), FolderError> {
    if !is_clean_absolute(runtime_dir) {
        return Err(FolderError::InvalidRuntimeDir(
            "runtime_dir must be a canonical absolute path".into(),
        ));
    }
    let resolved = real(runtime_dir).map_err(|err| {
        FolderError::InvalidRuntimeDir(format!("cannot resolve runtime_dir: {err}"))
    })?;
    if resolved != runtime_dir {
        return Err(FolderError::InvalidRuntimeDir(
            "runtime_dir traverses a symbolic link".into(),
        ));
    }
    let fd = rfs::open(
        runtime_dir,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| FolderError::InvalidRuntimeDir(format!("cannot open runtime_dir: {err}")))?;
    let stat = rfs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(FolderError::InvalidRuntimeDir(
            "runtime_dir is not a directory".into(),
        ));
    }
    if stat.st_uid != geteuid().as_raw() {
        return Err(FolderError::InvalidRuntimeDir(
            "runtime_dir is not owned by this user".into(),
        ));
    }
    if (stat.st_mode & 0o077) != 0 {
        return Err(FolderError::InvalidRuntimeDir(
            "runtime_dir permissions must not allow group or other access".into(),
        ));
    }
    durability::validate_ctl_path(&runtime_dir.join(CTL_NAME))
        .map_err(|err| FolderError::InvalidRuntimeDir(err.to_string()))?;
    Ok(())
}

/// Copies the `gocryptfs` binary into validated `runtime_dir` with mode `0111`
/// (execute-only) so the Linux kernel sets `dumpable = 0` across `execve`
/// (`E02-REQ-08`, spike §B), and returns a [`StagedBinary`] holding an
/// `O_PATH | O_NOFOLLOW | O_CLOEXEC` descriptor pinned to the exact staged
/// inode.
///
/// Keyed by `(dev, ino, size, mtime, ctime)` so even an in-place overwrite on
/// the same inode refreshes the staged copy. Callers execute the pinned
/// descriptor (`/proc/self/fd/<fd>`) for both `--version` and mounting.
pub(crate) fn stage_non_dumpable_gocryptfs(
    source: &Path,
    runtime_dir: &Path,
) -> Result<StagedBinary, FolderError> {
    validate_runtime_dir(runtime_dir)?;
    let src_fd = rfs::open(source, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
    let src_stat = rfs::fstat(&src_fd)?;
    if FileType::from_raw_mode(src_stat.st_mode) != FileType::RegularFile {
        return Err(FolderError::MountFailed(
            "gocryptfs source is not a regular file".into(),
        ));
    }
    let fingerprint = format!(
        "{}:{}:{}:{}:{}:{}:{}",
        src_stat.st_dev,
        src_stat.st_ino,
        src_stat.st_size,
        src_stat.st_mtime,
        src_stat.st_mtime_nsec,
        src_stat.st_ctime,
        src_stat.st_ctime_nsec,
    );
    let dest = runtime_dir.join(EXEC_COPY_NAME);
    let stamp = runtime_dir.join(EXEC_SRC_NAME);
    let uid = geteuid().as_raw();

    if fs::read_to_string(&stamp).ok().as_deref() == Some(fingerprint.as_str()) {
        if let Ok(fd) = rfs::open(
            &dest,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            if let Ok(stat) = rfs::fstat(&fd) {
                if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                    && stat.st_uid == uid
                    && (stat.st_mode & 0o777) == 0o111
                    && stat.st_size == src_stat.st_size
                {
                    return Ok(StagedBinary { path: dest, fd });
                }
            }
        }
    }

    let stage = runtime_dir.join(EXEC_STAGE_NAME);
    let _ = fs::remove_file(&stage);
    let stage_id = {
        let stage_fd = rfs::open(
            &stage,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut src_file = File::from(src_fd);
        let mut stage_file = File::from(stage_fd);
        io::copy(&mut src_file, &mut stage_file)?;
        stage_file.sync_all()?;
        rfs::fchmod(&stage_file, Mode::from_raw_mode(0o111))?;
        let st = rfs::fstat(&stage_file)?;
        (st.st_dev, st.st_ino)
    };
    fs::rename(&stage, &dest)?;
    let pinned_fd = rfs::open(
        &dest,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let pinned_stat = rfs::fstat(&pinned_fd)?;
    if (pinned_stat.st_dev, pinned_stat.st_ino) != stage_id
        || FileType::from_raw_mode(pinned_stat.st_mode) != FileType::RegularFile
        || pinned_stat.st_uid != uid
        || (pinned_stat.st_mode & 0o777) != 0o111
    {
        return Err(FolderError::MountFailed(
            "staged gocryptfs binary changed immediately after rename".into(),
        ));
    }
    let stamp_tmp = runtime_dir.join("gocryptfs-src-stage");
    let _ = fs::remove_file(&stamp_tmp);
    {
        let sfd = rfs::open(
            &stamp_tmp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut file = File::from(sfd);
        file.write_all(fingerprint.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&stamp_tmp, &stamp)?;
    Ok(StagedBinary {
        path: dest,
        fd: pinned_fd,
    })
}

/// RAII guard that unconditionally restores `0000` on an `O_PATH` bare
/// directory fd via `/proc/self/fd/<N>`, refusing to touch a mounted FUSE root.
struct BareLockGuard<'a> {
    fd: &'a OwnedFd,
}

impl<'a> BareLockGuard<'a> {
    fn set_mode(fd: &OwnedFd, mode: Mode) -> io::Result<()> {
        let statfs = rfs::fstatfs(fd)?;
        if is_fuse_magic(&statfs) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "refusing to chmod a mounted FUSE root",
            ));
        }
        let proc_fd = format!("/proc/self/fd/{}", fd.as_raw_fd());
        rfs::chmod(proc_fd.as_str(), mode)?;
        Ok(())
    }

    fn new(fd: &'a OwnedFd, temporary: Mode) -> io::Result<Self> {
        Self::set_mode(fd, temporary)?;
        Ok(Self { fd })
    }
}

impl Drop for BareLockGuard<'_> {
    fn drop(&mut self) {
        if let Err(error) = Self::set_mode(self.fd, Mode::empty()) {
            tracing::error!(%error, "could not restore 0000 on bare folder");
        }
    }
}

/// Verifies that `bare_fd` currently has mode `0000` (and is not a FUSE root).
fn assert_bare_locked(bare_fd: &OwnedFd) -> Result<(), FolderError> {
    let statfs = rfs::fstatfs(bare_fd)?;
    if is_fuse_magic(&statfs) {
        return Err(FolderError::AlreadyMounted);
    }
    let after = rfs::fstat(bare_fd)?;
    if (after.st_mode & 0o777) != 0 {
        return Err(FolderError::BareFolderDamaged(
            "bare folder mode could not be locked to 0000".into(),
        ));
    }
    Ok(())
}

/// Verifies after unmount or cleanup that:
/// 1. `mount_point` has no mount in `/proc/self/mountinfo` (`MountStatus::None`),
/// 2. `bare_fd` itself has mode `0000`, AND
/// 3. the visible path `mount_point` (`lstat` without following symlinks) STILL
///    resolves to the exact original bare `(st_dev, st_ino)` directory owned by
///    this user with mode `0000` (catching a swapped writable directory at
///    `mount_point`).
pub(crate) fn assert_bare_locked_at(
    mount_point: &Path,
    bare_fd: &OwnedFd,
    expected_bare_dev_ino: (u64, u64),
) -> Result<(), FolderError> {
    let status = mount_status(mount_point).map_err(|err| {
        FolderError::UnmountFailed(format!("cannot verify mount status after teardown: {err}"))
    })?;
    if status != MountStatus::None {
        return Err(FolderError::UnmountFailed(
            "mount still present in mountinfo after unmount".into(),
        ));
    }
    confirm_bare_relocked(bare_fd)?;
    let visible = rfs::statat(rfs::CWD, mount_point, AtFlags::SYMLINK_NOFOLLOW).map_err(|err| {
        FolderError::UnmountFailed(format!("cannot stat visible mount_point: {err}"))
    })?;
    if FileType::from_raw_mode(visible.st_mode) != FileType::Directory
        || visible.st_uid != geteuid().as_raw()
        || (visible.st_dev, visible.st_ino) != expected_bare_dev_ino
        || (visible.st_mode & 0o777) != 0
    {
        return Err(FolderError::UnmountFailed(
            "visible mount_point does not match the locked bare folder".into(),
        ));
    }
    Ok(())
}

/// Offloads [`assert_bare_locked_at`] onto a blocking worker thread so its
/// `mount_status` (`statfs`) and `lstat` calls never run on `current_thread`.
pub(crate) async fn assert_bare_locked_at_async(
    mount_point: &Path,
    bare_fd: &OwnedFd,
    expected_bare_dev_ino: (u64, u64),
) -> Result<(), FolderError> {
    let mp = mount_point.to_path_buf();
    let cloned = bare_fd.try_clone().map_err(|err| {
        FolderError::RelockFailed(format!(
            "cannot clone bare_fd for bare-lock verification: {err}"
        ))
    })?;
    tokio::task::spawn_blocking(move || assert_bare_locked_at(&mp, &cloned, expected_bare_dev_ino))
        .await
        .map_err(|err| {
            FolderError::UnmountFailed(format!("bare-lock verification task failed: {err}"))
        })?
}

/// Strictly validates bare-folder `getdents64` entries read under mode `0400`
/// (zero `ENOENT` window): requires exact `{ (".keeper-closed", RegularFile) }`
/// and refuses empty dirs, extra files, symlinks, AND `FileType::Unknown`
/// (`DT_UNKNOWN`).
pub(crate) fn check_bare_entries(entries: &[(OsString, FileType)]) -> Result<(), FolderError> {
    if entries.is_empty() {
        return Err(FolderError::BareFolderDamaged(
            "bare folder is empty (missing .keeper-closed sentinel)".into(),
        ));
    }
    if entries.len() != 1 || entries[0].0 != OsStr::new(BARE_SENTINEL) {
        return Err(FolderError::BareFolderNotEmpty);
    }
    if entries[0].1 != FileType::RegularFile {
        return Err(FolderError::BareFolderDamaged(
            ".keeper-closed is not a confirmed regular file".into(),
        ));
    }
    Ok(())
}

/// Validates `.keeper-closed` metadata (`st_mode` and `st_uid`) when search
/// permission (`+x`) is available (explicit preparation, already-searchable
/// non-`0000` startup/`--clean`, and the narrow `0300` mount window).
pub(crate) fn check_sentinel_owner_and_type(
    st_mode: u32,
    st_uid: u32,
    expected_uid: u32,
) -> Result<(), FolderError> {
    if FileType::from_raw_mode(st_mode) != FileType::RegularFile || st_uid != expected_uid {
        return Err(FolderError::BareFolderDamaged(
            ".keeper-closed is not a regular file owned by this user".into(),
        ));
    }
    Ok(())
}

/// Confirms `bare_fd` is locked back to `0000` after a temporary mode raise
/// (retrying `chmod 0000` once), mapping ANY failure (`BareFolderDamaged`,
/// `AlreadyMounted`, `Io`) to [`FolderError::RelockFailed`] so callers treat
/// it as a fatal teardown failure (never confirming `Tell::Done` or `Locked`).
pub(crate) fn confirm_bare_relocked(bare_fd: &OwnedFd) -> Result<(), FolderError> {
    if assert_bare_locked(bare_fd).is_ok() {
        return Ok(());
    }
    let _ = BareLockGuard::set_mode(bare_fd, Mode::empty());
    assert_bare_locked(bare_fd)
        .map_err(|err| FolderError::RelockFailed(format!("failed to confirm 0000 lock: {err}")))
}

/// Offloads [`confirm_bare_relocked`] onto a blocking worker thread.
pub(crate) async fn confirm_bare_relocked_async(bare_fd: &OwnedFd) -> Result<(), FolderError> {
    let cloned = bare_fd.try_clone().map_err(|err| {
        FolderError::RelockFailed(format!("cannot clone bare_fd for relock: {err}"))
    })?;
    tokio::task::spawn_blocking(move || confirm_bare_relocked(&cloned))
        .await
        .map_err(|err| FolderError::RelockFailed(format!("bare relock task failed: {err}")))?
}

/// Combines a primary validation/read result with [`confirm_bare_relocked`],
/// ALWAYS giving [`FolderError::RelockFailed`] priority over validation or I/O
/// errors so an unconfirmed `0000` lock can never be downgraded into a
/// non-fatal `Refused` / `Tell::Done`.
pub(crate) fn finish_with_relock<T>(
    primary: Result<T, FolderError>,
    relock: Result<(), FolderError>,
) -> Result<T, FolderError> {
    relock?;
    primary
}

/// Verifies `.keeper-closed` type and `st_uid` when `bare_fd` ALREADY had
/// owner search permission (`+x`, e.g. a fresh, restored, or tampered
/// non-`0000` directory at startup / `--clean`). Opens ZERO new `ENOENT`
/// window because the directory was already searchable; if `bare_fd` was
/// already `0000` (no `+x`), this is a no-op so no `ENOENT` window is ever
/// opened outside the narrow `0300` mount window.
pub(crate) fn verify_bare_sentinel_if_searchable(
    bare_fd: &OwnedFd,
    initial_mode: u32,
    expected_uid: u32,
) -> Result<(), FolderError> {
    if (initial_mode & 0o100) == 0 {
        return Ok(());
    }
    match rfs::statat(bare_fd, BARE_SENTINEL, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(sstat) => check_sentinel_owner_and_type(sstat.st_mode, sstat.st_uid, expected_uid),
        // Missing sentinel is diagnosed by the `0400` `RawDir` pass below
        // (distinguishing empty `{}` from extra files).
        Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(FolderError::BareFolderDamaged(format!(
            "cannot stat .keeper-closed in searchable bare folder: {err}"
        ))),
    }
}

/// Explicit one-time setup helper (for `stand_in` and future migration):
/// creates `mount_point` if absent, writes `.keeper-closed` (`0400`) if empty,
/// and locks the bare folder to `0000`. NEVER called during locked start,
/// `--clean`, or normal unlock.
pub fn prepare_bare_folder(mount_point: &Path) -> Result<(), FolderError> {
    if !is_clean_absolute(mount_point) {
        return Err(FolderError::Config(
            "mount_point must be a canonical absolute path".into(),
        ));
    }
    if fs::symlink_metadata(mount_point).is_err() {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700).create(mount_point)?;
    }
    if mount_status(mount_point)? != MountStatus::None {
        return Err(FolderError::AlreadyMounted);
    }
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let bare_fd = rfs::open(mount_point, flags, Mode::empty())?;
    let stat = rfs::fstat(&bare_fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        || stat.st_uid != geteuid().as_raw()
    {
        return Err(FolderError::BareFolderDamaged(
            "mount point is not a directory owned by this user".into(),
        ));
    }
    let _guard = BareLockGuard::new(&bare_fd, Mode::RWXU)?;
    let proc_fd = format!("/proc/self/fd/{}", bare_fd.as_raw_fd());
    let read_fd = rfs::open(
        proc_fd.as_str(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut entries = Vec::new();
    for entry in rfs::Dir::read_from(&read_fd)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name != b"." && name != b".." {
            entries.push(OsString::from_vec(name.to_vec()));
        }
    }
    if entries.is_empty() {
        let sentinel_fd = rfs::openat(
            &read_fd,
            BARE_SENTINEL,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR,
        )?;
        let mut file = File::from(sentinel_fd);
        file.write_all(SENTINEL_TEXT)?;
        file.sync_all()?;
        File::from(read_fd.try_clone()?).sync_all()?;
    } else if entries.len() == 1 && entries[0] == OsStr::new(BARE_SENTINEL) {
        let sstat = rfs::statat(&read_fd, BARE_SENTINEL, AtFlags::SYMLINK_NOFOLLOW)?;
        check_sentinel_owner_and_type(sstat.st_mode, sstat.st_uid, geteuid().as_raw())?;
    } else {
        return Err(FolderError::BareFolderNotEmpty);
    }
    drop(read_fd);
    drop(_guard);
    assert_bare_locked(&bare_fd)?;
    Ok(())
}

/// Synchronous body of [`verify_and_lock_bare`] once `bare_fd` has been opened
/// and verified to be a non-FUSE directory owned by `uid`. Every exit path
/// (success OR early validation/read error) runs `relock(&bare_fd)` and gives
/// [`FolderError::RelockFailed`] priority over validation/I/O errors.
pub(crate) fn verify_and_lock_bare_sync(
    mp: &Path,
    bare_fd: OwnedFd,
    stat: rfs::Stat,
    uid: u32,
    relock: impl FnOnce(&OwnedFd) -> Result<(), FolderError>,
) -> Result<OwnedFd, FolderError> {
    let check_outcome: Result<(), FolderError> = (|| {
        // Important #7: if `bare_fd` ALREADY had owner `+x` before locking down
        // (fresh or tampered non-`0000` dir on start/`--clean`), verify
        // `.keeper-closed`'s type and `st_uid` now (zero NEW `ENOENT` window,
        // and restore `0000` on any error!). If `bare_fd` was already `0000`,
        // skip `statat` so ZERO `ENOENT` window is ever opened.
        {
            let _relock = BareLockGuard { fd: &bare_fd };
            verify_bare_sentinel_if_searchable(&bare_fd, stat.st_mode, uid)?;
        }

        // Read entries under `0400` (`Mode::RUSR`, NO `x` search bit and NO `w`
        // write bit!): `RawDir` (`getdents64` directly on `read_fd`, with no
        // `openat(".")`) lists `.keeper-closed` and its `d_type`, while every
        // concurrent `stat`/`open`/`mkdir` of any child gets `EACCES` and NEVER
        // `ENOENT`. `_guard` restores `0000` unconditionally on exit.
        {
            let _guard = BareLockGuard::new(&bare_fd, Mode::RUSR)?;
            let proc_fd = format!("/proc/self/fd/{}", bare_fd.as_raw_fd());
            let read_fd = rfs::open(
                proc_fd.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let mut entries: Vec<(OsString, FileType)> = Vec::new();
            let mut buf = [MaybeUninit::uninit(); 4096];
            let mut raw_dir = rfs::RawDir::new(&read_fd, &mut buf);
            while let Some(entry) = raw_dir.next() {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    entries.push((OsString::from_vec(name.to_vec()), entry.file_type()));
                }
            }
            check_bare_entries(&entries)?;
        }

        Ok(())
    })();

    // Confirm `0000` unconditionally on EVERY exit path (both `Ok` and early
    // validation/read `Err`), giving `RelockFailed` priority over validation or
    // I/O errors so callers NEVER confirm `Tell::Done` or `State::Locked` when
    // the bare folder could not be relocked to `0000`.
    finish_with_relock(check_outcome, relock(&bare_fd))?;

    assert_bare_locked_at(mp, &bare_fd, (stat.st_dev, stat.st_ino))?;
    Ok(bare_fd)
}

/// Confirms a dead mount cleared after `fusermount3 -u -z`, mapping BOTH a
/// remaining mount AND any `mount_status` probe error to
/// [`FolderError::UnmountFailed`] (never `FolderError::Io`) so callers treat
/// an unconfirmed post-unmount state as a fatal teardown failure.
pub(crate) fn confirm_dead_mount_cleared(
    status: io::Result<MountStatus>,
) -> Result<(), FolderError> {
    match status {
        Ok(MountStatus::None) => Ok(()),
        Ok(_) => Err(FolderError::UnmountFailed(
            "dead mount did not clear after fusermount3 -u -z".into(),
        )),
        Err(err) => Err(FolderError::UnmountFailed(format!(
            "cannot confirm dead mount cleared after fusermount3 -u -z: {err}"
        ))),
    }
}

/// Clears a dead FUSE mount (`ENOTCONN`), refuses a live (or foreign/nested)
/// mount, verifies that the bare folder contains **only** `.keeper-closed`
/// using mode **`0400`** (read without search `x`, so concurrent lookups never
/// observe `ENOENT`), restores `0000`, and returns the pinned `O_PATH`
/// descriptor of the bare directory.
pub(crate) async fn verify_and_lock_bare(
    mount_point: &Path,
    fusermount3: Option<&Path>,
) -> Result<OwnedFd, FolderError> {
    if !is_clean_absolute(mount_point) {
        return Err(FolderError::Config(
            "mount_point must be a canonical absolute path".into(),
        ));
    }
    match mount_status_async(mount_point.to_path_buf()).await? {
        MountStatus::None => {}
        MountStatus::Live => return Err(FolderError::AlreadyMounted),
        MountStatus::Dead(dead_mount_id) => {
            let tool = match fusermount3 {
                Some(path) => path.to_path_buf(),
                None => find_fusermount3()?,
            };
            verified_lazy_unmount(&tool, mount_point, dead_mount_id).await?;
            confirm_dead_mount_cleared(mount_status_async(mount_point.to_path_buf()).await)?;
        }
    }

    let mp = mount_point.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let bare_fd = rfs::open(&mp, flags, Mode::empty()).map_err(|err| {
            FolderError::BareFolderDamaged(format!("cannot open bare folder: {err}"))
        })?;
        let stat = rfs::fstat(&bare_fd)?;
        let uid = geteuid().as_raw();
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory || stat.st_uid != uid {
            return Err(FolderError::BareFolderDamaged(
                "mount point is not a directory owned by this user".into(),
            ));
        }
        if is_fuse_magic(&rfs::fstatfs(&bare_fd)?) {
            return Err(FolderError::AlreadyMounted);
        }

        verify_and_lock_bare_sync(&mp, bare_fd, stat, uid, confirm_bare_relocked)
    })
    .await
    .map_err(|err| {
        FolderError::RelockFailed(format!("bare folder verification task failed: {err}"))
    })?
}

/// Startup and `ExecStopPost` cleanup (`keeperd --keep-key --clean`).
/// Returns `Ok(false)` when no closed folder is configured (switched off).
pub async fn clean_closed_folder(data_dir: &Path) -> Result<bool, FolderError> {
    let dir = data_dir.to_path_buf();
    let cfg = tokio::task::spawn_blocking(move || FolderConfig::load(&dir))
        .await
        .map_err(|err| FolderError::Config(err.to_string()))??;
    let Some(cfg) = cfg else {
        return Ok(false);
    };
    let _bare_fd = verify_and_lock_bare(&cfg.mount_point, None).await?;
    Ok(true)
}

async fn run_fusermount(tool: &Path, args: &[&str], mount_point: &Path) -> io::Result<bool> {
    let mut cmd = Command::new(tool);
    cmd.args(args)
        .arg("--")
        .arg(mount_point)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    match timeout(HELPER_WAIT, child.wait()).await {
        Ok(status) => Ok(status?.success()),
        Err(_) => {
            let _ = child.kill().await;
            let _ = timeout(CHILD_WAIT, child.wait()).await;
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "fusermount3 timed out",
            ))
        }
    }
}

/// Verifies `/proc/self/mountinfo` identity (`exact.len() == 1`,
/// `is_expected_keeper_fuse()`, exact matching `expected_mount_id`, zero nested
/// mounts) immediately before running `fusermount3 -u -z`, refusing to touch
/// any foreign, stacked, or replaced mount.
async fn verified_lazy_unmount(
    tool: &Path,
    mount_point: &Path,
    expected_mount_id: u64,
) -> Result<(), FolderError> {
    match inspect_unmount_target(mount_point, Some(expected_mount_id))
        .map_err(|err| FolderError::UnmountFailed(format!("mountinfo check failed: {err}")))?
    {
        UnmountTarget::Absent => return Ok(()),
        UnmountTarget::ForeignOrStacked => {
            return Err(FolderError::UnmountFailed(
                "refusing to lazy-unmount foreign, stacked, or replaced mount".into(),
            ));
        }
        UnmountTarget::Owned(_) => {}
    }
    let ok = run_fusermount(tool, &["-u", "-z"], mount_point)
        .await
        .map_err(|err| FolderError::UnmountFailed(format!("fusermount3 -u -z failed: {err}")))?;
    if !ok {
        return Err(FolderError::UnmountFailed(
            "fusermount3 -u -z failed".into(),
        ));
    }
    Ok(())
}

/// Ensures an owned `gocryptfs` child process is terminated and reaped so no
/// orphaned process retains the encryption key in memory, even when unmount is
/// refused because of a foreign/stacked/replaced mount.
async fn kill_and_reap_child(child: &mut Child, graceful_first: bool) -> bool {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return true;
    }
    if graceful_first {
        if matches!(timeout(CHILD_WAIT, child.wait()).await, Ok(Ok(_))) {
            return true;
        }
        if let Some(raw_pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
            if let Some(pid) = Pid::from_raw(raw_pid) {
                let _ = kill_process(pid, Signal::TERM);
            }
        }
        if matches!(timeout(CHILD_WAIT, child.wait()).await, Ok(Ok(_))) {
            return true;
        }
    }
    let _ = child.kill().await;
    matches!(timeout(CHILD_WAIT, child.wait()).await, Ok(Ok(_)))
}

/// Awaits a blocking `mount_status` probe bounded by `deadline`. Returns:
/// - `Ok(true)` if the mount is already gone (`MountStatus::None`),
/// - `Ok(false)` if still mounted or transiently errored before `deadline`,
/// - `Err(pending)` if `deadline` elapsed while blocked (e.g. frozen FUSE), so
///   the caller escalates immediately to lazy unmount + kill and can join
///   `pending` once FUSE unblocks with `ENOTCONN`.
pub(crate) async fn poll_unmount_status_bounded<F>(
    deadline: Instant,
    probe: F,
) -> Result<bool, JoinHandle<io::Result<MountStatus>>>
where
    F: FnOnce() -> io::Result<MountStatus> + Send + 'static,
{
    let mut task = tokio::task::spawn_blocking(probe);
    match timeout_at(deadline, &mut task).await {
        Ok(Ok(Ok(MountStatus::None))) => Ok(true),
        Ok(Ok(Ok(_))) | Ok(Ok(Err(_))) | Ok(Err(_)) => Ok(false),
        Err(_) => Err(task),
    }
}

/// Races an async liveness probe with owned child exit and cancellation so a
/// frozen FUSE `statfs` never stalls cancellation on a `current_thread`
/// runtime. Returns `Some(true)` if alive, `Some(false)` if dead/lost, or
/// `None` if `cancel` fired first.
pub(crate) async fn race_alive_with_cancel<F>(
    child: &mut Child,
    cancel: &mut watch::Receiver<bool>,
    probe: F,
) -> Option<bool>
where
    F: Future<Output = bool>,
{
    if !matches!(child.try_wait(), Ok(None)) {
        return Some(false);
    }
    tokio::select! {
        alive = probe => Some(alive),
        _status = child.wait() => Some(false),
        () = wait_cancelled(cancel) => None,
    }
}

/// Receives exactly one descriptor over a Unix socket (`SCM_RIGHTS` with
/// `MSG_CMSG_CLOEXEC`), rejecting `MSG_CTRUNC` and any fd count `!= 1`
/// (zero `unsafe`).
pub(crate) fn recv_fuse_fd<Fd: rustix::fd::AsFd>(parent_comm: Fd) -> io::Result<OwnedFd> {
    let mut byte = [0u8; 1];
    let mut iov = [IoSliceMut::new(&mut byte)];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let ret = recvmsg(parent_comm, &mut iov, &mut control, RecvFlags::CMSG_CLOEXEC)?;
    let mut received: Vec<OwnedFd> = Vec::new();
    for msg in control.drain() {
        if let RecvAncillaryMessage::ScmRights(fds) = msg {
            received.extend(fds);
        }
    }
    if ret.flags.contains(ReturnFlags::CTRUNC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fusermount3 control message was truncated (MSG_CTRUNC)",
        ));
    }
    if received.len() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("expected exactly 1 FUSE descriptor, got {}", received.len()),
        ));
    }
    Ok(received.remove(0))
}

/// Non-blocking async wrapper around [`recv_fuse_fd`] using `tokio::net::UnixStream`
/// so cancellation or timeout never leaks a blocked worker thread (zero `unsafe`).
pub(crate) async fn recv_fuse_fd_async(parent_comm: OwnedFd) -> io::Result<OwnedFd> {
    let std_stream = StdUnixStream::from(parent_comm);
    std_stream.set_nonblocking(true)?;
    let stream = UnixStream::from_std(std_stream)?;
    loop {
        stream.readable().await?;
        match stream.try_io(Interest::READABLE, || recv_fuse_fd(stream.as_fd())) {
            Ok(fd) => return Ok(fd),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(err),
        }
    }
}

/// What kind of reference a running process holds inside the closed folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderKind {
    OpenFile,
    MemoryMapped,
    WorkingDir,
}

/// One process reference holding the closed folder busy at unmount (AD-15, AD-24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyHolder {
    pub pid: u32,
    pub comm: String,
    pub kind: HolderKind,
    pub path: PathBuf,
}

/// Result of scanning `/proc` for processes keeping the closed folder busy.
/// When [`Self::is_incomplete`] is true (e.g. another non-dumpable process of
/// the same user refused `/proc/<pid>` inspection, or `/proc` enumeration /
/// metadata / fd reading errored), callers should fall back conservatively to
/// holding all drives (Story 2.7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusyScan {
    pub holders: Vec<BusyHolder>,
    pub unreadable_same_uid: usize,
    pub proc_errors: usize,
    pub proc_unreadable: bool,
}

impl BusyScan {
    pub fn is_incomplete(&self) -> bool {
        self.proc_unreadable || self.unreadable_same_uid > 0 || self.proc_errors > 0
    }
}

/// Returns only the top-level drive segment relative to `mount_point` (or
/// `"<root>"`), avoiding logging sensitive inner filenames into journald.
pub(crate) fn drive_label(path: &Path, mount_point: &Path) -> String {
    match path.strip_prefix(mount_point) {
        Ok(rel) => rel
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "<root>".to_owned()),
        Err(_) => "<unknown>".to_owned(),
    }
}

/// Scans `/proc/*/fd`, `/proc/*/maps`, and `/proc/*/cwd` for processes holding
/// open files, memory-mapped files, or working directories inside `mount_point`,
/// recording every non-`ENOENT`/`ESRCH` inspection failure in [`BusyScan`].
pub fn find_busy_holders(mount_point: &Path, skip_pids: &[u32]) -> BusyScan {
    scan_proc_root(Path::new("/proc"), mount_point, skip_pids)
}

pub(crate) fn scan_proc_root(proc_root: &Path, mount_point: &Path, skip_pids: &[u32]) -> BusyScan {
    let own = std::process::id();
    let own_uid = geteuid().as_raw();
    let mut scan = BusyScan::default();
    let Ok(proc_dir) = fs::read_dir(proc_root) else {
        scan.proc_unreadable = true;
        return scan;
    };
    for entry_res in proc_dir {
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) => {
                if is_inspection_denial(&err) {
                    scan.proc_errors += 1;
                }
                continue;
            }
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == own || skip_pids.contains(&pid) {
            continue;
        }
        let proc_pid = entry.path();
        let same_uid = match fs::symlink_metadata(&proc_pid) {
            Ok(meta) => meta.uid() == own_uid,
            Err(err) => {
                if is_inspection_denial(&err) {
                    scan.proc_errors += 1;
                }
                continue;
            }
        };
        let comm = fs::read_to_string(proc_pid.join("comm"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        let mut denied_here = false;

        // 1. Working directory
        match fs::read_link(proc_pid.join("cwd")) {
            Ok(cwd) => {
                if path_inside(&cwd, mount_point) {
                    scan.holders.push(BusyHolder {
                        pid,
                        comm: comm.clone(),
                        kind: HolderKind::WorkingDir,
                        path: cwd,
                    });
                }
            }
            Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
            Err(_) => {}
        }

        // 2. Open file descriptors
        match fs::read_dir(proc_pid.join("fd")) {
            Ok(fds) => {
                let mut seen = HashSet::new();
                for fd_res in fds {
                    let fd = match fd_res {
                        Ok(fd) => fd,
                        Err(err) => {
                            if same_uid && is_inspection_denial(&err) {
                                denied_here = true;
                            }
                            continue;
                        }
                    };
                    match fs::read_link(fd.path()) {
                        Ok(target) => {
                            let clean = strip_deleted(&target);
                            if path_inside(&clean, mount_point) && seen.insert(clean.clone()) {
                                scan.holders.push(BusyHolder {
                                    pid,
                                    comm: comm.clone(),
                                    kind: HolderKind::OpenFile,
                                    path: clean,
                                });
                            }
                        }
                        Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
                        Err(_) => {}
                    }
                }
            }
            Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
            Err(_) => {}
        }

        // 3. Memory-mapped files (AD-15 / AD-24: mmap writers receive no error on lazy unmount!)
        match fs::read_to_string(proc_pid.join("maps")) {
            Ok(maps) => {
                let mut seen = HashSet::new();
                for line in maps.lines() {
                    if let Some(mapped) = parse_maps_path(line) {
                        let clean = strip_deleted(Path::new(mapped));
                        if path_inside(&clean, mount_point) && seen.insert(clean.clone()) {
                            scan.holders.push(BusyHolder {
                                pid,
                                comm: comm.clone(),
                                kind: HolderKind::MemoryMapped,
                                path: clean,
                            });
                        }
                    }
                }
            }
            Err(err) if same_uid && is_inspection_denial(&err) => denied_here = true,
            Err(_) => {}
        }

        if denied_here {
            scan.unreadable_same_uid += 1;
        }
    }
    scan
}

fn is_inspection_denial(err: &io::Error) -> bool {
    !matches!(err.kind(), io::ErrorKind::NotFound)
        && err.raw_os_error() != Some(Errno::SRCH.raw_os_error())
}

fn path_inside(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

fn strip_deleted(path: &Path) -> PathBuf {
    let bytes = path.as_os_str().as_bytes();
    if let Some(stripped) = bytes.strip_suffix(b" (deleted)") {
        PathBuf::from(OsString::from_vec(stripped.to_vec()))
    } else {
        path.to_path_buf()
    }
}

fn parse_maps_path(line: &str) -> Option<&str> {
    // Format: addr perms offset dev inode [pathname...]
    let mut parts = line.splitn(6, ' ');
    for _ in 0..5 {
        let _ = parts.next()?;
    }
    let rest = parts.next()?.trim_start();
    (!rest.is_empty() && rest.starts_with('/')).then_some(rest)
}

/// Drains a child's stderr pipe immediately in the background to a byte
/// counter (never stalling the child and never exposing raw stderr bytes in
/// errors or logs).
pub(crate) fn spawn_stderr_drain(
    stderr: Option<tokio::process::ChildStderr>,
) -> (Option<AbortHandle>, Arc<AtomicU64>) {
    let bytes = Arc::new(AtomicU64::new(0));
    let handle = stderr.map(|mut pipe| {
        let counter = bytes.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                counter.fetch_add(n as u64, Ordering::Relaxed);
            }
        })
        .abort_handle()
    });
    (handle, bytes)
}

/// Decision for partial-mount cleanup based on whether our mount's `mount_id`
/// was pinned and what `/proc/self/mountinfo` currently shows:
/// - `Nothing`: path is unmounted (`Absent`), nothing to unmount.
/// - `Unmount(id)`: exact pinned `mount_id` matches the single unstacked
///   `keeper-folder` root FUSE mount — safe to pass to `verified_lazy_unmount`.
/// - `Refuse`: no known `mount_id` (even if a keeper-labeled mount appeared!),
///   foreign/stacked/nested mount, or mismatched `mount_id` — NEVER invoke
///   `fusermount3`, return `UnmountFailed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PartialCleanupAction {
    Nothing,
    Unmount(u64),
    Refuse,
}

pub(crate) fn decide_partial_cleanup_action(
    expected_mount_id: Option<u64>,
    target: UnmountTarget,
) -> PartialCleanupAction {
    match (expected_mount_id, target) {
        (_, UnmountTarget::Absent) => PartialCleanupAction::Nothing,
        (Some(want_id), UnmountTarget::Owned(found_id)) if found_id == want_id => {
            PartialCleanupAction::Unmount(want_id)
        }
        _ => PartialCleanupAction::Refuse,
    }
}

/// Cleans up a partially mounted folder after any error between `fusermount3`
/// and full readiness: kills & reaps `gocryptfs`, stops stderr drain, removes
/// `-ctlsock`, confirms `bare_fd` is `0000` BEFORE any lazy unmount, verifies
/// `/proc/self/mountinfo` identity (refusing `fusermount3` whenever no verified
/// `expected_mount_id` is known or on foreign, stacked, or replaced mounts),
/// lazily unmounts ONLY our pinned `mount_id`, and verifies the visible
/// `mount_point` identity and `0000` mode off-thread.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn cleanup_partial_mount(
    mut child: Option<Child>,
    stderr_drain: Option<AbortHandle>,
    fusermount3: &Path,
    mount_point: &Path,
    expected_mount_id: Option<u64>,
    ctl_path: &Path,
    bare_fd: &OwnedFd,
    bare_dev_ino: (u64, u64),
) -> Result<(), FolderError> {
    let mut first_err: Option<FolderError> = None;
    if let Some(ref mut proc) = child {
        if !kill_and_reap_child(proc, false).await {
            first_err = Some(FolderError::UnmountFailed(
                "gocryptfs process did not exit during partial-mount cleanup".into(),
            ));
        }
    }
    if let Some(handle) = stderr_drain {
        handle.abort();
    }
    let _ = fs::remove_file(ctl_path);
    // Confirm `0000` on `bare_fd` BEFORE attempting lazy unmount so we never
    // uncover a non-`0000` bare folder. `RelockFailed` takes priority.
    confirm_bare_relocked_async(bare_fd).await?;
    let mut refused_unmount = false;
    match inspect_unmount_target(mount_point, expected_mount_id) {
        Ok(target) => match decide_partial_cleanup_action(expected_mount_id, target) {
            PartialCleanupAction::Nothing => {}
            PartialCleanupAction::Unmount(mount_id) => {
                if let Err(err) = verified_lazy_unmount(fusermount3, mount_point, mount_id).await {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
            PartialCleanupAction::Refuse => {
                refused_unmount = true;
                if first_err.is_none() {
                    first_err = Some(FolderError::UnmountFailed(
                        "refusing to unmount unverified, foreign, stacked, or replaced mount during partial-mount cleanup".into(),
                    ));
                }
            }
        },
        Err(err) => {
            refused_unmount = true;
            if first_err.is_none() {
                first_err = Some(FolderError::UnmountFailed(err.to_string()));
            }
        }
    }
    if !refused_unmount {
        if let Err(err) = assert_bare_locked_at_async(mount_point, bare_fd, bare_dev_ino).await {
            if matches!(err, FolderError::RelockFailed(_)) {
                return Err(err);
            }
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub(crate) async fn wait_cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|&v| v).await;
}

pub(crate) fn combine_mount_and_cleanup(
    primary: FolderError,
    cleanup: Result<(), FolderError>,
) -> FolderError {
    match cleanup {
        Ok(()) => primary,
        Err(FolderError::RelockFailed(msg)) => {
            tracing::error!(
                %primary,
                %msg,
                "partial-mount cleanup failed to relock bare folder"
            );
            FolderError::RelockFailed(format!("{primary}; {msg}"))
        }
        Err(clean_err) => {
            tracing::error!(%primary, %clean_err, "partial-mount cleanup failed");
            FolderError::UnmountFailed(format!("{primary}; cleanup failed: {clean_err}"))
        }
    }
}

/// Outcome of verifying a path's `(st_dev, st_ino)` off `current_thread` while
/// racing cancellation (`wait_cancelled`), joining the blocking worker on
/// cancel and re-checking `*cancel.borrow()` before returning `Matched`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreSpawnCheck {
    Matched,
    Changed,
    Cancelled,
}

pub(crate) async fn verify_dev_ino_cancellable<F>(
    expected: (u64, u64),
    cancel: &mut watch::Receiver<bool>,
    stat_probe: F,
) -> PreSpawnCheck
where
    F: FnOnce() -> Option<(u64, u64)> + Send + 'static,
{
    if *cancel.borrow() {
        return PreSpawnCheck::Cancelled;
    }
    let mut task = tokio::task::spawn_blocking(stat_probe);
    let observed = tokio::select! {
        res = &mut task => res.ok().flatten(),
        () = wait_cancelled(cancel) => {
            let _ = task.await;
            return PreSpawnCheck::Cancelled;
        }
    };
    if *cancel.borrow() {
        return PreSpawnCheck::Cancelled;
    }
    if observed == Some(expected) {
        PreSpawnCheck::Matched
    } else {
        PreSpawnCheck::Changed
    }
}

/// One live mounted `gocryptfs` child owned by `keeper-key`.
pub(crate) struct MountedFolder {
    config: FolderConfig,
    cipher_dev_ino: (u64, u64),
    bare_dev_ino: (u64, u64),
    mount_id: u64,
    fusermount3: PathBuf,
    ctl_path: PathBuf,
    bare_fd: OwnedFd,
    child: Child,
    stderr_drain: Option<AbortHandle>,
}

impl Drop for MountedFolder {
    fn drop(&mut self) {
        if let Some(drain) = self.stderr_drain.take() {
            drain.abort();
        }
        let _ = self.child.start_kill();
        let _ = BareLockGuard::set_mode(&self.bare_fd, Mode::empty());
    }
}

impl MountedFolder {
    /// Mounts `config.cipher_dir` onto `config.mount_point` using the narrow
    /// `0300 -> fusermount3 -> 0000` window and a staged `0111` non-dumpable
    /// `gocryptfs` child pinned by `O_PATH` fd and fed `password.line()` on
    /// stdin.
    pub(crate) async fn mount(
        config: FolderConfig,
        password: &FolderPassword,
        runtime_dir: &Path,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Self, FolderError> {
        if *cancel.borrow() {
            return Err(FolderError::MountFailed("mount cancelled".into()));
        }
        validate_runtime_dir(runtime_dir)?;

        // Anchor `cipher_dir` via `O_PATH | O_NOFOLLOW` off `current_thread`
        // (including `fstat` and `fstatfs` to reject FUSE) so no synchronous
        // `fstatfs` ever runs on the async runtime thread.
        let uid = geteuid().as_raw();
        let cipher_dir_for_open = config.cipher_dir.clone();
        let mut cipher_task = tokio::task::spawn_blocking(move || {
            let cipher_fd = rfs::open(
                &cipher_dir_for_open,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|err| FolderError::MountFailed(format!("cannot open cipher_dir: {err}")))?;
            let cstat = rfs::fstat(&cipher_fd)?;
            if FileType::from_raw_mode(cstat.st_mode) != FileType::Directory || cstat.st_uid != uid
            {
                return Err(FolderError::MountFailed(
                    "cipher_dir is not a directory owned by this user".into(),
                ));
            }
            if is_fuse_magic(&rfs::fstatfs(&cipher_fd)?) {
                return Err(FolderError::MountFailed(
                    "cipher_dir must not reside on a FUSE mount".into(),
                ));
            }
            Ok::<_, FolderError>((cipher_fd, (cstat.st_dev, cstat.st_ino)))
        });
        let (cipher_fd, cipher_dev_ino) = tokio::select! {
            res = &mut cipher_task => res.map_err(|err| FolderError::MountFailed(err.to_string()))??,
            () = wait_cancelled(cancel) => {
                let _ = cipher_task.await;
                return Err(FolderError::MountFailed(
                    "mount cancelled while checking cipher_dir".into(),
                ));
            }
        };

        let fusermount3 = find_fusermount3()?;
        let gocryptfs_src = find_gocryptfs()?;
        // Stage FIRST into the validated 0700 runtime directory off the async
        // thread, THEN verify `--version` on the exact `0111` pinned fd.
        let rt_for_stage = runtime_dir.to_path_buf();
        let mut stage_task = tokio::task::spawn_blocking(move || {
            stage_non_dumpable_gocryptfs(&gocryptfs_src, &rt_for_stage)
        });
        let gocryptfs_exec = tokio::select! {
            res = &mut stage_task => res.map_err(|err| FolderError::MountFailed(err.to_string()))??,
            () = wait_cancelled(cancel) => {
                let _ = stage_task.await;
                return Err(FolderError::MountFailed("mount cancelled during staging".into()));
            }
        };
        let _version = tokio::select! {
            res = check_gocryptfs_version(&gocryptfs_exec) => res?,
            () = wait_cancelled(cancel) => {
                return Err(FolderError::MountFailed("mount cancelled during version check".into()));
            }
        };

        // Verify bare folder under `0400` (zero `ENOENT` window) and lock `0000`.
        let bare_fd = verify_and_lock_bare(&config.mount_point, Some(&fusermount3)).await?;
        let bare_stat = rfs::fstat(&bare_fd)?;
        let bare_dev_ino = (bare_stat.st_dev, bare_stat.st_ino);

        if *cancel.borrow() {
            return Err(FolderError::MountFailed("mount cancelled".into()));
        }

        let ctl_path = runtime_dir.join(CTL_NAME);

        // Narrow mount window: `0300` ONLY around `fusermount3`. Every exit
        // path from this `async` block drops `_guard` AND flows unconditionally
        // into `confirm_bare_relocked_async(&bare_fd).await?` BEFORE cleanup!
        let fuse_outcome: Result<OwnedFd, FolderError> = async {
            // Confirm `mount_point` was not swapped before opening `0300`
            // (off-thread and raced with cancel, joining the worker on cancel).
            let mp_check = config.mount_point.clone();
            match verify_dev_ino_cancellable(bare_dev_ino, cancel, move || {
                rfs::statat(rfs::CWD, &mp_check, AtFlags::SYMLINK_NOFOLLOW)
                    .ok()
                    .map(|st| (st.st_dev, st.st_ino))
            })
            .await
            {
                PreSpawnCheck::Matched => {}
                PreSpawnCheck::Cancelled => {
                    return Err(FolderError::MountFailed(
                        "mount cancelled before fusermount3".into(),
                    ));
                }
                PreSpawnCheck::Changed => {
                    return Err(FolderError::BareFolderDamaged(
                        "mount point changed before mount".into(),
                    ));
                }
            }
            let (parent_comm, child_comm) = socketpair(
                AddressFamily::UNIX,
                SocketType::STREAM,
                SocketFlags::CLOEXEC,
                None,
            )?;
            let comm_num = child_comm.as_raw_fd().to_string();

            let _guard = BareLockGuard::new(&bare_fd, Mode::WUSR | Mode::XUSR)?;
            // Inside the `0300` window we have `x`, so confirm `.keeper-closed`
            // is a regular file owned by this user via anchored `statat`.
            let sstat = rfs::statat(&bare_fd, BARE_SENTINEL, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|err| FolderError::BareFolderDamaged(format!("sentinel stat: {err}")))?;
            check_sentinel_owner_and_type(sstat.st_mode, sstat.st_uid, uid)?;

            // Confirm no mount appeared on `mount_point` right before spawning
            // `fusermount3`, so a single `Owned(id)` immediately after exit 0
            // is provably our newly created mount.
            if inspect_unmount_target(&config.mount_point, None)? != UnmountTarget::Absent {
                return Err(FolderError::AlreadyMounted);
            }

            let mut cmd = Command::new(&fusermount3);
            cmd.env_clear()
                .env("_FUSE_COMMFD", &comm_num)
                .args([
                    "-o",
                    "nosuid,nodev,fsname=keeper-folder,subtype=gocryptfs,max_read=131072",
                    "--",
                ])
                .arg(&config.mount_point)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .preserved_fds(vec![child_comm]);
            let mut fm = cmd.spawn().map_err(|err| {
                FolderError::MountFailed(format!("could not start fusermount3: {err}"))
            })?;
            // Parent closes its copy of `child_comm` immediately.
            drop(cmd);

            let received = tokio::select! {
                res = timeout(FUSE_COMM_WAIT, recv_fuse_fd_async(parent_comm)) => Some(res),
                () = wait_cancelled(cancel) => {
                    let _ = fm.kill().await;
                    None
                }
            };
            let status = match timeout(FUSE_COMM_WAIT, fm.wait()).await {
                Ok(res) => res.map_err(FolderError::from),
                Err(_) => {
                    let _ = fm.kill().await;
                    let _ = timeout(CHILD_WAIT, fm.wait()).await;
                    Err(FolderError::MountFailed("fusermount3 did not exit".into()))
                }
            };
            // Drop `_guard` RIGHT HERE so `0000` is restored underneath the
            // mount before any error handling or lazy unmount runs.
            drop(_guard);
            match (received, status) {
                (None, _) => Err(FolderError::MountFailed(
                    "mount cancelled during fusermount3".into(),
                )),
                (Some(Ok(Ok(fd))), Ok(st)) if st.success() => Ok(fd),
                (Some(Err(_)), _) => Err(FolderError::MountFailed(
                    "timed out waiting for FUSE fd".into(),
                )),
                (Some(Ok(Err(err))), _) => Err(FolderError::MountFailed(format!(
                    "fusermount3 failed to pass FUSE fd: {err}"
                ))),
                (Some(Ok(Ok(_))), Ok(st)) => Err(FolderError::MountFailed(format!(
                    "fusermount3 exited with {st}"
                ))),
                (Some(Ok(Ok(_))), Err(err)) => Err(err),
            }
        }
        .await;

        // B5 + Bloker 1/2: ALWAYS confirm `0000` on `bare_fd` off-thread BEFORE
        // proceeding to ANY async lazy unmount or starting `gocryptfs`. ANY
        // relock error maps to `RelockFailed` so callers treat it as a fatal
        // teardown failure without uncovering the bare folder via lazy unmount.
        confirm_bare_relocked_async(&bare_fd).await?;
        let fuse_fd = match fuse_outcome {
            Ok(fd) => fd,
            Err(err) => {
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    None,
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(err, clean));
            }
        };

        // Pin the exact `mount_id` created by `fusermount3` before starting
        // `gocryptfs` so any partial-mount cleanup refuses foreign, stacked, or
        // replaced mounts.
        let partial_mount_id = match inspect_unmount_target(&config.mount_point, None) {
            Ok(UnmountTarget::Owned(id)) => id,
            Ok(UnmountTarget::ForeignOrStacked) => {
                drop(fuse_fd);
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    None,
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed(
                        "foreign or stacked mount detected after fusermount3".into(),
                    ),
                    clean,
                ));
            }
            Ok(UnmountTarget::Absent) => {
                drop(fuse_fd);
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    None,
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed(
                        "mount missing from mountinfo after fusermount3".into(),
                    ),
                    clean,
                ));
            }
            Err(err) => {
                drop(fuse_fd);
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    None,
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed(format!(
                        "could not inspect mountinfo after fusermount3: {err}"
                    )),
                    clean,
                ));
            }
        };

        if *cancel.borrow() {
            drop(fuse_fd);
            let clean = cleanup_partial_mount(
                None,
                None,
                &fusermount3,
                &config.mount_point,
                Some(partial_mount_id),
                &ctl_path,
                &bare_fd,
                bare_dev_ino,
            )
            .await;
            return Err(combine_mount_and_cleanup(
                FolderError::MountFailed("mount cancelled".into()),
                clean,
            ));
        }

        // Re-verify `cipher_dir` identity off-thread right before starting
        // `gocryptfs`, racing with `cancel` (joining the worker on cancel) and
        // re-checking `*cancel.borrow()` immediately before spawn so
        // cancellation never spawns `gocryptfs` or delivers the password.
        let cipher_check = config.cipher_dir.clone();
        match verify_dev_ino_cancellable(cipher_dev_ino, cancel, move || {
            rfs::statat(rfs::CWD, &cipher_check, AtFlags::SYMLINK_NOFOLLOW)
                .ok()
                .map(|st| (st.st_dev, st.st_ino))
        })
        .await
        {
            PreSpawnCheck::Matched => {}
            PreSpawnCheck::Cancelled => {
                drop(fuse_fd);
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    Some(partial_mount_id),
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed("mount cancelled before starting gocryptfs".into()),
                    clean,
                ));
            }
            PreSpawnCheck::Changed => {
                drop(fuse_fd);
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    Some(partial_mount_id),
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed("cipher_dir changed before starting gocryptfs".into()),
                    clean,
                ));
            }
        }
        if *cancel.borrow() {
            drop(fuse_fd);
            let clean = cleanup_partial_mount(
                None,
                None,
                &fusermount3,
                &config.mount_point,
                Some(partial_mount_id),
                &ctl_path,
                &bare_fd,
                bare_dev_ino,
            )
            .await;
            return Err(combine_mount_and_cleanup(
                FolderError::MountFailed("mount cancelled right before starting gocryptfs".into()),
                clean,
            ));
        }

        // Start the `0111` non-dumpable `gocryptfs` child directly from its
        // pinned `O_PATH` descriptor (`/proc/self/fd/<fd>`) with `/dev/fd/<N>`
        // and password over stdin pipe.
        let _ = fs::remove_file(&ctl_path);
        let dev_fd = format!("/dev/fd/{}", fuse_fd.as_raw_fd());
        let mut cmd = Command::new(gocryptfs_exec.proc_fd_path());
        cmd.arg0(&gocryptfs_exec.path)
            .env_clear()
            .env("GOTRACEBACK", "none")
            .args(["-fg", "-q", "-nosyslog", "-readdirplus", "-ctlsock"])
            .arg(&ctl_path)
            .arg(&config.cipher_dir)
            .arg(&dev_fd)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .preserved_fds(vec![fuse_fd]);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                drop(cmd);
                let clean = cleanup_partial_mount(
                    None,
                    None,
                    &fusermount3,
                    &config.mount_point,
                    Some(partial_mount_id),
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed(format!("could not start gocryptfs: {err}")),
                    clean,
                ));
            }
        };
        drop(cmd);
        drop(gocryptfs_exec);
        drop(cipher_fd);

        // Start draining child stderr IMMEDIATELY so a noisy startup can never
        // block the child on pipe write, while never forwarding raw stderr text
        // into holder logs.
        let (stderr_drain, stderr_bytes) = spawn_stderr_drain(child.stderr.take());

        // Deliver `FolderPassword::line()` through stdin and close immediately.
        let write_result = async {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("gocryptfs stdin unavailable"))?;
            let line = password.line();
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
            drop(stdin);
            Ok::<(), io::Error>(())
        }
        .await;
        if let Err(err) = write_result {
            let clean = cleanup_partial_mount(
                Some(child),
                stderr_drain,
                &fusermount3,
                &config.mount_point,
                Some(partial_mount_id),
                &ctl_path,
                &bare_fd,
                bare_dev_ino,
            )
            .await;
            return Err(combine_mount_and_cleanup(
                FolderError::MountFailed(format!("failed to deliver password to gocryptfs: {err}")),
                clean,
            ));
        }

        // Wait until the FUSE mount itself answers `open(O_RDONLY|O_DIRECTORY)`
        // and reports `FUSE_SUPER_MAGIC` BEFORE talking to `-ctlsock`:
        // `gocryptfs` binds `-ctlsock` before `fs.Mount()` wires `Inode.bridge`.
        let mount_probe = config.mount_point.clone();
        let ready = tokio::task::spawn_blocking(move || {
            let fd = rfs::open(
                &mount_probe,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let st = rfs::fstatfs(&fd)?;
            if !is_fuse_magic(&st) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "mount point is not backed by FUSE",
                ));
            }
            Ok(())
        });
        let ready_ok = tokio::select! {
            () = wait_cancelled(cancel) => {
                Err("mount cancelled while waiting for gocryptfs".into())
            }
            res = timeout(MOUNT_READY, ready) => match res {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(err))) => Err(format!("mounted folder did not answer: {err}")),
                Ok(Err(err)) => Err(format!("mount readiness task failed: {err}")),
                Err(_) => Err("gocryptfs did not become ready in time".into()),
            },
            status = child.wait() => {
                let emitted = stderr_bytes.load(Ordering::Relaxed);
                match status {
                    Ok(st) => Err(format!(
                        "gocryptfs exited before ready ({st}, stderr_bytes={emitted})"
                    )),
                    Err(err) => Err(format!(
                        "waiting for gocryptfs failed before ready ({err}, stderr_bytes={emitted})"
                    )),
                }
            }
        };
        if let Err(reason) = ready_ok {
            let clean = cleanup_partial_mount(
                Some(child),
                stderr_drain,
                &fusermount3,
                &config.mount_point,
                Some(partial_mount_id),
                &ctl_path,
                &bare_fd,
                bare_dev_ino,
            )
            .await;
            return Err(combine_mount_and_cleanup(
                FolderError::MountFailed(reason),
                clean,
            ));
        }

        // Now that FUSE is live and `Inode.bridge` is initialized, wait briefly
        // for `-ctlsock` to answer `EncryptPath` with `ErrNo == 0` and confirm
        // the exact `partial_mount_id` of our unstacked root `fuse.gocryptfs`
        // mount.
        let ctl_deadline = Instant::now() + HELPER_WAIT;
        let mount_id = loop {
            if *cancel.borrow() {
                let clean = cleanup_partial_mount(
                    Some(child),
                    stderr_drain,
                    &fusermount3,
                    &config.mount_point,
                    Some(partial_mount_id),
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed("mount cancelled while waiting for ctlsock".into()),
                    clean,
                ));
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    let emitted = stderr_bytes.load(Ordering::Relaxed);
                    let clean = cleanup_partial_mount(
                        None,
                        stderr_drain,
                        &fusermount3,
                        &config.mount_point,
                        Some(partial_mount_id),
                        &ctl_path,
                        &bare_fd,
                        bare_dev_ino,
                    )
                    .await;
                    return Err(combine_mount_and_cleanup(
                        FolderError::MountFailed(format!(
                            "gocryptfs exited before ctlsock ready ({status}, stderr_bytes={emitted})"
                        )),
                        clean,
                    ));
                }
                Ok(None) => {}
                Err(err) => {
                    let clean = cleanup_partial_mount(
                        Some(child),
                        stderr_drain,
                        &fusermount3,
                        &config.mount_point,
                        Some(partial_mount_id),
                        &ctl_path,
                        &bare_fd,
                        bare_dev_ino,
                    )
                    .await;
                    return Err(combine_mount_and_cleanup(
                        FolderError::MountFailed(format!(
                            "could not poll gocryptfs before ctlsock ready: {err}"
                        )),
                        clean,
                    ));
                }
            }
            if durability::probe_ctl(&ctl_path).await.is_ok() {
                let probed = tokio::select! {
                    res = expected_fuse_mount_async(
                        config.mount_point.clone(),
                        Some(partial_mount_id),
                    ) => res,
                    () = wait_cancelled(cancel) => continue,
                };
                if let Ok(Some(id)) = probed {
                    break id;
                }
            }
            if Instant::now() >= ctl_deadline {
                let clean = cleanup_partial_mount(
                    Some(child),
                    stderr_drain,
                    &fusermount3,
                    &config.mount_point,
                    Some(partial_mount_id),
                    &ctl_path,
                    &bare_fd,
                    bare_dev_ino,
                )
                .await;
                return Err(combine_mount_and_cleanup(
                    FolderError::MountFailed(
                        "gocryptfs control socket did not become ready in time".into(),
                    ),
                    clean,
                ));
            }
            tokio::select! {
                () = wait_cancelled(cancel) => {}
                () = sleep(Duration::from_millis(50)) => {}
            }
        };

        Ok(Self {
            config,
            cipher_dev_ino,
            bare_dev_ino,
            mount_id,
            fusermount3,
            ctl_path,
            bare_fd,
            child,
            stderr_drain,
        })
    }

    pub(crate) fn mount_point(&self) -> &Path {
        &self.config.mount_point
    }

    pub(crate) fn cipher_dir(&self) -> &Path {
        &self.config.cipher_dir
    }

    pub(crate) fn cipher_dev_ino(&self) -> (u64, u64) {
        self.cipher_dev_ino
    }

    pub(crate) fn ctl_path(&self) -> &Path {
        &self.ctl_path
    }

    pub(crate) fn child_pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Blocking-safe, cancellable liveness check (runs FUSE `statfs` inside
    /// `spawn_blocking`, raced with owned child exit AND `cancel`): returns
    /// `Some(true)` if the child is alive and our single unstacked root
    /// `fuse.gocryptfs` (`keeper-folder`, matching `mount_id`) mount answers,
    /// `Some(false)` if dead/lost/stacked/replaced, or `None` if cancelled.
    pub(crate) async fn is_alive_cancellable(
        &mut self,
        cancel: &mut watch::Receiver<bool>,
    ) -> Option<bool> {
        let mp = self.config.mount_point.clone();
        let mount_id = self.mount_id;
        race_alive_with_cancel(&mut self.child, cancel, async move {
            matches!(
                expected_fuse_mount_async(mp, Some(mount_id)).await,
                Ok(Some(_))
            )
        })
        .await
    }

    /// Pure non-blocking commit-point check (NEVER invokes FUSE `statfs` on
    /// `current_thread`): verifies `child.try_wait() == Ok(None)` and exact
    /// unstacked `mount_id` presence in `/proc/self/mountinfo`.
    pub(crate) fn is_alive_nonblocking(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
            && matches!(
                expected_mountinfo_present(&self.config.mount_point, self.mount_id),
                Ok(true)
            )
    }

    /// Plaintext relative path of the pair marker inside the mount
    /// (`.keeper-internal/pair`), for `Q-9` ciphertext flushing.
    pub(crate) fn pair_marker_rel() -> String {
        format!("{}/{PAIR_MARKER}", keeper_paths::protection::HIDDEN_DIR)
    }

    /// Directory inside the mount holding the pair marker (`<mount>/.keeper-internal`).
    pub(crate) fn pair_marker_dir(&self) -> PathBuf {
        hidden_dir(&self.config.mount_point)
    }

    /// Awaits unexpected exit of the `gocryptfs` child process.
    pub(crate) async fn wait_exit(&mut self) -> io::Result<std::process::ExitStatus> {
        self.child.wait().await
    }

    /// Tears down after an unexpected `gocryptfs` exit OR mount-identity loss
    /// (stacked/replaced mount while our child may still be alive): ALWAYS
    /// `SIGKILL`s + reaps the owned `gocryptfs` child, confirms `0000` on
    /// `bare_fd` off-thread, refuses to call `fusermount3` on any foreign,
    /// stacked, or replaced mount, lazily unmounts ONLY our verified `mount_id`,
    /// and verifies the visible `mount_point` identity and `0000` off-thread.
    pub(crate) async fn clean_after_death(mut self) -> Result<(), FolderError> {
        let exited = kill_and_reap_child(&mut self.child, false).await;
        if let Some(drain) = self.stderr_drain.take() {
            drain.abort();
        }
        let _ = fs::remove_file(&self.ctl_path);
        confirm_bare_relocked_async(&self.bare_fd).await?;

        let mut unmount_err: Option<FolderError> = None;
        match inspect_unmount_target(&self.config.mount_point, Some(self.mount_id)) {
            Ok(UnmountTarget::Absent) => {}
            Ok(UnmountTarget::Owned(_)) => {
                if let Err(err) = verified_lazy_unmount(
                    &self.fusermount3,
                    &self.config.mount_point,
                    self.mount_id,
                )
                .await
                {
                    unmount_err = Some(err);
                }
            }
            Ok(UnmountTarget::ForeignOrStacked) => {
                unmount_err = Some(FolderError::UnmountFailed(
                    "refusing to unmount foreign, stacked, or replaced mount after child death"
                        .into(),
                ));
            }
            Err(err) => {
                unmount_err = Some(FolderError::UnmountFailed(err.to_string()));
            }
        }
        if let Some(err) = unmount_err {
            return Err(err);
        }
        if !exited {
            return Err(FolderError::UnmountFailed(
                "gocryptfs process did not exit after SIGKILL".into(),
            ));
        }
        assert_bare_locked_at_async(&self.config.mount_point, &self.bare_fd, self.bare_dev_ino)
            .await?;
        Ok(())
    }

    /// Cleanly unmounts the folder: verifies `/proc/self/mountinfo` identity
    /// (`mount_id` + single unstacked `keeper-folder` FUSE) before EVERY
    /// `fusermount3 -u` or `-u -z` call, bounds grace-window `fusermount3 -u`
    /// and `mount_status` probes by `deadline` so frozen FUSE always escalates
    /// to lazy unmount + `kill`, ALWAYS terminates & reaps the owned `gocryptfs`
    /// child (even when unmount is refused due to foreign/stacked/replaced
    /// mounts), confirms `0000` on `bare_fd` off-thread, and verifies the
    /// visible bare-folder identity + `0000` off-thread.
    pub(crate) async fn unmount(mut self) -> Result<BusyScan, FolderError> {
        let mut busy = BusyScan::default();
        let deadline = Instant::now() + UNMOUNT_GRACE;
        let mut unmounted = false;
        let mut identity_error: Option<FolderError> = None;
        let mut unmount_error: Option<FolderError> = None;
        let mut pending_probes: Vec<JoinHandle<io::Result<MountStatus>>> = Vec::new();

        loop {
            match inspect_unmount_target(&self.config.mount_point, Some(self.mount_id)) {
                Ok(UnmountTarget::Absent) => {
                    unmounted = true;
                    break;
                }
                Ok(UnmountTarget::ForeignOrStacked) => {
                    identity_error = Some(FolderError::UnmountFailed(
                        "refusing to unmount foreign, stacked, or replaced mount".into(),
                    ));
                    break;
                }
                Err(err) => {
                    identity_error = Some(FolderError::UnmountFailed(err.to_string()));
                    break;
                }
                Ok(UnmountTarget::Owned(_)) => {}
            }

            let step = timeout_at(
                deadline,
                run_fusermount(&self.fusermount3, &["-u"], &self.config.mount_point),
            )
            .await;
            match step {
                Ok(Ok(true)) => {
                    unmounted = true;
                    break;
                }
                Ok(Ok(false)) => {}
                Ok(Err(err)) => {
                    tracing::warn!(%err, "fusermount3 -u failed during grace window; escalating");
                    break;
                }
                Err(_) => {
                    tracing::warn!(
                        "fusermount3 -u timed out during unmount grace window; escalating"
                    );
                    break;
                }
            }

            if Instant::now() >= deadline {
                break;
            }
            let mp = self.config.mount_point.clone();
            match poll_unmount_status_bounded(deadline, move || mount_status(&mp)).await {
                Ok(true) => {
                    unmounted = true;
                    break;
                }
                Ok(false) => {}
                Err(pending) => {
                    tracing::warn!(
                        "mount_status check timed out on frozen FUSE during unmount grace; escalating"
                    );
                    pending_probes.push(pending);
                    break;
                }
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            sleep(UNMOUNT_POLL.min(deadline.saturating_duration_since(now))).await;
        }

        if !unmounted && identity_error.is_none() {
            let skip: Vec<u32> = self.child_pid().into_iter().collect();
            let mp = self.config.mount_point.clone();
            busy = tokio::task::spawn_blocking(move || find_busy_holders(&mp, &skip))
                .await
                .unwrap_or(BusyScan {
                    proc_unreadable: true,
                    ..BusyScan::default()
                });
            for holder in &busy.holders {
                let drive = drive_label(&holder.path, &self.config.mount_point);
                tracing::warn!(
                    pid = holder.pid,
                    comm = %holder.comm,
                    kind = ?holder.kind,
                    drive = %drive,
                    "holder kept closed folder busy at full lock"
                );
            }
            if busy.is_incomplete() {
                tracing::warn!(
                    unreadable_same_uid = busy.unreadable_same_uid,
                    proc_errors = busy.proc_errors,
                    proc_unreadable = busy.proc_unreadable,
                    "busy-holder scan was incomplete; callers should hold all drives"
                );
            }
            match inspect_unmount_target(&self.config.mount_point, Some(self.mount_id)) {
                Ok(UnmountTarget::Absent) => {}
                Ok(UnmountTarget::Owned(_)) => {
                    if let Err(err) = verified_lazy_unmount(
                        &self.fusermount3,
                        &self.config.mount_point,
                        self.mount_id,
                    )
                    .await
                    {
                        unmount_error = Some(err);
                    }
                }
                Ok(UnmountTarget::ForeignOrStacked) => {
                    identity_error = Some(FolderError::UnmountFailed(
                        "refusing to lazy-unmount foreign, stacked, or replaced mount".into(),
                    ));
                }
                Err(err) => {
                    identity_error = Some(FolderError::UnmountFailed(err.to_string()));
                }
            }
        }

        // Wait for `gocryptfs` to exit; escalate SIGTERM -> SIGKILL (or SIGKILL
        // immediately on unmount/identity error) and require confirmed exit so
        // no orphaned process retains the key in memory.
        let graceful_first = identity_error.is_none() && unmount_error.is_none();
        let exited = kill_and_reap_child(&mut self.child, graceful_first).await;
        if identity_error.is_none() {
            for pending in pending_probes {
                let _ = timeout(CHILD_WAIT, pending).await;
            }
        }
        if let Some(drain) = self.stderr_drain.take() {
            drain.abort();
        }
        let _ = fs::remove_file(&self.ctl_path);
        confirm_bare_relocked_async(&self.bare_fd).await?;

        if let Some(err) = identity_error {
            return Err(err);
        }
        if let Some(err) = unmount_error {
            return Err(err);
        }
        if !exited {
            return Err(FolderError::UnmountFailed(
                "gocryptfs process did not exit after SIGKILL".into(),
            ));
        }
        assert_bare_locked_at_async(&self.config.mount_point, &self.bare_fd, self.bare_dev_ino)
            .await?;
        Ok(busy)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn for_test(
        mount_point: PathBuf,
        cipher_dir: PathBuf,
        bare_fd: OwnedFd,
        bare_dev_ino: (u64, u64),
        mount_id: u64,
        fusermount3: PathBuf,
        ctl_path: PathBuf,
        child: Child,
    ) -> Self {
        Self {
            config: FolderConfig {
                version: CONFIG_VERSION,
                mount_point,
                cipher_dir,
            },
            cipher_dev_ino: (0, 0),
            bare_dev_ino,
            mount_id,
            fusermount3,
            ctl_path,
            bare_fd,
            child,
            stderr_drain: None,
        }
    }
}

/// Ensures the bare sentinel path exists inside `mount_point` (helper re-export
/// for tests).
#[cfg(test)]
pub(crate) fn sentinel_path(mount_point: &Path) -> PathBuf {
    keeper_paths::protection::bare_sentinel(mount_point)
}
