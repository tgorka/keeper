//! The device-local cache of file bodies, keyed by content id
//! (`<cache>/sha256/<hex>`), never inside the replica's SQLite file
//! (DF/AD-13). A key names bytes, never a place, so a rename or move of a
//! folder changes no cached file's key (G-11). A cached body is used only
//! after its digest is checked against its key; a download in progress sits
//! beside it as `<hex>.part` until the transfer verifies and renames it.

use std::fs::{File, TryLockError};
use std::io::{BufReader, Read, Write};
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
    /// The cache under `dir`, created if absent. What a capped fetch whose
    /// process ended left set aside is removed here, not only at the next
    /// capped miss (see [`Cache::make_room`]).
    pub fn open(dir: &Path) -> Result<Self, FilesError> {
        let dir = keeper_paths::lexical_join(dir, "sha256")
            .map_err(|refusal| FilesError::Storage(format!("{refusal:?}")))?;
        std::fs::create_dir_all(&dir).map_err(|error| FilesError::storage("cache", &error))?;
        let cache = Self { dir };
        if cache.dir.join(ASIDE).is_dir() {
            let recovered = cache.locked().and_then(|_lock| cache.recover().map(drop));
            if let Err(error) = recovered {
                tracing::warn!(%error, "files: a dead fetch's set-aside bodies were not removed");
            }
        }
        Ok(cache)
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
    /// answers for (held open, unknown, or pinned), never `content_id`'s own
    /// partial download and never another live fetch's. The whole set that
    /// would go is weighed first and asked about again before anything is
    /// moved: when what is still free to go no longer makes room, nothing
    /// goes. `Err` with the bytes held when they and `needed` still pass the
    /// ceiling.
    ///
    /// The weighing, the setting aside and [`Cache::settle`] each run under
    /// the cache-wide lock (`.evicting/.lock`, a file lock every process and
    /// thread opening this cache takes), and every fetch it admits is
    /// registered in a directory of its own, `.evicting/<fetch>/`, whose
    /// `.held` file that fetch keeps locked until it settles. A fetch's
    /// reservation (`needed` less its partial download) counts as held for
    /// every other fetch, so fetches running together stay under the
    /// ceiling between them. What goes is only set aside, into the fetch's
    /// own directory, until [`Cache::settle`] says whether the fetch
    /// succeeded; no other fetch touches it. The staging allowance is
    /// explicit: while fetches run, the disk holds at most the ceiling plus
    /// the bodies they set aside (one fetch on a cache within its ceiling:
    /// the ceiling plus its one transfer).
    pub(crate) fn make_room(
        &self,
        content_id: &str,
        needed: u64,
        ceiling: u64,
        in_use: &dyn Fn(&Path) -> bool,
    ) -> Result<Result<Aside, u64>, FilesError> {
        let hex = hex_of(content_id)
            .ok_or_else(|| FilesError::Row(format!("not a content id: {content_id}")))?
            .to_owned();
        let _lock = self.locked()?;
        let live = self.recover()?;
        let (held, mut bodies) = self.tally(Some(&hex), &live)?;
        bodies.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut going = Vec::new();
        if held.saturating_add(needed) > ceiling {
            // What could go, least recently used first, until the body
            // fits; when even all of it would not make room, nothing goes.
            let mut freed = 0_u64;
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
            // Asked again right before anything goes: a body opened or
            // pinned since it was weighed stays, and when the rest no
            // longer makes room the fetch is refused with nothing let go.
            going.retain(|(path, _)| !in_use(path));
            let freed: u64 = going.iter().map(|(_, len)| len).sum();
            if held.saturating_sub(freed).saturating_add(needed) > ceiling {
                return Ok(Err(held));
            }
        }
        let mut aside = self.register(hex, needed, ceiling)?;
        for (path, _) in going {
            let Some(name) = path.file_name() else {
                continue;
            };
            let to = aside.dir.join(name);
            match std::fs::rename(&path, &to) {
                Ok(()) => aside.moved.push((path, to)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    let _ = self.finish(aside, false);
                    return Err(FilesError::storage("cache", &error));
                }
            }
        }
        Ok(Ok(aside))
    }

    /// End the fetch [`Cache::make_room`] admitted: `fetched`, the bodies
    /// it set aside go for good. Else its partial download goes first (no
    /// other live fetch continuing it), then each body comes back under its
    /// key, the most recently used first, while the cache stays within its
    /// ceiling; one that no longer fits goes. A body set aside that is not
    /// there to come back is an error, never a silent restore.
    pub(crate) fn settle(&self, aside: Aside, fetched: bool) -> Result<(), FilesError> {
        let _lock = self.locked()?;
        self.finish(aside, fetched)
    }

    /// [`Cache::settle`] under the cache-wide lock its caller holds.
    fn finish(&self, aside: Aside, fetched: bool) -> Result<(), FilesError> {
        let Aside {
            dir,
            held,
            hex,
            ceiling,
            moved,
        } = aside;
        let mut failed = None;
        if fetched {
            for (_, set_aside) in &moved {
                match std::fs::remove_file(set_aside) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        failed.get_or_insert(FilesError::storage("cache", &error));
                    }
                }
            }
        } else {
            let live: Vec<Live> = self
                .recover()?
                .into_iter()
                .filter(|fetch| fetch.dir != dir)
                .collect();
            if !live.iter().any(|fetch| fetch.hex == hex) {
                match std::fs::remove_file(self.dir.join(format!("{hex}.part"))) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        failed.get_or_insert(FilesError::storage("cache", &error));
                    }
                }
            }
            let (mut counted, _) = self.tally(None, &live)?;
            for (key, set_aside) in moved.into_iter().rev() {
                let len = match std::fs::metadata(&set_aside) {
                    Ok(meta) => meta.len(),
                    Err(error) => {
                        failed.get_or_insert(FilesError::Storage(format!(
                            "the cached body set aside for {} cannot come back: {error}",
                            key.display()
                        )));
                        continue;
                    }
                };
                let done = if key.exists() || counted.saturating_add(len) > ceiling {
                    std::fs::remove_file(&set_aside)
                } else {
                    std::fs::rename(&set_aside, &key).map(|()| counted += len)
                };
                if let Err(error) = done {
                    failed.get_or_insert(FilesError::storage("cache", &error));
                }
            }
        }
        drop(held);
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            failed.get_or_insert(FilesError::storage("cache", &error));
        }
        failed.map_or(Ok(()), Err)
    }

    /// Where set-aside bodies and the fetches' registrations live.
    fn aside_root(&self) -> PathBuf {
        self.dir.join(ASIDE)
    }

    /// The cache-wide lock, held until the returned file is dropped.
    fn locked(&self) -> Result<File, FilesError> {
        let root = self.aside_root();
        std::fs::create_dir_all(&root).map_err(|error| FilesError::storage("cache", &error))?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(LOCK))
            .map_err(|error| FilesError::storage("cache", &error))?;
        file.lock()
            .map_err(|error| FilesError::storage("cache", &error))?;
        Ok(file)
    }

    /// Register a fetch of `hex` (`needed` bytes) in a directory of its
    /// own, its `.held` file locked for as long as the fetch lives. Under
    /// the cache-wide lock.
    fn register(&self, hex: String, needed: u64, ceiling: u64) -> Result<Aside, FilesError> {
        let storage = |error: std::io::Error| FilesError::storage("cache", &error);
        let dir = self.aside_root().join(ulid::Ulid::new().to_string());
        std::fs::create_dir(&dir).map_err(storage)?;
        let registered = File::create_new(dir.join(HELD)).and_then(|mut held| {
            held.lock()?;
            held.write_all(format!("{hex} {needed}").as_bytes())?;
            held.sync_all()?;
            Ok(held)
        });
        match registered {
            Ok(held) => Ok(Aside {
                dir,
                held,
                hex,
                ceiling,
                moved: Vec::new(),
            }),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(storage(error))
            }
        }
    }

    /// The fetches still running (their `.held` is locked), after removing
    /// every registration whose fetch ended without settling (its process
    /// died): what such a fetch set aside was chosen to go, so it goes.
    /// Under the cache-wide lock.
    fn recover(&self) -> Result<Vec<Live>, FilesError> {
        let storage = |error: std::io::Error| FilesError::storage("cache", &error);
        let mut live = Vec::new();
        let listing = match std::fs::read_dir(self.aside_root()) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(live),
            Err(error) => return Err(storage(error)),
        };
        for item in listing {
            let item = item.map_err(storage)?;
            if !item.file_type().map_err(storage)?.is_dir() {
                continue;
            }
            let dir = item.path();
            let running = match File::open(dir.join(HELD)) {
                Ok(held) => match held.try_lock() {
                    Ok(()) => false,
                    Err(TryLockError::WouldBlock) => true,
                    Err(TryLockError::Error(error)) => return Err(storage(error)),
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(storage(error)),
            };
            if !running {
                std::fs::remove_dir_all(&dir).map_err(storage)?;
                continue;
            }
            let record = std::fs::read_to_string(dir.join(HELD)).map_err(storage)?;
            let parsed = record
                .split_once(' ')
                .and_then(|(hex, needed)| Some((hex.to_owned(), needed.parse().ok()?)));
            let Some((hex, needed)) = parsed else {
                return Err(FilesError::Storage(format!(
                    "a running fetch's record is unreadable: {}",
                    dir.display()
                )));
            };
            live.push(Live { dir, hex, needed });
        }
        Ok(live)
    }

    /// The bytes the cache holds for the ceiling — every file under its
    /// keys (partial downloads included) and what each live fetch still
    /// has to receive — and the bodies that may go to make room (none of a
    /// live fetch's partial download). `own`: the hex whose partial
    /// download is the caller's own, inside its `needed`.
    fn tally(&self, own: Option<&str>, live: &[Live]) -> Result<(u64, Vec<Body>), FilesError> {
        let storage = |error: std::io::Error| FilesError::storage("cache", &error);
        let own_part = own.map(|hex| format!("{hex}.part"));
        let live_parts: Vec<String> = live
            .iter()
            .map(|fetch| format!("{}.part", fetch.hex))
            .collect();
        let mut held = 0_u64;
        for fetch in live {
            let part = std::fs::metadata(self.dir.join(format!("{}.part", fetch.hex)))
                .map_or(0, |meta| meta.len());
            held = held.saturating_add(fetch.needed.saturating_sub(part));
        }
        let mut bodies = Vec::new();
        for item in std::fs::read_dir(&self.dir).map_err(storage)? {
            let item = item.map_err(storage)?;
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = item.file_name();
            let name = name.to_string_lossy();
            if own_part.as_deref() == Some(name.as_ref()) {
                // Never let go, and inside `needed`: the download continues
                // from it to the whole body.
                continue;
            }
            held = held.saturating_add(meta.len());
            if live_parts.iter().any(|part| part == name.as_ref()) {
                continue;
            }
            let used = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            bodies.push((used, item.path(), meta.len()));
        }
        Ok((held, bodies))
    }
}

