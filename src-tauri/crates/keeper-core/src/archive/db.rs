//! `archive.db` schema, open path, and read helpers (Story 5.1, AD-21, epic 5).
//!
//! One `archive.db` for *all* Accounts at `<data_dir>/archive.db`, in WAL mode
//! for crash resilience (mirrors [`crate::registry`]'s `open()`). The `events`
//! table is append-only and keyed on `(account_id, event_id)`, so a re-synced
//! event is idempotently ignored rather than duplicated.
//!
//! All functions here are synchronous: a rusqlite [`Connection`] is never held
//! across an `.await`. The single archive writer task (see
//! [`crate::archive::ingest`]) owns one connection for the app's lifetime and
//! makes only synchronous calls on it between channel receives.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::{fts, recordings, recordings_fts};
use crate::error::ArchiveError;

/// Resolve the `archive.db` path under a data directory. The single canonical
/// path helper — every writer/reader connection resolves the file through here.
pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("archive.db")
}

/// How long a connection waits on a locked database before returning
/// `SQLITE_BUSY`. The long-lived writer connection and short-lived reader
/// connections (`event_count`/`get_event`, and downstream stories) share the one
/// file; a WAL checkpoint briefly needs the write lock, so a non-zero busy
/// timeout keeps concurrent reads from erroring out instead of waiting.
/// Schema version stamped on `archive.db` once the one-time Story 5.3 `body`
/// backfill has run (`PRAGMA user_version`), so subsequent cold starts never
/// full-table-scan `events WHERE body IS NULL`.
const ARCHIVE_SCHEMA_VERSION: i64 = 1;

/// Open `archive.db` in WAL mode, ensuring the data dir and `events` schema
/// exist. Every call is idempotent (`CREATE TABLE IF NOT EXISTS`), so reopening
/// the same file after a restart preserves every previously committed row.
///
/// The row captures the normalized event: `account_id`, `event_id`, `room_id`,
/// `sender`, `origin_ts` (ms epoch), `event_type`, `content_json`, an optional
/// `media_json` (media *metadata* only — never bytes), `inserted_ts`, the edit
/// linkage `relates_to_event_id`/`rel_type`, a `redacted_ts` retention marker, and
/// the indexed `body` text backing full-text search (Story 5.3). The primary key
/// `(account_id, event_id)` is what makes ingestion idempotent.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub fn open_archive_db(data_dir: &Path) -> Result<Connection, ArchiveError> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| ArchiveError::Sqlite(format!("could not create data dir: {e}")))?;
    let conn = Connection::open(db_path(data_dir))
        .map_err(|e| ArchiveError::Sqlite(format!("could not open archive.db: {e}")))?;
    // Wait on a briefly-held lock rather than erroring immediately: the one
    // long-lived writer connection and short-lived reader connections share this
    // file (a WAL checkpoint needs the write lock momentarily).
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| ArchiveError::Sqlite(format!("could not set busy timeout: {e}")))?;
    // WAL for crash resilience (epic 5 crash-safety requirement).
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| ArchiveError::Sqlite(format!("could not set WAL mode: {e}")))?;
    crate::registry::overwrites_what_it_deletes(&conn)
        .map_err(|e| ArchiveError::Sqlite(format!("could not set secure_delete: {e}")))?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS events(\
            account_id TEXT NOT NULL, \
            event_id TEXT NOT NULL, \
            room_id TEXT NOT NULL, \
            sender TEXT NOT NULL, \
            origin_ts INTEGER NOT NULL, \
            event_type TEXT NOT NULL, \
            content_json TEXT NOT NULL, \
            media_json TEXT, \
            inserted_ts INTEGER NOT NULL, \
            relates_to_event_id TEXT, \
            rel_type TEXT, \
            redacted_ts INTEGER, \
            body TEXT, \
            PRIMARY KEY(account_id, event_id)\
        )",
        [],
    )
    .map_err(|e| ArchiveError::Sqlite(format!("could not ensure events schema: {e}")))?;
    // Story 5.2 durability columns + Story 5.3 `body`: idempotently add them to a
    // pre-5.1/5.2 `archive.db` that predates the extended schema above (`CREATE
    // TABLE IF NOT EXISTS` never alters an existing table). Every column is
    // nullable, so no existing row needs rewriting; re-running is a no-op.
    migrate_durability_columns(&conn)?;
    // Index the replace-relation join key so the version-chain lookup
    // (`edit_chain`) does not scan the account's rows.
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_events_replace \
         ON events(account_id, relates_to_event_id)",
        [],
    )
    .map_err(|e| ArchiveError::Sqlite(format!("could not ensure replace index: {e}")))?;
    // Story 5.3: backfill the `body` of any row inserted before the column existed
    // (a pre-5.1/5.2 archive, or a 5.1/5.2 row inserted before this migration) once
    // when `user_version < 1`, stamp `PRAGMA user_version = 1`, then ensure the FTS
    // index exists (creating + `'rebuild'`-ing it once on fresh creation).
    let user_version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| ArchiveError::Sqlite(format!("could not read archive user_version: {e}")))?;
    if user_version < ARCHIVE_SCHEMA_VERSION {
        backfill_missing_bodies(&conn)?;
        conn.pragma_update(None, "user_version", ARCHIVE_SCHEMA_VERSION)
            .map_err(|e| {
                ArchiveError::Sqlite(format!("could not stamp archive user_version: {e}"))
            })?;
    }
    fts::ensure_fts(&conn)?;
    // Story 42.1: the recording tables live in this same database, behind the
    // same one writer. Created and additively migrated here so every connection
    // the writer task ever owns has them, and so a session row never needs a
    // second open path of its own.
    recordings::ensure_recordings_schema(&conn)?;
    // Story 42.2: and the search index over those rows, which must come AFTER
    // the tables it indexes — it backfills every session that has no index entry
    // yet, so an archive written by a build without it becomes searchable at the
    // next open rather than at the next rebuild. Ensured here, on the writer's
    // connection, because since 42.2 a row write also maintains that row's index
    // entry inside the same transaction: a connection without this index is a
    // connection no session can be written to.
    recordings_fts::ensure_recordings_fts(&conn)?;
    Ok(conn)
}

