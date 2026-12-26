//! One closed `gocryptfs` folder owned by `keeper-key` (AD-5, AD-12, AD-17,
//! AD-24, `research/spike-folder-and-restart.md`).
//!
//! - Switched off unless `<data_dir>/protection/folder.json` exists.
//! - Bare mount point stays `0000` at rest and holds only `.keeper-closed`;
//!   empty `{}` or any extra entry refuses the mount (`E02-REQ-10, 11`).
//! - Mounting opens the bare folder with `O_PATH`, raises it to `0300` only
//!   around `fusermount3` (`_FUSE_COMMFD` + `SCM_RIGHTS`), and immediately
//!   restores `0000` on the covered fd before starting `gocryptfs` on
//!   `/dev/fd/N`.
//! - `gocryptfs` `< 2.7.0` is refused (`Q-9`). The verified binary is staged
//!   into `RuntimeDirectory` as mode `0111` (execute-only) so `execve` keeps
//!   `dumpable = 0` alongside inherited `RLIMIT_CORE = 0` (`E02-REQ-08`).
//! - Password (`FolderPassword::line()`) goes through piped stdin alone and is
//!   wiped immediately (`INV-3`). Zero `unsafe` code.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, IoSliceMut, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use command_fds::CommandFdExt as _;
use keeper_paths::protection::{folder_config, hidden_dir, real, BARE_SENTINEL, PAIR_MARKER};
use keeper_vault::FolderPassword;
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use rustix::net::{
    recvmsg, socketpair, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags,
    SocketFlags, SocketType,
};
use rustix::process::{geteuid, kill_process, Pid, Signal};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout, Instant};

use crate::durability;

const CONFIG_VERSION: u8 = 1;
const MOST_CONFIG: usize = 16 * 1024;
const SENTINEL_TEXT: &[u8] = b"keeper's closed folder is locked; do not put files here\n";
const MIN_GOCRYPTFS: (u64, u64, u64) = (2, 7, 0);
const MOUNT_READY: Duration = Duration::from_secs(15);
const UNMOUNT_GRACE: Duration = Duration::from_secs(5);
const UNMOUNT_POLL: Duration = Duration::from_millis(200);
const CHILD_WAIT: Duration = Duration::from_secs(3);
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

    /// Validates path invariants (absolute, clean, distinct, non-nesting,
    /// disjoint from `real_data`, non-symlink, owned by current UID).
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
                    "{label} must be a clean absolute path"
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

fn is_clean_absolute(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let mut normals = 0usize;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(_) => normals += 1,
            _ => return false,
        }
    }
    normals > 0
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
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
    #[error("no runtime directory available for staging non-dumpable gocryptfs")]
    NoRuntimeDir,
    #[error("closed folder mount failed: {0}")]
    MountFailed(String),
    #[error("closed folder unmount failed: {0}")]
    UnmountFailed(String),
    #[error("closed folder I/O failed: {0}")]
    Io(#[from] io::Error),
}

impl From<Errno> for FolderError {
    fn from(errno: Errno) -> Self {
        Self::Io(errno.into())
    }
}

/// Whether `mount_point` currently has no mount, a live mount, or a dead FUSE
/// mount (`ENOTCONN` / `ECONNABORTED`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountStatus {
    None,
    Live,
    Dead,
}