/// A body that may go: when it was last used, where, how long.
type Body = (std::time::SystemTime, PathBuf, u64);

/// Where [`Cache::make_room`] registers fetches and sets bodies aside,
/// inside the cache's directory (one file system, so a move is a rename):
/// no key names it.
const ASIDE: &str = ".evicting";

/// The cache-wide lock's file, in [`ASIDE`].
const LOCK: &str = ".lock";

/// A fetch's registration in its own directory: `<hex> <needed>`, locked
/// while the fetch lives.
const HELD: &str = ".held";

/// A fetch another thread or process is running.
#[derive(Debug)]
struct Live {
    dir: PathBuf,
    hex: String,
    needed: u64,
}

/// One fetch [`Cache::make_room`] admitted: its registration (locked
/// while this lives) and the bodies it set aside, each with the key it came
/// from; [`Cache::settle`] ends it.
#[derive(Debug)]
#[must_use]
pub(crate) struct Aside {
    dir: PathBuf,
    held: File,
    hex: String,
    ceiling: u64,
    moved: Vec<(PathBuf, PathBuf)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id_of(bytes: &[u8]) -> String {
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    /// `bytes` cached under their key; their id.
    fn cached(cache: &Cache, bytes: &[u8]) -> String {
        let id = id_of(bytes);
        std::fs::write(cache.path(&id).expect("key"), bytes).expect("write");
        id
    }

    fn nothing_in_use(_: &Path) -> bool {
        false
    }

    /// Every regular file's bytes below `dir`, set-aside bodies included:
    /// what the cache holds on disk.
    fn on_disk(dir: &Path) -> u64 {
        std::fs::read_dir(dir)
            .expect("dir")
            .flatten()
            .map(|item| {
                let meta = item.metadata().expect("meta");
                if meta.is_dir() {
                    on_disk(&item.path())
                } else {
                    meta.len()
                }
            })
            .sum()
    }

    fn admitted(cache: &Cache, id: &str, needed: u64, ceiling: u64) -> Aside {
        cache
            .make_room(id, needed, ceiling, &nothing_in_use)
            .expect("make room")
            .expect("room")
    }

    /// 119.6 re-review 3 H1: a second fetch on the same cache (another
    /// handle, as another process opens it) neither removes nor counts as
    /// its own what a running fetch set aside, and that fetch's refusal
    /// puts its body back.
    #[test]
    fn s1196_h1_a_second_fetch_leaves_a_running_fetchs_rollback_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let a = Cache::open(dir.path()).expect("cache a");
        let old = vec![1_u8; 100];
        let old_id = cached(&a, &old);
        let aside_a = admitted(&a, &id_of(b"new body of a"), 150, 200);
        assert!(!a.path(&old_id).expect("key").exists(), "nothing set aside");

        let b = Cache::open(dir.path()).expect("cache b");
        // A's reservation (150) counts: 60 more do not fit, and nothing of
        // A's goes to make room for them.
        assert_eq!(
            b.make_room(&id_of(b"b"), 60, 200, &nothing_in_use)
                .expect("make room")
                .err(),
            Some(150)
        );
        let aside_b = admitted(&b, &id_of(b"b"), 50, 200);
        b.settle(aside_b, false).expect("b settles");

        a.settle(aside_a, false).expect("a puts its body back");
        assert_eq!(
            std::fs::read(a.path(&old_id).expect("key")).expect("old"),
            old
        );
    }

