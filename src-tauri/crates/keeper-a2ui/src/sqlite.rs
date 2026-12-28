//! `LocalSqliteBackend`, the E01 [`StateBackend`] (A2UI/AD-3): one file,
//! `<data dir>/a2ui/a2ui.db`, through the workspace's `rusqlite` (one
//! `libsqlite3-sys`). It stores opaque, header-prefixed bytes and never
//! decodes them (INV-4); it has no remote side.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use keeper_a2ui_api::{
    A2uiPanelOrigin, ActionRecord, Change, Floor, Floors, KeptRow, KeptWhole, PanelOrigins, PeerId,
    PortError, RemoteCallback, SavedWord, SnapshotRow, StateBackend, StoredSurface, SurfaceRow,
    TypedOwner,
};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Map, Value};

use crate::origin;

mod copies;
mod kept;

/// The directory under the data directory, and the file in it.
const DIR: &str = "a2ui";
const FILE: &str = "a2ui.db";

/// The schema's steps; `PRAGMA user_version` counts those applied.
const MIGRATIONS: &[&str] = &[
    // v1 (E01 story 2).
    "CREATE TABLE meta (
        key TEXT PRIMARY KEY,
        value INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE surface (
        surface_id TEXT PRIMARY KEY,
        title TEXT,
        definition_rev INTEGER NOT NULL,
        definition TEXT,
        revision INTEGER NOT NULL,
        owner_token_sha256 TEXT,
        last_active_ms INTEGER NOT NULL,
        action_seq INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE snapshot (
        surface_id TEXT PRIMARY KEY REFERENCES surface ON DELETE CASCADE,
        bytes BLOB NOT NULL,
        version BLOB NOT NULL
    ) STRICT;
    CREATE TABLE delta (
        surface_id TEXT NOT NULL REFERENCES surface ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        bytes BLOB NOT NULL,
        PRIMARY KEY (surface_id, seq)
    ) STRICT;
    CREATE TABLE action (
        surface_id TEXT NOT NULL REFERENCES surface ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        action_id TEXT NOT NULL,
        source_component_id TEXT NOT NULL,
        event TEXT NOT NULL,
        context TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        PRIMARY KEY (surface_id, seq)
    ) STRICT;",
    // v2 (E04 story 1): the generation of a surface's state document, the
    // sticky mark of an agent's write; `meta` gained `epoch_floor` and
    // `revision_floor` (absent = 0) as surfaces were deleted or evicted.
    "ALTER TABLE surface ADD COLUMN epoch INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE surface ADD COLUMN wire_authored INTEGER NOT NULL DEFAULT 0;",
    // v3 (E04 story 1, Review 2 (Neon)): floors per surface id, so no row
    // of one surface (a hostile replica's above all) raises another's; the
    // store-wide `meta` floors of v2 go (v2 never left the E04.1 branch, so
    // no released file holds one). A snapshot or delta records whether it
    // arrived from a replica, so a restart never uploads it as its own.
    "CREATE TABLE surface_floor (
        surface_id TEXT PRIMARY KEY,
        epoch INTEGER NOT NULL,
        revision INTEGER NOT NULL,
        tombstone_rev INTEGER
    ) STRICT;
    DELETE FROM meta WHERE key IN ('epoch_floor', 'revision_floor');
    ALTER TABLE snapshot ADD COLUMN arrived INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE delta ADD COLUMN arrived INTEGER NOT NULL DEFAULT 0;",
    // v4 (E04 story 1, Review 3 (Neon)): when this device first wrote a
    // delta, so a delta sent again carries the same `created_at_ms` (the
    // agents server refuses a change of it); absent for an arrived delta
    // and one written before v4.
    "ALTER TABLE delta ADD COLUMN created_at_ms INTEGER;",
    // v5 (E03 story 2, review): whether a surface's definition arrived from
    // a replica, so a replicating backend never writes an adopted (and,
    // from a newer catalog, unvalidated) definition as this device's own.
    // A row written before v5 reads as its own, as it always did.
    "ALTER TABLE surface ADD COLUMN definition_arrived INTEGER NOT NULL DEFAULT 0;",
    // v6 (D-125): a panel's own id, for a surface's id may be used again and
    // its title is the agent's; every row held gets one here. And whether the
    // person drew it from a saved state.
    "ALTER TABLE surface ADD COLUMN panel_id TEXT NOT NULL DEFAULT '';
    UPDATE surface SET panel_id = lower(hex(randomblob(16)));
    ALTER TABLE surface ADD COLUMN restored INTEGER NOT NULL DEFAULT 0;",
    // v7 (D-125): the last states of panels that went, on this device alone.
    // What is in one stands in tables of its own, so that listing them and
    // letting go of some walks no page of it. The definition's text names its
    // catalog, digest and slot, as a surface's does; `state` is JSON, and where
    // it is not there the blobs are. And which `surface_restored` action a
    // panel's agent has yet to read. The last line has the file rewritten once,
    // for the pieces of what older keepers removed from it.
    "CREATE TABLE kept (
        seq INTEGER PRIMARY KEY,
        kept_id TEXT NOT NULL UNIQUE,
        panel_id TEXT NOT NULL,
        surface_id TEXT NOT NULL,
        why TEXT NOT NULL,
        weight INTEGER NOT NULL,
        kept_at_ms INTEGER NOT NULL,
        counted_from_ms INTEGER NOT NULL,
        wire_authored INTEGER NOT NULL,
        bytes INTEGER NOT NULL,
        raw INTEGER NOT NULL,
        title TEXT
    ) STRICT;
    CREATE TABLE kept_content (
        seq INTEGER PRIMARY KEY REFERENCES kept ON DELETE CASCADE,
        definition TEXT,
        state TEXT,
        raw_has_snapshot INTEGER,
        raw_delta_count INTEGER,
        raw_digest BLOB,
        undo_epoch INTEGER,
        undo_definition_rev INTEGER,
        undo_revision INTEGER
    ) STRICT;
    CREATE TABLE kept_blob (
        kept_seq INTEGER NOT NULL REFERENCES kept ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        bytes BLOB NOT NULL,
        PRIMARY KEY (kept_seq, seq)
    ) STRICT;
    INSERT INTO meta (key, value) VALUES ('kept_wipe_owed', 2);
    ALTER TABLE surface ADD COLUMN unread_restore INTEGER NOT NULL DEFAULT 0;",
    // v8 (Story 1.4, AD-18): unsent typed text on this device alone, isolated
    // by authoritative owner `(owner_server, owner_person)`, carried with kept
    // states on cascade, and never read by any replicating backend.
    "CREATE TABLE IF NOT EXISTS typed (
        surface_id TEXT NOT NULL REFERENCES surface ON DELETE CASCADE,
        owner_server TEXT NOT NULL,
        owner_person TEXT NOT NULL,
        typed TEXT NOT NULL,
        bytes INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        PRIMARY KEY (surface_id, owner_server, owner_person)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS kept_typed (
        kept_seq INTEGER NOT NULL REFERENCES kept ON DELETE CASCADE,
        owner_server TEXT NOT NULL,
        owner_person TEXT NOT NULL,
        typed TEXT NOT NULL,
        bytes INTEGER NOT NULL,
        PRIMARY KEY (kept_seq, owner_server, owner_person)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS kept_typed_dropped (
        owner_server TEXT NOT NULL,
        owner_person TEXT NOT NULL,
        count INTEGER NOT NULL,
        PRIMARY KEY (owner_server, owner_person)
    ) STRICT;",
    // v9 (Story 2.2, A2UI/AD-19): who drew a panel, as it was told, as JSON; no
    // row of before has one, and none is not known. And what a saved state says
    // of that whose content stands there, `{}` where it says nothing. A kept
    // state's stand in `kept_content` ([`KEPT_CONTENT_LATER`]).
    "ALTER TABLE surface ADD COLUMN origin TEXT;
    ALTER TABLE surface ADD COLUMN saved_origin TEXT;",
];

/// The columns `kept_content` got after v7's table: the first six in builds of v7
/// itself before it was released, the last two in v9. They are added wherever they are
/// missing, and not by a step: a file whose `kept_content` is lost to damage has to
/// open all the same.
const KEPT_CONTENT_LATER: [(&str, &str); 8] = [
    ("raw_has_snapshot", "INTEGER"),
    ("raw_delta_count", "INTEGER"),
    ("raw_digest", "BLOB"),
    ("undo_epoch", "INTEGER"),
    ("undo_definition_rev", "INTEGER"),
    ("undo_revision", "INTEGER"),
    ("origin", "TEXT"),
    ("saved_origin", "TEXT"),
];

