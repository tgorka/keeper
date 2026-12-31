//! Damaged live drafts (`.json`) and set-aside copies (`.copy`) that keeper holds on this device
//! and cannot read (story 0.9, E00-REQ-17).
//!
//! A live draft or conflict copy whose bytes do not parse as a [`crate::live_draft::LiveDraft`]
//! stays untouched on disk across restarts, flushes, and domain departures so nothing the person
//! typed is ever silently discarded. Where only the end is cut off, the words are still in the
//! file in plain text.
//!
//! This module provides:
//! - Read-only inventory ([`inventory_scan_in`], [`inventory_in`], [`inventory_for_entry_in`],
//!   [`Files::unreadable_drafts_scan`], [`Files::unreadable_drafts`],
//!   [`Files::unreadable_drafts_for_entry`]) covering both `live-drafts/` and
//!   `laid-by/<hash>/live-drafts/`.
//! - Verbatim export ([`save_unreadable_draft`], [`Files::save_unreadable_draft`]) writing exact
//!   raw bytes to a user-chosen folder without overwriting existing files and without deleting the
//!   damaged file from keeper's own data.
//! - Explicit deletion ([`delete_unreadable_draft`], [`Files::delete_unreadable_draft`]) that
//!   re-verifies the target is a plain, non-symlinked, non-sealed regular file and STILL unreadable
//!   before unlinking, so a race with a newly written valid draft can never lose typed words.
//!
//! **Privacy invariant:** never logs a single byte of any damaged draft or copy.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use crate::local::laid_by::LaidBy;
use crate::sync_view::bytes_text;
use crate::{Files, FilesError, Layout};

/// Plain-English sentence when a damaged live draft is linked to a known file.
pub const UNREADABLE_DRAFT_FILE_SENTENCE: &str =
    "keeper holds words for this file that it cannot read. You can save them as they are and \
     delete them when you no longer need them.";

/// Plain-English sentence when a damaged live draft cannot be linked to a file (for example after
/// the file was deleted or the domain was left).
pub const UNREADABLE_DRAFT_DOMAIN_SENTENCE: &str =
    "keeper holds words from a live file in this domain that it cannot read. You can save them as \
     they are and delete them when you no longer need them.";

/// Plain-English sentence for a damaged set-aside copy (`.copy`), whose name does not identify a
/// file so keeper can name only the domain.
pub const UNREADABLE_COPY_DOMAIN_SENTENCE: &str =
    "keeper holds a copy set aside in this domain that it cannot read. Its name does not say \
     which file it came from; you can save it as it is and delete it when you no longer need it.";

/// Plain-English sentence when a file in `live-drafts/` exceeds the size keeper will read into
/// memory to parse as a live draft; keeper surfaces it so the person can save a copy verbatim
/// and refuses to delete it automatically because it could not be verified as damaged.
pub const UNREADABLE_TOO_LARGE_SENTENCE: &str =
    "keeper kept a file here that is too large to check safely. Save a copy as is to inspect it; \
     keeper will not delete it automatically.";

/// Plain-English warning attached to a drive card (or empty/left domain sync view) when
/// `live-drafts/` or any draft inside it cannot be checked so Sync never reports "Up to date"
/// while unreadable drafts could not be checked.
pub const UNREADABLE_SCAN_WARNING: &str = "keeper could not check its unsent live drafts here.";

/// Append `extra` onto an optional card or domain warning, separated by a single space when an
/// earlier warning is already present, without duplicating `extra` if it is already included.
#[must_use]
pub fn append_warning(existing: Option<String>, extra: &str) -> Option<String> {
    match existing {
        None => Some(extra.to_owned()),
        Some(current) if current.trim().is_empty() => Some(extra.to_owned()),
        Some(current) if current.contains(extra) => Some(current),
        Some(current) => Some(format!("{current} {extra}")),
    }
}

/// Result of scanning a domain's live-drafts folders for unreadable drafts and copies.
///
/// When `incomplete` is `true`, at least one candidate draft/copy file or folder could not be
/// opened or read (excluding harmless concurrent `NotFound` races), so callers must attach
/// [`UNREADABLE_SCAN_WARNING`] alongside `items` rather than reporting the domain or drive as
/// up to date.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnreadableScan {
    /// Verified unreadable (or oversized) drafts and copies that could be inspected.
    pub items: Vec<UnreadableDraftVm>,
    /// `true` when any candidate draft/copy file or folder failed to open or read (other than
    /// `NotFound`).
    pub incomplete: bool,
}

/// Maximum number of bytes read into memory to parse a draft/copy (32 MiB; real drafts are
/// bounded well under this by the 512 KiB text and 4 MiB CRDT limits). Files larger than this are
/// classified as [`FileCheck::TooLarge`]: refused by delete (never unlinked unverified) and
/// exported verbatim by streaming.
const MAX_UNREADABLE_DRAFT_BYTES: u64 = 32 * 1024 * 1024;
/// Prefix scanned for best-effort JSON metadata (`entry_id`, `domain`) inside a truncated draft.
const PREFIX_SCAN_BYTES: usize = 4096;
/// Prefix marking a damaged file located under `laid-by/<hash>/live-drafts/`.
const LAID_BY_PREFIX: &str = "laid-by/";

/// What kind of unreadable file keeper keeps on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum UnreadableDraftKind {
    /// A live file's draft (`.json`).
    Draft,
    /// Words set aside as a copy (`.copy`); its name does not point to a file.
    Copy,
}

/// One damaged live draft or set-aside copy that keeper holds on this device and cannot read.
/// Keeper never deletes it on its own: the person may save it as it is and delete it only on
/// their word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UnreadableDraftVm {
    /// Opaque identifier of this damaged file inside the domain's drafts (`<file_name>`, or
    /// `laid-by/<file_name>` when it lies in `laid-by/`). Validated strictly before any read or
    /// delete.
    pub id: String,
    pub domain: String,
    pub kind: UnreadableDraftKind,
    /// Drive name when matched from the domain's replica or local store; `None` for `.copy` files
    /// or when the file is unknown or the domain was left.
    pub drive: Option<String>,
    /// Entry id when matched from the filename hash or intact JSON prefix; `None` for `.copy`
    /// files or unidentifiable drafts.
    pub entry_id: Option<String>,
    /// Drive-relative path when known; `None` when unknown or for `.copy` files.
    pub path: Option<String>,
    /// Exact size on disk in bytes.
    #[ts(type = "number")]
    pub byte_len: u64,
    /// Human-readable size (`"412 B"`, `"2 KB"`, …).
    pub size: String,
    /// Plain-English sentence describing what keeper holds.
    pub sentence: String,
}

/// Confirmation returned after saving an unreadable draft or copy as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SavedUnreadableDraftVm {
    /// Full destination path written on disk.
    pub path: String,
    /// File name created inside the chosen folder.
    pub file_name: String,
    /// Exact number of raw bytes written.
    #[ts(type = "number")]
    pub byte_len: u64,
    /// Plain-English sentence confirming the save.
    pub sentence: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DraftPlace {
    Active,
    LaidBy,
}

fn parse_id(id: &str) -> Result<(DraftPlace, &str, UnreadableDraftKind), FilesError> {
    let (place, file_name) = match id.strip_prefix(LAID_BY_PREFIX) {
        Some(rest) => (DraftPlace::LaidBy, rest),
        None => (DraftPlace::Active, id),
    };
    let kind = validate_file_name(file_name).ok_or_else(|| {
        FilesError::PathRefused("not a valid unreadable draft identifier".to_owned())
    })?;
    Ok((place, file_name, kind))
}

/// Strictly validate one plain draft or copy filename inside `live-drafts/`:
/// no path separators, no `..`, no leading `.`, no NUL bytes, single `Normal` path component,
/// and exact `.json` (`Draft`) or `.copy` (`Copy`) extension with a non-empty stem.
fn validate_file_name(name: &str) -> Option<UnreadableDraftKind> {
    if name.is_empty()
        || name.len() > 255
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains("..")
    {
        return None;
    }
    let path = Path::new(name);
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return None,
    }
    let stem = path.file_stem().and_then(OsStr::to_str)?;
    if stem.is_empty() {
        return None;
    }
    match path.extension().and_then(OsStr::to_str) {
        Some("json") => Some(UnreadableDraftKind::Draft),
        Some("copy") => Some(UnreadableDraftKind::Copy),
        _ => None,
    }
}

fn strip_sealed_ending(name: &str) -> Option<&str> {
    let (at, _) = name.rmatch_indices('.').next()?;
    let (stem, end) = name.split_at(at);
    keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING).then_some(stem)
}

fn is_sealed_companion(entry_name: &str, plain_name: &str) -> bool {
    strip_sealed_ending(entry_name)
        .is_some_and(|stem| keeper_paths::names::same_entry_folded(stem, plain_name))
}

/// Complete `LiveDraft` validation: returns `true` iff `bytes` parses as a complete `LiveDraft`.
fn is_valid_live_draft(bytes: &[u8]) -> bool {
    #[cfg(feature = "module")]
    {
        serde_json::from_slice::<crate::live_draft::LiveDraft>(bytes).is_ok()
    }
    #[cfg(not(feature = "module"))]
    {
        #[derive(Deserialize)]
        struct CompleteDraftStep {
            #[allow(dead_code)]
            commit: String,
            #[allow(dead_code)]
            client: u64,
            #[allow(dead_code)]
            clock: u32,
            #[allow(dead_code)]
            splices: Vec<keeper_files_api::live_file::LiveTextSplice>,
        }

        #[derive(Deserialize)]
        struct CompleteLiveDraft {
            #[allow(dead_code)]
            entry_id: String,
            #[allow(dead_code)]
            actor: String,
            #[allow(dead_code)]
            opened_at_ms: i64,
            #[allow(dead_code)]
            opened_by_actor: String,
            #[allow(dead_code)]
            synced_text: String,
            #[serde(default)]
            #[allow(dead_code)]
            ground_is_sure: bool,
            #[serde(default)]
            #[allow(dead_code)]
            sent: Vec<CompleteDraftStep>,
            #[allow(dead_code)]
            text: String,
            #[allow(dead_code)]
            crdt: String,
            #[allow(dead_code)]
            commits: Vec<String>,
            #[serde(default)]
            #[allow(dead_code)]
            domain: Option<String>,
            #[serde(default)]
            #[allow(dead_code)]
            membership: Option<i64>,
            #[serde(default)]
            #[allow(dead_code)]
            membership_unverified: bool,
            #[serde(default)]
            #[allow(dead_code)]
            ambiguous_owner: bool,
        }

        serde_json::from_slice::<CompleteLiveDraft>(bytes).is_ok()
    }
}

/// Best-effort extraction of one string field (such as `"entry_id"` or `"domain"`) from the intact
/// JSON prefix of a truncated draft file. Returns `None` if the prefix is not UTF-8, not a JSON
/// object, or truncated inside the string value. Never logs any byte of the draft.
fn extract_prefix_string_field(bytes: &[u8], key: &str) -> Option<String> {
    let slice = &bytes[..bytes.len().min(PREFIX_SCAN_BYTES)];
    let text = match std::str::from_utf8(slice) {
        Ok(valid) => valid,
        Err(error) => std::str::from_utf8(&slice[..error.valid_up_to()]).ok()?,
    };
    let trimmed = text.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    let needle = format!("\"{key}\"");
    let mut rest = trimmed;
    while let Some(pos) = rest.find(&needle) {
        let after_key = &rest[pos + needle.len()..];
        let after_ws = after_key.trim_start();
        let Some(after_colon) = after_ws.strip_prefix(':') else {
            rest = after_key;
            continue;
        };
        let value_start = after_colon.trim_start();
        if !value_start.starts_with('"') {
            return None;
        }
        let value_bytes = value_start.as_bytes();
        let mut i = 1usize;
        let mut escaped = false;
        while i < value_bytes.len() {
            let b = value_bytes[i];
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                let token = &value_start[..=i];
                return serde_json::from_str::<String>(token).ok();
            }
            i += 1;
        }
        return None;
    }
    None
}