    /// 119.6 re-review 3 H1: what a fetch whose process died set aside is
    /// removed when the cache is opened; a running fetch's is not.
    #[test]
    fn s1196_h1_opening_the_cache_recovers_only_dead_fetches() {
        let dir = tempfile::tempdir().expect("dir");
        let cache = Cache::open(dir.path()).expect("cache");
        let kept = cached(&cache, &[2_u8; 100]);
        let running = admitted(&cache, &id_of(b"running"), 150, 200);
        let dead = cache.aside_root().join("01DEADFETCH");
        std::fs::create_dir(&dead).expect("dead");
        std::fs::write(dead.join(HELD), "00 10").expect("held");
        std::fs::write(dead.join("leftover"), [3_u8; 40]).expect("leftover");

        let _again = Cache::open(dir.path()).expect("reopen");
        assert!(!dead.exists(), "a dead fetch's leftovers stayed");
        assert!(running.dir.exists(), "a running fetch was collected");
        cache.settle(running, false).expect("settle");
        assert!(cache.path(&kept).expect("key").exists());
    }

    /// 119.6 re-review 3 H1: a body set aside that is gone when the fetch
    /// is refused is an error, never a silent restore.
    #[test]
    fn s1196_h1_a_missing_rollback_body_is_an_error() {
        let dir = tempfile::tempdir().expect("dir");
        let cache = Cache::open(dir.path()).expect("cache");
        cached(&cache, &[4_u8; 100]);
        let aside = admitted(&cache, &id_of(b"new"), 150, 200);
        let (_, set_aside) = aside.moved.first().expect("set aside").clone();
        std::fs::remove_file(set_aside).expect("lost");
        assert!(cache.settle(aside, false).is_err());
    }