/// Parses `/proc/self/mountinfo` to check whether `target` is listed as a mount
/// point (column 5, 0-based index 4, with octal escape decoding).
pub(crate) fn parse_mountinfo(contents: &str, target: &Path) -> bool {
    let want = target.as_os_str().as_bytes();
    for line in contents.lines() {
        let Some(field) = line.split(' ').nth(4) else {
            continue;
        };
        if unescape_mountinfo(field).as_slice() == want {
            return true;
        }
    }
    false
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

/// Inspects `mount_point` via `statvfs` and `/proc/self/mountinfo`.
pub fn mount_status(target: &Path) -> io::Result<MountStatus> {
    let listed = parse_mountinfo(&fs::read_to_string("/proc/self/mountinfo")?, target);
    match rfs::statvfs(target) {
        Ok(_) => Ok(if listed {
            MountStatus::Live
        } else {
            MountStatus::None
        }),
        Err(Errno::NOTCONN | Errno::CONNABORTED) => Ok(MountStatus::Dead),
        Err(Errno::ACCESS) => Ok(if listed {
            MountStatus::Live
        } else {
            MountStatus::None
        }),
        Err(err) => {
            if listed {
                Ok(MountStatus::Dead)
            } else {
                Err(err.into())
            }
        }
    }
}

/// Parses `gocryptfs --version` output and returns `(major, minor, patch)` if
/// it meets `>= 2.7.0` (rejecting prereleases of `2.7.0` itself).
pub(crate) fn parse_gocryptfs_version(stdout: &str) -> Option<(u64, u64, u64)> {
    let mut tokens = stdout.split_whitespace();
    let first = tokens.next()?;
    if first != "gocryptfs" {
        return None;
    }
    let raw = tokens.next()?.trim_end_matches(';');
    let raw = raw.strip_prefix('v').unwrap_or(raw);
    let (core, suffix) = match raw.split_once('-') {
        Some((core, rest)) => (core, Some(rest)),
        None => (raw, None),
    };
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch: u64 = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let version = (major, minor, patch);
    if version < MIN_GOCRYPTFS {
        return None;
    }
    // Reject prerelease tags on 2.7.0 itself (e.g. 2.7.0-rc1), while allowing
    // git-describe builds after 2.7.0 (e.g. 2.7.0-3-gabcdef) and >= 2.7.1.
    if version == MIN_GOCRYPTFS {
        if let Some(tag) = suffix {
            let post_release = tag.split_once('-').is_some_and(|(commits, rev)| {
                !commits.is_empty()
                    && commits.bytes().all(|b| b.is_ascii_digit())
                    && rev.starts_with('g')
            });
            if !post_release {
                return None;
            }
        }
    }
    Some(version)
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

fn find_fusermount3() -> Result<PathBuf, FolderError> {
    find_tool(
        "fusermount3",
        &["/run/wrappers/bin/fusermount3", "/usr/bin/fusermount3"],
    )
    .ok_or_else(|| FolderError::MissingTool("fusermount3".into()))
}

fn find_gocryptfs() -> Result<PathBuf, FolderError> {
    find_tool(
        "gocryptfs",
        &["/run/current-system/sw/bin/gocryptfs", "/usr/bin/gocryptfs"],
    )
    .ok_or_else(|| FolderError::MissingTool("gocryptfs".into()))
}

/// Runs `gocryptfs --version` and refuses any binary older than `2.7.0`.
pub(crate) async fn check_gocryptfs_version(binary: &Path) -> Result<(u64, u64, u64), FolderError> {
    let output = timeout(
        Duration::from_secs(5),
        Command::new(binary)
            .arg("--version")
            .env_clear()
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| FolderError::MountFailed("gocryptfs --version timed out".into()))??;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        return Err(FolderError::GocryptfsTooOld {
            found: format!("exit {}", output.status),
        });
    }
    parse_gocryptfs_version(&stdout).ok_or(FolderError::GocryptfsTooOld { found: stdout })
}

/// Copies the verified `gocryptfs` binary into `runtime_dir` with mode `0111`
/// (execute-only) so the Linux kernel sets `dumpable = 0` across `execve`
/// (`E02-REQ-08`, spike §B).
pub(crate) fn stage_non_dumpable_gocryptfs(
    source: &Path,
    runtime_dir: &Path,
) -> Result<PathBuf, FolderError> {
    let real_src = fs::canonicalize(source)?;
    let src_meta = fs::metadata(&real_src)?;
    let fingerprint = format!("{}:{}", src_meta.dev(), src_meta.ino());
    let dest = runtime_dir.join(EXEC_COPY_NAME);
    let stamp = runtime_dir.join(EXEC_SRC_NAME);
    let uid = geteuid().as_raw();

    if fs::read_to_string(&stamp).ok().as_deref() == Some(fingerprint.as_str()) {
        if let Ok(meta) = fs::symlink_metadata(&dest) {
            if meta.file_type().is_file()
                && meta.uid() == uid
                && (meta.permissions().mode() & 0o777) == 0o111
            {
                return Ok(dest);
            }
        }
    }

    let stage = runtime_dir.join(EXEC_STAGE_NAME);
    let _ = fs::remove_file(&stage);
    fs::copy(&real_src, &stage)?;
    fs::set_permissions(&stage, fs::Permissions::from_mode(0o111))?;
    fs::rename(&stage, &dest)?;
    fs::write(&stamp, &fingerprint)?;
    Ok(dest)
}

/// RAII guard that unconditionally restores `0000` on an `O_PATH` directory fd
/// via `/proc/self/fd/<N>`, even if the mount fails or an error returns early.
struct BareLockGuard<'a> {
    fd: &'a OwnedFd,
}

