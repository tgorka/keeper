//! What a program tells, once, at its start.

use std::ffi::c_int;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::device::{Device, Root};
use crate::engine::{self, Versions};
use crate::judge::{self, Open, State, STATE};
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
    #[error("a database could not be read (SQLite's code {code}): {store}")]
    CoreUnread { store: &'static str, code: c_int },
    #[error("the data is open already")]
    OpenAlready,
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

/// A program that has not told yet. Each way to tell uses it up.
#[must_use = "no database file opens until the program tells how its data stands"]
#[derive(Debug)]
pub struct Untold(());

fn tell(state: State) {
    *STATE.write().unwrap_or_else(PoisonError::into_inner) = state;
}

fn root(device: &Device) -> Result<Root, Failed> {
    Root::of(device).map_err(|error| Failed::Directory(error.kind()))
}

impl Untold {
    /// Protection was never switched on here. SQLite's own file layer is the
    /// default again and no hook is left.
    pub fn never_protected(self) -> Result<(), Failed> {
        shim::remove()?;
        hook::remove();
        tell(State::Never);
        Ok(())
    }

    /// The data is closed, and the caller may get the key later.
    pub fn locked(self, device: &Device) -> Result<Keyed, Failed> {
        let root = root(device)?;
        tell(State::Locked(vec![root.clone()]));
        Ok(Keyed { root })
    }

    /// For a program without a vault: locked for good where anything of
    /// protection stands in one of `devices`, or where that cannot be told;
    /// never protected on a clear no alone. A directory that is not there holds
    /// nothing.
    pub fn without_a_key(self, devices: &[Device]) -> Result<Standing, Failed> {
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
            Standing::Something | Standing::Unknown => tell(State::Locked(roots)),
        }
        Ok(answer)
    }
}

/// Whether this program has told that its data is protected, locked or open. A
/// store that would make a damaged file anew asks: here a refusal may mean
/// another key, and nothing is made anew unless a person says so.
pub fn is_protected() -> bool {
    matches!(
        STATE.read().as_deref(),
        Ok(State::Locked(_) | State::Open(_))
    )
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

/// How long [`Keyed::lock`] waits for openings under way. One takes far less
/// than a millisecond.
const UNDER_WAY: Duration = Duration::from_secs(2);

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
        let open = Open {
            root: self.root.clone(),
            key: Arc::new(key),
            may_begin: core == Core::FirstStart,
        };
        self.prove(&open)?;
        let mut state = STATE.write().unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, State::Open(_)) {
            return Err(Failed::OpenAlready);
        }
        *state = State::Open(open);
        Ok(())
    }

    fn prove(&self, open: &Open) -> Result<(), Failed> {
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
            let looked = judge::proving(open.clone(), || looked_at(&path));
            let Err(error) = looked else {
                fits = true;
                continue;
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

    /// Wipes the key. From here on no connection opens, and one that was being
    /// opened is open or refused when this returns. What is open stays open and
    /// has its own copy of the key: to close it is the caller's.
    pub fn lock(&self) {
        let before = {
            let mut state = STATE.write().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *state, State::Locked(vec![self.root.clone()]))
        };
        if let State::Open(open) = before {
            let began = Instant::now();
            while Arc::strong_count(&open.key) > 1 && began.elapsed() < UNDER_WAY {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Reads the first page of the database at `path` without a trace: read-only
/// and as a file nobody changes, so SQLite takes no lock, sees no log and makes
/// no file.
fn looked_at(path: &Path) -> rusqlite::Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let look = || {
        Connection::open_with_flags(address(path, "immutable=1"), flags)?.query_row(
            "PRAGMA schema_version",
            [],
            |_| Ok(()),
        )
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

/// `path` as a `file:` address with `parameters`.
fn address(path: &Path, parameters: &str) -> String {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = format!("/{}", path.to_string_lossy().replace('\\', "/")).into_bytes();
    let mut address = "file:".to_owned();
    for byte in bytes {
        match byte {
            b'/' | b':' | b'-' | b'_' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                address.push(byte.into());
            }
            _ => address.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("{address}?{parameters}")
}
