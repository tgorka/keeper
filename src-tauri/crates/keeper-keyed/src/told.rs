//! What a program tells, once, at its start.

use std::ffi::c_int;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLockWriteGuard};
use std::time::Duration;

use keeper_paths::sqlite::address;
use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::device::{Device, Root};
use crate::engine::{self, Versions};
use crate::judge::{self, Held, Open, State, HELD};
use crate::key::Key;
use crate::look::Standing;
use crate::refusal::{refusal, Why};
use crate::{hook, shim};

/// Why this crate could not do what it was told. No text here names a path or
/// a key.
#[derive(Debug, thiserror::Error)]
pub enum Failed {
    #[error("this program has said already how its data stands")]
    Twice,
    #[error(
        "this program is built with SQLite {} and SQLCipher {}, not {} and {}",
        .0.sqlite, .0.cipher.as_deref().unwrap_or("none"), engine::SQLITE, engine::CIPHER
    )]
    Engine(Versions),
    #[error("SQLite answered with code {0}")]
    Sqlite(c_int),
    #[error("the data directory cannot be read ({0})")]
    Directory(std::io::ErrorKind),
    /// No core database opens with it. Nothing was changed.
    #[error("this key does not open keeper's data on this device")]
    KeyRefused,
    #[error("{why}: {store}")]
    Core { why: Why, store: &'static str },
    /// Other core databases open with this key, and this one does not.
    #[error("a database is damaged or closed with another key: {0}")]
    CoreRefused(&'static str),
    /// Without one there is nothing to prove a key on.
    #[error("no database is named that has to be there")]
    NoCore,
    #[error("a database could not be read (SQLite's code {code}): {store}")]
    CoreUnread { store: &'static str, code: c_int },
    #[error("the data is open already")]
    OpenAlready,
    /// It was locked while the key was being proven. The lock holds.
    #[error("keeper's data was locked meanwhile")]
    LockedMeanwhile,
}

impl Failed {
    /// Only the code: SQLite's own text may hold a path.
    pub(crate) fn engine(error: rusqlite::Error) -> Self {
        Self::Sqlite(code(&error))
    }
}

fn code(error: &rusqlite::Error) -> c_int {
    error
        .sqlite_error()
        .map_or(rusqlite::ffi::SQLITE_ERROR, |error| error.extended_code)
}

/// The first line of a program's `main`, before a second thread exists: checks
/// the engine linked in, ends SQLCipher's log, and refuses every database file
/// until the program has told how its data stands.
///
/// After "never" the shim is still known to SQLite by its name, though nobody
/// passes through it unasked. It goes on judging by what was told, and so lets
/// everything through.
pub fn begin() -> Result<Untold, Failed> {
    static BEGUN: AtomicBool = AtomicBool::new(false);
    if BEGUN.swap(true, Ordering::AcqRel) {
        return Err(Failed::Twice);
    }
    engine::check()?;
    shim::install()?;
    hook::install()?;
    Ok(Untold(()))
}

/// A program that has not told yet. It tells once; a try that failed has told
/// nothing, and may be made again.
#[must_use = "no database file opens until the program tells how its data stands"]
#[derive(Debug)]
pub struct Untold(());

/// Lock-free mirror of [`Held::told`], updated under the write lock whenever
/// keyed state transitions so synchronous freshness checks never block on
/// [`HELD`].
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn held() -> RwLockWriteGuard<'static, Held> {
    HELD.write().unwrap_or_else(PoisonError::into_inner)
}

fn tell(held: &mut Held, state: State) {
    held.told += 1;
    GENERATION.store(held.told, Ordering::SeqCst);
    held.state = state;
}

/// Tells for the first time, and only then.
fn tell_first(state: State) -> Result<(), Failed> {
    let mut held = held();
    if !matches!(held.state, State::Untold) {
        return Err(Failed::Twice);
    }
    tell(&mut held, state);
    Ok(())
}

fn root(device: &Device) -> Result<Root, Failed> {
    Root::of(device).map_err(|error| Failed::Directory(error.kind()))
}

impl Untold {
    /// Protection was never switched on here. SQLite's own file layer is the
    /// default again and no hook is left.
    pub fn never_protected(&self) -> Result<(), Failed> {
        // In this order an opening that comes meanwhile is let through by
        // whatever still stands.
        tell_first(State::Never)?;
        hook::remove();
        shim::step_aside()
    }

    /// The data is closed, and the caller may get the key later.
    pub fn locked(&self, device: &Device) -> Result<Keyed, Failed> {
        let root = root(device)?;
        tell_first(State::Locked(vec![root.clone()]))?;
        Ok(Keyed { root })
    }

    /// For a program without a vault: locked for good where anything of
    /// protection stands in one of `devices`, or where that cannot be told;
    /// never protected on a clear no alone. A directory that is not there holds
    /// nothing.
    ///
    /// What it looks at is `Device`'s to say: always for the vault's files, by
    /// their names, and at the first bytes of the core databases that are named.
    /// keeper-cli names none, since it opens nothing of the app's. Where envelope
    /// and latch are both gone it takes closed databases for plain ones: SQLite
    /// then says "not a database", which is true, and nothing is made anew but what
    /// is made of other data, as a search index.
    pub fn without_a_key(&self, devices: &[Device]) -> Result<Standing, Failed> {
        let mut answer = Standing::Nothing;
        let mut roots = Vec::new();
        for device in devices {
            let standing = Standing::of(device);
            if standing != Standing::Nothing {
                if answer != Standing::Something {
                    answer = standing;
                }
                roots.push(root(device)?);
            }
        }
        match answer {
            Standing::Nothing => self.never_protected()?,
            Standing::Something | Standing::Unknown => tell_first(State::Locked(roots))?,
        }
        Ok(answer)
    }
}

/// Whether this program has told that its data is protected, locked or open. A
/// store that would make a damaged file anew asks: here a refusal may mean
/// another key, and nothing is made anew unless a person says so.
pub fn is_protected() -> bool {
    let held = HELD.read().unwrap_or_else(PoisonError::into_inner);
    !matches!(held.state, State::Untold | State::Never)
}

/// Whether `dir` (or an ancestor) is currently locked by this program.
pub fn is_dir_shut(dir: &Path) -> bool {
    let held = HELD.read().unwrap_or_else(PoisonError::into_inner);
    match &held.state {
        State::Locked(roots) => roots.iter().any(|root| root.covers(dir)),
        State::Closing(open) => open.root.covers(dir),
        State::Untold | State::Never | State::Open(_) => false,
    }
}

/// Monotonic transition counter bumped whenever this process's keyed state
/// changes (unlock, lock begin, lock finish, or initial decision).
#[must_use]
pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

/// Whether the core databases have to be there already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Core {
    /// One that is missing is damage, and none is made.
    MustBeThere,
    /// The first start of an installation that begins protected.
    FirstStart,
}

