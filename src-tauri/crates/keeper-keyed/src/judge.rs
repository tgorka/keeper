//! The one judgement: may this file be opened, and has it a key?
//!
//! The shim runs native `xOpen` inside [`open_file`] while holding `HELD.read()`
//! so `lock()` cannot flip `Open -> Closing` between the judgement and file
//! creation. Same-path first creations coordinate via `creating` so concurrent
//! openers never observe a half-published 0-byte file, while unrelated paths
//! open in parallel.
//!
//! Ticket liveness (`live`) and empty-file creation provenance (`made`) are
//! strictly separate:
//! - `live` tracks open handles between native `xOpen` and `hook::on_open` (or
//!   `shim::lock` on `ATTACH`, or `shim::close` on early failure) so `lock()`
//!   waits cleanly via [`LIVE_DONE`]. `live` NEVER grants empty-file acceptance.
//! - `made` is the sole source of empty-file provenance, sampled under `FILES`
//!   synchronized with `written()` invalidation (`write_seq`) so an earlier
//!   empty sample or a paused concurrent open can never revive provenance after
//!   the first non-empty write.
//!
//! The key is in one place, [`HELD`], and is used there while the lock on it is
//! held. Whoever locks the data waits for that lock and wipes it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_int;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::ThreadId;
use std::time::SystemTime;

use rusqlite::ffi;

use crate::device::{id, Id, Root};
use crate::key::Key;
use crate::migration::{self, ConnectionMatch, OpenPermit};
use crate::refusal::Why;

/// How the data stands, as the program told it.
pub(crate) enum State {
    Untold,
    /// The hook is gone and the shim is not in the way: nothing asks any more.
    Never,
    Locked(Vec<Root>),
    Open(Open),
    /// Being locked: nothing opens any more but what has made its file already.
    Closing(Open),
}

pub(crate) struct Open {
    pub root: Root,
    pub key: Key,
    /// Whether a core database that is not there may be made.
    pub may_begin: bool,
}

pub(crate) struct Held {
    pub state: State,
    /// Counts what was told, so that an unlock sees a lock that came meanwhile.
    pub told: u64,
}

pub(crate) static HELD: RwLock<Held> = RwLock::new(Held {
    state: State::Untold,
    told: 0,
});

/// A live opening between native `xOpen` and `hook::on_open` (or `xLock` on
/// `ATTACH`, or `xClose` on early failure). Tracks lock liveness only.
struct LiveOpen {
    id: u64,
    thread: ThreadId,
    path: PathBuf,
}

/// New files of this process.
#[derive(Default)]
pub(crate) struct Files {
    /// Live openings that have made/claimed a file and not yet completed
    /// `hook::on_open`. Never used as empty-file provenance.
    live: Vec<LiveOpen>,
    /// Made and still never written: the sole source of empty-file provenance.
    /// Invalidated on the first non-empty write (`written`).
    made: HashMap<PathBuf, Empty>,
    /// Monotonic write counter and per-path / per-inode last-write sequence
    /// numbers bumped by [`written`]. Storing the global sequence number per
    /// target ensures a concurrent write to the *same* path or inode prevents
    /// publishing a stale empty sample into `made`, while writes to unrelated
    /// files or earlier lives of a recycled inode never interfere.
    write_seq: u64,
    written_paths: HashMap<PathBuf, u64>,
    written_ids: HashMap<Id, u64>,
    /// Paths currently inside same-path first creation (`open_native` through
    /// `made` publication). Concurrent openers on the same path wait on
    /// [`CREATING_DONE`]; unrelated paths never wait.
    creating: HashSet<PathBuf>,
}

/// Which empty file it is, by its inode on Unix (and `mtime` as a belt-and-
/// suspenders check where inodes are unavailable). Write provenance is
/// invalidated explicitly by [`written`], not inferred from `mtime`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Empty {
    id: Option<Id>,
    since: Option<SystemTime>,
}

impl Empty {
    fn at(path: &Path) -> Option<Self> {
        let told = std::fs::metadata(path).ok()?;
        (told.len() == 0).then(|| Self {
            id: id(path),
            since: told.modified().ok(),
        })
    }
}

