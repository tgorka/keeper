//! The one judgement: may this file be opened, and with which key?
//!
//! It is made once for an opening, in the shim, and carried to the hook on the
//! same thread. So an opening the shim let through has its key even where the
//! program is locked in that instant ([`crate::Keyed::lock`] waits for it), and
//! never leaves an empty file behind.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use crate::device::{said, Root};
use crate::key::Key;
use crate::refusal::{Refused, Why};

/// How the data stands, as the program told it.
pub(crate) enum State {
    Untold,
    /// The hook and the shim are gone, and nothing asks any more.
    Never,
    Locked(Vec<Root>),
    Open(Open),
}

#[derive(Clone)]
pub(crate) struct Open {
    pub root: Root,
    pub key: Arc<Key>,
    /// Whether a core database that is not there may be made.
    pub may_begin: bool,
}

pub(crate) static STATE: RwLock<State> = RwLock::new(State::Untold);

/// The files this process has made and not yet seen with a byte in them: two
/// connections may open a new database before either writes. One that was
/// written, closed and cut to nothing before anybody opened it again is taken
/// for such a file, too; from the next start on it is damage.
static MADE: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

#[derive(Clone)]
pub(crate) enum Verdict {
    /// Not keeper's data: opened as SQLite does.
    Elsewhere,
    Keyed(Arc<Key>),
    Refused(Refused),
}

/// How a file is opened.
#[derive(Clone, Copy, Default)]
pub(crate) struct How {
    pub may_make: bool,
    /// The caller says it made the empty file itself ([`crate::JUST_MADE`]).
    pub just_made: bool,
}

thread_local! {
    /// What the shim found for the opening under way on this thread.
    static JUDGED: RefCell<Option<(PathBuf, Verdict)>> = const { RefCell::new(None) };
    /// The key being proven on this thread; the hook does not hold it yet.
    static PROVING: RefCell<Option<Open>> = const { RefCell::new(None) };
}

pub(crate) fn forget() {
    JUDGED.with_borrow_mut(|judged| *judged = None);
}

pub(crate) fn remember(file: &Path, verdict: Verdict) {
    JUDGED.with_borrow_mut(|judged| *judged = Some((file.to_owned(), verdict)));
}

/// What the shim found for `file`. An opening through another file layer has
/// not been judged; it is now.
pub(crate) fn recall(file: &Path) -> Verdict {
    match JUDGED.with_borrow_mut(Option::take) {
        Some((judged, verdict)) if judged == file => verdict,
        _ => judge(file, How::default()),
    }
}

/// `work` with `open` in place of what the program told, on this thread alone.
pub(crate) fn proving<T>(open: Open, work: impl FnOnce() -> T) -> T {
    PROVING.with_borrow_mut(|proving| *proving = Some(open));
    let done = work();
    PROVING.with_borrow_mut(|proving| *proving = None);
    done
}

/// Whether SQLite may put what it sorts into a file of its own: those pages
/// pass by the key.
pub(crate) fn may_spill() -> bool {
    matches!(STATE.read().as_deref(), Ok(State::Never))
}

pub(crate) fn judge(file: &Path, how: How) -> Verdict {
    if let Some(open) = PROVING.with_borrow(Clone::clone) {
        // An empty database opens with any key, so it proves none.
        if std::fs::metadata(file).is_ok_and(|told| told.len() == 0) {
            let store = named(&open, file);
            let why = Why::EmptyFile;
            return Verdict::Refused(Refused { why, store });
        }
        return judge_open(&open, file, how);
    }
    let refused = |why| Verdict::Refused(Refused { why, store: None });
    // A thread died as it told the state: nothing opens any more.
    let Ok(state) = STATE.read() else {
        return refused(Why::Untold);
    };
    match &*state {
        State::Untold => refused(Why::Untold),
        State::Never => Verdict::Elsewhere,
        State::Locked(roots) => {
            if roots.iter().any(|root| root.inside(file).is_some()) {
                refused(Why::Locked)
            } else {
                Verdict::Elsewhere
            }
        }
        State::Open(open) => judge_open(open, file, how),
    }
}

fn judge_open(open: &Open, file: &Path, how: How) -> Verdict {
    let Some(rest) = open.root.inside(file) else {
        return Verdict::Elsewhere;
    };
    let refused = |why| {
        Verdict::Refused(Refused {
            why,
            store: Some(said(rest)),
        })
    };
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    let made = made.get_or_insert_default();
    match std::fs::metadata(file) {
        Ok(told) if told.len() == 0 => {
            if how.just_made {
                made.insert(file.to_owned());
            }
            if !made.contains(file) {
                return refused(Why::EmptyFile);
            }
            if open.root.is_core(rest) && !open.may_begin {
                return refused(Why::CoreMissing);
            }
        }
        Ok(_) => {
            made.remove(file);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if open.root.is_core(rest) && !open.may_begin {
                return refused(Why::CoreMissing);
            }
            if how.may_make {
                made.insert(file.to_owned());
            }
        }
        // SQLite meets the same and says it.
        Err(_) => {}
    }
    Verdict::Keyed(Arc::clone(&open.key))
}

/// The refusal of a plain database found in the place of a closed one.
pub(crate) fn plain(file: &Path) -> Verdict {
    let rest = PROVING
        .with_borrow(|proving| proving.as_ref().and_then(|open| named(open, file)))
        .or_else(|| match STATE.read().as_deref() {
            Ok(State::Open(open)) => named(open, file),
            _ => None,
        });
    Verdict::Refused(Refused {
        why: Why::PlainFile,
        store: rest,
    })
}

fn named(open: &Open, file: &Path) -> Option<String> {
    open.root.inside(file).map(said)
}