/// Backfill the `body` column for every row where it is still `NULL` (Story 5.3).
///
/// `NULL` marks "not yet backfilled" (a row inserted before the `body` column
/// existed); a genuinely text-less row is stored as the empty string, never
/// `NULL`. Reads each such row's `content_json` and writes the shared
/// [`crate::archive::display_body_from_content`] extraction back, so the backfill
/// uses the exact same body fidelity as ingest. Idempotent: once every row has a
/// non-`NULL` `body`, this selects zero rows and is a no-op.
fn backfill_missing_bodies(conn: &Connection) -> Result<(), ArchiveError> {
    // Collect the (rowid, content_json) of unbackfilled rows first so we are not
    // iterating a live statement while issuing UPDATEs on the same connection.
    let pending: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare("SELECT rowid, content_json FROM events WHERE body IS NULL")
            .map_err(|e| ArchiveError::Sqlite(format!("could not prepare backfill scan: {e}")))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| ArchiveError::Sqlite(format!("could not scan for backfill: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(
                row.map_err(|e| ArchiveError::Sqlite(format!("could not read backfill row: {e}")))?,
            );
        }
        out
    };
    if pending.is_empty() {
        return Ok(());
    }
    // One transaction for the whole backfill: on a large pre-5.3 archive this turns
    // up to N per-row WAL commits (which could hang startup for minutes) into a
    // single commit, and makes the backfill all-or-nothing so a crash can't leave a
    // half-populated `body` that the paired `ensure_fts` 'rebuild' would index
    // incompletely.
    conn.execute_batch("BEGIN")
        .map_err(|e| ArchiveError::Sqlite(format!("could not begin backfill: {e}")))?;
    let result = (|| {
        for (rowid, content_json) in &pending {
            let body = crate::archive::display_body_from_content(content_json);
            conn.execute(
                "UPDATE events SET body = ?2 WHERE rowid = ?1",
                rusqlite::params![rowid, body],
            )
            .map_err(|e| ArchiveError::Sqlite(format!("could not backfill body: {e}")))?;
        }
        Ok::<(), ArchiveError>(())
    })();
    match result {
        Ok(()) => conn
            .execute_batch("COMMIT")
            .map_err(|e| ArchiveError::Sqlite(format!("could not commit backfill: {e}"))),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Insert one normalized event row through the writer connection (Story 5.1/5.3).
///
/// Idempotent on the `(account_id, event_id)` primary key (`INSERT OR IGNORE`).
/// Returns `Some(rowid)` when a row was actually inserted (rows-affected == 1) so
/// the caller can index it into `events_fts`, or `None` when the insert was a
/// no-op on a re-synced duplicate (rows-affected == 0) — the caller must never
/// double-index in that case. `media_json` is the pre-serialized media metadata (or
/// `None`); `body` is the shared body extraction (`""` for a text-less event).
pub fn insert_event(
    conn: &Connection,
    ev: &crate::archive::ArchiveEvent,
    media_json: Option<&str>,
    inserted_ts: i64,
) -> Result<Option<i64>, ArchiveError> {
    let affected = conn
        .execute(
            "INSERT OR IGNORE INTO events(\
                account_id, event_id, room_id, sender, origin_ts, event_type, \
                content_json, media_json, inserted_ts, relates_to_event_id, rel_type, body\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            rusqlite::params![
                ev.account_id,
                ev.event_id,
                ev.room_id,
                ev.sender,
                ev.origin_ts,
                ev.event_type,
                ev.content_json,
                media_json,
                inserted_ts,
                ev.relates_to_event_id,
                ev.rel_type,
                ev.body,
            ],
        )
        .map_err(|e| ArchiveError::Sqlite(format!("could not insert event: {e}")))?;
    Ok(if affected == 1 {
        Some(conn.last_insert_rowid())
    } else {
        None
    })
}

/// Open `archive.db` as a **read-only** connection for concurrent reads (Story
/// 5.3 search, and later read-only surfaces). WAL permits any number of readers
/// alongside the single writer, so this never blocks or races the writer task.
///
/// Unlike [`open_archive_db`] this performs no schema creation or migration — a
/// reader must never write. It assumes the file exists and has already been opened
/// (and migrated) at least once by the writer path. `SQLITE_OPEN_READ_ONLY` makes
/// any accidental write attempt fail fast rather than corrupt the file.
pub fn open_readonly_archive_db(data_dir: &Path) -> Result<Connection, ArchiveError> {
    let conn = Connection::open_with_flags(
        db_path(data_dir),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| ArchiveError::Sqlite(format!("could not open archive.db read-only: {e}")))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| ArchiveError::Sqlite(format!("could not set busy timeout: {e}")))?;
    Ok(conn)
}

/// Open a throwaway **in-memory** `archive.db` with the full `events` schema
/// (Story 5.5). Used only by export when a never-synced install has no `archive.db`
/// file yet: the export then reads an empty archive and produces valid empty output
/// instead of erroring. Never used for ingestion or reads of real data.
pub fn open_empty_in_memory_archive_db() -> Result<Connection, ArchiveError> {
    let conn = Connection::open_in_memory()
        .map_err(|e| ArchiveError::Sqlite(format!("could not open in-memory archive: {e}")))?;
    conn.execute(
        "CREATE TABLE events(\
            account_id TEXT NOT NULL, event_id TEXT NOT NULL, room_id TEXT NOT NULL, \
            sender TEXT NOT NULL, origin_ts INTEGER NOT NULL, event_type TEXT NOT NULL, \
            content_json TEXT NOT NULL, media_json TEXT, inserted_ts INTEGER NOT NULL, \
            relates_to_event_id TEXT, rel_type TEXT, redacted_ts INTEGER, body TEXT, \
            PRIMARY KEY(account_id, event_id))",
        [],
    )
    .map_err(|e| ArchiveError::Sqlite(format!("could not create in-memory events: {e}")))?;
    Ok(conn)
}

