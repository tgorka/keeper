//! A database's path as an address SQLite takes, for the parameters it takes no
//! other way. Only words: nothing here opens a file.

use std::path::Path;

/// The parameter by which a caller says that it made this empty file itself,
/// just now: `file:///dir/new.db?keeper_just_made=1`. On a device whose data is
/// protected any other empty database is damage (`keeper-keyed`, D-118). Plain
/// SQLite ignores it.
pub const JUST_MADE: &str = "keeper_just_made";

/// `path` as a `file:` address with the parameter `flag` set.
pub fn address(path: &Path, flag: &str) -> String {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = format!("/{}", path.to_string_lossy().replace('\\', "/")).into_bytes();
    // With an authority, empty: a path that begins with two slashes would have
    // its first part taken for one.
    let mut address = match bytes.first() {
        Some(b'/') => "file://",
        _ => "file:",
    }
    .to_owned();
    for byte in bytes {
        match byte {
            b'/' | b':' | b'-' | b'_' | b'.' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                address.push(byte.into());
            }
            _ => address.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("{address}?{flag}=1")
}
