//! Ciphertext-side durability (`Q-9`) and longname orphan detection (`AD-5`)
//! for the closed `gocryptfs` folder.
//!
//! Two rules from `research/spike-folder-and-restart.md`:
//! 1. **Q-9:** `gocryptfs` >= 2.7.0 flushes `gocryptfs.diriv`, but no version
//!    flushes the `*.name` sidecar of names longer than 175 bytes. After a
//!    power cut the `.name` file stays at 0 bytes and the entry disappears
//!    from listings. [`flush_ciphertext`] maps a plaintext relative path via
//!    `-ctlsock` `EncryptPath`, verifies that every `gocryptfs.longname.*`
//!    component decodes cleanly via `DecryptPath`, and walks from an anchored
//!    `cipher_dir` descriptor (`O_NOFOLLOW`) to verify and `fsync` every
//!    required `.name` sidecar, 16-byte `gocryptfs.diriv`, leaf entry, and
//!    ancestor directory up to `cipher_dir`. Missing, symlinked, empty, or
//!    corrupt metadata is always refused.
//! 2. **AD-5:** A person's rename to a long name right before a cut bypasses
//!    the flush and looks like a deletion on restart. [`scan_longname_orphans`]
//!    walks the ciphertext tree anchored on `cipher_dir` (`O_NOFOLLOW`) on
//!    every open, validates each `gocryptfs.longname.*` sidecar (exists,
//!    regular, readable, non-empty base64url, AND decrypts cleanly via
//!    `-ctlsock` `DecryptPath`), and reports affected drive prefixes (or
//!    [`ALL_DRIVES`] fail-closed).

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use keeper_paths::protection::HIDDEN_DIR;
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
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
/// Exact byte length of a `gocryptfs.diriv` file (128-bit IV).
pub(crate) const DIRIV_LEN: u64 = 16;
/// Sentinel drive token meaning "hold deletions on every drive" (fail-closed).
pub const ALL_DRIVES: &str = "*";

const CTL_TIMEOUT: Duration = Duration::from_secs(5);
const MOST_CTL_REPLY: usize = 64 * 1024;
const MOST_REL_PATH: usize = 4096;
const MOST_NAME_SIDECAR: usize = 4096;
/// Linux `sockaddr_un.sun_path` limit (108 bytes including NUL terminator).
pub(crate) const MAX_SUN_PATH_BYTES: usize = 107;

/// Why a ciphertext durability or control-socket call failed.
#[derive(Debug, thiserror::Error)]
pub enum DurabilityError {
    #[error("path is not a clean relative path inside the closed folder")]
    InvalidPath,
    #[error("gocryptfs control socket failed: {0}")]
    Ctl(String),
    #[error("ciphertext metadata is missing or damaged: {0}")]
    Damaged(String),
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
    #[serde(rename = "ErrNo")]
    err_no: i32,
    #[serde(rename = "ErrText", default)]
    err_text: String,
}

/// Validates that `rel` is a non-empty clean relative path (`Component::Normal`
/// segments only, no leading/trailing `/`, no `//`, no `.`, no `..`, no NUL).
pub(crate) fn validate_relative(rel: &str) -> Result<PathBuf, DurabilityError> {
    if rel.is_empty() || rel.len() > MOST_REL_PATH || rel.contains('\0') {
        return Err(DurabilityError::InvalidPath);
    }
    let bytes = rel.as_bytes();
    if bytes.starts_with(b"/") || bytes.ends_with(b"/") {
        return Err(DurabilityError::InvalidPath);
    }
    let mut clean = PathBuf::new();
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(DurabilityError::InvalidPath);
        }
        clean.push(segment);
    }
    if clean.as_os_str().is_empty() {
        return Err(DurabilityError::InvalidPath);
    }
    Ok(clean)
}

/// Ensures a Unix socket path fits inside Linux `sockaddr_un.sun_path`.
pub(crate) fn validate_ctl_path(ctl_path: &Path) -> Result<(), DurabilityError> {
    let len = ctl_path.as_os_str().as_bytes().len();
    if len == 0 || len > MAX_SUN_PATH_BYTES {
        return Err(DurabilityError::Ctl(format!(
            "control socket path length {len} exceeds Unix sun_path limit ({MAX_SUN_PATH_BYTES})"
        )));
    }
    Ok(())
}