    /// 119.6 re-review 3 H2: a refused fetch's partial download goes
    /// before the bodies come back, so the cache ends within its ceiling;
    /// the running fetch's disk is the ceiling plus what it set aside.
    #[test]
    fn s1196_h2_a_refused_fetch_leaves_the_cache_within_its_ceiling() {
        let dir = tempfile::tempdir().expect("dir");
        let cache = Cache::open(dir.path()).expect("cache");
        let old = vec![5_u8; 100];
        let old_id = cached(&cache, &old);
        let new_id = id_of(b"new");
        let aside = admitted(&cache, &new_id, 150, 200);
        let part = cache.dir.join(format!("{}.part", aside.hex));
        std::fs::write(&part, [6_u8; 125]).expect("partial");
        assert!(on_disk(&cache.dir) <= 200 + 125);

        cache.settle(aside, false).expect("settle");
        assert!(!part.exists(), "the partial download stayed");
        assert_eq!(
            std::fs::read(cache.path(&old_id).expect("key")).expect("old"),
            old
        );
        assert!(on_disk(&cache.dir) <= 200, "{}", on_disk(&cache.dir));
    }

    /// 119.6 re-review 3 H2: a body that no longer fits when a refused
    /// fetch ends (another fetch filled the room meanwhile) goes rather
    /// than pushing the cache past its ceiling.
    #[test]
    fn s1196_h2_a_rollback_that_no_longer_fits_goes() {
        let dir = tempfile::tempdir().expect("dir");
        let cache = Cache::open(dir.path()).expect("cache");
        let old_id = cached(&cache, &[7_u8; 180]);
        let aside_a = admitted(&cache, &id_of(b"a"), 150, 200);
        let other = Cache::open(dir.path()).expect("other");
        let b_body = [8_u8; 50];
        let aside_b = admitted(&other, &id_of(&b_body), 50, 200);
        cached(&other, &b_body);
        other.settle(aside_b, true).expect("b fetched");

        cache.settle(aside_a, false).expect("settle");
        assert!(!cache.path(&old_id).expect("key").exists());
        assert!(on_disk(&cache.dir) <= 200, "{}", on_disk(&cache.dir));
    }
}
