//! The file layer before SQLite's own. It owns `xOpen`; every other function,
//! and every file it lets through, is SQLite's.

use std::ffi::{c_int, c_void, CStr};
use std::path::Path;
use std::sync::atomic::{AtomicPtr, Ordering};

use rusqlite::ffi;

use crate::judge::{self, How, Verdict};
use crate::told::Failed;

/// SQLite's own layer, and ours. Both live as long as the process.
static OWN: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(std::ptr::null_mut());
static SHIM: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(std::ptr::null_mut());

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
    SHIM.store(shim, Ordering::Release);
    done(unsafe { ffi::sqlite3_vfs_register(shim, 1) })
}

/// Makes SQLite's own layer the default again and takes the shim off the list.
// SAFETY: both pointers were set by `install` and stay valid; a connection
// opened through the shim (in memory: no file opened yet) goes on with it.
#[allow(unsafe_code)]
pub(crate) fn remove() -> Result<(), Failed> {
    done(unsafe { ffi::sqlite3_vfs_register(OWN.load(Ordering::Acquire), 1) })?;
    done(unsafe { ffi::sqlite3_vfs_unregister(SHIM.load(Ordering::Acquire)) })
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

/// `xOpen`.
// SAFETY: SQLite calls it as `sqlite3_vfs.xOpen`: `file` has room for
// `szOsFile` bytes, which is what SQLite's own layer asked for; `name` is null
// or a name `sqlite3_uri_boolean` takes, valid for the call; `out` is null or
// takes one number. SQLite's own `xOpen` is called with SQLite's own structure
// and otherwise what came in. After it said OK, `pMethods` holds its functions,
// and the file is closed by them before it is given up.
#[allow(unsafe_code)]
unsafe extern "C" fn open(
    _: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out: *mut c_int,
) -> c_int {
    let own = OWN.load(Ordering::Acquire);
    let Some(own_open) = (unsafe { (*own).xOpen }) else {
        return ffi::SQLITE_CANTOPEN;
    };
    // SQLite closes a file whose functions are set, also after a failure.
    unsafe { (*file).pMethods = std::ptr::null() };
    if name.is_null() {
        // A file of SQLite's own. Its statement journal has the key; what it
        // sorts, and its temporary tables, do not.
        if flags & ffi::SQLITE_OPEN_SUBJOURNAL == 0 && !judge::may_spill() {
            return ffi::SQLITE_AUTH;
        }
        return unsafe { own_open(own, name, file, flags, out) };
    }
    if flags & ffi::SQLITE_OPEN_MAIN_DB == 0 {
        // A log or a journal: it belongs to a database that is open already.
        return unsafe { own_open(own, name, file, flags, out) };
    }
    judge::forget();
    let Some(path) = path(unsafe { CStr::from_ptr(name) }) else {
        return ffi::SQLITE_CANTOPEN;
    };
    let how = How {
        may_make: flags & ffi::SQLITE_OPEN_CREATE != 0,
        just_made: unsafe { ffi::sqlite3_uri_boolean(name, JUST_MADE.as_ptr(), 0) } != 0,
    };
    let mut verdict = judge::judge(path, how);
    if !matches!(verdict, Verdict::Refused(_)) {
        let code = unsafe { own_open(own, name, file, flags, out) };
        if code != ffi::SQLITE_OK {
            return code;
        }
        if matches!(verdict, Verdict::Keyed(_)) && unsafe { is_plain(file) } {
            if let Some(close) = unsafe { (*file).pMethods.as_ref() }.and_then(|m| m.xClose) {
                unsafe { close(file) };
            }
            verdict = judge::plain(path);
        }
    }
    if matches!(verdict, Verdict::Refused(_)) {
        unsafe {
            (*file).pMethods = &SHUT;
            if !out.is_null() {
                *out = flags;
            }
        }
    }
    judge::remember(path, verdict);
    ffi::SQLITE_OK
}

const JUST_MADE: &CStr = c"keeper_just_made";

/// Whether an open file begins as a plain database. Read through SQLite: to
/// open the file a second time and close it would let go of every lock this
/// process has on it.
// SAFETY: `file` was opened by SQLite's own layer, so `pMethods` is valid, and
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

/// A refused file: it is on no disk. SQLite reads the first bytes of a file as
/// it opens it, and asks for the size of one that nobody changes, before the hook
/// can say why it is refused; so it answers as an empty file does. Every lock and
/// every write is refused.
static SHUT: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(fine),
    xRead: Some(nothing),
    xWrite: Some(no_write),
    xTruncate: Some(no_truncate),
    xSync: Some(no_number),
    xFileSize: Some(empty),
    xLock: Some(no_number),
    xUnlock: Some(unlock),
    xCheckReservedLock: Some(no_answer),
    xFileControl: Some(no_control),
    xSectorSize: Some(sector),
    xDeviceCharacteristics: Some(fine),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};

type File = *mut ffi::sqlite3_file;

extern "C" fn fine(_: File) -> c_int {
    ffi::SQLITE_OK
}
/// `xRead` past the end of a file: what was not read is zero.
// SAFETY: SQLite calls it as `sqlite3_io_methods.xRead`, with room for `length`
// bytes at `into`.
#[allow(unsafe_code)]
unsafe extern "C" fn nothing(_: File, into: *mut c_void, length: c_int, _: i64) -> c_int {
    unsafe { std::ptr::write_bytes(into.cast::<u8>(), 0, usize::try_from(length).unwrap_or(0)) };
    ffi::SQLITE_IOERR_SHORT_READ
}
extern "C" fn no_write(_: File, _: *const c_void, _: c_int, _: i64) -> c_int {
    ffi::SQLITE_AUTH
}
extern "C" fn no_truncate(_: File, _: i64) -> c_int {
    ffi::SQLITE_AUTH
}
extern "C" fn no_number(_: File, _: c_int) -> c_int {
    ffi::SQLITE_AUTH
}
/// `xFileSize`: no byte.
// SAFETY: SQLite calls it as `sqlite3_io_methods.xFileSize`, with a place for
// one number.
#[allow(unsafe_code)]
unsafe extern "C" fn empty(_: File, size: *mut i64) -> c_int {
    unsafe { *size = 0 };
    ffi::SQLITE_OK
}
extern "C" fn unlock(_: File, _: c_int) -> c_int {
    ffi::SQLITE_OK
}
extern "C" fn no_answer(_: File, _: *mut c_int) -> c_int {
    ffi::SQLITE_AUTH
}
extern "C" fn no_control(_: File, _: c_int, _: *mut c_void) -> c_int {
    ffi::SQLITE_NOTFOUND
}
extern "C" fn sector(_: File) -> c_int {
    4096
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

    /// Never protected: SQLite's own layer, no shim in the path.
    #[test]
    fn off_there_is_no_shim() {
        let own = default_layer();
        let untold = crate::begin().expect("begun");
        assert_eq!(default_layer(), "keeper-keyed");
        untold.never_protected().expect("told");
        assert_eq!(default_layer(), own);
        assert_ne!(own, "keeper-keyed");
        let shim = is_listed("keeper-keyed");
        assert!(!shim, "the shim is still on the list");
    }

    /// Whether SQLite still has a layer of this name on its list.
    fn is_listed(name: &str) -> bool {
        let address = format!("file:/x?vfs={name}&mode=memory");
        rusqlite::Connection::open(address).is_ok()
    }
}
