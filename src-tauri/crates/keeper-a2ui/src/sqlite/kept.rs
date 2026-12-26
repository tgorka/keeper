//! The panels' last states in `a2ui.db` (D-125): tables no replicating backend
//! reads. A state is written in the transaction of the change that takes it
//! away, and what passes a bound goes in that transaction too, the oldest first.
//!
//! "Oldest" is the order they were kept in, never a time: a clock that was set
//! back makes no new state older than an old one.

use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{KeptContent, KeptRow, KeptState, KeptWhole, PortError, LIMITS};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

use super::{from_sql, storage, to_sql};

const COLUMNS: &str = "kept_id, panel_id, surface_id, title, why, kept_at_ms, counted_from_ms, \
     wire_authored, bytes, state IS NULL";

/// A text column that may hold any bytes: `None` where it is no UTF-8.
fn readable(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<String>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    })
}

/// A kept state's row; `None` for a word of a why this keeper does not know.
fn kept_row(row: &Row<'_>) -> rusqlite::Result<Option<KeptRow>> {
    let Some(why) = readable(row, 4)?.as_deref().and_then(KeptWhy::of) else {
        return Ok(None);
    };
    Ok(Some(KeptRow {
        kept_id: row.get(0)?,
        panel_id: row.get(1)?,
        surface_id: row.get(2)?,
        title: readable(row, 3)?,
        why,
        kept_at_ms: from_sql(row.get(5)?),
        counted_from_ms: from_sql(row.get(6)?),
        wire_authored: row.get::<_, i64>(7)? != 0,
        bytes: from_sql(row.get(8)?),
        raw: row.get(9)?,
    }))
}

/// Every kept state without its content, oldest first.
pub(super) fn all(conn: &Connection) -> Result<Vec<KeptRow>, PortError> {
    let mut stmt = conn
        .prepare(&format!("SELECT {COLUMNS} FROM kept ORDER BY seq"))
        .map_err(storage)?;
    let rows = stmt
        .query_map([], kept_row)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    Ok(rows.into_iter().flatten().collect())
}

/// One kept state whole.
pub(super) fn whole(conn: &Connection, kept_id: &str) -> Result<Option<KeptWhole>, PortError> {
    let found = conn
        .query_row(
            &format!("SELECT {COLUMNS}, definition, state FROM kept WHERE kept_id = ?1"),
            [kept_id],
            |row| Ok((kept_row(row)?, readable(row, 10)?, readable(row, 11)?)),
        )
        .optional()
        .map_err(storage)?;
    let Some((Some(row), definition, state)) = found else {
        return Ok(None);
    };
    let blobs = conn
        .prepare("SELECT bytes FROM kept_blob WHERE kept_id = ?1 ORDER BY seq")
        .map_err(storage)?
        .query_map([kept_id], |r| r.get(0))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    Ok(Some(KeptWhole {
        row,
        definition,
        state,
        blobs,
    }))
}

/// Keep `state`, then let go what passes a bound.
pub(super) fn keep(tx: &Transaction<'_>, state: &KeptState) -> Result<(), PortError> {
    let last: Option<i64> = tx
        .query_row("SELECT MAX(counted_from_ms) FROM kept", [], |r| r.get(0))
        .map_err(storage)?;
    let counted_from = last.map_or(state.counted_from_ms, |last| {
        state.counted_from_ms.max(from_sql(last))
    });
    let (title, definition, json, snapshot) = match &state.content {
        KeptContent::Json {
            title,
            definition,
            state,
        } => (title, definition, Some(state), None),
        KeptContent::Blob {
            title,
            definition,
            snapshot,
        } => (title, definition, None, Some(snapshot)),
        KeptContent::Held => return keep_held(tx, state, counted_from),
    };
    let bytes = title.as_deref().map_or(0, str::len)
        + definition.len()
        + json.map_or(0, String::len)
        + snapshot.map_or(0, Vec::len);
    let bytes = i64::try_from(bytes).map_err(storage)?;
    if past_the_bound(bytes) {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO kept (kept_id, panel_id, surface_id, why, kept_at_ms, counted_from_ms, \
         wire_authored, title, definition, state, bytes) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            state.kept_id,
            state.panel_id,
            state.surface_id,
            state.why.as_str(),
            to_sql(state.kept_at_ms),
            to_sql(counted_from),
            i64::from(state.wire_authored),
            title,
            definition,
            json,
            bytes,
        ],
    )
    .map_err(storage)?;
    if let Some(snapshot) = snapshot {
        tx.execute(
            "INSERT INTO kept_blob (kept_id, seq, bytes) VALUES (?1, 0, ?2)",
            params![state.kept_id, snapshot],
        )
        .map_err(storage)?;
    }
    trim(tx, state)
}

/// Whether one state alone is more than all of them may be together. It is said
/// and not kept: it would push out every other one and still not fit. Only a
/// panel past the bounds of a drawn one is so large.
fn past_the_bound(bytes: i64) -> bool {
    let past = from_sql(bytes) > LIMITS.kept_max_bytes;
    if past {
        tracing::warn!(
            bytes,
            "a2ui: a panel's last state is larger than a2uiKeptMaxBytes and was not kept"
        );
    }
    past
}