async fn ctl_call(ctl_path: &Path, request: &[u8]) -> Result<String, DurabilityError> {
    validate_ctl_path(ctl_path)?;
    let exchange = async {
        let mut stream = UnixStream::connect(ctl_path).await?;
        stream.write_all(request).await?;
        stream.shutdown().await?;
        let mut buf = Vec::new();
        let mut limited = stream.take((MOST_CTL_REPLY + 1) as u64);
        limited.read_to_end(&mut buf).await?;
        if buf.is_empty() {
            return Err(DurabilityError::Ctl("empty control reply".into()));
        }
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
        if reply.result.is_empty() {
            return Err(DurabilityError::Ctl("empty result in control reply".into()));
        }
        validate_relative(&reply.result)?;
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

/// Probes `gocryptfs -ctlsock` to confirm the daemon is live and answering
/// `EncryptPath` with `ErrNo == 0` and a valid non-empty ciphertext path.
pub(crate) async fn probe_ctl(ctl_path: &Path) -> Result<(), DurabilityError> {
    let _ = encrypt_path(ctl_path, HIDDEN_DIR).await?;
    Ok(())
}

/// Returns whether a filename component is a `gocryptfs.longname.*` entry
/// (excluding its `.name` sidecar).
fn is_longname_entry(name: &str) -> bool {
    name.starts_with(LONGNAME_PREFIX) && !name.ends_with(LONGNAME_SUFFIX)
}

/// Checks that a `.name` sidecar payload is non-empty and consists strictly of
/// valid URL-safe base64 characters (`gocryptfs` writes unpadded/padded
/// base64url encrypted names).
fn is_valid_sidecar_bytes(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes.len() <= MOST_NAME_SIDECAR
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'=')
}

/// Opens, validates, and optionally `fsync`s a `gocryptfs.longname.*.name`
/// sidecar anchored at `parent_fd` (never following symlinks).
fn check_and_sync_sidecar_at(parent_fd: &OwnedFd, entry_name: &str, sync: bool) -> io::Result<()> {
    let sidecar_name = format!("{entry_name}{LONGNAME_SUFFIX}");
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rfs::openat(parent_fd, sidecar_name.as_str(), flags, Mode::empty())?;
    let stat = rfs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "longname .name sidecar is not a regular file",
        ));
    }
    let size = u64::try_from(stat.st_size).unwrap_or(0);
    if size == 0 || size > MOST_NAME_SIDECAR as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "longname .name sidecar is empty or oversized",
        ));
    }
    let mut file = File::from(fd);
    let mut bytes = Vec::with_capacity(size as usize);
    file.by_ref()
        .take((MOST_NAME_SIDECAR + 1) as u64)
        .read_to_end(&mut bytes)?;
    if !is_valid_sidecar_bytes(&bytes) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "longname .name sidecar contains invalid bytes",
        ));
    }
    if sync {
        file.sync_all()?;
    }
    Ok(())
}

/// Opens, validates (regular file, exact 16 bytes), and `fsync`s
/// `gocryptfs.diriv` anchored at `dir_fd` (never following symlinks).
fn sync_required_diriv_at(dir_fd: &OwnedFd) -> io::Result<()> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rfs::openat(dir_fd, DIRIV_NAME, flags, Mode::empty())?;
    let stat = rfs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "gocryptfs.diriv is not a regular file",
        ));
    }
    if u64::try_from(stat.st_size).ok() != Some(DIRIV_LEN) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "gocryptfs.diriv must be exactly 16 bytes",
        ));
    }
    File::from(fd).sync_all()
}

/// Opens `cipher_dir` anchored without following symlinks and verifies its
/// `(st_dev, st_ino)` identity when supplied.
fn open_anchored_cipher_dir(
    cipher_dir: &Path,
    expected_dev_ino: Option<(u64, u64)>,
) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rfs::open(cipher_dir, flags, Mode::empty())?;
    let stat = rfs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cipher_dir is not a directory",
        ));
    }
    if let Some((dev, ino)) = expected_dev_ino {
        if (stat.st_dev, stat.st_ino) != (dev, ino) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cipher_dir identity changed",
            ));
        }
    }
    Ok(fd)
}