/// The Story 5.2 durability columns, each nullable and each added by the
/// idempotent migration below when missing from a pre-5.1 `events` table.
const DURABILITY_COLUMNS: &[(&str, &str)] = &[
    ("relates_to_event_id", "TEXT"),
    ("rel_type", "TEXT"),
    ("redacted_ts", "INTEGER"),
    // Story 5.3: the nullable indexed display body. `NULL` on a freshly-added
    // column marks "not yet backfilled"; `backfill_missing_bodies` then fills it.
    ("body", "TEXT"),
];

/// Idempotently add missing nullable columns to an existing table — the
/// archive's ONE additive-migration path (Story 5.2, generalized for Story
/// 42.1's recording tables).
///
/// Reads `PRAGMA table_info(<table>)` to learn which columns already exist and
/// issues `ALTER TABLE … ADD COLUMN` only for the missing ones, so it is safe on
/// a fresh DB (columns already present via `CREATE TABLE`), on a DB from an
/// earlier build (columns added, existing rows untouched), and again after that
/// (a no-op). Every column it adds must be nullable — SQLite cannot add a
/// `NOT NULL` column without a default — which is also why no existing row is
/// ever rewritten.
///
/// `table` and the column names/types are compile-time constants owned by this
/// crate, never user input, so composing them into the DDL (which SQLite cannot
/// parameterize) introduces no injection surface. Identifiers are quoted so a
/// column named after a keyword — `recording_segments`'s `"index"` shape — stays
/// legal.
pub(super) fn add_missing_columns(
    conn: &Connection,
    table: &str,
    columns: &[(&str, &str)],
) -> Result<(), ArchiveError> {
    let mut existing: Vec<String> = Vec::new();
    {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info(\"{table}\")"))
            .map_err(|e| ArchiveError::Sqlite(format!("could not read table info: {e}")))?;
        let rows = stmt
            // `PRAGMA table_info` column 1 (`name`) is the column name.
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| ArchiveError::Sqlite(format!("could not read table info rows: {e}")))?;
        for name in rows {
            existing.push(
                name.map_err(|e| ArchiveError::Sqlite(format!("could not read column name: {e}")))?,
            );
        }
    }
    for (name, ty) in columns {
        if !existing.iter().any(|c| c == name) {
            conn.execute(
                &format!("ALTER TABLE \"{table}\" ADD COLUMN \"{name}\" {ty}"),
                [],
            )
            .map_err(|e| ArchiveError::Sqlite(format!("could not add column {name}: {e}")))?;
        }
    }
    Ok(())
}

/// Idempotently add the Story 5.2 durability columns to an existing `events`
/// table (Story 5.2), through the shared [`add_missing_columns`] helper.
fn migrate_durability_columns(conn: &Connection) -> Result<(), ArchiveError> {
    add_missing_columns(conn, "events", DURABILITY_COLUMNS)
}

/// Count the archived events for one account. A read helper for tests and
/// downstream stories; returns `0` for an account with no rows.
pub fn event_count(conn: &Connection, account_id: &str) -> Result<i64, ArchiveError> {
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE account_id = ?1",
        rusqlite::params![account_id],
        |r| r.get::<_, i64>(0),
    )
    .map_err(|e| ArchiveError::Sqlite(format!("could not count events: {e}")))
}

/// One archived event row read back from `archive.db`. Mirrors the normalized
/// insert shape; `media_json` is `None` for a non-media event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    /// Opaque keeper account id (ULID) the event belongs to.
    pub account_id: String,
    /// Matrix event id — unique within an account (the dedupe key).
    pub event_id: String,
    /// Matrix room id the event was sent to.
    pub room_id: String,
    /// Matrix user id of the sender.
    pub sender: String,
    /// Origin server timestamp in milliseconds since the Unix epoch.
    pub origin_ts: i64,
    /// Matrix event type (e.g. `m.room.message`).
    pub event_type: String,
    /// The event content, serialized as JSON.
    pub content_json: String,
    /// Media metadata JSON (mxc/mimetype/size/dims/filename), or `None` for a
    /// non-media event. Never holds media bytes.
    pub media_json: Option<String>,
    /// Local insert time in milliseconds since the Unix epoch.
    pub inserted_ts: i64,
    /// For an edit event (`m.replace`), the target event id being replaced; `None`
    /// for a plain message (Story 5.2). This is the join key of the version chain.
    pub relates_to_event_id: Option<String>,
    /// The relation type (`"m.replace"` for an edit), or `None` for a plain
    /// message (Story 5.2).
    pub rel_type: Option<String>,
    /// When a remote redaction has marked this row: the redaction's timestamp in
    /// milliseconds since the Unix epoch, or `None` when the row is not redacted
    /// (Story 5.2). Marking never erases `content_json`/`media_json`.
    pub redacted_ts: Option<i64>,
}

/// Fetch a single archived event by `(account_id, event_id)`, or `None` when it
/// has not been ingested. A read helper for tests and downstream stories.
pub fn get_event(
    conn: &Connection,
    account_id: &str,
    event_id: &str,
) -> Result<Option<StoredEvent>, ArchiveError> {
    conn.query_row(
        "SELECT account_id, event_id, room_id, sender, origin_ts, event_type, content_json, \
                media_json, inserted_ts, relates_to_event_id, rel_type, redacted_ts \
         FROM events WHERE account_id = ?1 AND event_id = ?2",
        rusqlite::params![account_id, event_id],
        map_stored_event,
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(ArchiveError::Sqlite(format!(
            "could not read event: {other}"
        ))),
    })
}

/// Map a full `events` row (in the canonical column order used by `get_event`,
/// `edit_chain`, and `retrievable_content`) into a [`StoredEvent`]. One home for
/// the row shape so the readers never drift.
fn map_stored_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredEvent> {
    Ok(StoredEvent {
        account_id: r.get(0)?,
        event_id: r.get(1)?,
        room_id: r.get(2)?,
        sender: r.get(3)?,
        origin_ts: r.get(4)?,
        event_type: r.get(5)?,
        content_json: r.get(6)?,
        media_json: r.get::<_, Option<String>>(7)?,
        inserted_ts: r.get(8)?,
        relates_to_event_id: r.get::<_, Option<String>>(9)?,
        rel_type: r.get::<_, Option<String>>(10)?,
        redacted_ts: r.get::<_, Option<i64>>(11)?,
    })
}