/// Extract the leading 64 lowercase hex characters of a hashed draft filename stem (`<hex64>` or
/// `<hex64>-...`), if present.
fn leading_hex64(file_name: &str) -> Option<&str> {
    let stem = Path::new(file_name).file_stem().and_then(OsStr::to_str)?;
    let prefix = if stem.len() == 64 {
        stem
    } else if stem.len() > 65 && stem.as_bytes()[64] == b'-' {
        &stem[..64]
    } else {
        return None;
    };
    prefix
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        .then_some(prefix)
}

fn sha256_hex(input: &[u8]) -> String {
    format!("{:x}", Sha256::digest(input))
}

fn matches_entry_hash(file_name: &str, entry_hex: &str, actor_hex: Option<&str>) -> bool {
    let Some(prefix) = leading_hex64(file_name) else {
        return false;
    };
    prefix == entry_hex || actor_hex.is_some_and(|actor_hex| prefix == actor_hex)
}

enum FileCheck {
    Missing,
    NotRegularOrSealed,
    Valid,
    Damaged {
        byte_len: u64,
        prefix: Vec<u8>,
    },
    /// Exceeded the maximum byte size keeper will read into memory to parse as a `LiveDraft`.
    /// Never treated as verified-damaged (refused by delete) and still exportable verbatim by
    /// streaming.
    TooLarge {
        byte_len: u64,
        prefix: Vec<u8>,
    },
    /// Could not open or read (for example `chmod 000` / `EACCES`): never assume damaged and never
    /// delete.
    UnreadableIo(std::io::Error),
}

struct CheckedFile {
    check: FileCheck,
    file: Option<std::fs::File>,
    #[cfg(unix)]
    stat: Option<rustix::fs::Stat>,
}

fn inspect_open_file(
    file: &mut std::fs::File,
    stat_byte_len: u64,
    max_verify_bytes: u64,
) -> FileCheck {
    if stat_byte_len > max_verify_bytes {
        let mut prefix = Vec::new();
        if let Err(error) = std::io::Read::by_ref(file)
            .take(u64::try_from(PREFIX_SCAN_BYTES).unwrap_or(4096))
            .read_to_end(&mut prefix)
        {
            return FileCheck::UnreadableIo(error);
        }
        return FileCheck::TooLarge {
            byte_len: stat_byte_len,
            prefix,
        };
    }
    let mut bytes = Vec::new();
    let read_limit = max_verify_bytes.saturating_add(1);
    if let Err(error) = std::io::Read::by_ref(file)
        .take(read_limit)
        .read_to_end(&mut bytes)
    {
        return FileCheck::UnreadableIo(error);
    }
    let read_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if read_len > max_verify_bytes {
        let prefix = bytes[..bytes.len().min(PREFIX_SCAN_BYTES)].to_vec();
        return FileCheck::TooLarge {
            byte_len: stat_byte_len.max(read_len),
            prefix,
        };
    }
    if is_valid_live_draft(&bytes) {
        return FileCheck::Valid;
    }
    let prefix = bytes[..bytes.len().min(PREFIX_SCAN_BYTES)].to_vec();
    FileCheck::Damaged {
        byte_len: read_len,
        prefix,
    }
}

fn copy_from_start(source: &mut std::fs::File, dest: &mut std::fs::File) -> std::io::Result<u64> {
    source.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let read = match source.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        dest.write_all(&buf[..read])?;
        total = total.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
    }
    dest.sync_all()?;
    Ok(total)
}

#[cfg(unix)]
fn has_sealed_companion_in(
    dir_fd: &std::os::fd::OwnedFd,
    plain_name: &OsStr,
) -> std::io::Result<bool> {
    use rustix::fs::{statat, AtFlags, Dir};
    use rustix::io::Errno;

    let mut sealed = plain_name.to_os_string();
    sealed.push(keeper_ports::sealed::SEALED_ENDING);
    match statat(dir_fd, sealed.as_os_str(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Ok(true),
        Err(Errno::NOENT) => {}
        Err(errno) => return Err(std::io::Error::from(errno)),
    }
    let Some(plain_str) = plain_name.to_str() else {
        return Ok(false);
    };
    for entry in Dir::read_from(dir_fd)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_ok_and(|name| is_sealed_companion(name, plain_str))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(unix))]
fn has_sealed_companion_at(dir: &Path, plain_name: &str) -> std::io::Result<bool> {
    let mut sealed = std::ffi::OsString::from(plain_name);
    sealed.push(keeper_ports::sealed::SEALED_ENDING);
    match std::fs::symlink_metadata(dir.join(&sealed)) {
        Ok(_) => return Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| is_sealed_companion(name, plain_name))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(unix)]
fn check_file_in_dir(
    dir_fd: &std::os::fd::OwnedFd,
    file_name: &str,
    check_sealed: bool,
) -> CheckedFile {
    use rustix::fs::{fstat, openat, statat, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    let none = |check| CheckedFile {
        check,
        file: None,
        stat: None,
    };

    if check_sealed {
        match has_sealed_companion_in(dir_fd, OsStr::new(file_name)) {
            Ok(true) | Err(_) => return none(FileCheck::NotRegularOrSealed),
            Ok(false) => {}
        }
    }
    let lstat = match statat(dir_fd, file_name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(Errno::NOENT) => return none(FileCheck::Missing),
        Err(errno) => return none(FileCheck::UnreadableIo(std::io::Error::from(errno))),
    };
    if FileType::from_raw_mode(lstat.st_mode) != FileType::RegularFile {
        return none(FileCheck::NotRegularOrSealed);
    }
    let fd = match openat(
        dir_fd,
        file_name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return none(FileCheck::Missing),
        Err(errno) => return none(FileCheck::UnreadableIo(std::io::Error::from(errno))),
    };
    let fst = match fstat(&fd) {
        Ok(st) => st,
        Err(errno) => return none(FileCheck::UnreadableIo(std::io::Error::from(errno))),
    };
    if FileType::from_raw_mode(fst.st_mode) != FileType::RegularFile
        || fst.st_dev != lstat.st_dev
        || fst.st_ino != lstat.st_ino
    {
        return none(FileCheck::NotRegularOrSealed);
    }
    let byte_len = u64::try_from(fst.st_size).unwrap_or_default();
    let mut file = std::fs::File::from(fd);
    let check = inspect_open_file(&mut file, byte_len, MAX_UNREADABLE_DRAFT_BYTES);
    CheckedFile {
        check,
        file: Some(file),
        stat: Some(fst),
    }
}

#[cfg(not(unix))]
fn check_file_in_dir(dir: &Path, file_name: &str, check_sealed: bool) -> CheckedFile {
    let none = |check| CheckedFile { check, file: None };

    if check_sealed {
        match has_sealed_companion_at(dir, file_name) {
            Ok(true) | Err(_) => return none(FileCheck::NotRegularOrSealed),
            Ok(false) => {}
        }
    }
    let path = dir.join(file_name);
    let lmeta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return none(FileCheck::Missing);
        }
        Err(error) => return none(FileCheck::UnreadableIo(error)),
    };
    if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
        return none(FileCheck::NotRegularOrSealed);
    }
    let mut file = match std::fs::OpenOptions::new().read(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return none(FileCheck::Missing);
        }
        Err(error) => return none(FileCheck::UnreadableIo(error)),
    };
    let fmeta = match file.metadata() {
        Ok(meta) => meta,
        Err(error) => return none(FileCheck::UnreadableIo(error)),
    };
    if !fmeta.file_type().is_file() {
        return none(FileCheck::NotRegularOrSealed);
    }
    let check = inspect_open_file(&mut file, fmeta.len(), MAX_UNREADABLE_DRAFT_BYTES);
    CheckedFile {
        check,
        file: Some(file),
    }
}

fn dir_for_place(layout: &Layout, server: &str, domain: &str, place: DraftPlace) -> PathBuf {
    match place {
        DraftPlace::Active => layout.live_drafts_dir(),
        DraftPlace::LaidBy => LaidBy::of(layout, server, domain).live_drafts_dir(),
    }
}

fn make_id(place: DraftPlace, file_name: &str) -> String {
    match place {
        DraftPlace::Active => file_name.to_owned(),
        DraftPlace::LaidBy => format!("{LAID_BY_PREFIX}{file_name}"),
    }
}

/// Scan one live-drafts folder (`dir`) into `out`, returning `Ok(incomplete)` where `incomplete`
/// is `true` if any individual candidate file failed to open, stat, or read (other than
/// `NotFound`). Returns `Err(FilesError::Storage)` if `dir` itself is a symlink/non-directory or
/// cannot be opened/enumerated.
fn scan_folder(
    dir: &Path,
    domain: &str,
    place: DraftPlace,
    out: &mut Vec<UnreadableDraftVm>,
) -> Result<bool, FilesError> {
    let fail = |error: std::io::Error| FilesError::storage("live drafts", &error);

    #[cfg(unix)]
    let (dir_fd, entry_names) = {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        use rustix::fs::Dir;

        let fail_errno = |errno: rustix::io::Errno| fail(std::io::Error::from(errno));
        let Some(dir_fd) = open_folder(dir, LinkedFolder::Refused).map_err(fail)? else {
            return Ok(false);
        };
        let mut names = Vec::new();
        for entry in Dir::read_from(&dir_fd).map_err(fail_errno)? {
            let entry = entry.map_err(fail_errno)?;
            if let Ok(name) = entry.file_name().to_str() {
                if name != "." && name != ".." {
                    names.push(name.to_owned());
                }
            }
        }
        (dir_fd, names)
    };

    #[cfg(not(unix))]
    let entry_names = {
        match std::fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(FilesError::Storage(
                    "live drafts folder is not a real directory".to_owned(),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(fail(error)),
        }
        let read = match std::fs::read_dir(dir) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(fail(error)),
        };
        let mut names = Vec::new();
        for entry in read {
            let entry = entry.map_err(fail)?;
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_owned());
            }
        }
        names
    };

    let sealed_names: Vec<&str> = entry_names
        .iter()
        .map(String::as_str)
        .filter(|name| strip_sealed_ending(name).is_some())
        .collect();

    let mut incomplete = false;
    for name in &entry_names {
        let Some(kind) = validate_file_name(name) else {
            continue;
        };
        if sealed_names
            .iter()
            .any(|sealed| is_sealed_companion(sealed, name))
        {
            continue;
        }
        #[cfg(unix)]
        let CheckedFile { check, .. } = check_file_in_dir(&dir_fd, name, false);
        #[cfg(not(unix))]
        let CheckedFile { check, .. } = check_file_in_dir(dir, name, false);

        let (byte_len, prefix, too_large) = match check {
            FileCheck::Damaged { byte_len, prefix } => (byte_len, prefix, false),
            FileCheck::TooLarge { byte_len, prefix } => (byte_len, prefix, true),
            FileCheck::UnreadableIo(error) => {
                tracing::warn!(
                    %error,
                    domain,
                    "files: live draft candidate could not be read during scan"
                );
                incomplete = true;
                continue;
            }
            FileCheck::Missing | FileCheck::NotRegularOrSealed | FileCheck::Valid => continue,
        };
        if let Some(stamped_domain) = extract_prefix_string_field(&prefix, "domain") {
            if stamped_domain != domain {
                continue;
            }
        }
        let (entry_id, sentence) = match kind {
            UnreadableDraftKind::Draft => {
                let entry_id =
                    extract_prefix_string_field(&prefix, "entry_id").filter(|id| !id.is_empty());
                let sentence = if too_large {
                    UNREADABLE_TOO_LARGE_SENTENCE
                } else if entry_id.is_some() {
                    UNREADABLE_DRAFT_FILE_SENTENCE
                } else {
                    UNREADABLE_DRAFT_DOMAIN_SENTENCE
                };
                (entry_id, sentence.to_owned())
            }
            UnreadableDraftKind::Copy => {
                let sentence = if too_large {
                    UNREADABLE_TOO_LARGE_SENTENCE
                } else {
                    UNREADABLE_COPY_DOMAIN_SENTENCE
                };
                (None, sentence.to_owned())
            }
        };
        out.push(UnreadableDraftVm {
            id: make_id(place, name),
            domain: domain.to_owned(),
            kind,
            drive: None,
            entry_id,
            path: None,
            byte_len,
            size: bytes_text(byte_len),
            sentence,
        });
    }
    Ok(incomplete)
}