static FILES: Mutex<Option<Files>> = Mutex::new(None);
static LIVE_DONE: Condvar = Condvar::new();
static CREATING_DONE: Condvar = Condvar::new();
static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

fn next_ticket() -> u64 {
    NEXT_TICKET.fetch_add(1, Ordering::Relaxed)
}

/// Always taken after [`HELD`], where both are.
fn files() -> MutexGuard<'static, Option<Files>> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits until every live opening registered before `Closing` has finished
/// `hook::on_open` (or been cancelled by `xLock`/`xClose`).
pub(crate) fn wait_for_live() {
    let mut guard = files();
    while guard.as_ref().is_some_and(|files| !files.live.is_empty()) {
        #[cfg(test)]
        test_hooks::on_lock_wait();
        guard = LIVE_DONE
            .wait(guard)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

pub(crate) fn forget_files() {
    *files() = None;
}

/// Cancels a live reservation that will not meet `hook::on_open` (an `ATTACH`
/// reaching `xLock`, or an open aborted before `on_open` reaching `xClose`).
pub(crate) fn cancel_live(ticket: u64) {
    let mut guard = files();
    if let Some(files) = guard.as_mut() {
        let before = files.live.len();
        files.live.retain(|live| live.id != ticket);
        if files.live.len() != before {
            LIVE_DONE.notify_all();
        }
    }
}

/// Invalidates empty-creation provenance for `path` (and any alias sharing
/// `file_id`) on the first successful non-empty write.
pub(crate) fn written(path: &Path, file_id: Option<Id>) {
    let mut guard = files();
    if let Some(files) = guard.as_mut() {
        files.write_seq += 1;
        let seq = files.write_seq;
        files.written_paths.insert(path.to_owned(), seq);
        files.made.remove(path);
        if let Some(target) = file_id {
            files.written_ids.insert(target, seq);
            files.made.retain(|_, empty| empty.id != Some(target));
        }
    }
}

/// Whether a 0-byte file at `path` has live, never-written creation provenance
/// in `files.made`. Strictly independent of `files.live`.
fn is_made(files: &Files, path: &Path) -> bool {
    let as_made = |empty| files.made.get(path) == Some(&empty);
    Empty::at(path).is_some_and(as_made)
}

/// Lets go of every file that is no longer empty as it was made.
fn tidy(files: &mut Files) {
    files
        .made
        .retain(|path, made| Empty::at(path).as_ref() == Some(made));
}

/// How a file is opened.
#[derive(Clone, Copy)]
pub(crate) struct How {
    /// The address names a key of its own.
    pub brings_a_key: bool,
    pub may_make: bool,
    /// The caller says it made the empty file itself ([`crate::JUST_MADE`]).
    pub just_made: bool,
    /// The URI disables SQLite's file locks (`nolock=1` or `immutable=1`),
    /// which prevents `xLock` from discharging a non-hook `ATTACH` creation.
    pub no_lock: bool,
}

/// Outcome of the native `xOpen` + header check performed inside [`open_file`].
pub(crate) struct NativeOutcome {
    pub code: c_int,
    pub ok: bool,
}

thread_local! {
    /// The key being proven on this thread; nobody else uses it yet.
    static PROVING: RefCell<Option<Arc<Open>>> = const { RefCell::new(None) };
}

fn being_proven() -> Option<Arc<Open>> {
    // A thread that ends has none any more, and proves none.
    PROVING
        .try_with(|proving| proving.try_borrow().ok()?.clone())
        .ok()?
}

/// `work` with `open` in place of what the program told, on this thread alone.
pub(crate) fn proving<T>(open: &Arc<Open>, work: impl FnOnce() -> T) -> T {
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            PROVING.with_borrow_mut(|proving| *proving = None);
        }
    }
    PROVING.with_borrow_mut(|proving| *proving = Some(Arc::clone(open)));
    let _done = Done;
    work()
}

/// Whether SQLite may put what it sorts into a file of its own: those pages
/// pass by the key.
///
/// The `"keeper-keyed"` VFS never allows unencrypted temporary-file spills.
/// In `State::Never`, normal connections use SQLite's restored native VFS
/// (`shim::step_aside`) and never enter `shim::open`, whereas any connection
/// explicitly opened via `"keeper-keyed"` (such as [`crate::open_for_migration`])
/// retains no-spill enforcement for its entire lifetime.
pub(crate) fn may_spill() -> bool {
    false
}