/// The canonical `SELECT` column list for reading a full [`StoredEvent`] row.
const STORED_EVENT_COLUMNS: &str =
    "account_id, event_id, room_id, sender, origin_ts, event_type, content_json, \
     media_json, inserted_ts, relates_to_event_id, rel_type, redacted_ts";

/// Read the edit version chain for a target event (Story 5.2, FR-11).
///
/// Returns the original row `event_id` (when it has been ingested) plus every
/// edit row that replaces it (`relates_to_event_id = event_id AND rel_type =
/// 'm.replace'`), all ordered by `origin_ts` ascending — original first, newest
/// edit last. Ties on `origin_ts` (rapid edits sharing a server timestamp) break
/// deterministically by `inserted_ts` then `event_id`, so the "current" version
/// is stable. A target with no archived original and no edits yields an empty
/// vec. Read-only; never mutates a row.
pub fn edit_chain(
    conn: &Connection,
    account_id: &str,
    event_id: &str,
) -> Result<Vec<StoredEvent>, ArchiveError> {
    let sql = format!(
        "SELECT {STORED_EVENT_COLUMNS} FROM events \
         WHERE account_id = ?1 \
           AND (event_id = ?2 OR (relates_to_event_id = ?2 AND rel_type = 'm.replace')) \
         ORDER BY origin_ts ASC, inserted_ts ASC, event_id ASC"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| ArchiveError::Sqlite(format!("could not prepare edit chain: {e}")))?;
    let rows = stmt
        .query_map(rusqlite::params![account_id, event_id], map_stored_event)
        .map_err(|e| ArchiveError::Sqlite(format!("could not query edit chain: {e}")))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| ArchiveError::Sqlite(format!("could not read chain row: {e}")))?);
    }
    Ok(out)
}

/// Retrieve the archived content for an event, gated by the honor-deletions
/// policy (Story 5.2, FR-36). Returns the row unless the row is redacted
/// (`redacted_ts` set) *and* `honor_deletions` is `true`, in which case it
/// returns `None` — the pre-redaction content stays physically on disk regardless
/// (marking never erases). `None` is also returned when the event was never
/// ingested. Read-only.
pub fn retrievable_content(
    conn: &Connection,
    account_id: &str,
    event_id: &str,
    honor_deletions: bool,
) -> Result<Option<StoredEvent>, ArchiveError> {
    let row = get_event(conn, account_id, event_id)?;
    Ok(match row {
        Some(row) if honor_deletions && row.redacted_ts.is_some() => None,
        other => other,
    })
}

/// Mark an archived event as redacted by setting `redacted_ts` on the target row
/// (Story 5.2, FR-36). Marks only — `content_json`/`media_json` are never
/// touched. When the target is not in the archive the `UPDATE` affects zero rows
/// and returns without error. An already-marked row is overwritten with the new
/// timestamp (idempotent in effect).
pub fn mark_redacted(
    conn: &Connection,
    account_id: &str,
    event_id: &str,
    redacted_ts: i64,
) -> Result<(), ArchiveError> {
    conn.execute(
        "UPDATE events SET redacted_ts = ?3 WHERE account_id = ?1 AND event_id = ?2",
        rusqlite::params![account_id, event_id, redacted_ts],
    )
    .map(|_| ())
    .map_err(|e| ArchiveError::Sqlite(format!("could not mark redacted: {e}")))
}

/// Delete exactly one account's archive: its `events` rows and their
/// `events_fts` entries, in a single `BEGIN IMMEDIATE` transaction (Story 5.7,
/// FR-6). Touches only the target `account_id`; every other account's rows and
/// FTS entries stay intact.
///
/// `events_fts` is an external-content FTS5 table (`content='events'`), so a
/// bare `DELETE FROM events` would orphan its trigrams and can trip
/// `SQLITE_CORRUPT_VTAB` on a later `'rebuild'`/`'integrity-check'`. To purge one
/// account we issue the FTS5 external-content `'delete'` command for **exactly
/// the account's rows that are actually in the index** — gated on
/// `events_fts_docsize` membership, NOT on `body <> ''`. The two index-population
/// paths disagree on empty bodies: `ensure_fts`'s one-time `'rebuild'` indexes
/// **every** row incl. empty/NULL bodies, while the incremental `index_body`
/// **skips** empty bodies. Gating on `events_fts_docsize` deletes exactly what is
/// indexed regardless of path, and correctly issues no `'delete'` for a
/// never-indexed row (which would itself corrupt the index). `COALESCE(body, '')`
/// supplies the indexed content (`body` is never mutated in place). Never
/// `'rebuild'`s (that would re-index every account). Rolls back on any error.
///
/// Then nothing of the account is in the file any more ([`forget_purged`]).
pub fn delete_account_archive(conn: &Connection, account_id: &str) -> Result<(), ArchiveError> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| ArchiveError::Sqlite(format!("could not begin account purge: {e}")))?;
    let purge = (|| {
        conn.execute(
            "INSERT INTO events_fts(events_fts, rowid, body) \
             SELECT 'delete', e.rowid, COALESCE(e.body, '') \
             FROM events e \
             WHERE e.account_id = ?1 AND e.rowid IN (SELECT id FROM events_fts_docsize)",
            rusqlite::params![account_id],
        )
        .map_err(|e| ArchiveError::Sqlite(format!("could not purge account fts entries: {e}")))?;
        conn.execute(
            "DELETE FROM events WHERE account_id = ?1",
            rusqlite::params![account_id],
        )
        .map_err(|e| ArchiveError::Sqlite(format!("could not delete account events: {e}")))?;
        Ok::<(), ArchiveError>(())
    })();
    match purge {
        Ok(()) => conn
            .execute_batch("COMMIT")
            .map_err(|e| ArchiveError::Sqlite(format!("could not commit account purge: {e}")))
            .and_then(|()| forget_purged(conn)),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Take what [`delete_account_archive`] deleted out of the search index and of the
/// write-ahead log. The index only notes that an entry is gone, and keeps its letters
/// until its parts are merged: `'optimize'` merges them all. That takes as long as
/// the whole archive is large: 1.3 s of 120,000 messages, 12 s of a million (650 MB),
/// with the writer waiting. FTS5's own `secure-delete` instead made the purge itself
/// last 147 s of 120,000. It is done when somebody deletes an archive and never else.
fn forget_purged(conn: &Connection) -> Result<(), ArchiveError> {
    let failed = |e| ArchiveError::Sqlite(format!("could not overwrite a purged account: {e}"));
    conn.execute("INSERT INTO events_fts(events_fts) VALUES('optimize')", [])
        .map_err(failed)?;
    // The log holds the pages as they were. A reader may keep part of it for a while:
    // it is emptied then when the writer comes round to it.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .map_err(failed)
}

/// The archive slice an export covers (Story 5.5). A plain keeper-core domain
/// struct (the IPC `ExportScopeKind` + ids map into this) so the readers stay
/// tauri-free. `account_id`/`room_id` are `None` for the wider scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportScope {
    /// One Chat: both the account and room are pinned.
    Chat {
        /// The keeper account id owning the room.
        account_id: String,
        /// The Matrix room id.
        room_id: String,
    },
    /// One Account: every room of a single account.
    Account {
        /// The keeper account id.
        account_id: String,
    },
    /// Every account and every room in the archive.
    Everything,
}

