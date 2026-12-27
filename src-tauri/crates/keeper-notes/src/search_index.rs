//! Disposable retrieval beside the model, never its replacement (AD-261…265).
//!
//! The content-owning FTS and explicit integer identities follow recordings_fts
//! (research §4.8); keeper folds both sides and owns raw-text marks (§4.3).
//! Vectors remain f32 LE SQLite blobs: the bounded exact scan buys atomic updates
//! without an ANN dependency (§7.1). Fusion follows pi-knowledge §4 / research §8:
//! pool-relative scores, a lexical anchor, and no weak semantic padding.

use super::{
    chunk::{self, Chunk},
    search,
};
use rusqlite::{config::DbConfig, params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BinaryHeap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const SEARCH_DB_FILE: &str = "search.db";
pub const SEARCH_SCHEMA: u32 = 2;
pub const LEXICAL_POOL: usize = 1000;
pub const VECTOR_POOL: usize = 50;
pub const TITLE_WEIGHT: f64 = 4.0;
pub const LEX_WEIGHT: f32 = 0.45;
pub const VEC_WEIGHT: f32 = 0.55;
pub const OVERLAP_BONUS: f32 = 0.15;
pub const MIN_HYBRID_SCORE: f32 = 0.18;
pub const MIN_MEANING_COSINE: f32 = 0.5;
/// How many SQLite steps a bounded reader takes between two asks whether
/// its time is up ([`SearchIndex::open_bounded`]).
pub const STEPS_PER_CHECK: i32 = 16;
/// What one number of a row counts as, handed to a bounded reader.
const NUMBER: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum SearchIndexError {
    #[error("notes search SQLite: {0}")]
    Sqlite(String),
    /// The file is no database that can be read here, or a connection may not
    /// read it. It is as it was.
    #[error("the notes index cannot be opened: {0}")]
    Refused(String),
    #[error("the notes index is damaged: {0}")]
    Damaged(String),
    /// Another connection has it for the moment.
    #[error("the notes index is busy: {0}")]
    Busy(String),
    #[error("notes search IO: {0}")]
    Io(String),
    #[error("notes search vector: {0}")]
    Vector(String),
    /// A bounded reader's time or bytes ran out ([`SearchIndex::open_bounded`],
    /// [`Meter`]).
    #[error("the search's time or bytes ran out before the notes index answered")]
    Bounds,
    /// A reader's index whose text is not stored as UTF-8: the lengths it
    /// stores are not those of what it hands over ([`Meter`]).
    #[error("the notes index stores its text as {0}, not UTF-8, so it is not read")]
    Encoding(String),
}
impl From<rusqlite::Error> for SearchIndexError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            // Only a bounded reader's progress handler interrupts a statement.
            Some(ErrorCode::OperationInterrupted) => Self::Bounds,
            Some(ErrorCode::NotADatabase | ErrorCode::AuthorizationForStatementDenied) => {
                Self::Refused(e.to_string())
            }
            Some(ErrorCode::DatabaseCorrupt) => Self::Damaged(e.to_string()),
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::Busy(e.to_string()),
            _ => Self::Sqlite(e.to_string()),
        }
    }
}

/// What becomes of an index that is there and cannot be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unreadable {
    /// It is made anew: on a device that keeps its data plain nothing but
    /// damage makes it so.
    #[default]
    MadeAnew,
    /// Nothing deletes it or makes it anew until somebody says so
    /// ([`SearchIndex::make_anew`]). One that is refused (another key or format,
    /// a connection that is not let in, no byte in it) stays to the byte, and
    /// nothing is made beside it. One that opens and is damaged further in is
    /// told as damaged; until then SQLite may have taken in the log beside it,
    /// as with any other.
    ///
    /// Whether a connection is let in is settled before the file is read at
    /// all, so none is let in to one part of it and not to another.
    Stays,
}

impl Unreadable {
    /// Whether the index that met `error` is made anew.
    fn gives_way(self, error: &rusqlite::Error) -> bool {
        // One that may not be read (`AuthorizationForStatementDenied`) is whole.
        self == Self::MadeAnew
            && matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
            )
    }
}

/// What a bounded reader may still be handed by the index, and what it was
/// handed. A value is admitted before it is extracted: a row's numbers
/// before the step that yields it, an id, a path or a vector by its stored
/// length (asked of SQLite without the value, which in a UTF-8 database is
/// the length handed over) before the value itself — so what is handed
/// over never passes what was left, and a row that would pass it ends the
/// read with [`SearchIndexError::Bounds`] without its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meter {
    pub left: u64,
    pub taken: u64,
}

impl Meter {
    pub fn new(left: u64) -> Self {
        Meter { left, taken: 0 }
    }

    fn unbounded() -> Self {
        Meter::new(u64::MAX)
    }

    /// Whether `bytes` more may be fetched; nothing is counted.
    fn admit(&self, bytes: u64) -> Result<(), SearchIndexError> {
        if bytes > self.left {
            return Err(SearchIndexError::Bounds);
        }
        Ok(())
    }

    /// Count `bytes` handed over; past what is left ends the read.
    fn take(&mut self, bytes: usize) -> Result<(), SearchIndexError> {
        let bytes = bytes as u64;
        self.taken += bytes;
        if bytes > self.left {
            self.left = 0;
            return Err(SearchIndexError::Bounds);
        }
        self.left -= bytes;
        Ok(())
    }

    /// Admit, then step `rows` for its next row, whose `numbers` are then
    /// counted as handed over.
    fn step<'r, 's>(
        &mut self,
        rows: &'r mut rusqlite::Rows<'s>,
        numbers: usize,
    ) -> Result<Option<&'r rusqlite::Row<'s>>, SearchIndexError> {
        self.admit(numbers as u64)?;
        let row = rows.next()?;
        if row.is_some() {
            self.take(numbers)?;
        }
        Ok(row)
    }

    /// The value `fetch` extracts, `length` admitted first, then the bytes
    /// it says it handed over counted: a value whose length passes what is
    /// left is never extracted.
    fn fetch<T>(
        &mut self,
        length: u64,
        fetch: impl FnOnce() -> rusqlite::Result<(T, usize)>,
    ) -> Result<T, SearchIndexError> {
        let fetch = || {
            #[cfg(test)]
            tests::EXTRACTED.with(|n| n.set(n.get() + 1));
            fetch()
        };
        self.admit(length)?;
        let (value, handed) = fetch()?;
        self.take(handed)?;
        Ok(value)
    }

    /// The text `fetch` extracts, by the length SQLite stores for it
    /// ([`Self::fetch`]).
    fn text(
        &mut self,
        length: Option<i64>,
        fetch: impl FnOnce() -> rusqlite::Result<String>,
    ) -> Result<String, SearchIndexError> {
        self.fetch(length.map_or(0, |n| n.max(0) as u64), || {
            fetch().map(|text| {
                let handed = text.len();
                (text, handed)
            })
        })
    }
}
impl From<std::io::Error> for SearchIndexError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

pub struct NoteDoc<'a> {
    pub id: &'a str,
    pub path: &'a str,
    pub title: &'a str,
    pub tags: &'a [String],
    pub fields: &'a BTreeMap<String, String>,
    pub body: &'a str,
    pub stat: Option<&'a str>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrubState {
    /// Existing vectors, free pages, and pre-scrub WAL frames are clean.
    Clean,
    /// Vector deletion and/or `VACUUM` failed (e.g. disk full or DB busy) and
    /// must be retried before advancing `user_version`.
    NeedsFullScrub,
    /// `DELETE FROM vectors` and `VACUUM` succeeded, while
    /// `PRAGMA wal_checkpoint(TRUNCATE)` hit `busy != 0`; retry on subsequent
    /// opens and writes until `busy == 0`.
    WalTruncatePending,
}