/// How long a statement waits for another connection.
const BUSY: Duration = Duration::from_secs(5);

/// The prefix of the `meta` keys that record a server refusal already
/// logged (E03-REQ-11); the rest of the key is the refused commit's id.
const LOGGED_REFUSAL_PREFIX: &str = "refusal_logged:";

/// The key of the database's peer id in `meta`.
const PEER_KEY: &str = "peer_id";

/// Which of a surface's stored blobs arrived from a replica (a commit the
/// store took from one, [`StateBackend::commit_arrival`]) rather than this
/// device's own writes: what a replicating backend never uploads as its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origins {
    /// The definition arrived: the last commit that changed it was an
    /// arrival's.
    pub(crate) definition_arrived: bool,
    /// The snapshot arrived (or there is none).
    pub(crate) snapshot_arrived: bool,
    /// Per delta, in the order [`StoredSurface::deltas`] holds them.
    pub(crate) deltas_arrived: Vec<bool>,
    /// Per delta, in the same order: when this device first wrote it
    /// ([`LocalSqliteBackend::commit_at`]), if it recorded that.
    pub(crate) deltas_created_ms: Vec<Option<u64>>,
}

fn storage(error: impl std::fmt::Display) -> PortError {
    PortError::Storage(error.to_string())
}

/// SQLite holds `INTEGER` as `i64`: a `u64` keeps its bits.
#[allow(clippy::cast_possible_wrap, reason = "stored as the same 64 bits")]
fn to_sql(n: u64) -> i64 {
    n as i64
}

#[allow(clippy::cast_sign_loss, reason = "read back as the same 64 bits")]
fn from_sql(n: i64) -> u64 {
    n as u64
}

/// A random peer id, never `u64::MAX` (Loro reserves it).
fn random_peer() -> Result<u64, PortError> {
    loop {
        let mut bytes = [0_u8; 8];
        getrandom::getrandom(&mut bytes).map_err(storage)?;
        let peer = u64::from_le_bytes(bytes);
        if peer != u64::MAX {
            return Ok(peer);
        }
    }
}

/// A device's surfaces in `<data dir>/a2ui/a2ui.db`.
pub struct LocalSqliteBackend {
    path: PathBuf,
    conn: Mutex<Connection>,
    /// Something was removed and the log could not be cut then: the next commit
    /// tries again.
    log_owed: AtomicBool,
}

