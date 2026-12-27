//! The file layer before SQLite's own. It owns `xOpen` (and, on newly created
//! closed handles only, thin `xWrite`/`xLock`/`xClose` shims for creation
//! provenance and live-open discharge); every other function, and every file,
//! is SQLite's.

use std::collections::HashMap;
use std::ffi::{c_int, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use rusqlite::{ffi, Connection, OpenFlags};

use crate::device::Id;
use crate::judge::{self, How, NativeOutcome};
use crate::refusal::Why;
use crate::told::Failed;

type OpenFn = unsafe extern "C" fn(
    *mut ffi::sqlite3_vfs,
    ffi::sqlite3_filename,
    *mut ffi::sqlite3_file,
    c_int,
    *mut c_int,
) -> c_int;

type WriteFn =
    unsafe extern "C" fn(*mut ffi::sqlite3_file, *const c_void, c_int, ffi::sqlite3_int64) -> c_int;
type LockFn = unsafe extern "C" fn(*mut ffi::sqlite3_file, c_int) -> c_int;
type CloseFn = unsafe extern "C" fn(*mut ffi::sqlite3_file) -> c_int;

/// SQLite's own layer. It lives as long as the process. Never dereferenced as
/// `&sqlite3_vfs` after installation, since SQLite mutates `pNext` on register.
static OWN: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(std::ptr::null_mut());
/// Cached immutable `xOpen` function pointer from SQLite's own layer.
static OWN_OPEN: OnceLock<OpenFn> = OnceLock::new();

/// The first bytes of every plain database. A closed one begins with its salt.
pub(crate) const PLAIN: &[u8; 16] = b"SQLite format 3\0";

/// Puts the shim before SQLite's own layer, for every opening from now on.
// SAFETY: `sqlite3_vfs_find(NULL)` gives the default layer, a structure that
// lives as long as the process, or null. `install` runs once at startup before
// any second thread exists; reading `own` by value and caching its immutable
// `xOpen` avoids ever aliasing `pNext` later. The copy has the same functions
// and `pAppData`, and its files are SQLite's own, as large as SQLite's. It is
// leaked, since a connection keeps a pointer to the layer it opened with.
#[allow(unsafe_code)]
pub(crate) fn install() -> Result<(), Failed> {
    let own = unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) };
    if own.is_null() {
        return Err(Failed::Sqlite(ffi::SQLITE_ERROR));
    }
    let mut shim = unsafe { std::ptr::read(own) };
    let own_open = shim.xOpen.ok_or(Failed::Sqlite(ffi::SQLITE_ERROR))?;
    let _ = OWN_OPEN.set(own_open);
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

/// Opens `path` explicitly through the `"keeper-keyed"` VFS when installed
/// (even in `State::Never` after [`step_aside`]), so migration connections
/// always pass through `shim::open` and enforce `judge::may_spill() == false`.
pub(crate) fn open_via_shim(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    if OWN_OPEN.get().is_some() {
        Connection::open_with_flags_and_vfs(path, flags, "keeper-keyed")
    } else {
        Connection::open_with_flags(path, flags)
    }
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
// takes one number. SQLite's own `xOpen` (cached at install, never aliasing
// `&sqlite3_vfs`) is called with SQLite's own pointer and otherwise what came
// in. After it said OK, `pMethods` holds its functions, and the file is closed
// by them before it is given up. No panic leaves it.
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
        let methods = (*file).pMethods;
        if !methods.is_null() {
            if let Some(close) = (*methods).xClose {
                close(file);
            }
        }
        (*file).pMethods = std::ptr::null();
    };
    let work = || {
        let own = OWN.load(Ordering::Acquire);
        let Some(&own_open) = OWN_OPEN.get() else {
            return ffi::SQLITE_CANTOPEN;
        };
        if own.is_null() {
            return ffi::SQLITE_CANTOPEN;
        }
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
            no_lock: unsafe { ffi::sqlite3_uri_boolean(name, c"nolock".as_ptr(), 0) } != 0
                || unsafe { ffi::sqlite3_uri_boolean(name, c"immutable".as_ptr(), 0) } != 0,
        };
        judge::open_file(
            path,
            how,
            |closed| {
                let code = let_through();
                if !closed || code != ffi::SQLITE_OK {
                    return NativeOutcome {
                        code,
                        ok: code == ffi::SQLITE_OK,
                    };
                }
                match unsafe { read_header(file) } {
                    Header::Other => NativeOutcome { code, ok: true },
                    Header::Plain => {
                        give_up();
                        NativeOutcome {
                            code: Why::PlainFile.code(),
                            ok: false,
                        }
                    }
                    Header::Error(err) => {
                        give_up();
                        NativeOutcome {
                            code: err,
                            ok: false,
                        }
                    }
                }
            },
            |file_id, ticket| unsafe { watch(file, path, file_id, ticket) },
        )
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Header {
    Plain,
    Other,
    Error(c_int),
}

