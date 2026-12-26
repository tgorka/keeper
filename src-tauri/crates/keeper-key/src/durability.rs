//! Ciphertext-side durability (`Q-9`) and unclean-stop longname orphan
//! detection (`AD-5`) for the closed `gocryptfs` folder.
//!
//! Two rules from `research/spike-folder-and-restart.md`:
//! 1. **Q-9:** `gocryptfs` >= 2.7.0 flushes `gocryptfs.diriv`, but no version
//!    flushes the `*.name` sidecar of names longer than 175 bytes. After a
//!    power cut the `.name` file stays at 0 bytes and the entry disappears
//!    from listings. [`flush_ciphertext`] maps a plaintext relative path via
//!    `-ctlsock` `EncryptPath` and `fsync`s the `.name` file, `gocryptfs.diriv`,
//!    the directory itself, and its parent chain on the ciphertext side.
//! 2. **AD-5:** A person's rename to a long name right before a cut bypasses
//!    the flush and looks like a deletion on restart. After any unclean stop
//!    (`!PairStart.clean`), [`scan_longname_orphans`] walks the ciphertext
//!    tree for `gocryptfs.longname.*` entries whose `.name` sibling is missing,
//!    unreadable, or 0 bytes, maps their parent directory via `DecryptPath`,
//!    and reports affected drive prefixes (or all drives, fail-closed).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use keeper_paths::protection::HIDDEN_DIR;
use rustix::fs::{self as rfs, Mode, OFlags};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::time::timeout;

/// Prefix of ciphertext longname entries created by `gocryptfs` (LongNames).
pub(crate) const LONGNAME_PREFIX: &str = "gocryptfs.longname.";
/// Sidecar suffix holding the encrypted full filename of a longname entry.
pub(crate) const LONGNAME_SUFFIX: &str = ".name";
/// Per-directory IV file created by `gocryptfs` (DirIV).
pub(crate) const DIRIV_NAME: &str = "gocryptfs.diriv";
/// Sentinel drive token meaning "hold deletions on every drive" (fail-closed).
pub const ALL_DRIVES: &str = "*";

const CTL_TIMEOUT: Duration = Duration::from_secs(5);
const MOST_CTL_REPLY: usize = 64 * 1024;
const MOST_REL_PATH: usize = 4096;

/// Why a ciphertext durability or control-socket call failed.
#[derive(Debug, thiserror::Error)]
pub enum DurabilityError {
    #[error("path is not a clean relative path inside the closed folder")]
    InvalidPath,
    #[error("gocryptfs control socket failed: {0}")]
    Ctl(String),
    #[error("ciphertext sync failed: {0}")]
    Io(#[from] io::Error),
}

#[derive(Serialize)]
struct EncryptRequest<'a> {
    #[serde(rename = "EncryptPath")]
    encrypt_path: &'a str,
}

#[derive(Serialize)]
struct DecryptRequest<'a> {
    #[serde(rename = "DecryptPath")]
    decrypt_path: &'a str,
}

#[derive(Deserialize)]
struct CtlResponse {
    #[serde(rename = "Result", default)]
    result: String,
    #[serde(rename = "ErrNo", default)]
    err_no: i32,
    #[serde(rename = "ErrText", default)]
    err_text: String,
}

/// Validates that `rel` is a non-empty clean relative path (`Component::Normal`
/// segments only, no `..`, no leading `/`, no NUL).
pub(crate) fn validate_relative(rel: &str) -> Result<PathBuf, DurabilityError> {
    if rel.is_empty() || rel.len() > MOST_REL_PATH || rel.contains('\0') {
        return Err(DurabilityError::InvalidPath);
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(DurabilityError::InvalidPath);
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            _ => return Err(DurabilityError::InvalidPath),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(DurabilityError::InvalidPath);
    }
    Ok(clean)
}

async fn ctl_call(ctl_path: &Path, request: &[u8]) -> Result<String, DurabilityError> {
    let exchange = async {
        let mut stream = UnixStream::connect(ctl_path).await?;
        stream.write_all(request).await?;
        stream.shutdown().await?;
        let mut buf = Vec::new();
        let mut limited = stream.take((MOST_CTL_REPLY + 1) as u64);
        limited.read_to_end(&mut buf).await?;
        if buf.len() > MOST_CTL_REPLY {
            return Err(DurabilityError::Ctl("control reply too large".into()));
        }
        let reply: CtlResponse = serde_json::from_slice(&buf)
            .map_err(|err| DurabilityError::Ctl(format!("malformed reply: {err}")))?;
        if reply.err_no != 0 {
            return Err(DurabilityError::Ctl(format!(
                "errno {}: {}",
                reply.err_no, reply.err_text
            )));
        }
        Ok(reply.result)
    };
    timeout(CTL_TIMEOUT, exchange)
        .await
        .map_err(|_| DurabilityError::Ctl("control socket timed out".into()))?
}

