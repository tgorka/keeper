//! The hook SQLite calls for every connection of this process.

use std::ffi::{c_char, c_int, CStr, CString};

use rusqlite::{auto_extension, ffi};

use crate::judge::{self, Verdict};
use crate::key::Key;
use crate::shim;
use crate::told::Failed;

/// From now on every connection passes [`on_open`].
// SAFETY: `on_open` opens and closes no database and leaves the list of
// auto-extensions alone, which is what SQLite asks of one.
#[allow(unsafe_code)]
pub(crate) fn install() -> Result<(), Failed> {
    unsafe { auto_extension::register_auto_extension(on_open) }.map_err(Failed::engine)
}

pub(crate) fn remove() {
    auto_extension::cancel_auto_extension(on_open);
}

/// Gives a new connection its key, or refuses it.
// SAFETY: SQLite calls it at the end of `sqlite3_open*` with the new
// connection, which outlives the call, and a place for a message that SQLite
// frees with `sqlite3_free`. `sqlite3_db_filename` gives null or a string that
// lives as long as the connection. The message is made by `sqlite3_mprintf`
// from a format with one string and that string.
#[allow(unsafe_code)]
unsafe extern "C" fn on_open(
    db: *mut ffi::sqlite3,
    message: *mut *mut c_char,
    _: *const ffi::sqlite3_api_routines,
) -> c_int {
    let name = unsafe { ffi::sqlite3_db_filename(db, c"main".as_ptr()) };
    if name.is_null() {
        return ffi::SQLITE_OK;
    }
    let name = unsafe { CStr::from_ptr(name) };
    // In memory, or a temporary one, which `temp_store` keeps in memory.
    if name.is_empty() {
        return ffi::SQLITE_OK;
    }
    let Some(file) = shim::path(name) else {
        return ffi::SQLITE_CANTOPEN;
    };
    match judge::recall(file) {
        Verdict::Elsewhere => ffi::SQLITE_OK,
        Verdict::Keyed(key) => unsafe { give(db, &key) },
        Verdict::Refused(refused) => {
            if let Ok(said) = CString::new(refused.to_string()) {
                unsafe { *message = ffi::sqlite3_mprintf(c"%s".as_ptr(), said.as_ptr()) };
            }
            ffi::SQLITE_AUTH
        }
    }
}

/// The key, and the format it is for: a later SQLCipher has another default.
// SAFETY: `db` is an open connection nobody else has yet. `sqlite3_key` copies
// the bytes it is given; `sqlite3_exec` takes null for what it need not say.
#[allow(unsafe_code)]
unsafe fn give(db: *mut ffi::sqlite3, key: &Key) -> c_int {
    let raw = key.text();
    let Ok(length) = c_int::try_from(raw.len()) else {
        return ffi::SQLITE_AUTH;
    };
    let code = unsafe { ffi::sqlite3_key(db, raw.as_ptr().cast(), length) };
    if code != ffi::SQLITE_OK {
        return code;
    }
    unsafe {
        ffi::sqlite3_exec(
            db,
            c"PRAGMA cipher_compatibility = 4;".as_ptr(),
            None,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
}