/// Checks whether an open file begins as a plain database, distinguishing
/// expected short reads (`SQLITE_IOERR_SHORT_READ`, e.g. a 0-byte file) from
/// real I/O errors, which are propagated.
///
/// Read through SQLite: opening the file a second time and closing it would
/// drop POSIX locks held by this process.
///
/// # Safety
///
/// `file` was opened by SQLite's own layer, which said OK.
// SAFETY: `pMethods` is checked non-null before reading `xRead`; `xRead` writes
// at most the 16 bytes requested.
#[allow(unsafe_code)]
unsafe fn read_header(file: *mut ffi::sqlite3_file) -> Header {
    let mut head = [0_u8; 16];
    let methods = unsafe { (*file).pMethods };
    if methods.is_null() {
        return Header::Error(ffi::SQLITE_IOERR_READ);
    }
    let Some(read) = (unsafe { (*methods).xRead }) else {
        return Header::Error(ffi::SQLITE_IOERR_READ);
    };
    match unsafe { read(file, head.as_mut_ptr().cast(), 16, 0) } {
        ffi::SQLITE_OK => match &head == PLAIN {
            true => Header::Plain,
            false => Header::Other,
        },
        ffi::SQLITE_IOERR_SHORT_READ => Header::Other,
        code => Header::Error(code),
    }
}

/// Copy of a native `sqlite3_io_methods` table with only `xWrite`, `xLock`,
/// and `xClose` intercepted, keeping the original function pointers beside it.
/// `methods` is the first field (`#[repr(C)]`), so a `*const sqlite3_io_methods`
/// pointing at it casts directly back to `*const WrappedMethods`.
#[repr(C)]
struct WrappedMethods {
    methods: ffi::sqlite3_io_methods,
    orig_write: Option<WriteFn>,
    orig_lock: Option<LockFn>,
    orig_close: Option<CloseFn>,
}

struct WatchedHandle {
    path: PathBuf,
    id: Option<Id>,
    ticket: Option<u64>,
    written: bool,
}

static WRAPPED_TABLES: Mutex<Option<Vec<(usize, usize)>>> = Mutex::new(None);
static WATCHED: Mutex<Option<HashMap<usize, WatchedHandle>>> = Mutex::new(None);
static WATCHED_COUNT: AtomicUsize = AtomicUsize::new(0);

fn watched() -> std::sync::MutexGuard<'static, Option<HashMap<usize, WatchedHandle>>> {
    WATCHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Installs the thin method table on a newly opened closed file so its first
/// non-empty write invalidates creation provenance and any `ATTACH` lock or
/// early close discharges its live open reservation.
///
/// # Safety
///
/// `file` was just opened by SQLite's built-in VFS (whose static
/// `sqlite3_io_methods` table lives for the entire process) and is not yet
/// shared with another thread.
// SAFETY: SQLite's built-in VFS tables are static `sqlite3_io_methods` structs
// valid for the process lifetime. Each distinct native table is copied once
// into a leaked `WrappedMethods`, preserving every other method pointer intact.
#[allow(unsafe_code)]
unsafe fn watch(
    file: *mut ffi::sqlite3_file,
    path: &Path,
    file_id: Option<Id>,
    ticket: Option<u64>,
) {
    let orig = unsafe { (*file).pMethods };
    if orig.is_null() {
        return;
    }
    let wrapped_ptr: *const ffi::sqlite3_io_methods = {
        let mut tables = WRAPPED_TABLES
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let tables = tables.get_or_insert_default();
        let key = orig as usize;
        if let Some((_, existing)) = tables.iter().find(|(k, _)| *k == key) {
            *existing as *const ffi::sqlite3_io_methods
        } else {
            let mut methods = unsafe { std::ptr::read(orig) };
            let orig_write = methods.xWrite;
            let orig_lock = methods.xLock;
            let orig_close = methods.xClose;
            if orig_write.is_some() {
                methods.xWrite = Some(write);
            }
            if orig_lock.is_some() {
                methods.xLock = Some(lock);
            }
            if orig_close.is_some() {
                methods.xClose = Some(close);
            }
            let leaked: &'static WrappedMethods = Box::leak(Box::new(WrappedMethods {
                methods,
                orig_write,
                orig_lock,
                orig_close,
            }));
            let ptr = std::ptr::from_ref(&leaked.methods);
            tables.push((key, ptr as usize));
            ptr
        }
    };
    {
        let mut guard = watched();
        let map = guard.get_or_insert_default();
        if map
            .insert(
                file as usize,
                WatchedHandle {
                    path: path.to_owned(),
                    id: file_id,
                    ticket,
                    written: false,
                },
            )
            .is_none()
        {
            WATCHED_COUNT.fetch_add(1, Ordering::Release);
        }
    }
    unsafe { (*file).pMethods = wrapped_ptr };
}

