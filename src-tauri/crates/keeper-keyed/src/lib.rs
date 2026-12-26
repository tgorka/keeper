//! The one place that gives SQLite its keys (D-118, AD-1, AD-2).
//!
//! A program that links this crate has SQLCipher for its SQLite, and tells it
//! once, at its start, how this device's data stands:
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use keeper_keyed::{begin, Device};
//! let device = Device::new("/data/dir", &["keeper.db", "wire/state.db"]);
//! let untold = begin()?; // the first line of main: no database file opens now
//! untold.without_a_key(&[device])?; // never protected, or locked
//! # Ok(())
//! # }
//! ```
//!
//! - **Never protected** ([`Untold::never_protected`]): the hook is taken away
//!   and SQLite's own file layer is the default again. Openings are as they are
//!   without this crate.
//! - **Locked** ([`Untold::locked`], [`Keyed::lock`]): every opening below the
//!   data directory is refused in keeper's words. Nothing is made or changed.
//! - **Open** ([`Keyed::unlock`]): every connection below the data directory
//!   has the key, also those of `syncular-client` and `matrix-sdk`, which open
//!   with a plain `Connection::open`. None elsewhere has it.
//!
//! # Two parts, one judgement
//!
//! SQLite calls the *hook* (`hook`, an auto-extension) at the end of every
//! `sqlite3_open*`, before a page is read. It is the only place that reaches
//! connections other crates open, and gives the key or refuses.
//!
//! The hook alone does not do: by then SQLite has made the file. A refused
//! opening would leave an empty one, and an empty one that was there before
//! could not be told from it. So the *shim* (`shim`) stands before SQLite's own
//! file layer, owns `xOpen` and nothing else, and asks the same judgement
//! (`judge`) first. The hook asks again, and has the key from the one place
//! where it is.
//!
//! So whether a connection is let in is settled before the file is read, and none
//! is let in to one part of it and not to another. One refusal needs a look: a
//! plain database among closed ones is told by its first 16 bytes, read as it is
//! opened. That opening, too, is refused as a whole.
//!
//! A refusal is the error of the opening itself, an extended code of
//! `SQLITE_AUTH` that [`refusal`] reads. A library in between says SQLite's words
//! for it, "authorization denied".
//!
//! What they do not cover is `ATTACH`: SQLite calls no hook for it, and from a
//! connection without a key it would make a plain file. A test forbids the word
//! in keeper's code (`tests/scans.rs`).
//!
//! # An empty file
//!
//! A database of 0 bytes that was there before is damage, never a new one. Who
//! makes the file itself, for its mode, opens it with the parameter
//! [`JUST_MADE`] in a `file:` address; SQLite without this crate ignores it.

use std::path::{Path, PathBuf};

mod device;
mod engine;
mod hook;
mod judge;
mod key;
mod look;
mod refusal;
mod shim;
mod told;

pub use device::{Device, LATCH};
pub use engine::{versions, Versions, CIPHER, SQLITE};
pub use key::{Key, NotAKey};
pub use look::{Standing, PROTECTION, PROTECTION_FILES};
pub use refusal::{refusal, Why};
pub use told::{begin, is_protected, Core, Failed, Keyed, Untold};

/// The parameter of a `file:` address by which a caller says that it made this
/// empty file itself, just now: `file:/dir/new.db?keeper_just_made=1`.
pub const JUST_MADE: &str = "keeper_just_made";

/// The address by which a store opens the empty file at `path` that it made
/// itself, just now. SQLite is to be told that it is one
/// (`SQLITE_OPEN_URI`, which rusqlite sets by default).
pub fn just_made(path: &Path) -> PathBuf {
    address(path, JUST_MADE).into()
}

/// `path` as a `file:` address with the parameter `flag` set.
fn address(path: &Path, flag: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_leads_to_its_file_whatever_the_name() {
        let dir = tempfile::tempdir().expect("a directory");
        for name in [
            "a.db",
            "with space?and=more&.db",
            "100%25.db",
            "#\u{105}.db",
        ] {
            let path = dir.path().join(name);
            let doubled = PathBuf::from(format!("/{}", path.display()));
            for spelled in [&path, &doubled] {
                rusqlite::Connection::open(just_made(spelled))
                    .and_then(|db| db.execute_batch("CREATE TABLE IF NOT EXISTS t (n)"))
                    .expect("opens");
                assert!(path.metadata().is_ok_and(|file| file.len() > 0), "{name}");
            }
        }
    }
}
