//! Which SQLite is linked in, asked of the library itself: the constants of the
//! bindings say something else (`tools/libsqlite3-sys/VENDORED.md`).

use rusqlite::Connection;

use crate::told::Failed;

/// The SQLite keeper is built with, plain or not.
pub const SQLITE: &str = "3.54.1";
/// The SQLCipher around it. 4.19, which rusqlite brings by itself, holds an
/// SQLite without the fix of CVE-2026-119375 and never ships.
pub const CIPHER: &str = "4.21.0";

/// What is linked in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Versions {
    pub sqlite: String,
    /// `None`: a SQLite without SQLCipher.
    pub cipher: Option<String>,
}

/// The versions linked into this program.
pub fn versions() -> rusqlite::Result<Versions> {
    let db = Connection::open_in_memory()?;
    asked(&db)
}

fn asked(db: &Connection) -> rusqlite::Result<Versions> {
    let cipher = match db.query_row("PRAGMA cipher_version", [], |row| row.get::<_, String>(0)) {
        // "4.21.0 community".
        Ok(said) => said.split(' ').next().map(str::to_owned),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(error) => return Err(error),
    };
    Ok(Versions {
        sqlite: rusqlite::version().to_owned(),
        cipher,
    })
}

fn fits(found: &Versions) -> bool {
    found.sqlite == SQLITE && found.cipher.as_deref() == Some(CIPHER)
}

/// Refuses any engine but the one keeper was tested with, and ends SQLCipher's
/// own log, which writes to stderr and so into the system's journal.
pub(crate) fn check() -> Result<(), Failed> {
    let db = Connection::open_in_memory().map_err(Failed::engine)?;
    db.query_row("PRAGMA cipher_log_level = NONE", [], |_| Ok(()))
        .or_else(|error| match error {
            // Without SQLCipher the pragma is unknown; `fits` says so.
            rusqlite::Error::QueryReturnedNoRows => Ok(()),
            error => Err(error),
        })
        .map_err(Failed::engine)?;
    let found = asked(&db).map_err(Failed::engine)?;
    if fits(&found) {
        Ok(())
    } else {
        Err(Failed::Engine(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_linked_in_is_the_one_that_ships() {
        assert_eq!(
            versions().expect("asked"),
            Versions {
                sqlite: SQLITE.to_owned(),
                cipher: Some(CIPHER.to_owned())
            }
        );
    }

    #[test]
    fn the_engine_rusqlite_brings_by_itself_is_refused() {
        let found = |sqlite: &str, cipher: Option<&str>| Versions {
            sqlite: sqlite.to_owned(),
            cipher: cipher.map(str::to_owned),
        };
        assert!(fits(&found("3.54.1", Some("4.21.0"))));
        assert!(!fits(&found("3.53.4", Some("4.19.0"))));
        assert!(!fits(&found("3.54.1", None)));
        assert!(!fits(&found("3.54.1", Some("4.21.1"))));
    }
}