/// `xWrite` on a newly opened closed handle: delegates to SQLite's own `xWrite`
/// and invalidates creation provenance on the first successful non-empty write.
// SAFETY: Only installed inside a leaked `WrappedMethods` whose first field is
// `sqlite3_io_methods`, so casting `(*file).pMethods` back to `*const
// WrappedMethods` is valid. Delegates with the exact arguments received. No
// panic leaves this function.
#[allow(unsafe_code)]
unsafe extern "C" fn write(
    file: *mut ffi::sqlite3_file,
    buf: *const c_void,
    amt: c_int,
    ofst: ffi::sqlite3_int64,
) -> c_int {
    let work = || {
        let wrapped = unsafe { (*file).pMethods.cast::<WrappedMethods>() };
        let Some(orig_write) = (unsafe { (*wrapped).orig_write }) else {
            return ffi::SQLITE_IOERR_WRITE;
        };
        let code = unsafe { orig_write(file, buf, amt, ofst) };
        if code == ffi::SQLITE_OK && amt > 0 && WATCHED_COUNT.load(Ordering::Acquire) > 0 {
            let invalidated = {
                let mut guard = watched();
                guard.as_mut().and_then(|map| {
                    let entry = map.get_mut(&(file as usize))?;
                    if entry.written {
                        return None;
                    }
                    entry.written = true;
                    let info = (entry.path.clone(), entry.id);
                    if entry.ticket.is_none() {
                        map.remove(&(file as usize));
                        WATCHED_COUNT.fetch_sub(1, Ordering::Release);
                    }
                    Some(info)
                })
            };
            if let Some((path, file_id)) = invalidated {
                judge::written(&path, file_id);
            }
        }
        code
    };
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(ffi::SQLITE_IOERR_WRITE)
}

/// `xLock` on a newly opened closed handle: `sqlite3_open` runs `hook::on_open`
/// before any lock, whereas `ATTACH` runs `sqlite3Init` (`xLock`) without ever
/// calling `on_open`. Releasing any still-live ticket here prevents `lock()`
/// from waiting on an `ATTACH`.
// SAFETY: Only installed inside a leaked `WrappedMethods`; casts `pMethods`
// back to `*const WrappedMethods` and delegates to `orig_lock`. No panic leaves.
#[allow(unsafe_code)]
unsafe extern "C" fn lock(file: *mut ffi::sqlite3_file, level: c_int) -> c_int {
    let work = || {
        if WATCHED_COUNT.load(Ordering::Acquire) > 0 {
            let ticket = {
                let mut guard = watched();
                guard.as_mut().and_then(|map| {
                    let entry = map.get_mut(&(file as usize))?;
                    let ticket = entry.ticket.take();
                    if entry.written {
                        map.remove(&(file as usize));
                        WATCHED_COUNT.fetch_sub(1, Ordering::Release);
                    }
                    ticket
                })
            };
            if let Some(ticket) = ticket {
                judge::cancel_live(ticket);
            }
        }
        let wrapped = unsafe { (*file).pMethods.cast::<WrappedMethods>() };
        let Some(orig_lock) = (unsafe { (*wrapped).orig_lock }) else {
            return ffi::SQLITE_OK;
        };
        unsafe { orig_lock(file, level) }
    };
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(ffi::SQLITE_IOERR_LOCK)
}

