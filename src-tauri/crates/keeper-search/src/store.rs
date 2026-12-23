//! The index's file: one SQLite database a domain (JS/AD-2). It is a cache:
//! one that is damaged, or of another version, is made anew.
//!
//! `words` holds two kinds of row under one number, `thing << 16 | place`:
//! place 0 is the thing's names, the others its passages. So a passage says
//! whose it is without a second look, and the text is kept once, in
//! `passages`. The passages of source code have their words in `code` instead,
//! under numbers of the same kind.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};

use crate::lists::Lists;

/// Raised with every change to what the file holds or how it was read.
const VERSION: &str = "6";

/// The versions before it, and what brings a file of each up to the next: the
/// texts and the vectors of notes, hours of work on a large drive, are as they
/// were.
const BEFORE: [(&str, &str); 2] = [
    (
        "4",
        "ALTER TABLE texts ADD COLUMN meant INTEGER NOT NULL DEFAULT 1;",
    ),
    // Every file is looked at once more: source code is read anew, and what is
    // no source code any more goes.
    (
        "5",
        "ALTER TABLE texts ADD COLUMN code INTEGER NOT NULL DEFAULT 0;
         DROP INDEX texts_state;
         UPDATE things SET mark = '' WHERE entry IS NOT NULL;
         INSERT OR REPLACE INTO meta (key, value) VALUES ('sweep', '1');",
    ),
];

/// The pages nothing is in may be given back. Said before the first table is
/// made, or before the file is written anew.
const LOOSE: &str = "PRAGMA auto_vacuum = INCREMENTAL;";

/// What source code has of its own, which the versions before did not.
const CODE: &str = "
CREATE INDEX texts_state ON texts (state, code, changed DESC);
CREATE INDEX texts_code ON texts (changed) WHERE code <> 0;
-- The words of source code, apart from `words`: a hundred times as many as a
-- drive's notes have, which are listed and ranked as if there were none. `parts`
-- holds the words its names are made of. No beginnings are kept of either.
CREATE VIRTUAL TABLE code USING fts5 (
  text, parts,
  content = '', contentless_delete = 1,
  tokenize = 'unicode61 remove_diacritics 2'
);
";

const SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;

-- The drive's folders, for the words of a file's path: a renamed folder
-- rewrites the folders under it and no file.
CREATE TABLE folders (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  entry TEXT NOT NULL UNIQUE,
  path TEXT NOT NULL
);