/// Asks `gocryptfs -ctlsock` to translate a plaintext relative path to its
/// ciphertext relative path.
pub(crate) async fn encrypt_path(
    ctl_path: &Path,
    rel_path: &str,
) -> Result<String, DurabilityError> {
    let body = serde_json::to_vec(&EncryptRequest {
        encrypt_path: rel_path,
    })
    .map_err(|err| DurabilityError::Ctl(err.to_string()))?;
    ctl_call(ctl_path, &body).await
}

/// Asks `gocryptfs -ctlsock` to translate a ciphertext relative path to its
/// plaintext relative path.
pub(crate) async fn decrypt_path(
    ctl_path: &Path,
    cipher_rel_path: &str,
) -> Result<String, DurabilityError> {
    let body = serde_json::to_vec(&DecryptRequest {
        decrypt_path: cipher_rel_path,
    })
    .map_err(|err| DurabilityError::Ctl(err.to_string()))?;
    ctl_call(ctl_path, &body).await
}

/// Probes `gocryptfs -ctlsock` to confirm the daemon is accepting requests
/// (any valid JSON `CtlResponse` proves the control socket is live).
pub(crate) async fn probe_ctl(ctl_path: &Path) -> Result<(), DurabilityError> {
    let body = serde_json::to_vec(&EncryptRequest {
        encrypt_path: HIDDEN_DIR,
    })
    .map_err(|err| DurabilityError::Ctl(err.to_string()))?;
    let exchange = async {
        let mut stream = UnixStream::connect(ctl_path).await?;
        stream.write_all(&body).await?;
        stream.shutdown().await?;
        let mut buf = Vec::new();
        let mut limited = stream.take((MOST_CTL_REPLY + 1) as u64);
        limited.read_to_end(&mut buf).await?;
        if buf.len() > MOST_CTL_REPLY {
            return Err(DurabilityError::Ctl("control reply too large".into()));
        }
        let _: CtlResponse = serde_json::from_slice(&buf)
            .map_err(|err| DurabilityError::Ctl(format!("malformed reply: {err}")))?;
        Ok(())
    };
    timeout(CTL_TIMEOUT, exchange)
        .await
        .map_err(|_| DurabilityError::Ctl("control socket timed out".into()))?
}

/// Flushes ciphertext metadata for plaintext relative path `rel_path` (`Q-9`):
/// translates via `-ctlsock` `EncryptPath`, then `fsync`s `<cipher>.name` (if
/// longname), `<cipher>/gocryptfs.diriv` (if dir), `<cipher>` (if dir), and
/// every parent directory up to `cipher_dir`.
pub(crate) async fn flush_ciphertext(
    cipher_dir: &Path,
    ctl_path: &Path,
    rel_path: &str,
) -> Result<(), DurabilityError> {
    let clean = validate_relative(rel_path)?;
    let rel_str = clean.to_str().ok_or(DurabilityError::InvalidPath)?;
    let cipher_rel = encrypt_path(ctl_path, rel_str).await?;
    let clean_cipher = validate_relative(&cipher_rel)?;
    let cipher_dir = cipher_dir.to_path_buf();
    tokio::task::spawn_blocking(move || flush_ciphertext_rel(&cipher_dir, &clean_cipher))
        .await
        .map_err(|err| io::Error::other(err.to_string()))??;
    Ok(())
}

/// Syncs a regular file (refusing symlinks) if it exists.
fn sync_regular_if_present(path: &Path) -> io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rfs::open(path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let stat = rfs::fstat(&fd)?;
    if rfs::FileType::from_raw_mode(stat.st_mode) != rfs::FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ciphertext metadata entry is not a regular file",
        ));
    }
    File::from(fd).sync_all()
}

/// Syncs a directory (refusing symlinks).
fn sync_dir(path: &Path) -> io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rfs::open(path, flags, Mode::empty())?;
    File::from(fd).sync_all()
}

/// Syncs the `.name` sidecar of a `gocryptfs.longname.*` entry if present.
fn sync_longname_sidecar_if_present(path: &Path) -> io::Result<()> {
    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
        if name.starts_with(LONGNAME_PREFIX) && !name.ends_with(LONGNAME_SUFFIX) {
            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(LONGNAME_SUFFIX);
            sync_regular_if_present(Path::new(&sidecar))?;
        }
    }
    Ok(())
}

