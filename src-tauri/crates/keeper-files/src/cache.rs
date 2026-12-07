//! The device-local cache of file bodies, keyed by content id
//! (`<cache>/sha256/<hex>`), never inside the replica's SQLite file
//! (DF/AD-13). A key names bytes, never a place, so a rename or move of a
//! folder changes no cached file's key (G-11). A cached body is used only
//! after its digest is checked against its key; a download in progress sits
//! beside it as `<hex>.part` until the transfer verifies and renames it.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::FilesError;

/// Bytes read per step while hashing or copying: a file is never whole in
/// memory.
const STEP: usize = 1 << 20;

/// The content-addressed cache of one domain on this device.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

/// The SHA-256 hex digest of the file at `path` and its length, read in
/// steps.
pub fn digest_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut reader = BufReader::with_capacity(STEP, File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; STEP];
    let mut length = 0_u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        length += read as u64;
    }
    Ok((hex::encode(hasher.finalize()), length))
}

/// The hex of a content id (`sha256:<hex>`), if it is one.
fn hex_of(content_id: &str) -> Option<&str> {
    keeper_files_api::ids::is_content_id(content_id)
        .then(|| content_id.strip_prefix("sha256:"))
        .flatten()
}

impl Cache {
    /// The cache under `dir`, created if absent.
    pub fn open(dir: &Path) -> Result<Self, FilesError> {
        let dir = keeper_paths::lexical_join(dir, "sha256")
            .map_err(|refusal| FilesError::Storage(format!("{refusal:?}")))?;
        std::fs::create_dir_all(&dir).map_err(|error| FilesError::storage("cache", &error))?;
        Ok(Self { dir })
    }

    /// Where `content_id`'s body is kept. Refused for text that is not a
    /// content id, which could not name a file here.
    pub fn path(&self, content_id: &str) -> Result<PathBuf, FilesError> {
        let hex = hex_of(content_id)
            .ok_or_else(|| FilesError::Row(format!("not a content id: {content_id}")))?;
        keeper_paths::lexical_join(&self.dir, hex)
            .map_err(|refusal| FilesError::Storage(format!("{refusal:?}")))
    }

    /// The cached body of `content_id` (`size` bytes) when its bytes hash
    /// to it; a body whose bytes do not (changed on disk, cut short) is
    /// removed, so the next fetch writes it afresh.
    pub fn valid(&self, content_id: &str, size: u64) -> Result<Option<PathBuf>, FilesError> {
        let path = self.path(content_id)?;
        let Ok(metadata) = std::fs::metadata(&path) else {
            return Ok(None);
        };
        let matches = metadata.is_file()
            && metadata.len() == size
            && digest_file(&path).is_ok_and(|(hex, length)| {
                length == size && hex_of(content_id) == Some(hex.as_str())
            });
        if matches {
            return Ok(Some(path));
        }
        std::fs::remove_file(&path).map_err(|error| FilesError::storage("cache", &error))?;
        Ok(None)
    }

    /// Write the empty file's body (it needs no request).
    pub(crate) fn store_empty(&self) -> Result<PathBuf, FilesError> {
        let path = self.path(keeper_files_api::ids::EMPTY_CONTENT_ID)?;
        File::create(&path).map_err(|error| FilesError::storage("cache", &error))?;
        Ok(path)
    }

