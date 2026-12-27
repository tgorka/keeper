//! Peak disk-space calculator for migration preflight (Story 3.1: `E03-REQ-03`,
//! `E03-REQ-09`, AD-23, Q4 = A).
//!
//! Counts:
//! - Convertible databases (`Close::Database` with `!can_rebuild()`, excluding
//!   `*.search` and `private.db`), including `-wal`/`-shm`/`-journal` sidecars;
//! - Sealed small state files (`Close::Sealed`, `!can_rebuild()`) plus 89 B
//!   `KSEA` framing overhead each;
//! - Bound drive folders (excluding derived `.keeper/search.db` and
//!   `<zone>/.keeper/agents.db`), recordings outside drives, repositories,
//!   staged attachments, and non-rebuildable WebView directories (excluding the
//!   5 `Recovery::Rebuildable` WebView entries per Q4 = A);
//! - Cache bodies in `hq/servers/*/*/*.files/cache/sha256/` **only** when named
//!   by an active `files-queue.json` entry;
//! - Plus `+10% + 1 GiB` headroom, plus the largest single database's staging
//!   scratch size and the 1 MiB journal headroom (`AD-23`).

use std::collections::{BTreeSet, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use keeper_daemon_api::manifest::{
    find_sqlite_sidecar_owner, find_store, is_managed_tree_root, pattern_covers, Close, Kind,
    Recovery, Store, STORES,
};
use serde::Deserialize;

use crate::journal::{Direction, RESERVE_BYTES};

/// 1 GiB reserve mandated by AD-23.
pub const ONE_GIB: u64 = 1024 * 1024 * 1024;
/// Fixed headroom for transient SQLite `-wal`/`-shm` sidecars created when
/// opening a single writable verification scratch clone (`verify.rs`).
pub const VERIFY_SIDECAR_HEADROOM_BYTES: u64 = 1024 * 1024;
/// Per-file `KSEA` framing overhead (`vault-format.md §25`: 73 B header + 16 B tag).
pub const SEALED_OVERHEAD_BYTES: u64 = 89;

/// Filesystem probe seam so tests can exercise exact boundary conditions
/// (`free == needed - 1` vs `free == needed`) without requiring root loopback mounts.
pub trait SpaceProbe {
    fn available_space(&self, path: &Path) -> io::Result<u64>;
    fn device_id(&self, path: &Path) -> io::Result<Option<u64>>;
}

/// Real filesystem probe using `fs4::available_space` (safe `statvfs`, zero `unsafe`).
#[derive(Debug, Default, Clone, Copy)]
pub struct FsSpaceProbe;

impl SpaceProbe for FsSpaceProbe {
    fn available_space(&self, path: &Path) -> io::Result<u64> {
        let probe_path = nearest_existing_ancestor(path)?;
        fs4::available_space(probe_path)
    }

    fn device_id(&self, path: &Path) -> io::Result<Option<u64>> {
        let probe_path = nearest_existing_ancestor(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Ok(Some(std::fs::metadata(probe_path)?.dev()))
        }
        #[cfg(not(unix))]
        {
            let _ = probe_path;
            Ok(None)
        }
    }
}

fn nearest_existing_ancestor(path: &Path) -> io::Result<&Path> {
    for ancestor in path.ancestors() {
        match std::fs::metadata(ancestor) {
            Ok(_) => return Ok(ancestor),
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        "no existing ancestor for free-space probe",
    ))
}

/// External directories outside `data_dir` included in the move (drives and
/// recording folders).
#[derive(Debug, Clone, Default)]
pub struct ExtraRoots {
    pub closed_folder_target: Option<PathBuf>,
    pub drive_folders: Vec<PathBuf>,
    pub recording_dirs: Vec<PathBuf>,
}

/// Per-filesystem requirement vs availability result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolCheck {
    pub root: PathBuf,
    pub base_bytes: u64,
    pub needed_bytes: u64,
    pub free_bytes: u64,
    pub shortfall_bytes: u64,
}

