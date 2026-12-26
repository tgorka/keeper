//! The file layer before SQLite's own. It owns `xOpen`; every other function,
//! and every file, is SQLite's.

use std::ffi::{c_int, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicPtr, Ordering};

use rusqlite::ffi;

use crate::judge::{self, How, Verdict};
use crate::refusal::Why;
use crate::told::Failed;

/// SQLite's own layer. It lives as long as the process.
static OWN: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(std::ptr::null_mut());

/// The first bytes of every plain database. A closed one begins with its salt.
pub(crate) const PLAIN: &[u8; 16] = b"SQLite format 3\0";

/// Puts the shim before SQLite's own layer, for every opening from now on.
// SAFETY: `sqlite3_vfs_find(NULL)` gives the default layer, a structure that
// lives as long as the process, or null. The copy has the same functions and
// the same `pAppData`, and its files are SQLite's own, as large as SQLite's.
// It is leaked, since a connection keeps a pointer to the layer it opened with.
// `begin` runs this once, so nobody changes either structure at the same time.
#[allow(unsafe_code)]
pub(crate) fn install() -> Result<(), Failed> {
    let own = unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) };
    if own.is_null() {
        return Err(Failed::Sqlite(ffi::SQLITE_ERROR));
    }
    let mut shim = unsafe { *own };
    shim.pNext = std::ptr::null_mut();
    shim.zName = c"keeper-keyed".as_ptr();
    shim.xOpen = Some(open);
    let shim: *mut ffi::sqlite3_vfs = Box::leak(Box::new(shim));
    OWN.store(own, Ordering::Release);
    done(unsafe { ffi::sqlite3_vfs_register(shim, 1) })
}

/// Makes SQLite's own layer the default again. The shim stays on SQLite's list,
/// where nobody asks for it: a connection that was opened through it in the same
/// moment goes on by its name.
// SAFETY: the pointer was set by `install` and stays valid.
#[allow(unsafe_code)]
pub(crate) fn step_aside() -> Result<(), Failed> {
    done(unsafe { ffi::sqlite3_vfs_register(OWN.load(Ordering::Acquire), 1) })
}

fn done(code: c_int) -> Result<(), Failed> {
    match code {
        ffi::SQLITE_OK => Ok(()),
        code => Err(Failed::Sqlite(code)),
    }
}

/// The path SQLite gives a layer or a hook, as this system writes paths.
pub(crate) fn path(name: &CStr) -> Option<&Path> {
    #[cfg(unix)]
    return Some(Path::new(
        <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name.to_bytes()),
    ));
    #[cfg(not(unix))]
    return name.to_str().ok().map(Path::new);
}