impl ExportScope {
    /// The `WHERE` predicate + bound params selecting the scope's rows. `Everything`
    /// selects all rows (`1 = 1`). Kept in one place so the count and the reader
    /// never drift.
    fn where_clause(&self) -> (String, Vec<String>) {
        match self {
            ExportScope::Chat {
                account_id,
                room_id,
            } => (
                "account_id = ?1 AND room_id = ?2".to_owned(),
                vec![account_id.clone(), room_id.clone()],
            ),
            ExportScope::Account { account_id } => {
                ("account_id = ?1".to_owned(), vec![account_id.clone()])
            }
            ExportScope::Everything => ("1 = 1".to_owned(), Vec::new()),
        }
    }
}

/// Count the archived rows in an export scope (Story 5.5). This is the provability
/// denominator: the emitted lossless-JSON event count must equal this. Read-only.
pub fn scoped_event_count(conn: &Connection, scope: &ExportScope) -> Result<i64, ArchiveError> {
    let (where_clause, params) = scope.where_clause();
    let sql = format!("SELECT COUNT(*) FROM events WHERE {where_clause}");
    let param_refs: Vec<&dyn rusqlite::ToSql> =
        params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();
    conn.query_row(&sql, param_refs.as_slice(), |r| r.get::<_, i64>(0))
        .map_err(|e| ArchiveError::Sqlite(format!("could not count scoped events: {e}")))
}