/// A program whose data is protected: locked, or open.
#[derive(Debug)]
pub struct Keyed {
    root: Root,
}

/// How often a core database is looked at before the key is refused, and the
/// time between: a page may be on its way to the disk.
const LOOKS: u32 = 3;
const BETWEEN_LOOKS: Duration = Duration::from_millis(10);

impl Keyed {
    /// Opens the data with `key`, which came from a vault that opened, once it
    /// is proven on every core database: SQLite takes any key, and fails later
    /// with the error of a damaged file. Until then, and after a failure, the
    /// data stays locked, and no file is changed.
    pub fn unlock(&self, key: Key, core: Core) -> Result<(), Failed> {
        let told = held().told;
        let open = Arc::new(Open {
            root: self.root.clone(),
            key,
            may_begin: core == Core::FirstStart,
        });
        self.prove(&open)?;
        let mut held = held();
        match held.state {
            State::Locked(_) if held.told == told => {}
            State::Open(_) => return Err(Failed::OpenAlready),
            _ => return Err(Failed::LockedMeanwhile),
        }
        // Nobody else has it: it was proven on this thread alone.
        let open = Arc::into_inner(open).ok_or(Failed::LockedMeanwhile)?;
        tell(&mut held, State::Open(open));
        Ok(())
    }