/// Scan every damaged `.json` live draft and `.copy` file under `layout` for `(server, domain)`,
/// checking both `live-drafts/` and `laid-by/<hash>/live-drafts/`. Works even when the domain is
/// offline, unopened, or left.
///
/// Preserves every successfully inspected damaged draft alongside `incomplete == true` when any
/// individual draft file (or one of the two folders while the other yielded items) could not be
/// opened or read, so callers can surface both the readable drafts and
/// [`UNREADABLE_SCAN_WARNING`].
///
/// # Errors
///
/// Returns [`FilesError::Storage`] if a live-drafts folder is a symbolic link, non-directory, or
/// cannot be opened/enumerated and no readable damaged drafts were found in the other folder.
pub fn inventory_scan_in(
    layout: &Layout,
    server: &str,
    domain: &str,
) -> Result<UnreadableScan, FilesError> {
    let mut found = Vec::new();
    let mut incomplete = false;
    let mut folder_error: Option<FilesError> = None;

    match scan_folder(
        &layout.live_drafts_dir(),
        domain,
        DraftPlace::Active,
        &mut found,
    ) {
        Ok(partial) => incomplete |= partial,
        Err(error) => {
            tracing::warn!(
                %error,
                domain,
                "files: active live-drafts folder could not be scanned"
            );
            incomplete = true;
            folder_error = Some(error);
        }
    }

    let laid = LaidBy::of(layout, server, domain);
    match laid.check_live_drafts_dir() {
        Ok(true) => match scan_folder(
            &laid.live_drafts_dir(),
            domain,
            DraftPlace::LaidBy,
            &mut found,
        ) {
            Ok(partial) => incomplete |= partial,
            Err(error) => {
                tracing::warn!(
                    %error,
                    domain,
                    "files: laid-by live-drafts folder could not be scanned"
                );
                incomplete = true;
                if folder_error.is_none() {
                    folder_error = Some(error);
                }
            }
        },
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(
                %error,
                domain,
                "files: laid-by live-drafts path could not be checked"
            );
            incomplete = true;
            if folder_error.is_none() {
                folder_error = Some(error);
            }
        }
    }

    if let (true, Some(error)) = (found.is_empty(), folder_error) {
        return Err(error);
    }

    found.sort_by(|a, b| {
        let a_copy = matches!(a.kind, UnreadableDraftKind::Copy);
        let b_copy = matches!(b.kind, UnreadableDraftKind::Copy);
        (a_copy, &a.path, &a.id).cmp(&(b_copy, &b.path, &b.id))
    });
    Ok(UnreadableScan {
        items: found,
        incomplete,
    })
}

/// Inventory every damaged `.json` live draft and `.copy` file under `layout` for `(server, domain)`,
/// checking both `live-drafts/` and `laid-by/<hash>/live-drafts/`. Works even when the domain is
/// offline, unopened, or left.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] if a live-drafts directory is a symbolic link or cannot be read.
pub fn inventory_in(
    layout: &Layout,
    server: &str,
    domain: &str,
) -> Result<Vec<UnreadableDraftVm>, FilesError> {
    inventory_scan_in(layout, server, domain).map(|scan| scan.items)
}

/// Inventory every damaged `.json` live draft matching `entry_id` under `layout` for
/// `(server, domain)`, matching by filename hash (`sha256(entry_id)` or `sha256(entry_id\0actor)`)
/// OR by intact `"entry_id"` JSON prefix. Works even when the domain is offline or unopened.
///
/// # Errors
///
/// Returns [`FilesError::Storage`] if a live-drafts directory is a symbolic link or cannot be read.
pub fn inventory_for_entry_in(
    layout: &Layout,
    server: &str,
    domain: &str,
    entry_id: &str,
    actor: Option<&str>,
) -> Result<Vec<UnreadableDraftVm>, FilesError> {
    let entry_hex = sha256_hex(entry_id.as_bytes());
    let actor_hex = actor.map(|a| sha256_hex(format!("{entry_id}\0{a}").as_bytes()));
    let mut found = inventory_in(layout, server, domain)?;
    found.retain(|item| {
        if item.kind != UnreadableDraftKind::Draft {
            return false;
        }
        if item.entry_id.as_deref() == Some(entry_id) {
            return true;
        }
        let file_name = item.id.strip_prefix(LAID_BY_PREFIX).unwrap_or(&item.id);
        matches_entry_hash(file_name, &entry_hex, actor_hex.as_deref())
    });
    for item in &mut found {
        item.entry_id = Some(entry_id.to_owned());
        if item.sentence == UNREADABLE_DRAFT_DOMAIN_SENTENCE {
            item.sentence = UNREADABLE_DRAFT_FILE_SENTENCE.to_owned();
        }
    }
    Ok(found)
}

fn sanitize_label(raw: &str, fallback: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = leaf
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    let trimmed = cleaned.trim_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed.contains("..") {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn export_file_name(
    domain: &str,
    id: &str,
    kind: UnreadableDraftKind,
    suggested_path: Option<&str>,
) -> String {
    let safe_domain = sanitize_label(domain, "domain");
    let prefix = match (kind, suggested_path) {
        (UnreadableDraftKind::Draft, Some(path)) => sanitize_label(path, &safe_domain),
        _ => safe_domain,
    };
    let kind_word = match kind {
        UnreadableDraftKind::Draft => "draft",
        UnreadableDraftKind::Copy => "copy",
    };
    let tag = hex::encode(&Sha256::digest(id.as_bytes())[..4]);
    format!("{prefix}-unreadable-{kind_word}-{tag}.txt")
}

/// Save the exact raw bytes of one verified unreadable (or oversized) draft or copy (`id`) to a
/// new file inside `destination` by streaming from the verified open source file, without
/// overwriting existing files and without modifying or deleting the source file inside keeper's
/// data.
///
/// `destination` must be an absolute path outside keeper's state directory and (when supplied)
/// outside `refused_root` (keeper's data directory).
///
/// # Errors
///
/// Refuses invalid/traversal ids, symlinks, `.kseal`-companioned files, readable valid drafts,
/// relative/missing/non-folder/inside-keeper destinations, or destination filename collisions.
pub fn save_unreadable_draft(
    layout: &Layout,
    server: &str,
    domain: &str,
    id: &str,
    destination: &Path,
    suggested_path: Option<&str>,
    refused_root: Option<&Path>,
) -> Result<SavedUnreadableDraftVm, FilesError> {
    let (place, file_name, kind) = parse_id(id)?;
    if !destination.is_absolute() {
        return Err(FilesError::PathRefused(
            "Pick a full folder path so keeper knows where to save the copy.".to_owned(),
        ));
    }
    let source_dir = dir_for_place(layout, server, domain, place);
    let fail = |error: std::io::Error| FilesError::storage("save unreadable draft", &error);

    if place == DraftPlace::LaidBy && !LaidBy::of(layout, server, domain).check_live_drafts_dir()? {
        return Err(FilesError::NotFound(
            "That unreadable draft is no longer on this device.".to_owned(),
        ));
    }

    #[cfg(unix)]
    let (checked, source_dir_fd) = {
        use keeper_ports::sealed::{open_folder, LinkedFolder};

        let Some(dir_fd) = open_folder(&source_dir, LinkedFolder::Refused).map_err(fail)? else {
            return Err(FilesError::NotFound(
                "That unreadable draft is no longer on this device.".to_owned(),
            ));
        };
        let checked = check_file_in_dir(&dir_fd, file_name, true);
        (checked, dir_fd)
    };
    #[cfg(not(unix))]
    let checked = check_file_in_dir(&source_dir, file_name, true);

    let prefix = match checked.check {
        FileCheck::Missing => {
            return Err(FilesError::NotFound(
                "That unreadable draft is no longer on this device.".to_owned(),
            ));
        }
        FileCheck::NotRegularOrSealed => {
            return Err(FilesError::PathRefused(
                "That file cannot be saved from keeper's live drafts.".to_owned(),
            ));
        }
        FileCheck::Valid => {
            return Err(FilesError::Storage(
                "That file can now be read as a live draft, so keeper did not export it as \
                 damaged."
                    .to_owned(),
            ));
        }
        FileCheck::UnreadableIo(error) => return Err(fail(error)),
        FileCheck::Damaged { prefix, .. } | FileCheck::TooLarge { prefix, .. } => prefix,
    };

    if let Some(stamped_domain) = extract_prefix_string_field(&prefix, "domain") {
        if stamped_domain != domain {
            return Err(FilesError::NotFound(
                "That unreadable draft does not belong to this domain.".to_owned(),
            ));
        }
    }

    let mut source_file = checked.file.ok_or_else(|| {
        FilesError::NotFound("That unreadable draft is no longer on this device.".to_owned())
    })?;

    #[cfg(unix)]
    {
        use rustix::fs::{statat, AtFlags};
        use rustix::io::Errno;

        let now_st = match statat(&source_dir_fd, file_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => {
                return Err(FilesError::NotFound(
                    "That unreadable draft is no longer on this device.".to_owned(),
                ));
            }
            Err(errno) => return Err(fail(std::io::Error::from(errno))),
        };
        if !checked
            .stat
            .is_some_and(|prev| now_st.st_dev == prev.st_dev && now_st.st_ino == prev.st_ino)
        {
            return Err(FilesError::Storage(
                "That file changed while keeper checked it, so keeper did not export it."
                    .to_owned(),
            ));
        }
    }

    let canonical_dest = destination.canonicalize().map_err(|_| {
        FilesError::PathRefused(format!(
            "{} is not there any more, so keeper saved nothing.",
            destination.display()
        ))
    })?;
    if !canonical_dest.is_dir() {
        return Err(FilesError::PathRefused(format!(
            "{} is a file, not a folder, so keeper has nowhere to put the copy.",
            destination.display()
        )));
    }
    let mut forbidden_roots: Vec<&Path> = Vec::new();
    if let Some(state_dir) = layout
        .local_db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        forbidden_roots.push(state_dir);
    }
    if let Some(root) = refused_root.filter(|p| !p.as_os_str().is_empty()) {
        forbidden_roots.push(root);
    }
    for root in forbidden_roots {
        let inside = match root.canonicalize() {
            Ok(canonical_root) => canonical_dest.starts_with(&canonical_root),
            Err(_) => root.is_absolute() && canonical_dest.starts_with(root),
        };
        if inside {
            return Err(FilesError::PathRefused(
                "Pick a folder outside keeper's own data.".to_owned(),
            ));
        }
    }

    let out_name = export_file_name(domain, id, kind, suggested_path);
    let target = canonical_dest.join(&out_name);

    #[cfg(unix)]
    let byte_len = {
        use rustix::fs::{fsync, open, openat, unlinkat, AtFlags, Dir, Mode, OFlags};
        use rustix::io::Errno;

        let fail_errno = |errno: Errno| fail(std::io::Error::from(errno));
        let dest_dir_fd = open(
            &canonical_dest,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(fail_errno)?;

        for entry in Dir::read_from(&dest_dir_fd).map_err(fail_errno)? {
            let entry = entry.map_err(fail_errno)?;
            if entry
                .file_name()
                .to_str()
                .is_ok_and(|name| keeper_paths::names::same_entry_folded(name, &out_name))
            {
                return Err(FilesError::Exists(out_name));
            }
        }

        let out_fd = openat(
            &dest_dir_fd,
            &out_name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(|errno| {
            if errno == Errno::EXIST {
                FilesError::Exists(out_name.clone())
            } else {
                fail_errno(errno)
            }
        })?;
        let mut out = std::fs::File::from(out_fd);
        let written = match copy_from_start(&mut source_file, &mut out) {
            Ok(written) => written,
            Err(error) => {
                drop(out);
                let _ = unlinkat(&dest_dir_fd, &out_name, AtFlags::empty());
                return Err(fail(error));
            }
        };
        drop(out);
        fsync(&dest_dir_fd).map_err(fail_errno)?;
        written
    };

    #[cfg(not(unix))]
    let byte_len = {
        match keeper_folder::files_write::collides(&canonical_dest, &out_name) {
            Ok(true) => {
                return Err(FilesError::Exists(out_name));
            }
            Ok(false) => {}
            Err(refusal) => return Err(FilesError::Storage(refusal.to_string())),
        }

        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        let mut out = opts.open(&target).map_err(fail)?;
        let written = match copy_from_start(&mut source_file, &mut out) {
            Ok(written) => written,
            Err(error) => {
                drop(out);
                let _ = std::fs::remove_file(&target);
                return Err(fail(error));
            }
        };
        drop(out);
        crate::local::sync_dir(&canonical_dest)?;
        written
    };

    let size = bytes_text(byte_len);
    Ok(SavedUnreadableDraftVm {
        path: target.display().to_string(),
        file_name: out_name.clone(),
        byte_len,
        sentence: format!(
            "Saved as {out_name} ({size}). The copy in keeper stays until you delete it."
        ),
    })
}

/// Confirm `dir` already exists as a real (non-symlink) directory. Returns `Ok(false)` on
/// `NotFound` so deletion never creates missing directories or lock files on disk, and fails
/// closed (`Err(PathRefused)`) on symlinks or non-directories.
fn ensure_real_existing_dir(dir: &Path) -> Result<bool, FilesError> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(
            FilesError::PathRefused("live drafts folder is not a real directory".to_owned()),
        ),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(FilesError::storage("delete unreadable draft", &error)),
    }
}

/// Confirm the queue parent and every directory leading to the target live-drafts folder already
/// exist as real (non-symlink) directories before acquiring `files-queue.json.lock`.
fn ensure_target_dirs_exist(
    layout: &Layout,
    server: &str,
    domain: &str,
    place: DraftPlace,
) -> Result<bool, FilesError> {
    if let Some(queue_parent) = layout
        .queue_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        if !ensure_real_existing_dir(queue_parent)? {
            return Ok(false);
        }
    }
    match place {
        DraftPlace::Active => ensure_real_existing_dir(&layout.live_drafts_dir()),
        DraftPlace::LaidBy => {
            let laid_dir = LaidBy::of(layout, server, domain).live_drafts_dir();
            if let Some(domain_dir) = laid_dir.parent() {
                if let Some(laid_root) = domain_dir.parent() {
                    if !ensure_real_existing_dir(laid_root)? {
                        return Ok(false);
                    }
                }
                if !ensure_real_existing_dir(domain_dir)? {
                    return Ok(false);
                }
            }
            ensure_real_existing_dir(&laid_dir)
        }
    }
}