    /// Mark `path`'s body as used now: the least recently used body is the
    /// first a full cache lets go.
    pub(crate) fn touch(path: &Path) {
        if let Ok(file) = File::options().append(true).open(path) {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
    }

    /// Make room for `needed` more bytes of `content_id` under `ceiling`
    /// (119.6): the bodies used least recently go first, never one `in_use`
    /// answers for (held open, unknown, or pinned) and never `content_id`'s
    /// own partial download. The whole set that would go is weighed first
    /// and asked about again before anything is moved: when what is still
    /// free to go no longer makes room, nothing goes. What goes is only set
    /// aside, out of the cache's keys, until [`Cache::settle`] says whether
    /// the fetch it made room for succeeded: a refused or failed fetch puts
    /// every body back. `Err` with the bytes held when they and `needed`
    /// still pass the ceiling.
    pub(crate) fn make_room(
        &self,
        content_id: &str,
        needed: u64,
        ceiling: u64,
        in_use: &dyn Fn(&Path) -> bool,
    ) -> Result<Result<Aside, u64>, FilesError> {
        let aside_dir = self.dir.join(ASIDE);
        // Set aside by a fetch that never settled (the process ended): they
        // were chosen to go, so they go now.
        if let Ok(left) = std::fs::read_dir(&aside_dir) {
            for item in left.flatten() {
                let _ = std::fs::remove_file(item.path());
            }
        }
        let own_part = hex_of(content_id).map(|hex| format!("{hex}.part"));
        let mut held = 0_u64;
        let mut bodies = Vec::new();
        let listing =
            std::fs::read_dir(&self.dir).map_err(|error| FilesError::storage("cache", &error))?;
        for item in listing {
            let item = item.map_err(|error| FilesError::storage("cache", &error))?;
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = item.file_name();
            if own_part.as_deref() == Some(name.to_string_lossy().as_ref()) {
                // Never let go, and inside `needed`: the download continues
                // from it to the whole body.
                continue;
            }
            held = held.saturating_add(meta.len());
            let used = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            bodies.push((used, item.path(), meta.len()));
        }
        bodies.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        if held.saturating_add(needed) <= ceiling {
            return Ok(Ok(Aside::default()));
        }
        // What could go, least recently used first, until the body fits; when
        // even all of it would not make room, nothing goes.
        let mut freed = 0_u64;
        let mut going = Vec::new();
        for (_, path, len) in bodies {
            if held.saturating_sub(freed).saturating_add(needed) <= ceiling {
                break;
            }
            if in_use(&path) {
                continue;
            }
            freed = freed.saturating_add(len);
            going.push((path, len));
        }
        if held.saturating_sub(freed).saturating_add(needed) > ceiling {
            return Ok(Err(held));
        }
        // Asked again right before anything goes: a body opened or pinned
        // since it was weighed stays, and when the rest no longer makes room
        // the fetch is refused with nothing let go.
        going.retain(|(path, _)| !in_use(path));
        let freed: u64 = going.iter().map(|(_, len)| len).sum();
        if held.saturating_sub(freed).saturating_add(needed) > ceiling {
            return Ok(Err(held));
        }
        std::fs::create_dir_all(&aside_dir)
            .map_err(|error| FilesError::storage("cache", &error))?;
        let mut aside = Aside::default();
        for (path, _) in going {
            let Some(name) = path.file_name() else {
                continue;
            };
            let to = aside_dir.join(name);
            match std::fs::rename(&path, &to) {
                Ok(()) => aside.moved.push((path, to)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    let _ = self.settle(aside, false);
                    return Err(FilesError::storage("cache", &error));
                }
            }
        }
        Ok(Ok(aside))
    }

    /// End what [`Cache::make_room`] set aside for one fetch: `fetched`, the
    /// bodies go for good; else each goes back under its key.
    pub(crate) fn settle(&self, aside: Aside, fetched: bool) -> Result<(), FilesError> {
        let mut failed = None;
        for (key, set_aside) in aside.moved {
            let done = if fetched {
                std::fs::remove_file(&set_aside)
            } else {
                std::fs::rename(&set_aside, &key)
            };
            match done {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    failed.get_or_insert(FilesError::storage("cache", &error));
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

/// Where [`Cache::make_room`] sets bodies aside, inside the cache's
/// directory (one file system, so a move is a rename): no key names it.
const ASIDE: &str = ".evicting";

/// The bodies [`Cache::make_room`] set aside for one fetch, each with the
/// key it came from; [`Cache::settle`] ends them.
#[derive(Debug, Default)]
#[must_use]
pub(crate) struct Aside {
    moved: Vec<(std::path::PathBuf, std::path::PathBuf)>,
}