    fn prove(&self, open: &Arc<Open>) -> Result<(), Failed> {
        if self.root.core().next().is_none() {
            return Err(Failed::NoCore);
        }
        let mut fits = false;
        let mut refused = None;
        for (store, path) in self.root.core() {
            let there = path
                .try_exists()
                .map_err(|error| Failed::Directory(error.kind()))?;
            if !there {
                if open.may_begin {
                    continue;
                }
                let why = Why::CoreMissing;
                return Err(Failed::Core { why, store });
            }
            let looked = judge::proving(open, || looked_at(&path));
            let error = match looked {
                Ok(true) => {
                    fits = true;
                    continue;
                }
                Ok(false) => {
                    let why = Why::PlainFile;
                    return Err(Failed::Core { why, store });
                }
                Err(error) => error,
            };
            if let Some(why) = refusal(&error) {
                return Err(Failed::Core { why, store });
            }
            if error.sqlite_error_code() != Some(ErrorCode::NotADatabase) {
                let code = code(&error);
                return Err(Failed::CoreUnread { store, code });
            }
            refused.get_or_insert(store);
        }
        match refused {
            None => Ok(()),
            Some(store) if fits => Err(Failed::CoreRefused(store)),
            Some(_) => Err(Failed::KeyRefused),
        }
    }

    /// Wipes the key. From here on no connection opens, and an unlock under way
    /// fails. A connection that was being opened is open or refused when this
    /// returns. What is open stays open and has SQLCipher's own copy of the key:
    /// to close it is the caller's.
    pub fn lock(&self) {
        {
            #[cfg(test)]
            judge::test_hooks::on_lock_begin();
            let mut held = held();
            #[cfg(test)]
            judge::test_hooks::on_lock_acquired();
            let root = || vec![self.root.clone()];
            let before = std::mem::replace(&mut held.state, State::Locked(root()));
            held.told += 1;
            GENERATION.store(held.told, Ordering::SeqCst);
            match before {
                State::Open(open) => held.state = State::Closing(open),
                // Somebody else is at it: its end is waited for below.
                State::Closing(open) => held.state = State::Closing(open),
                _ => return,
            }
        }
        // Wait until every live opening that already created a file completes
        // `hook::on_open` (or closes), so no empty file is left behind.
        judge::wait_for_live();
        let mut held = held();
        if matches!(held.state, State::Closing(_)) {
            // The one key goes here, and is wiped.
            tell(&mut held, State::Locked(vec![self.root.clone()]));
            judge::forget_files();
        }
    }
}

/// Reads the first page of the database at `path` without a trace: read-only
/// and as a file nobody changes, so SQLite takes no lock, sees no log and makes
/// no file.
fn looked_at(path: &Path) -> rusqlite::Result<bool> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let look = || {
        let db = Connection::open_with_flags(address(path, "immutable"), flags)?;
        db.query_row("PRAGMA schema_version", [], |_| Ok(()))?;
        // A link that leads out of the data directory opens without the key,
        // and proves nothing.
        db.query_row("PRAGMA cipher_status", [], |row| row.get::<_, String>(0))
            .map(|status| status == "1")
    };
    for _ in 1..LOOKS {
        match look() {
            Err(error) if error.sqlite_error_code() == Some(ErrorCode::NotADatabase) => {
                std::thread::sleep(BETWEEN_LOOKS);
            }
            looked => return looked,
        }
    }
    look()
}

#[cfg(test)]
mod tests {
    use std::sync::{Condvar, Mutex};

    use super::*;
    use crate::judge::{How, NativeOutcome};

    fn key() -> Key {
        Key::raw(format!("x'{}'", "11".repeat(32)).into()).expect("a key")
    }