impl std::fmt::Debug for LocalSqliteBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSqliteBackend")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl LocalSqliteBackend {
    /// Open (creating) `<data_dir>/a2ui/a2ui.db` and bring its schema up to
    /// date, a copy of an older one left beside it first ([`copies`]); a new
    /// database gets its peer id here, once.
    ///
    /// # Errors
    /// [`PortError::Storage`]: the file cannot be opened or migrated, or it
    /// was written by a newer keeper.
    pub fn open(data_dir: &Path) -> Result<Self, PortError> {
        let dir = data_dir.join(DIR);
        std::fs::create_dir_all(&dir).map_err(storage)?;
        let path = dir.join(FILE);
        let mut conn = Connection::open(&path).map_err(storage)?;
        // The timeout first: a concurrent first open's WAL switch waits
        // rather than failing with SQLITE_BUSY.
        conn.busy_timeout(BUSY).map_err(storage)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(storage)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(PortError::Storage(format!("journal mode {mode}, not wal")));
        }
        // What is deleted is overwritten with zeros (D-125): this holds for a
        // connection, not for the file. A rewrite of the file keeps its copy in
        // memory and not in a temporary file.
        conn.execute_batch(
            "PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; \
             PRAGMA secure_delete = ON; PRAGMA temp_store = MEMORY;",
        )
        .map_err(storage)?;
        let applied = version(&conn)?;
        if (1..MIGRATIONS.len()).contains(&applied) {
            copies::leave(&conn, &dir, applied)?;
        }
        migrate(&mut conn)?;
        // A crash may have come between a removal and the cut after it.
        let log_owed = AtomicBool::new(!cut_the_log(&conn));
        Ok(Self {
            path,
            conn: Mutex::new(conn),
            log_owed,
        })
    }

    /// The database file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>, PortError> {
        self.conn
            .lock()
            .map_err(|_| PortError::Storage("the a2ui.db connection is poisoned".to_owned()))
    }

    /// One `IMMEDIATE` transaction: every change or none; `arrived` marks
    /// the blobs it stores as a replica's, the deltas it appends record
    /// `created_ms` as when they were written, and `guard` (when provided) runs
    /// inside the write transaction immediately before `COMMIT`.
    fn commit_as(
        &self,
        changes: &[Change],
        arrived: bool,
        created_ms: Option<u64>,
        guard: Option<&dyn Fn() -> Result<(), PortError>>,
    ) -> Result<(), PortError> {
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut removed_any = false;
        let mut just_kept = kept::JustKept::default();
        for change in changes {
            removed_any |= apply(&tx, change, arrived, created_ms, &mut just_kept)?;
        }
        kept::trim(&tx, &just_kept)?;
        if let Some(guard) = guard {
            guard()?;
        }
        tx.commit().map_err(storage)?;
        // The changes are durable: a log that cannot be cut now is no failure of
        // theirs.
        if removed_any || self.log_owed.load(Ordering::SeqCst) {
            self.log_owed.store(!cut_the_log(&conn), Ordering::SeqCst);
        }
        Ok(())
    }

    fn remove_kept_with_guard(
        &self,
        kept_id: &str,
        owner: &TypedOwner,
        guard: Option<&dyn Fn() -> Result<(), PortError>>,
    ) -> Result<u64, PortError> {
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let removed = kept::remove(&tx, kept_id, owner)?;
        copies::are_unwanted(&tx)?;
        if let Some(guard) = guard {
            guard()?;
        }
        tx.commit().map_err(storage)?;
        self.log_owed.store(!cut_the_log(&conn), Ordering::SeqCst);
        Ok(removed)
    }

    fn remove_kept_of_with_guard(
        &self,
        panel_id: &str,
        owner: &TypedOwner,
        guard: Option<&dyn Fn() -> Result<(), PortError>>,
    ) -> Result<u64, PortError> {
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let removed = kept::remove_of(&tx, panel_id, owner)?;
        copies::are_unwanted(&tx)?;
        if let Some(guard) = guard {
            guard()?;
        }
        tx.commit().map_err(storage)?;
        self.log_owed.store(!cut_the_log(&conn), Ordering::SeqCst);
        Ok(removed)
    }

    /// [`StateBackend::commit`] at `now_ms`: the deltas it appends record it,
    /// so a replicating backend sends each one with the same
    /// `created_at_ms` every time.
    pub(crate) fn commit_at(&self, changes: &[Change], now_ms: u64) -> Result<(), PortError> {
        self.commit_as(changes, false, Some(now_ms), None)
    }

    /// As [`LocalSqliteBackend::commit_at`], running `guard` inside the
    /// `BEGIN IMMEDIATE` transaction immediately before `COMMIT`.
    pub(crate) fn commit_at_guarded(
        &self,
        changes: &[Change],
        now_ms: u64,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<(), PortError> {
        self.commit_as(changes, false, Some(now_ms), Some(guard))
    }

    /// Clear the tombstone the floors of `surface_ids` keep: surfaces
    /// deleted here that never left this device, whose deletion a
    /// replicating backend must not answer another device's surface of the
    /// same id with after a restart (Review 3 (Neon), finding 5).
    pub(crate) fn forget_tombstones(&self, surface_ids: &[String]) -> Result<(), PortError> {
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        for surface_id in surface_ids {
            tx.execute(
                "UPDATE surface_floor SET tombstone_rev = NULL WHERE surface_id = ?1",
                [surface_id],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)
    }

    /// The ids of the server's refused commits a replicating backend has
    /// already logged (E03-REQ-11), kept in `meta` under
    /// [`LOGGED_REFUSAL_PREFIX`] so a restart does not log a standing
    /// refusal again.
    pub(crate) fn logged_refusals(&self) -> Result<BTreeSet<String>, PortError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached("SELECT key FROM meta WHERE substr(key, 1, ?1) = ?2")
            .map_err(storage)?;
        let prefix_len = i64::try_from(LOGGED_REFUSAL_PREFIX.len()).map_err(storage)?;
        let keys = stmt
            .query_map(params![prefix_len, LOGGED_REFUSAL_PREFIX], |r| {
                r.get::<_, String>(0)
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        Ok(keys
            .into_iter()
            .filter_map(|key| key.strip_prefix(LOGGED_REFUSAL_PREFIX).map(str::to_owned))
            .collect())
    }

    /// Forget the logged refusals `gone` (no longer standing) and record
    /// `added`, in one transaction: only the rows that change.
    pub(crate) fn change_logged_refusals(
        &self,
        gone: &[String],
        added: &[String],
    ) -> Result<(), PortError> {
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        for id in gone {
            tx.execute(
                "DELETE FROM meta WHERE key = ?1",
                [format!("{LOGGED_REFUSAL_PREFIX}{id}")],
            )
            .map_err(storage)?;
        }
        for id in added {
            tx.execute(
                "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, 1)",
                [format!("{LOGGED_REFUSAL_PREFIX}{id}")],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)
    }

    /// Which of `surface_id`'s stored blobs arrived from a replica.
    pub(crate) fn origins(&self, surface_id: &str) -> Result<Origins, PortError> {
        let conn = self.conn()?;
        let definition_arrived = conn
            .query_row(
                "SELECT definition_arrived FROM surface WHERE surface_id = ?1",
                [surface_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(storage)?
            .is_some_and(|arrived| arrived != 0);
        let snapshot_arrived = conn
            .query_row(
                "SELECT arrived FROM snapshot WHERE surface_id = ?1",
                [surface_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(storage)?
            .is_none_or(|arrived| arrived != 0);
        let mut stmt = conn
            .prepare_cached(
                "SELECT arrived, created_at_ms FROM delta WHERE surface_id = ?1 ORDER BY seq",
            )
            .map_err(storage)?;
        let (deltas_arrived, deltas_created_ms) = stmt
            .query_map([surface_id], |r| {
                Ok((
                    r.get::<_, i64>(0)? != 0,
                    r.get::<_, Option<i64>>(1)?.map(from_sql),
                ))
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?
            .into_iter()
            .unzip();
        Ok(Origins {
            definition_arrived,
            snapshot_arrived,
            deltas_arrived,
            deltas_created_ms,
        })
    }
}

/// Whether `change` takes something away that is to leave the disk.
fn removes(change: &Change) -> bool {
    match change {
        Change::DeleteSurface { .. }
        | Change::EvictSurface { .. }
        | Change::ReplaceState { snapshot: None, .. }
        | Change::KeepState(_)
        | Change::TakeKept { .. }
        | Change::RemoveKept { .. }
        | Change::RemoveKeptOf { .. }
        | Change::RemoveLeft { .. }
        | Change::ExpireKept { .. }
        | Change::DeleteTyped { .. }
        | Change::ClearSurfaceTyped { .. }
        | Change::StripTypedSecrets { .. } => true,
        Change::PutSurface(_)
        | Change::ReplaceState { .. }
        | Change::AppendDelta { .. }
        | Change::AppendAction { .. }
        | Change::DropActions { .. }
        | Change::PutTyped { .. } => false,
    }
}

/// Bring the write-ahead log into the database and cut it to nothing: it holds
/// the pages of before a removal until then. Whether it was cut: another
/// connection that reads right now keeps it, and is not waited for.
fn cut_the_log(conn: &Connection) -> bool {
    let cut = conn
        .busy_timeout(Duration::ZERO)
        .and_then(|()| {
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                r.get::<_, i64>(0)
            })
        })
        .is_ok_and(|busy| busy == 0);
    if !cut {
        tracing::warn!("a2ui: a2ui.db's log was not cut after a removal; the next change tries");
    }
    if let Err(error) = conn.busy_timeout(BUSY) {
        tracing::warn!(%error, "a2ui: a2ui.db's busy timeout was not set again");
    }
    cut
}

/// Ensure `kept_content` has every column of [`KEPT_CONTENT_LATER`]. Skipped if
/// the table itself is absent (damage recovery).
fn ensure_kept_content_columns(tx: &Transaction<'_>) -> Result<(), PortError> {
    let existing: BTreeSet<String> = {
        let mut stmt = tx
            .prepare("PRAGMA table_info(kept_content)")
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)?;
        rows
    };
    if existing.is_empty() {
        return Ok(());
    }
    for (column, ddl) in KEPT_CONTENT_LATER {
        if !existing.contains(column) {
            tx.execute(
                &format!("ALTER TABLE kept_content ADD COLUMN {column} {ddl}"),
                [],
            )
            .map_err(storage)?;
        }
    }
    Ok(())
}

/// How many of [`MIGRATIONS`] a file has.
fn version(conn: &Connection) -> Result<usize, PortError> {
    let applied: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(storage)?;
    usize::try_from(applied).map_err(storage)
}

fn migrate(conn: &mut Connection) -> Result<(), PortError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let applied = version(&tx)?;
    if applied > MIGRATIONS.len() {
        return Err(PortError::Storage(format!(
            "a2ui.db schema version {applied} is newer than this keeper's {}",
            MIGRATIONS.len()
        )));
    }
    for step in &MIGRATIONS[applied..] {
        tx.execute_batch(step).map_err(storage)?;
    }
    ensure_kept_content_columns(&tx)?;
    if applied == MIGRATIONS.len() {
        return tx.commit().map_err(storage);
    }
    if applied == 0 {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![PEER_KEY, to_sql(random_peer()?)],
        )
        .map_err(storage)?;
    }
    copies::begin_anew(&tx, applied)?;
    let version = i64::try_from(MIGRATIONS.len()).map_err(storage)?;
    tx.pragma_update(None, "user_version", version)
        .map_err(storage)?;
    tx.commit().map_err(storage)
}

const SURFACE_COLUMNS: &str = "surface_id, title, definition_rev, definition, revision, \
     owner_token_sha256, last_active_ms, action_seq, epoch, wire_authored, panel_id, restored, \
     unread_restore, origin, saved_origin";

/// A text column of a surface; its bytes may be none of UTF-8, and then it reads
/// with replacement characters and `whole` turns false.
fn text(
    row: &rusqlite::Row<'_>,
    column: usize,
    whole: &mut bool,
) -> rusqlite::Result<Option<String>> {
    match row.get_ref(column)? {
        ValueRef::Text(bytes) => {
            let read = String::from_utf8_lossy(bytes);
            *whole &= matches!(read, std::borrow::Cow::Borrowed(_));
            Ok(Some(read.into_owned()))
        }
        _ => row.get(column),
    }
}

/// The value of `column` as it lies there. A query without that column is a fault
/// of this code and not of the data, and fails in every test.
fn at<'r>(row: &'r rusqlite::Row<'_>, column: &str) -> rusqlite::Result<ValueRef<'r>> {
    let read = row.get_ref(column);
    debug_assert!(
        !matches!(read, Err(rusqlite::Error::InvalidColumnName(_))),
        "the query has no column {column}"
    );
    read
}

/// Who drew a panel, as `origin` and `saved_origin` of a row have it. They are
/// not among the texts that have to be read: where one cannot be, that is not
/// known, and the panel is drawn. What stood there from a saved state is still
/// from one then.
fn told_origins(row: &rusqlite::Row<'_>) -> PanelOrigins {
    let read = |column: &str| match at(row, column) {
        Ok(ValueRef::Text(bytes)) => std::str::from_utf8(bytes).ok().and_then(origin::of_text),
        _ => None,
    };
    let from_saved = !matches!(at(row, "saved_origin"), Ok(ValueRef::Null) | Err(_));
    PanelOrigins {
        own: read("origin"),
        saved: from_saved.then(|| SavedWord(read("saved_origin"))),
    }
}

/// `origins` as the two columns have them.
fn stored_origins(origins: &PanelOrigins) -> Result<(Option<String>, Option<String>), PortError> {
    let text = |origin: &A2uiPanelOrigin| serde_json::to_string(origin).map_err(storage);
    let own = origins.own.as_ref().map(text).transpose()?;
    let saved = match &origins.saved {
        Some(SavedWord(Some(word))) => Some(text(word)?),
        Some(SavedWord(None)) => Some("{}".to_owned()),
        None => None,
    };
    Ok((own, saved))
}

/// A surface's row, and whether every text of it could be read.
fn surface_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(SurfaceRow, bool)> {
    let mut whole = true;
    let read = SurfaceRow {
        surface_id: text(row, 0, &mut whole)?.unwrap_or_default(),
        title: text(row, 1, &mut whole)?,
        definition_rev: from_sql(row.get(2)?),
        definition: text(row, 3, &mut whole)?,
        revision: from_sql(row.get(4)?),
        owner_token_sha256: text(row, 5, &mut whole)?,
        last_active_ms: from_sql(row.get(6)?),
        action_seq: from_sql(row.get(7)?),
        epoch: from_sql(row.get(8)?),
        wire_authored: row.get::<_, i64>(9)? != 0,
        panel_id: text(row, 10, &mut whole)?.unwrap_or_default(),
        restored: row.get::<_, i64>(11)? != 0,
        unread_restore: from_sql(row.get(12)?),
        origins: told_origins(row),
    };
    Ok((read, whole))
}

/// One entry of an action log; `None` where it cannot be read.
fn action(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<ActionRecord>> {
    let mut whole = true;
    let action_id = text(row, 1, &mut whole)?.unwrap_or_default();
    let source_component_id = text(row, 2, &mut whole)?.unwrap_or_default();
    let event = text(row, 3, &mut whole)?.unwrap_or_default();
    let context = text(row, 4, &mut whole)?.unwrap_or_default();
    let context: Option<Map<String, Value>> = serde_json::from_str(&context).ok();
    let (seq, at_ms) = (from_sql(row.get(0)?), from_sql(row.get(5)?));
    Ok(context.filter(|_| whole).map(|context| ActionRecord {
        seq,
        action_id,
        source_component_id,
        event,
        context,
        at_ms,
    }))
}

/// Everything held of the surface `row` names. An action that cannot be read is
/// passed over and said: it takes nothing of the panel with it.
fn stored(conn: &Connection, (row, whole): (SurfaceRow, bool)) -> Result<StoredSurface, PortError> {
    let id = row.surface_id.as_str();
    let snapshot = conn
        .query_row(
            "SELECT bytes, version FROM snapshot WHERE surface_id = ?1",
            [id],
            |r| {
                Ok(SnapshotRow {
                    bytes: r.get(0)?,
                    version: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(storage)?;
    let mut deltas = conn
        .prepare_cached("SELECT bytes FROM delta WHERE surface_id = ?1 ORDER BY seq")
        .map_err(storage)?;
    let deltas = deltas
        .query_map([id], |r| r.get::<_, Vec<u8>>(0))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let mut actions = conn
        .prepare_cached(
            "SELECT seq, action_id, source_component_id, event, context, at_ms \
             FROM action WHERE surface_id = ?1 ORDER BY seq",
        )
        .map_err(storage)?;
    let log = actions
        .query_map([id], action)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let held = log.len();
    let actions: Vec<ActionRecord> = log.into_iter().flatten().collect();
    if actions.len() < held {
        tracing::warn!(
            surface = %crate::store::shown(id),
            passed_over = held - actions.len(),
            "a2ui: stored actions that cannot be read were passed over"
        );
    }
    Ok(StoredSurface {
        row,
        snapshot,
        deltas,
        actions,
        unreadable: !whole,
    })
}

fn held_deltas(tx: &Transaction<'_>, surface_id: &str) -> Result<usize, PortError> {
    let held: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM delta WHERE surface_id = ?1",
            [surface_id],
            |r| r.get(0),
        )
        .map_err(storage)?;
    usize::try_from(held).map_err(storage)
}

/// The floor of `surface_id`, absent = none.
fn floor(conn: &Connection, surface_id: &str) -> Result<Floor, PortError> {
    conn.query_row(
        "SELECT epoch, revision, tombstone_rev FROM surface_floor WHERE surface_id = ?1",
        [surface_id],
        |r| {
            Ok(Floor {
                epoch: from_sql(r.get(0)?),
                revision: from_sql(r.get(1)?),
                tombstone_rev: r.get::<_, Option<i64>>(2)?.map(from_sql),
            })
        },
    )
    .optional()
    .map(Option::unwrap_or_default)
    .map_err(storage)
}

/// Raise the floor of the surface about to go ([`Floor::raised`]): what
/// the store's own in-memory floor holds, so a surface re-created after a
/// reopen starts above the batch that removed the old one, and a deleted
/// one's tombstone outlives it.
fn raise_floor(tx: &Transaction<'_>, surface_id: &str, deleted: bool) -> Result<(), PortError> {
    let gone = tx
        .query_row(
            &format!("SELECT {SURFACE_COLUMNS} FROM surface WHERE surface_id = ?1"),
            [surface_id],
            surface_row,
        )
        .optional()
        .map_err(storage)?;
    let Some((row, _)) = gone else {
        return Ok(());
    };
    let raised = floor(tx, surface_id)?.raised(&row, deleted);
    tx.execute(
        "INSERT INTO surface_floor (surface_id, epoch, revision, tombstone_rev) \
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (surface_id) DO UPDATE SET \
         epoch = excluded.epoch, revision = excluded.revision, \
         tombstone_rev = excluded.tombstone_rev",
        params![
            surface_id,
            to_sql(raised.epoch),
            to_sql(raised.revision),
            raised.tombstone_rev.map(to_sql)
        ],
    )
    .map_err(storage)?;
    Ok(())
}

/// Whether a compaction of `surface_id` covering its first `covered`
/// deltas folds in anything of this device's own: one of those deltas, or
/// the snapshot it replaces.
fn folds_own(tx: &Transaction<'_>, surface_id: &str, covered: usize) -> Result<bool, PortError> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM snapshot WHERE surface_id = ?1 AND arrived = 0) \
         OR EXISTS (SELECT 1 FROM (SELECT arrived FROM delta WHERE surface_id = ?1 \
         ORDER BY seq LIMIT ?2) WHERE arrived = 0)",
        params![surface_id, i64::try_from(covered).map_err(storage)?],
        |r| r.get::<_, bool>(0),
    )
    .map_err(storage)
}

/// Apply `change`; `arrived` marks the blobs it stores as a replica's, and
/// a delta it appends records `created_ms`; `just_kept` gathers the states it keeps
/// for [`kept::trim`]. Returns `true` when the change
/// removed or replaced data whose old pages should be checkpointed out of the
/// WAL.
fn apply(
    tx: &Transaction<'_>,
    change: &Change,
    arrived: bool,
    created_ms: Option<u64>,
    just_kept: &mut kept::JustKept,
) -> Result<bool, PortError> {
    match change {
        Change::PutSurface(row) => {
            let (origin, saved_origin) = stored_origins(&row.origins)?;
            tx.prepare_cached(&format!(
                "INSERT INTO surface ({SURFACE_COLUMNS}, definition_arrived) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
                 ON CONFLICT (surface_id) DO UPDATE SET \
                 definition_arrived = CASE WHEN surface.definition IS excluded.definition \
                 AND surface.title IS excluded.title \
                 AND surface.definition_rev = excluded.definition_rev \
                 AND surface.epoch = excluded.epoch \
                 THEN surface.definition_arrived ELSE excluded.definition_arrived END, \
                 title = excluded.title, \
                 definition_rev = excluded.definition_rev, definition = excluded.definition, \
                 revision = excluded.revision, owner_token_sha256 = excluded.owner_token_sha256, \
                 last_active_ms = excluded.last_active_ms, action_seq = excluded.action_seq, \
                 epoch = excluded.epoch, wire_authored = excluded.wire_authored, \
                 panel_id = excluded.panel_id, restored = excluded.restored, \
                 unread_restore = excluded.unread_restore, origin = excluded.origin, \
                 saved_origin = excluded.saved_origin"
            ))
            .and_then(|mut stmt| {
                stmt.execute(params![
                    row.surface_id,
                    row.title,
                    to_sql(row.definition_rev),
                    row.definition,
                    to_sql(row.revision),
                    row.owner_token_sha256,
                    to_sql(row.last_active_ms),
                    to_sql(row.action_seq),
                    to_sql(row.epoch),
                    i64::from(row.wire_authored),
                    row.panel_id,
                    i64::from(row.restored),
                    to_sql(row.unread_restore),
                    origin,
                    saved_origin,
                    i64::from(arrived),
                ])
            })
            .map_err(storage)?;
        }
        Change::DeleteSurface { surface_id } | Change::EvictSurface { surface_id } => {
            raise_floor(
                tx,
                surface_id,
                matches!(change, Change::DeleteSurface { .. }),
            )?;
            tx.execute("DELETE FROM surface WHERE surface_id = ?1", [surface_id])
                .map_err(storage)?;
        }
        Change::ReplaceState {
            surface_id,
            snapshot,
            covered,
        } => {
            let held = held_deltas(tx, surface_id)?;
            if *covered > held {
                return Err(PortError::Storage(format!(
                    "a compaction covers {covered} deltas of {held} held"
                )));
            }
            match snapshot {
                Some(snapshot) => {
                    // A compaction an arrival triggers is the replica's only
                    // when all it folds in arrived too: one that covers an
                    // own delta or replaces an own snapshot carries this
                    // device's edits, which a restart must still send
                    // (Review 3 (Neon), finding 3).
                    let arrived = arrived && !folds_own(tx, surface_id, *covered)?;
                    tx.execute(
                        "INSERT INTO snapshot (surface_id, bytes, version, arrived) \
                         VALUES (?1, ?2, ?3, ?4) \
                         ON CONFLICT (surface_id) DO UPDATE SET bytes = excluded.bytes, \
                         version = excluded.version, arrived = excluded.arrived",
                        params![
                            surface_id,
                            snapshot.bytes,
                            snapshot.version,
                            i64::from(arrived)
                        ],
                    )
                    .map_err(storage)?
                }
                None => tx
                    .execute("DELETE FROM snapshot WHERE surface_id = ?1", [surface_id])
                    .map_err(storage)?,
            };
            tx.execute(
                "DELETE FROM delta WHERE surface_id = ?1 AND seq IN \
                 (SELECT seq FROM delta WHERE surface_id = ?1 ORDER BY seq LIMIT ?2)",
                params![surface_id, i64::try_from(*covered).map_err(storage)?],
            )
            .map_err(storage)?;
        }
        Change::AppendDelta { surface_id, bytes } => {
            tx.prepare_cached(
                "INSERT INTO delta (surface_id, seq, bytes, arrived, created_at_ms) VALUES (?1, \
                 (SELECT COALESCE(MAX(seq), 0) + 1 FROM delta WHERE surface_id = ?1), ?2, ?3, ?4)",
            )
            .and_then(|mut stmt| {
                stmt.execute(params![
                    surface_id,
                    bytes,
                    i64::from(arrived),
                    created_ms.map(to_sql)
                ])
            })
            .map_err(storage)?;
        }
        Change::AppendAction { surface_id, action } => {
            let context = serde_json::to_string(&action.context).map_err(storage)?;
            tx.prepare_cached(
                "INSERT INTO action (surface_id, seq, action_id, source_component_id, event, \
                 context, at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .and_then(|mut stmt| {
                stmt.execute(params![
                    surface_id,
                    to_sql(action.seq),
                    action.action_id,
                    action.source_component_id,
                    action.event,
                    context,
                    to_sql(action.at_ms),
                ])
            })
            .map_err(storage)?;
        }
        Change::DropActions {
            surface_id,
            through_seq,
        } => {
            tx.execute(
                "DELETE FROM action WHERE surface_id = ?1 AND seq <= ?2",
                params![surface_id, to_sql(*through_seq)],
            )
            .map_err(storage)?;
        }
        Change::KeepState(state) => kept::keep(tx, state, just_kept)?,
        Change::TakeKept { kept_id, owner } => kept::take(tx, kept_id, owner)?,
        Change::RemoveKept { kept_id, owner } => {
            let _ = kept::remove(tx, kept_id, owner)?;
            copies::are_unwanted(tx)?;
        }
        Change::RemoveKeptOf { panel_id, owner } => {
            let _ = kept::remove_of(tx, panel_id, owner)?;
            copies::are_unwanted(tx)?;
        }
        Change::RemoveLeft { surface_id, owner } => {
            kept::ensure_left_removable(tx, surface_id, owner)?;
            raise_floor(tx, surface_id, false)?;
            tx.execute("DELETE FROM surface WHERE surface_id = ?1", [surface_id])
                .map_err(storage)?;
            kept::left_is_removed(tx)?;
            copies::are_unwanted(tx)?;
        }
        Change::ExpireKept { now_ms } => kept::expire(tx, *now_ms)?,
        Change::PutTyped {
            surface_id,
            owner,
            typed,
            bytes,
            updated_at_ms,
        } => {
            return kept::put_typed(tx, surface_id, owner, typed, *bytes, *updated_at_ms);
        }
        Change::DeleteTyped { surface_id, owner } => kept::delete_typed(tx, surface_id, owner)?,
        Change::ClearSurfaceTyped { surface_id } => kept::clear_surface_typed(tx, surface_id)?,
        Change::StripTypedSecrets {
            surface_id,
            secret_paths,
        } => {
            return kept::strip_surface_typed_secrets(tx, surface_id, secret_paths);
        }
    }
    Ok(removes(change))
}

impl StateBackend for LocalSqliteBackend {
    fn peer_id(&self) -> Result<PeerId, PortError> {
        let conn = self.conn()?;
        let peer: i64 = conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [PEER_KEY], |r| {
                r.get(0)
            })
            .map_err(storage)?;
        Ok(PeerId(from_sql(peer)))
    }

    fn load(&self) -> Result<Vec<StoredSurface>, PortError> {
        let conn = self.conn()?;
        let rows = {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {SURFACE_COLUMNS} FROM surface ORDER BY surface_id"
                ))
                .map_err(storage)?;
            let rows = stmt
                .query_map([], surface_row)
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            rows
        };
        rows.into_iter()
            .filter(|(row, whole)| {
                // An id that is no UTF-8 names no surface: nothing can reach
                // the row, and nothing touches it.
                let named = *whole || !row.surface_id.contains(char::REPLACEMENT_CHARACTER);
                if !named {
                    tracing::warn!("a2ui: a stored surface whose id cannot be read was left");
                }
                named
            })
            .map(|row| stored(&conn, row))
            .collect()
    }

    fn kept(&self, now_ms: u64, owner: &TypedOwner) -> Result<Vec<KeptRow>, PortError> {
        let conn = self.conn()?;
        kept::all(&conn, now_ms, owner)
    }

    fn kept_whole(
        &self,
        kept_id: &str,
        now_ms: u64,
        owner: &TypedOwner,
    ) -> Result<Option<KeptWhole>, PortError> {
        let conn = self.conn()?;
        kept::whole(&conn, kept_id, now_ms, owner)
    }

    fn typed_get(&self, surface_id: &str, owner: &TypedOwner) -> Result<Option<String>, PortError> {
        let conn = self.conn()?;
        kept::typed_get(&conn, surface_id, owner)
    }

    fn surface_typed_raw(&self, surface_id: &str) -> Result<Vec<Option<String>>, PortError> {
        let conn = self.conn()?;
        kept::surface_typed_raw(&conn, surface_id)
    }

    fn typed_dropped(&self, owner: &TypedOwner) -> Result<u64, PortError> {
        let conn = self.conn()?;
        kept::typed_dropped(&conn, owner)
    }

    fn remove_kept(&self, kept_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
        self.remove_kept_with_guard(kept_id, owner, None)
    }

    fn remove_kept_guarded(
        &self,
        kept_id: &str,
        owner: &TypedOwner,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<u64, PortError> {
        self.remove_kept_with_guard(kept_id, owner, Some(guard))
    }

    fn remove_kept_of(&self, panel_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
        self.remove_kept_of_with_guard(panel_id, owner, None)
    }

    fn remove_kept_of_guarded(
        &self,
        panel_id: &str,
        owner: &TypedOwner,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<u64, PortError> {
        self.remove_kept_of_with_guard(panel_id, owner, Some(guard))
    }

    /// `secure_delete` overwrites a cell that is deleted, and not what is left of
    /// one that moved to another page before that. Only a rewrite of the whole
    /// file followed by a clean WAL truncation has none of it.
    fn wipe(&self, now_ms: u64) -> Result<(), PortError> {
        let mut conn = self.conn()?;
        // One that cannot be removed holds the rest of it up no longer than its answer.
        let unwanted = copies::let_go_of_unwanted(&conn, self.dir());
        if let Err(error) = copies::grow_old(&mut conn, self.dir(), now_ms) {
            tracing::warn!(%error, "a2ui: the copies of a2ui.db were not looked at");
        }
        let due = kept::wipe_due(&conn, now_ms)?;
        let log_owed = self.log_owed.load(Ordering::SeqCst);
        if !due && !log_owed {
            return unwanted;
        }
        if !cut_the_log(&conn) {
            self.log_owed.store(true, Ordering::SeqCst);
            return Err(PortError::Storage(
                "a2ui.db's log is being read and was not cut".to_owned(),
            ));
        }
        if due {
            if let Err(error) = conn.execute_batch("VACUUM") {
                self.log_owed.store(true, Ordering::SeqCst);
                return Err(storage(error));
            }
            if !cut_the_log(&conn) {
                self.log_owed.store(true, Ordering::SeqCst);
                return Err(PortError::Storage(
                    "a2ui.db's log is being read and was not cut".to_owned(),
                ));
            }
            self.log_owed.store(false, Ordering::SeqCst);
            kept::wiped(&conn, now_ms)?;
            let _ = cut_the_log(&conn);
        } else {
            self.log_owed.store(false, Ordering::SeqCst);
        }
        unwanted
    }

    fn floors(&self) -> Result<Floors, PortError> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare("SELECT surface_id, epoch, revision, tombstone_rev FROM surface_floor")
            .map_err(storage)?;
        let floors = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    Floor {
                        epoch: from_sql(r.get(1)?),
                        revision: from_sql(r.get(2)?),
                        tombstone_rev: r.get::<_, Option<i64>>(3)?.map(from_sql),
                    },
                ))
            })
            .map_err(storage)?
            .collect::<Result<Floors, _>>()
            .map_err(storage)?;
        Ok(floors)
    }

    fn surface(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &format!("SELECT {SURFACE_COLUMNS} FROM surface WHERE surface_id = ?1"),
                [surface_id],
                surface_row,
            )
            .optional()
            .map_err(storage)?;
        row.map(|row| stored(&conn, row)).transpose()
    }

    /// One `IMMEDIATE` transaction: every change or none.
    fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
        self.commit_as(changes, false, None, None)
    }

    /// One `IMMEDIATE` transaction guarded immediately before `COMMIT`.
    fn commit_guarded(
        &self,
        changes: &[Change],
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<(), PortError> {
        self.commit_as(changes, false, None, Some(guard))
    }

    /// As [`StateBackend::commit`], its blobs marked as a replica's.
    fn commit_arrival(&self, changes: &[Change]) -> Result<(), PortError> {
        self.commit_as(changes, true, None, None)
    }

    /// No remote side: nothing arrives, so the callback is never called.
    fn on_remote(&self, _callback: RemoteCallback) {}
}