/// Detailed byte breakdown produced by [`calculate_space`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceBreakdown {
    pub database_bytes: u64,
    pub largest_database_bytes: u64,
    /// Peak sequential single-file scratch space on the staging volume used
    /// by `verify.rs` to inspect decrypted `PRAGMA journal_mode` (for encrypted
    /// stores) and FTS5 `integrity-check` (`rank = 1`). Conservatively
    /// accounts for worst-case SQLCipher 4 page-split expansion (`2 ×
    /// largest_database_bytes`) plus [`VERIFY_SIDECAR_HEADROOM_BYTES`] for
    /// transient `-wal`/`-shm` sidecars (0 when no databases exist).
    pub verify_scratch_bytes: u64,
    pub sealed_bytes: u64,
    pub named_cache_bytes: u64,
    pub skipped_unnamed_cache_bytes: u64,
    pub skipped_derived_bytes: u64,
    pub webview_bytes: u64,
    pub drive_bytes: u64,
    pub recording_bytes: u64,
    pub other_folder_bytes: u64,
    pub total_base_bytes: u64,
    pub total_needed_bytes: u64,
    pub pools: Vec<PoolCheck>,
}

#[derive(Debug, thiserror::Error)]
pub enum SpaceError {
    #[error("cannot inspect {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("cannot parse files queue at {path}: {reason}")]
    CorruptQueue { path: PathBuf, reason: String },
    #[error("unexpected symbolic link at {path}")]
    UnexpectedSymlink { path: PathBuf },
    #[error("size calculation overflow while accounting {path}")]
    Overflow { path: PathBuf },
}

/// Computes `base + ceil(base * 0.10) + 1 GiB` using saturating integer math.
#[must_use]
pub const fn with_ad23_headroom(base: u64) -> u64 {
    base.saturating_add(base.div_ceil(10))
        .saturating_add(ONE_GIB)
}

/// Checked variant of [`with_ad23_headroom`] used by [`calculate_space`] so
/// total byte aggregates fail closed with [`SpaceError::Overflow`] instead of
/// silently saturating.
#[must_use]
pub const fn checked_ad23_headroom(base: u64) -> Option<u64> {
    let Some(with_pct) = base.checked_add(base.div_ceil(10)) else {
        return None;
    };
    with_pct.checked_add(ONE_GIB)
}

fn checked_add_bytes(acc: &mut u64, delta: u64, path: &Path) -> Result<(), SpaceError> {
    *acc = acc.checked_add(delta).ok_or_else(|| SpaceError::Overflow {
        path: path.to_path_buf(),
    })?;
    Ok(())
}