    /// One-shot gate that automatically releases on drop so a failing assertion
    /// never deadlocks a scoped thread waiting on it.
    struct Gate {
        open: Mutex<bool>,
        cv: Condvar,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                open: Mutex::new(false),
                cv: Condvar::new(),
            })
        }
        fn wait(&self) {
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            while !*open {
                open = self.cv.wait(open).unwrap_or_else(PoisonError::into_inner);
            }
        }
        fn release(&self) {
            let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            *open = true;
            self.cv.notify_all();
        }
    }

    struct ReleaseOnDrop(Arc<Gate>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    /// Deterministic barrier test: a real `Connection::open` suspended after
    /// native `xOpen` and before `hook::on_open` (past the old 500 ms window)
    /// does not expire. `lock()` waits until it completes and keys the file,
    /// while refusing other opens; no 0-byte file is left behind.
    #[test]
    fn a_lock_waits_for_a_file_that_is_being_made() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let keyed = begin().expect("begun").locked(&device).expect("told");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let real = std::fs::canonicalize(dir.path()).expect("there");
        let (new, other) = (real.join("a.db"), real.join("b.db"));

        let (entered_after, at_after) = std::sync::mpsc::channel();
        let release_open = Gate::new();
        let release_clone = Arc::clone(&release_open);
        let (entered_wait, at_wait) = std::sync::mpsc::channel();
        let target = new.clone();
        let _hooks = judge::test_hooks::install(judge::test_hooks::Hooks {
            after_native_open: Some(Arc::new(move |path| {
                if path == target {
                    let _ = entered_after.send(());
                    release_clone.wait();
                }
            })),
            on_lock_wait: Some(Arc::new(move || {
                let _ = entered_wait.send(());
            })),
            ..Default::default()
        });

        std::thread::scope(|scope| {
            let _guard = ReleaseOnDrop(Arc::clone(&release_open));
            let opening = scope.spawn(|| Connection::open(&new));
            at_after
                .recv_timeout(Duration::from_secs(5))
                .expect("open reached post-xOpen pause");
            assert!(new.exists(), "native xOpen created the file");

            let locking = scope.spawn(|| keyed.lock());
            at_wait
                .recv_timeout(Duration::from_secs(5))
                .expect("lock entered live wait");
            // Wait past the old 500 ms timeout to prove the live reservation
            // never expires while the open is genuinely suspended.
            std::thread::sleep(Duration::from_millis(600));
            assert!(!locking.is_finished(), "lock expired a live opening");

            let err = Connection::open(&other).expect_err("other open refused while closing");
            assert_eq!(refusal(&err), Some(Why::Locked));
            assert!(!other.exists(), "refused open made a file");

            release_open.release();
            let db = opening.join().expect("ends").expect("live open succeeded");
            locking.join().expect("ends");

            // The live open received the key and can write; subsequent opens are locked.
            db.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (1);")
                .expect("writes with key");
            assert!(std::fs::metadata(&new).expect("there").len() > 0);
        });
        let err = Connection::open(&new).expect_err("locked after lock()");
        assert_eq!(refusal(&err), Some(Why::Locked));
    }

    /// Deterministic contention test: a real `Connection::open` suspended inside
    /// `open_file` right before native `xOpen` holds `HELD.read()`, so `lock()`
    /// contends on `HELD.write()` rather than returning before OS file creation
    /// and registration finish (observed via policy-independent `HELD.try_write()`
    /// and pre-release `on_open_registered` ordering, no sleep).
    #[test]
    fn a_lock_never_lets_a_paused_open_create_a_file_after_lock_returns() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let keyed = begin().expect("begun").locked(&device).expect("told");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let real = std::fs::canonicalize(dir.path()).expect("there");
        let new = real.join("paused.db");
        let after_lock = real.join("after.db");

        let (at_before_tx, at_before_rx) = std::sync::mpsc::channel();
        let (lock_begin_tx, lock_begin_rx) = std::sync::mpsc::channel();
        let (lock_acquired_tx, lock_acquired_rx) = std::sync::mpsc::channel();
        let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let events_before = Arc::clone(&events);
        let events_after = Arc::clone(&events);
        let events_lock_begin = Arc::clone(&events);
        let events_lock_acq = Arc::clone(&events);
        let release = Gate::new();
        let release_clone = Arc::clone(&release);
        let target = new.clone();
        let target_after = new.clone();
        let _hooks = judge::test_hooks::install(judge::test_hooks::Hooks {
            before_native_open: Some(Arc::new(move |path| {
                if path == target {
                    events_before.lock().expect("log").push("open_paused");
                    let _ = at_before_tx.send(());
                    release_clone.wait();
                    events_before.lock().expect("log").push("open_resuming");
                }
            })),
            on_open_registered: Some(Arc::new(move |path| {
                if path == target_after {
                    events_after.lock().expect("log").push("open_registered");
                }
            })),
            on_lock_begin: Some(Arc::new(move || {
                events_lock_begin.lock().expect("log").push("lock_begin");
                let _ = lock_begin_tx.send(());
            })),
            on_lock_acquired: Some(Arc::new(move || {
                events_lock_acq.lock().expect("log").push("lock_acquired");
                let _ = lock_acquired_tx.send(());
            })),
            ..Default::default()
        });

        std::thread::scope(|scope| {
            let _guard = ReleaseOnDrop(Arc::clone(&release));
            let opening = scope.spawn(|| Connection::open(&new));
            at_before_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("paused before native xOpen");
            assert!(!new.exists(), "not created yet");
            // Policy-independent proof that `opening` holds `HELD.read()` across
            // native `xOpen`: no writer (`keyed.lock()`) can acquire `HELD.write()`
            // while `opening` is paused, regardless of `RwLock` fairness policy.
            assert!(
                matches!(
                    judge::HELD.try_write(),
                    Err(std::sync::TryLockError::WouldBlock)
                ),
                "opening must hold HELD.read() across native xOpen"
            );

            let locking = scope.spawn(|| keyed.lock());
            lock_begin_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("lock reached HELD.write()");
            assert!(
                lock_acquired_rx.try_recv().is_err(),
                "lock acquired HELD.write() while an open was paused before native xOpen"
            );
            assert!(
                !locking.is_finished(),
                "lock returned while an open was paused before native xOpen"
            );

            release.release();
            let db = opening.join().expect("ends").expect("open completed");
            lock_acquired_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("lock acquired HELD.write() after open released read guard");
            locking.join().expect("ends");
            db.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (1);")
                .expect("writes");
        });
        let log = events.lock().expect("log");
        let resuming = log
            .iter()
            .position(|&e| e == "open_resuming")
            .expect("open_resuming");
        let registered = log
            .iter()
            .position(|&e| e == "open_registered")
            .expect("open_registered");
        let acquired = log
            .iter()
            .position(|&e| e == "lock_acquired")
            .expect("lock_acquired");
        assert!(
            acquired > resuming && acquired > registered,
            "lock must acquire HELD.write() only after paused open finishes native xOpen + registration: {log:?}"
        );
        // Once lock() returned, no further open creates a file.
        let err = Connection::open(&after_lock).expect_err("locked");
        assert_eq!(refusal(&err), Some(Why::Locked));
        assert!(!after_lock.exists());
    }

    /// Important B1 regression: writing A (`seq=1`), writing B (`seq=2`),
    /// closing and deleting A, then recreating A (`start_seq=2`) must not
    /// misclassify A's older `seq=1` as a concurrent write and fail with
    /// `EmptyFile`.
    #[test]
    fn recreating_a_deleted_database_after_writing_another_succeeds() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let keyed = begin().expect("begun").locked(&device).expect("told");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let real = std::fs::canonicalize(dir.path()).expect("there");
        let a = real.join("recreated.db");
        let b = real.join("other.db");

        // Write A (write_seq -> 1), then close it.
        {
            let db_a = Connection::open(&a).expect("first A");
            db_a.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (1);")
                .expect("writes A");
        }
        // Write B (write_seq -> 2 > A's seq 1), then close it.
        {
            let db_b = Connection::open(&b).expect("B");
            db_b.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (2);")
                .expect("writes B");
        }
        // Delete A and recreate it at the same path (start_seq == 2 > old seq 1).
        std::fs::remove_file(&a).expect("remove A");
        let recreated = Connection::open(&a)
            .expect("recreated empty database must succeed rather than hitting EmptyFile");
        recreated
            .execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (3);")
            .expect("writes recreated A");
        let val: i64 = recreated
            .query_row("SELECT n FROM t", [], |row| row.get(0))
            .expect("reads recreated A");
        assert_eq!(val, 3);
        drop(recreated);
        keyed.lock();
    }

    /// B1 two-handle provenance test: open empty A, pause second open B at the
    /// post-`xOpen` gate (holding a live ticket), write & close A (invalidating
    /// `made`), and truncate the file to 0 bytes (no `mtime` manipulation). A
    /// third open C must fail with `EmptyFile` and must not republish `made`,
    /// and when B resumes into `hook::on_open`, B must also fail with `EmptyFile`.
    #[test]
    fn a_paused_second_open_cannot_revive_provenance_after_a_write() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let keyed = begin().expect("begun").locked(&device).expect("told");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let real = std::fs::canonicalize(dir.path()).expect("there");
        let path = real.join("shared.db");

        // Handle A creates the empty database and stays open (0 bytes).
        let handle_a = Connection::open(&path).expect("first open");
        assert_eq!(std::fs::metadata(&path).expect("meta").len(), 0);

        let (b_paused_tx, b_paused_rx) = std::sync::mpsc::channel();
        let release_b = Gate::new();
        let release_b_clone = Arc::clone(&release_b);
        let pause_once = AtomicBool::new(true);
        let target = path.clone();
        let _hooks = judge::test_hooks::install(judge::test_hooks::Hooks {
            after_native_open: Some(Arc::new(move |opened| {
                if opened == target && pause_once.swap(false, Ordering::AcqRel) {
                    let _ = b_paused_tx.send(());
                    release_b_clone.wait();
                }
            })),
            ..Default::default()
        });

        std::thread::scope(|scope| {
            let _guard = ReleaseOnDrop(Arc::clone(&release_b));
            let handle_b = scope.spawn(|| Connection::open(&path));
            b_paused_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("B paused after native xOpen with live ticket");

            // Handle A writes (invalidating `files.made`) and closes.
            handle_a
                .execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (1);")
                .expect("A writes");
            drop(handle_a);

            // Truncate to 0 bytes while B still holds its live ticket.
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .expect("truncate");
            assert_eq!(std::fs::metadata(&path).expect("meta").len(), 0);

            // 3rd open C must be refused with EmptyFile (live ticket != provenance).
            let err_c = Connection::open(&path).expect_err("C must refuse truncated file");
            assert_eq!(refusal(&err_c), Some(Why::EmptyFile));

            // Resume B into hook::on_open: B must also fail with EmptyFile.
            release_b.release();
            let err_b = handle_b
                .join()
                .expect("ends")
                .expect_err("B must refuse truncated file");
            assert_eq!(refusal(&err_b), Some(Why::EmptyFile));
        });

        // Lock completes cleanly without hanging on B's refused ticket.
        keyed.lock();
    }

    /// Important #3 first-create race test: while Thread 1 has created the
    /// 0-byte file in native `xOpen` and has not yet published `made`, a
    /// concurrent opener on the same path waits cleanly instead of hitting
    /// `EmptyFile`, while an unrelated path opens without waiting.
    #[test]
    fn concurrent_open_during_first_create_does_not_hit_empty_file() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let keyed = begin().expect("begun").locked(&device).expect("told");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let real = std::fs::canonicalize(dir.path()).expect("there");
        let a = real.join("first.db");
        let b = real.join("other.db");

        let (created_tx, created_rx) = std::sync::mpsc::channel();
        let (waiter_tx, waiter_rx) = std::sync::mpsc::channel();
        let release_creator = Gate::new();
        let release_clone = Arc::clone(&release_creator);
        let target_a = a.clone();
        let target_a_wait = a.clone();
        let _hooks = judge::test_hooks::install(judge::test_hooks::Hooks {
            before_publish_create: Some(Arc::new(move |path| {
                if path == target_a {
                    let _ = created_tx.send(());
                    release_clone.wait();
                }
            })),
            on_creating_wait: Some(Arc::new(move |path| {
                if path == target_a_wait {
                    let _ = waiter_tx.send(());
                }
            })),
            ..Default::default()
        });

        std::thread::scope(|scope| {
            let _guard = ReleaseOnDrop(Arc::clone(&release_creator));
            let t1 = scope.spawn(|| Connection::open(&a));
            created_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("T1 created file before publishing made");
            assert_eq!(std::fs::metadata(&a).expect("meta").len(), 0);

            // An unrelated path opens immediately without waiting for `a`.
            let unrelated = Connection::open(&b).expect("unrelated path opens concurrently");
            unrelated
                .execute_batch("CREATE TABLE u (n); INSERT INTO u VALUES (7);")
                .expect("unrelated writes");

            // Concurrent opener on the same path `a`: must wait on `creating`
            // rather than observing 0 bytes and failing with `EmptyFile`.
            let (t2_done_tx, t2_done_rx) = std::sync::mpsc::channel();
            let a_t2 = a.clone();
            let t2 = scope.spawn(move || {
                let res = Connection::open(&a_t2);
                let _ = t2_done_tx.send(res.is_ok());
                res
            });

            // Wait until either T2 enters `CREATING_DONE` wait (expected) or
            // finishes prematurely (bug: fail immediately instead of hanging).
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if waiter_rx.try_recv().is_ok() {
                    break;
                }
                if let Ok(ok) = t2_done_rx.try_recv() {
                    panic!("concurrent opener did not wait for first-create publication (ok={ok})");
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for concurrent opener"
                );
                std::thread::yield_now();
            }

            release_creator.release();
            let db1 = t1.join().expect("ends").expect("T1 opened");
            let db2 = t2
                .join()
                .expect("ends")
                .expect("T2 opened without EmptyFile");
            db1.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (42);")
                .expect("T1 writes");
            let val: i64 = db2
                .query_row("SELECT n FROM t", [], |row| row.get(0))
                .expect("T2 reads");
            assert_eq!(val, 42);
        });
    }

    /// One opening gets its key while others are judged.
    #[test]
    fn openings_do_not_wait_for_one_another() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let keyed = begin().expect("begun").locked(&device).expect("told");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let real = std::fs::canonicalize(dir.path()).expect("there");
        let (one, other) = (real.join("a.db"), real.join("b.db"));
        std::fs::write(&one, b"closed").expect("there");
        let judged = judge::for_connection(&one, false, |_| {
            let (tell, told) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let how = How {
                    brings_a_key: false,
                    may_make: true,
                    just_made: false,
                    no_lock: false,
                };
                let code = judge::open_file(
                    &other,
                    how,
                    |closed| {
                        assert!(closed);
                        NativeOutcome {
                            code: rusqlite::ffi::SQLITE_OK,
                            ok: false,
                        }
                    },
                    |_, _| {},
                );
                let _ = tell.send(code);
            });
            told.recv_timeout(Duration::from_secs(5)).ok()
        });
        assert_eq!(
            judged,
            Ok(Some(Some(rusqlite::ffi::SQLITE_OK))),
            "the other one waited"
        );
    }

    /// Whatever ends a proof, the thread goes back to what the program told.
    #[test]
    fn a_proof_that_panics_leaves_no_key_behind() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let _keyed = begin().expect("begun").locked(&device).expect("told");
        let open = Arc::new(Open {
            root: Root::of(&device).expect("there"),
            key: key(),
            may_begin: true,
        });
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            judge::proving(&open, || panic!("in the middle of it"));
        }));
        assert!(ended.is_err());
        let file = std::fs::canonicalize(dir.path())
            .expect("there")
            .join("a.db");
        assert_eq!(
            judge::for_connection(&file, false, |_| ()),
            Err(Why::Locked)
        );
        assert!(
            Arc::into_inner(open).is_some(),
            "somebody still has the key"
        );
    }

    #[test]
    fn generation_advances_across_lock_and_unlock_transitions() {
        let dir = tempfile::tempdir().expect("a directory");
        let device = Device::new(dir.path(), &["keeper.db"]);
        let g0 = generation();
        let keyed = begin().expect("begun").locked(&device).expect("told");
        let g1 = generation();
        assert!(g1 > g0, "initial locked decision advances generation");
        keyed.unlock(key(), Core::FirstStart).expect("open");
        let g2 = generation();
        assert!(g2 > g1, "unlock advances generation");
        keyed.lock();
        let g3 = generation();
        assert!(g3 > g2, "lock advances generation");
    }
}