/// Acquire an existing per-draft `.lock` inside `dir_fd` without creating one, verifying
/// `O_NOFOLLOW`, regular-file type, and `(st_dev, st_ino)` stability across `try_lock()`.
#[cfg(unix)]
fn try_lock_existing_in_dir(
    dir_fd: &std::os::fd::OwnedFd,
    lock_name: &OsStr,
) -> Result<Option<(std::fs::File, rustix::fs::Stat)>, FilesError> {
    use rustix::fs::{fstat, openat, statat, AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    const MAX_LOCK_RETRIES: usize = 8;

    for _ in 0..MAX_LOCK_RETRIES {
        let lstat = match statat(dir_fd, lock_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => return Ok(None),
            Err(errno) => {
                return Err(FilesError::storage(
                    "live draft lock",
                    &std::io::Error::from(errno),
                ));
            }
        };
        if FileType::from_raw_mode(lstat.st_mode) != FileType::RegularFile {
            return Err(FilesError::PathRefused(
                "live draft lock is not a regular file".to_owned(),
            ));
        }
        let fd = match openat(
            dir_fd,
            lock_name,
            OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(errno) => {
                return Err(FilesError::storage(
                    "live draft lock",
                    &std::io::Error::from(errno),
                ));
            }
        };
        let file = std::fs::File::from(fd);
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(FilesError::Storage(
                    "That draft is currently open in a live session, so keeper did not delete it."
                        .to_owned(),
                ));
            }
            Err(std::fs::TryLockError::Error(error))
                if error.kind() == std::io::ErrorKind::Unsupported =>
            {
                return Ok(None);
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(FilesError::storage("live draft lock", &error));
            }
        }
        let fst = fstat(&file).map_err(|errno| {
            FilesError::storage("live draft lock", &std::io::Error::from(errno))
        })?;
        let now_st = match statat(dir_fd, lock_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => {
                drop(file);
                continue;
            }
            Err(errno) => {
                return Err(FilesError::storage(
                    "live draft lock",
                    &std::io::Error::from(errno),
                ));
            }
        };
        if FileType::from_raw_mode(fst.st_mode) == FileType::RegularFile
            && fst.st_dev == lstat.st_dev
            && fst.st_ino == lstat.st_ino
            && fst.st_dev == now_st.st_dev
            && fst.st_ino == now_st.st_ino
        {
            return Ok(Some((file, fst)));
        }
        drop(file);
    }
    Err(FilesError::Storage(
        "That draft lock changed while keeper checked it, so keeper did not delete it.".to_owned(),
    ))
}

/// Check without creating a lock file whether an existing per-draft `.lock` sidecar is currently
/// held by an active live session.
#[cfg(not(unix))]
fn check_not_actively_locked(
    dir: &Path,
    file_name: &str,
) -> Result<Option<std::fs::File>, FilesError> {
    let mut lock_name = std::ffi::OsString::from(file_name);
    lock_name.push(".lock");
    let lock_path = dir.join(lock_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true);
    let file = match opts.open(&lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FilesError::storage("live draft lock", &error)),
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(FilesError::Storage(
            "That draft is currently open in a live session, so keeper did not delete it."
                .to_owned(),
        )),
        Err(std::fs::TryLockError::Error(error))
            if error.kind() == std::io::ErrorKind::Unsupported =>
        {
            Ok(None)
        }
        Err(std::fs::TryLockError::Error(error)) => {
            Err(FilesError::storage("live draft lock", &error))
        }
    }
}