/// Whether a database that is in no file may be opened. Before the program has
/// told, none may: it would keep the file layer that is taken away again.
pub(crate) fn may_open_in_memory() -> bool {
    HELD.read()
        .is_ok_and(|held| !matches!(held.state, State::Untold))
}

fn length(file: &Path) -> Option<u64> {
    std::fs::metadata(file).ok().map(|told| told.len())
}

/// Removes a path from `files.creating` and wakes same-path waiters if not
/// already cleared by the publish critical section (e.g. on failure or panic).
struct CreatingGuard(Option<PathBuf>);

impl CreatingGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CreatingGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let mut guard = files();
            if let Some(files) = guard.as_mut() {
                if files.creating.remove(&path) {
                    CREATING_DONE.notify_all();
                }
            }
        }
    }
}

/// Judges `file` and runs `open_native` while holding `HELD.read()` for closed
/// openings, preventing `lock()` from flipping `Open -> Closing` between the
/// judgement, OS file creation, and live-ticket registration.
///
/// `open_native(closed)` receives `true` when `file` lies under a protected
/// root (so the caller must inspect the header for plain SQLite and I/O errors)
/// and `false` for openings outside keeper's data.
///
/// When `open_native(true)` succeeds on a new empty file, `on_watch(id, ticket)`
/// runs before `HELD.read()` is released so the handle's `pMethods` watches for
/// writes, `ATTACH` locks, and early closes.
pub(crate) fn open_file(
    file: &Path,
    how: How,
    open_native: impl FnOnce(bool) -> NativeOutcome,
    on_watch: impl FnOnce(Option<Id>, Option<u64>),
) -> c_int {
    if let Some(open) = being_proven() {
        return match open.root.inside(file) {
            None => open_native(false).code,
            // An empty database opens with any key, so it proves none.
            Some(_) if length(file) == Some(0) => Why::EmptyFile.code(),
            Some(_) => open_native(true).code,
        };
    }
    if let Some(permit) = migration::match_thread_open(file) {
        return match permit {
            OpenPermit::Plain => open_native(false).code,
            OpenPermit::Cipher => {
                if how.brings_a_key {
                    return Why::KeyInAddress.code();
                }
                open_native(true).code
            }
        };
    }
    // A thread died as it told the state: nothing opens any more.
    let Ok(held) = HELD.read() else {
        return Why::Untold.code();
    };
    let open = match &held.state {
        State::Untold => return Why::Untold.code(),
        State::Never => {
            drop(held);
            return match migration::match_dir_open(file) {
                Some(OpenPermit::Cipher) => {
                    if how.brings_a_key {
                        Why::KeyInAddress.code()
                    } else {
                        open_native(true).code
                    }
                }
                Some(OpenPermit::Plain) | None => open_native(false).code,
            };
        }
        State::Locked(roots) if roots.iter().any(|root| root.inside(file).is_some()) => {
            return Why::Locked.code();
        }
        State::Closing(open) if open.root.inside(file).is_some() => {
            return Why::Locked.code();
        }
        State::Locked(_) | State::Closing(_) => {
            drop(held);
            return match migration::match_dir_open(file) {
                Some(OpenPermit::Cipher) => {
                    if how.brings_a_key {
                        Why::KeyInAddress.code()
                    } else {
                        open_native(true).code
                    }
                }
                Some(OpenPermit::Plain) | None => open_native(false).code,
            };
        }
        State::Open(open) => open,
    };

    let Some(rest) = open.root.inside(file) else {
        drop(held);
        return match migration::match_dir_open(file) {
            Some(OpenPermit::Cipher) => {
                if how.brings_a_key {
                    Why::KeyInAddress.code()
                } else {
                    open_native(true).code
                }
            }
            Some(OpenPermit::Plain) | None => open_native(false).code,
        };
    };
    if how.brings_a_key {
        return Why::KeyInAddress.code();
    }

    let (new, created_by_me, start_seq, mut creating_guard) = {
        let mut guard = files();
        // Wait for any in-flight first creation on this exact path so we never
        // observe a newly created 0-byte file before `made` is published.
        while guard
            .as_ref()
            .is_some_and(|files| files.creating.contains(file))
        {
            #[cfg(test)]
            test_hooks::on_creating_wait(file);
            guard = CREATING_DONE
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let files = guard.get_or_insert_default();
        tidy(files);
        let (new, created_by_me) = match std::fs::metadata(file) {
            Ok(told) if told.len() == 0 => {
                if how.just_made {
                    (true, true)
                } else if is_made(files, file) {
                    (true, false)
                } else {
                    return Why::EmptyFile.code();
                }
            }
            Ok(_) => (false, false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (true, how.may_make),
            // SQLite meets the same and says it.
            Err(_) => (false, false),
        };
        if new && open.root.is_core(rest) && !open.may_begin {
            return Why::CoreMissing.code();
        }
        // A creation with `nolock=1` / `immutable=1` skips `sqlite3OsLock`, so
        // an `ATTACH` could never discharge its live reservation via `xLock`.
        if new && (how.may_make || how.just_made) && how.no_lock {
            return ffi::SQLITE_AUTH;
        }
        let creating_guard = if created_by_me {
            files.creating.insert(file.to_owned());
            CreatingGuard(Some(file.to_owned()))
        } else {
            CreatingGuard(None)
        };
        let start_seq = files.write_seq;
        (new, created_by_me, start_seq, creating_guard)
    };

    #[cfg(test)]
    test_hooks::before_native_open(file);

    let outcome = open_native(true);

    #[cfg(test)]
    if outcome.ok && created_by_me {
        test_hooks::before_publish_create(file);
    }

    let mut watched_new = false;
    if outcome.ok && new {
        // Sample `Empty` under `FILES` synchronized with `written()` and
        // release `creating` in the same critical section.
        let (file_id, ticket) = {
            let mut guard = files();
            let files = guard.get_or_insert_default();
            let empty = Empty::at(file);
            let file_id = empty.and_then(|e| e.id).or_else(|| id(file));
            let path_written_since = files
                .written_paths
                .get(file)
                .is_some_and(|&seq| seq > start_seq);
            let id_written_since = file_id
                .and_then(|i| files.written_ids.get(&i))
                .is_some_and(|&seq| seq > start_seq);
            if created_by_me && !path_written_since && !id_written_since {
                if let Some(empty) = empty {
                    files.made.insert(file.to_owned(), empty);
                }
            }
            let ticket = (how.may_make || how.just_made).then(|| {
                let ticket = next_ticket();
                files.live.push(LiveOpen {
                    id: ticket,
                    thread: std::thread::current().id(),
                    path: file.to_owned(),
                });
                ticket
            });
            if created_by_me && files.creating.remove(file) {
                CREATING_DONE.notify_all();
            }
            creating_guard.disarm();
            (file_id, ticket)
        };
        on_watch(file_id, ticket);
        watched_new = ticket.is_some();
        #[cfg(test)]
        if watched_new {
            test_hooks::on_open_registered(file);
        }
    } else {
        drop(creating_guard);
    }
    drop(held);

    #[cfg(test)]
    if watched_new {
        test_hooks::after_native_open(file);
    }
    let _ = watched_new;

    outcome.code
}

/// Drops a claimed live reservation once `give` finishes and wakes `lock()`.
struct ClaimGuard(Option<u64>);

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        if let Some(ticket) = self.0.take() {
            cancel_live(ticket);
        }
    }
}