/// Keep what the tables hold of the surface, copied inside the database: no
/// byte of it is read, for something of it cannot be.
fn keep_held(tx: &Transaction<'_>, state: &KeptState, counted_from: u64) -> Result<(), PortError> {
    let bytes: Option<i64> = tx
        .query_row(
            "SELECT COALESCE(length(CAST(title AS BLOB)), 0) \
             + COALESCE(length(CAST(definition AS BLOB)), 0) \
             + COALESCE((SELECT SUM(length(bytes)) FROM snapshot WHERE surface_id = ?1), 0) \
             + COALESCE((SELECT SUM(length(bytes)) FROM delta WHERE surface_id = ?1), 0) \
             FROM surface WHERE surface_id = ?1",
            [&state.surface_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(bytes) = bytes else {
        return Ok(());
    };
    if past_the_bound(bytes) {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO kept (kept_id, panel_id, surface_id, why, kept_at_ms, counted_from_ms, \
         wire_authored, title, definition, state, bytes) \
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, title, definition, NULL, ?8 \
         FROM surface WHERE surface_id = ?3",
        params![
            state.kept_id,
            state.panel_id,
            state.surface_id,
            state.why.as_str(),
            to_sql(state.kept_at_ms),
            to_sql(counted_from),
            i64::from(state.wire_authored),
            bytes,
        ],
    )
    .map_err(storage)?;
    // A delta's `seq` starts at 1, so the snapshot stands before them all.
    tx.execute(
        "INSERT INTO kept_blob (kept_id, seq, bytes) \
         SELECT ?1, 0, bytes FROM snapshot WHERE surface_id = ?2 \
         UNION ALL SELECT ?1, seq, bytes FROM delta WHERE surface_id = ?2",
        params![state.kept_id, state.surface_id],
    )
    .map_err(storage)?;
    trim(tx, state)
}

/// Let go what passes a bound now that `state` is kept: what is too old, the
/// panel's own past `a2uiKeptMaxStates`, the panels past `a2uiKeptMaxPanels`
/// (one's age is its newest state's), then the oldest until the rest fits
/// `a2uiKeptMaxBytes`. What was kept just now stays: it fits every bound alone.
fn trim(tx: &Transaction<'_>, state: &KeptState) -> Result<(), PortError> {
    expire(tx, state.kept_at_ms)?;
    tx.execute(
        "DELETE FROM kept WHERE panel_id = ?1 AND seq NOT IN \
         (SELECT seq FROM kept WHERE panel_id = ?1 ORDER BY seq DESC LIMIT ?2)",
        params![state.panel_id, to_sql(LIMITS.kept_max_states)],
    )
    .map_err(storage)?;
    tx.execute(
        "DELETE FROM kept WHERE panel_id NOT IN \
         (SELECT panel_id FROM kept GROUP BY panel_id ORDER BY MAX(seq) DESC LIMIT ?1)",
        [to_sql(LIMITS.kept_max_panels)],
    )
    .map_err(storage)?;
    tx.execute(
        "DELETE FROM kept WHERE seq IN (SELECT seq FROM \
         (SELECT seq, SUM(bytes) OVER (ORDER BY seq DESC) AS upto FROM kept) WHERE upto > ?1)",
        [to_sql(LIMITS.kept_max_bytes)],
    )
    .map_err(storage)?;
    Ok(())
}

/// Remove what is `a2uiKeptTtlMs` old at `now_ms`.
pub(super) fn expire(tx: &Transaction<'_>, now_ms: u64) -> Result<(), PortError> {
    tx.execute(
        "DELETE FROM kept WHERE ?1 - counted_from_ms >= ?2",
        params![to_sql(now_ms), to_sql(LIMITS.kept_ttl_ms)],
    )
    .map_err(storage)?;
    Ok(())
}

/// Remove one.
pub(super) fn remove(tx: &Transaction<'_>, kept_id: &str) -> Result<(), PortError> {
    tx.execute("DELETE FROM kept WHERE kept_id = ?1", [kept_id])
        .map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use keeper_a2ui_api::{Change, StateBackend};

    use super::*;
    use crate::sqlite::LocalSqliteBackend;

    const DAY: u64 = 24 * 60 * 60 * 1000;
    const NOW: u64 = 1_766_016_000_000;

    /// The state `n` of `panel`, `bytes` long, kept at `at`.
    fn state(panel: &str, n: u64, bytes: usize, at: u64) -> KeptState {
        KeptState {
            kept_id: format!("{panel}-{n}"),
            panel_id: panel.to_owned(),
            surface_id: "orders".to_owned(),
            why: KeptWhy::Evicted,
            kept_at_ms: at,
            counted_from_ms: at,
            wire_authored: true,
            content: KeptContent::Json {
                title: None,
                definition: String::new(),
                state: "y".repeat(bytes),
            },
        }
    }

    fn open() -> (tempfile::TempDir, LocalSqliteBackend) {
        let dir = tempfile::tempdir().expect("dir");
        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        (dir, backend)
    }

    fn put(backend: &LocalSqliteBackend, state: KeptState) {
        backend.commit(&[Change::KeepState(state)]).expect("kept");
    }

    fn ids(backend: &LocalSqliteBackend) -> Vec<String> {
        let kept = backend.kept().expect("kept");
        kept.into_iter().map(|row| row.kept_id).collect()
    }

    /// The eleventh state of a panel takes the place of its first, and the
    /// twenty-first panel that of the one whose newest state is the oldest,
    /// with all its states: not of the panel that was kept first.
    #[test]
    fn the_oldest_state_and_the_oldest_panel_go_first() {
        let (_dir, backend) = open();
        for n in 0..=LIMITS.kept_max_states {
            put(&backend, state("first", n, 1, NOW));
        }
        let expected: Vec<String> = (1..=LIMITS.kept_max_states)
            .map(|n| format!("first-{n}"))
            .collect();
        assert_eq!(ids(&backend), expected);
        for panel in 1..LIMITS.kept_max_panels {
            for n in 0..2 {
                put(&backend, state(&format!("p{panel}"), n, 1, NOW));
            }
        }
        put(&backend, state("first", 99, 1, NOW));
        put(&backend, state("last", 0, 1, NOW));
        let left = ids(&backend);
        let panels: std::collections::BTreeSet<&str> =
            left.iter().filter_map(|id| id.split('-').next()).collect();
        assert_eq!(panels.len(), 20);
        assert!(!panels.contains("p1"), "the one at rest the longest went");
        assert!(panels.contains("first") && panels.contains("p2"));
        assert!(left.contains(&"last-0".to_owned()));
    }

    /// All together stay within 32 MB: the oldest go until the rest fits, and
    /// one that is larger alone is not kept and pushes nobody out.
    #[test]
    fn the_oldest_go_until_the_rest_fits() {
        let (_dir, backend) = open();
        let quarter = usize::try_from(LIMITS.kept_max_bytes / 4).expect("n");
        for n in 0..4 {
            put(&backend, state(&format!("p{n}"), 0, quarter, NOW));
        }
        assert_eq!(ids(&backend).len(), 4, "exactly the bound");
        put(&backend, state("p4", 0, quarter + 1, NOW));
        assert_eq!(ids(&backend), ["p2-0", "p3-0", "p4-0"]);
        put(&backend, state("p5", 0, 4 * quarter + 1, NOW));
        assert_eq!(ids(&backend), ["p2-0", "p3-0", "p4-0"]);
        put(&backend, state("p6", 0, 4 * quarter, NOW));
        assert_eq!(ids(&backend), ["p6-0"]);
    }

    /// Thirty days, and not a day earlier. A clock set back, whether it stays so
    /// or is put right again, makes nothing old, and the order stays the one
    /// they were kept in.
    #[test]
    fn a_state_goes_after_thirty_days_and_no_clock_hurries_it() {
        let (_dir, backend) = open();
        assert_eq!(LIMITS.kept_ttl_ms, 30 * DAY);
        let expire = |now_ms| {
            backend
                .commit(&[Change::ExpireKept { now_ms }])
                .expect("expired");
            ids(&backend)
        };
        put(&backend, state("a", 0, 1, NOW));
        assert_eq!(expire(NOW + 30 * DAY - 1), ["a-0"]);
        // The clock says a year ago, and then the right time again.
        put(&backend, state("b", 0, 1, NOW - 365 * DAY));
        assert_eq!(ids(&backend), ["a-0", "b-0"]);
        let b = &backend.kept().expect("kept")[1];
        assert_eq!((b.kept_at_ms, b.counted_from_ms), (NOW - 365 * DAY, NOW));
        put(&backend, state("c", 0, 1, NOW + DAY));
        assert_eq!(ids(&backend), ["a-0", "b-0", "c-0"]);
        assert_eq!(expire(NOW - 365 * DAY), ["a-0", "b-0", "c-0"]);
        assert_eq!(expire(NOW + 30 * DAY), ["c-0"], "the thirtieth day");
        assert!(expire(NOW + 31 * DAY).is_empty(), "the thirty-first");
        // The newest of a panel is the one kept last, whatever its time says.
        for n in 0..=LIMITS.kept_max_states {
            put(&backend, state("d", n, 1, NOW - n * DAY));
        }
        assert_eq!(ids(&backend)[0], "d-1");
    }

    /// A word a later keeper writes hides one state and not the others.
    #[test]
    fn a_why_of_a_later_keeper_hides_its_own_state_alone() {
        let (_dir, backend) = open();
        put(&backend, state("a", 0, 1, NOW));
        put(&backend, state("b", 0, 1, NOW));
        let conn = Connection::open(backend.path()).expect("db");
        conn.execute("UPDATE kept SET why = 'tidied' WHERE panel_id = 'a'", [])
            .expect("a later word");
        assert_eq!(ids(&backend), ["b-0"]);
        assert_eq!(backend.kept_whole("a-0").expect("read"), None);
    }
}
