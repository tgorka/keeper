//! `LocalSqliteBackend`, the E01 [`StateBackend`] (A2UI/AD-3): one file,
//! `<data dir>/a2ui/a2ui.db`, through the workspace's `rusqlite` (one
//! `libsqlite3-sys`). It stores opaque, header-prefixed bytes and never
//! decodes them (INV-4); it has no remote side.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use keeper_a2ui_api::{
    ActionRecord, Change, Floors, PeerId, PortError, RemoteCallback, SnapshotRow, StateBackend,
    StoredSurface, SurfaceRow,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Map, Value};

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
    // sticky mark of an agent's write; `meta` gains `epoch_floor` and
    // `revision_floor` (absent = 0) as surfaces are deleted or evicted.
    "ALTER TABLE surface ADD COLUMN epoch INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE surface ADD COLUMN wire_authored INTEGER NOT NULL DEFAULT 0;",
];

/// The key of the database's peer id in `meta`.
const PEER_KEY: &str = "peer_id";
/// The keys of the [`Floors`] in `meta`.
const EPOCH_FLOOR_KEY: &str = "epoch_floor";
const REVISION_FLOOR_KEY: &str = "revision_floor";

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
    /// date; a new database gets its peer id here, once.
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
        conn.execute_batch("PRAGMA busy_timeout = 5000;")
            .map_err(storage)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(storage)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(PortError::Storage(format!("journal mode {mode}, not wal")));
        }
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")
            .map_err(storage)?;
        migrate(&mut conn)?;
        Ok(Self {
            path,
            conn: Mutex::new(conn),
        })
    }

    /// The database file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>, PortError> {
        self.conn
            .lock()
            .map_err(|_| PortError::Storage("the a2ui.db connection is poisoned".to_owned()))
    }
}

fn migrate(conn: &mut Connection) -> Result<(), PortError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let applied: i64 = tx
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(storage)?;
    let applied = usize::try_from(applied).map_err(storage)?;
    if applied > MIGRATIONS.len() {
        return Err(PortError::Storage(format!(
            "a2ui.db schema version {applied} is newer than this keeper's {}",
            MIGRATIONS.len()
        )));
    }
    if applied == MIGRATIONS.len() {
        return tx.commit().map_err(storage);
    }
    for step in &MIGRATIONS[applied..] {
        tx.execute_batch(step).map_err(storage)?;
    }
    if applied == 0 {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![PEER_KEY, to_sql(random_peer()?)],
        )
        .map_err(storage)?;
    }
    let version = i64::try_from(MIGRATIONS.len()).map_err(storage)?;
    tx.pragma_update(None, "user_version", version)
        .map_err(storage)?;
    tx.commit().map_err(storage)
}

const SURFACE_COLUMNS: &str = "surface_id, title, definition_rev, definition, revision, \
     owner_token_sha256, last_active_ms, action_seq, epoch, wire_authored";

fn surface_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SurfaceRow> {
    Ok(SurfaceRow {
        surface_id: row.get(0)?,
        title: row.get(1)?,
        definition_rev: from_sql(row.get(2)?),
        definition: row.get(3)?,
        revision: from_sql(row.get(4)?),
        owner_token_sha256: row.get(5)?,
        last_active_ms: from_sql(row.get(6)?),
        action_seq: from_sql(row.get(7)?),
        epoch: from_sql(row.get(8)?),
        wire_authored: row.get::<_, i64>(9)? != 0,
    })
}

/// Everything held of the surface `row` names.
fn stored(conn: &Connection, row: SurfaceRow) -> Result<StoredSurface, PortError> {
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
    let actions = actions
        .query_map([id], |r| {
            Ok((
                from_sql(r.get(0)?),
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                from_sql(r.get(5)?),
            ))
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?
        .into_iter()
        .map(
            |(seq, action_id, source_component_id, event, context, at_ms)| {
                let context: Map<String, Value> =
                    serde_json::from_str(&context).map_err(storage)?;
                Ok(ActionRecord {
                    seq,
                    action_id,
                    source_component_id,
                    event,
                    context,
                    at_ms,
                })
            },
        )
        .collect::<Result<Vec<_>, PortError>>()?;
    Ok(StoredSurface {
        row,
        snapshot,
        deltas,
        actions,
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

/// A floor in `meta`, absent = 0.
fn floor(conn: &Connection, key: &str) -> Result<u64, PortError> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
        r.get::<_, i64>(0)
    })
    .optional()
    .map(|value| value.map_or(0, from_sql))
    .map_err(storage)
}

/// Raise the floors to the epoch of the row about to go and to the revision
/// of its removal batch (the row's revision + 1): what the store's own
/// in-memory floor holds, so a surface re-created after a reopen starts
/// above the batch that removed the old one.
fn raise_floors(tx: &Transaction<'_>, surface_id: &str) -> Result<(), PortError> {
    let gone = tx
        .query_row(
            "SELECT epoch, revision FROM surface WHERE surface_id = ?1",
            [surface_id],
            |r| Ok((from_sql(r.get(0)?), from_sql(r.get(1)?))),
        )
        .optional()
        .map_err(storage)?;
    let Some((epoch, revision)) = gone else {
        return Ok(());
    };
    let removal = revision.saturating_add(1);
    for (key, value) in [(EPOCH_FLOOR_KEY, epoch), (REVISION_FLOOR_KEY, removal)] {
        if value > floor(tx, key)? {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, to_sql(value)],
            )
            .map_err(storage)?;
        }
    }
    Ok(())
}