-- A node or a file: exactly one of `node` and `entry`. A number is never
-- given again, so one read a moment ago never names something else. Every hit
-- reads its row, so it holds what is shown and no more.
CREATE TABLE things (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  node TEXT,
  entry TEXT,
  mark TEXT NOT NULL,              -- its row's revision as last taken
  home INTEGER NOT NULL DEFAULT 0, -- the thing it is the file of, or 0
  folder INTEGER NOT NULL DEFAULT 0,
  title TEXT NOT NULL,
  tags TEXT NOT NULL DEFAULT '',
  about TEXT NOT NULL DEFAULT '',  -- description, then text properties
  changed INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX things_node ON things (node) WHERE node IS NOT NULL;
CREATE UNIQUE INDEX things_entry ON things (entry) WHERE entry IS NOT NULL;
CREATE INDEX things_home ON things (home) WHERE home <> 0;

-- The files whose text belongs in the index, and what became of it.
CREATE TABLE texts (
  thing INTEGER PRIMARY KEY,
  state INTEGER NOT NULL,
  changed INTEGER NOT NULL,
  size INTEGER NOT NULL,
  media TEXT,
  content TEXT NOT NULL,           -- the bytes its text is wanted of
  held TEXT,                       -- the bytes the text here is of
  lent INTEGER NOT NULL DEFAULT 0, -- 1: the text here is under a lease
  -- What stood before its passages when their digests were made; NULL where
  -- none of the text here is embedded.
  lead TEXT,
  slow INTEGER NOT NULL DEFAULT 0, -- how often it took too long
  meant INTEGER NOT NULL DEFAULT 1, -- 0: the drive leaves it out of the meaning
  code INTEGER NOT NULL DEFAULT 0  -- 1: it is source code
);
CREATE INDEX texts_lent ON texts (thing) WHERE lent <> 0;

CREATE TABLE passages (
  id INTEGER PRIMARY KEY,
  heading TEXT NOT NULL,
  text TEXT NOT NULL
);

-- What is embedded: the passage of the same number, or a thing's description
-- (place 0), and the digest of the words the encoder was given.
CREATE TABLE meanings (
  id INTEGER PRIMARY KEY,
  stop INTEGER NOT NULL,           -- how many bytes of either
  digest BLOB NOT NULL,
  -- 0: it has its vector. 1: it is to be embedded; more, one less than the
  -- times the encoder could not take it. -1: it never could.
  due INTEGER NOT NULL
);
CREATE INDEX meanings_digest ON meanings (digest);
CREATE INDEX meanings_due ON meanings (id) WHERE due > 0;
CREATE TABLE vectors (digest BLOB PRIMARY KEY, vector BLOB NOT NULL) WITHOUT ROWID;

CREATE VIRTUAL TABLE words USING fts5 (
  title, name, tags, description, headings, text,
  content = '', contentless_delete = 1, prefix = '2',
  tokenize = 'unicode61 remove_diacritics 2'
);
-- The passages' headings again, alone: a word's rows here are few, where to
-- ask `words` for one column reads as many as to ask for all.
CREATE VIRTUAL TABLE headings USING fts5 (
  path,

  content = '', contentless_delete = 1, prefix = '2',
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE places USING fts5 (

  path,
  content = '', contentless_delete = 1, prefix = '2',
  tokenize = 'unicode61 remove_diacritics 2'
);
";

/// `bm25()` over `words`, weighted as JS/AD-3 gives it.
pub const BM25: &str = "bm25(words, 8.0, 6.0, 4.0, 3.0, 3.0, 1.0)";

/// The same over `code`.
pub const BM25_OF_CODE: &str = "bm25(code)";

/// The bits of a row's number that say which row of its thing it is.
const PLACES: u32 = 16;

/// The most passages one thing has.
pub const MOST_PLACES: usize = (1 << PLACES) - 1;

/// The number of `thing`'s row at `place`.
pub fn row_of(thing: i64, place: usize) -> i64 {
    thing << PLACES | (place & MOST_PLACES) as i64
}

pub fn thing_of(row: i64) -> i64 {
    row >> PLACES
}

/// Every row of `thing`.
pub fn rows_of(thing: i64) -> RangeInclusive<i64> {
    row_of(thing, 0)..=row_of(thing, MOST_PLACES)
}

/// Whether a row holds its thing's names, not a passage.
pub fn names_row(row: i64) -> bool {
    row & MOST_PLACES as i64 == 0
}

/// Why the index could not go on.
#[derive(Debug, thiserror::Error)]
pub enum Trouble {
    #[error("the index is damaged: {0}")]
    Damaged(rusqlite::Error),
    #[error("the index could not be read or written: {0}")]
    Storage(rusqlite::Error),
    #[error("the index's file: {0}")]
    File(#[from] std::io::Error),
    #[error("the replica could not be read: {0}")]
    Replica(String),
    /// Asked to stop, or told that the replica is closed.
    #[error("stopped")]
    Stopped,
    /// Nobody waits for the answer any more.
    #[error("the question's time is up")]
    TimeUp,
    /// One text takes so long that the others would wait for it.
    #[error("one text takes too long")]
    TooLong,
}

impl From<rusqlite::Error> for Trouble {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Damaged(error),
            // Only a stop interrupts a statement.
            Some(ErrorCode::OperationInterrupted) => Self::Stopped,
            _ => Self::Storage(error),
        }
    }
}

/// The file at `path` for its one writer, made when there is none and made
/// anew when it is damaged or of another version.
pub fn open(path: &Path) -> Result<Connection, Trouble> {
    match existing(path) {
        Ok(Some(db)) => return Ok(db),
        Ok(None) => {}
        Err(Trouble::Damaged(error)) => {
            tracing::warn!(%error, "search: a damaged index is made anew");
        }
        // Beside a full disk, a busy writer or too many open files it would be
        // no better made anew.
        Err(Trouble::Storage(error))
            if denied(path) || error.sqlite_error_code() == Some(ErrorCode::SystemIoFailure) =>
        {
            tracing::warn!(%error, "search: an index that cannot be opened is made anew");
        }
        Err(trouble) => return Err(trouble),
    }
    make(path)
}

/// Whether the file at `path` is not there, or not this process's to read and
/// write. Asked of the system, never by opening it: closing a file lets go of
/// every lock this process has on it, SQLite's too.
pub fn denied(path: &Path) -> bool {
    #[cfg(unix)]
    return rustix::fs::access(
        path,
        rustix::fs::Access::READ_OK | rustix::fs::Access::WRITE_OK,
    )
    .is_err();
    #[cfg(not(unix))]
    return !path.exists();
}

fn existing(path: &Path) -> Result<Option<Connection>, Trouble> {
    if !path.exists() {
        return Ok(None);
    }
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    settle(&db)?;
    let mut from = None;
    for (at, (version, _)) in BEFORE.iter().enumerate() {
        if is(&db, version)? {
            from = Some(at);
        }
    }
    if let Some(from) = from {
        let tx = db.transaction()?;
        for (_, brings_up) in &BEFORE[from..] {
            tx.execute_batch(brings_up)?;
        }
        tx.execute_batch(CODE)?;
        set(&tx, "version", VERSION)?;
        tx.commit()?;
    }
    Ok(current(&db)?.then_some(db))
}

/// The file at `path` made anew, whatever is there.
pub fn make(path: &Path) -> Result<Connection, Trouble> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match std::fs::remove_file(PathBuf::from(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    // Made before SQLite opens it: it holds the text of a person's files,
    // so it is theirs alone, and SQLite gives its side files the same mode.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?;
    let mut db = Connection::open(path)?;
    db.execute_batch(LOOSE)?;
    settle(&db)?;
    let tx = db.transaction()?;
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(CODE)?;
    set(&tx, "version", VERSION)?;
    tx.commit()?;
    Ok(db)
}

/// How long the writer waits for another process that writes.
const BUSY: Duration = Duration::from_secs(5);

fn settle(db: &Connection) -> Result<(), Trouble> {
    db.busy_timeout(BUSY)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    // A cache: a power cut may take the last commits, never the file.
    db.pragma_update(None, "synchronous", "NORMAL")?;
    db.pragma_update(None, "journal_size_limit", 16 * 1024 * 1024)?;
    db.pragma_update(None, "cache_size", -16 * 1024)?;
    db.pragma_update(None, "temp_store", "MEMORY")?;
    // What a person may no longer read is not left in the file's empty pages.
    db.pragma_update(None, "secure_delete", "ON")?;
    // SQLite empties the log as the last connection closes and deletes it by
    // its name, which may be the log of a file made anew meanwhile.
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    db.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// Moves the log into the file and leaves it empty, so what was deleted is in
/// neither. `false` while a question still reads from it.
pub fn empty_log(db: &Connection) -> Result<bool, Trouble> {
    db.busy_timeout(Duration::from_millis(50))?;
    let busy = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        row.get::<_, i64>(0)
    });
    db.busy_timeout(BUSY)?;
    Ok(busy? == 0)
}

/// How many bytes of the file nothing is in before they are given back, and
/// the pages one step gives.
#[cfg(not(test))]
const IDLE: i64 = 64 * 1024 * 1024;
#[cfg(test)]
const IDLE: i64 = 1024 * 1024;
const GIVEN_BACK: usize = 1024;

fn number(db: &Connection, pragma: &str) -> Result<i64, Trouble> {
    Ok(db.pragma_query_value(None, pragma, |row| row.get(0))?)
}

/// Whether much of the file is not needed any more, and a third of it at least:
/// a drive's source code was left out, say. What a sweep leaves behind is less,
/// and is written over by what comes next.
pub fn is_loose(db: &Connection) -> Result<bool, Trouble> {
    let idle = number(db, "freelist_count")?;
    let enough = idle * number(db, "page_size")? >= IDLE;
    Ok(enough && idle * 3 >= number(db, "page_count")?)
}

/// Gives the disk back some of what the file does not need any more. Whether
/// that was all; the file is shorter once the log is emptied.
pub fn shrink(db: &Connection) -> Result<bool, Trouble> {
    if number(db, "auto_vacuum")? == 0 {
        return written_anew(db).map(|()| true);
    }
    let before = number(db, "freelist_count")?;
    let mut pages = db.prepare_cached(&format!("PRAGMA incremental_vacuum({GIVEN_BACK})"))?;
    let mut rows = pages.query([])?;
    // A row for each page: only what is asked for is done.
    while rows.next()?.is_some() {}
    let left = number(db, "freelist_count")?;
    Ok(left == 0 || left == before)
}

/// Writes a file anew without what it does not need, which one of the versions
/// before can give back in no other way, and only once: from then on it is like
/// any other. A stop ends it, and it changes nothing until it is done.
fn written_anew(db: &Connection) -> Result<(), Trouble> {
    // Half a gigabyte of source code may stay: not in memory, but in a file of
    // SQLite's own, which no one else may read and which has no name.
    db.pragma_update(None, "temp_store", "FILE")?;
    let done = db.execute_batch(&format!("{LOOSE} VACUUM;"));
    db.pragma_update(None, "temp_store", "MEMORY")?;
    match done.map_err(Trouble::from) {
        Err(Trouble::Storage(error)) => {
            tracing::warn!(%error, "search: an index stays as large as it is");
            Ok(())
        }
        done => done,
    }
}

/// Whether the file is of this version. One with no `meta` at all, left by
/// a process killed as it made it, is not.
pub fn current(db: &Connection) -> Result<bool, Trouble> {
    is(db, VERSION)
}

fn is(db: &Connection, version: &str) -> Result<bool, Trouble> {
    match get(db, "version") {
        Ok(found) => Ok(found.as_deref() == Some(version)),
        Err(Trouble::Storage(error)) if error.sqlite_error_code() == Some(ErrorCode::Unknown) => {
            Ok(false)
        }
        Err(trouble) => Err(trouble),
    }
}

pub fn get(db: &Connection, key: &str) -> Result<Option<String>, Trouble> {
    let mut statement = db.prepare_cached("SELECT value FROM meta WHERE key = ?1")?;
    Ok(statement.query_row([key], |row| row.get(0)).optional()?)
}

pub fn set(db: &Connection, key: &str, value: &str) -> Result<(), Trouble> {
    db.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")?
        .execute([key, value])?;
    Ok(())
}

/// The read-only connections questions are answered on: apart from the
/// writer's, so none waits for it.
pub struct Readers {
    path: PathBuf,
    free: Mutex<Free>,
}

#[derive(Default)]
struct Free {
    /// Which file they are of: one made anew leaves the old ones behind.
    file: u64,
    connections: Vec<(Connection, Lists)>,
}

/// The connections kept open between questions.
const KEPT: usize = 2;

impl Readers {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            free: Mutex::default(),
        }
    }

    fn free(&self) -> std::sync::MutexGuard<'_, Free> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What `ask` makes of a connection of its own, and of what that one
    /// listed for the questions before.
    pub fn with<T>(
        &self,
        ask: impl FnOnce(&Connection, &mut Lists) -> Result<T, Trouble>,
    ) -> Result<T, Trouble> {
        let (file, free) = {
            let mut free = self.free();
            (free.file, free.connections.pop())
        };
        let (db, mut lists) = match free {
            Some(held) => held,
            None => (self.connect()?, Lists::default()),
        };
        let asked = ask(&db, &mut lists);
        let mut free = self.free();
        if free.file == file && free.connections.len() < KEPT {
            free.connections.push((db, lists));
        }
        asked
    }

    fn connect(&self) -> Result<Connection, Trouble> {
        let db = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.pragma_update(None, "cache_size", -16 * 1024)?;
        db.set_prepared_statement_cache_capacity(64);
        Ok(db)
    }

    /// The file was made anew.
    pub fn renew(&self) {
        let mut free = self.free();
        free.file += 1;
        free.connections.clear();
    }
}