/// Pure filesystem part of Q-9: flushes `<cipher>.name` (if present),
/// `<cipher>/gocryptfs.diriv` + `<cipher>` (if directory), and every parent
/// directory (along with its `gocryptfs.diriv` and any longname `.name`
/// sidecar) up to and including `cipher_dir`.
pub(crate) fn flush_ciphertext_rel(cipher_dir: &Path, cipher_rel: &Path) -> io::Result<()> {
    let full = cipher_dir.join(cipher_rel);

    // 1. Longname sidecar `<cipher>.name` (present when segment > 175 bytes).
    sync_longname_sidecar_if_present(&full)?;

    // 2. Directory's own `gocryptfs.diriv` and directory entry (when `full` is a dir).
    match fs::symlink_metadata(&full) {
        Ok(meta) if meta.file_type().is_dir() => {
            sync_regular_if_present(&full.join(DIRIV_NAME))?;
            sync_dir(&full)?;
        }
        Ok(meta) if meta.file_type().is_file() => {
            sync_regular_if_present(&full)?;
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    // 3. Parent directory chain (including each ancestor's `gocryptfs.diriv` and
    // any longname `.name` sidecar) up to and including `cipher_dir`.
    let mut cursor = full.parent();
    while let Some(dir) = cursor {
        if dir != cipher_dir {
            sync_longname_sidecar_if_present(dir)?;
        }
        sync_regular_if_present(&dir.join(DIRIV_NAME))?;
        sync_dir(dir)?;
        if dir == cipher_dir {
            break;
        }
        cursor = dir.parent();
    }
    Ok(())
}

/// Result of an AD-5 unclean-stop orphan scan on the ciphertext tree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrphanScan {
    /// Total orphaned `gocryptfs.longname.*` entries found.
    pub orphans: usize,
    /// Top-level drive prefixes whose deletions must be held (`["*"]` when an
    /// orphan could not be attributed to one drive).
    pub held_drives: Vec<String>,
}

impl OrphanScan {
    pub fn is_clean(&self) -> bool {
        self.orphans == 0 && self.held_drives.is_empty()
    }
}

/// Walks `cipher_dir` looking for `gocryptfs.longname.*` entries whose
/// `.name` sidecar is missing, unreadable, non-regular, or 0 bytes (AD-5, Q-9).
///
/// `decrypt` maps a ciphertext relative directory path (POSIX `/`-separated)
/// to its plaintext relative directory path. If decryption fails for any
/// orphan's parent, or an orphan lies at the mount root or inside
/// [`HIDDEN_DIR`], [`ALL_DRIVES`] (`"*"`) is recorded fail-closed.
pub(crate) fn scan_longname_orphans(
    cipher_dir: &Path,
    mut decrypt: impl FnMut(&str) -> Option<String>,
) -> io::Result<OrphanScan> {
    let mut orphans = 0usize;
    let mut hold_all = false;
    let mut drives = BTreeSet::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(cipher_dir.to_path_buf(), String::new())];

    while let Some((dir, rel)) = stack.pop() {
        let entries = fs::read_dir(&dir)?;
        let mut longnames = Vec::new();
        for entry in entries {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if file_type.is_dir() {
                let child_rel = if rel.is_empty() {
                    name.to_owned()
                } else {
                    format!("{rel}/{name}")
                };
                stack.push((entry.path(), child_rel));
            }
            if name.starts_with(LONGNAME_PREFIX) && !name.ends_with(LONGNAME_SUFFIX) {
                longnames.push(name.to_owned());
            }
        }

        for name in longnames {
            let sidecar = dir.join(format!("{name}{LONGNAME_SUFFIX}"));
            let intact = match fs::symlink_metadata(&sidecar) {
                Ok(meta) => meta.file_type().is_file() && meta.len() > 0,
                Err(_) => false,
            };
            if !intact {
                orphans += 1;
                if rel.is_empty() {
                    hold_all = true;
                } else if let Some(plain_dir) = decrypt(&rel) {
                    let first = Path::new(&plain_dir).components().find_map(|c| match c {
                        Component::Normal(part) => part.to_str().map(str::to_owned),
                        _ => None,
                    });
                    match first {
                        Some(drive) if drive != HIDDEN_DIR => {
                            drives.insert(drive);
                        }
                        _ => hold_all = true,
                    }
                } else {
                    hold_all = true;
                }
            }
        }
    }

    let held_drives = if hold_all {
        vec![ALL_DRIVES.to_owned()]
    } else {
        drives.into_iter().collect()
    };
    Ok(OrphanScan {
        orphans,
        held_drives,
    })
}

/// Async wrapper around [`scan_longname_orphans`] that resolves affected parent
/// directories through `gocryptfs -ctlsock` `DecryptPath`.
pub(crate) async fn scan_orphans_with_ctl(
    cipher_dir: &Path,
    ctl_path: &Path,
) -> io::Result<OrphanScan> {
    let cipher_dir = cipher_dir.to_path_buf();
    let ctl_path = ctl_path.to_path_buf();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        scan_longname_orphans(&cipher_dir, |cipher_rel_dir| {
            handle
                .block_on(decrypt_path(&ctl_path, cipher_rel_dir))
                .ok()
        })
    })
    .await
    .map_err(|err| io::Error::other(err.to_string()))?
}
