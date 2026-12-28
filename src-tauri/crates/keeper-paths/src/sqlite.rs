//! A database's path as SQLite takes it: as an address, for the parameters it
//! takes no other way, and with the links above it followed. Nothing here opens
//! a file.

use std::path::{Path, PathBuf};

/// The parameter by which a caller says that it made this empty file itself,
/// just now: `file:///dir/new.db?keeper_just_made=1`. On a device whose data is
/// protected any other empty database is damage (`keeper-keyed`, D-118). Plain
/// SQLite ignores it.
pub const JUST_MADE: &str = "keeper_just_made";

/// `file` with the links above it followed, and none in its own place: what a
/// database has to be opened by with `SQLITE_OPEN_NOFOLLOW`. SQLite refuses a
/// link anywhere in the path (`SQLITE_CANTOPEN_SYMLINK`, said as "unable to open
/// database file"), and the whole of keeper's data lies behind one on a phone
/// and a tablet: `/data/user/0` on Android, `/var` on an iPhone.
///
/// A folder that cannot be looked up leaves the path as it is, so that opening
/// it says what is wrong.
pub fn behind_its_links(file: &Path) -> PathBuf {
    // Windows' own form of a resolved path is none that SQLite takes everywhere.
    if cfg!(not(unix)) {
        return file.to_path_buf();
    }
    match (file.parent(), file.file_name()) {
        (Some(folder), Some(name)) if !folder.as_os_str().is_empty() => {
            std::fs::canonicalize(folder)
                .map_or_else(|_| file.to_path_buf(), |real| real.join(name))
        }
        _ => file.to_path_buf(),
    }
}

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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn the_links_above_a_file_are_followed_and_one_in_its_place_is_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().canonicalize().expect("there").join("data");
        std::fs::create_dir(&real).expect("a folder");
        let link = dir.path().join("user0");
        symlink(&real, &link).expect("a link");
        assert_eq!(
            behind_its_links(&link.join("a.sqlite")),
            real.join("a.sqlite")
        );

        symlink(real.join("a.sqlite"), real.join("b.sqlite")).expect("a link");
        assert_eq!(
            behind_its_links(&link.join("b.sqlite")),
            real.join("b.sqlite"),
            "the file's own name stays, so its link is still seen and refused"
        );
        for alone in ["a.sqlite", ":memory:", "/nowhere at all/a.sqlite"] {
            assert_eq!(behind_its_links(Path::new(alone)), Path::new(alone));
        }
    }
}