/// Take a store's file back to schema `version` (5 to 8), with everything in
/// it: what a keeper of before left. Its columns are held against those that
/// version's own steps make.
#[cfg(test)]
pub(crate) fn back_to(version: usize, data_dir: &Path) {
    let columns = |conn: &Connection| -> Vec<(String, String)> {
        let sql = "SELECT m.name, c.name FROM sqlite_master m JOIN pragma_table_info(m.name) c \
                   WHERE m.type = 'table' ORDER BY m.name, c.cid";
        let mut stmt = conn.prepare(sql).expect("a query");
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)));
        rows.expect("rows")
            .collect::<Result<_, _>>()
            .expect("columns")
    };
    let before = Connection::open_in_memory().expect("a database");
    for step in &MIGRATIONS[..version] {
        before.execute_batch(step).expect("a step");
    }
    let conn = Connection::open(data_dir.join(DIR).join(FILE)).expect("the file");
    conn.execute_batch(
        "ALTER TABLE surface DROP COLUMN origin; ALTER TABLE surface DROP COLUMN saved_origin; \
         ALTER TABLE kept_content DROP COLUMN origin; \
         ALTER TABLE kept_content DROP COLUMN saved_origin;",
    )
    .expect("back to v8");
    if version < 8 {
        conn.execute_batch(
            "DROP TABLE kept_typed_dropped; DROP TABLE kept_typed; DROP TABLE typed;",
        )
        .expect("back to v7");
    }
    if version < 7 {
        conn.execute_batch(
            "DROP TABLE kept_blob; DROP TABLE kept_content; DROP TABLE kept; \
             ALTER TABLE surface DROP COLUMN unread_restore; \
             DELETE FROM meta WHERE key LIKE 'kept_%';",
        )
        .expect("back to v6");
    }
    if version < 6 {
        conn.execute_batch(
            "ALTER TABLE surface DROP COLUMN restored; \
             ALTER TABLE surface DROP COLUMN panel_id;",
        )
        .expect("back to v5");
    }
    conn.pragma_update(None, "user_version", i64::try_from(version).expect("n"))
        .expect("a version");
    assert_eq!(columns(&conn), columns(&before));
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_a2ui_api::CODEC_HEADER;

    fn row(id: &str) -> SurfaceRow {
        SurfaceRow {
            surface_id: id.to_owned(),
            title: Some("T".to_owned()),
            definition_rev: 1,
            definition: Some("{}".to_owned()),
            revision: 1,
            owner_token_sha256: None,
            last_active_ms: u64::MAX - 1,
            action_seq: 0,
            epoch: 3,
            wire_authored: true,
            panel_id: "0123456789abcdef0123456789abcdef".to_owned(),
            restored: true,
            unread_restore: 7,
            origins: PanelOrigins {
                own: Some(A2uiPanelOrigin {
                    told_by: keeper_a2ui_api::A2uiToldBy::T3,
                    agent: Some("Sedge".to_owned()),
                    t3_environment: None,
                    t3_thread: Some("thread-1".to_owned()),
                }),
                saved: Some(SavedWord(None)),
            },
        }
    }

    fn blob(tag: u8) -> Vec<u8> {
        let mut bytes = CODEC_HEADER.to_vec();
        bytes.push(tag);
        bytes
    }

    #[test]
    fn the_peer_id_is_created_once_and_kept() {
        let dir = tempfile::tempdir().expect("dir");
        let first = LocalSqliteBackend::open(dir.path()).expect("open");
        let peer = first.peer_id().expect("peer");
        assert_ne!(peer.0, u64::MAX);
        assert!(first.path().ends_with("a2ui/a2ui.db"));
        drop(first);
        let again = LocalSqliteBackend::open(dir.path()).expect("reopen");
        assert_eq!(again.peer_id().expect("peer"), peer);
        let other = tempfile::tempdir().expect("dir");
        let other = LocalSqliteBackend::open(other.path()).expect("open");
        assert_ne!(other.peer_id().expect("peer"), peer);
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        drop(LocalSqliteBackend::open(dir.path()).expect("open"));
        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("conn");
        conn.pragma_update(None, "user_version", 99).expect("bump");
        drop(conn);
        assert!(matches!(
            LocalSqliteBackend::open(dir.path()),
            Err(PortError::Storage(_))
        ));
    }

    fn floor_of(backend: &LocalSqliteBackend, id: &str) -> Option<Floor> {
        backend.floors().expect("floors").get(id).copied()
    }

    /// A v1 file gains the v2 and v3 columns (epoch 0, no agent's write,
    /// blobs its own) and keeps its rows; v2's store-wide floors go. A
    /// removal raises only the removed id's floor, to the row's epoch and
    /// its removal batch's revision (the row's + 1), never lowers it, keeps
    /// a deleted tombstone's `definition_rev` (an eviction clears it), and
    /// survives a reopen (Review 2 (Neon), finding 1).
    #[test]
    fn a_v1_file_migrates_and_removals_raise_their_own_floor() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join(DIR)).expect("dir");
        let conn = Connection::open(dir.path().join(DIR).join(FILE)).expect("conn");
        conn.execute_batch(MIGRATIONS[0]).expect("v1");
        conn.execute("INSERT INTO meta (key, value) VALUES ('peer_id', 7)", [])
            .expect("peer");
        conn.execute(
            "INSERT INTO surface (surface_id, title, definition_rev, definition, revision, \
             owner_token_sha256, last_active_ms, action_seq) \
             VALUES ('old', NULL, 1, '{}', 4, NULL, 5, 0)",
            [],
        )
        .expect("row");
        conn.execute(
            "INSERT INTO snapshot (surface_id, bytes, version) VALUES ('old', x'00', x'00')",
            [],
        )
        .expect("snapshot");
        conn.pragma_update(None, "user_version", 1).expect("v1");
        conn.execute_batch(MIGRATIONS[1]).expect("v2");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('epoch_floor', 9007199254740991)",
            [],
        )
        .expect("a v2 floor");
        conn.pragma_update(None, "user_version", 2).expect("v2");
        drop(conn);

        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        assert_eq!(backend.peer_id().expect("peer"), PeerId(7));
        let old = backend.surface("old").expect("read").expect("held").row;
        assert_eq!((old.epoch, old.wire_authored, old.revision), (0, false, 4));
        assert_eq!(backend.floors().expect("floors"), Floors::new());
        assert!(!backend.origins("old").expect("origins").snapshot_arrived);
        let left: i64 = backend
            .conn()
            .expect("conn")
            .query_row(
                "SELECT COUNT(*) FROM meta WHERE key NOT LIKE 'kept_%'",
                [],
                |r| r.get(0),
            )
            .expect("meta");
        assert_eq!(left, 1, "only the peer id is left in meta");

        let mut high = row("high");
        high.epoch = 9;
        high.revision = 2;
        let mut gone = row("gone");
        gone.epoch = 4;
        gone.definition = None;
        gone.title = None;
        gone.definition_rev = 6;
        backend
            .commit(&[
                Change::PutSurface(row("orders")),
                Change::PutSurface(high),
                Change::PutSurface(gone.clone()),
            ])
            .expect("put");
        backend
            .commit(&[Change::DeleteSurface {
                surface_id: "old".to_owned(),
            }])
            .expect("delete");
        assert_eq!(
            floor_of(&backend, "old"),
            Some(Floor {
                epoch: 0,
                revision: 5,
                tombstone_rev: None
            })
        );
        assert_eq!(floor_of(&backend, "high"), None, "no other id is raised");
        backend
            .commit(&[
                Change::EvictSurface {
                    surface_id: "high".to_owned(),
                },
                Change::DeleteSurface {
                    surface_id: "gone".to_owned(),
                },
                Change::DeleteSurface {
                    surface_id: "never".to_owned(),
                },
            ])
            .expect("remove");
        assert_eq!(
            floor_of(&backend, "high"),
            Some(Floor {
                epoch: 9,
                revision: 3,
                tombstone_rev: None
            })
        );
        let tombstone = Floor {
            epoch: 4,
            revision: 2,
            tombstone_rev: Some(6),
        };
        assert_eq!(floor_of(&backend, "gone"), Some(tombstone));
        assert_eq!(floor_of(&backend, "never"), None);
        // A lower re-created row lowers nothing; an eviction of a newer
        // document clears the tombstone.
        let mut lower = row("gone");
        lower.epoch = 1;
        lower.revision = 1;
        backend
            .commit(&[
                Change::PutSurface(lower),
                Change::EvictSurface {
                    surface_id: "gone".to_owned(),
                },
            ])
            .expect("evict lower");
        assert_eq!(floor_of(&backend, "gone"), Some(tombstone));
        let mut newer = row("gone");
        newer.epoch = 5;
        backend
            .commit(&[
                Change::PutSurface(newer),
                Change::EvictSurface {
                    surface_id: "gone".to_owned(),
                },
            ])
            .expect("evict newer");
        assert_eq!(
            floor_of(&backend, "gone"),
            Some(Floor {
                epoch: 5,
                revision: 2,
                tombstone_rev: None
            })
        );
        assert_eq!(backend.surface("high").expect("read"), None);
        let floors = backend.floors().expect("floors");
        drop(backend);
        let again = LocalSqliteBackend::open(dir.path()).expect("reopen");
        assert_eq!(again.floors().expect("floors"), floors);
    }

    /// D-125: a file of schema v5 opens, every panel in it gets an id of its
    /// own, none of them reads as restored, and the ids stay.
    #[test]
    fn a_v5_file_gives_every_old_panel_an_id() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join(DIR)).expect("dir");
        let conn = Connection::open(dir.path().join(DIR).join(FILE)).expect("conn");
        for step in &MIGRATIONS[..5] {
            conn.execute_batch(step).expect("a step");
        }
        conn.execute("INSERT INTO meta (key, value) VALUES ('peer_id', 7)", [])
            .expect("peer");
        let ids = ["orders", "ferry", "gone"];
        for id in ids {
            conn.execute(
                "INSERT INTO surface (surface_id, title, definition_rev, definition, revision, \
                 owner_token_sha256, last_active_ms, action_seq, epoch, wire_authored, \
                 definition_arrived) VALUES (?1, 'T', 2, ?2, 4, 'ab', 5, 6, 7, 1, 1)",
                params![id, (id != "gone").then_some("{}")],
            )
            .expect("row");
        }
        conn.pragma_update(None, "user_version", 5).expect("v5");
        drop(conn);

        let backend = LocalSqliteBackend::open(dir.path()).expect("a v5 file opens");
        let rows = |backend: &LocalSqliteBackend| -> Vec<SurfaceRow> {
            let held = backend.load().expect("load");
            held.into_iter().map(|stored| stored.row).collect()
        };
        let first = rows(&backend);
        assert_eq!(first.len(), ids.len());
        let mut seen = BTreeSet::new();
        for row in &first {
            assert_eq!(row.panel_id.len(), 32, "{row:?}");
            let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
            assert!(row.panel_id.bytes().all(hex), "{row:?}");
            assert!(seen.insert(row.panel_id.clone()), "an id of its own");
            assert!(!row.restored);
            assert_eq!(
                (row.definition_rev, row.revision, row.epoch, row.action_seq),
                (2, 4, 7, 6),
                "the rest is as it was"
            );
            assert!(row.wire_authored);
        }
        drop(backend);
        let again = LocalSqliteBackend::open(dir.path()).expect("reopen");
        assert_eq!(rows(&again), first, "given once");
    }

    /// Review 2 (Neon), finding 3: an arrival's blobs are marked as a
    /// replica's, this device's own are not, and a compaction's snapshot
    /// takes its commit's origin. Review 3 (Neon), finding 3: a compaction
    /// an arrival triggers is the replica's only when everything it folds
    /// in arrived too: one that covers an own delta, or replaces an own
    /// snapshot, is this device's, so a restart still sends those edits.
    #[test]
    fn blobs_remember_where_they_came_from() {
        let dir = tempfile::tempdir().expect("dir");
        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        let delta = |tag| Change::AppendDelta {
            surface_id: "orders".to_owned(),
            bytes: blob(tag),
        };
        backend
            .commit(&[Change::PutSurface(row("orders"))])
            .expect("own");
        backend.commit_arrival(&[delta(1)]).expect("arrived");
        backend.commit(&[delta(2)]).expect("own");
        backend.commit_arrival(&[delta(3)]).expect("arrived");
        let origins = backend.origins("orders").expect("origins");
        assert_eq!(origins.deltas_arrived, vec![true, false, true]);
        assert!(origins.snapshot_arrived, "no snapshot is nothing to upload");
        let compact = |covered| Change::ReplaceState {
            surface_id: "orders".to_owned(),
            snapshot: Some(SnapshotRow {
                bytes: blob(9),
                version: vec![1],
            }),
            covered,
        };
        let origins = |backend: &LocalSqliteBackend| backend.origins("orders").expect("origins");
        // Only an arrived delta folded in, no snapshot replaced: arrived.
        backend.commit_arrival(&[compact(1)]).expect("arrived");
        assert!(origins(&backend).snapshot_arrived);
        assert_eq!(origins(&backend).deltas_arrived, vec![false, true]);
        // An arrived snapshot replaced, nothing folded in: still arrived.
        backend.commit_arrival(&[compact(0)]).expect("arrived");
        assert!(origins(&backend).snapshot_arrived);
        // An own delta folded in: this device's.
        backend.commit_arrival(&[compact(1)]).expect("arrived");
        assert!(
            !origins(&backend).snapshot_arrived,
            "an own delta folded in"
        );
        assert_eq!(origins(&backend).deltas_arrived, vec![true]);
        // An own snapshot replaced: this device's, whatever it folds in.
        backend.commit_arrival(&[compact(1)]).expect("arrived");
        assert!(
            !origins(&backend).snapshot_arrived,
            "an own snapshot replaced"
        );
        assert!(origins(&backend).deltas_arrived.is_empty());
        backend.commit(&[compact(0)]).expect("own compaction");
        assert!(!origins(&backend).snapshot_arrived);
    }

    /// keeper-hq E04.2: an own delta records when it was first written,
    /// so it is sent again with the same `created_at_ms`; an arrived one,
    /// or one written with no time, records none.
    #[test]
    fn a_delta_records_when_it_was_first_written() {
        let dir = tempfile::tempdir().expect("dir");
        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        let delta = |tag| Change::AppendDelta {
            surface_id: "orders".to_owned(),
            bytes: blob(tag),
        };
        backend
            .commit_at(&[Change::PutSurface(row("orders")), delta(1)], 42)
            .expect("own");
        backend.commit_arrival(&[delta(2)]).expect("arrived");
        backend.commit(&[delta(3)]).expect("no time");
        assert_eq!(
            backend
                .origins("orders")
                .expect("origins")
                .deltas_created_ms,
            vec![Some(42), None, None]
        );
    }

    #[test]
    fn changes_round_trip_and_compaction_drops_covered_deltas() {
        let dir = tempfile::tempdir().expect("dir");
        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        let action = ActionRecord {
            seq: 1,
            action_id: "01J0000000000000000000000A".to_owned(),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: serde_json::json!({"n": 1})
                .as_object()
                .cloned()
                .expect("map"),
            at_ms: 5,
        };
        backend
            .commit(&[
                Change::PutSurface(row("orders")),
                Change::ReplaceState {
                    surface_id: "orders".to_owned(),
                    snapshot: Some(SnapshotRow {
                        bytes: blob(0),
                        version: vec![1],
                    }),
                    covered: 0,
                },
                Change::AppendDelta {
                    surface_id: "orders".to_owned(),
                    bytes: blob(1),
                },
                Change::AppendDelta {
                    surface_id: "orders".to_owned(),
                    bytes: blob(2),
                },
                Change::AppendDelta {
                    surface_id: "orders".to_owned(),
                    bytes: blob(3),
                },
                Change::AppendAction {
                    surface_id: "orders".to_owned(),
                    action: action.clone(),
                },
            ])
            .expect("commit");
        let held = backend.surface("orders").expect("read").expect("held");
        assert_eq!(held.row, row("orders"));
        assert_eq!(held.deltas, vec![blob(1), blob(2), blob(3)]);
        assert_eq!(held.actions, vec![action]);

        backend
            .commit(&[Change::ReplaceState {
                surface_id: "orders".to_owned(),
                snapshot: Some(SnapshotRow {
                    bytes: blob(9),
                    version: vec![2],
                }),
                covered: 2,
            }])
            .expect("compact");
        let held = backend.surface("orders").expect("read").expect("held");
        assert_eq!(held.deltas, vec![blob(3)]);
        assert_eq!(held.snapshot.expect("snapshot").bytes, blob(9));

        let too_many = backend.commit(&[
            Change::AppendDelta {
                surface_id: "orders".to_owned(),
                bytes: blob(4),
            },
            Change::ReplaceState {
                surface_id: "orders".to_owned(),
                snapshot: None,
                covered: 5,
            },
        ]);
        assert!(matches!(too_many, Err(PortError::Storage(_))));
        let held = backend.surface("orders").expect("read").expect("held");
        assert_eq!(held.deltas, vec![blob(3)], "all or none");

        backend
            .commit(&[Change::DropActions {
                surface_id: "orders".to_owned(),
                through_seq: 1,
            }])
            .expect("drop");
        assert!(backend
            .surface("orders")
            .expect("read")
            .expect("held")
            .actions
            .is_empty());
        backend
            .commit(&[Change::DeleteSurface {
                surface_id: "orders".to_owned(),
            }])
            .expect("delete");
        assert_eq!(backend.surface("orders").expect("read"), None);
        assert!(backend.load().expect("load").is_empty());
        let conn = Connection::open(backend.path()).expect("conn");
        let left: i64 = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM snapshot) + (SELECT COUNT(*) FROM delta)",
                [],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(left, 0, "the cascade removed state");
    }

    /// LOW 6: reopening an earlier branch-v7 DB missing `raw_has_snapshot`,
    /// `raw_delta_count`, `raw_digest`, and `undo_*` adds those columns cleanly,
    /// keeps pre-existing JSON kept states readable, and marks pre-existing
    /// integrity-less raw states as `state_lost = true`.
    #[test]
    fn older_v7_kept_content_adds_missing_columns_and_guards_raw_rows() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join(DIR)).expect("dir");
        let conn = Connection::open(dir.path().join(DIR).join(FILE)).expect("conn");
        for step in &MIGRATIONS[..6] {
            conn.execute_batch(step).expect("v1..v6");
        }
        conn.execute("INSERT INTO meta (key, value) VALUES ('peer_id', 11)", [])
            .expect("peer");
        // Create an earlier dev v7 `kept_content` without `raw_*` or `undo_*`.
        conn.execute_batch(
            "CREATE TABLE kept (
                seq INTEGER PRIMARY KEY,
                kept_id TEXT NOT NULL UNIQUE,
                panel_id TEXT NOT NULL,
                surface_id TEXT NOT NULL,
                why TEXT NOT NULL,
                weight INTEGER NOT NULL,
                kept_at_ms INTEGER NOT NULL,
                counted_from_ms INTEGER NOT NULL,
                wire_authored INTEGER NOT NULL,
                bytes INTEGER NOT NULL,
                raw INTEGER NOT NULL,
                title TEXT
            ) STRICT;
            CREATE TABLE kept_content (
                seq INTEGER PRIMARY KEY REFERENCES kept ON DELETE CASCADE,
                definition TEXT,
                state TEXT
            ) STRICT;
            CREATE TABLE kept_blob (
                kept_seq INTEGER NOT NULL REFERENCES kept ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                bytes BLOB NOT NULL,
                PRIMARY KEY (kept_seq, seq)
            ) STRICT;
            ALTER TABLE surface ADD COLUMN unread_restore INTEGER NOT NULL DEFAULT 0;",
        )
        .expect("old v7 schema");
        conn.execute(
            "INSERT INTO kept (seq, kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
             counted_from_ms, wire_authored, bytes, raw, title) \
             VALUES (1, 'json-1', 'p1', 's1', 'dismissed', 3, 1766016000000, 0, 1, 50, 0, 'J')",
            [],
        )
        .expect("json kept");
        conn.execute(
            "INSERT INTO kept_content (seq, definition, state) \
             VALUES (1, '{\"catalog_id\":\"keeper:a2ui/v1\",\"components\":[]}', '{\"ok\":1}')",
            [],
        )
        .expect("json content");
        conn.execute(
            "INSERT INTO kept (seq, kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
             counted_from_ms, wire_authored, bytes, raw, title) \
             VALUES (2, 'raw-1', 'p2', 's2', 'restored_over', 3, 1766016000000, 0, 1, 50, 1, 'R')",
            [],
        )
        .expect("raw kept");
        conn.execute(
            "INSERT INTO kept_content (seq, definition, state) \
             VALUES (2, '{\"catalog_id\":\"keeper:a2ui/v1\",\"components\":[]}', NULL)",
            [],
        )
        .expect("raw content");
        conn.execute(
            "INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (2, 0, x'010203')",
            [],
        )
        .expect("raw blob");
        conn.pragma_update(None, "user_version", 7).expect("v7");
        drop(conn);

        let backend = LocalSqliteBackend::open(dir.path()).expect("open older v7");

        // Verify all expected columns now exist on `kept_content`.
        let cols: BTreeSet<String> = backend
            .conn()
            .expect("conn")
            .prepare("PRAGMA table_info(kept_content)")
            .expect("pragma")
            .query_map([], |r| r.get::<_, String>(1))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("cols");
        for expected in [
            "raw_has_snapshot",
            "raw_delta_count",
            "raw_digest",
            "undo_epoch",
            "undo_definition_rev",
            "undo_revision",
        ] {
            assert!(cols.contains(expected), "missing column {expected}");
        }

        let json_whole = backend
            .kept_whole("json-1", 1_766_016_000_000, &TypedOwner::local_unpaired())
            .expect("read json")
            .expect("present");
        assert!(!json_whole.state_lost);
        assert_eq!(json_whole.state.as_deref(), Some("{\"ok\":1}"));
        assert_eq!(json_whole.undo_target, None);

        let raw_whole = backend
            .kept_whole("raw-1", 1_766_016_000_000, &TypedOwner::local_unpaired())
            .expect("read raw")
            .expect("present");
        assert!(
            raw_whole.state_lost,
            "integrity-less raw row must be marked state_lost"
        );
        assert_eq!(raw_whole.undo_target, None);
    }
}