impl<'a> BareLockGuard<'a> {
    fn set_mode(fd: &OwnedFd, mode: Mode) -> io::Result<()> {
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

/// Explicit one-time setup helper (for `stand_in` and future migration):
/// creates `mount_point` if absent, writes `.keeper-closed` (`0400`) if empty,
/// and locks the bare folder to `0000`. NEVER called during locked start,
/// `--clean`, or normal unlock.
pub fn prepare_bare_folder(mount_point: &Path) -> Result<(), FolderError> {
    if !is_clean_absolute(mount_point) {
        return Err(FolderError::Config(
            "mount_point must be a clean absolute path".into(),
        ));
    }
    if fs::symlink_metadata(mount_point).is_err() {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700).create(mount_point)?;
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
        if FileType::from_raw_mode(sstat.st_mode) != FileType::RegularFile
            || sstat.st_uid != geteuid().as_raw()
        {
            return Err(FolderError::BareFolderDamaged(
                ".keeper-closed is not a regular file owned by this user".into(),
            ));
        }
    } else {
        return Err(FolderError::BareFolderNotEmpty);
    }
    drop(read_fd);
    // `_guard` drops here and sets mode 0000.
    Ok(())
}

/// Clears a dead FUSE mount (`ENOTCONN`), refuses a live mount, verifies that
/// the bare folder contains **only** the regular `.keeper-closed` sentinel
/// (refusing empty `{}` and any extra entry!), restores `0000`, and returns the
/// pinned `O_PATH` descriptor of the bare directory.
pub(crate) async fn verify_and_lock_bare(
    mount_point: &Path,
    fusermount3: Option<&Path>,
) -> Result<OwnedFd, FolderError> {
    match mount_status(mount_point)? {
        MountStatus::None => {}
        MountStatus::Live => return Err(FolderError::AlreadyMounted),
        MountStatus::Dead => {
            let tool = match fusermount3 {
                Some(path) => path.to_path_buf(),
                None => find_fusermount3()?,
            };
            lazy_unmount(&tool, mount_point).await?;
            if mount_status(mount_point)? != MountStatus::None {
                return Err(FolderError::UnmountFailed(
                    "dead mount did not clear after fusermount3 -u -z".into(),
                ));
            }
        }
    }

    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let bare_fd = rfs::open(mount_point, flags, Mode::empty())
        .map_err(|err| FolderError::BareFolderDamaged(format!("cannot open bare folder: {err}")))?;
    let stat = rfs::fstat(&bare_fd)?;
    let uid = geteuid().as_raw();
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory || stat.st_uid != uid {
        return Err(FolderError::BareFolderDamaged(
            "mount point is not a directory owned by this user".into(),
        ));
    }

    // Temporarily open `0500` (read+search, never write) to inspect contents;
    // `_guard` unconditionally restores `0000` on every exit path.
    {
        let _guard = BareLockGuard::new(&bare_fd, Mode::RUSR | Mode::XUSR)?;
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
            return Err(FolderError::BareFolderDamaged(
                "bare folder is empty (missing .keeper-closed sentinel)".into(),
            ));
        }
        if entries.len() != 1 || entries[0] != OsStr::new(BARE_SENTINEL) {
            return Err(FolderError::BareFolderNotEmpty);
        }
        let sstat = rfs::statat(&read_fd, BARE_SENTINEL, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(sstat.st_mode) != FileType::RegularFile || sstat.st_uid != uid {
            return Err(FolderError::BareFolderDamaged(
                ".keeper-closed is not a regular file owned by this user".into(),
            ));
        }
    }

    // Double-check the mode is `0000` after `_guard` dropped.
    let after = rfs::fstat(&bare_fd)?;
    if (after.st_mode & 0o777) != 0 {
        return Err(FolderError::BareFolderDamaged(
            "bare folder mode could not be locked to 0000".into(),
        ));
    }
    Ok(bare_fd)
}

/// Startup and `ExecStopPost` cleanup (`keeperd --keep-key --clean`).
/// Returns `Ok(false)` when no closed folder is configured (switched off).
pub async fn clean_closed_folder(data_dir: &Path) -> Result<bool, FolderError> {
    let Some(cfg) = FolderConfig::load(data_dir)? else {
        return Ok(false);
    };
    let _bare_fd = verify_and_lock_bare(&cfg.mount_point, None).await?;
    Ok(true)
}

async fn run_fusermount(tool: &Path, args: &[&str], mount_point: &Path) -> io::Result<bool> {
    let output = timeout(
        Duration::from_secs(5),
        Command::new(tool)
            .args(args)
            .arg("--")
            .arg(mount_point)
            .env_clear()
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "fusermount3 timed out"))??;
    Ok(output.status.success())
}