/// Flushes ciphertext metadata for plaintext relative path `rel_path` (`Q-9`):
/// translates via `-ctlsock` `EncryptPath`, verifies every `gocryptfs.longname.*`
/// component decodes cleanly via `DecryptPath`, then walks from an anchored
/// `cipher_dir` descriptor to verify and `fsync` every required `.name`
/// sidecar, 16-byte `gocryptfs.diriv`, leaf entry, and ancestor directory up
/// to `cipher_dir`.
pub(crate) async fn flush_ciphertext(
    cipher_dir: &Path,
    expected_dev_ino: Option<(u64, u64)>,
    ctl_path: &Path,
    rel_path: &str,
) -> Result<(), DurabilityError> {
    let clean_plain = validate_relative(rel_path)?;
    let plain_str = clean_plain.to_str().ok_or(DurabilityError::InvalidPath)?;
    let cipher_rel = encrypt_path(ctl_path, plain_str).await?;
    let clean_cipher = validate_relative(&cipher_rel)?;

    // Verify cryptographic decodability of every longname component along the
    // ciphertext path before claiming Q-9 durability.
    let plain_parts: Vec<&str> = plain_str.split('/').collect();
    let cipher_parts: Vec<&str> = cipher_rel.split('/').collect();
    if plain_parts.len() != cipher_parts.len() {
        return Err(DurabilityError::Damaged(
            "ciphertext path depth does not match plaintext path".into(),
        ));
    }
    let mut cipher_prefix = String::new();
    let mut plain_prefix = String::new();
    for (plain_seg, cipher_seg) in plain_parts.iter().zip(cipher_parts.iter()) {
        if !cipher_prefix.is_empty() {
            cipher_prefix.push('/');
            plain_prefix.push('/');
        }
        cipher_prefix.push_str(cipher_seg);
        plain_prefix.push_str(plain_seg);
        if is_longname_entry(cipher_seg) {
            let decoded = decrypt_path(ctl_path, &cipher_prefix).await?;
            if decoded != plain_prefix {
                return Err(DurabilityError::Damaged(
                    "longname sidecar did not decode to the expected plaintext path".into(),
                ));
            }
        }
    }

    let cipher_dir = cipher_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        flush_ciphertext_rel(&cipher_dir, &clean_cipher, expected_dev_ino)
    })
    .await
    .map_err(|err| io::Error::other(err.to_string()))??;
    Ok(())
}

/// Pure fd-anchored filesystem part of Q-9: walks from `cipher_dir` using
/// `openat(..., O_NOFOLLOW)`, requiring every ancestor and leaf ciphertext
/// object, every 16-byte `gocryptfs.diriv`, and every non-empty valid `.name`
/// sidecar to exist and be regular, then `fsync`s leaf and all ancestor dirs.
pub(crate) fn flush_ciphertext_rel(
    cipher_dir: &Path,
    cipher_rel: &Path,
    expected_dev_ino: Option<(u64, u64)>,
) -> io::Result<()> {
    let parts: Vec<&str> = cipher_rel
        .components()
        .map(|c| match c {
            Component::Normal(seg) => seg
                .to_str()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 segment")),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid ciphertext relative component",
            )),
        })
        .collect::<io::Result<Vec<_>>>()?;
    if parts.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty ciphertext relative path",
        ));
    }

    let root_fd = open_anchored_cipher_dir(cipher_dir, expected_dev_ino)?;
    sync_required_diriv_at(&root_fd)?;
    let mut dirs: Vec<OwnedFd> = vec![root_fd];

    for (idx, seg) in parts.iter().enumerate() {
        let is_last = idx + 1 == parts.len();
        let parent_fd = dirs
            .last()
            .ok_or_else(|| io::Error::other("missing ancestor descriptor"))?;

        if is_longname_entry(seg) {
            check_and_sync_sidecar_at(parent_fd, seg, true)?;
        }

        let open_flags = if is_last {
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
        } else {
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
        };
        let child_fd = rfs::openat(parent_fd, *seg, open_flags, Mode::empty())?;
        let stat = rfs::fstat(&child_fd)?;
        let kind = FileType::from_raw_mode(stat.st_mode);

        if !is_last {
            if kind != FileType::Directory {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "intermediate ciphertext component is not a directory",
                ));
            }
            sync_required_diriv_at(&child_fd)?;
            dirs.push(child_fd);
        } else {
            match kind {
                FileType::Directory => {
                    sync_required_diriv_at(&child_fd)?;
                    File::from(child_fd).sync_all()?;
                }
                FileType::RegularFile => {
                    File::from(child_fd).sync_all()?;
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "ciphertext leaf must be a regular file or directory",
                    ));
                }
            }
        }
    }

    // Sync parent directories from innermost back up to `cipher_dir`.
    while let Some(dir_fd) = dirs.pop() {
        File::from(dir_fd).sync_all()?;
    }
    Ok(())
}

