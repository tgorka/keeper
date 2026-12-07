//! The device-local cache of file bodies, keyed by content id
//! (`<cache>/sha256/<hex>`), never inside the replica's SQLite file
//! (DF/AD-13). A key names bytes, never a place, so a rename or move of a
//! folder changes no cached file's key (G-11). A cached body is used only
//! after its digest is checked against its key; a download in progress sits
//! beside it as `<hex>.part` until the transfer verifies and renames it.

use std::cell::RefCell;
use std::fs::{File, TryLockError};
use std::io::{BufReader, Read};
use std::marker::PhantomData;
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
    /// capped miss (see [`Cache::make_room`]); while a capped fetch runs
    /// (it holds the cache-wide lock) nothing is removed and nothing waits.
    pub fn open(dir: &Path) -> Result<Self, FilesError> {
        let dir = keeper_paths::lexical_join(dir, "sha256")
            .map_err(|refusal| FilesError::Storage(format!("{refusal:?}")))?;
        std::fs::create_dir_all(&dir).map_err(|error| FilesError::storage("cache", &error))?;
        let cache = Self { dir };
        if cache.dir.join(ASIDE).is_dir() {
            let recovered = cache
                .try_locked()
                .and_then(|lock| lock.map_or(Ok(()), |_lock| cache.recover()));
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
    /// answers for (held open, unknown, or pinned) and never `content_id`'s
    /// own partial download. The whole set that would go is weighed first
    /// and asked about again before anything is moved: when what is still
    /// free to go no longer makes room, nothing goes. `Err` with the bytes
    /// held when they and `needed` still pass the ceiling.
    ///
    /// Capped fetches on one cache run one at a time: the admitted fetch
    /// holds the cache-wide lock (`.evicting/.lock`, a file lock every
    /// process and thread opening this cache takes) from this weighing
    /// through its download until [`Cache::settle`] ends it, so what is
    /// weighed is only what is on disk. What goes is only set aside, into
    /// the fetch's own directory (`.evicting/<fetch>/`), until
    /// [`Cache::settle`] says whether the fetch succeeded; a directory left
    /// there by a fetch whose process died is removed by the next holder of
    /// the lock. While a fetch runs, the disk holds at most the ceiling plus
    /// its one transfer.
    ///
    /// A fetch that waited for the lock asks the cache again once it holds
    /// it (M-714-3): a body of `content_id` (`needed` bytes) another fetch
    /// cached meanwhile is [`Room::Warm`], answered as it is, never weighed,
    /// set aside or downloaded again.
    pub(crate) fn make_room(
        &self,
        content_id: &str,
        needed: u64,
        ceiling: u64,
        in_use: &dyn Fn(&Path) -> bool,
    ) -> Result<Result<Room, u64>, FilesError> {
        let hex = hex_of(content_id)
            .ok_or_else(|| FilesError::Row(format!("not a content id: {content_id}")))?
            .to_owned();
        let lock = self.locked()?;
        self.recover()?;
        if let Some(body) = self.valid(content_id, needed)? {
            drop(lock);
            return Ok(Ok(Room::Warm(body)));
        }
        let (held, mut bodies) = self.tally(Some(&hex))?;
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
        let mut aside = self.register(lock, hex, ceiling)?;
        for (path, _) in going {
            let Some(name) = path.file_name() else {
                continue;
            };
            let to = aside.dir.join(name);
            match std::fs::rename(&path, &to) {
                Ok(()) => aside.moved.push((path, to)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    let _ = self.settle(aside, false);
                    return Err(FilesError::storage("cache", &error));
                }
            }
        }
        Ok(Ok(Room::Admitted(aside)))
    }

    /// End the fetch [`Cache::make_room`] admitted, then let the next
    /// capped fetch in: `fetched`, the bodies it set aside go for good.
    /// Else its partial download goes first, then each body comes back
    /// under its key, the most recently used first, while the cache stays
    /// within its ceiling; one that no longer fits goes. A body set aside
    /// that is not there to come back is an error, never a silent restore.
    pub(crate) fn settle(&self, aside: Aside, fetched: bool) -> Result<(), FilesError> {
        let Aside {
            lock,
            dir,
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
            match std::fs::remove_file(self.dir.join(format!("{hex}.part"))) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    failed.get_or_insert(FilesError::storage("cache", &error));
                }
            }
            let (mut counted, _) = self.tally(None)?;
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
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            failed.get_or_insert(FilesError::storage("cache", &error));
        }
        drop(lock);
        failed.map_or(Ok(()), Err)
    }

    /// Where set-aside bodies and the fetches' directories live.
    fn aside_root(&self) -> PathBuf {
        self.dir.join(ASIDE)
    }

    /// The cache-wide lock's file, opened afresh (a file lock belongs to
    /// one open file, so every caller opens its own).
    fn lock_file(&self) -> Result<File, FilesError> {
        let root = self.aside_root();
        std::fs::create_dir_all(&root).map_err(|error| FilesError::storage("cache", &error))?;
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(LOCK))
            .map_err(|error| FilesError::storage("cache", &error))
    }

    /// The cache-wide lock, held until the returned guard is dropped. A
    /// thread that already holds it (a `get`'s progress callback asking for
    /// another capped fetch on this cache) is refused at once with
    /// [`FilesError::Reentrant`]: waiting would wait for itself.
    fn locked(&self) -> Result<Held, FilesError> {
        let key = std::fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        if HELD.with_borrow(|held| held.contains(&key)) {
            return Err(FilesError::Reentrant(self.dir.display().to_string()));
        }
        let file = self.lock_file()?;
        file.lock()
            .map_err(|error| FilesError::storage("cache", &error))?;
        HELD.with_borrow_mut(|held| held.push(key.clone()));
        Ok(Held {
            _file: file,
            key,
            _thread: PhantomData,
        })
    }

    /// The cache-wide lock when no capped fetch holds it now.
    fn try_locked(&self) -> Result<Option<File>, FilesError> {
        let file = self.lock_file()?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(FilesError::storage("cache", &error)),
        }
    }

    /// A directory of its own for the fetch of `hex` admitted under `lock`.
    fn register(&self, lock: Held, hex: String, ceiling: u64) -> Result<Aside, FilesError> {
        let dir = self.aside_root().join(ulid::Ulid::new().to_string());
        std::fs::create_dir(&dir).map_err(|error| FilesError::storage("cache", &error))?;
        Ok(Aside {
            lock,
            dir,
            hex,
            ceiling,
            moved: Vec::new(),
        })
    }

    /// Remove every fetch directory: under the cache-wide lock no fetch
    /// runs, so one left there is a fetch that ended without settling (its
    /// process died), and what it set aside was chosen to go.
    fn recover(&self) -> Result<(), FilesError> {
        let storage = |error: std::io::Error| FilesError::storage("cache", &error);
        let listing = match std::fs::read_dir(self.aside_root()) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(storage(error)),
        };
        for item in listing {
            let item = item.map_err(storage)?;
            if item.file_type().map_err(storage)?.is_dir() {
                std::fs::remove_dir_all(item.path()).map_err(storage)?;
            }
        }
        Ok(())
    }

    /// The bytes the cache holds for the ceiling — every file under its
    /// keys, partial downloads included — and the bodies that may go to
    /// make room. `own`: the hex whose partial download is the caller's
    /// own, inside its `needed` and never let go.
    fn tally(&self, own: Option<&str>) -> Result<(u64, Vec<Body>), FilesError> {
        let storage = |error: std::io::Error| FilesError::storage("cache", &error);
        let own_part = own.map(|hex| format!("{hex}.part"));
        let mut held = 0_u64;
        let mut bodies = Vec::new();
        for item in std::fs::read_dir(&self.dir).map_err(storage)? {
            let item = item.map_err(storage)?;
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if own_part.as_deref() == Some(item.file_name().to_string_lossy().as_ref()) {
                continue;
            }
            held = held.saturating_add(meta.len());
            let used = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            bodies.push((used, item.path(), meta.len()));
        }
        Ok((held, bodies))
    }
}