pub struct SearchIndex {
    pub(super) conn: Connection,
    scrub: ScrubState,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingChunk {
    pub rowid: i64,
    pub text_hash: String,
    pub embedding_text: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStats {
    pub notes: u32,
    pub chunks: u32,
    pub vectors: u32,
    pub model: Option<String>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkHit {
    pub note_id: String,
    pub ordinal: u32,
    pub chunk_rowid: i64,
    pub score: f32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchWhy {
    Words,
    Meaning,
    Both,
}
impl MatchWhy {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Words => "words",
            Self::Meaning => "meaning",
            Self::Both => "both",
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct NoteScore {
    pub note_id: String,
    pub ordinal: u32,
    pub chunk_rowid: i64,
    pub score: f32,
    pub why: MatchWhy,
}

const DDL: &str = "
CREATE TABLE IF NOT EXISTS meta(schema INTEGER, vault_id TEXT);
CREATE TABLE IF NOT EXISTS notes(id TEXT PRIMARY KEY, path TEXT, title TEXT, text_hash TEXT, stat TEXT);
CREATE TABLE IF NOT EXISTS chunks(rowid INTEGER PRIMARY KEY, note_id TEXT REFERENCES notes(id) ON DELETE CASCADE,
 ordinal INTEGER, heading TEXT, byte_start INTEGER, byte_end INTEGER, text TEXT, text_hash TEXT, UNIQUE(note_id, ordinal));
CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(title, text, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS silent(note_id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS vectors(chunk_rowid INTEGER PRIMARY KEY REFERENCES chunks(rowid) ON DELETE CASCADE, model TEXT, dim INTEGER, vec BLOB);
CREATE TABLE IF NOT EXISTS scrub_meta(key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TRIGGER IF NOT EXISTS chunks_delete_fts AFTER DELETE ON chunks BEGIN
 DELETE FROM chunks_fts WHERE rowid=old.rowid; END;
CREATE TRIGGER IF NOT EXISTS vectors_dirty_insert AFTER INSERT ON vectors BEGIN
 DELETE FROM scrub_meta WHERE key='vectors_dirty';
 INSERT INTO scrub_meta(key, value) VALUES('vectors_dirty', 1); END;
CREATE TRIGGER IF NOT EXISTS vectors_dirty_update AFTER UPDATE ON vectors BEGIN
 DELETE FROM scrub_meta WHERE key='vectors_dirty';
 INSERT INTO scrub_meta(key, value) VALUES('vectors_dirty', 1); END;
CREATE TRIGGER IF NOT EXISTS vectors_dirty_delete AFTER DELETE ON vectors BEGIN
 DELETE FROM scrub_meta WHERE key='vectors_dirty';
 INSERT INTO scrub_meta(key, value) VALUES('vectors_dirty', 1); END;";

impl SearchIndex {
    pub fn open(path: &Path, vault_id: &str) -> Result<Self, SearchIndexError> {
        Self::open_as(path, vault_id, Unreadable::default())
    }

    /// The index at `path` for its one writer, made when there is none or it
    /// is of another schema or vault. What cannot be read becomes what
    /// `unreadable` says; this alone deletes one by itself.
    pub fn open_as(
        path: &Path,
        vault_id: &str,
        unreadable: Unreadable,
    ) -> Result<Self, SearchIndexError> {
        Self::open_inner(path, vault_id, unreadable, true)
    }

    /// Internal opener for [`crate::derivation::Index`], which manages its own
    /// on-device/reconciled vector projections separately from Notes'
    /// `.keeper/search.db`. Still enables `PRAGMA secure_delete = ON`.
    pub(super) fn open_for_derivation(
        path: &Path,
        vault_id: &str,
    ) -> Result<Self, SearchIndexError> {
        Self::open_inner(path, vault_id, Unreadable::default(), false)
    }

    fn open_inner(
        path: &Path,
        vault_id: &str,
        unreadable: Unreadable,
        scrub_existing: bool,
    ) -> Result<Self, SearchIndexError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        if !path.exists() {
            return Self::fresh(path, vault_id, scrub_existing);
        }
        if unreadable == Unreadable::Stays {
            if std::fs::metadata(path)?.len() == 0 {
                return Err(SearchIndexError::Refused("it is empty".to_owned()));
            }
            readable(path, BUSY, &mut || false)?;
        }
        match existing(path, vault_id) {
            Ok(Some(conn)) => {
                let mut index = Self::initialize(conn, vault_id)?;
                if scrub_existing {
                    index.scrub_existing_vectors();
                }
                Ok(index)
            }
            Ok(None) => {
                tracing::warn!("discarding a notes search index of another schema or vault");
                Self::make_anew_inner(path, vault_id, scrub_existing)
            }
            Err(error) if unreadable.gives_way(&error) => {
                tracing::warn!("discarding a notes search index that cannot be read");
                Self::make_anew_inner(path, vault_id, scrub_existing)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The index made anew, whatever is there: for a person who said so.
    pub fn make_anew(path: &Path, vault_id: &str) -> Result<Self, SearchIndexError> {
        Self::make_anew_inner(path, vault_id, true)
    }

    fn make_anew_inner(
        path: &Path,
        vault_id: &str,
        mark_scrubbed: bool,
    ) -> Result<Self, SearchIndexError> {
        may_be_made(path)?;
        // The file goes first: where this breaks off none is there, and SQLite
        // takes in no log whose file is new.
        for suffix in SIDES {
            match std::fs::remove_file(beside(path, suffix)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into())
                }
                _ => {}
            }
        }
        Self::fresh(path, vault_id, mark_scrubbed)
    }

    /// The index at `path`, where none is.
    fn fresh(path: &Path, vault_id: &str, mark_scrubbed: bool) -> Result<Self, SearchIndexError> {
        let made = writer(path)
            .map_err(SearchIndexError::from)
            .and_then(|conn| Self::initialize(conn, vault_id));
        if mark_scrubbed {
            if let Ok(index) = &made {
                // If this fails, the next open runs a harmless one-time scrub.
                let _ = index
                    .conn
                    .pragma_update(None, "user_version", VECTORS_SCRUBBED);
            }
        }
        // Nothing came into it: an empty file would be taken for one that was
        // here.
        if made.is_err() && std::fs::metadata(path).is_ok_and(|file| file.len() == 0) {
            std::fs::remove_file(path)?;
        }
        made
    }

    /// Scrub previously stored vectors, free pages, and pre-scrub WAL frames
    /// from an existing Notes search index while preserving lexical FTS5 data.
    ///
    /// SQLite triggers on `vectors` set `scrub_meta.vectors_dirty = 1` whenever
    /// any build — including an older binary that leaves `user_version` alone
    /// and deletes with `secure_delete = OFF` — inserts, updates, or deletes a
    /// vector row, so reopening still runs a full `VACUUM` + WAL truncate.
    ///
    /// Failures during `VACUUM` (e.g. disk full or busy) log a warning and
    /// allow opening to proceed, leaving `user_version` unset so a later open
    /// or write retries. If `VACUUM` succeeds while a concurrent reader blocks
    /// `PRAGMA wal_checkpoint(TRUNCATE)` (`busy != 0`), `user_version` records
    /// [`SCRUB_WAL_PENDING`] and both subsequent opens and writes retry
    /// truncation until `busy == 0`.
    fn scrub_existing_vectors(&mut self) {
        let version = self
            .conn
            .query_row("PRAGMA user_version", [], whole)
            .unwrap_or(0);
        let has_vectors = self
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM vectors)", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap_or(true);
        let vectors_dirty = self
            .conn
            .query_row(
                "SELECT value FROM scrub_meta WHERE key='vectors_dirty'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_or(true, |value| value.unwrap_or(0) != 0);

        if !has_vectors && !vectors_dirty && version >= VECTORS_SCRUBBED {
            // Even when logical state is clean, an interrupted or rolled-back
            // older writer may have spilled vector pages into the WAL without
            // committing `vectors_dirty`. Attempt a non-blocking truncate and
            // fall back to persistent deferred retry if a reader holds the WAL.
            self.try_finish_wal_truncate(true);
            return;
        }
        if !has_vectors && !vectors_dirty && version == SCRUB_WAL_PENDING {
            self.scrub = ScrubState::WalTruncatePending;
            self.try_finish_wal_truncate(false);
            return;
        }
        self.run_full_scrub(has_vectors, vectors_dirty, version);
    }

    fn run_full_scrub(&mut self, has_vectors: bool, vectors_dirty: bool, version: i64) {
        if has_vectors || vectors_dirty || version != 0 {
            let cleared = self.conn.transaction().and_then(|tx| {
                if version != 0 {
                    tx.pragma_update(None, "user_version", 0)?;
                }
                if has_vectors {
                    tx.execute("DELETE FROM vectors", [])?;
                }
                // Clear `vectors_dirty` AFTER `DELETE FROM vectors` (which fires
                // `vectors_dirty_delete`). Because `user_version` is now 0, a
                // failed or interrupted `VACUUM` below still forces a full retry.
                tx.execute(
                    "INSERT OR REPLACE INTO scrub_meta(key, value) VALUES('vectors_dirty', 0)",
                    [],
                )?;
                tx.commit()
            });
            if let Err(error) = cleared {
                tracing::warn!(%error, "notes search vector scrub could not clear vectors; will retry");
                self.scrub = ScrubState::NeedsFullScrub;
                return;
            }
        }
        let began = Instant::now();
        if let Err(error) = self.conn.execute_batch("VACUUM") {
            tracing::warn!(%error, "notes search index VACUUM failed during vector scrub; will retry");
            self.scrub = ScrubState::NeedsFullScrub;
            return;
        }
        if let Err(error) = self
            .conn
            .pragma_update(None, "user_version", SCRUB_WAL_PENDING)
        {
            tracing::warn!(%error, "notes search index could not record pending WAL truncate; will retry");
            self.scrub = ScrubState::NeedsFullScrub;
            return;
        }
        let took = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(took, "notes search index vectors and free pages scrubbed");
        self.scrub = ScrubState::WalTruncatePending;
        self.try_finish_wal_truncate(false);
    }

    fn try_finish_wal_truncate(&mut self, already_scrubbed: bool) {
        // Non-blocking checkpoint so a concurrent reader never stalls opening
        // or writes for `BUSY`; any `busy != 0` result stays pending on disk.
        let _ = self.conn.busy_timeout(Duration::ZERO);
        let result = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], checkpoint_result);
        let _ = self.conn.busy_timeout(BUSY);

        match result {
            Ok((0, log, _)) if log <= 0 => {
                if already_scrubbed {
                    self.scrub = ScrubState::Clean;
                    return;
                }
                match self
                    .conn
                    .pragma_update(None, "user_version", VECTORS_SCRUBBED)
                {
                    Ok(()) => {
                        let _ = self.conn.busy_timeout(Duration::ZERO);
                        let _ = self.conn.query_row(
                            "PRAGMA wal_checkpoint(TRUNCATE)",
                            [],
                            checkpoint_result,
                        );
                        let _ = self.conn.busy_timeout(BUSY);
                        self.scrub = ScrubState::Clean;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "notes search index could not finalize scrubbed version; will retry");
                        self.scrub = ScrubState::WalTruncatePending;
                    }
                }
            }
            Ok((busy, log, checkpointed)) => {
                tracing::info!(
                    busy,
                    log,
                    checkpointed,
                    "notes search index WAL truncate deferred while reader holds snapshot"
                );
                if already_scrubbed {
                    let _ = self.conn.busy_timeout(Duration::ZERO);
                    let _ = self
                        .conn
                        .pragma_update(None, "user_version", SCRUB_WAL_PENDING);
                    let _ = self.conn.busy_timeout(BUSY);
                }
                self.scrub = ScrubState::WalTruncatePending;
            }
            Err(error) => {
                tracing::warn!(%error, "notes search index WAL truncate failed; will retry");
                if already_scrubbed {
                    let _ = self.conn.busy_timeout(Duration::ZERO);
                    let _ = self
                        .conn
                        .pragma_update(None, "user_version", SCRUB_WAL_PENDING);
                    let _ = self.conn.busy_timeout(BUSY);
                }
                self.scrub = ScrubState::WalTruncatePending;
            }
        }
    }

    fn retry_pending_scrub(&mut self) {
        if self.scrub != ScrubState::Clean {
            self.scrub_existing_vectors();
        }
    }

    pub(super) fn memory(vault_id: &str) -> Result<Self, SearchIndexError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA secure_delete=ON;",
        )?;
        Self::initialize(conn, vault_id)
    }

    fn initialize(mut conn: Connection, vault_id: &str) -> Result<Self, SearchIndexError> {
        let tx = conn.transaction()?;
        tx.execute_batch(DDL)?;
        tx.execute(
            "INSERT INTO meta(schema,vault_id) SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM meta)",
            params![SEARCH_SCHEMA, vault_id],
        )?;
        tx.commit()?;
        Ok(Self {
            conn,
            scrub: ScrubState::Clean,
        })
    }

    pub fn open_read_only(path: &Path) -> Result<Self, SearchIndexError> {
        Self::reader(path, BUSY, None::<fn() -> bool>)
    }

    /// [`Self::open_read_only`] for a reader with bounds: a lock is waited
    /// on at most `wait`, and every statement is interrupted — failing with
    /// [`SearchIndexError::Bounds`] — once `expired` says the time is up,
    /// asked every [`STEPS_PER_CHECK`] SQLite steps.
    pub fn open_bounded(
        path: &Path,
        wait: Duration,
        expired: impl FnMut() -> bool + Send + 'static,
    ) -> Result<Self, SearchIndexError> {
        Self::reader(path, wait, Some(expired))
    }

    fn reader(
        path: &Path,
        wait: Duration,
        expired: Option<impl FnMut() -> bool + Send + 'static>,
    ) -> Result<Self, SearchIndexError> {
        let (began, mut expired) = (Instant::now(), expired);
        readable(path, wait, &mut || {
            expired.as_mut().is_some_and(|over| over())
        })?;
        let mut conn = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(wait.saturating_sub(began.elapsed()))?;
        conn.progress_handler(STEPS_PER_CHECK, expired)?;
        // A value is admitted by the length SQLite stores for it, which is
        // the length of the UTF-8 handed over only where the text is stored
        // as UTF-8; an index stored otherwise is not read at all.
        let encoding: String = conn.query_row("PRAGMA encoding", [], |r| r.get(0))?;
        if encoding != "UTF-8" {
            return Err(SearchIndexError::Encoding(encoding));
        }
        // Ranking and snippet reads share one revision even if the reconciler
        // replaces a note between them. Dropping this fresh reader ends the snapshot.
        conn.execute_batch("BEGIN DEFERRED")?;
        Ok(Self {
            conn,
            scrub: ScrubState::Clean,
        })
    }

    pub fn replace_note(&mut self, doc: &NoteDoc<'_>) -> Result<bool, SearchIndexError> {
        let head = chunk::head_text(doc.title, doc.path, doc.tags, doc.fields);
        let hash = hash_parts(&[doc.title, doc.path, &head, doc.body]);
        let old: Option<String> = self
            .conn
            .query_row("SELECT text_hash FROM notes WHERE id=?1", [doc.id], |r| {
                r.get(0)
            })
            .optional()?;
        if old.as_deref() == Some(&hash) {
            self.conn.execute(
                "UPDATE notes SET stat=?2 WHERE id=?1 AND stat IS NOT ?2",
                params![doc.id, doc.stat],
            )?;
            self.retry_pending_scrub();
            return Ok(false);
        }
        let mut chunks = chunk::chunk_body(doc.body);
        chunks.insert(
            0,
            Chunk {
                ordinal: 0,
                heading: String::new(),
                byte_start: 0,
                byte_end: 0,
                text: head,
            },
        );
        let tx = self.conn.transaction()?;
        // Reuse by embedding-text identity, even when an earlier section moved.
        let saved = {
            let mut stmt = tx.prepare("SELECT c.text_hash,v.model,v.dim,v.vec FROM chunks c JOIN vectors v ON v.chunk_rowid=c.rowid WHERE c.note_id=?1")?;
            let rows = stmt.query_map([doc.id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (
                        r.get::<_, String>(1)?,
                        r.get::<_, usize>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ),
                ))
            })?;
            rows.collect::<Result<HashMap<_, _>, _>>()?
        };
        tx.execute("INSERT INTO notes(id,path,title,text_hash,stat) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET path=excluded.path,title=excluded.title,text_hash=excluded.text_hash,stat=excluded.stat", params![doc.id,doc.path,doc.title,hash,doc.stat])?;
        tx.execute("DELETE FROM chunks WHERE note_id=?1", [doc.id])?;
        for c in chunks {
            let text_hash = hash_parts(&[doc.title, &c.heading, &c.text]);
            let rowid = insert_chunk(&tx, doc.id, doc.title, &c, &text_hash)?;
            if let Some((model, dim, bytes)) = saved.get(&text_hash) {
                tx.execute(
                    "INSERT INTO vectors(chunk_rowid,model,dim,vec) VALUES(?1,?2,?3,?4)",
                    params![rowid, model, dim, bytes],
                )?;
            }
        }
        tx.commit()?;
        self.retry_pending_scrub();
        Ok(true)
    }

    pub fn remove_note(&mut self, note_id: &str) -> Result<(), SearchIndexError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM notes WHERE id=?1", [note_id])?;
        tx.commit()?;
        self.retry_pending_scrub();
        Ok(())
    }