fn apply(tx: &Transaction<'_>, change: &Change) -> Result<(), PortError> {
    match change {
        Change::PutSurface(row) => {
            tx.prepare_cached(&format!(
                "INSERT INTO surface ({SURFACE_COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT (surface_id) DO UPDATE SET title = excluded.title, \
                 definition_rev = excluded.definition_rev, definition = excluded.definition, \
                 revision = excluded.revision, owner_token_sha256 = excluded.owner_token_sha256, \
                 last_active_ms = excluded.last_active_ms, action_seq = excluded.action_seq, \
                 epoch = excluded.epoch, wire_authored = excluded.wire_authored"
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
                ])
            })
            .map_err(storage)?;
        }
        Change::DeleteSurface { surface_id } | Change::EvictSurface { surface_id } => {
            raise_floors(tx, surface_id)?;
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
                Some(snapshot) => tx
                    .execute(
                        "INSERT INTO snapshot (surface_id, bytes, version) VALUES (?1, ?2, ?3) \
                         ON CONFLICT (surface_id) DO UPDATE SET bytes = excluded.bytes, \
                         version = excluded.version",
                        params![surface_id, snapshot.bytes, snapshot.version],
                    )
                    .map_err(storage)?,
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
                "INSERT INTO delta (surface_id, seq, bytes) VALUES (?1, \
                 (SELECT COALESCE(MAX(seq), 0) + 1 FROM delta WHERE surface_id = ?1), ?2)",
            )
            .and_then(|mut stmt| stmt.execute(params![surface_id, bytes]))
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
    }
    Ok(())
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
        rows.into_iter().map(|row| stored(&conn, row)).collect()
    }

    fn floors(&self) -> Result<Floors, PortError> {
        let conn = self.conn()?;
        Ok(Floors {
            epoch: floor(&conn, EPOCH_FLOOR_KEY)?,
            revision: floor(&conn, REVISION_FLOOR_KEY)?,
        })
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
        let mut conn = self.conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        for change in changes {
            apply(&tx, change)?;
        }
        tx.commit().map_err(storage)
    }

    /// No remote side: nothing arrives, so the callback is never called.
    fn on_remote(&self, _callback: RemoteCallback) {}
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

    /// A v1 file gains the v2 columns (epoch 0, no agent's write) and keeps
    /// its rows; a removal raises the floors to the removed row's epoch and
    /// its removal batch's revision (the row's + 1), never lowers them, and
    /// survives a reopen.
    #[test]
    fn a_v1_file_migrates_and_removals_raise_the_floors() {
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
        conn.pragma_update(None, "user_version", 1).expect("v1");
        drop(conn);

        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        assert_eq!(backend.peer_id().expect("peer"), PeerId(7));
        let old = backend.surface("old").expect("read").expect("held").row;
        assert_eq!((old.epoch, old.wire_authored, old.revision), (0, false, 4));
        assert_eq!(backend.floors().expect("floors"), Floors::default());

        let mut high = row("high");
        high.epoch = 9;
        high.revision = 2;
        backend
            .commit(&[Change::PutSurface(row("orders")), Change::PutSurface(high)])
            .expect("put");
        assert!(
            backend
                .surface("orders")
                .expect("read")
                .expect("held")
                .row
                .wire_authored
        );
        backend
            .commit(&[Change::DeleteSurface {
                surface_id: "old".to_owned(),
            }])
            .expect("delete");
        assert_eq!(
            backend.floors().expect("floors"),
            Floors {
                epoch: 0,
                revision: 5
            }
        );
        backend
            .commit(&[Change::EvictSurface {
                surface_id: "high".to_owned(),
            }])
            .expect("evict");
        assert_eq!(
            backend.floors().expect("floors"),
            Floors {
                epoch: 9,
                revision: 5
            }
        );
        backend
            .commit(&[
                Change::DeleteSurface {
                    surface_id: "orders".to_owned(),
                },
                Change::DeleteSurface {
                    surface_id: "never".to_owned(),
                },
            ])
            .expect("delete");
        assert_eq!(backend.surface("high").expect("read"), None);
        drop(backend);
        let again = LocalSqliteBackend::open(dir.path()).expect("reopen");
        assert_eq!(
            again.floors().expect("floors"),
            Floors {
                epoch: 9,
                revision: 5
            }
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
}
