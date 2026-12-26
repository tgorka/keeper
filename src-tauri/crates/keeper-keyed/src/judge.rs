//! The one judgement: may this file be opened, and has it a key?
//!
//! The shim runs native `xOpen` inside [`open_file`] while holding `HELD.read()`
//! so `lock()` cannot flip `Open -> Closing` between the judgement and file
//! creation. A newly created file receives a live reservation that `lock()`
//! waits on via [`LIVE_DONE`] (with no wall-clock expiration) until
//! `hook::on_open` claims it, `shim::lock` discharges an `ATTACH`, or
//! `shim::close` cleans up an early failure.
//!
//! Empty-file creation provenance (`files.made`) is invalidated immediately on
//! the first successful non-empty write (`written`), never inferring write
//! history from filesystem timestamp ticks alone.
//!
//! The key is in one place, [`HELD`], and is used there while the lock on it is
//! held. Whoever locks the data waits for that lock and wipes it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_int;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::ThreadId;
use std::time::SystemTime;

use crate::device::{id, Id, Root};
use crate::key::Key;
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
/// `ATTACH`, or `xClose` on early failure).
struct LiveOpen {
    id: u64,
    thread: ThreadId,
    path: PathBuf,
}

/// New files of this process.
#[derive(Default)]
pub(crate) struct Files {
    /// Live openings that have made a file and not yet completed `hook::on_open`.
    live: Vec<LiveOpen>,
    /// Made and still never written: two connections may open a new database
    /// before either writes. Invalidated on the first non-empty write.
    made: HashMap<PathBuf, Empty>,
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
        files.made.remove(path);
        if let Some(target) = file_id {
            files.made.retain(|_, empty| empty.id != Some(target));
        }
    }
}

/// Whether a file of 0 bytes at `path` is a new, never-written one of this
/// process's.
fn is_new(files: &Files, path: &Path) -> bool {
    let as_made = |empty| files.made.get(path) == Some(&empty);
    files.live.iter().any(|live| live.path == path) || Empty::at(path).is_some_and(as_made)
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
pub(crate) fn may_spill() -> bool {
    HELD.read()
        .is_ok_and(|held| matches!(held.state, State::Never))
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
    // A thread died as it told the state: nothing opens any more.
    let Ok(held) = HELD.read() else {
        return Why::Untold.code();
    };
    let open = match &held.state {
        State::Untold => return Why::Untold.code(),
        State::Never => {
            drop(held);
            return open_native(false).code;
        }
        State::Locked(roots) if roots.iter().any(|root| root.inside(file).is_some()) => {
            return Why::Locked.code();
        }
        State::Closing(open) if open.root.inside(file).is_some() => {
            return Why::Locked.code();
        }
        State::Locked(_) | State::Closing(_) => {
            drop(held);
            return open_native(false).code;
        }
        State::Open(open) => open,
    };

    let Some(rest) = open.root.inside(file) else {
        drop(held);
        return open_native(false).code;
    };
    if how.brings_a_key {
        return Why::KeyInAddress.code();
    }

    let new = {
        let mut guard = files();
        let files = guard.get_or_insert_default();
        tidy(files);
        let new = match std::fs::metadata(file) {
            Ok(told) if told.len() == 0 => {
                if !how.just_made && !is_new(files, file) {
                    return Why::EmptyFile.code();
                }
                true
            }
            Ok(_) => false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            // SQLite meets the same and says it.
            Err(_) => false,
        };
        if new && open.root.is_core(rest) && !open.may_begin {
            return Why::CoreMissing.code();
        }
        new
    };

    #[cfg(test)]
    test_hooks::before_native_open(file);

    let outcome = open_native(true);
    let mut watched_new = false;
    if outcome.ok && new {
        let empty = Empty::at(file);
        let file_id = empty.and_then(|e| e.id).or_else(|| id(file));
        let ticket = {
            let mut guard = files();
            let files = guard.get_or_insert_default();
            if let Some(empty) = empty {
                files.made.insert(file.to_owned(), empty);
            }
            // Only openings that may create/claim a new empty file need a live
            // reservation (read-only `?immutable=1` opens never create a file).
            (how.may_make || how.just_made).then(|| {
                let ticket = next_ticket();
                files.live.push(LiveOpen {
                    id: ticket,
                    thread: std::thread::current().id(),
                    path: file.to_owned(),
                });
                ticket
            })
        };
        on_watch(file_id, ticket);
        watched_new = ticket.is_some();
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
    let held = HELD.read().map_err(|_| Why::Untold)?;
    match &held.state {
        State::Untold => Err(Why::Untold),
        State::Never => Ok(None),
        State::Locked(roots) => match roots.iter().any(|root| root.inside(file).is_some()) {
            true => Err(Why::Locked),
            false => Ok(None),
        },
        State::Open(open) | State::Closing(open) => {
            if open.root.inside(file).is_none() {
                return Ok(None);
            }
            if brings_a_key {
                return Err(Why::KeyInAddress);
            }
            let me = std::thread::current().id();
            // Let go of `FILES` before the key is given so other openings are
            // judged concurrently. `HELD.read()` keeps the key alive, and
            // `ClaimGuard` discharges the live ticket once `give` returns.
            let (is_new, ticket) = {
                let mut guard = files();
                let files = guard.get_or_insert_default();
                let ticket = files
                    .live
                    .iter()
                    .rev()
                    .find(|live| live.thread == me && live.path == file)
                    .map(|live| live.id);
                (is_new(files, file), ticket)
            };
            let _claim = ClaimGuard(ticket);
            if matches!(held.state, State::Closing(_)) && ticket.is_none() {
                return Err(Why::Locked);
            }
            // Through another file layer the shim was not asked.
            if !is_new && length(file) == Some(0) {
                return Err(Why::EmptyFile);
            }
            Ok(Some(give(&open.key)))
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::path::Path;
    use std::sync::{Mutex, OnceLock};

    type PathHook = Box<dyn Fn(&Path) + Send + Sync>;
    type WaitHook = Box<dyn Fn() + Send + Sync>;

    fn before_slot() -> &'static Mutex<Option<PathHook>> {
        static SLOT: OnceLock<Mutex<Option<PathHook>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    fn after_slot() -> &'static Mutex<Option<PathHook>> {
        static SLOT: OnceLock<Mutex<Option<PathHook>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    fn wait_slot() -> &'static Mutex<Option<WaitHook>> {
        static SLOT: OnceLock<Mutex<Option<WaitHook>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    pub(crate) struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            *before_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
            *after_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
            *wait_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub(crate) fn install(
        before: Option<PathHook>,
        after: Option<PathHook>,
        on_wait: Option<WaitHook>,
    ) -> Reset {
        *before_slot().lock().unwrap_or_else(|e| e.into_inner()) = before;
        *after_slot().lock().unwrap_or_else(|e| e.into_inner()) = after;
        *wait_slot().lock().unwrap_or_else(|e| e.into_inner()) = on_wait;
        Reset
    }

    pub(crate) fn before_native_open(path: &Path) {
        let hook = before_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hook) = hook.as_ref() {
            hook(path);
        }
    }

    pub(crate) fn after_native_open(path: &Path) {
        let hook = after_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hook) = hook.as_ref() {
            hook(path);
        }
    }

    pub(crate) fn on_lock_wait() {
        let hook = wait_slot().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hook) = hook.as_ref() {
            hook();
        }
    }
}