    pub fn retain_notes(&mut self, ids: &HashSet<String>) -> Result<usize, SearchIndexError> {
        let removed = {
            let mut stmt = self.conn.prepare("SELECT id FROM notes")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|id| !ids.contains(id))
                .collect::<Vec<_>>()
        };
        let tx = self.conn.transaction()?;
        for id in &removed {
            tx.execute("DELETE FROM notes WHERE id=?1", [id])?;
        }
        tx.commit()?;
        self.retry_pending_scrub();
        Ok(removed.len())
    }
    pub fn note_stats(&self) -> Result<HashMap<String, String>, SearchIndexError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id,stat FROM notes WHERE stat IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn stats(&self) -> Result<IndexStats, SearchIndexError> {
        Ok(self.conn.query_row("SELECT (SELECT count(*) FROM notes),(SELECT count(*) FROM chunks WHERE note_id NOT IN (SELECT note_id FROM silent)),(SELECT count(*) FROM vectors),(SELECT model FROM vectors LIMIT 1)", [], |r| Ok(IndexStats { notes:r.get(0)?,chunks:r.get(1)?,vectors:r.get(2)?,model:r.get(3)? }))?)
    }

    pub fn chunk_text(&self, rowid: i64) -> Result<Option<String>, SearchIndexError> {
        Ok(self
            .conn
            .query_row("SELECT text FROM chunks WHERE rowid=?1", [rowid], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Each of `ids`' vault-relative path, for the notes the index holds:
    /// what a ranked hit names, for a reader that has no vault snapshot;
    /// each path's length, then the path, admitted by `meter` before it is
    /// fetched.
    pub fn paths_of(
        &self,
        ids: &[&str],
        meter: &mut Meter,
    ) -> Result<HashMap<String, String>, SearchIndexError> {
        let mut length = self
            .conn
            .prepare("SELECT octet_length(path) FROM notes WHERE id=?1")?;
        let mut path_of = self.conn.prepare("SELECT path FROM notes WHERE id=?1")?;
        let mut paths = HashMap::new();
        for id in ids {
            let mut rows = length.query([id])?;
            let Some(row) = meter.step(&mut rows, NUMBER)? else {
                continue;
            };
            let Some(bytes) = row.get::<_, Option<i64>>(0)? else {
                continue;
            };
            let path = meter.text(Some(bytes), || {
                path_of.query_row([id], |r| r.get::<_, String>(0))
            })?;
            paths.insert((*id).to_owned(), path);
        }
        Ok(paths)
    }

    pub fn query(&self, q: &str, limit: usize) -> Result<Vec<ChunkHit>, SearchIndexError> {
        self.query_within(q, limit, &mut Meter::unbounded())
    }

    /// [`Self::query`], each row read taken from `meter`.
    pub fn query_within(
        &self,
        q: &str,
        limit: usize,
        meter: &mut Meter,
    ) -> Result<Vec<ChunkHit>, SearchIndexError> {
        let Some((and, or)) = build_match(q) else {
            return Ok(Vec::new());
        };
        let found = self.run_match(&and, limit, meter)?;
        if found.is_empty() {
            if let Some(or) = or {
                return self.run_match(&or, limit, meter);
            }
        }
        Ok(found)
    }

    fn run_match(
        &self,
        expr: &str,
        limit: usize,
        meter: &mut Meter,
    ) -> Result<Vec<ChunkHit>, SearchIndexError> {
        let mut stmt = self.conn.prepare("WITH matches AS MATERIALIZED (SELECT c.note_id,c.ordinal,c.rowid,-bm25(chunks_fts,?2,1.0) AS score FROM chunks_fts JOIN chunks c ON c.rowid=chunks_fts.rowid WHERE chunks_fts MATCH ?1), ranked AS (SELECT *,ROW_NUMBER() OVER (PARTITION BY note_id ORDER BY score DESC,ordinal) AS n FROM matches) SELECT octet_length(note_id),ordinal,rowid,score FROM ranked WHERE n=1 ORDER BY 4 DESC,note_id LIMIT ?3")?;
        let mut id_of = self
            .conn
            .prepare("SELECT note_id FROM chunks WHERE rowid=?1")?;
        let mut rows = stmt.query(params![expr, TITLE_WEIGHT, limit])?;
        let mut hits = Vec::new();
        while hits.len() < limit {
            let Some(row) = meter.step(&mut rows, 4 * NUMBER)? else {
                break;
            };
            let chunk_rowid: i64 = row.get(2)?;
            let note_id = meter.text(row.get(0)?, || {
                id_of.query_row([chunk_rowid], |r| r.get::<_, String>(0))
            })?;
            hits.push(ChunkHit {
                note_id,
                ordinal: row.get(1)?,
                chunk_rowid,
                score: row.get(3)?,
            });
        }
        Ok(hits)
    }

    /// From now on the meaning of the notes `ids` is not read, and what was read
    /// of it goes: the drive leaves them out of it (D-60). Of any other it is.
    pub fn leave_meaning_out(&mut self, ids: &HashSet<&str>) -> Result<(), SearchIndexError> {
        let held = {
            let mut stmt = self.conn.prepare("SELECT note_id FROM silent")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<HashSet<_>, _>>()?
        };
        if held.len() == ids.len() && held.iter().all(|id| ids.contains(id.as_str())) {
            self.retry_pending_scrub();
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM silent", [])?;
        for id in ids {
            tx.execute("INSERT INTO silent(note_id) VALUES(?1)", [id])?;
        }
        tx.execute("DELETE FROM vectors WHERE chunk_rowid IN (SELECT c.rowid FROM chunks c JOIN silent s ON s.note_id=c.note_id)", [])?;
        tx.commit()?;
        self.retry_pending_scrub();
        Ok(())
    }

    pub fn chunks_without_vectors(
        &self,
        model: &str,
        limit: usize,
    ) -> Result<Vec<PendingChunk>, SearchIndexError> {
        let mut stmt = self.conn.prepare("SELECT c.rowid,n.title,c.heading,c.text,c.text_hash FROM chunks c JOIN notes n ON n.id=c.note_id WHERE c.note_id NOT IN (SELECT note_id FROM silent) AND NOT EXISTS(SELECT 1 FROM vectors v WHERE v.chunk_rowid=c.rowid AND v.model=?1) ORDER BY c.rowid LIMIT ?2")?;
        let rows = stmt.query_map(params![model, limit], |r| {
            let title: String = r.get(1)?;
            let c = Chunk {
                ordinal: 0,
                heading: r.get(2)?,
                byte_start: 0,
                byte_end: 0,
                text: r.get(3)?,
            };
            Ok(PendingChunk {
                rowid: r.get(0)?,
                text_hash: r.get(4)?,
                embedding_text: chunk::embedding_text(&title, &c),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn put_vectors(
        &mut self,
        model: &str,
        rows: &[(i64, String, Vec<f32>)],
    ) -> Result<usize, SearchIndexError> {
        let tx = self.conn.transaction()?;
        let mut stored = 0;
        for (rowid, hash, vector) in rows {
            let normalized = match normalize_vector(vector) {
                Ok(vector) => vector,
                Err(error) => {
                    tracing::warn!(%error, rowid, "skipping invalid notes search vector");
                    continue;
                }
            };
            let bytes: Vec<u8> = normalized.iter().flat_map(|x| x.to_le_bytes()).collect();
            stored += tx.execute("INSERT INTO vectors(chunk_rowid,model,dim,vec) SELECT rowid,?2,?3,?4 FROM chunks WHERE rowid=?1 AND text_hash=?5 AND note_id NOT IN (SELECT note_id FROM silent) ON CONFLICT(chunk_rowid) DO UPDATE SET model=excluded.model,dim=excluded.dim,vec=excluded.vec",params![rowid,model,normalized.len(),bytes,hash])?;
        }
        tx.commit()?;
        Ok(stored)
    }

    pub fn clear_vectors(&mut self) -> Result<(), SearchIndexError> {
        self.conn.execute("DELETE FROM vectors", [])?;
        self.retry_pending_scrub();
        Ok(())
    }

    pub fn cosine_top_k(
        &self,
        model: &str,
        query: &[f32],
        k: usize,
    ) -> Result<Vec<ChunkHit>, SearchIndexError> {
        self.cosine_top_k_within(model, query, k, &mut Meter::unbounded())
    }

    /// [`Self::cosine_top_k`], each row read admitted by `meter` before it
    /// is fetched: every vector stepped through, by its numbers, its blob
    /// where it is the query's width, and a kept candidate's id.
    pub fn cosine_top_k_within(
        &self,
        model: &str,
        query: &[f32],
        k: usize,
        meter: &mut Meter,
    ) -> Result<Vec<ChunkHit>, SearchIndexError> {
        self.cosine_candidates(model, query, k, meter, false)
    }

    pub(super) fn cosine_notes(
        &self,
        model: &str,
        query: &[f32],
        k: usize,
    ) -> Result<Vec<ChunkHit>, SearchIndexError> {
        self.cosine_candidates(model, query, k, &mut Meter::unbounded(), true)
    }

    fn cosine_candidates(
        &self,
        model: &str,
        query: &[f32],
        k: usize,
        meter: &mut Meter,
        distinct_notes: bool,
    ) -> Result<Vec<ChunkHit>, SearchIndexError> {
        if k == 0 {
            return Ok(Vec::new());
        }
        let query = normalize_vector(query)?;
        // Group occurrences for source ranking only. Keep the bounded
        // chunk reader's original scan and accounting unchanged.
        let sql = "SELECT c.rowid,c.ordinal,octet_length(c.note_id),octet_length(v.vec)
                   FROM vectors v JOIN chunks c ON c.rowid=v.chunk_rowid
                   WHERE v.model=?1 AND v.dim=?2";
        let grouped = format!("{sql} ORDER BY c.note_id,c.ordinal");
        let mut stmt = self
            .conn
            .prepare(if distinct_notes { &grouped } else { sql })?;
        let mut pending: Option<Candidate> = None;
        let mut vector_of = self
            .conn
            .prepare("SELECT vec FROM vectors WHERE chunk_rowid=?1")?;
        let mut id_of = self
            .conn
            .prepare("SELECT note_id FROM chunks WHERE rowid=?1")?;
        let mut rows = stmt.query(params![model, query.len()])?;
        let mut heap: BinaryHeap<Candidate> = BinaryHeap::new();
        let width = query.len() * 4;
        while let Some(row) = meter.step(&mut rows, 4 * NUMBER)? {
            let chunk_rowid: i64 = row.get(0)?;
            let stored: Option<i64> = row.get(3)?;
            if stored != Some(width as i64) {
                continue;
            }
            let (handed, score) = meter.fetch(width as u64, || {
                vector_of.query_row([chunk_rowid], |r| {
                    let bytes = r.get_ref(0)?.as_blob().map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Blob,
                            e.into(),
                        )
                    })?;
                    let score: f32 = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(&query)
                        .map(|(b, q)| f32::from_le_bytes(*b) * q)
                        .sum();
                    Ok(((bytes.len(), score), bytes.len()))
                })
            })?;
            if handed != width || !score.is_finite() {
                continue;
            }
            if heap.len() == k && heap.peek().is_some_and(|worst| score < worst.0.score) {
                continue;
            }
            let note_id = meter.text(row.get(2)?, || {
                id_of.query_row([chunk_rowid], |r| r.get::<_, String>(0))
            })?;
            let candidate = Candidate(ChunkHit {
                note_id,
                ordinal: row.get(1)?,
                chunk_rowid,
                score,
            });
            let candidate = if distinct_notes {
                if let Some(best) = pending.as_mut() {
                    if best.0.note_id == candidate.0.note_id {
                        if candidate < *best {
                            *best = candidate;
                        }
                        continue;
                    }
                }
                let Some(previous) = pending.replace(candidate) else {
                    continue;
                };
                previous
            } else {
                candidate
            };
            if heap.len() < k {
                heap.push(candidate);
            } else if heap.peek().is_some_and(|worst| candidate < *worst) {
                heap.pop();
                heap.push(candidate);
            }
        }
        if let Some(last) = pending {
            heap.push(last);
            if heap.len() > k {
                heap.pop();
            }
        }
        let mut hits: Vec<_> = heap.into_iter().map(|c| c.0).collect();
        hits.sort_by(hit_order);
        Ok(hits)
    }
}

/// Keep folded lexical content and the source range on the same row identity.
pub(super) fn insert_chunk(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    title: &str,
    c: &Chunk,
    text_hash: &str,
) -> rusqlite::Result<i64> {
    tx.execute("INSERT INTO chunks(note_id,ordinal,heading,byte_start,byte_end,text,text_hash) VALUES(?1,?2,?3,?4,?5,?6,?7)", params![id,c.ordinal,c.heading,c.byte_start,c.byte_end,c.text,text_hash])?;
    let rowid = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO chunks_fts(rowid,title,text) VALUES(?1,?2,?3)",
        params![
            rowid,
            search::fold_str(&format!("{} {}", title, c.heading)),
            search::fold_str(&c.text)
        ],
    )?;
    Ok(rowid)
}

/// Every connection to an index's file is opened here, and none has SQLite put
/// what it sorts into a file.
fn connect(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, flags)?;
    #[cfg(test)]
    let conn = tests::hooked(conn)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(conn)
}

fn writer(path: &Path) -> rusqlite::Result<Connection> {
    let conn = connect(path, OpenFlags::default())?;
    // Until it is known to be read, closing it leaves the log beside it alone.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.busy_timeout(BUSY)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // What is deleted is overwritten on page rather than merely unlinked.
    conn.pragma_update(None, "secure_delete", "ON")?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    Ok(conn)
}

/// The index that is there; `None` for one of another schema or vault, or that
/// was never finished.
fn existing(path: &Path, vault_id: &str) -> rusqlite::Result<Option<Connection>> {
    let conn = writer(path)?;
    let meta = conn
        .query_row("SELECT schema, vault_id FROM meta LIMIT 1", [], |r| {
            Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))
        })
        .optional();
    match meta {
        Ok(Some((SEARCH_SCHEMA, id))) if id == vault_id => Ok(Some(conn)),
        Ok(_) => Ok(None),
        Err(rusqlite::Error::SqliteFailure(_, Some(message)))
            if message == "no such table: meta" =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Whether the file is refused, told by its first page and without a trace: any
/// other connection may take in the log beside it, or make files of its own.
/// This one takes no lock and does not see the log, so only a refusal counts;
/// whatever it lets through is damage, if anything. And only one that lasts: it
/// may see a page that is being written. It is looked at again within `wait`,
/// and until `over` says that the time is up.
fn readable(
    path: &Path,
    wait: Duration,
    over: &mut dyn FnMut() -> bool,
) -> Result<(), SearchIndexError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let look = || {
        let looked = connect(&untouched(path), flags)
            .and_then(|conn| conn.query_row("PRAGMA schema_version", [], |_| Ok(())));
        match looked.map_err(SearchIndexError::from) {
            Err(error @ SearchIndexError::Refused(_)) => Err(error),
            _ => Ok(()),
        }
    };
    let (began, mut left) = (Instant::now(), LOOKS);
    loop {
        if over() {
            return Err(SearchIndexError::Bounds);
        }
        left -= 1;
        match look() {
            Err(_) if left > 0 && began.elapsed() + BETWEEN_LOOKS <= wait => {
                std::thread::sleep(BETWEEN_LOOKS);
            }
            looked => return looked,
        }
    }
}

/// The number a pragma column holds, which some builds of SQLite tell in words.
/// Every pragma that tells a number is read through this.
fn whole_at(row: &rusqlite::Row<'_>, col: usize) -> rusqlite::Result<i64> {
    match row.get(col)? {
        rusqlite::types::Value::Integer(number) => Ok(number),
        rusqlite::types::Value::Text(words) => words.trim().parse().map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                col,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        }),
        other => Err(rusqlite::Error::InvalidColumnType(
            col,
            "a number".to_owned(),
            other.data_type(),
        )),
    }
}

fn whole(row: &rusqlite::Row<'_>) -> rusqlite::Result<i64> {
    whole_at(row, 0)
}

fn checkpoint_result(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64)> {
    Ok((whole_at(row, 0)?, whole_at(row, 1)?, whole_at(row, 2)?))
}

/// `user_version` after `DELETE FROM vectors` and `VACUUM` succeeded while
/// `PRAGMA wal_checkpoint(TRUNCATE)` still had to wait for an active reader.
const SCRUB_WAL_PENDING: i64 = 1;
/// `user_version` once existing vectors, free pages, and pre-scrub WAL frames
/// have all been cleared.
const VECTORS_SCRUBBED: i64 = 2;

/// How long another process that writes is waited for.
const BUSY: Duration = Duration::from_secs(5);

/// How often a file that is refused is looked at, and the time between.
const LOOKS: u32 = 3;
const BETWEEN_LOOKS: Duration = Duration::from_millis(10);

/// `path` as SQLite opens a file that nobody changes: it neither locks it nor
/// looks for a log.
fn untouched(path: &Path) -> PathBuf {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = format!("/{}", path.to_string_lossy().replace('\\', "/")).into_bytes();
    let path = percent_encoding::percent_encode(&bytes, percent_encoding::NON_ALPHANUMERIC);
    format!("file:{}?immutable=1", path.to_string().replace("%2F", "/")).into()
}

/// What SQLite keeps an index in: the file itself and those beside it. Never an
/// adjacent user file or the enclosing .keeper directory.
const SIDES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// Asks, before anything goes, whether a connection is let in to a new file
/// here: while keeper's data is locked none is (`keeper-keyed`, D-118), and what
/// is there has to stay. The name asked for is never made.
fn may_be_made(path: &Path) -> Result<(), SearchIndexError> {
    match connect(&beside(path, "-new"), OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Err(error)
            if error.sqlite_error_code() == Some(ErrorCode::AuthorizationForStatementDenied) =>
        {
            Err(error.into())
        }
        _ => Ok(()),
    }
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

pub(super) fn hash_parts(parts: &[&str]) -> String {
    let mut hash = blake3::Hasher::new();
    for part in parts {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().to_hex().to_string()
}
fn normalize_vector(vector: &[f32]) -> Result<Vec<f32>, SearchIndexError> {
    let norm = vector
        .iter()
        .map(|x| f64::from(*x).powi(2))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return Err(SearchIndexError::Vector(
            "expected a finite nonzero vector".into(),
        ));
    }
    Ok(vector
        .iter()
        .map(|x| (f64::from(*x) / norm) as f32)
        .collect())
}
fn hit_order(a: &ChunkHit, b: &ChunkHit) -> Ordering {
    b.score
        .total_cmp(&a.score)
        .then_with(|| a.note_id.cmp(&b.note_id))
        .then_with(|| a.ordinal.cmp(&b.ordinal))
}
struct Candidate(ChunkHit);
impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        hit_order(&self.0, &other.0)
    }
}