/// Read every archived row in an export scope, chronologically ordered for a
/// transcript (Story 5.5). Ordered `origin_ts ASC` with a deterministic tie-break
/// (`inserted_ts ASC, event_id ASC`) so the transcript is stable and reproducible.
/// This returns **all** rows (every edit-chain version + redacted-retained rows) —
/// the lossless set whose length equals [`scoped_event_count`]. Read-only.
pub fn scoped_events_chronological(
    conn: &Connection,
    scope: &ExportScope,
) -> Result<Vec<StoredEvent>, ArchiveError> {
    let (where_clause, params) = scope.where_clause();
    let sql = format!(
        "SELECT {STORED_EVENT_COLUMNS} FROM events WHERE {where_clause} \
         ORDER BY origin_ts ASC, inserted_ts ASC, event_id ASC"
    );
    let param_refs: Vec<&dyn rusqlite::ToSql> =
        params.iter().map(|p| p as &dyn rusqlite::ToSql).collect();
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| ArchiveError::Sqlite(format!("could not prepare scoped read: {e}")))?;
    let rows = stmt
        .query_map(param_refs.as_slice(), map_stored_event)
        .map_err(|e| ArchiveError::Sqlite(format!("could not query scoped events: {e}")))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| ArchiveError::Sqlite(format!("could not read scoped row: {e}")))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory no other test can land in.
    ///
    /// The pid plus a nanosecond stamp is NOT enough: two test threads that ask
    /// inside the same clock tick get the same name, open the same SQLite file,
    /// and then fail on whichever collision they reach first — a duplicate
    /// migration column or a UNIQUE violation on a fixture inserted twice. Both
    /// were observed on macOS under `cargo test --workspace`. The process-wide
    /// counter is what makes the name unique per CALL, the way
    /// `recording.rs`'s helper already does it.
    fn temp_dir() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-archive-db-test-{}-{}-{n}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        dir
    }

    #[test]
    fn open_creates_wal_db_and_empty_count() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open archive.db");
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .expect("read journal_mode");
        assert_eq!(mode.to_lowercase(), "wal");
        assert_eq!(event_count(&conn, "acctA").expect("count"), 0);
        assert_eq!(get_event(&conn, "acctA", "$e1").expect("get"), None);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_is_idempotent_and_reopen_preserves_rows() {
        let dir = temp_dir();
        {
            let conn = open_archive_db(&dir).expect("open");
            conn.execute(
                "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, \
                 event_type, content_json, media_json, inserted_ts) \
                 VALUES ('acctA', '$e1', '!r', '@u:e.org', 1, 'm.room.message', '{}', NULL, 2)",
                [],
            )
            .expect("insert");
        }
        // Reopen the same file: schema creation is a no-op and the row survives.
        let conn = open_archive_db(&dir).expect("reopen");
        assert_eq!(event_count(&conn, "acctA").expect("count"), 1);
        let row = get_event(&conn, "acctA", "$e1")
            .expect("get")
            .expect("row present");
        assert_eq!(row.event_type, "m.room.message");
        assert_eq!(row.media_json, None);
        assert_eq!(row.relates_to_event_id, None);
        assert_eq!(row.rel_type, None);
        assert_eq!(row.redacted_ts, None);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Insert one full `events` row directly. Kept terse so the durability tests
    /// read as data-then-assertion.
    #[allow(clippy::too_many_arguments)]
    fn insert_row(
        conn: &Connection,
        account_id: &str,
        event_id: &str,
        origin_ts: i64,
        content_json: &str,
        relates_to: Option<&str>,
        rel_type: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, event_type, \
             content_json, media_json, inserted_ts, relates_to_event_id, rel_type, redacted_ts) \
             VALUES (?1, ?2, '!r:e.org', '@u:e.org', ?3, 'm.room.message', ?4, NULL, 0, ?5, ?6, NULL)",
            rusqlite::params![account_id, event_id, origin_ts, content_json, relates_to, rel_type],
        )
        .expect("insert row");
    }

    #[test]
    fn edit_chain_orders_original_then_edits_by_origin_ts() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        // Two edits arrive out of order (later ts first); the original in between.
        insert_row(
            &conn,
            "acctA",
            "$edit2",
            300,
            r#"{"body":"v3"}"#,
            Some("$orig"),
            Some("m.replace"),
        );
        insert_row(&conn, "acctA", "$orig", 100, r#"{"body":"v1"}"#, None, None);
        insert_row(
            &conn,
            "acctA",
            "$edit1",
            200,
            r#"{"body":"v2"}"#,
            Some("$orig"),
            Some("m.replace"),
        );
        // A replace targeting a *different* original must not leak in.
        insert_row(
            &conn,
            "acctA",
            "$other",
            250,
            r#"{"body":"x"}"#,
            Some("$else"),
            Some("m.replace"),
        );
        let chain = edit_chain(&conn, "acctA", "$orig").expect("chain");
        let ids: Vec<&str> = chain.iter().map(|r| r.event_id.as_str()).collect();
        assert_eq!(ids, vec!["$orig", "$edit1", "$edit2"]);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_chain_absent_target_is_empty() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        assert!(edit_chain(&conn, "acctA", "$missing")
            .expect("chain")
            .is_empty());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_redacted_sets_ts_without_erasing_content() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        insert_row(
            &conn,
            "acctA",
            "$e1",
            100,
            r#"{"body":"secret"}"#,
            None,
            None,
        );
        mark_redacted(&conn, "acctA", "$e1", 999).expect("mark");
        let row = get_event(&conn, "acctA", "$e1").expect("get").expect("row");
        assert_eq!(row.redacted_ts, Some(999));
        assert_eq!(
            row.content_json, r#"{"body":"secret"}"#,
            "content must be retained"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_redacted_absent_target_is_a_no_op() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        // No row for $ghost — the UPDATE affects zero rows and must not error.
        mark_redacted(&conn, "acctA", "$ghost", 999).expect("mark no-op");
        assert_eq!(get_event(&conn, "acctA", "$ghost").expect("get"), None);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retrievable_content_honors_deletion_only_when_on() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        insert_row(&conn, "acctA", "$e1", 100, r#"{"body":"kept"}"#, None, None);
        mark_redacted(&conn, "acctA", "$e1", 999).expect("mark");
        // honor OFF → returns the row (incl. pre-redaction content).
        let off = retrievable_content(&conn, "acctA", "$e1", false).expect("off");
        assert_eq!(off.expect("row").content_json, r#"{"body":"kept"}"#);
        // honor ON → None (not retrievable), but the row still exists on disk.
        let on = retrievable_content(&conn, "acctA", "$e1", true).expect("on");
        assert_eq!(on, None);
        assert!(get_event(&conn, "acctA", "$e1")
            .expect("still on disk")
            .is_some());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retrievable_content_non_redacted_returns_row_regardless() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        insert_row(&conn, "acctA", "$e1", 100, r#"{"body":"hi"}"#, None, None);
        assert!(retrievable_content(&conn, "acctA", "$e1", true)
            .expect("on")
            .is_some());
        assert!(retrievable_content(&conn, "acctA", "$e1", false)
            .expect("off")
            .is_some());
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A search over `events_fts` MATCH for a term (test helper): how many indexed
    /// documents match. Uses the trigram FTS path the production search uses.
    fn fts_match_count(conn: &Connection, term: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM events_fts WHERE events_fts MATCH ?1",
            rusqlite::params![term],
            |r| r.get::<_, i64>(0),
        )
        .expect("fts match count")
    }

    /// Insert a base row directly WITHOUT touching the FTS index (mirrors a
    /// pre-index insert). Used so a later `'rebuild'` is what populates the index —
    /// exercising the empty/NULL-body-gets-indexed path that `index_body` skips.
    #[allow(clippy::too_many_arguments)]
    fn insert_base_row(conn: &Connection, account_id: &str, event_id: &str, body: Option<&str>) {
        conn.execute(
            "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, event_type, \
             content_json, media_json, inserted_ts, relates_to_event_id, rel_type, redacted_ts, body) \
             VALUES (?1, ?2, '!r:e.org', '@u:e.org', 100, 'm.room.message', '{}', NULL, 0, NULL, NULL, NULL, ?3)",
            rusqlite::params![account_id, event_id, body],
        )
        .expect("insert base row");
    }

    /// A purged account's words are in no file any more, while the writer's connection
    /// is still open: not in the rows, nor in the log, nor in the search index, which
    /// by itself only notes that an entry is gone.
    #[test]
    fn a_purged_archive_is_overwritten() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        // Three letters no other word has: whole, as the index keeps them.
        let (letters, words) = ("\u{a66e}\u{a66f}\u{a66e}", "said by nobody else");
        for n in 0..400 {
            let mine = n == 200;
            let body = if mine {
                format!("{letters} {words}")
            } else {
                format!("message number {n} of the other account")
            };
            let account = if mine { "acctA" } else { "acctB" };
            insert_base_row(&conn, account, &format!("$e{n}"), Some(&body));
            fts::index_body(&conn, conn.last_insert_rowid(), &body).expect("indexed");
        }
        let held = |word: &str| {
            let files = std::fs::read_dir(&dir).expect("the folder").flatten();
            files.into_iter().any(|file| {
                let bytes = std::fs::read(file.path()).expect("a file");
                bytes.windows(word.len()).any(|at| at == word.as_bytes())
            })
        };
        assert!(held(words) && held(letters));
        delete_account_archive(&conn, "acctA").expect("purged");
        assert!(!held(words), "the message itself");
        assert!(!held(letters), "its entry in the search index");
        assert_eq!(fts_match_count(&conn, "other account"), 399);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purge scoping across two accounts, including empty/NULL-body rows populated
    /// via the `'rebuild'` path (NOT `index_body`), a version-chain row, and a
    /// surviving account. After `delete_account_archive("acctA")`:
    /// - acctA has 0 `events` rows; acctB is intact,
    /// - no orphaned `events_fts_docsize` id remains (every id still maps to a live
    ///   `events.rowid`),
    /// - `'integrity-check'` passes,
    /// - a search for acctA's body returns nothing; acctB's body still hits.
    #[test]
    fn delete_account_archive_scopes_and_leaves_no_fts_orphans() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("mkdir");
        // Build the base rows on a RAW connection with NO FTS table yet, so the
        // first `open_archive_db` below creates `events_fts` and `'rebuild'`s it —
        // indexing EVERY existing row incl. empty/NULL bodies (the path that
        // `index_body` would skip, which is exactly what we must exercise).
        {
            let conn = Connection::open(db_path(&dir)).expect("open raw");
            conn.execute(
                "CREATE TABLE events(\
                    account_id TEXT NOT NULL, event_id TEXT NOT NULL, room_id TEXT NOT NULL, \
                    sender TEXT NOT NULL, origin_ts INTEGER NOT NULL, event_type TEXT NOT NULL, \
                    content_json TEXT NOT NULL, media_json TEXT, inserted_ts INTEGER NOT NULL, \
                    relates_to_event_id TEXT, rel_type TEXT, redacted_ts INTEGER, body TEXT, \
                    PRIMARY KEY(account_id, event_id))",
                [],
            )
            .expect("create schema");
            // acctA: a normal body, an empty-body row, a NULL-body row, and an edit
            // (version-chain) row.
            insert_base_row(&conn, "acctA", "$a-normal", Some("alpha unique body"));
            insert_base_row(&conn, "acctA", "$a-empty", Some(""));
            insert_base_row(&conn, "acctA", "$a-null", None);
            conn.execute(
                "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, event_type, \
                 content_json, media_json, inserted_ts, relates_to_event_id, rel_type, redacted_ts, body) \
                 VALUES ('acctA', '$a-edit', '!r:e.org', '@u:e.org', 200, 'm.room.message', '{}', NULL, 0, '$a-normal', 'm.replace', NULL, 'alpha edited body')",
                [],
            )
            .expect("insert edit row");
            // acctB: a distinct body that must survive.
            insert_base_row(&conn, "acctB", "$b-1", Some("bravo survivor body"));
        }
        // Open through the migration+FTS path: this creates events_fts and rebuilds
        // it from the existing rows (empty/NULL bodies included).
        let conn = open_archive_db(&dir).expect("open + rebuild fts");
        // Sanity: acctA's normal + edit bodies are searchable pre-purge.
        assert_eq!(fts_match_count(&conn, "alpha"), 2, "acctA rows indexed");
        assert_eq!(fts_match_count(&conn, "bravo"), 1, "acctB row indexed");

        delete_account_archive(&conn, "acctA").expect("purge acctA");

        // acctA rows gone; acctB intact.
        assert_eq!(event_count(&conn, "acctA").expect("count A"), 0);
        assert_eq!(event_count(&conn, "acctB").expect("count B"), 1);

        // No orphaned docsize id: every remaining `events_fts_docsize.id` still maps
        // to a live `events.rowid`.
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events_fts_docsize d \
                 WHERE NOT EXISTS (SELECT 1 FROM events e WHERE e.rowid = d.id)",
                [],
                |r| r.get(0),
            )
            .expect("count orphans");
        assert_eq!(orphans, 0, "no orphaned docsize rows may remain");

        // The FTS index passes its own integrity check.
        conn.execute(
            "INSERT INTO events_fts(events_fts) VALUES('integrity-check')",
            [],
        )
        .expect("integrity-check passes");

        // acctA's body no longer matches; acctB's still does.
        assert_eq!(
            fts_match_count(&conn, "alpha"),
            0,
            "acctA purged from index"
        );
        assert_eq!(
            fts_match_count(&conn, "bravo"),
            1,
            "acctB survives in index"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purging an account absent from `events` is a success no-op that touches no
    /// other account.
    #[test]
    fn delete_account_archive_absent_account_is_a_no_op() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        insert_row(&conn, "acctB", "$b1", 100, r#"{"body":"kept"}"#, None, None);
        delete_account_archive(&conn, "acctGhost").expect("purge absent");
        assert_eq!(event_count(&conn, "acctB").expect("count B"), 1);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An incremental empty-body row (indexed via `index_body`, i.e. skipped and
    /// NOT in the index) is handled: the purge succeeds and does not error on it,
    /// leaving no orphan and passing integrity-check.
    #[test]
    fn delete_account_archive_handles_incremental_empty_body_row() {
        let dir = temp_dir();
        let conn = open_archive_db(&dir).expect("open");
        // Insert via the writer's exact path: base insert, then index_body (which
        // skips the empty body — so this row is NEVER in the index).
        let empty = crate::archive::ArchiveEvent {
            account_id: "acctA".to_owned(),
            event_id: "$empty".to_owned(),
            room_id: "!r:e.org".to_owned(),
            sender: "@u:e.org".to_owned(),
            origin_ts: 100,
            event_type: "m.room.message".to_owned(),
            content_json: r#"{"msgtype":"m.image"}"#.to_owned(),
            body: String::new(),
            media: None,
            relates_to_event_id: None,
            rel_type: None,
        };
        let rowid = insert_event(&conn, &empty, None, 0)
            .expect("insert")
            .expect("inserted");
        fts::index_body(&conn, rowid, &empty.body).expect("index skips empty");
        // A normal indexed row for contrast.
        let full = crate::archive::ArchiveEvent {
            body: "charlie indexed".to_owned(),
            event_id: "$full".to_owned(),
            ..empty.clone()
        };
        let full_rowid = insert_event(&conn, &full, None, 0)
            .expect("insert full")
            .expect("inserted full");
        fts::index_body(&conn, full_rowid, &full.body).expect("index full");

        // Purge must succeed even though $empty was never in the index (issuing a
        // `'delete'` for it would corrupt the index — the docsize gate prevents it).
        delete_account_archive(&conn, "acctA").expect("purge with never-indexed row");
        assert_eq!(event_count(&conn, "acctA").expect("count A"), 0);
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events_fts_docsize d \
                 WHERE NOT EXISTS (SELECT 1 FROM events e WHERE e.rowid = d.id)",
                [],
                |r| r.get(0),
            )
            .expect("count orphans");
        assert_eq!(orphans, 0, "no orphaned docsize rows");
        conn.execute(
            "INSERT INTO events_fts(events_fts) VALUES('integrity-check')",
            [],
        )
        .expect("integrity-check passes");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Migration idempotency over a pre-5.1 schema: create the OLD 9-column table,
    /// insert a row, then run the open/migration path and assert the new columns
    /// exist, the old row is intact, and a second open is a no-op.
    #[test]
    fn migration_adds_columns_to_pre_5_1_schema_idempotently() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("mkdir");
        {
            // Hand-build the pre-5.1 (Story 5.1) schema: 9 columns, no durability.
            let conn = Connection::open(db_path(&dir)).expect("open raw");
            conn.execute(
                "CREATE TABLE events(\
                    account_id TEXT NOT NULL, event_id TEXT NOT NULL, room_id TEXT NOT NULL, \
                    sender TEXT NOT NULL, origin_ts INTEGER NOT NULL, event_type TEXT NOT NULL, \
                    content_json TEXT NOT NULL, media_json TEXT, inserted_ts INTEGER NOT NULL, \
                    PRIMARY KEY(account_id, event_id))",
                [],
            )
            .expect("create old schema");
            conn.execute(
                "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, event_type, \
                 content_json, media_json, inserted_ts) \
                 VALUES ('acctA', '$old', '!r', '@u:e.org', 42, 'm.room.message', '{\"body\":\"old\"}', NULL, 7)",
                [],
            )
            .expect("insert old row");
        }
        // Reopen via the migration path.
        let conn = open_archive_db(&dir).expect("open migrates");
        // New columns exist and read as NULL for the pre-existing row.
        let row = get_event(&conn, "acctA", "$old")
            .expect("get")
            .expect("row");
        assert_eq!(row.content_json, r#"{"body":"old"}"#, "old row intact");
        assert_eq!(row.inserted_ts, 7);
        assert_eq!(row.relates_to_event_id, None);
        assert_eq!(row.rel_type, None);
        assert_eq!(row.redacted_ts, None);
        // The new helpers work against the migrated DB.
        mark_redacted(&conn, "acctA", "$old", 100).expect("mark on migrated");
        assert_eq!(
            get_event(&conn, "acctA", "$old")
                .expect("get")
                .expect("row")
                .redacted_ts,
            Some(100)
        );
        drop(conn);
        // Re-run: a second open is a no-op and the row still reads back.
        let conn = open_archive_db(&dir).expect("reopen no-op");
        assert!(get_event(&conn, "acctA", "$old").expect("get").is_some());
        assert_eq!(event_count(&conn, "acctA").expect("count"), 1);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A v0 `archive.db` with `NULL` bodies backfills them and upgrades
    /// `PRAGMA user_version` to 1; an already-v1 `archive.db` skips the full-table
    /// `WHERE body IS NULL` backfill scan on subsequent opens.
    #[test]
    fn user_version_gates_missing_body_backfill_once() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).expect("mkdir");
        {
            let conn = Connection::open(db_path(&dir)).expect("open raw");
            conn.execute(
                "CREATE TABLE events(\
                    account_id TEXT NOT NULL, event_id TEXT NOT NULL, room_id TEXT NOT NULL, \
                    sender TEXT NOT NULL, origin_ts INTEGER NOT NULL, event_type TEXT NOT NULL, \
                    content_json TEXT NOT NULL, media_json TEXT, inserted_ts INTEGER NOT NULL, \
                    relates_to_event_id TEXT, rel_type TEXT, redacted_ts INTEGER, body TEXT, \
                    PRIMARY KEY(account_id, event_id))",
                [],
            )
            .expect("create v0 events");
            conn.execute(
                "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, event_type, \
                 content_json, media_json, inserted_ts, body) \
                 VALUES ('acctA', '$v0', '!r:e.org', '@u:e.org', 10, 'm.room.message', \
                 '{\"msgtype\":\"m.text\",\"body\":\"backfilled from v0\"}', NULL, 1, NULL)",
                [],
            )
            .expect("insert v0 null-body row");
            let v: i64 = conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .expect("read v0 user_version");
            assert_eq!(v, 0);
        }

        // First open upgrades v0 -> v1 and backfills NULL bodies.
        let conn = open_archive_db(&dir).expect("open v0 archive");
        let v: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("read upgraded user_version");
        assert_eq!(v, ARCHIVE_SCHEMA_VERSION);
        let body: Option<String> = conn
            .query_row(
                "SELECT body FROM events WHERE account_id = 'acctA' AND event_id = '$v0'",
                [],
                |r| r.get(0),
            )
            .expect("read backfilled body");
        assert_eq!(body.as_deref(), Some("backfilled from v0"));

        // Inject a sentinel row with `body = NULL` into the already-v1 DB and reopen:
        // `open_archive_db` skips `backfill_missing_bodies`, leaving the sentinel NULL.
        conn.execute(
            "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, event_type, \
             content_json, media_json, inserted_ts, body) \
             VALUES ('acctA', '$v1-sentinel', '!r:e.org', '@u:e.org', 20, 'm.room.message', \
             '{\"msgtype\":\"m.text\",\"body\":\"would backfill if scanned\"}', NULL, 2, NULL)",
            [],
        )
        .expect("insert v1 sentinel");
        drop(conn);

        let conn = open_archive_db(&dir).expect("reopen v1 archive");
        let sentinel_body: Option<String> = conn
            .query_row(
                "SELECT body FROM events WHERE account_id = 'acctA' AND event_id = '$v1-sentinel'",
                [],
                |r| r.get(0),
            )
            .expect("read sentinel body");
        assert_eq!(
            sentinel_body, None,
            "an already-v1 archive must skip the full-table backfill scan"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
