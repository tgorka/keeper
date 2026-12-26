//! The one judgement: may this file be opened, and has it a key?
//!
//! The shim asks before a file is made, the hook asks again for the connection
//! and gives the key. Nothing is carried from one to the other: a file may be
//! opened without a hook (`ATTACH`) or a hook run without the shim (another
//! file layer named in the address), and an answer that waited would serve the
//! wrong opening.
//!
//! The key is in one place, [`HELD`], and is used there while the lock on it is
//! held. Whoever locks the data waits for that lock and wipes it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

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

/// New files of this process.
#[derive(Default)]
pub(crate) struct Files {
    /// Let through by the shim to be made, and not yet met by the hook, and
    /// since when. An `ATTACH` meets none, and counts for [`WAY`] alone.
    under_way: Vec<(PathBuf, Instant)>,
    /// Made, and empty as they were made: two connections may open a new
    /// database before either writes.
    made: HashMap<PathBuf, Empty>,
}

/// How long an opening may take from its file to the hook. It is far less than
/// a millisecond; a machine under load may take its time between the two.
const WAY: Duration = Duration::from_millis(500);

/// Which empty file it is, and since when it is empty: one that was written and
/// cut to nothing has another time.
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

/// Always taken after [`HELD`], where both are.
fn files() -> MutexGuard<'static, Option<Files>> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether an opening is under way that has made its file.
pub(crate) fn is_under_way() -> bool {
    files().as_mut().is_some_and(|files| {
        files.under_way.retain(|(_, since)| since.elapsed() < WAY);
        !files.under_way.is_empty()
    })
}

pub(crate) fn forget_files() {
    *files() = None;
}

/// Whether a file of 0 bytes at `path` is a new one of this process's.
fn is_new(files: &Files, path: &Path) -> bool {
    let as_made = |empty| files.made.get(path) == Some(&empty);
    files.under_way.iter().any(|(new, _)| new == path) || Empty::at(path).is_some_and(as_made)
}

/// Lets go of every file that is not as it was made, and of what is under way
/// no more.
fn tidy(files: &mut Files) {
    files
        .made
        .retain(|path, made| Empty::at(path).as_ref() == Some(made));
    files.under_way.retain(|(_, since)| since.elapsed() < WAY);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Not keeper's data: opened as SQLite does.
    Elsewhere,
    /// Closed with the key. `new`: the opening makes the file, and says how
    /// that went ([`opened`]).
    Closed {
        new: bool,
    },
    Refused(Why),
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

/// The shim's question, before `file` is opened or made.
pub(crate) fn before_opening(file: &Path, how: How) -> Verdict {
    if let Some(open) = being_proven() {
        return match open.root.inside(file) {
            None => Verdict::Elsewhere,
            // An empty database opens with any key, so it proves none.
            Some(_) if length(file) == Some(0) => Verdict::Refused(Why::EmptyFile),
            Some(_) => Verdict::Closed { new: false },
        };
    }
    // A thread died as it told the state: nothing opens any more.
    let Ok(held) = HELD.read() else {
        return Verdict::Refused(Why::Untold);
    };
    match &held.state {
        State::Untold => Verdict::Refused(Why::Untold),
        State::Never => Verdict::Elsewhere,
        State::Locked(roots) if roots.iter().any(|root| root.inside(file).is_some()) => {
            Verdict::Refused(Why::Locked)
        }
        State::Closing(open) if open.root.inside(file).is_some() => Verdict::Refused(Why::Locked),
        State::Locked(_) | State::Closing(_) => Verdict::Elsewhere,
        State::Open(open) => in_open(open, file, how),
    }
}

fn length(file: &Path) -> Option<u64> {
    std::fs::metadata(file).ok().map(|told| told.len())
}

/// Called with [`HELD`] held, so that a file is under way before anybody can
/// lock the data.
fn in_open(open: &Open, file: &Path, how: How) -> Verdict {
    let Some(rest) = open.root.inside(file) else {
        return Verdict::Elsewhere;
    };
    if how.brings_a_key {
        return Verdict::Refused(Why::KeyInAddress);
    }
    let mut files = files();
    let files = files.get_or_insert_default();
    tidy(files);
    let new = match std::fs::metadata(file) {
        Ok(told) if told.len() == 0 => {
            if !how.just_made && !is_new(files, file) {
                return Verdict::Refused(Why::EmptyFile);
            }
            true
        }
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        // SQLite meets the same and says it.
        Err(_) => false,
    };
    if new && open.root.is_core(rest) && !open.may_begin {
        return Verdict::Refused(Why::CoreMissing);
    }
    let new = new && (how.may_make || how.just_made || is_new(files, file));
    if new {
        files.under_way.push((file.to_owned(), Instant::now()));
    }
    Verdict::Closed { new }
}

/// What became of an opening judged [`Verdict::Closed`] and `new`: only a file
/// that is there now, and empty, was made.
pub(crate) fn opened(file: &Path, well: bool) {
    let mut files = files();
    let files = files.get_or_insert_default();
    match Empty::at(file) {
        Some(empty) if well => {
            files.made.insert(file.to_owned(), empty);
        }
        _ if well => {}
        _ => {
            done(files, file);
        }
    }
}

fn done(files: &mut Files, file: &Path) -> bool {
    let at = files.under_way.iter().position(|(new, _)| new == file);
    at.map(|at| files.under_way.swap_remove(at)).is_some()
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
            // Let go of again before the key is given: the others are judged
            // meanwhile. What keeps the key is `held`.
            let (is_new, under_way) = {
                let mut files = files();
                let files = files.get_or_insert_default();
                (is_new(files, file), done(files, file))
            };
            if matches!(held.state, State::Closing(_)) && !under_way {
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