pub fn build_match(q: &str) -> Option<(String, Option<String>)> {
    let mut terms: Vec<_> = q
        .split_whitespace()
        .map(search::fold_str)
        .filter(|s| s.chars().any(char::is_alphanumeric))
        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
        .collect();
    terms.last_mut()?.push('*');
    Some((
        terms.join(" AND "),
        (terms.len() > 1).then(|| terms.join(" OR ")),
    ))
}

fn normalized(hits: &[ChunkHit]) -> Vec<f32> {
    let min = hits.iter().map(|h| h.score).fold(f32::INFINITY, f32::min);
    let max = hits
        .iter()
        .map(|h| h.score)
        .fold(f32::NEG_INFINITY, f32::max);
    hits.iter()
        .map(|h| {
            if max == min {
                1.0
            } else {
                (h.score - min) / (max - min)
            }
        })
        .collect()
}
fn collapse(rows: impl IntoIterator<Item = NoteScore>) -> Vec<NoteScore> {
    let mut best: HashMap<String, NoteScore> = HashMap::new();
    for row in rows {
        match best.entry(row.note_id.clone()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(row);
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let old = entry.get();
                if tier(row.why) > tier(old.why)
                    || (tier(row.why) == tier(old.why)
                        && (row.score > old.score
                            || (row.score == old.score && row.ordinal < old.ordinal)))
                {
                    entry.insert(row);
                }
            }
        }
    }
    let mut rows: Vec<_> = best.into_values().collect();
    rows.sort_by(|a, b| {
        tier(b.why)
            .cmp(&tier(a.why))
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });
    rows
}
fn tier(why: MatchWhy) -> u8 {
    match why {
        MatchWhy::Both => 2,
        MatchWhy::Words => 1,
        MatchWhy::Meaning => 0,
    }
}
pub fn lexical_only(lex: &[ChunkHit]) -> Vec<NoteScore> {
    collapse(lex.iter().zip(normalized(lex)).map(|(h, score)| NoteScore {
        note_id: h.note_id.clone(),
        ordinal: h.ordinal,
        chunk_rowid: h.chunk_rowid,
        score,
        why: MatchWhy::Words,
    }))
}
pub fn fuse(lex: &[ChunkHit], vec: &[ChunkHit]) -> Vec<NoteScore> {
    if vec.is_empty() {
        return lexical_only(lex);
    }
    let mut rows: HashMap<i64, NoteScore> = lex
        .iter()
        .zip(normalized(lex))
        .map(|(h, s)| {
            (
                h.chunk_rowid,
                NoteScore {
                    note_id: h.note_id.clone(),
                    ordinal: h.ordinal,
                    chunk_rowid: h.chunk_rowid,
                    score: LEX_WEIGHT * s,
                    why: MatchWhy::Words,
                },
            )
        })
        .collect();
    for (h, s) in vec.iter().zip(normalized(vec)) {
        if let Some(row) = rows.get_mut(&h.chunk_rowid) {
            row.score += VEC_WEIGHT * s + OVERLAP_BONUS;
            row.why = MatchWhy::Both;
        } else if h.score >= MIN_MEANING_COSINE && VEC_WEIGHT * s >= MIN_HYBRID_SCORE {
            rows.insert(
                h.chunk_rowid,
                NoteScore {
                    note_id: h.note_id.clone(),
                    ordinal: h.ordinal,
                    chunk_rowid: h.chunk_rowid,
                    score: VEC_WEIGHT * s,
                    why: MatchWhy::Meaning,
                },
            );
        }
    }
    collapse(rows.into_values())
}