/// A body that may go: when it was last used, where, how long.
type Body = (std::time::SystemTime, PathBuf, u64);

/// Where [`Cache::make_room`] keeps the cache-wide lock and each fetch's
/// set-aside bodies, inside the cache's directory (one file system, so a
/// move is a rename): no key names it.
const ASIDE: &str = ".evicting";

/// The cache-wide lock's file, in [`ASIDE`].
const LOCK: &str = ".lock";

thread_local! {
    /// The caches (by canonical directory) whose cache-wide lock this
    /// thread holds, so a nested capped fetch on one of them is refused
    /// instead of waiting for its own thread.
    static HELD: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// The cache-wide lock, held by this thread: the open file holding it and
/// the cache's entry in [`HELD`], both let go when this is dropped. Never
/// sent to another thread, whose [`HELD`] it is not in.
#[derive(Debug)]
struct Held {
    _file: File,
    key: PathBuf,
    _thread: PhantomData<*const ()>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let key = &self.key;
        HELD.with_borrow_mut(|held| held.retain(|other| other != key));
    }
}

/// One fetch [`Cache::make_room`] admitted: the cache-wide lock (held
/// while this lives, so no other capped fetch runs), its directory and the
/// bodies it set aside, each with the key it came from; [`Cache::settle`]
/// ends it.
#[derive(Debug)]
#[must_use]
pub(crate) struct Aside {
    lock: Held,
    dir: PathBuf,
    hex: String,
    ceiling: u64,
    moved: Vec<(PathBuf, PathBuf)>,
}