/// Minimal schema matching `keeper-files/src/queue.rs` `Pending` entries to
/// identify cache bodies still referenced by queued uploads.
#[derive(Debug, Deserialize)]
struct QueueEntry {
    content_id: String,
    #[serde(default)]
    body: Option<QueueBody>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum QueueBody {
    Source(PathBuf),
    Placement {
        #[serde(rename = "plan")]
        _plan: serde_json::Value,
    },
}

fn parse_queue_bytes(
    queue_path: &Path,
    bytes: &[u8],
    digests: &mut HashSet<String>,
    explicit_paths: &mut HashSet<PathBuf>,
) -> Result<(), SpaceError> {
    let entries: Vec<QueueEntry> =
        serde_json::from_slice(bytes).map_err(|err| SpaceError::CorruptQueue {
            path: queue_path.to_path_buf(),
            reason: err.to_string(),
        })?;
    for entry in entries {
        if let Some(hex) = entry.content_id.strip_prefix("sha256:") {
            if !hex.is_empty() {
                digests.insert(hex.to_ascii_lowercase());
            }
        }
        if let Some(QueueBody::Source(src)) = entry.body {
            if let Some(file_name) = src.file_name().and_then(|n| n.to_str()) {
                if file_name.len() == 64 && file_name.bytes().all(|b| b.is_ascii_hexdigit()) {
                    digests.insert(file_name.to_ascii_lowercase());
                }
            }
            explicit_paths.insert(src);
        }
    }
    Ok(())
}

/// Optional callback that decrypts a sealed `files-queue.json.kseal` file into
/// its plaintext JSON bytes during `Back` / `RotateRoot` space calculation.
pub type SealedQueueReader<'a> = &'a dyn Fn(&Path) -> Result<Vec<u8>, SpaceError>;

/// Computes the full space breakdown and checks available space via `probe`.
pub fn calculate_space(
    data_dir: &Path,
    direction: Direction,
    extra: &ExtraRoots,
    probe: &dyn SpaceProbe,
) -> Result<SpaceBreakdown, SpaceError> {
    calculate_space_with_sealed(data_dir, direction, extra, probe, None)
}

/// Computes the full space breakdown with an optional decoder for sealed
/// `files-queue.json.kseal` files (when absent during `Back`/`RotateRoot`,
/// any actor with a `.kseal` queue conservatively counts its full cache dir).
pub fn calculate_space_with_sealed(
    data_dir: &Path,
    direction: Direction,
    extra: &ExtraRoots,
    probe: &dyn SpaceProbe,
    sealed_queue_reader: Option<SealedQueueReader<'_>>,
) -> Result<SpaceBreakdown, SpaceError> {
    let mut named_digests: HashSet<String> = HashSet::new();
    let mut named_paths: HashSet<PathBuf> = HashSet::new();
    let mut conservative_cache_dirs: HashSet<PathBuf> = HashSet::new();
    collect_all_queues(
        data_dir,
        data_dir,
        direction,
        sealed_queue_reader,
        &mut named_digests,
        &mut named_paths,
        &mut conservative_cache_dirs,
    )?;

    let mut breakdown = SpaceBreakdown::default();
    let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();
    let mut db_group_sizes: std::collections::BTreeMap<String, u64> =
        std::collections::BTreeMap::new();

    walk_data_dir(
        data_dir,
        data_dir,
        direction,
        &named_digests,
        &named_paths,
        &conservative_cache_dirs,
        &mut seen_inodes,
        &mut db_group_sizes,
        &mut breakdown,
    )?;

    breakdown.largest_database_bytes = db_group_sizes.values().copied().max().unwrap_or(0);
    breakdown.verify_scratch_bytes = if breakdown.largest_database_bytes == 0 {
        0
    } else {
        let expanded = breakdown
            .largest_database_bytes
            .checked_mul(2)
            .ok_or_else(|| SpaceError::Overflow {
                path: data_dir.to_path_buf(),
            })?;
        expanded
            .checked_add(VERIFY_SIDECAR_HEADROOM_BYTES)
            .ok_or_else(|| SpaceError::Overflow {
                path: data_dir.to_path_buf(),
            })?
    };

    // Count bound drives (excluding derived `.keeper/search.db` and `agents.db`).
    // Fail-closed if an explicitly configured drive root is missing, unreadable,
    // a symlink, or not a directory.
    for drive in &extra.drive_folders {
        ensure_real_directory(drive)?;
        let mut drive_sum = 0_u64;
        let mut skipped = 0_u64;
        walk_drive_tree(drive, drive, &mut seen_inodes, &mut drive_sum, &mut skipped)?;
        checked_add_bytes(&mut breakdown.drive_bytes, drive_sum, drive)?;
        checked_add_bytes(&mut breakdown.skipped_derived_bytes, skipped, drive)?;
    }

    // Count recording directories outside drives (inode dedup avoids double counting
    // when a recording folder lies inside a bound drive). Fail-closed on errors.
    for rec_dir in &extra.recording_dirs {
        ensure_real_directory(rec_dir)?;
        let mut rec_sum = 0_u64;
        walk_plain_tree(rec_dir, &mut seen_inodes, &mut rec_sum)?;
        checked_add_bytes(&mut breakdown.recording_bytes, rec_sum, rec_dir)?;
    }

    let mut data_side_base = 0_u64;
    checked_add_bytes(&mut data_side_base, breakdown.database_bytes, data_dir)?;
    checked_add_bytes(&mut data_side_base, breakdown.sealed_bytes, data_dir)?;

    let mut folder_side_base = 0_u64;
    checked_add_bytes(&mut folder_side_base, breakdown.named_cache_bytes, data_dir)?;
    checked_add_bytes(&mut folder_side_base, breakdown.webview_bytes, data_dir)?;
    checked_add_bytes(&mut folder_side_base, breakdown.drive_bytes, data_dir)?;
    checked_add_bytes(&mut folder_side_base, breakdown.recording_bytes, data_dir)?;
    checked_add_bytes(
        &mut folder_side_base,
        breakdown.other_folder_bytes,
        data_dir,
    )?;

    let mut total_base = 0_u64;
    checked_add_bytes(&mut total_base, data_side_base, data_dir)?;
    checked_add_bytes(&mut total_base, folder_side_base, data_dir)?;
    breakdown.total_base_bytes = total_base;

    let reserve_u64 = u64::try_from(RESERVE_BYTES).map_err(|_| SpaceError::Overflow {
        path: data_dir.to_path_buf(),
    })?;
    let data_dev = probe.device_id(data_dir).map_err(|source| SpaceError::Io {
        path: data_dir.to_path_buf(),
        source,
    })?;
    let folder_target = extra.closed_folder_target.as_deref();
    let folder_dev = match folder_target {
        Some(target) => probe.device_id(target).map_err(|source| SpaceError::Io {
            path: target.to_path_buf(),
            source,
        })?,
        None => data_dev,
    };

    let same_fs = folder_target.is_none() || (data_dev.is_some() && data_dev == folder_dev);
    if same_fs {
        let mut needed = checked_ad23_headroom(breakdown.total_base_bytes).ok_or_else(|| {
            SpaceError::Overflow {
                path: data_dir.to_path_buf(),
            }
        })?;
        checked_add_bytes(&mut needed, breakdown.largest_database_bytes, data_dir)?;
        checked_add_bytes(&mut needed, breakdown.verify_scratch_bytes, data_dir)?;
        checked_add_bytes(&mut needed, reserve_u64, data_dir)?;
        let free = probe
            .available_space(data_dir)
            .map_err(|source| SpaceError::Io {
                path: data_dir.to_path_buf(),
                source,
            })?;
        breakdown.total_needed_bytes = needed;
        breakdown.pools.push(PoolCheck {
            root: data_dir.to_path_buf(),
            base_bytes: breakdown.total_base_bytes,
            needed_bytes: needed,
            free_bytes: free,
            shortfall_bytes: needed.saturating_sub(free),
        });
    } else if let Some(target) = folder_target {
        let mut data_needed =
            checked_ad23_headroom(data_side_base).ok_or_else(|| SpaceError::Overflow {
                path: data_dir.to_path_buf(),
            })?;
        checked_add_bytes(&mut data_needed, breakdown.largest_database_bytes, data_dir)?;
        checked_add_bytes(&mut data_needed, breakdown.verify_scratch_bytes, data_dir)?;
        checked_add_bytes(&mut data_needed, reserve_u64, data_dir)?;
        let data_free = probe
            .available_space(data_dir)
            .map_err(|source| SpaceError::Io {
                path: data_dir.to_path_buf(),
                source,
            })?;
        let folder_needed =
            checked_ad23_headroom(folder_side_base).ok_or_else(|| SpaceError::Overflow {
                path: target.to_path_buf(),
            })?;
        let folder_free = probe
            .available_space(target)
            .map_err(|source| SpaceError::Io {
                path: target.to_path_buf(),
                source,
            })?;
        let mut total_needed = 0_u64;
        checked_add_bytes(&mut total_needed, data_needed, data_dir)?;
        checked_add_bytes(&mut total_needed, folder_needed, target)?;
        breakdown.total_needed_bytes = total_needed;
        breakdown.pools.push(PoolCheck {
            root: data_dir.to_path_buf(),
            base_bytes: data_side_base,
            needed_bytes: data_needed,
            free_bytes: data_free,
            shortfall_bytes: data_needed.saturating_sub(data_free),
        });
        breakdown.pools.push(PoolCheck {
            root: target.to_path_buf(),
            base_bytes: folder_side_base,
            needed_bytes: folder_needed,
            free_bytes: folder_free,
            shortfall_bytes: folder_needed.saturating_sub(folder_free),
        });
    }

    Ok(breakdown)
}

fn ensure_real_directory(path: &Path) -> Result<(), SpaceError> {
    let meta = std::fs::symlink_metadata(path).map_err(|source| SpaceError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.file_type().is_symlink() {
        return Err(SpaceError::UnexpectedSymlink {
            path: path.to_path_buf(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(SpaceError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(ErrorKind::InvalidData, "expected a directory"),
        });
    }
    Ok(())
}

fn add_db_group_bytes(
    db_groups: &mut std::collections::BTreeMap<String, u64>,
    key: &str,
    bytes: u64,
    path: &Path,
) -> Result<(), SpaceError> {
    let entry = db_groups.entry(key.to_owned()).or_insert(0);
    *entry = entry
        .checked_add(bytes)
        .ok_or_else(|| SpaceError::Overflow {
            path: path.to_path_buf(),
        })?;
    Ok(())
}

fn sealed_target_bytes(bytes: u64, direction: Direction, path: &Path) -> Result<u64, SpaceError> {
    match direction {
        Direction::Forward => {
            bytes
                .checked_add(SEALED_OVERHEAD_BYTES)
                .ok_or_else(|| SpaceError::Overflow {
                    path: path.to_path_buf(),
                })
        }
        Direction::RotateRoot => Ok(bytes),
        Direction::Back => Ok(bytes.saturating_sub(SEALED_OVERHEAD_BYTES)),
    }
}

fn collect_all_queues(
    root: &Path,
    dir: &Path,
    direction: Direction,
    sealed_queue_reader: Option<SealedQueueReader<'_>>,
    digests: &mut HashSet<String>,
    explicit_paths: &mut HashSet<PathBuf>,
    conservative_cache_dirs: &mut HashSet<PathBuf>,
) -> Result<(), SpaceError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(SpaceError::Io {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        let rel = relative_slash(root, &path);
        if meta.file_type().is_dir() {
            if rel.ends_with("/cache/sha256")
                || rel.starts_with("WebKitCache")
                || rel.starts_with("CacheStorage")
            {
                continue;
            }
            collect_all_queues(
                root,
                &path,
                direction,
                sealed_queue_reader,
                digests,
                explicit_paths,
                conservative_cache_dirs,
            )?;
        } else if meta.file_type().is_file() {
            if pattern_covers("hq/servers/*/*/*.files/files-queue.json", &rel, false) {
                let bytes = std::fs::read(&path).map_err(|source| SpaceError::Io {
                    path: path.clone(),
                    source,
                })?;
                parse_queue_bytes(&path, &bytes, digests, explicit_paths)?;
            } else if matches!(direction, Direction::Back | Direction::RotateRoot)
                && rel.strip_suffix(".kseal").is_some_and(|base| {
                    pattern_covers("hq/servers/*/*/*.files/files-queue.json", base, false)
                })
            {
                if let Some(reader) = sealed_queue_reader {
                    let bytes = reader(&path)?;
                    parse_queue_bytes(&path, &bytes, digests, explicit_paths)?;
                } else if let Some(parent) = path.parent() {
                    // Without a sealing key during Back/RotateRoot preflight,
                    // conservatively count this actor's entire cache tree so
                    // space is never underestimated.
                    conservative_cache_dirs.insert(parent.join("cache/sha256"));
                }
            }
        }
    }
    Ok(())
}

fn record_file_len(path: &Path, seen: &mut HashSet<(u64, u64)>) -> Result<u64, SpaceError> {
    let meta = std::fs::symlink_metadata(path).map_err(|source| SpaceError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Ok(0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if !seen.insert((meta.dev(), meta.ino())) {
            return Ok(0);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = seen;
    }
    Ok(meta.len())
}

#[allow(clippy::too_many_arguments)]
fn walk_data_dir(
    root: &Path,
    dir: &Path,
    direction: Direction,
    named_digests: &HashSet<String>,
    named_paths: &HashSet<PathBuf>,
    conservative_cache_dirs: &HashSet<PathBuf>,
    seen: &mut HashSet<(u64, u64)>,
    db_groups: &mut std::collections::BTreeMap<String, u64>,
    out: &mut SpaceBreakdown,
) -> Result<(), SpaceError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(SpaceError::Io {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        let rel = relative_slash(root, &path);
        if meta.file_type().is_dir() {
            // Special handling for managed trees (`store.path.ends_with('/')`).
            if let Some(store) = STORES
                .iter()
                .find(|store| is_managed_tree_root(store, &rel))
            {
                account_managed_tree(
                    store,
                    root,
                    &path,
                    direction,
                    named_digests,
                    named_paths,
                    conservative_cache_dirs,
                    seen,
                    db_groups,
                    out,
                )?;
                continue;
            }
            walk_data_dir(
                root,
                &path,
                direction,
                named_digests,
                named_paths,
                conservative_cache_dirs,
                seen,
                db_groups,
                out,
            )?;
            continue;
        }
        if !meta.file_type().is_file() {
            continue;
        }
        account_single_file(root, &path, &rel, direction, seen, db_groups, out)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn account_managed_tree(
    store: &Store,
    root: &Path,
    tree_path: &Path,
    direction: Direction,
    named_digests: &HashSet<String>,
    named_paths: &HashSet<PathBuf>,
    conservative_cache_dirs: &HashSet<PathBuf>,
    seen: &mut HashSet<(u64, u64)>,
    db_groups: &mut std::collections::BTreeMap<String, u64>,
    out: &mut SpaceBreakdown,
) -> Result<(), SpaceError> {
    // 1. Cache tree: count ONLY named queue bodies (AD-23, E03-REQ-09), unless
    //    the actor's `.kseal` queue could not be decoded (conservative count).
    if store.path == "hq/servers/*/*/*.files/cache/sha256/" {
        let count_all = conservative_cache_dirs.contains(tree_path);
        walk_cache_tree(
            tree_path,
            count_all,
            named_digests,
            named_paths,
            seen,
            &mut out.named_cache_bytes,
            &mut out.skipped_unnamed_cache_bytes,
        )?;
        return Ok(());
    }
    // 2. Matrix SDK database directories (`accounts/*/sdk/`, `agents/*/sdk/`).
    if store.close == Close::Database {
        walk_sdk_db_tree(root, tree_path, seen, db_groups, out)?;
        return Ok(());
    }
    // 3. Rebuildable folders (e.g. WebKitCache, CacheStorage, shell/blobs, models,
    //    resourcemonitorthrottler, icondatabase): excluded per AD-23 & Q4 = A.
    if store.can_rebuild() || matches!(store.close, Close::Plain(_)) {
        let mut skipped = 0_u64;
        walk_plain_tree(tree_path, seen, &mut skipped)?;
        checked_add_bytes(&mut out.skipped_derived_bytes, skipped, tree_path)?;
        return Ok(());
    }
    // 4. Sealed directory trees (`*.settings/`, `*.files/plans/`).
    if store.close == Close::Sealed {
        let mut sum = 0_u64;
        walk_sealed_tree(tree_path, direction, seen, &mut sum)?;
        checked_add_bytes(&mut out.sealed_bytes, sum, tree_path)?;
        return Ok(());
    }
    // 5. Non-rebuildable WebView or other Folder trees.
    let mut sum = 0_u64;
    walk_plain_tree(tree_path, seen, &mut sum)?;
    if store.kind == Kind::Webview {
        checked_add_bytes(&mut out.webview_bytes, sum, tree_path)?;
    } else {
        checked_add_bytes(&mut out.other_folder_bytes, sum, tree_path)?;
    }
    Ok(())
}

fn find_store_for_space(rel: &str, direction: Direction) -> Option<&'static Store> {
    if let Some(store) = find_store(rel, false) {
        return Some(store);
    }
    if matches!(direction, Direction::Back | Direction::RotateRoot) {
        if let Some(base) = rel.strip_suffix(".kseal") {
            let store = find_store(base, false)?;
            if store.close == Close::Sealed {
                return Some(store);
            }
        }
    }
    None
}

fn account_single_file(
    _root: &Path,
    path: &Path,
    rel: &str,
    direction: Direction,
    seen: &mut HashSet<(u64, u64)>,
    db_groups: &mut std::collections::BTreeMap<String, u64>,
    out: &mut SpaceBreakdown,
) -> Result<(), SpaceError> {
    let bytes = record_file_len(path, seen)?;
    if let Some(owner) = find_sqlite_sidecar_owner(rel) {
        if owner.close == Close::Database && !owner.can_rebuild() {
            let base = strip_sqlite_sidecar(rel);
            add_db_group_bytes(db_groups, base, bytes, path)?;
            checked_add_bytes(&mut out.database_bytes, bytes, path)?;
        } else {
            checked_add_bytes(&mut out.skipped_derived_bytes, bytes, path)?;
        }
        return Ok(());
    }
    let Some(store) = find_store_for_space(rel, direction) else {
        return Ok(());
    };
    if store.can_rebuild() || matches!(store.close, Close::Plain(_)) {
        if !matches!(store.close, Close::Plain(_)) {
            checked_add_bytes(&mut out.skipped_derived_bytes, bytes, path)?;
        }
        return Ok(());
    }
    match store.close {
        Close::Database => {
            add_db_group_bytes(db_groups, rel, bytes, path)?;
            checked_add_bytes(&mut out.database_bytes, bytes, path)?;
        }
        Close::Sealed => {
            let sealed_sz = sealed_target_bytes(bytes, direction, path)?;
            checked_add_bytes(&mut out.sealed_bytes, sealed_sz, path)?;
        }
        Close::Folder => {
            if store.kind == Kind::Webview {
                checked_add_bytes(&mut out.webview_bytes, bytes, path)?;
            } else {
                checked_add_bytes(&mut out.other_folder_bytes, bytes, path)?;
            }
        }
        Close::Plain(_) => {}
    }
    Ok(())
}

pub(crate) fn strip_sqlite_sidecar(rel: &str) -> &str {
    for suffix in ["-wal", "-shm", "-journal"] {
        if let Some(base) = rel.strip_suffix(suffix) {
            return base;
        }
    }
    rel
}

fn walk_sdk_db_tree(
    root: &Path,
    dir: &Path,
    seen: &mut HashSet<(u64, u64)>,
    db_groups: &mut std::collections::BTreeMap<String, u64>,
    out: &mut SpaceBreakdown,
) -> Result<(), SpaceError> {
    let entries = std::fs::read_dir(dir).map_err(|source| SpaceError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        if meta.file_type().is_dir() {
            walk_sdk_db_tree(root, &path, seen, db_groups, out)?;
        } else if meta.file_type().is_file() {
            let bytes = record_file_len(&path, seen)?;
            let rel = relative_slash(root, &path);
            let base = strip_sqlite_sidecar(&rel);
            add_db_group_bytes(db_groups, base, bytes, &path)?;
            checked_add_bytes(&mut out.database_bytes, bytes, &path)?;
        }
    }
    Ok(())
}

fn walk_cache_tree(
    dir: &Path,
    count_all: bool,
    named_digests: &HashSet<String>,
    named_paths: &HashSet<PathBuf>,
    seen: &mut HashSet<(u64, u64)>,
    named_total: &mut u64,
    unnamed_total: &mut u64,
) -> Result<(), SpaceError> {
    let entries = std::fs::read_dir(dir).map_err(|source| SpaceError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        if meta.file_type().is_dir() {
            // Skip `.evicting/` lock/transient folder inside cache.
            if entry.file_name().to_str() == Some(".evicting") {
                continue;
            }
            walk_cache_tree(
                &path,
                count_all,
                named_digests,
                named_paths,
                seen,
                named_total,
                unnamed_total,
            )?;
        } else if meta.file_type().is_file() {
            let bytes = record_file_len(&path, seen)?;
            let name_match = entry
                .file_name()
                .to_str()
                .is_some_and(|n| named_digests.contains(&n.to_ascii_lowercase()));
            let path_match = named_paths.contains(&path);
            if count_all || name_match || path_match {
                checked_add_bytes(named_total, bytes, &path)?;
            } else {
                checked_add_bytes(unnamed_total, bytes, &path)?;
            }
        }
    }
    Ok(())
}

fn walk_sealed_tree(
    dir: &Path,
    direction: Direction,
    seen: &mut HashSet<(u64, u64)>,
    total: &mut u64,
) -> Result<(), SpaceError> {
    let entries = std::fs::read_dir(dir).map_err(|source| SpaceError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        if meta.file_type().is_dir() {
            walk_sealed_tree(&path, direction, seen, total)?;
        } else if meta.file_type().is_file() {
            let bytes = record_file_len(&path, seen)?;
            let sz = sealed_target_bytes(bytes, direction, &path)?;
            checked_add_bytes(total, sz, &path)?;
        }
    }
    Ok(())
}

fn walk_plain_tree(
    dir: &Path,
    seen: &mut HashSet<(u64, u64)>,
    total: &mut u64,
) -> Result<(), SpaceError> {
    let entries = std::fs::read_dir(dir).map_err(|source| SpaceError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        if meta.file_type().is_dir() {
            walk_plain_tree(&path, seen, total)?;
        } else if meta.file_type().is_file() {
            let bytes = record_file_len(&path, seen)?;
            checked_add_bytes(total, bytes, &path)?;
        }
    }
    Ok(())
}

/// Walks a bound drive folder, excluding derived indexes `.keeper/search.db`
/// and `<zone>/.keeper/agents.db` (plus their SQLite sidecars).
fn walk_drive_tree(
    drive_root: &Path,
    dir: &Path,
    seen: &mut HashSet<(u64, u64)>,
    total: &mut u64,
    skipped_derived: &mut u64,
) -> Result<(), SpaceError> {
    let entries = std::fs::read_dir(dir).map_err(|source| SpaceError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SpaceError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|source| SpaceError::Io {
            path: path.clone(),
            source,
        })?;
        if meta.file_type().is_symlink() {
            return Err(SpaceError::UnexpectedSymlink { path });
        }
        if meta.file_type().is_dir() {
            walk_drive_tree(drive_root, &path, seen, total, skipped_derived)?;
        } else if meta.file_type().is_file() {
            let bytes = record_file_len(&path, seen)?;
            let rel = relative_slash(drive_root, &path);
            let base = strip_sqlite_sidecar(&rel);
            if base == ".keeper/search.db"
                || base.ends_with("/.keeper/search.db")
                || base == ".keeper/agents.db"
                || base.ends_with("/.keeper/agents.db")
            {
                checked_add_bytes(skipped_derived, bytes, &path)?;
            } else {
                checked_add_bytes(total, bytes, &path)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn relative_slash(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

/// Helper returning all non-rebuildable WebView store patterns from `STORES`
/// (and confirming the 5 rebuildable ones excluded by Q4 = A).
#[must_use]
pub fn rebuildable_webview_patterns() -> BTreeSet<&'static str> {
    STORES
        .iter()
        .filter(|s| s.kind == Kind::Webview && s.recovery == Recovery::Rebuildable)
        .map(|s| s.path)
        .collect()
}