pub fn marks(text: &str, q: &str) -> Vec<(usize, usize)> {
    let mut ranges: Vec<_> = q
        .split_whitespace()
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .flat_map(|term| search::find_spans(text, term, 64))
        .collect();
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

pub fn utf16_ranges(text: &str, byte_ranges: &[(usize, usize)]) -> Vec<[u32; 2]> {
    let mut events: Vec<_> = byte_ranges
        .iter()
        .enumerate()
        .flat_map(|(i, &(s, e))| [(s.min(text.len()), i, 0), (e.min(text.len()), i, 1)])
        .collect();
    events.sort_unstable();
    let mut result = vec![[0, 0]; byte_ranges.len()];
    let mut chars = text.char_indices().peekable();
    let mut units = 0;
    for (offset, i, side) in events {
        while let Some(&(at, c)) = chars.peek() {
            if at + c.len_utf8() > offset {
                break;
            }
            units += c.len_utf16() as u32;
            chars.next();
        }
        result[i][side] = units
            + if side == 1 {
                chars
                    .peek()
                    .filter(|(at, _)| *at < offset)
                    .map_or(0, |(_, c)| c.len_utf16() as u32)
            } else {
                0
            };
    }
    result
}

pub fn excerpt(
    text: &str,
    byte_ranges: &[(usize, usize)],
    budget: usize,
) -> (String, Vec<(usize, usize)>) {
    if budget == 0 {
        return (String::new(), Vec::new());
    }
    let count = text.chars().count();
    let anchor = byte_ranges.first().map_or(0, |(s, _)| {
        text[..text.floor_char_boundary((*s).min(text.len()))]
            .chars()
            .count()
    });
    let start = anchor
        .saturating_sub(budget / 3)
        .min(count.saturating_sub(budget));
    let end = (start + budget).min(count);
    let lo = text
        .char_indices()
        .nth(start)
        .map_or(text.len(), |(i, _)| i);
    let hi = text.char_indices().nth(end).map_or(text.len(), |(i, _)| i);
    let mut out = String::new();
    if lo > 0 {
        out.push('…');
    }
    let prefix = out.len();
    out.push_str(&text[lo..hi]);
    if hi < text.len() {
        out.push('…');
    }
    let ranges = byte_ranges
        .iter()
        .filter_map(|&(s, e)| {
            let s = s.max(lo);
            let e = e.min(hi);
            (s < e).then(|| (s - lo + prefix, e - lo + prefix))
        })
        .collect();
    (out, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthContext, Authorization};
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering},
        Arc, Mutex,
    };

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "keeper-notes-search-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
                NEXT.fetch_add(1, AtomicOrdering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("scratch directory");
            Self(dir)
        }
        fn path(&self) -> PathBuf {
            self.0.join(SEARCH_DB_FILE)
        }
        fn index(&self) -> SearchIndex {
            SearchIndex::open(&self.path(), "vault").expect("index")
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn add(index: &mut SearchIndex, id: &str, body: &str) {
        index
            .replace_note(&NoteDoc {
                id,
                path: id,
                title: "Untitled",
                tags: &[],
                fields: &BTreeMap::new(),
                body,
                stat: None,
            })
            .expect("replace");
    }
    fn hit(id: &str, row: i64, score: f32) -> ChunkHit {
        ChunkHit {
            note_id: id.into(),
            ordinal: 1,
            chunk_rowid: row,
            score,
        }
    }
    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 0.00001, "{a} != {b}");
    }

    #[test]
    fn corrupt_and_missing_meta_recreate() {
        let scratch = Scratch::new();
        std::fs::write(scratch.path(), b"not a sqlite database").expect("corrupt");
        let mut index = scratch.index();
        add(&mut index, "old", "needle");
        index
            .conn
            .execute("DROP TABLE meta", [])
            .expect("missing meta");
        drop(index);
        let mut index = scratch.index();
        assert_eq!(index.stats().expect("empty").notes, 0);
        add(&mut index, "new", "needle");
        assert_eq!(index.query("needle", 10).expect("usable")[0].note_id, "new");
    }

    /// The files whose connections may read nothing, while that is so.
    static SHUT: Mutex<Vec<(PathBuf, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

    pub(super) fn hooked(mut conn: Connection) -> rusqlite::Result<Connection> {
        let path = conn.path().map(PathBuf::from).unwrap_or_default();
        let shut = SHUT.lock().expect("shut");
        if let Some((_, shut)) = shut.iter().find(|(of, _)| *of == path) {
            let shut = Arc::clone(shut);
            conn.authorizer(Some(move |_: AuthContext<'_>| {
                match shut.load(AtomicOrdering::SeqCst) {
                    true => Authorization::Deny,
                    false => Authorization::Allow,
                }
            }))?;
        }
        Ok(conn)
    }

    /// Every file of the index, by its name.
    fn files(scratch: &Scratch) -> BTreeMap<String, String> {
        std::fs::read_dir(&scratch.0)
            .expect("directory")
            .map(|file| {
                let file = file.expect("file");
                let bytes = std::fs::read(file.path()).expect("bytes");
                let name = file.file_name().to_string_lossy().into_owned();
                (name, blake3::hash(&bytes).to_hex().to_string())
            })
            .collect()
    }

    /// Leaves the index as a process that was killed does: what it wrote last
    /// is in the log alone.
    fn killed(scratch: &Scratch) {
        let mut index = scratch.index();
        add(&mut index, "a", "needle");
        let sides = ["", "-wal", "-shm"].map(|suffix| beside(&scratch.path(), suffix));
        let bytes = sides
            .each_ref()
            .map(|side| std::fs::read(side).expect("a file"));
        let has = |bytes: &[u8]| bytes.windows(6).any(|part| part == b"needle");
        assert!(!has(&bytes[0]) && has(&bytes[1]), "in the log alone");
        drop(index);
        for (side, bytes) in sides.iter().zip(bytes) {
            std::fs::write(side, bytes).expect("as it was");
        }
    }

    fn strictly(scratch: &Scratch) -> Result<SearchIndex, SearchIndexError> {
        SearchIndex::open_as(&scratch.path(), "vault", Unreadable::Stays)
    }

    /// What SQLite takes for the journal of a write that broke off, and would
    /// put back into the file beside it: one page of zeros.
    fn journal() -> Vec<u8> {
        let mut journal = vec![0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
        // One page, no salt, a file of five, sectors of 512 bytes, pages of 4096.
        for number in [1_u32, 0, 5, 512, 4096] {
            journal.extend(number.to_be_bytes());
        }
        journal.resize(512, 0);
        journal.extend(1_u32.to_be_bytes());
        journal.resize(journal.len() + 4096 + 4, 0);
        journal
    }

    /// Whatever is there that is no index stays to the byte, with the log
    /// beside it, and nothing is made beside it, until somebody says that it
    /// goes. On a device that keeps its data plain it is made anew.
    #[test]
    fn what_cannot_be_opened_stays_where_it_is_to() {
        let noise = blake3::Hasher::new().update(b"noise").finalize_xof();
        let noise = |length: usize| {
            let mut bytes = vec![0; length];
            noise.clone().fill(&mut bytes);
            bytes
        };
        let foreign = [&b"Some other format 1\0"[..], &noise(20_000)].concat();
        let cut = [&b"SQLite format 3\0"[..], &noise(20_000)].concat();
        for bytes in [noise(20_000), foreign, cut] {
            for left in [0, 1, 2] {
                let scratch = Scratch::new();
                match left {
                    1 => std::fs::write(beside(&scratch.path(), "-journal"), journal())
                        .expect("a journal"),
                    2 => killed(&scratch),
                    _ => {}
                }
                std::fs::write(scratch.path(), &bytes).expect("the file");
                let before = files(&scratch);
                assert_eq!(before.len(), 1 + left);
                assert!(matches!(
                    strictly(&scratch),
                    Err(SearchIndexError::Refused(_))
                ));
                assert!(matches!(
                    SearchIndex::open_read_only(&scratch.path()),
                    Err(SearchIndexError::Refused(_))
                ));
                assert_eq!(files(&scratch), before);
                if left == 2 {
                    let index = SearchIndex::make_anew(&scratch.path(), "vault").expect("anew");
                    assert_eq!(index.stats().expect("stats").notes, 0);
                    let names = ["", "-shm", "-wal"].map(|side| format!("{SEARCH_DB_FILE}{side}"));
                    assert!(files(&scratch).into_keys().eq(names), "and nothing else");
                } else {
                    assert_eq!(scratch.index().stats().expect("stats").notes, 0);
                }
            }
        }
        let scratch = Scratch::new();
        std::fs::write(scratch.path(), b"").expect("empty");
        assert!(matches!(
            strictly(&scratch),
            Err(SearchIndexError::Refused(_))
        ));
        assert_eq!(std::fs::read(scratch.path()).expect("bytes"), b"");
        assert_eq!(files(&scratch).len(), 1);
    }

    /// Damage past the first page is told as that, and stays too.
    #[test]
    fn a_damaged_index_stays_where_it_is_to() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", &"needle ".repeat(10_000));
        drop(index);
        let mut bytes = std::fs::read(scratch.path()).expect("bytes");
        bytes[4096..].fill(0xA5);
        std::fs::write(scratch.path(), &bytes).expect("damage");
        assert!(matches!(
            strictly(&scratch),
            Err(SearchIndexError::Damaged(_))
        ));
        assert!(std::fs::read(scratch.path()).expect("bytes") == bytes);
        assert_eq!(scratch.index().stats().expect("stats").notes, 0);
    }

    /// The first page is an index's, and what it says of the tables is not,
    /// with a log beside it: that is damage. Nothing is deleted.
    #[test]
    fn a_damaged_list_of_tables_beside_a_log_is_told_and_stays() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "needle");
        drop(index);
        let mut main = std::fs::read(scratch.path()).expect("bytes");
        let index = scratch.index();
        index
            .conn
            .execute("INSERT INTO silent(note_id) VALUES('a')", [])
            .expect("into the log");
        let log = std::fs::read(beside(&scratch.path(), "-wal")).expect("a log");
        assert!(!log.is_empty());
        drop(index);
        main[100..4096].fill(0xA5);
        std::fs::write(scratch.path(), &main).expect("the damage");
        std::fs::write(beside(&scratch.path(), "-wal"), log).expect("as it was");
        assert!(matches!(
            strictly(&scratch),
            Err(SearchIndexError::Damaged(_))
        ));
        let left = std::fs::read(scratch.path()).expect("it is here");
        assert!(left[100..4096] == main[100..4096], "it is the one that was");
    }

    /// Where making one anew broke off after the file went, what is left beside
    /// it is nothing to the one that is made next.
    #[test]
    fn a_log_whose_file_went_is_not_taken_in() {
        for unreadable in [Unreadable::MadeAnew, Unreadable::Stays] {
            let scratch = Scratch::new();
            killed(&scratch);
            std::fs::write(beside(&scratch.path(), "-journal"), journal()).expect("a journal");
            std::fs::remove_file(scratch.path()).expect("the first step");
            let index = SearchIndex::open_as(&scratch.path(), "vault", unreadable).expect("new");
            assert_eq!(index.stats().expect("stats").notes, 0);
            let check = index
                .conn
                .query_row("PRAGMA integrity_check", [], |r| r.get(0));
            assert_eq!(check, Ok("ok".to_owned()));
            for side in ["", "-wal"] {
                let bytes = std::fs::read(beside(&scratch.path(), side)).expect("a file");
                assert!(!bytes.windows(6).any(|part| part == b"needle"));
            }
        }
    }

    /// One that another has for itself is busy, and neither damaged nor refused.
    #[test]
    fn an_index_another_has_for_itself_is_busy() {
        let scratch = Scratch::new();
        drop(scratch.index());
        let other = Connection::open(scratch.path()).expect("the file");
        other
            .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN IMMEDIATE; DELETE FROM silent;")
            .expect("held");
        let asked = SearchIndex::open_bounded(&scratch.path(), Duration::ZERO, || false)
            .and_then(|index| index.query("needle", 10));
        assert!(matches!(asked, Err(SearchIndexError::Busy(_))), "{asked:?}");
        drop(other);
        SearchIndex::open_read_only(&scratch.path()).expect("free again");
    }

    /// The looks before the opening count in the reader's time.
    #[test]
    fn a_file_that_is_refused_is_looked_at_no_longer_than_the_reader_has() {
        let scratch = Scratch::new();
        std::fs::write(scratch.path(), [7; 9_000]).expect("no index");
        let asked = |wait, most: u32| {
            let asks = Arc::new(AtomicU64::new(0));
            let counted = Arc::clone(&asks);
            let over = move || counted.fetch_add(1, AtomicOrdering::SeqCst) + 1 >= u64::from(most);
            let refused = SearchIndex::open_bounded(&scratch.path(), wait, over).err();
            (refused, asks.load(AtomicOrdering::SeqCst))
        };
        let (long, never) = (Duration::from_secs(5), 1_000);
        assert!(matches!(
            asked(long, never),
            (Some(SearchIndexError::Refused(_)), 3)
        ));
        assert!(matches!(
            asked(Duration::ZERO, never),
            (Some(SearchIndexError::Refused(_)), 1)
        ));
        assert!(matches!(
            asked(long, 2),
            (Some(SearchIndexError::Bounds), 2)
        ));
    }

    /// The look before the opening does not see the log; the opening does.
    #[test]
    fn what_is_in_the_log_alone_is_found() {
        let scratch = Scratch::new();
        killed(&scratch);
        std::fs::remove_file(beside(&scratch.path(), "-shm")).expect("as after a restart");
        let index = strictly(&scratch).expect("index");
        assert_eq!(index.query("needle", 10).expect("words").len(), 1);
    }

    /// Of another schema or vault is no failure: it is made anew all the same.
    #[test]
    fn an_index_of_another_vault_is_made_anew_all_the_same() {
        let scratch = Scratch::new();
        killed(&scratch);
        let index = SearchIndex::open_as(&scratch.path(), "other", Unreadable::Stays);
        assert_eq!(index.expect("index").stats().expect("stats").notes, 0);
    }

    /// A connection that is not let in says nothing of the file, whoever holds
    /// it; and one that cannot be made leaves no empty file behind.
    #[test]
    fn one_that_may_not_be_read_is_never_made_anew() {
        for unreadable in [Unreadable::MadeAnew, Unreadable::Stays] {
            let scratch = Scratch::new();
            killed(&scratch);
            let before = files(&scratch);
            let path = scratch.0.canonicalize().expect("directory");
            let shut = Arc::new(AtomicBool::new(true));
            let hook = (path.join(SEARCH_DB_FILE), Arc::clone(&shut));
            SHUT.lock().expect("shut").push(hook);
            let open = || SearchIndex::open_as(&scratch.path(), "vault", unreadable);
            assert!(matches!(open(), Err(SearchIndexError::Refused(_))));
            assert_eq!(files(&scratch), before);
            shut.store(false, AtomicOrdering::SeqCst);
            let index = open().expect("let in");
            assert_eq!(index.query("needle", 10).expect("words").len(), 1);
            drop(index);
            shut.store(true, AtomicOrdering::SeqCst);
            let anew = SearchIndex::make_anew(&scratch.path(), "vault");
            assert!(matches!(anew, Err(SearchIndexError::Refused(_))));
            assert!(files(&scratch).is_empty());
            shut.store(false, AtomicOrdering::SeqCst);
            open().expect("a new one");
        }
    }

    /// The files SQLite makes for itself while `work` goes on, as this process
    /// has them open: they have no name in any directory. On Linux alone, where
    /// a process can see its own.
    #[cfg(target_os = "linux")]
    fn files_of_its_own(work: impl FnOnce()) -> HashSet<PathBuf> {
        let started = Arc::new(AtomicBool::new(false));
        let ready = Arc::clone(&started);
        let done = Arc::new(AtomicBool::new(false));
        let watching = Arc::clone(&done);
        let watch = std::thread::spawn(move || {
            let (mut looks, mut seen) = (0, HashSet::new());
            ready.store(true, AtomicOrdering::Release);
            loop {
                let open = std::fs::read_dir("/proc/self/fd").expect("the open files");
                let files = open.flatten().filter_map(|fd| fd.path().read_link().ok());
                seen.extend(files.filter(|file| {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    // `#` and a number where the system makes one without a name.
                    name.starts_with("etilqs_")
                        || name.starts_with('#') && name.ends_with(" (deleted)")
                }));
                looks += 1;
                if watching.load(AtomicOrdering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            (looks, seen)
        });
        while !started.load(AtomicOrdering::Acquire) {
            std::thread::yield_now();
        }
        work();
        done.store(true, AtomicOrdering::SeqCst);
        let (looks, seen) = watch.join().expect("the watch");
        assert!(looks > 0, "{looks}");
        seen
    }

    /// No connection has SQLite put anything into a file of its own, though it
    /// would sort more than it keeps in memory otherwise. Elsewhere than on Linux
    /// `every_connection_keeps_what_it_sorts_in_memory` is all there is.
    #[cfg(target_os = "linux")]
    #[test]
    fn nothing_is_put_into_other_files() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        let seen = files_of_its_own(|| add(&mut index, "a", &"# One\nneedle\n".repeat(500)));
        assert_eq!(seen, HashSet::new());
        index
            .conn
            .execute_batch(
                "CREATE TEMP TABLE n AS WITH RECURSIVE n (n) AS
                   (SELECT 1000 UNION ALL SELECT n + 1 FROM n WHERE n < 60000) SELECT n FROM n;
                 INSERT INTO notes SELECT printf('%0200d', n), 'p', 't', 'h', 's' FROM n;
                 INSERT INTO chunks SELECT n, printf('%0200d', n), 1, '', 0, 6, 'needle', 'x' FROM n;
                 INSERT INTO chunks_fts (rowid, title, text) SELECT n, '', 'needle' FROM n;",
            )
            .expect("many notes");
        let reader = SearchIndex::open_read_only(&scratch.path()).expect("reader");
        for index in [&index, &reader] {
            let ask = || {
                let hits = index.query("needle", LEXICAL_POOL).expect("words");
                assert_eq!(hits.len(), LEXICAL_POOL);
            };
            assert_eq!(files_of_its_own(ask), HashSet::new());
        }
        // The watch itself: it sees one where there is one.
        let file = "PRAGMA temp_store = FILE; VACUUM";
        let seen = files_of_its_own(|| index.conn.execute_batch(file).expect("written anew"));
        assert_ne!(seen, HashSet::new());
    }

    /// Every connection to a file is opened in one place, whose temporary tables
    /// are in memory; and whatever a connection is for, they are there still.
    #[test]
    fn every_connection_keeps_what_it_sorts_in_memory() {
        let of = |index: Result<SearchIndex, SearchIndexError>| {
            let conn = index.expect("index").conn;
            let of = conn.query_row("PRAGMA temp_store", [], |row| row.get::<_, i64>(0));
            assert_eq!(of, Ok(2));
        };
        let scratch = Scratch::new();
        let path = scratch.path();
        of(SearchIndex::open(&path, "vault"));
        of(strictly(&scratch));
        of(SearchIndex::make_anew(&path, "vault"));
        of(SearchIndex::open_read_only(&path));
        of(SearchIndex::open_bounded(&path, Duration::ZERO, || false));
        of(SearchIndex::memory("vault"));
        let ours = ours();
        assert_eq!(ours.matches("Connection::open").count(), 2);
        assert_eq!(ours.matches("Connection::open_in_memory").count(), 1);
    }

    /// This file without its tests.
    fn ours() -> &'static str {
        let (ours, _) = include_str!("search_index.rs")
            .split_once("\n#[cfg(test)]\nmod tests {")
            .expect("the tests");
        ours
    }

    /// The one pragma whose answer is read is told in words by every build of
    /// SQLite. One that tells a number may not be: it is read as either then.
    #[test]
    fn no_pragma_that_tells_a_number_is_read_as_one() {
        let read = ours()
            .split("\n}")
            .flat_map(|item| item.split(';'))
            .filter(|statement| {
                ["PRAGMA ", "pragma_query", ".pragma("]
                    .iter()
                    .any(|by| statement.contains(by))
                    && [".get(", ".get::<", ".get_ref("]
                        .iter()
                        .any(|by| statement.contains(by))
            });
        let read: Vec<_> = read.collect();
        assert!(
            matches!(read[..], [one] if one.contains("let encoding: String")),
            "{read:?}"
        );
    }

    #[test]
    fn lexical_limit_counts_notes_not_sections() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(
            &mut index,
            "many",
            "# A\nneedle\n# B\nneedle\n# C\nneedle\n# D\nneedle\n# E\nneedle",
        );
        add(
            &mut index,
            "other",
            &format!("needle {}", "padding ".repeat(100)),
        );
        let hits = index.query("needle", 2).expect("rank");
        assert_eq!(
            hits.iter()
                .map(|h| h.note_id.as_str())
                .collect::<HashSet<_>>(),
            HashSet::from(["many", "other"])
        );
    }

    /// E02-REQ-23, E02-REQ-24: a note the drive leaves out of the meaning is found
    /// by its words, has no vector and is given to no model, until it is let in.
    #[test]
    fn a_note_left_out_of_the_meaning_keeps_its_words_alone() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "out", "needle in here");
        add(&mut index, "in", "needle in there");
        let vectors = |index: &mut SearchIndex| {
            let pending = index.chunks_without_vectors("m", 10).expect("pending");
            let rows: Vec<_> = pending
                .into_iter()
                .map(|chunk| (chunk.rowid, chunk.text_hash, vec![1.0, 0.0]))
                .collect();
            let stored = index.put_vectors("m", &rows).expect("stored");
            (rows, stored)
        };
        let (rows, all) = vectors(&mut index);
        assert_eq!(all, index.stats().expect("stats").chunks as usize);
        index
            .leave_meaning_out(&HashSet::from(["out"]))
            .expect("left out");
        let stats = index.stats().expect("stats");
        assert_eq!((stats.chunks, stats.vectors), (2, 2), "of the other one");
        assert!(index
            .chunks_without_vectors("m", 10)
            .expect("pending")
            .is_empty());
        assert_eq!(index.query("needle", 10).expect("words").len(), 2);
        let near = index.cosine_top_k("m", &[1.0, 0.0], 10).expect("nearest");
        assert!(near.iter().all(|hit| hit.note_id == "in"));
        // What was on its way as it was left out is not kept, nor an edit's.
        assert_eq!(index.put_vectors("m", &rows).expect("stored"), 2);
        add(&mut index, "out", "another needle");
        assert_eq!(vectors(&mut index).1, 0);
        // Existing vectors are scrubbed on reopen while the silent rule holds,
        // and ends with the rule.
        drop(index);
        let mut index = scratch.index();
        assert_eq!(index.stats().expect("stats").vectors, 0);
        // Only "in" (2 chunks) is eligible; "out" remains silent across reopen.
        assert_eq!(vectors(&mut index).1, 2);
        let near = index.cosine_top_k("m", &[1.0, 0.0], 10).expect("nearest");
        assert!(near.iter().all(|hit| hit.note_id == "in"));
        index.leave_meaning_out(&HashSet::new()).expect("let in");
        assert_eq!(vectors(&mut index).1, 2);
    }

    /// Count how many times `needle` occurs across the index's `.db`, `-wal`,
    /// and `-shm` files on disk.
    fn occurrences_on_disk(scratch: &Scratch, needle: &[u8]) -> (usize, usize, usize) {
        let count = |suffix: &str| {
            let Ok(bytes) = std::fs::read(beside(&scratch.path(), suffix)) else {
                return 0;
            };
            bytes.windows(needle.len()).filter(|w| *w == needle).count()
        };
        (count(""), count("-wal"), count("-shm"))
    }

    fn distinctive_vector(seed: usize) -> Vec<f32> {
        // 1536-dim (6144 bytes > 4096-byte page) so SQLite allocates overflow
        // pages that become freelist pages on pre-`secure_delete` deletion.
        (0..1536)
            .map(|i| (((i * 13 + seed * 37) % 101) as f32) - 50.0)
            .collect()
    }

    fn stored_vector_bytes(index: &SearchIndex, note_id: &str) -> Vec<u8> {
        index
            .conn
            .query_row(
                "SELECT v.vec FROM vectors v JOIN chunks c ON c.rowid=v.chunk_rowid \
                 WHERE c.note_id=?1 LIMIT 1",
                [note_id],
                |r| r.get(0),
            )
            .expect("stored vector blob")
    }

    /// Reopening an existing search index scrubs all stored vectors, free pages
    /// left behind by pre-`secure_delete` deletions, and `-wal`/`-shm`, while
    /// keeping FTS5 word search intact and enabling `PRAGMA secure_delete = ON`.
    #[test]
    fn reopen_scrubs_existing_vectors_free_pages_and_wal_while_keeping_fts() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "kept-a", "Harbour lighthouse in Gdansk");
        add(&mut index, "kept-b", "Sourdough starter recipe");
        add(
            &mut index,
            "deleted-c",
            "Private draft deleted before scrub",
        );

        let pending = index.chunks_without_vectors("m", 50).expect("pending");
        let rows: Vec<_> = pending
            .iter()
            .enumerate()
            .map(|(i, c)| (c.rowid, c.text_hash.clone(), distinctive_vector(i + 1)))
            .collect();
        index.put_vectors("m", &rows).expect("vectors");

        let vec_a = stored_vector_bytes(&index, "kept-a");
        let vec_b = stored_vector_bytes(&index, "kept-b");
        let vec_c = stored_vector_bytes(&index, "deleted-c");
        // Scan a 1 KiB interior slice (past SQLite's 4-byte freeblock/freelist
        // header and spanning inside overflow-page payload) so even partial
        // fragments on free pages or WAL frames are detected.
        let frag_a = &vec_a[256..1280];
        let frag_b = &vec_b[256..1280];
        let frag_c = &vec_c[256..1280];
        let overflow_c = &vec_c[4200..5224];

        // Simulate a legacy pre-scrub database: deleted vectors sitting on free
        // pages (`secure_delete = OFF`) and `user_version = 0`.
        index
            .conn
            .execute_batch(
                "PRAGMA secure_delete = OFF; PRAGMA user_version = 0; \
                 DELETE FROM notes WHERE id = 'deleted-c';",
            )
            .expect("legacy state");
        drop(index);

        // Before reopen, live and free-page vector bytes are present on disk.
        let before_a = occurrences_on_disk(&scratch, frag_a);
        let before_b = occurrences_on_disk(&scratch, frag_b);
        let before_c = occurrences_on_disk(&scratch, frag_c);
        let before_c_ovf = occurrences_on_disk(&scratch, overflow_c);
        assert!(before_a.0 + before_a.1 > 0, "vec_a present before scrub");
        assert!(before_b.0 + before_b.1 > 0, "vec_b present before scrub");
        assert!(
            before_c.0 + before_c.1 > 0 || before_c_ovf.0 + before_c_ovf.1 > 0,
            "deleted vec_c present on free page before scrub"
        );

        let index = scratch.index();
        let secure_delete = index
            .conn
            .query_row("PRAGMA secure_delete", [], whole)
            .expect("secure_delete");
        assert_eq!(secure_delete, 1);
        let user_version = index
            .conn
            .query_row("PRAGMA user_version", [], whole)
            .expect("user_version");
        assert_eq!(user_version, VECTORS_SCRUBBED);
        let stats = index.stats().expect("stats");
        assert_eq!(stats.vectors, 0);
        assert_eq!(stats.model, None);
        assert_eq!(stats.notes, 2);

        // Zero vector bytes anywhere on disk (`.db`, `-wal`, `-shm`) while still open.
        assert_eq!(occurrences_on_disk(&scratch, frag_a), (0, 0, 0));
        assert_eq!(occurrences_on_disk(&scratch, frag_b), (0, 0, 0));
        assert_eq!(occurrences_on_disk(&scratch, frag_c), (0, 0, 0));
        assert_eq!(occurrences_on_disk(&scratch, overflow_c), (0, 0, 0));

        // Lexical FTS5 search still returns surviving notes accurately.
        let harbour = index.query("lighthouse", 10).expect("fts harbour");
        assert_eq!(harbour.len(), 1);
        assert_eq!(harbour[0].note_id, "kept-a");
        let bread = index.query("sourdough", 10).expect("fts sourdough");
        assert_eq!(bread.len(), 1);
        assert_eq!(bread[0].note_id, "kept-b");
        assert!(index
            .query("Private draft", 10)
            .expect("deleted")
            .is_empty());

        drop(index);
        assert_eq!(occurrences_on_disk(&scratch, frag_a), (0, 0, 0));
        assert_eq!(occurrences_on_disk(&scratch, frag_b), (0, 0, 0));
        assert_eq!(occurrences_on_disk(&scratch, frag_c), (0, 0, 0));
        assert_eq!(occurrences_on_disk(&scratch, overflow_c), (0, 0, 0));
    }

    /// Reproduces the busy-reader WAL persistence gap: when a second connection
    /// holds an active read snapshot during `SearchIndex::open`, opening
    /// succeeds, records `SCRUB_WAL_PENDING`, and automatically retries
    /// `PRAGMA wal_checkpoint(TRUNCATE)` on a subsequent write AND on a
    /// subsequent reopen once the reader closes — leaving zero vector bytes in
    /// `.db`, `-wal`, and `-shm`.
    #[test]
    fn busy_reader_defers_wal_truncate_and_retries_on_write_and_reopen() {
        for retry_via_write in [true, false] {
            let scratch = Scratch::new();
            let mut setup = scratch.index();
            add(&mut setup, "a", "Harbour anchor words");
            let pending = setup.chunks_without_vectors("m", 50).expect("pending");
            let rows: Vec<_> = pending
                .iter()
                .enumerate()
                .map(|(i, c)| (c.rowid, c.text_hash.clone(), distinctive_vector(i + 11)))
                .collect();
            setup.put_vectors("m", &rows).expect("vectors");
            let vec_bytes = stored_vector_bytes(&setup, "a");
            let frag = &vec_bytes[256..1280];
            let overflow = &vec_bytes[4200..5224];
            setup
                .conn
                .pragma_update(None, "user_version", 0)
                .expect("pre-scrub version");

            // Hold an open read transaction with an active WAL snapshot before
            // the writer opens and runs the scrub.
            let reader = SearchIndex::open_read_only(&scratch.path()).expect("reader");
            assert_eq!(
                reader.query("anchor", 10).expect("acquire read mark").len(),
                1
            );
            // Drop setup while `reader` holds the snapshot so `-wal` keeps the
            // distinctive vector frames un-truncated.
            drop(setup);
            let before = occurrences_on_disk(&scratch, frag);
            assert!(before.0 + before.1 > 0, "vector bytes present before scrub");

            // Opening succeeds even though `reader` blocks `wal_checkpoint(TRUNCATE)`.
            let mut index = scratch.index();
            assert_eq!(index.stats().expect("stats").vectors, 0);
            assert_eq!(index.scrub, ScrubState::WalTruncatePending);
            let version = index
                .conn
                .query_row("PRAGMA user_version", [], whole)
                .expect("pending version");
            assert_eq!(version, SCRUB_WAL_PENDING);
            // Because `reader` still holds its snapshot, pre-scrub frames remain
            // in `-wal` (and/or `.db`) until the reader releases it.
            let while_held = occurrences_on_disk(&scratch, frag);
            assert!(
                while_held.0 + while_held.1 > 0,
                "pre-scrub bytes still held by active reader snapshot"
            );

            if retry_via_write {
                // Close reader, then perform a subsequent write without reopening.
                drop(reader);
                add(&mut index, "b", "Beacon lantern words");
                assert_eq!(index.scrub, ScrubState::Clean);
                let version = index
                    .conn
                    .query_row("PRAGMA user_version", [], whole)
                    .expect("final version");
                assert_eq!(version, VECTORS_SCRUBBED);
                assert_eq!(occurrences_on_disk(&scratch, frag), (0, 0, 0));
                assert_eq!(occurrences_on_disk(&scratch, overflow), (0, 0, 0));
                assert_eq!(index.query("anchor", 10).expect("a").len(), 1);
                assert_eq!(index.query("lantern", 10).expect("b").len(), 1);
            } else {
                // Close writer while `reader` is STILL open so close cannot
                // silently truncate `-wal`, then close `reader` and reopen.
                drop(index);
                let still_held = occurrences_on_disk(&scratch, frag);
                assert!(
                    still_held.0 + still_held.1 > 0,
                    "bytes still on disk before reader closes"
                );
                drop(reader);

                let reopened = scratch.index();
                assert_eq!(reopened.scrub, ScrubState::Clean);
                let version = reopened
                    .conn
                    .query_row("PRAGMA user_version", [], whole)
                    .expect("final version");
                assert_eq!(version, VECTORS_SCRUBBED);
                assert_eq!(occurrences_on_disk(&scratch, frag), (0, 0, 0));
                assert_eq!(occurrences_on_disk(&scratch, overflow), (0, 0, 0));
                assert_eq!(reopened.query("anchor", 10).expect("a").len(), 1);
            }
        }
    }

    /// Regression for rollback / older writer leaving deleted vector bytes on
    /// free pages while `user_version` stays at `1` (`SCRUB_WAL_PENDING`) or
    /// `2` (`VECTORS_SCRUBBED`): the SQLite triggers on `vectors` mark
    /// `scrub_meta.vectors_dirty = 1`, forcing a full `VACUUM` + WAL truncate
    /// on the next `SearchIndex::open`.
    #[test]
    fn older_writer_vector_insert_and_delete_triggers_rescrub_even_at_scrubbed_version() {
        for start_version in [VECTORS_SCRUBBED, SCRUB_WAL_PENDING] {
            let scratch = Scratch::new();
            let mut index = scratch.index();
            add(&mut index, "keep", "Harbour lighthouse in Gdansk");
            add(&mut index, "victim", "Older build embedded then deleted");
            index
                .conn
                .pragma_update(None, "user_version", start_version)
                .expect("start version");
            drop(index);

            // Simulate an older build opening the same DB without `secure_delete`
            // and without touching `user_version`, inserting a vector, deleting
            // it, and closing (leaving vector bytes on freelist pages).
            let raw_vec = normalize_vector(&distinctive_vector(42)).expect("norm");
            let vec_bytes: Vec<u8> = raw_vec.iter().flat_map(|x| x.to_le_bytes()).collect();
            let frag = &vec_bytes[256..1280];
            let overflow = &vec_bytes[4200..5224];
            {
                let old_writer = Connection::open(scratch.path()).expect("older writer");
                old_writer
                    .execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = OFF;")
                    .expect("older pragmas");
                let chunk_rowid: i64 = old_writer
                    .query_row(
                        "SELECT rowid FROM chunks WHERE note_id = 'victim' LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .expect("victim chunk");
                old_writer
                    .execute(
                        "INSERT INTO vectors(chunk_rowid, model, dim, vec) VALUES(?1, 'old-m', ?2, ?3)",
                        params![chunk_rowid, raw_vec.len(), &vec_bytes],
                    )
                    .expect("older insert");
                old_writer
                    .execute("DELETE FROM vectors WHERE chunk_rowid = ?1", [chunk_rowid])
                    .expect("older delete");

                // Confirm older build left `user_version` unchanged, `vectors`
                // empty, dirty free pages on disk, and trigger-set `vectors_dirty = 1`.
                let ver = old_writer
                    .query_row("PRAGMA user_version", [], whole)
                    .expect("version");
                assert_eq!(ver, start_version);
                let vec_count: i64 = old_writer
                    .query_row("SELECT count(*) FROM vectors", [], |r| r.get(0))
                    .expect("count");
                assert_eq!(vec_count, 0);
                let freelist = old_writer
                    .query_row("PRAGMA freelist_count", [], whole)
                    .expect("freelist");
                assert!(freelist > 0, "expected dirty freelist pages before scrub");
                let dirty: i64 = old_writer
                    .query_row(
                        "SELECT value FROM scrub_meta WHERE key = 'vectors_dirty'",
                        [],
                        |r| r.get(0),
                    )
                    .expect("vectors_dirty");
                assert_eq!(dirty, 1);
            }

            let before_frag = occurrences_on_disk(&scratch, frag);
            let before_ovf = occurrences_on_disk(&scratch, overflow);
            assert!(
                before_frag.0 + before_frag.1 > 0 || before_ovf.0 + before_ovf.1 > 0,
                "deleted vector bytes should persist on free pages before reopen"
            );

            // Reopening with the new build sees `vectors_dirty = 1`, runs VACUUM
            // + WAL truncate, clears free pages, and wipes all vector bytes.
            let reopened = scratch.index();
            assert_eq!(reopened.scrub, ScrubState::Clean);
            let freelist = reopened
                .conn
                .query_row("PRAGMA freelist_count", [], whole)
                .expect("freelist after vacuum");
            assert_eq!(freelist, 0, "VACUUM must eliminate all free pages");
            let version = reopened
                .conn
                .query_row("PRAGMA user_version", [], whole)
                .expect("final version");
            assert_eq!(version, VECTORS_SCRUBBED);
            let dirty: i64 = reopened
                .conn
                .query_row(
                    "SELECT value FROM scrub_meta WHERE key = 'vectors_dirty'",
                    [],
                    |r| r.get(0),
                )
                .expect("vectors_dirty cleared");
            assert_eq!(dirty, 0);
            assert_eq!(reopened.stats().expect("stats").vectors, 0);
            assert_eq!(occurrences_on_disk(&scratch, frag), (0, 0, 0));
            assert_eq!(occurrences_on_disk(&scratch, overflow), (0, 0, 0));
            let hits = reopened.query("lighthouse", 10).expect("fts intact");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].note_id, "keep");

            drop(reopened);
            assert_eq!(occurrences_on_disk(&scratch, frag), (0, 0, 0));
            assert_eq!(occurrences_on_disk(&scratch, overflow), (0, 0, 0));
        }
    }

    /// An interrupted or rolled-back older writer at `VECTORS_SCRUBBED` can
    /// spill uncommitted vector pages into the WAL while rolling back
    /// `vectors_dirty`. Reopening must still attempt a non-blocking WAL
    /// truncate (and defer/retry on contention) so spilled bytes never persist.
    #[test]
    fn interrupted_older_writer_spilled_wal_is_truncated_on_reopen_and_retry() {
        // Simulates an older build spilling uncommitted vector pages into `-wal`
        // and rolling back (or crashing) without auto-checkpointing on clean
        // last-connection close: snapshots `.db` + `-wal` while `old_writer` is
        // still open, matching a SIGKILL or another open handle.
        let spill_uncommitted_vectors = |target: &Scratch| -> Vec<u8> {
            let source = Scratch::new();
            let mut index = source.index();
            for i in 0..16 {
                add(
                    &mut index,
                    &format!("n{i}"),
                    &format!("Harbour beacon note {i}"),
                );
            }
            drop(index);

            let mut raw = vec![0.0_f32; 16_384];
            for (i, slot) in raw.iter_mut().enumerate() {
                let x = i as f32 + 1.0;
                *slot = (x * 0.371).sin() + (x * 0.013).cos();
            }
            let norm = normalize_vector(&raw).expect("norm");
            let vec_bytes: Vec<u8> = norm.iter().flat_map(|x| x.to_le_bytes()).collect();
            let probe = vec_bytes[1024..2048].to_vec();

            let old_writer = Connection::open(source.path()).expect("older writer");
            old_writer
                .execute_batch(
                    "PRAGMA foreign_keys = ON;
                     PRAGMA secure_delete = OFF;
                     PRAGMA cache_size = 4;
                     PRAGMA wal_autocheckpoint = 0;",
                )
                .expect("older pragmas");
            let rowids: Vec<i64> = {
                let mut stmt = old_writer
                    .prepare("SELECT rowid FROM chunks ORDER BY rowid")
                    .expect("chunk rowids");
                stmt.query_map([], |r| r.get(0))
                    .expect("query rowids")
                    .map(|r| r.expect("rowid"))
                    .collect()
            };
            assert!(rowids.len() >= 16, "need enough chunks to spill WAL pages");

            // Commit one ordinary lexical frame into `-wal` first so a concurrent
            // reader holds a real WAL read mark (mxFrame >= 1), then spill
            // uncommitted vector pages past it and roll back.
            old_writer
                .execute(
                    "UPDATE notes SET title = 'Committed before spill' WHERE id = 'n0'",
                    [],
                )
                .expect("committed wal frame");

            old_writer
                .execute_batch("BEGIN IMMEDIATE;")
                .expect("begin spill tx");
            for chunk_rowid in rowids {
                old_writer
                    .execute(
                        "INSERT INTO vectors(chunk_rowid, model, dim, vec) VALUES(?1, 'old-m', ?2, ?3)
                         ON CONFLICT(chunk_rowid) DO UPDATE SET model=excluded.model, dim=excluded.dim, vec=excluded.vec",
                        params![chunk_rowid, norm.len(), &vec_bytes],
                    )
                    .expect("spill insert");
            }
            // Rollback leaves 0 rows in `vectors`, `vectors_dirty == 0`,
            // `user_version == VECTORS_SCRUBBED`, and spilled pages in `-wal`.
            old_writer.execute_batch("ROLLBACK;").expect("rollback");
            let ver = old_writer
                .query_row("PRAGMA user_version", [], whole)
                .expect("version");
            assert_eq!(ver, VECTORS_SCRUBBED);
            let vec_count: i64 = old_writer
                .query_row("SELECT count(*) FROM vectors", [], |r| r.get(0))
                .expect("count");
            assert_eq!(vec_count, 0);
            let dirty: Option<i64> = old_writer
                .query_row(
                    "SELECT value FROM scrub_meta WHERE key = 'vectors_dirty'",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .expect("dirty");
            assert_ne!(dirty, Some(1));

            // Snapshot `.db` and `-wal` before `old_writer` closes cleanly.
            std::fs::copy(source.path(), target.path()).expect("copy db");
            std::fs::copy(
                beside(&source.path(), "-wal"),
                beside(&target.path(), "-wal"),
            )
            .expect("copy spilled wal");
            drop(old_writer);

            assert!(
                occurrences_on_disk(target, &probe).1 > 0,
                "expected spilled vector bytes in -wal after rollback/crash"
            );
            probe
        };

        // Case 1: uncontended reopen truncates the spilled WAL immediately.
        {
            let scratch = Scratch::new();
            let probe = spill_uncommitted_vectors(&scratch);
            let reopened = scratch.index();
            assert_eq!(reopened.scrub, ScrubState::Clean);
            assert_eq!(occurrences_on_disk(&scratch, &probe), (0, 0, 0));
            let wal_len = std::fs::metadata(beside(&scratch.path(), "-wal"))
                .map(|m| m.len())
                .unwrap_or(0);
            assert_eq!(wal_len, 0, "spilled WAL must be truncated to 0 bytes");
            assert!(!reopened.query("beacon", 10).expect("fts intact").is_empty());
        }

        // Case 2: reader holding a snapshot defers truncation; once released,
        // the next lexical write retries and truncates the spilled WAL.
        {
            let scratch = Scratch::new();
            let probe = spill_uncommitted_vectors(&scratch);
            let reader = Connection::open_with_flags(
                scratch.path(),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .expect("reader");
            reader
                .execute_batch("BEGIN DEFERRED; SELECT count(*) FROM notes;")
                .expect("hold snapshot");

            let mut reopened = scratch.index();
            assert_eq!(reopened.scrub, ScrubState::WalTruncatePending);
            assert!(
                occurrences_on_disk(&scratch, &probe).1 > 0,
                "reader snapshot holds WAL until released"
            );

            reader.execute_batch("COMMIT;").expect("release snapshot");
            drop(reader);

            add(
                &mut reopened,
                "after",
                "Fresh lexical write triggers WAL retry",
            );
            assert_eq!(reopened.scrub, ScrubState::Clean);
            assert_eq!(occurrences_on_disk(&scratch, &probe), (0, 0, 0));
            assert!(!reopened
                .query("triggers", 10)
                .expect("fts intact")
                .is_empty());
        }
    }

    #[test]
    fn stale_and_deleted_chunks_do_not_poison_embedding_batch() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "old");
        let pending = index.chunks_without_vectors("m", 10).expect("pending");
        add(&mut index, "a", "new");
        add(&mut index, "gone", "deleted");
        let deleted = index
            .chunks_without_vectors("m", 10)
            .expect("pending")
            .pop()
            .expect("deleted chunk");
        index.remove_note("gone").expect("delete");
        let rows = vec![
            (pending[1].rowid, pending[1].text_hash.clone(), vec![1.0]),
            (deleted.rowid, deleted.text_hash, vec![1.0]),
            (pending[0].rowid, pending[0].text_hash.clone(), vec![1.0]),
        ];
        assert_eq!(index.put_vectors("m", &rows).expect("batch"), 1);
        let missing = index.chunks_without_vectors("m", 10).expect("pending");
        assert_eq!(missing.len(), 1);
        assert!(missing[0].embedding_text.contains("new"));
    }

    #[test]
    fn stat_changes_survive_identical_content_and_reopen() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        let fields = BTreeMap::new();
        let mut doc = NoteDoc {
            id: "a",
            path: "a",
            title: "a",
            tags: &[],
            fields: &fields,
            body: "body",
            stat: Some("first"),
        };
        assert!(index.replace_note(&doc).expect("insert"));
        doc.stat = Some("second");
        assert!(!index.replace_note(&doc).expect("stat only"));
        drop(index);
        assert_eq!(
            scratch.index().note_stats().expect("stats"),
            HashMap::from([("a".into(), "second".into())])
        );
    }

    #[test]
    fn polish_fold_and_prefix() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "notatkę Łódź");
        for q in ["notatke", "Notatk", "lodz", "łódź"] {
            let hits = index.query(q, 20).expect("query");
            assert_eq!(hits.len(), 1, "{q}");
            assert_eq!(hits[0].ordinal, 1);
            assert!(hits[0].score > 0.0);
        }
        let ro = SearchIndex::open_read_only(&scratch.path()).expect("readonly");
        assert_eq!(ro.query("lodz", 20).expect("query").len(), 1);
    }

    #[test]
    fn reader_keeps_ranked_chunk_snapshot() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "old needle");
        let reader = SearchIndex::open_read_only(&scratch.path()).expect("reader");
        let hit = reader.query("needle", 10).expect("rank").remove(0);
        add(&mut index, "a", "replacement");
        assert_eq!(
            reader
                .chunk_text(hit.chunk_rowid)
                .expect("snippet")
                .as_deref(),
            Some("old needle")
        );
        assert_eq!(reader.query("needle", 10).expect("same snapshot").len(), 1);
        let fresh = SearchIndex::open_read_only(&scratch.path()).expect("fresh");
        assert!(fresh.query("needle", 10).expect("new snapshot").is_empty());
    }

    #[test]
    fn and_empty_uses_or() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "alpha");
        add(&mut index, "b", "beta");
        let hits = index.query("alpha beta", 20).expect("query");
        assert_eq!(
            hits.iter()
                .map(|h| h.note_id.as_str())
                .collect::<HashSet<_>>(),
            HashSet::from(["a", "b"])
        );
        add(&mut index, "c", "alpha beta");
        assert_eq!(
            index
                .query("alpha beta", 20)
                .expect("query")
                .iter()
                .map(|h| h.note_id.as_str())
                .collect::<Vec<_>>(),
            vec!["c"]
        );
    }

    #[test]
    fn prefix_only_last_term() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "alpha beta");
        add(&mut index, "b", "alphabet betamax");
        let hits = index.query("alpha bet", 20).expect("query");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].note_id, "a");
    }

    #[test]
    fn punctuation_and_quotes() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "alpha beta");
        assert!(index.query("!? \" *", 20).expect("punctuation").is_empty());
        assert_eq!(
            index.query("alpha !!!", 20).expect("surviving word").len(),
            1
        );
        assert_eq!(
            index.query("alpha\"beta", 20).expect("quoted phrase").len(),
            1
        );
    }

    #[test]
    fn head_metadata() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        index
            .replace_note(&NoteDoc {
                id: "a",
                path: "a.md",
                title: "Plain",
                tags: &["uniquetag".into()],
                fields: &BTreeMap::from([
                    ("project".into(), "uniquevalue".into()),
                    ("keeper.origin".into(), "secretvalue".into()),
                ]),
                body: "ordinary body",
                stat: None,
            })
            .expect("replace");
        for q in ["uniquetag", "uniquevalue"] {
            let hits = index.query(q, 20).expect("query");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].ordinal, 0);
        }
        assert!(index.query("secretvalue", 20).expect("reserved").is_empty());
    }

    #[test]
    fn replace_is_noop() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "body");
        let row = index
            .chunks_without_vectors("m", 10)
            .expect("pending")
            .remove(0);
        index
            .put_vectors("m", &[(row.rowid, row.text_hash, vec![3.0, 4.0])])
            .expect("vector");
        let before = index.stats().expect("stats");
        let changes = index.conn.total_changes();
        let hash: String = index
            .conn
            .query_row("SELECT text_hash FROM notes", [], |r| r.get(0))
            .expect("hash");
        assert!(!index
            .replace_note(&NoteDoc {
                id: "a",
                path: "a",
                title: "Untitled",
                tags: &[],
                fields: &BTreeMap::new(),
                body: "body",
                stat: None,
            })
            .expect("no-op"));
        assert_eq!(index.stats().expect("stats"), before);
        assert_eq!(index.conn.total_changes(), changes);
        assert_eq!(
            index
                .conn
                .query_row("SELECT text_hash FROM notes", [], |r| r.get::<_, String>(0))
                .expect("hash"),
            hash
        );
    }

    #[test]
    fn identity_mismatch_recreates() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "body");
        index
            .conn
            .execute("CREATE TABLE sentinel(value TEXT)", [])
            .expect("sentinel");
        index
            .conn
            .execute("UPDATE meta SET schema=99", [])
            .expect("old schema");
        drop(index);
        let mut index = scratch.index();
        assert_eq!(index.stats().expect("stats").notes, 0);
        assert!(index.conn.prepare("SELECT * FROM sentinel").is_err());
        add(&mut index, "b", "body");
        drop(index);
        let index = SearchIndex::open(&scratch.path(), "other").expect("new vault");
        assert_eq!(index.stats().expect("stats").notes, 0);
        assert!(SearchIndex::open_read_only(&scratch.0.join("absent.db")).is_err());
    }

    #[test]
    fn remove_and_retain() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        for id in ["a", "b", "c"] {
            add(&mut index, id, "needle");
        }
        let pending = index.chunks_without_vectors("m", 20).expect("pending");
        index
            .put_vectors(
                "m",
                &pending
                    .iter()
                    .map(|c| (c.rowid, c.text_hash.clone(), vec![1.0]))
                    .collect::<Vec<_>>(),
            )
            .expect("vectors");
        index.remove_note("a").expect("remove");
        assert_eq!(
            index
                .retain_notes(&HashSet::from(["c".into()]))
                .expect("retain"),
            1
        );
        assert_eq!(index.stats().expect("stats").vectors, 2);
        assert_eq!(
            index
                .query("needle", 20)
                .expect("query")
                .iter()
                .map(|h| h.note_id.as_str())
                .collect::<Vec<_>>(),
            vec!["c"]
        );
        assert_eq!(index.retain_notes(&HashSet::new()).expect("empty"), 1);
        assert_eq!(index.stats().expect("stats").chunks, 0);
        assert_eq!(index.stats().expect("stats").vectors, 0);
        assert!(index.query("needle", 20).expect("query").is_empty());
    }

    #[test]
    fn vectors_normalize() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "body");
        let row = index
            .chunks_without_vectors("m", 10)
            .expect("pending")
            .remove(0);
        index
            .put_vectors("m", &[(row.rowid, row.text_hash, vec![3.0, 4.0])])
            .expect("vector");
        close(
            index.cosine_top_k("m", &[6.0, 8.0], 1).expect("cosine")[0].score,
            1.0,
        );
        close(
            index.cosine_top_k("m", &[5.0, 0.0], 1).expect("cosine")[0].score,
            0.6,
        );
    }

    #[test]
    fn vectors_clear() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "body");
        let pending = index.chunks_without_vectors("m", 10).expect("pending");
        index
            .put_vectors(
                "m",
                &pending
                    .iter()
                    .map(|c| (c.rowid, c.text_hash.clone(), vec![1.0]))
                    .collect::<Vec<_>>(),
            )
            .expect("vectors");
        assert!(index
            .chunks_without_vectors("m", 10)
            .expect("pending")
            .is_empty());
        index.clear_vectors().expect("clear");
        assert_eq!(index.stats().expect("stats").model, None);
        assert_eq!(
            index.chunks_without_vectors("new", 10).expect("pending"),
            pending
        );
    }

    #[test]
    fn vectors_top_k() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        for id in ["a", "b", "c"] {
            add(&mut index, id, "body");
        }
        let pending = index.chunks_without_vectors("m", 10).expect("pending");
        index
            .put_vectors(
                "m",
                &pending
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (c.rowid, c.text_hash.clone(), vec![i as f32, 1.0]))
                    .collect::<Vec<_>>(),
            )
            .expect("vectors");
        let hits = index.cosine_top_k("m", &[1.0, 0.0], 2).expect("top");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].chunk_rowid, pending[5].rowid);
        assert_eq!(hits[1].chunk_rowid, pending[4].rowid);
        assert!(index
            .cosine_top_k("other", &[1.0, 0.0], 2)
            .expect("model")
            .is_empty());
        assert!(index
            .cosine_top_k("m", &[1.0], 2)
            .expect("dimension")
            .is_empty());
        assert!(index.cosine_top_k("m", &[], 0).expect("zero k").is_empty());
    }

    /// A bounded reader is handed values only within its meter, each
    /// admitted before it is fetched — a lexical hit's four numbers before
    /// the step and its id by its length, every vector's numbers and its
    /// blob, a kept one's id, a path's length and then the path — so what
    /// it was handed never passes what it was allowed: at the exact bound
    /// it answers, and a byte short of it or with nothing left it stops
    /// within the allowance. These count what was handed over; that
    /// nothing past the allowance is extracted at all is
    /// [`a_path_past_what_is_left_is_never_extracted`]'s and
    /// [`a_vector_past_what_is_left_is_never_extracted`]'s.
    #[test]
    fn a_bounded_reader_is_handed_no_more_than_its_meter() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        for id in ["a", "b", "c"] {
            add(&mut index, id, "harbour");
        }
        let pending = index.chunks_without_vectors("m", 10).expect("pending");
        let vectors: Vec<_> = pending
            .iter()
            .enumerate()
            .map(|(i, c)| (c.rowid, c.text_hash.clone(), vec![i as f32, 1.0]))
            .collect();
        index.put_vectors("m", &vectors).expect("vectors");
        let reader =
            SearchIndex::open_bounded(&scratch.path(), Duration::ZERO, || false).expect("reader");
        let stops_within =
            |allowed: u64, read: &dyn Fn(&mut Meter) -> Result<usize, SearchIndexError>| {
                let mut meter = Meter::new(allowed);
                assert!(
                    matches!(read(&mut meter), Err(SearchIndexError::Bounds)),
                    "{allowed}"
                );
                assert!(meter.taken <= allowed, "{} of {allowed}", meter.taken);
            };

        let lexical = 3 * (32 + 1);
        let mut meter = Meter::new(lexical);
        assert_eq!(
            reader
                .query_within("harbour", 3, &mut meter)
                .expect("hits")
                .len(),
            3
        );
        assert_eq!(
            meter,
            Meter {
                left: 0,
                taken: lexical
            }
        );
        let query = |meter: &mut Meter| Ok(reader.query_within("harbour", 3, meter)?.len());
        stops_within(lexical - 1, &query);
        stops_within(0, &query);

        // The first vector is the best, so it alone is kept; a reader asks
        // for a row's numbers before every step, the one that finds no row
        // as well.
        let vectors = 6 * (32 + 2 * 4) + 1;
        let mut meter = Meter::new(vectors + 32);
        assert_eq!(
            reader
                .cosine_top_k_within("m", &[-1.0, 0.0], 1, &mut meter)
                .expect("top")
                .len(),
            1
        );
        assert_eq!(meter.taken, vectors);
        let meaning = |meter: &mut Meter| {
            Ok(reader
                .cosine_top_k_within("m", &[-1.0, 0.0], 1, meter)?
                .len())
        };
        stops_within(vectors - 1, &meaning);
        stops_within(0, &meaning);

        let paths = 3 * (8 + 1);
        let mut meter = Meter::new(paths);
        assert_eq!(
            reader
                .paths_of(&["a", "b", "c"], &mut meter)
                .expect("paths")
                .len(),
            3
        );
        assert_eq!(meter.taken, paths);
        let named = |meter: &mut Meter| Ok(reader.paths_of(&["a", "b", "c"], meter)?.len());
        stops_within(paths - 1, &named);
    }

    thread_local! {
        /// The values [`Meter::fetch`] extracted on this test's thread.
        pub(super) static EXTRACTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// A bounded reader of an index whose note `big` has a 1 MiB path and,
    /// under model `w`, a 128 KiB vector for each of its chunks.
    fn oversized(scratch: &Scratch) -> SearchIndex {
        let mut index = scratch.index();
        index
            .replace_note(&NoteDoc {
                id: "big",
                path: &"p".repeat(1 << 20),
                title: "Untitled",
                tags: &[],
                fields: &BTreeMap::new(),
                body: "harbour",
                stat: None,
            })
            .expect("big note");
        let pending = index.chunks_without_vectors("w", 10).expect("pending");
        let rows: Vec<_> = pending
            .iter()
            .map(|c| (c.rowid, c.text_hash.clone(), vec![1.0; WIDE]))
            .collect();
        index.put_vectors("w", &rows).expect("wide vectors");
        SearchIndex::open_bounded(&scratch.path(), Duration::ZERO, || false).expect("reader")
    }

    /// The floats of [`oversized`]'s vectors.
    const WIDE: usize = 32_768;

    /// `read` against 64 KiB ends with `Bounds`, within the allowance, and
    /// with nothing extracted: the value past what was left was refused by
    /// its stored length, never fetched and then refused.
    fn refused_unextracted(read: impl Fn(&mut Meter) -> Result<usize, SearchIndexError>) {
        let allowed = 64 * 1024;
        let mut meter = Meter::new(allowed);
        EXTRACTED.set(0);
        assert!(matches!(read(&mut meter), Err(SearchIndexError::Bounds)));
        assert!(meter.taken <= allowed, "{} of {allowed}", meter.taken);
        assert_eq!(
            EXTRACTED.get(),
            0,
            "a value past what was left was extracted"
        );
    }

    /// R95S4-02: a path longer than what is left is refused by the length
    /// SQLite stores for it before it is extracted.
    #[test]
    fn a_path_past_what_is_left_is_never_extracted() {
        let scratch = Scratch::new();
        let reader = oversized(&scratch);
        refused_unextracted(|meter| Ok(reader.paths_of(&["big"], meter)?.len()));
    }

    /// R95S4-02: a vector wider than what is left is refused by its stored
    /// width before its blob is extracted.
    #[test]
    fn a_vector_past_what_is_left_is_never_extracted() {
        let scratch = Scratch::new();
        let reader = oversized(&scratch);
        refused_unextracted(|meter| {
            Ok(reader
                .cosine_top_k_within("w", &[1.0; WIDE], 1, meter)?
                .len())
        });
    }

    /// R95S4-01: a value is admitted by the length SQLite stores for it,
    /// the length handed over only where the text is stored as UTF-8. An
    /// index stored as UTF-16 — where the path `港` is stored in two bytes
    /// and handed over in three — is refused when it is opened, before
    /// anything is read from it; in a UTF-8 index the same path is
    /// admitted by its three bytes, and refused a byte short of them.
    #[test]
    fn an_index_whose_text_is_not_utf8_is_never_read() {
        let note = |index: &mut SearchIndex| {
            index
                .replace_note(&NoteDoc {
                    id: "a",
                    path: "港",
                    title: "Untitled",
                    tags: &[],
                    fields: &BTreeMap::new(),
                    body: "harbour",
                    stat: None,
                })
                .expect("note");
        };
        let utf16 = Scratch::new();
        {
            let conn = Connection::open(utf16.path()).expect("db");
            conn.pragma_update(None, "encoding", "UTF-16le")
                .expect("encoding");
            conn.execute_batch(DDL).expect("schema");
            conn.execute(
                "INSERT INTO meta(schema,vault_id) VALUES(?1,?2)",
                params![SEARCH_SCHEMA, "vault"],
            )
            .expect("meta");
        }
        note(&mut utf16.index());
        assert!(matches!(
            SearchIndex::open_bounded(&utf16.path(), Duration::ZERO, || false),
            Err(SearchIndexError::Encoding(_))
        ));

        let utf8 = Scratch::new();
        note(&mut utf8.index());
        let reader =
            SearchIndex::open_bounded(&utf8.path(), Duration::ZERO, || false).expect("reader");
        let mut meter = Meter::new(8 + 3);
        let paths = reader.paths_of(&["a"], &mut meter).expect("paths");
        assert_eq!(paths["a"], "港");
        assert_eq!(meter.taken, 8 + 3);
        let mut meter = Meter::new(8 + 2);
        assert!(matches!(
            reader.paths_of(&["a"], &mut meter),
            Err(SearchIndexError::Bounds)
        ));
        assert!(meter.taken <= 8 + 2, "{}", meter.taken);
    }

    #[test]
    fn vectors_reject_invalid() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        add(&mut index, "a", "body");
        let pending = index.chunks_without_vectors("m", 10).expect("pending");
        for bad in [vec![], vec![0.0], vec![f32::NAN], vec![f32::INFINITY]] {
            assert_eq!(
                index
                    .put_vectors(
                        "m",
                        &[
                            (pending[0].rowid, pending[0].text_hash.clone(), vec![1.0]),
                            (pending[1].rowid, pending[1].text_hash.clone(), bad)
                        ]
                    )
                    .expect("skip bad row"),
                1
            );
            assert_eq!(index.stats().expect("stats").vectors, 1);
        }
    }

    #[test]
    fn vectors_survive_unchanged_chunks() {
        let scratch = Scratch::new();
        let mut index = scratch.index();
        let unchanged = "persistent ".repeat(100);
        add(
            &mut index,
            "a",
            &format!("# First\n{}\n\n# Second\n{unchanged}", "old ".repeat(100)),
        );
        let pending = index.chunks_without_vectors("m", 10).expect("pending");
        index
            .put_vectors(
                "m",
                &pending
                    .iter()
                    .map(|c| (c.rowid, c.text_hash.clone(), vec![1.0]))
                    .collect::<Vec<_>>(),
            )
            .expect("vectors");
        add(
            &mut index,
            "a",
            &format!("# First\n{}\n\n# Second\n{unchanged}", "new ".repeat(110)),
        );
        let missing = index.chunks_without_vectors("m", 10).expect("pending");
        assert_eq!(missing.len(), 1);
        assert!(missing[0].embedding_text.contains("new "));
        assert_eq!(index.stats().expect("stats").vectors, 2);
    }

    #[test]
    fn fusion_anchor() {
        let rows = fuse(
            &[hit("strong", 1, 10.0), hit("weak", 2, 1.0)],
            &[hit("semantic", 3, 1.0)],
        );
        let weak = rows
            .iter()
            .find(|r| r.note_id == "weak")
            .expect("lexical anchor");
        assert_eq!(weak.why, MatchWhy::Words);
        close(weak.score, 0.0);
    }

    #[test]
    fn fusion_floor() {
        let rows = fuse(
            &[hit("lexical", 1, 1.0)],
            &[hit("high", 2, 1.0), hit("low", 3, 0.1), hit("mid", 4, 0.2)],
        );
        assert!(rows
            .iter()
            .any(|r| r.note_id == "high" && r.why == MatchWhy::Meaning));
        assert!(!rows
            .iter()
            .any(|r| r.note_id == "low" || r.note_id == "mid"));
    }

    #[test]
    fn fusion_orders_tiers_before_scores() {
        let rows = fuse(
            &[
                hit("lex", 1, 9.0),
                hit("anchor", 2, 1.0),
                hit("both", 5, 1.0),
            ],
            &[
                hit("vec", 3, 0.9),
                hit("floor", 4, 0.5),
                hit("both", 5, 0.5),
            ],
        );
        assert_eq!(
            rows.iter().map(|r| r.note_id.as_str()).collect::<Vec<_>>(),
            ["both", "lex", "anchor", "vec"]
        );
        assert!(rows[3].score > rows[1].score);
    }

    #[test]
    fn meaning_requires_raw_cosine_even_when_best_in_pool() {
        assert!(fuse(&[], &[hit("weak", 1, 0.49)]).is_empty());
        assert_eq!(
            fuse(&[], &[hit("boundary", 1, MIN_MEANING_COSINE)])[0].why,
            MatchWhy::Meaning
        );
        assert_eq!(
            fuse(&[], &[hit("high", 1, 0.9), hit("low", 2, 0.7)]).len(),
            1
        );
    }

    #[test]
    fn fusion_overlap() {
        let rows = fuse(
            &[hit("top", 1, 10.0), hit("bottom", 2, 1.0)],
            &[hit("top", 1, 10.0), hit("bottom", 2, 1.0)],
        );
        close(rows[0].score, 1.15);
        close(rows[1].score, 0.15);
        assert!(rows.iter().all(|r| r.why == MatchWhy::Both));
    }

    #[test]
    fn fusion_best_chunk() {
        let mut second = hit("a", 2, 4.0);
        second.ordinal = 2;
        let rows = fuse(&[hit("a", 1, 1.0), second, hit("b", 3, 4.0)], &[]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].note_id, "a");
        assert_eq!(rows[0].ordinal, 2);
        assert_eq!(rows[1].note_id, "b");
    }

    #[test]
    fn fusion_lexical_only() {
        let lex = [
            hit("first", 1, 5.0),
            hit("middle", 2, 3.0),
            hit("last", 3, 1.0),
        ];
        let rows = fuse(&lex, &[]);
        assert_eq!(
            rows.iter().map(|r| r.score).collect::<Vec<_>>(),
            vec![1.0, 0.5, 0.0]
        );
        assert!(rows.iter().all(|r| r.why == MatchWhy::Words));
    }

    #[test]
    fn marks_merge() {
        let text = "Łódź notatkę";
        let ranges = marks(text, "lodz not notatke");
        assert_eq!(
            ranges.iter().map(|&(s, e)| &text[s..e]).collect::<Vec<_>>(),
            vec!["Łódź", "notatkę"]
        );
    }

    #[test]
    fn utf16_offsets() {
        let text = "ł🙂tax";
        assert_eq!(
            utf16_ranges(text, &[(6, 9), (1, 5), (0, 2)]),
            vec![[3, 6], [0, 3], [0, 1]]
        );
    }

    #[test]
    fn excerpt_rebases() {
        let text = format!("{}notatkę{}", "ł🙂 ".repeat(100), " end".repeat(100));
        let ranges = marks(&text, "notatke");
        let (snippet, rebased) = excerpt(&text, &ranges, 40);
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert_eq!(snippet.chars().count(), 42);
        assert_eq!(&snippet[rebased[0].0..rebased[0].1], "notatkę");
        assert_eq!(marks(&snippet, "notatke"), rebased);
        assert_eq!(excerpt(&text, &ranges, 0), (String::new(), vec![]));
    }
}