/// Delete one specific damaged `.json` draft or `.copy` file inside `layout` for `(server, domain)`
/// ONLY on explicit user action.
///
/// Re-verifies under `files-queue.json.lock` that the file is a regular, non-symlinked,
/// non-sealed file that STILL fails `LiveDraft` parsing before unlinking. Refuses to delete valid
/// readable drafts, symlinks, sealed files, or temporarily unreadable (`EACCES`) files. Never
/// creates directories or lock files when the domain's live-drafts folder does not exist.
///
/// Returns `Ok(true)` if deleted, `Ok(false)` if it was already gone.
///
/// # Errors
///
/// Refuses invalid ids, symlinks, `.kseal` companions, readable valid drafts, active live locks,
/// or I/O failures.
pub fn delete_unreadable_draft(
    layout: &Layout,
    server: &str,
    domain: &str,
    id: &str,
) -> Result<bool, FilesError> {
    let (place, file_name, kind) = parse_id(id)?;
    if !ensure_target_dirs_exist(layout, server, domain, place)? {
        return Ok(false);
    }
    let _queue_lock = crate::queue::lock_queue_file(&layout.queue_file)?;
    let target_dir = dir_for_place(layout, server, domain, place);
    let fail = |error: std::io::Error| FilesError::storage("delete unreadable draft", &error);

    if place == DraftPlace::LaidBy && !LaidBy::of(layout, server, domain).check_live_drafts_dir()? {
        return Ok(false);
    }

    #[cfg(unix)]
    {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        use rustix::fs::{fsync, statat, unlinkat, AtFlags};
        use rustix::io::Errno;

        let Some(dir_fd) = open_folder(&target_dir, LinkedFolder::Refused).map_err(fail)? else {
            return Ok(false);
        };

        let mut lock_name = std::ffi::OsString::from(file_name);
        lock_name.push(".lock");
        let draft_lock = if place == DraftPlace::Active && kind == UnreadableDraftKind::Draft {
            try_lock_existing_in_dir(&dir_fd, &lock_name)?
        } else {
            None
        };

        let checked = check_file_in_dir(&dir_fd, file_name, true);
        let prefix = match checked.check {
            FileCheck::Missing => return Ok(false),
            FileCheck::NotRegularOrSealed => {
                return Err(FilesError::PathRefused(
                    "That file cannot be deleted from keeper's live drafts.".to_owned(),
                ));
            }
            FileCheck::Valid => {
                return Err(FilesError::Storage(
                    "That file can now be read as a live draft, so keeper did not delete it."
                        .to_owned(),
                ));
            }
            FileCheck::TooLarge { .. } => {
                return Err(FilesError::Storage(
                    "That file is too large for keeper to check safely, so keeper did not delete \
                     it."
                    .to_owned(),
                ));
            }
            FileCheck::UnreadableIo(error) => return Err(fail(error)),
            FileCheck::Damaged { prefix, .. } => prefix,
        };
        drop(checked.file);
        if let Some(stamped_domain) = extract_prefix_string_field(&prefix, "domain") {
            if stamped_domain != domain {
                return Ok(false);
            }
        }
        // Re-verify the directory entry still points to the exact same inode we just inspected so
        // a concurrent valid write replacing the path can never be unlinked.
        let now_st = match statat(&dir_fd, file_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => return Ok(false),
            Err(errno) => return Err(fail(std::io::Error::from(errno))),
        };
        if !checked
            .stat
            .is_some_and(|prev| now_st.st_dev == prev.st_dev && now_st.st_ino == prev.st_ino)
        {
            return Err(FilesError::Storage(
                "That file changed while keeper checked it, so keeper did not delete it."
                    .to_owned(),
            ));
        }
        match unlinkat(&dir_fd, file_name, AtFlags::empty()) {
            Ok(()) => {}
            Err(Errno::NOENT) => return Ok(false),
            Err(errno) => return Err(fail(std::io::Error::from(errno))),
        }

        // Unlink the unused per-draft `.lock` through `dir_fd` while still holding our verified
        // lock, only after confirming neither `file_name` nor any `.kseal` companion exists.
        if let Some((lock_file, lock_stat)) = draft_lock {
            let draft_gone = matches!(
                statat(&dir_fd, file_name, AtFlags::SYMLINK_NOFOLLOW),
                Err(Errno::NOENT)
            );
            let no_sealed = matches!(
                has_sealed_companion_in(&dir_fd, OsStr::new(file_name)),
                Ok(false)
            );
            let same_lock = matches!(
                statat(&dir_fd, &lock_name, AtFlags::SYMLINK_NOFOLLOW),
                Ok(st) if st.st_dev == lock_stat.st_dev && st.st_ino == lock_stat.st_ino
            );
            if draft_gone && no_sealed && same_lock {
                let _ = unlinkat(&dir_fd, &lock_name, AtFlags::empty());
            }
            drop(lock_file);
        }

        fsync(&dir_fd).map_err(|errno| fail(std::io::Error::from(errno)))?;
    }

    #[cfg(not(unix))]
    {
        let draft_lock = if place == DraftPlace::Active && kind == UnreadableDraftKind::Draft {
            check_not_actively_locked(&target_dir, file_name)?
        } else {
            None
        };
        let checked = check_file_in_dir(&target_dir, file_name, true);
        let prefix = match checked.check {
            FileCheck::Missing => return Ok(false),
            FileCheck::NotRegularOrSealed => {
                return Err(FilesError::PathRefused(
                    "That file cannot be deleted from keeper's live drafts.".to_owned(),
                ));
            }
            FileCheck::Valid => {
                return Err(FilesError::Storage(
                    "That file can now be read as a live draft, so keeper did not delete it."
                        .to_owned(),
                ));
            }
            FileCheck::TooLarge { .. } => {
                return Err(FilesError::Storage(
                    "That file is too large for keeper to check safely, so keeper did not delete \
                     it."
                    .to_owned(),
                ));
            }
            FileCheck::UnreadableIo(error) => return Err(fail(error)),
            FileCheck::Damaged { prefix, .. } => prefix,
        };
        drop(checked.file);
        if let Some(stamped_domain) = extract_prefix_string_field(&prefix, "domain") {
            if stamped_domain != domain {
                return Ok(false);
            }
        }
        match std::fs::remove_file(target_dir.join(file_name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(fail(error)),
        }
        drop(draft_lock);
        if place == DraftPlace::Active && kind == UnreadableDraftKind::Draft {
            let json_path = target_dir.join(file_name);
            let mut lock_name = std::ffi::OsString::from(file_name);
            lock_name.push(".lock");
            let lock_path = target_dir.join(lock_name);
            crate::queue::try_remove_unused_lock(&lock_path, &json_path);
        }
        crate::local::sync_dir_if_exists(&target_dir)?;
    }

    if place == DraftPlace::LaidBy {
        LaidBy::of(layout, server, domain).prune_if_empty();
    }
    Ok(true)
}

impl Files {
    /// Scan every damaged live draft (`.json`) and set-aside copy (`.copy`) keeper holds for this
    /// domain, enriched with `drive` and `path` whenever a draft can be matched to an entry in
    /// the domain's replica or local store, and reporting `incomplete == true` when any candidate
    /// draft or folder could not be opened or read.
    ///
    /// Restricted (`self.lesser`) handles always fail closed (`Ok(UnreadableScan::default())`)
    /// because unreadable draft bytes or inaccessible files may hold `#private` words.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the live-drafts folder cannot be inspected safely and
    /// no readable damaged drafts were collected.
    pub fn unreadable_drafts_scan(&self) -> Result<UnreadableScan, FilesError> {
        if self.lesser {
            return Ok(UnreadableScan::default());
        }
        let scan = inventory_scan_in(&self.layout, &self.at.server, &self.at.domain)?;
        let mut items = scan.items;
        let needs_hash_lookup = items.iter().any(|item| {
            item.kind == UnreadableDraftKind::Draft
                && item.entry_id.is_none()
                && leading_hex64(item.id.strip_prefix(LAID_BY_PREFIX).unwrap_or(&item.id)).is_some()
        });
        if needs_hash_lookup {
            let hashes = self.entry_id_hash_index();
            for item in &mut items {
                if item.kind != UnreadableDraftKind::Draft || item.entry_id.is_some() {
                    continue;
                }
                let file_name = item.id.strip_prefix(LAID_BY_PREFIX).unwrap_or(&item.id);
                if let Some(eid) = leading_hex64(file_name).and_then(|hex| hashes.get(hex)) {
                    item.entry_id = Some(eid.clone());
                }
            }
        }
        for item in &mut items {
            if item.kind == UnreadableDraftKind::Draft {
                if let Some(eid) = item.entry_id.clone() {
                    if let Some((drive, path)) = self.resolve_entry_place(&eid) {
                        item.drive = Some(drive);
                        item.path = Some(path);
                        if item.sentence == UNREADABLE_DRAFT_DOMAIN_SENTENCE {
                            item.sentence = UNREADABLE_DRAFT_FILE_SENTENCE.to_owned();
                        }
                    }
                }
            }
        }
        items.sort_by(|a, b| {
            let a_copy = matches!(a.kind, UnreadableDraftKind::Copy);
            let b_copy = matches!(b.kind, UnreadableDraftKind::Copy);
            (a_copy, &a.drive, &a.path, &a.id).cmp(&(b_copy, &b.drive, &b.path, &b.id))
        });
        Ok(UnreadableScan {
            items,
            incomplete: scan.incomplete,
        })
    }

    /// Every damaged live draft (`.json`) and set-aside copy (`.copy`) keeper holds for this
    /// domain, enriched with `drive` and `path` whenever a draft can be matched to an entry in
    /// the domain's replica or local store. `.copy` files never resolve to a single file and
    /// name only the domain.
    ///
    /// Restricted (`self.lesser`) handles always fail closed (`Ok(Vec::new())`) because unreadable
    /// draft bytes may hold `#private` words added before truncation.
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the live-drafts folder cannot be inspected safely.
    pub fn unreadable_drafts(&self) -> Result<Vec<UnreadableDraftVm>, FilesError> {
        self.unreadable_drafts_scan().map(|scan| scan.items)
    }

    /// Damaged `.json` live drafts matching `entry_id` on this device, enriched with `(drive, path)`.
    /// Restricted (`self.lesser`) handles always fail closed (`Ok(Vec::new())`).
    ///
    /// # Errors
    ///
    /// Returns [`FilesError::Storage`] if the live-drafts folder cannot be inspected safely.
    pub fn unreadable_drafts_for_entry(
        &self,
        entry_id: &str,
    ) -> Result<Vec<UnreadableDraftVm>, FilesError> {
        if self.lesser {
            return Ok(Vec::new());
        }
        let mut items = inventory_for_entry_in(
            &self.layout,
            &self.at.server,
            &self.at.domain,
            entry_id,
            Some(&self.source.actor),
        )?;
        if items.is_empty() {
            return Ok(items);
        }
        if let Some((drive, path)) = self.resolve_entry_place(entry_id) {
            for item in &mut items {
                item.drive = Some(drive.clone());
                item.path = Some(path.clone());
            }
        }
        Ok(items)
    }

    /// Save one verified unreadable draft or copy (`id`) as it is into `destination`, keeping the
    /// damaged file untouched inside keeper's data. Restricted (`self.lesser`) handles always fail
    /// closed.
    ///
    /// # Errors
    ///
    /// See [`save_unreadable_draft`].
    pub fn save_unreadable_draft(
        &self,
        id: &str,
        destination: &Path,
        refused_root: Option<&Path>,
    ) -> Result<SavedUnreadableDraftVm, FilesError> {
        if self.lesser {
            return Err(FilesError::NotFound(
                "That unreadable draft is no longer on this device.".to_owned(),
            ));
        }
        let suggested = self
            .unreadable_drafts()?
            .into_iter()
            .find(|item| item.id == id)
            .and_then(|item| item.path);
        save_unreadable_draft(
            &self.layout,
            &self.at.server,
            &self.at.domain,
            id,
            destination,
            suggested.as_deref(),
            refused_root,
        )
    }

    /// Delete one specific verified unreadable draft or copy (`id`) on explicit user action.
    /// Restricted (`self.lesser`) handles always fail closed (`Ok(false)`).
    ///
    /// # Errors
    ///
    /// See [`delete_unreadable_draft`].
    pub fn delete_unreadable_draft(&self, id: &str) -> Result<bool, FilesError> {
        if self.lesser {
            return Ok(false);
        }
        delete_unreadable_draft(&self.layout, &self.at.server, &self.at.domain, id)
    }

    fn entry_id_hash_index(&self) -> HashMap<String, String> {
        let mut ids = HashSet::new();
        if let Ok(rows) = self
            .source
            .replica
            .query("SELECT id FROM files_entries", &[])
        {
            for row in rows {
                if let Some(id) = row.get("id").and_then(serde_json::Value::as_str) {
                    ids.insert(id.to_owned());
                }
            }
        }
        if let Ok(drives) = self.local.drives() {
            for drive in drives {
                if drive.drive.is_empty() {
                    continue;
                }
                if let Ok(seen) = self.local.seen_in(&drive.drive) {
                    for row in seen {
                        ids.insert(row.entry_id);
                    }
                }
            }
        }
        let mut index = HashMap::with_capacity(ids.len() * 2);
        let actor = &self.source.actor;
        for id in ids {
            index.insert(sha256_hex(id.as_bytes()), id.clone());
            index.insert(sha256_hex(format!("{id}\0{actor}").as_bytes()), id);
        }
        index
    }

    fn resolve_entry_place(&self, entry_id: &str) -> Option<(String, String)> {
        if let Ok(Some(entry)) = self.entry(entry_id) {
            if let Ok((drive, path)) = self.path_of(&entry) {
                return Some((drive, path));
            }
        }
        if let Ok(Some(row)) = self.local.row(entry_id) {
            if let Ok(seen) = self.local.seen_in(&row.drive) {
                if let Some(found) = seen.into_iter().find(|s| s.entry_id == entry_id) {
                    return Some((row.drive, found.path));
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use std::sync::Arc;
    use std::time::Duration;

    use keeper_accounts_api::Role;
    use keeper_ports::Replica as _;
    use keeper_testkit::files::{FilesReplica, FilesServer};

    use super::*;
    use crate::local::LocalStore;
    use crate::sync_view::LinkFacts;

    const SERVER: &str = "https://hq.example/";
    const DOMAIN: &str = "alpha";

    fn valid_draft_json(entry_id: &str, text: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "entry_id": entry_id,
            "actor": "ana",
            "opened_at_ms": 1,
            "opened_by_actor": "ana",
            "synced_text": "before\n",
            "ground_is_sure": true,
            "sent": [],
            "text": text,
            "crdt": "00",
            "commits": ["c1"],
            "domain": DOMAIN,
            "membership": 0
        }))
        .expect("encode draft")
    }

    fn setup_files() -> (
        tempfile::TempDir,
        Layout,
        Arc<FilesServer>,
        Arc<FilesReplica>,
        Files,
        String,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let layout = Layout::under(&dir.path().join("state"));
        let server = FilesServer::new(DOMAIN);
        let root = server.create_drive("owner", "notes");
        let entry_id = server.create_file(
            "owner",
            &root,
            "diary.md",
            &format!("sha256:{}", "a".repeat(64)),
            12,
        );
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let files = Files::new(SERVER, replica.source(DOMAIN), None, &layout)
            .expect("open files")
            .with_receipt_wait(Duration::from_millis(500));
        files.subscribe_drives().expect("drives");
        replica.pull();
        (dir, layout, server, replica, files, entry_id)
    }

    /// Story 0.9 verification scenario end-to-end:
    /// A truncated `.json` live draft (plain words still intact in prefix) and an all-zeros
    /// `.copy` file:
    /// - Both appear in inventory and `sync_view` (draft on the drive's card with path; `.copy`
    ///   at domain level with no file path).
    /// - Saving the truncated draft writes exact raw bytes containing the typed words AND keeps
    ///   the damaged draft untouched until explicit deletion.
    /// - Deleting the all-zeros `.copy` removes ONLY that file; attempting to delete a valid
    ///   readable draft is refused.
    /// - Neither disappears on `settle_live_drafts`, restart (`Files::new`), or `leave()` + `sweep()`.
    #[test]
    fn truncated_draft_and_zero_copy_survive_settle_restart_and_leave_until_deleted() {
        let (dir, layout, _server, replica, files, entry_id) = setup_files();
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir live-drafts");

        // 1. Live draft with its end cut off: plain words are still inside the prefix.
        let full = valid_draft_json(&entry_id, "unsent plain words from diary");
        let cut = full
            .windows(b"from diary".len())
            .position(|w| w == b"from diary")
            .expect("plain words present")
            + b"from diary".len();
        let truncated_bytes = full[..cut].to_vec();
        let draft_name = format!(
            "{}-{}.json",
            sha256_hex(entry_id.as_bytes()),
            ulid::Ulid::new()
        );
        let draft_path = drafts_dir.join(&draft_name);
        std::fs::write(&draft_path, &truncated_bytes).expect("write truncated draft");

        // 2. A set-aside `.copy` of nothing but zeros.
        let copy_name = format!("{}.copy", ulid::Ulid::new());
        let copy_path = drafts_dir.join(&copy_name);
        let zero_bytes = vec![0u8; 256];
        std::fs::write(&copy_path, &zero_bytes).expect("write zero copy");

        // 3. A valid readable draft beside them (must never appear as unreadable or be deleted).
        let valid_name = format!(
            "{}-{}.json",
            sha256_hex(entry_id.as_bytes()),
            ulid::Ulid::new()
        );
        let valid_path = drafts_dir.join(&valid_name);
        std::fs::write(&valid_path, valid_draft_json(&entry_id, "healthy draft"))
            .expect("write valid draft");

        // Inventory & sync_view see BOTH damaged items and NOT the valid draft.
        let listed = files.unreadable_drafts().expect("list unreadable");
        assert_eq!(listed.len(), 2);
        let found_draft = listed
            .iter()
            .find(|item| item.id == draft_name)
            .expect("truncated draft listed");
        assert_eq!(found_draft.kind, UnreadableDraftKind::Draft);
        assert_eq!(found_draft.drive.as_deref(), Some("notes"));
        assert_eq!(found_draft.entry_id.as_deref(), Some(entry_id.as_str()));
        assert_eq!(found_draft.path.as_deref(), Some("diary.md"));
        assert_eq!(found_draft.byte_len, truncated_bytes.len() as u64);

        let found_copy = listed
            .iter()
            .find(|item| item.id == copy_name)
            .expect("zero copy listed");
        assert_eq!(found_copy.kind, UnreadableDraftKind::Copy);
        assert_eq!(found_copy.domain, DOMAIN);
        assert_eq!(found_copy.drive, None);
        assert_eq!(found_copy.entry_id, None);
        assert_eq!(found_copy.path, None);
        assert_eq!(found_copy.byte_len, 256);

        // Live file editor lookup matches ONLY the file's damaged draft, never the `.copy`.
        let for_file = files
            .unreadable_drafts_for_entry(&entry_id)
            .expect("for entry");
        assert_eq!(for_file.len(), 1);
        assert_eq!(for_file[0].id, draft_name);

        // Sync view attaches the damaged draft to the drive card and the `.copy` to the domain.
        let sync = files
            .sync_view("Alpha", None, LinkFacts::not_held(), &|_| None)
            .expect("sync view");
        assert_eq!(sync.drives.len(), 1);
        assert_eq!(sync.drives[0].card.unreadable_drafts.len(), 1);
        assert_eq!(sync.drives[0].card.unreadable_drafts[0].id, draft_name);
        assert_eq!(sync.unreadable_drafts.len(), 1);
        assert_eq!(sync.unreadable_drafts[0].id, copy_name);

        // Neither goes away on settle_live_drafts (when module feature enabled) or restart.
        #[cfg(feature = "module")]
        {
            let _ = files.settle_live_drafts();
            assert_eq!(
                std::fs::read(&draft_path).expect("draft survives settle"),
                truncated_bytes
            );
            assert_eq!(
                std::fs::read(&copy_path).expect("copy survives settle"),
                zero_bytes
            );
        }

        drop(files);
        let reopened = Files::new(SERVER, replica.source(DOMAIN), None, &layout)
            .expect("reopen after restart");
        assert_eq!(
            reopened.unreadable_drafts().expect("after restart").len(),
            2
        );

        // Saving the truncated draft exports the exact bytes containing the plain words AND leaves
        // the damaged draft untouched inside keeper's data.
        let export_dir = dir.path().join("exported");
        std::fs::create_dir_all(&export_dir).expect("mkdir export");
        let saved = reopened
            .save_unreadable_draft(&draft_name, &export_dir, None)
            .expect("save truncated draft");
        assert_eq!(saved.byte_len, truncated_bytes.len() as u64);
        assert!(saved.file_name.starts_with("diary.md-unreadable-draft-"));
        let saved_bytes = std::fs::read(&saved.path).expect("read saved file");
        assert_eq!(saved_bytes, truncated_bytes);
        assert!(
            String::from_utf8_lossy(&saved_bytes).contains("unsent plain words from diary"),
            "saved file preserves the plain words"
        );
        assert!(
            draft_path.is_file(),
            "saving must not delete the damaged draft from keeper's data"
        );

        // Trying to save into the same folder a second time refuses rather than overwriting.
        assert!(reopened
            .save_unreadable_draft(&draft_name, &export_dir, None)
            .is_err());

        // Trying to delete a valid readable draft via the damaged-delete API is REFUSED.
        assert!(
            reopened.delete_unreadable_draft(&valid_name).is_err(),
            "must never delete a valid readable draft"
        );
        assert!(valid_path.is_file(), "valid draft remains intact");

        // Leave the drive/domain: BOTH damaged files survive `leave()` AND `sweep()`, and remain
        // visible via layout-level inventory!
        drop(reopened);
        let _ = crate::local::leave(&layout, SERVER, DOMAIN);
        let _ = crate::local::sweep(&layout, SERVER, DOMAIN);
        assert_eq!(
            std::fs::read(&draft_path).expect("draft survives leave + sweep"),
            truncated_bytes
        );
        assert_eq!(
            std::fs::read(&copy_path).expect("copy survives leave + sweep"),
            zero_bytes
        );
        let after_leave = inventory_in(&layout, SERVER, DOMAIN).expect("inventory after leave");
        assert_eq!(after_leave.len(), 2);

        // Person can still save after the domain was left, and delete the all-zeros copy.
        let export_after_leave = dir.path().join("exported-left");
        std::fs::create_dir_all(&export_after_leave).expect("mkdir export-left");
        let saved_left = save_unreadable_draft(
            &layout,
            SERVER,
            DOMAIN,
            &draft_name,
            &export_after_leave,
            None,
            None,
        )
        .expect("save after leave");
        assert_eq!(
            std::fs::read(&saved_left.path).expect("read left save"),
            truncated_bytes
        );

        assert!(
            delete_unreadable_draft(&layout, SERVER, DOMAIN, &copy_name).expect("delete zero copy"),
            "zero copy deleted on person's word"
        );
        assert!(!copy_path.exists(), "zero copy unlinked");
        assert!(draft_path.is_file(), "truncated draft still untouched");
        let remaining = inventory_in(&layout, SERVER, DOMAIN).expect("remaining");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, draft_name);
    }

    #[test]
    fn hostile_names_and_paths_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let layout = Layout::under(&dir.path().join("state"));
        let _ = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).expect("mkdir out");

        for bad in [
            "",
            "../escape.json",
            "sub/file.json",
            "sub\\file.json",
            ".hidden.json",
            "draft.txt",
            "draft.json.lock",
            "draft.json.kseal",
            "laid-by/../escape.json",
            "laid-by/sub/a.copy",
            "a\0b.json",
        ] {
            assert!(
                save_unreadable_draft(&layout, SERVER, DOMAIN, bad, &dest, None, None).is_err(),
                "save must refuse {bad:?}"
            );
            assert!(
                delete_unreadable_draft(&layout, SERVER, DOMAIN, bad).is_err(),
                "delete must refuse {bad:?}"
            );
        }

        // Saving inside keeper's own state dir is refused.
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        std::fs::write(drafts_dir.join("broken.json"), b"{cut").expect("write broken");
        assert!(
            save_unreadable_draft(
                &layout,
                SERVER,
                DOMAIN,
                "broken.json",
                &drafts_dir,
                None,
                None
            )
            .is_err(),
            "destination inside keeper state must be refused"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_kseal_companions_are_never_exported_or_deleted() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let layout = Layout::under(&dir.path().join("state"));
        let _ = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).expect("mkdir out");

        // Symlinked draft pointing outside.
        let outside = dir.path().join("secret.txt");
        std::fs::write(&outside, b"not a draft").expect("write outside");
        symlink(&outside, drafts_dir.join("linked.json")).expect("symlink");

        // Plain file with a `.kseal` companion.
        let sealed_plain = drafts_dir.join("sealed.json");
        std::fs::write(&sealed_plain, b"{truncated").expect("write plain");
        std::fs::write(drafts_dir.join("sealed.json.kseal"), b"ciphertext").expect("write kseal");

        assert!(inventory_in(&layout, SERVER, DOMAIN)
            .expect("inventory")
            .is_empty());
        assert!(
            save_unreadable_draft(&layout, SERVER, DOMAIN, "linked.json", &dest, None, None)
                .is_err()
        );
        assert!(delete_unreadable_draft(&layout, SERVER, DOMAIN, "linked.json").is_err());
        assert!(
            save_unreadable_draft(&layout, SERVER, DOMAIN, "sealed.json", &dest, None, None)
                .is_err()
        );
        assert!(delete_unreadable_draft(&layout, SERVER, DOMAIN, "sealed.json").is_err());
        assert_eq!(std::fs::read(&outside).expect("outside"), b"not a draft");
        assert!(sealed_plain.is_file());
    }

    #[test]
    fn hash_only_corrupted_draft_still_matches_entry_by_filename_hash() {
        let (_dir, layout, _server, _replica, files, entry_id) = setup_files();
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let name = format!(
            "{}-{}.json",
            sha256_hex(entry_id.as_bytes()),
            ulid::Ulid::new()
        );
        // Zeroed bytes: no JSON `"entry_id"` inside, only the filename hash identifies the file.
        std::fs::write(drafts_dir.join(&name), vec![0u8; 64]).expect("write zeros");

        let all = files.unreadable_drafts().expect("all");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].entry_id.as_deref(), Some(entry_id.as_str()));
        assert_eq!(all[0].drive.as_deref(), Some("notes"));
        assert_eq!(all[0].path.as_deref(), Some("diary.md"));

        let for_entry = files
            .unreadable_drafts_for_entry(&entry_id)
            .expect("for entry");
        assert_eq!(for_entry.len(), 1);
        assert_eq!(for_entry[0].id, name);
    }

    #[test]
    fn laid_by_damaged_draft_is_listed_saved_and_deleted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let layout = Layout::under(&dir.path().join("state"));
        let _ = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let laid = LaidBy::of(&layout, SERVER, DOMAIN);
        let laid_drafts = laid.live_drafts_dir();
        std::fs::create_dir_all(&laid_drafts).expect("mkdir laid drafts");
        let name = "laid-damaged.json";
        let payload = b"{\"entry_id\":\"e1\",\"text\":\"laid by words";
        std::fs::write(laid_drafts.join(name), payload).expect("write laid damaged");

        let found = inventory_in(&layout, SERVER, DOMAIN).expect("inventory");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, format!("laid-by/{name}"));

        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).expect("mkdir out");
        let saved = save_unreadable_draft(&layout, SERVER, DOMAIN, &found[0].id, &dest, None, None)
            .expect("save laid-by");
        assert_eq!(std::fs::read(&saved.path).expect("read saved"), payload);

        assert!(
            delete_unreadable_draft(&layout, SERVER, DOMAIN, &found[0].id).expect("delete laid-by")
        );
        assert!(inventory_in(&layout, SERVER, DOMAIN)
            .expect("after delete")
            .is_empty());
    }

    #[test]
    fn lesser_view_fails_closed_for_public_entry_unreadable_drafts() {
        struct OpenTexts;
        impl keeper_private::Texts for OpenTexts {
            fn here(&self, _at: keeper_private::At<'_>, _c: &str, _m: u64) -> Option<Vec<u8>> {
                Some(b"public note\n".to_vec())
            }
            fn fetch(
                &self,
                _at: keeper_private::At<'_>,
                _c: &str,
                _s: u64,
                _m: u64,
            ) -> Option<Vec<u8>> {
                Some(b"public note\n".to_vec())
            }
        }

        let (dir, layout, _server, _replica, files, entry_id) = setup_files();
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        let draft_name = format!(
            "{}-{}.json",
            sha256_hex(entry_id.as_bytes()),
            ulid::Ulid::new()
        );
        let draft_path = drafts_dir.join(&draft_name);
        let payload = format!(
            "{{\"entry_id\":\"{entry_id}\",\"domain\":\"{DOMAIN}\",\"text\":\"#private words"
        );
        std::fs::write(&draft_path, payload.as_bytes()).expect("write truncated draft");

        let export_dir = dir.path().join("out");
        std::fs::create_dir_all(&export_dir).expect("mkdir out");

        let door = keeper_private::Door::new(None, Arc::new(OpenTexts));
        let limited = files.view_behind(&door);

        assert!(limited
            .unreadable_drafts()
            .expect("lesser inventory")
            .is_empty());
        assert!(limited
            .unreadable_drafts_for_entry(&entry_id)
            .expect("lesser entry inventory")
            .is_empty());
        assert!(limited
            .save_unreadable_draft(&draft_name, &export_dir, None)
            .is_err());
        assert!(!limited
            .delete_unreadable_draft(&draft_name)
            .expect("lesser delete"));

        // Full handle still sees the intact damaged draft on disk.
        assert!(draft_path.is_file());
        assert_eq!(files.unreadable_drafts().expect("full inventory").len(), 1);
    }

    #[test]
    fn delete_on_nonexistent_domain_creates_no_directories_or_locks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nonexistent_state = dir.path().join("never-joined").join("ana.files");
        let layout = Layout::under(&nonexistent_state);

        let deleted = delete_unreadable_draft(&layout, SERVER, "neverjoined", "missing.json")
            .expect("nonexistent domain returns Ok(false)");
        assert!(!deleted);
        assert!(
            !nonexistent_state.exists(),
            "deleting on a nonexistent domain must not create state directories"
        );
        assert!(
            !dir.path().join("never-joined").exists(),
            "deleting on a nonexistent domain must not create parent directories or lock files"
        );
    }

    #[test]
    fn relative_and_data_dir_destinations_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("keeper-data");
        let state_dir = data_dir
            .join("hq")
            .join("servers")
            .join("s1")
            .join(DOMAIN)
            .join("ana.files");
        let layout = Layout::under(&state_dir);
        let _ = LocalStore::open(&layout.local_db, SERVER, DOMAIN).expect("store");
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");
        std::fs::write(drafts_dir.join("cut.json"), b"{\"text\":\"words").expect("write cut");

        let sibling_domain = data_dir.join("hq").join("servers").join("s1").join("other");
        let unsaved = data_dir.join("unsaved-files");
        std::fs::create_dir_all(&sibling_domain).expect("mkdir sibling");
        std::fs::create_dir_all(&unsaved).expect("mkdir unsaved");

        // Relative destination must be refused.
        assert!(save_unreadable_draft(
            &layout,
            SERVER,
            DOMAIN,
            "cut.json",
            Path::new("relative-export"),
            None,
            Some(&data_dir),
        )
        .is_err());

        // Destinations anywhere inside keeper's data_dir must be refused.
        for forbidden in [&data_dir, &sibling_domain, &unsaved] {
            assert!(
                save_unreadable_draft(
                    &layout,
                    SERVER,
                    DOMAIN,
                    "cut.json",
                    forbidden,
                    None,
                    Some(&data_dir),
                )
                .is_err(),
                "must refuse destination inside keeper data_dir: {}",
                forbidden.display()
            );
        }

        // An absolute destination outside keeper's data_dir succeeds.
        let outside = dir.path().join("exports");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let saved = save_unreadable_draft(
            &layout,
            SERVER,
            DOMAIN,
            "cut.json",
            &outside,
            None,
            Some(&data_dir),
        )
        .expect("export outside data_dir");
        assert_eq!(
            std::fs::read(&saved.path).expect("read saved"),
            b"{\"text\":\"words"
        );
    }

    #[test]
    fn oversized_file_is_classified_too_large_refused_by_delete_and_streamed_by_save() {
        let (dir, layout, _server, _replica, files, entry_id) = setup_files();
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir drafts");

        // Even a syntactically valid `LiveDraft` exceeding MAX_UNREADABLE_DRAFT_BYTES (32 MiB)
        // must be classified `TooLarge` (never `Damaged`), refused by delete, and streamed verbatim
        // by save.
        let big_text = "x".repeat(usize::try_from(MAX_UNREADABLE_DRAFT_BYTES).expect("usize") + 1);
        let big_bytes = valid_draft_json(&entry_id, &big_text);
        let expected_len = u64::try_from(big_bytes.len()).expect("len");
        assert!(expected_len > MAX_UNREADABLE_DRAFT_BYTES);
        let expected_hash = sha256_hex(&big_bytes);

        let big_name = format!(
            "{}-{}.json",
            sha256_hex(entry_id.as_bytes()),
            ulid::Ulid::new()
        );
        let big_path = drafts_dir.join(&big_name);
        std::fs::write(&big_path, &big_bytes).expect("write oversized valid draft");
        drop(big_bytes);
        drop(big_text);

        // Unit-check `inspect_open_file` directly for both stat-size overflow and read-growth
        // overflow with a tiny verification limit.
        let probe_path = dir.path().join("probe.json");
        std::fs::write(
            &probe_path,
            valid_draft_json(&entry_id, "small valid draft"),
        )
        .expect("write probe");
        let mut probe_file = std::fs::File::open(&probe_path).expect("open probe");
        assert!(matches!(
            inspect_open_file(&mut probe_file, 100, 16),
            FileCheck::TooLarge { byte_len: 100, .. }
        ));
        let mut probe_file = std::fs::File::open(&probe_path).expect("open probe again");
        assert!(matches!(
            inspect_open_file(&mut probe_file, 8, 16),
            FileCheck::TooLarge { .. }
        ));

        // Inventory surfaces the oversized file with the too-large sentence and resolved path.
        let listed = files.unreadable_drafts().expect("inventory");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, big_name);
        assert_eq!(listed[0].drive.as_deref(), Some("notes"));
        assert_eq!(listed[0].path.as_deref(), Some("diary.md"));
        assert_eq!(listed[0].byte_len, expected_len);
        assert_eq!(listed[0].sentence, UNREADABLE_TOO_LARGE_SENTENCE);

        let for_entry = files
            .unreadable_drafts_for_entry(&entry_id)
            .expect("for entry");
        assert_eq!(for_entry.len(), 1);
        assert_eq!(for_entry[0].sentence, UNREADABLE_TOO_LARGE_SENTENCE);

        // Delete MUST fail closed and leave the oversized file intact on disk.
        let delete_err = files
            .delete_unreadable_draft(&big_name)
            .expect_err("oversized file must never be unlinked unverified");
        assert!(
            delete_err.to_string().contains("too large"),
            "unexpected delete refusal: {delete_err}"
        );
        assert_eq!(
            std::fs::metadata(&big_path).expect("still intact").len(),
            expected_len
        );

        // Save MUST succeed by streaming verbatim while leaving the original untouched.
        let export_dir = dir.path().join("export-big");
        std::fs::create_dir_all(&export_dir).expect("mkdir export-big");
        let saved = files
            .save_unreadable_draft(&big_name, &export_dir, None)
            .expect("streaming save of oversized file succeeds");
        assert_eq!(saved.byte_len, expected_len);
        assert!(saved.file_name.starts_with("diary.md-unreadable-draft-"));
        let mut saved_file = std::fs::File::open(&saved.path).expect("open saved");
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut copied: u64 = 0;
        loop {
            let n = saved_file.read(&mut buf).expect("read saved");
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            copied = copied.saturating_add(u64::try_from(n).expect("u64"));
        }
        assert_eq!(copied, expected_len);
        assert_eq!(format!("{:x}", hasher.finalize()), expected_hash);
        assert!(
            big_path.is_file(),
            "saving oversized file must leave original untouched"
        );
    }

    #[test]
    fn blocked_live_drafts_attaches_scan_warning_to_drive_card_and_sync_view() {
        assert_eq!(
            append_warning(None, UNREADABLE_SCAN_WARNING).as_deref(),
            Some(UNREADABLE_SCAN_WARNING)
        );
        assert_eq!(
            append_warning(Some("Earlier warning.".to_owned()), UNREADABLE_SCAN_WARNING).as_deref(),
            Some("Earlier warning. keeper could not check its unsent live drafts here.")
        );
        assert_eq!(
            append_warning(
                Some(UNREADABLE_SCAN_WARNING.to_owned()),
                UNREADABLE_SCAN_WARNING
            )
            .as_deref(),
            Some(UNREADABLE_SCAN_WARNING)
        );

        let (_dir, layout, _server, _replica, files, _entry_id) = setup_files();
        let drafts_path = layout.live_drafts_dir();
        if drafts_path.exists() {
            std::fs::remove_dir_all(&drafts_path).expect("remove dir");
        }
        std::fs::write(&drafts_path, b"in the way").expect("block live-drafts");

        let card = files
            .drive_card("notes")
            .expect("drive_card still succeeds when live-drafts is blocked");
        assert!(
            card.warning
                .as_deref()
                .is_some_and(|w| w.contains(UNREADABLE_SCAN_WARNING)),
            "drive_card must attach scan warning: {:?}",
            card.warning
        );

        let view = files
            .sync_view("Alpha", None, LinkFacts::not_held(), &|_| None)
            .expect("sync_view still succeeds when live-drafts is blocked");
        assert_eq!(view.drives.len(), 1);
        assert!(
            view.drives[0]
                .card
                .warning
                .as_deref()
                .is_some_and(|w| w.contains(UNREADABLE_SCAN_WARNING)),
            "sync_view drive card must attach scan warning: {:?}",
            view.drives[0].card.warning
        );

        // When a domain has no drives and live-drafts cannot be scanned, `domain.error` carries
        // the scan warning so Sync never reports an empty/up-to-date state.
        let empty_dir = tempfile::tempdir().expect("tempdir");
        let empty_layout = Layout::under(&empty_dir.path().join("state"));
        let empty_server = FilesServer::new(DOMAIN);
        let empty_replica =
            FilesReplica::new(Arc::clone(&empty_server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(DOMAIN, "ana", "ana.1") {
            empty_replica.subscribe(unit).expect("subscribe");
        }
        empty_replica.pull();
        let empty_files = Files::new(SERVER, empty_replica.source(DOMAIN), None, &empty_layout)
            .expect("open empty files");
        empty_files.subscribe_drives().expect("drives");
        empty_replica.pull();
        let empty_drafts = empty_layout.live_drafts_dir();
        if empty_drafts.exists() {
            std::fs::remove_dir_all(&empty_drafts).expect("remove dir");
        }
        std::fs::write(&empty_drafts, b"in the way").expect("block empty domain live-drafts");
        let empty_view = empty_files
            .sync_view("Alpha", None, LinkFacts::not_held(), &|_| None)
            .expect("empty sync_view succeeds");
        assert!(empty_view.drives.is_empty());
        assert_eq!(empty_view.error.as_deref(), Some(UNREADABLE_SCAN_WARNING));
    }

    #[cfg(unix)]
    #[test]
    fn individual_inaccessible_draft_preserves_other_drafts_and_warns_on_sync_view() {
        use std::os::unix::fs::PermissionsExt as _;

        struct RestoreMode {
            path: PathBuf,
            mode: u32,
        }
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(
                    &self.path,
                    std::fs::Permissions::from_mode(self.mode),
                );
            }
        }

        struct OpenTexts;
        impl keeper_private::Texts for OpenTexts {
            fn here(&self, _at: keeper_private::At<'_>, _c: &str, _m: u64) -> Option<Vec<u8>> {
                Some(b"public note\n".to_vec())
            }
            fn fetch(
                &self,
                _at: keeper_private::At<'_>,
                _c: &str,
                _s: u64,
                _m: u64,
            ) -> Option<Vec<u8>> {
                Some(b"public note\n".to_vec())
            }
        }

        if rustix::process::geteuid().as_raw() == 0 {
            return;
        }

        let (_dir, layout, _server, _replica, files, entry_id) = setup_files();
        let drafts_dir = layout.live_drafts_dir();
        std::fs::create_dir_all(&drafts_dir).expect("mkdir live-drafts");

        // 1. A readable truncated draft beside an inaccessible (chmod 000) draft.
        let damaged_name = format!(
            "{}-{}.json",
            sha256_hex(entry_id.as_bytes()),
            ulid::Ulid::new()
        );
        let damaged_path = drafts_dir.join(&damaged_name);
        let full = valid_draft_json(&entry_id, "unsent words beside locked draft");
        std::fs::write(&damaged_path, &full[..full.len() / 2]).expect("write truncated draft");

        let locked_name = format!("locked-{}.json", ulid::Ulid::new());
        let locked_path = drafts_dir.join(&locked_name);
        std::fs::write(&locked_path, b"{\"text\":\"cannot read").expect("write locked draft");
        std::fs::set_permissions(&locked_path, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 locked draft");
        let _restore_locked = RestoreMode {
            path: locked_path,
            mode: 0o600,
        };

        // Both the readable damaged draft AND `incomplete == true` are preserved.
        let scan = files
            .unreadable_drafts_scan()
            .expect("scan preserves readable drafts");
        assert!(
            scan.incomplete,
            "EACCES on an individual draft must mark the scan incomplete"
        );
        assert_eq!(scan.items.len(), 1);
        assert_eq!(scan.items[0].id, damaged_name);
        assert_eq!(scan.items[0].drive.as_deref(), Some("notes"));
        assert_eq!(scan.items[0].path.as_deref(), Some("diary.md"));

        let card = files.drive_card("notes").expect("drive_card");
        assert_eq!(card.unreadable_drafts.len(), 1);
        assert_eq!(card.unreadable_drafts[0].id, damaged_name);
        assert!(
            card.warning
                .as_deref()
                .is_some_and(|w| w.contains(UNREADABLE_SCAN_WARNING)),
            "drive_card must attach scan warning on individual draft EACCES: {:?}",
            card.warning
        );

        let view = files
            .sync_view("Alpha", None, LinkFacts::not_held(), &|_| None)
            .expect("sync_view");
        assert_eq!(view.drives.len(), 1);
        assert_eq!(view.drives[0].card.unreadable_drafts.len(), 1);
        assert_eq!(view.drives[0].card.unreadable_drafts[0].id, damaged_name);
        assert!(
            view.drives[0]
                .card
                .warning
                .as_deref()
                .is_some_and(|w| w.contains(UNREADABLE_SCAN_WARNING)),
            "sync_view drive card must attach scan warning: {:?}",
            view.drives[0].card.warning
        );

        // Restricted (`lesser`) handles still fail closed and never leak the inaccessible file.
        let door = keeper_private::Door::new(None, Arc::new(OpenTexts));
        let limited = files.view_behind(&door);
        let limited_scan = limited.unreadable_drafts_scan().expect("lesser scan");
        assert!(limited_scan.items.is_empty());
        assert!(!limited_scan.incomplete);
        let limited_card = limited.drive_card("notes").expect("lesser drive_card");
        assert!(limited_card.unreadable_drafts.is_empty());
        assert!(
            limited_card
                .warning
                .as_deref()
                .is_none_or(|w| !w.contains(UNREADABLE_SCAN_WARNING)),
            "lesser drive_card must not leak inaccessible draft warning: {:?}",
            limited_card.warning
        );

        // 2. When ONLY the chmod 000 draft remains, unreadable_drafts is empty while card.warning
        //    still carries UNREADABLE_SCAN_WARNING so Sync never reports "Up to date".
        std::fs::remove_file(&damaged_path).expect("remove readable damaged draft");
        let only_locked = files
            .unreadable_drafts_scan()
            .expect("scan with only locked draft");
        assert!(only_locked.items.is_empty());
        assert!(only_locked.incomplete);

        let only_locked_view = files
            .sync_view("Alpha", None, LinkFacts::not_held(), &|_| None)
            .expect("sync_view with only locked draft");
        assert_eq!(only_locked_view.drives.len(), 1);
        assert!(only_locked_view.drives[0].card.unreadable_drafts.is_empty());
        assert!(
            only_locked_view.drives[0]
                .card
                .warning
                .as_deref()
                .is_some_and(|w| w.contains(UNREADABLE_SCAN_WARNING)),
            "only-locked draft must still warn on sync_view: {:?}",
            only_locked_view.drives[0].card.warning
        );

        // 3. Domain with NO drives and ONLY a chmod 000 `.copy` file surfaces
        //    UNREADABLE_SCAN_WARNING in `domain.error`.
        let empty_dir = tempfile::tempdir().expect("tempdir");
        let empty_layout = Layout::under(&empty_dir.path().join("state"));
        let empty_server = FilesServer::new(DOMAIN);
        let empty_replica =
            FilesReplica::new(Arc::clone(&empty_server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(DOMAIN, "ana", "ana.1") {
            empty_replica.subscribe(unit).expect("subscribe");
        }
        empty_replica.pull();
        let empty_files = Files::new(SERVER, empty_replica.source(DOMAIN), None, &empty_layout)
            .expect("open empty files");
        empty_files.subscribe_drives().expect("drives");
        empty_replica.pull();
        let empty_drafts = empty_layout.live_drafts_dir();
        std::fs::create_dir_all(&empty_drafts).expect("mkdir empty drafts");
        let locked_copy = empty_drafts.join(format!("{}.copy", ulid::Ulid::new()));
        std::fs::write(&locked_copy, b"locked copy bytes").expect("write locked copy");
        std::fs::set_permissions(&locked_copy, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 locked copy");
        let _restore_empty_copy = RestoreMode {
            path: locked_copy,
            mode: 0o600,
        };

        let empty_view = empty_files
            .sync_view("Alpha", None, LinkFacts::not_held(), &|_| None)
            .expect("empty sync_view succeeds");
        assert!(empty_view.drives.is_empty());
        assert!(empty_view.unreadable_drafts.is_empty());
        assert_eq!(empty_view.error.as_deref(), Some(UNREADABLE_SCAN_WARNING));

        // 4. An unreadable `laid-by/<hash>/live-drafts/` folder returns `Err` when no active
        //    drafts exist, and preserves readable active drafts with `incomplete == true` when
        //    active drafts are present.
        let laid_dir = tempfile::tempdir().expect("tempdir");
        let laid_layout = Layout::under(&laid_dir.path().join("state"));
        let laid = LaidBy::of(&laid_layout, SERVER, DOMAIN);
        let laid_drafts = laid.live_drafts_dir();
        std::fs::create_dir_all(&laid_drafts).expect("mkdir laid drafts");
        std::fs::set_permissions(&laid_drafts, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000 laid drafts");
        let _restore_laid = RestoreMode {
            path: laid_drafts,
            mode: 0o700,
        };
        assert!(matches!(
            inventory_scan_in(&laid_layout, SERVER, DOMAIN),
            Err(FilesError::Storage(_))
        ));

        let active_drafts = laid_layout.live_drafts_dir();
        std::fs::create_dir_all(&active_drafts).expect("mkdir active drafts");
        std::fs::write(active_drafts.join("active-cut.json"), b"{\"text\":\"kept")
            .expect("write active damaged draft");
        let mixed = inventory_scan_in(&laid_layout, SERVER, DOMAIN)
            .expect("active damaged draft preserved when laid-by fails");
        assert!(mixed.incomplete);
        assert_eq!(mixed.items.len(), 1);
        assert_eq!(mixed.items[0].id, "active-cut.json");
    }
}