/// What [`Cache::make_room`] answered a capped fetch that may go on.
#[derive(Debug)]
#[must_use]
pub(crate) enum Room {
    /// Admitted: it downloads under this, and [`Cache::settle`] ends it.
    Admitted(Aside),
    /// The body is cached already (another fetch cached it while this one
    /// waited): nothing to download, nothing was let go.
    Warm(PathBuf),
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
        match cache
            .make_room(id, needed, ceiling, &nothing_in_use)
            .expect("make room")
            .expect("room")
        {
            Room::Admitted(aside) => aside,
            Room::Warm(body) => panic!("{} was cached already", body.display()),
        }
    }

    /// Mark `path` as last used at `secs` past the epoch.
    fn used_at(path: &Path, secs: u64) {
        File::options()
            .append(true)
            .open(path)
            .expect("open")
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .expect("mtime");
    }

    /// `make_room` then `settle` (refused when `refuse`) on another handle
    /// of `dir`'s cache, as another process runs them, on its own thread;
    /// its answer (the bytes held, when no room) comes back on the returned
    /// channel only once it has run.
    fn other_fetch(
        dir: &Path,
        id: String,
        needed: u64,
        in_use: PathBuf,
        refuse: bool,
    ) -> std::sync::mpsc::Receiver<Result<(), u64>> {
        let other = Cache::open(dir).expect("another handle opens while a fetch runs");
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let admitted = other
                .make_room(&id, needed, 200, &|path: &Path| path == in_use)
                .expect("make room");
            let answered = match admitted {
                Ok(Room::Admitted(aside)) => {
                    other.settle(aside, !refuse).expect("settle");
                    Ok(())
                }
                Ok(Room::Warm(_)) => Ok(()),
                Err(held) => Err(held),
            };
            let _ = done.send(answered);
        });
        answer
    }

    /// It has not run yet: it waits for the running fetch.
    fn waits(answer: &std::sync::mpsc::Receiver<Result<(), u64>>) {
        assert_eq!(
            answer.recv_timeout(std::time::Duration::from_millis(400)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "a second capped fetch ran while the first was downloading"
        );
    }

    fn answered(answer: &std::sync::mpsc::Receiver<Result<(), u64>>) -> Result<(), u64> {
        answer
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the second fetch ran once the first settled")
    }

    /// 119.6 re-review 4 I1: a second capped fetch waits until the first
    /// has downloaded and settled, so a download that starts over (HTTP 200
    /// to a resume truncates its partial) between two of its looks cannot
    /// admit both. The cache never holds more than the ceiling plus the one
    /// running transfer, and ends within the ceiling.
    #[test]
    fn s1196_i1_a_second_capped_fetch_waits_for_the_first() {
        let dir = tempfile::tempdir().expect("dir");
        let a = Cache::open(dir.path()).expect("cache a");
        let a_body = vec![1_u8; 150];
        let a_id = id_of(&a_body);
        let a_key = a.path(&a_id).expect("key");
        let aside_a = admitted(&a, &a_id, 150, 200);
        let a_part = a.dir.join(format!("{}.part", aside_a.hex));
        std::fs::write(&a_part, [1_u8; 125]).expect("partial");

        let b = other_fetch(dir.path(), id_of(b"b"), 60, a_key.clone(), false);
        waits(&b);
        // A's resume is answered with the whole body: its partial starts
        // over, then the body lands under its key.
        std::fs::write(&a_part, []).expect("restart");
        waits(&b);
        assert!(on_disk(&a.dir) <= 200 + 150);
        std::fs::write(&a_part, &a_body).expect("whole body");
        std::fs::rename(&a_part, &a_key).expect("publish");
        assert!(on_disk(&a.dir) <= 200);
        a.settle(aside_a, true).expect("a fetched");

        // A's body is open: 150 + 60 do not fit and nothing goes.
        assert_eq!(answered(&b), Err(150));
        assert_eq!(std::fs::read(&a_key).expect("a"), a_body);
        assert!(on_disk(&a.dir) <= 200, "{}", on_disk(&a.dir));
    }

    /// 119.6 re-review 4 I2: a fetch whose body has landed but which has
    /// not settled yet is counted once — by its body, after it settles —
    /// so a refused fetch after it puts back the old body that still fits.
    #[test]
    fn s1196_i2_a_refusal_restores_what_fits() {
        let dir = tempfile::tempdir().expect("dir");
        let a = Cache::open(dir.path()).expect("cache a");
        let old = vec![2_u8; 40];
        let old_id = cached(&a, &old);
        let old_key = a.path(&old_id).expect("key");
        used_at(&old_key, 1_000);
        let a_body = vec![3_u8; 150];
        let a_id = id_of(&a_body);
        let aside_a = admitted(&a, &a_id, 150, 200);
        assert!(aside_a.moved.is_empty(), "190 fit: nothing set aside");
        std::fs::write(a.path(&a_id).expect("key"), &a_body).expect("published");

        // B (50 more) waits while A is published but not settled, then
        // sets the old body aside and is refused.
        let b = other_fetch(dir.path(), id_of(b"b"), 50, PathBuf::new(), true);
        waits(&b);
        a.settle(aside_a, true).expect("a fetched");
        assert_eq!(answered(&b), Ok(()));

        assert_eq!(std::fs::read(&old_key).expect("old body restored"), old);
        assert_eq!(on_disk(&a.dir), 190);
    }

    /// 119.6 re-review 3 H1: what a fetch whose process died set aside is
    /// removed when the cache is opened; opening while a fetch runs removes
    /// nothing of it and does not wait for it.
    #[test]
    fn s1196_h1_opening_the_cache_recovers_only_dead_fetches() {
        let dir = tempfile::tempdir().expect("dir");
        let cache = Cache::open(dir.path()).expect("cache");
        let kept = cached(&cache, &[2_u8; 100]);
        let dead = cache.aside_root().join("01DEADFETCH");
        std::fs::create_dir_all(&dead).expect("dead");
        std::fs::write(dead.join("leftover"), [3_u8; 40]).expect("leftover");
        let _again = Cache::open(dir.path()).expect("reopen");
        assert!(!dead.exists(), "a dead fetch's leftovers stayed");

        let running = admitted(&cache, &id_of(b"running"), 150, 200);
        let moved = running.moved.first().expect("set aside").1.clone();
        let _during = Cache::open(dir.path()).expect("reopen while running");
        assert!(moved.exists(), "a running fetch was collected");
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
    /// the running fetch's disk is the ceiling plus its one transfer.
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
    /// fetch ends (a fetch with no ceiling filled the room meanwhile) goes
    /// rather than pushing the cache past its ceiling.
    #[test]
    fn s1196_h2_a_rollback_that_no_longer_fits_goes() {
        let dir = tempfile::tempdir().expect("dir");
        let cache = Cache::open(dir.path()).expect("cache");
        let old_id = cached(&cache, &[7_u8; 180]);
        let aside_a = admitted(&cache, &id_of(b"a"), 150, 200);
        cached(&cache, &[8_u8; 50]);

        cache.settle(aside_a, false).expect("settle");
        assert!(!cache.path(&old_id).expect("key").exists());
        assert!(on_disk(&cache.dir) <= 200, "{}", on_disk(&cache.dir));
    }
}