/// Result of an AD-5 longname orphan scan on the ciphertext tree.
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

/// Walks `cipher_dir` anchored via `openat(..., O_NOFOLLOW)`, looking for
/// `gocryptfs.longname.*` entries whose `.name` sidecar is missing, symlinked,
/// unreadable, 0 bytes, malformed, or fails cryptographic `decrypt` (`AD-5`,
/// `Q-9`).
///
/// `decrypt` maps a ciphertext relative path (POSIX `/`-separated) to its
/// plaintext relative path. Every longname entry is validated by calling
/// `decrypt` on its full ciphertext path; when an orphan is detected, its
/// parent directory is resolved via `decrypt` to attribute the affected drive
/// prefix, failing closed to [`ALL_DRIVES`] (`"*"`) if attribution fails or
/// the orphan lies at the mount root or inside [`HIDDEN_DIR`].
pub(crate) fn scan_longname_orphans(
    cipher_dir: &Path,
    expected_dev_ino: Option<(u64, u64)>,
    mut decrypt: impl FnMut(&str) -> Option<String>,
) -> io::Result<OrphanScan> {
    let mut orphans = 0usize;
    let mut hold_all = false;
    let mut drives = BTreeSet::new();
    let root_fd = open_anchored_cipher_dir(cipher_dir, expected_dev_ino)?;
    let mut stack: Vec<(OwnedFd, String)> = vec![(root_fd, String::new())];

    while let Some((dir_fd, rel)) = stack.pop() {
        let mut longnames = Vec::new();
        let mut subdirs = Vec::new();
        for entry in rfs::Dir::read_from(&dir_fd)? {
            let entry = entry?;
            let raw_name = entry.file_name().to_bytes();
            if raw_name == b"." || raw_name == b".." {
                continue;
            }
            let Ok(name) = std::str::from_utf8(raw_name) else {
                continue;
            };
            let is_dir = match entry.file_type() {
                FileType::Directory => true,
                FileType::Unknown => rfs::statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW)
                    .map(|st| FileType::from_raw_mode(st.st_mode) == FileType::Directory)
                    .unwrap_or(false),
                _ => false,
            };
            if is_dir {
                subdirs.push(name.to_owned());
            }
            if is_longname_entry(name) {
                longnames.push(name.to_owned());
            }
        }

        for name in longnames {
            let entry_rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let sidecar_ok = check_and_sync_sidecar_at(&dir_fd, &name, false).is_ok();
            let decrypt_ok =
                sidecar_ok && decrypt(&entry_rel).is_some_and(|plain| !plain.is_empty());
            if !decrypt_ok {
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

        for sub in subdirs {
            let child_fd = rfs::openat(
                &dir_fd,
                sub.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let child_rel = if rel.is_empty() {
                sub
            } else {
                format!("{rel}/{sub}")
            };
            stack.push((child_fd, child_rel));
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

/// Async wrapper around [`scan_longname_orphans`] that validates longnames and
/// resolves affected parent directories through `gocryptfs -ctlsock`
/// `DecryptPath`.
pub(crate) async fn scan_orphans_with_ctl(
    cipher_dir: &Path,
    expected_dev_ino: Option<(u64, u64)>,
    ctl_path: &Path,
) -> io::Result<OrphanScan> {
    let cipher_dir = cipher_dir.to_path_buf();
    let ctl_path = ctl_path.to_path_buf();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        scan_longname_orphans(&cipher_dir, expected_dev_ino, |cipher_rel| {
            handle.block_on(decrypt_path(&ctl_path, cipher_rel)).ok()
        })
    })
    .await
    .map_err(|err| io::Error::other(err.to_string()))?
}