/// `xClose` on a newly opened closed handle: drops the handle's watch record
/// and discharges any unclaimed live ticket (e.g. an open aborted before
/// `hook::on_open`), then delegates to SQLite's own `xClose`.
// SAFETY: Only installed inside a leaked `WrappedMethods`; casts `pMethods`
// back to `*const WrappedMethods` and delegates to `orig_close`. No panic leaves.
#[allow(unsafe_code)]
unsafe extern "C" fn close(file: *mut ffi::sqlite3_file) -> c_int {
    let work = || {
        if WATCHED_COUNT.load(Ordering::Acquire) > 0 {
            let removed = {
                let mut guard = watched();
                guard.as_mut().and_then(|map| {
                    let entry = map.remove(&(file as usize))?;
                    WATCHED_COUNT.fetch_sub(1, Ordering::Release);
                    Some(entry)
                })
            };
            if let Some(entry) = removed {
                if let Some(ticket) = entry.ticket {
                    judge::cancel_live(ticket);
                }
            }
        }
        let wrapped = unsafe { (*file).pMethods.cast::<WrappedMethods>() };
        let Some(orig_close) = (unsafe { (*wrapped).orig_close }) else {
            return ffi::SQLITE_OK;
        };
        unsafe { orig_close(file) }
    };
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(ffi::SQLITE_IOERR_CLOSE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SQLite's default file layer, by its name.
    // SAFETY: as in `install`; a layer's name lives as long as the layer.
    #[allow(unsafe_code)]
    fn default_layer() -> String {
        let vfs = unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) };
        assert!(!vfs.is_null(), "SQLite has no default VFS");
        let name = unsafe { (*vfs).zName };
        assert!(!name.is_null(), "SQLite default VFS has no name");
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

    /// Real header read errors are propagated rather than treated as non-plain;
    /// short reads (`SQLITE_IOERR_SHORT_READ`, e.g. 0-byte files) count as
    /// non-plain.
    // SAFETY: test-only mock `sqlite3_file` / `sqlite3_io_methods` with valid
    // function pointers and stack lifetime spanning the `read_header` calls.
    #[allow(unsafe_code)]
    #[test]
    fn header_read_distinguishes_short_read_from_io_error() {
        unsafe extern "C" fn read_plain(
            _: *mut ffi::sqlite3_file,
            buf: *mut c_void,
            amt: c_int,
            _: ffi::sqlite3_int64,
        ) -> c_int {
            let n = usize::try_from(amt).unwrap_or(0).min(PLAIN.len());
            unsafe { std::ptr::copy_nonoverlapping(PLAIN.as_ptr(), buf.cast::<u8>(), n) };
            ffi::SQLITE_OK
        }
        unsafe extern "C" fn read_salt(
            _: *mut ffi::sqlite3_file,
            buf: *mut c_void,
            amt: c_int,
            _: ffi::sqlite3_int64,
        ) -> c_int {
            let n = usize::try_from(amt).unwrap_or(0);
            unsafe { std::ptr::write_bytes(buf.cast::<u8>(), 0x5a, n) };
            ffi::SQLITE_OK
        }
        unsafe extern "C" fn read_short(
            _: *mut ffi::sqlite3_file,
            buf: *mut c_void,
            amt: c_int,
            _: ffi::sqlite3_int64,
        ) -> c_int {
            let n = usize::try_from(amt).unwrap_or(0);
            unsafe { std::ptr::write_bytes(buf.cast::<u8>(), 0, n) };
            ffi::SQLITE_IOERR_SHORT_READ
        }
        unsafe extern "C" fn read_ioerr(
            _: *mut ffi::sqlite3_file,
            _: *mut c_void,
            _: c_int,
            _: ffi::sqlite3_int64,
        ) -> c_int {
            ffi::SQLITE_IOERR_READ
        }

        let make_methods = |x_read| ffi::sqlite3_io_methods {
            iVersion: 1,
            xClose: None,
            xRead: Some(x_read),
            xWrite: None,
            xTruncate: None,
            xSync: None,
            xFileSize: None,
            xLock: None,
            xUnlock: None,
            xCheckReservedLock: None,
            xFileControl: None,
            xSectorSize: None,
            xDeviceCharacteristics: None,
            xShmMap: None,
            xShmLock: None,
            xShmBarrier: None,
            xShmUnmap: None,
            xFetch: None,
            xUnfetch: None,
        };

        let mut null_file = ffi::sqlite3_file {
            pMethods: std::ptr::null(),
        };
        assert_eq!(
            unsafe { read_header(&raw mut null_file) },
            Header::Error(ffi::SQLITE_IOERR_READ)
        );

        for (x_read, expected) in [
            (read_plain as _, Header::Plain),
            (read_salt as _, Header::Other),
            (read_short as _, Header::Other),
            (read_ioerr as _, Header::Error(ffi::SQLITE_IOERR_READ)),
        ] {
            let methods = make_methods(x_read);
            let mut file = ffi::sqlite3_file {
                pMethods: &raw const methods,
            };
            assert_eq!(unsafe { read_header(&raw mut file) }, expected);
        }
    }
}