/// The hook's question, for a connection to `file` that is open but for its
/// key. `give` gets the key where there is one, and it is wiped by nobody
/// meanwhile.
pub(crate) fn for_connection<T>(
    file: &Path,
    brings_a_key: bool,
    give: impl FnOnce(&Key) -> T,
) -> Result<Option<T>, Why> {
    if let Some(open) = being_proven() {
        return Ok(open.root.inside(file).map(|_| give(&open.key)));
    }
    let give = match migration::match_thread_connection(file, brings_a_key, give)? {
        ConnectionMatch::Handled(handled) => return Ok(handled),
        ConnectionMatch::NotMatched(give) => give,
    };
    let held = HELD.read().map_err(|_| Why::Untold)?;
    match &held.state {
        State::Untold => Err(Why::Untold),
        State::Never => {
            drop(held);
            match migration::match_dir_connection(file, brings_a_key, give)? {
                ConnectionMatch::Handled(handled) => Ok(handled),
                ConnectionMatch::NotMatched(_) => Ok(None),
            }
        }
        State::Locked(roots) => match roots.iter().any(|root| root.inside(file).is_some()) {
            true => Err(Why::Locked),
            false => {
                drop(held);
                match migration::match_dir_connection(file, brings_a_key, give)? {
                    ConnectionMatch::Handled(handled) => Ok(handled),
                    ConnectionMatch::NotMatched(_) => Ok(None),
                }
            }
        },
        State::Open(open) | State::Closing(open) => {
            if open.root.inside(file).is_none() {
                drop(held);
                return match migration::match_dir_connection(file, brings_a_key, give)? {
                    ConnectionMatch::Handled(handled) => Ok(handled),
                    ConnectionMatch::NotMatched(_) => Ok(None),
                };
            }
            if brings_a_key {
                return Err(Why::KeyInAddress);
            }
            let me = std::thread::current().id();
            // Let go of `FILES` before the key is given so other openings are
            // judged concurrently. `HELD.read()` keeps the key alive, and
            // `ClaimGuard` discharges the live ticket once `give` returns.
            // `is_made` checks `files.made` alone, never `files.live`.
            let (made, ticket) = {
                let mut guard = files();
                let files = guard.get_or_insert_default();
                let ticket = files
                    .live
                    .iter()
                    .rev()
                    .find(|live| live.thread == me && live.path == file)
                    .map(|live| live.id);
                (is_made(files, file), ticket)
            };
            let _claim = ClaimGuard(ticket);
            if matches!(held.state, State::Closing(_)) && ticket.is_none() {
                return Err(Why::Locked);
            }
            // Empty provenance is strictly `made`: a live ticket never excuses
            // a file that was written and truncated to 0 bytes (or opened via
            // another file layer bypassing the shim).
            if !made && length(file) == Some(0) {
                return Err(Why::EmptyFile);
            }
            Ok(Some(give(&open.key)))
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::path::Path;
    use std::sync::{Arc, Mutex, OnceLock};

    pub(crate) type PathHook = Arc<dyn Fn(&Path) + Send + Sync>;
    pub(crate) type SignalHook = Arc<dyn Fn() + Send + Sync>;

    #[derive(Default)]
    pub(crate) struct Hooks {
        pub before_native_open: Option<PathHook>,
        pub before_publish_create: Option<PathHook>,
        pub on_creating_wait: Option<PathHook>,
        pub on_open_registered: Option<PathHook>,
        pub after_native_open: Option<PathHook>,
        pub on_lock_begin: Option<SignalHook>,
        pub on_lock_acquired: Option<SignalHook>,
        pub on_lock_wait: Option<SignalHook>,
    }

    fn slot() -> &'static Mutex<Hooks> {
        static SLOT: OnceLock<Mutex<Hooks>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(Hooks::default()))
    }

    pub(crate) struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            *slot().lock().unwrap_or_else(|e| e.into_inner()) = Hooks::default();
        }
    }

    pub(crate) fn install(hooks: Hooks) -> Reset {
        *slot().lock().unwrap_or_else(|e| e.into_inner()) = hooks;
        Reset
    }

    pub(crate) fn before_native_open(path: &Path) {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_native_open
            .clone();
        if let Some(hook) = hook {
            hook(path);
        }
    }

    pub(crate) fn before_publish_create(path: &Path) {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_publish_create
            .clone();
        if let Some(hook) = hook {
            hook(path);
        }
    }

    pub(crate) fn on_creating_wait(path: &Path) {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_creating_wait
            .clone();
        if let Some(hook) = hook {
            hook(path);
        }
    }

    pub(crate) fn on_open_registered(path: &Path) {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_open_registered
            .clone();
        if let Some(hook) = hook {
            hook(path);
        }
    }

    pub(crate) fn after_native_open(path: &Path) {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_native_open
            .clone();
        if let Some(hook) = hook {
            hook(path);
        }
    }

    pub(crate) fn on_lock_begin() {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_lock_begin
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub(crate) fn on_lock_acquired() {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_lock_acquired
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub(crate) fn on_lock_wait() {
        let hook = slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_lock_wait
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }
}