async fn lazy_unmount(tool: &Path, mount_point: &Path) -> Result<(), FolderError> {
    if !run_fusermount(tool, &["-u", "-z"], mount_point).await? {
        return Err(FolderError::UnmountFailed(
            "fusermount3 -u -z failed".into(),
        ));
    }
    Ok(())
}

/// Receives the `/dev/fuse` descriptor sent by `fusermount3` over `_FUSE_COMMFD`
/// with `SCM_RIGHTS` and `MSG_CMSG_CLOEXEC` (zero `unsafe`).
fn recv_fuse_fd(parent_comm: &OwnedFd) -> io::Result<OwnedFd> {
    let mut byte = [0u8; 1];
    let mut iov = [IoSliceMut::new(&mut byte)];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let _ = recvmsg(parent_comm, &mut iov, &mut control, RecvFlags::CMSG_CLOEXEC)?;
    for msg in control.drain() {
        if let RecvAncillaryMessage::ScmRights(mut fds) = msg {
            if let Some(fd) = fds.next() {
                return Ok(fd);
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "fusermount3 sent no FUSE descriptor",
    ))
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

/// Scans `/proc/*/fd`, `/proc/*/maps`, and `/proc/*/cwd` for processes holding
/// open files, memory-mapped files, or working directories inside `mount_point`.
pub fn find_busy_holders(mount_point: &Path, skip_pids: &[u32]) -> Vec<BusyHolder> {
    let own = std::process::id();
    let mut found = Vec::new();
    let Ok(proc_dir) = fs::read_dir("/proc") else {
        return found;
    };
    for entry in proc_dir.flatten() {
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
        let comm = fs::read_to_string(proc_pid.join("comm"))
            .unwrap_or_default()
            .trim()
            .to_owned();

        // 1. Working directory
        if let Ok(cwd) = fs::read_link(proc_pid.join("cwd")) {
            if path_inside(&cwd, mount_point) {
                found.push(BusyHolder {
                    pid,
                    comm: comm.clone(),
                    kind: HolderKind::WorkingDir,
                    path: cwd,
                });
            }
        }

        // 2. Open file descriptors
        if let Ok(fds) = fs::read_dir(proc_pid.join("fd")) {
            let mut seen = HashSet::new();
            for fd in fds.flatten() {
                if let Ok(target) = fs::read_link(fd.path()) {
                    let clean = strip_deleted(&target);
                    if path_inside(&clean, mount_point) && seen.insert(clean.clone()) {
                        found.push(BusyHolder {
                            pid,
                            comm: comm.clone(),
                            kind: HolderKind::OpenFile,
                            path: clean,
                        });
                    }
                }
            }
        }

        // 3. Memory-mapped files (AD-15 / AD-24: mmap writers receive no error on lazy unmount!)
        if let Ok(maps) = fs::read_to_string(proc_pid.join("maps")) {
            let mut seen = HashSet::new();
            for line in maps.lines() {
                if let Some(mapped) = parse_maps_path(line) {
                    let clean = strip_deleted(Path::new(mapped));
                    if path_inside(&clean, mount_point) && seen.insert(clean.clone()) {
                        found.push(BusyHolder {
                            pid,
                            comm: comm.clone(),
                            kind: HolderKind::MemoryMapped,
                            path: clean,
                        });
                    }
                }
            }
        }
    }
    found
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

/// One live mounted `gocryptfs` child owned by `keeper-key`.
pub(crate) struct MountedFolder {
    config: FolderConfig,
    fusermount3: PathBuf,
    ctl_path: PathBuf,
    bare_fd: OwnedFd,
    child: Child,
    stderr_drain: Option<tokio::task::AbortHandle>,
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
    /// `0300 -> fusermount3 -> 0000` window and a `0111` non-dumpable
    /// `gocryptfs` child fed `password.line()` on stdin.
    pub(crate) async fn mount(
        config: FolderConfig,
        password: &FolderPassword,
        runtime_dir: &Path,
    ) -> Result<Self, FolderError> {
        // Verify cipher_dir exists and is owned by current UID (non-symlink).
        let cipher_fd = rfs::open(
            &config.cipher_dir,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| FolderError::MountFailed(format!("cannot open cipher_dir: {err}")))?;
        let cstat = rfs::fstat(&cipher_fd)?;
        if FileType::from_raw_mode(cstat.st_mode) != FileType::Directory
            || cstat.st_uid != geteuid().as_raw()
        {
            return Err(FolderError::MountFailed(
                "cipher_dir is not a directory owned by this user".into(),
            ));
        }
        drop(cipher_fd);

        let fusermount3 = find_fusermount3()?;
        let gocryptfs_src = find_gocryptfs()?;
        let _version = check_gocryptfs_version(&gocryptfs_src).await?;
        let gocryptfs_exec = stage_non_dumpable_gocryptfs(&gocryptfs_src, runtime_dir)?;

        // Check bare folder (exact `.keeper-closed` sentinel) and lock to 0000.
        let bare_fd = verify_and_lock_bare(&config.mount_point, Some(&fusermount3)).await?;

        // Narrow mount window: `0300` only around `fusermount3`, immediately
        // restored to `0000` on the covered `bare_fd` by `BareLockGuard`.
        let fuse_fd = {
            let (parent_comm, child_comm) = socketpair(
                AddressFamily::UNIX,
                SocketType::STREAM,
                SocketFlags::CLOEXEC,
                None,
            )?;
            let comm_num = child_comm.as_raw_fd().to_string();
            let _guard = BareLockGuard::new(&bare_fd, Mode::WUSR | Mode::XUSR)?;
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

            let received = timeout(
                Duration::from_secs(10),
                tokio::task::spawn_blocking(move || recv_fuse_fd(&parent_comm)),
            )
            .await
            .map_err(|_| FolderError::MountFailed("timed out waiting for FUSE fd".into()))?
            .map_err(|err| FolderError::MountFailed(err.to_string()))?;
            let status = timeout(Duration::from_secs(10), fm.wait())
                .await
                .map_err(|_| FolderError::MountFailed("fusermount3 did not exit".into()))??;
            // `_guard` drops at the end of this block -> mode `0000` restored
            // underneath the mount!
            match (received, status.success()) {
                (Ok(fd), true) => fd,
                (Err(err), _) => {
                    let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
                    return Err(FolderError::MountFailed(format!(
                        "fusermount3 failed ({status}): {err}"
                    )));
                }
                (Ok(_), false) => {
                    let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
                    return Err(FolderError::MountFailed(format!(
                        "fusermount3 exited with {status}"
                    )));
                }
            }
        };

        // Start the `0111` non-dumpable `gocryptfs` child with `/dev/fd/<N>`
        // and password over stdin pipe.
        let ctl_path = runtime_dir.join(CTL_NAME);
        let _ = fs::remove_file(&ctl_path);
        let dev_fd = format!("/dev/fd/{}", fuse_fd.as_raw_fd());
        let mut cmd = Command::new(&gocryptfs_exec);
        cmd.env_clear()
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
                let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
                return Err(FolderError::MountFailed(format!(
                    "could not start gocryptfs: {err}"
                )));
            }
        };
        drop(cmd);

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
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
            let _ = fs::remove_file(&ctl_path);
            return Err(FolderError::MountFailed(format!(
                "failed to deliver password to gocryptfs: {err}"
            )));
        }

        // Wait until the FUSE mount itself answers `open(O_RDONLY|O_DIRECTORY)`
        // BEFORE ever talking to `-ctlsock`: `gocryptfs` starts `-ctlsock`
        // before `fs.Mount()` wires `Inode.bridge`, so an early `EncryptPath`
        // crashes `gocryptfs` with a nil-pointer panic.
        let mount_probe = config.mount_point.clone();
        let ready = tokio::task::spawn_blocking(move || {
            rfs::open(
                &mount_probe,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(drop)
            .map_err(io::Error::from)
        });
        let ready_ok = tokio::select! {
            res = timeout(MOUNT_READY, ready) => match res {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(err))) => Err(format!("mounted folder did not answer: {err}")),
                Ok(Err(err)) => Err(format!("mount readiness task failed: {err}")),
                Err(_) => Err("gocryptfs did not become ready in time".into()),
            },
            status = child.wait() => {
                let status = status?;
                let detail = read_stderr(&mut child).await;
                Err(if detail.is_empty() {
                    format!("gocryptfs exited before ready ({status})")
                } else {
                    format!("gocryptfs exited before ready ({status}): {detail}")
                })
            }
        };
        if let Err(reason) = ready_ok {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
            let _ = fs::remove_file(&ctl_path);
            return Err(FolderError::MountFailed(reason));
        }

        // Now that FUSE is live and `Inode.bridge` is initialized, wait briefly
        // for `-ctlsock` to answer cleanly.
        let ctl_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait()? {
                let detail = read_stderr(&mut child).await;
                let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
                let _ = fs::remove_file(&ctl_path);
                return Err(FolderError::MountFailed(if detail.is_empty() {
                    format!("gocryptfs exited before ctlsock ready ({status})")
                } else {
                    format!("gocryptfs exited before ctlsock ready ({status}): {detail}")
                }));
            }
            if durability::probe_ctl(&ctl_path).await.is_ok()
                && matches!(mount_status(&config.mount_point), Ok(MountStatus::Live))
            {
                break;
            }
            if Instant::now() >= ctl_deadline {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = lazy_unmount(&fusermount3, &config.mount_point).await;
                let _ = fs::remove_file(&ctl_path);
                return Err(FolderError::MountFailed(
                    "gocryptfs control socket did not become ready in time".into(),
                ));
            }
            sleep(Duration::from_millis(50)).await;
        }

        // Drain `gocryptfs`'s stderr pipe for the lifetime of the mount so
        // runtime warnings can never fill the pipe buffer and stall FUSE.
        let stderr_drain = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            })
            .abort_handle()
        });

        Ok(Self {
            config,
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

    pub(crate) fn ctl_path(&self) -> &Path {
        &self.ctl_path
    }

    pub(crate) fn child_pid(&self) -> Option<u32> {
        self.child.id()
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

    /// Tears down after an unexpected `gocryptfs` exit: clears the dead mount,
    /// removes the control socket, and enforces `0000` on the bare folder.
    pub(crate) async fn clean_after_death(self) {
        let _ = lazy_unmount(&self.fusermount3, &self.config.mount_point).await;
        let _ = fs::remove_file(&self.ctl_path);
        let _ = BareLockGuard::set_mode(&self.bare_fd, Mode::empty());
    }

    /// Cleanly unmounts the folder: tries `fusermount3 -u` for [`UNMOUNT_GRACE`],
    /// enumerates busy open/mmap/cwd holders if still busy, falls back to
    /// `fusermount3 -u -z` + ending `gocryptfs`, verifies not in `mountinfo`,
    /// and ensures bare folder mode `0000`.
    pub(crate) async fn unmount(mut self) -> Result<Vec<BusyHolder>, FolderError> {
        let mut busy = Vec::new();
        let deadline = Instant::now() + UNMOUNT_GRACE;
        let mut unmounted = false;

        loop {
            if run_fusermount(&self.fusermount3, &["-u"], &self.config.mount_point).await? {
                unmounted = true;
                break;
            }
            if mount_status(&self.config.mount_point)? == MountStatus::None {
                unmounted = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            sleep(UNMOUNT_POLL).await;
        }

        if !unmounted {
            let skip: Vec<u32> = self.child_pid().into_iter().collect();
            busy = find_busy_holders(&self.config.mount_point, &skip);
            for holder in &busy {
                tracing::warn!(
                    pid = holder.pid,
                    comm = %holder.comm,
                    kind = ?holder.kind,
                    path = %holder.path.display(),
                    "holder kept closed folder busy at full lock"
                );
            }
            lazy_unmount(&self.fusermount3, &self.config.mount_point).await?;
        }

        // Wait for `gocryptfs` to exit; escalate SIGTERM -> SIGKILL if needed.
        if timeout(CHILD_WAIT, self.child.wait()).await.is_err() {
            if let Some(raw_pid) = self.child.id().and_then(|p| i32::try_from(p).ok()) {
                if let Some(pid) = Pid::from_raw(raw_pid) {
                    let _ = kill_process(pid, Signal::TERM);
                }
            }
            if timeout(CHILD_WAIT, self.child.wait()).await.is_err() {
                let _ = self.child.kill().await;
                let _ = timeout(CHILD_WAIT, self.child.wait()).await;
            }
        }

        let _ = fs::remove_file(&self.ctl_path);
        let _ = BareLockGuard::set_mode(&self.bare_fd, Mode::empty());

        if mount_status(&self.config.mount_point)? != MountStatus::None {
            return Err(FolderError::UnmountFailed(
                "mount still present in mountinfo after unmount".into(),
            ));
        }
        let stat = rfs::fstat(&self.bare_fd)?;
        if (stat.st_mode & 0o777) != 0 {
            return Err(FolderError::BareFolderDamaged(
                "bare folder is not 0000 after unmount".into(),
            ));
        }
        Ok(busy)
    }
}

async fn read_stderr(child: &mut Child) -> String {
    let mut err_buf = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        use tokio::io::AsyncReadExt as _;
        let _ = timeout(
            Duration::from_millis(200),
            stderr.take(512).read_to_end(&mut err_buf),
        )
        .await;
    }
    String::from_utf8_lossy(&err_buf).trim().to_owned()
}

/// Ensures the bare sentinel path exists inside `mount_point` (helper re-export
/// for tests).
#[cfg(test)]
pub(crate) fn sentinel_path(mount_point: &Path) -> PathBuf {
    keeper_paths::protection::bare_sentinel(mount_point)
}