/// `xOpen`. A refusal is an error of this very call, and SQLite has no file: one
/// that only behaved as if it were empty would have SQLite take away the log
/// beside the real one.
// SAFETY: SQLite calls it as `sqlite3_vfs.xOpen`: `file` has room for
// `szOsFile` bytes, which is what SQLite's own layer asked for; `name` is null
// or a name `sqlite3_uri_boolean` takes, valid for the call; `out` is null or
// takes one number. SQLite's own `xOpen` is called with SQLite's own structure
// and otherwise what came in. After it said OK, `pMethods` holds its functions,
// and the file is closed by them before it is given up. No panic leaves it.
#[allow(unsafe_code)]
unsafe extern "C" fn open(
    _: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out: *mut c_int,
) -> c_int {
    if file.is_null() {
        return ffi::SQLITE_MISUSE;
    }
    // SQLite closes a file whose functions are set, also after a failure.
    unsafe { (*file).pMethods = std::ptr::null() };
    // Gives up a file that SQLite's own layer has opened.
    let give_up = || unsafe {
        if let Some(close) = (*file).pMethods.as_ref().and_then(|own| own.xClose) {
            close(file);
        }
        (*file).pMethods = std::ptr::null();
    };
    let work = || {
        let own = OWN.load(Ordering::Acquire);
        let Some(own_open) = unsafe { own.as_ref() }.and_then(|own| own.xOpen) else {
            return ffi::SQLITE_CANTOPEN;
        };
        let let_through = || unsafe { own_open(own, name, file, flags, out) };
        if name.is_null() {
            // A file of SQLite's own, for what it sorts, a temporary table or the
            // journal of a statement. It keeps them in memory unless somebody asks
            // for a file, and most of them pass by the key.
            if !judge::may_spill() {
                return ffi::SQLITE_AUTH;
            }
            return let_through();
        }
        if flags & ffi::SQLITE_OPEN_MAIN_DB == 0 {
            // A log or a journal: it belongs to a database that is open already.
            return let_through();
        }
        let Some(path) = path(unsafe { CStr::from_ptr(name) }) else {
            return ffi::SQLITE_CANTOPEN;
        };
        let how = How {
            brings_a_key: unsafe { brings_a_key(name) },
            may_make: flags & ffi::SQLITE_OPEN_CREATE != 0,
            just_made: unsafe { ffi::sqlite3_uri_boolean(name, JUST_MADE.as_ptr(), 0) } != 0,
        };
        match judge::before_opening(path, how) {
            Verdict::Refused(why) => why.code(),
            Verdict::Elsewhere => let_through(),
            Verdict::Closed { new } => {
                let code = let_through();
                let plain = code == ffi::SQLITE_OK && unsafe { is_plain(file) };
                if plain {
                    give_up();
                }
                if new {
                    judge::opened(path, code == ffi::SQLITE_OK && !plain);
                }
                match plain {
                    true => Why::PlainFile.code(),
                    false => code,
                }
            }
        }
    };
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| {
        give_up();
        ffi::SQLITE_ERROR
    })
}

const JUST_MADE: &CStr = c"keeper_just_made";

/// Whether an address names a key: SQLCipher takes it after the hook, in place
/// of keeper's.
///
/// # Safety
///
/// `name` is null, a name SQLite gave `xOpen`, or one of `sqlite3_db_filename`:
/// only those have the parameters behind them that SQLite reads.
// SAFETY: `sqlite3_uri_parameter` takes such a name, and gives null for null.
#[allow(unsafe_code)]
pub(crate) unsafe fn brings_a_key(name: ffi::sqlite3_filename) -> bool {
    [c"key", c"hexkey", c"textkey"]
        .iter()
        .any(|key| !unsafe { ffi::sqlite3_uri_parameter(name, key.as_ptr()) }.is_null())
}

/// Whether an open file begins as a plain database. Read through SQLite: to
/// open the file a second time and close it would let go of every lock this
/// process has on it.
///
/// # Safety
///
/// `file` was opened by SQLite's own layer, which said OK.
// SAFETY: so `pMethods` is valid, and
// `xRead` writes at most the 16 bytes it is asked for.
#[allow(unsafe_code)]
unsafe fn is_plain(file: *mut ffi::sqlite3_file) -> bool {
    let mut head = [0_u8; 16];
    let Some(read) = unsafe { (*file).pMethods.as_ref() }.and_then(|m| m.xRead) else {
        return false;
    };
    let code = unsafe { read(file, head.as_mut_ptr().cast(), 16, 0) };
    code == ffi::SQLITE_OK && &head == PLAIN
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SQLite's default file layer, by its name.
    // SAFETY: as in `install`; a layer's name lives as long as the layer.
    #[allow(unsafe_code)]
    fn default_layer() -> String {
        let name = unsafe { (*ffi::sqlite3_vfs_find(std::ptr::null())).zName };
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    }

    /// Never protected: a database opens through SQLite's own layer.
    #[test]
    fn off_there_is_no_shim() {
        let own = default_layer();
        let untold = crate::begin().expect("begun");
        assert_eq!(default_layer(), "keeper-keyed");
        untold.never_protected().expect("told");
        assert_eq!(default_layer(), own);
        assert_ne!(own, "keeper-keyed");
    }
}
