//! The panels' last states in `a2ui.db` (D-125): tables no replicating backend
//! reads. A state is written in the transaction of the change that takes it
//! away, and what passes a bound goes in that transaction too: by weight first
//! (`KeptWhy::weight`), then the oldest.
//!
//! "Oldest" is the order they were kept in, never a time. An age is counted by a
//! time of the table's own ([`Seen`]), which does not believe a clock at once
//! that jumps.

use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{KeptContent, KeptRow, KeptState, KeptWhole, PortError, LIMITS};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

use super::{from_sql, storage, to_sql};

/// Set in `meta` while pieces of a removed state may still lie in the file.
const WIPE_OWED: &str = "kept_wipe_owed";
/// [`Seen`]'s three numbers in `meta`.
const TIME: &str = "kept_time_ms";
const SEEN: &str = "kept_seen_ms";
const JUMP: &str = "kept_jump_ms";

/// How far the clock may move between two looks and be believed at once, and how
/// long it has to go on after a jump to be believed then.
const STEP_MS: u64 = 24 * 60 * 60 * 1000;

fn number(conn: &Connection, key: &str) -> Result<Option<u64>, PortError> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map(|value| value.map(from_sql))
        .map_err(storage)
}

fn put_number(conn: &Connection, key: &str, value: Option<u64>) -> Result<(), PortError> {
    match value {
        Some(value) => conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, to_sql(value)],
        ),
        None => conn.execute("DELETE FROM meta WHERE key = ?1", [key]),
    }
    .map(|_| ())
    .map_err(storage)
}

/// The time kept states are aged by. It goes on with the clock while that moves
/// by no more than [`STEP_MS`] between two looks. A larger move, or one back, may
/// be a device that was off or a clock that is wrong: it counts once the clock
/// has gone on from there for [`STEP_MS`], and is forgotten when it comes back.
/// Until then what would be too old is out of reach and not yet removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    /// The time passed so far.
    time: u64,
    /// The clock that `time` stands for.
    at: u64,
    /// A clock that jumped, as it was seen first.
    jump: Option<u64>,
}

impl Seen {
    fn of(conn: &Connection, now: u64) -> Result<Self, PortError> {
        Ok(Self {
            time: number(conn, TIME)?.unwrap_or(0),
            at: number(conn, SEEN)?.unwrap_or(now),
            jump: number(conn, JUMP)?,
        })
    }

    fn look(self, now: u64) -> Self {
        let ahead = now.saturating_sub(self.at);
        if now >= self.at && ahead <= STEP_MS {
            return Self {
                time: self.time.saturating_add(ahead),
                at: now,
                jump: None,
            };
        }
        match self.jump {
            // It went on from there: a device that was off, or a clock that was
            // put right.
            Some(jump) if now >= jump && now - jump >= STEP_MS => Self {
                time: self
                    .time
                    .saturating_add(if now >= self.at { ahead } else { now - jump }),
                at: now,
                jump: None,
            },
            Some(jump) if now >= jump => self,
            _ => Self {
                jump: Some(now),
                ..self
            },
        }
    }

    /// The time it is if the clock is right.
    fn told(self, now: u64) -> u64 {
        self.time.saturating_add(now.saturating_sub(self.at))
    }
}

/// Look at the clock and remember it. A state kept while it was ahead counts from
/// now: it is not kept for as long as the clock was wrong.
fn look(tx: &Transaction<'_>, now: u64) -> Result<Seen, PortError> {
    let seen = Seen::of(tx, now)?.look(now);
    put_number(tx, TIME, Some(seen.time))?;
    put_number(tx, SEEN, Some(seen.at))?;
    put_number(tx, JUMP, seen.jump)?;
    tx.execute(
        "UPDATE kept SET counted_from_ms = ?1 WHERE counted_from_ms > ?1",
        [to_sql(seen.told(now))],
    )
    .map_err(storage)?;
    Ok(seen)
}

/// Whether [`super::LocalSqliteBackend::wipe`] is owed.
pub(super) fn wipe_owed(conn: &Connection) -> Result<bool, PortError> {
    Ok(number(conn, WIPE_OWED)?.is_some())
}

pub(super) fn wiped(conn: &Connection) -> Result<(), PortError> {
    put_number(conn, WIPE_OWED, None)
}

/// Run a removal; where it removed a state, the file is owed a rewrite, said in
/// the same transaction.
fn remove_by(
    tx: &Transaction<'_>,
    sql: &str,
    values: impl rusqlite::Params,
) -> Result<(), PortError> {
    if tx.execute(sql, values).map_err(storage)? > 0 {
        put_number(tx, WIPE_OWED, Some(1))?;
    }
    Ok(())
}

const COLUMNS: &str = "kept_id, panel_id, surface_id, why, kept_at_ms, counted_from_ms, \
     wire_authored, bytes, raw, title";

/// A text column that may hold any bytes: `None` where it is no UTF-8.
fn readable(row: &Row<'_>, column: usize) -> Option<String> {
    match row.get_ref(column).ok()? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    }
}

/// A kept state's row at `now`; `None` where a column of it is not what it should
/// be, and for a word of a why this keeper does not know.
fn kept_row(row: &Row<'_>, seen: Seen, now: u64) -> Option<KeptRow> {
    let number = |column: usize| row.get(column).ok().map(from_sql);
    let age_ms = seen.told(now).saturating_sub(number(5)?);
    let kept_at_ms = number(4)?;
    Some(KeptRow {
        kept_id: readable(row, 0)?,
        panel_id: readable(row, 1)?,
        surface_id: readable(row, 2)?,
        why: KeptWhy::of(&readable(row, 3)?)?,
        kept_at_ms: if kept_at_ms > now {
            now.saturating_sub(age_ms)
        } else {
            kept_at_ms
        },
        age_ms,
        wire_authored: number(6)? != 0,
        bytes: number(7)?,
        raw: number(8)? != 0,
        title: readable(row, 9),
    })
}

/// Every kept state without its content, oldest first.
pub(super) fn all(conn: &Connection, now: u64) -> Result<Vec<KeptRow>, PortError> {
    let seen = Seen::of(conn, now)?;
    let rows = conn
        .prepare(&format!("SELECT {COLUMNS} FROM kept ORDER BY seq"))
        .map_err(storage)?
        .query_map([], |row| Ok(kept_row(row, seen, now)))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let held = rows.len();
    let read: Vec<KeptRow> = rows.into_iter().flatten().collect();
    if read.len() < held {
        tracing::warn!(
            passed_over = held - read.len(),
            "a2ui: kept states whose row cannot be read were passed over"
        );
    }
    Ok(read)
}

/// One kept state whole.
pub(super) fn whole(
    conn: &Connection,
    kept_id: &str,
    now: u64,
) -> Result<Option<KeptWhole>, PortError> {
    let seen = Seen::of(conn, now)?;
    let found = conn
        .query_row(
            &format!("SELECT {COLUMNS}, title IS NOT NULL, seq FROM kept WHERE kept_id = ?1"),
            [kept_id],
            |row| {
                let titled: bool = row.get(10)?;
                let seq: i64 = row.get(11)?;
                Ok(kept_row(row, seen, now).map(|read| (read, titled, seq)))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some(Some((row, titled, seq))) = found else {
        return Ok(None);
    };
    let (definition, state) = conn
        .query_row(
            "SELECT definition, state FROM kept_content WHERE seq = ?1",
            [seq],
            |row| Ok((readable(row, 0), readable(row, 1))),
        )
        .optional()
        .map_err(storage)?
        .unwrap_or_default();
    let blobs = conn
        .prepare("SELECT bytes FROM kept_blob WHERE kept_seq = ?1 ORDER BY seq")
        .map_err(storage)?
        .query_map([seq], |r| r.get(0))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    Ok(Some(KeptWhole {
        title_lost: titled && row.title.is_none(),
        row,
        definition,
        state,
        blobs,
    }))
}

/// Keep `state`, then let go what passes a bound.
///
/// # Errors
/// [`PortError::Storage`]: it cannot be kept, and the commit fails with it. A
/// state of a lower weight may be let go again at once, where others fill a
/// bound.
pub(super) fn keep(tx: &Transaction<'_>, state: &KeptState) -> Result<(), PortError> {
    let counted_from = look(tx, state.kept_at_ms)?.told(state.kept_at_ms);
    let id = &state.surface_id;
    let bytes = match state.content {
        KeptContent::Held => tx
            .query_row(
                "SELECT COALESCE(length(CAST(title AS BLOB)), 0) \
                 + COALESCE(length(CAST(definition AS BLOB)), 0) \
                 + COALESCE((SELECT SUM(length(bytes)) FROM snapshot WHERE surface_id = ?1), 0) \
                 + COALESCE((SELECT SUM(length(bytes)) FROM delta WHERE surface_id = ?1), 0) \
                 FROM surface WHERE surface_id = ?1",
                [id],
                |r| r.get(0),
            )
            .map(from_sql)
            .map_err(storage)?,
        _ => state.bytes(),
    };
    if bytes > LIMITS.kept_max_bytes {
        // It would push out every other one and still not fit.
        return Err(PortError::Storage(format!(
            "a panel's last state of {bytes} bytes is larger than a2uiKeptMaxBytes"
        )));
    }
    let (title, json) = match &state.content {
        KeptContent::Json { title, state, .. } => (title.as_deref(), Some(state)),
        KeptContent::Blob { title, .. } => (title.as_deref(), None),
        KeptContent::Held => (None, None),
    };
    tx.execute(
        "INSERT INTO kept (kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
         counted_from_ms, wire_authored, bytes, raw, title) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            state.kept_id,
            state.panel_id,
            id,
            state.why.as_str(),
            state.why.weight(),
            to_sql(state.kept_at_ms),
            to_sql(counted_from),
            i64::from(state.wire_authored),
            to_sql(bytes),
            i64::from(json.is_none()),
            title,
        ],
    )
    .map_err(storage)?;
    let seq = tx.last_insert_rowid();
    match &state.content {
        KeptContent::Json { definition, .. } | KeptContent::Blob { definition, .. } => tx.execute(
            "INSERT INTO kept_content (seq, definition, state) VALUES (?1, ?2, ?3)",
            params![seq, definition, json],
        ),
        // Copied inside the database: no byte of it is read, for something of
        // it cannot be.
        KeptContent::Held => tx
            .execute(
                "UPDATE kept SET title = (SELECT title FROM surface WHERE surface_id = ?2) \
                 WHERE seq = ?1",
                params![seq, id],
            )
            .and_then(|_| {
                tx.execute(
                    "INSERT INTO kept_content (seq, definition) \
                     SELECT ?1, definition FROM surface WHERE surface_id = ?2",
                    params![seq, id],
                )
            })
            // A delta's `seq` starts at 1, so the snapshot stands before them.
            .and_then(|_| {
                tx.execute(
                    "INSERT INTO kept_blob (kept_seq, seq, bytes) \
                     SELECT ?1, 0, bytes FROM snapshot WHERE surface_id = ?2 \
                     UNION ALL SELECT ?1, seq, bytes FROM delta WHERE surface_id = ?2",
                    params![seq, id],
                )
            }),
    }
    .map_err(storage)?;
    if let KeptContent::Blob { snapshot, .. } = &state.content {
        tx.execute(
            "INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (?1, 0, ?2)",
            params![seq, snapshot],
        )
        .map_err(storage)?;
    }
    trim(tx, &state.panel_id)?;
    let there: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM kept WHERE seq = ?1)",
            [seq],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if !there && state.why.weight() == KeptWhy::RestoredOver.weight() {
        return Err(PortError::Storage(
            "a panel's last state did not stay among the kept ones".to_owned(),
        ));
    }
    Ok(())
}

/// Let go what passes a bound now that a state of `panel_id` is kept: the panel's
/// own past `a2uiKeptMaxStates`, the panels past `a2uiKeptMaxPanels` (one stands
/// where its heaviest and newest state does), then whatever does not fit
/// `a2uiKeptMaxBytes`. Never by age: a keep with a wrong clock takes nothing.
fn trim(tx: &Transaction<'_>, panel_id: &str) -> Result<(), PortError> {
    remove_by(
        tx,
        "DELETE FROM kept WHERE panel_id = ?1 AND seq NOT IN \
         (SELECT seq FROM kept WHERE panel_id = ?1 ORDER BY weight DESC, seq DESC LIMIT ?2)",
        params![panel_id, to_sql(LIMITS.kept_max_states)],
    )?;
    remove_by(
        tx,
        "DELETE FROM kept WHERE panel_id NOT IN \
         (SELECT panel_id FROM kept GROUP BY panel_id \
         ORDER BY MAX((weight << 56) + seq) DESC LIMIT ?1)",
        [to_sql(LIMITS.kept_max_panels)],
    )?;
    remove_by(
        tx,
        "DELETE FROM kept WHERE seq IN (SELECT seq FROM \
         (SELECT seq, SUM(bytes) OVER (ORDER BY weight DESC, seq DESC) AS upto FROM kept) \
         WHERE upto > ?1)",
        [to_sql(LIMITS.kept_max_bytes)],
    )
}

/// Remove what is `a2uiKeptTtlMs` old, by a clock that is believed.
pub(super) fn expire(tx: &Transaction<'_>, now_ms: u64) -> Result<(), PortError> {
    let seen = look(tx, now_ms)?;
    remove_by(
        tx,
        "DELETE FROM kept WHERE ?1 - counted_from_ms >= ?2",
        params![to_sql(seen.time), to_sql(LIMITS.kept_ttl_ms)],
    )
}

/// Remove one.
pub(super) fn remove(tx: &Transaction<'_>, kept_id: &str) -> Result<(), PortError> {
    remove_by(tx, "DELETE FROM kept WHERE kept_id = ?1", [kept_id])
}

/// Remove every one of a panel.
pub(super) fn remove_of(tx: &Transaction<'_>, panel_id: &str) -> Result<(), PortError> {
    remove_by(tx, "DELETE FROM kept WHERE panel_id = ?1", [panel_id])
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
        let kept = backend.kept(NOW).expect("kept");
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
        // Nothing of its commit is done, for what it was to save would be lost.
        let too_large = [
            Change::RemoveKept {
                kept_id: "p2-0".to_owned(),
            },
            Change::KeepState(state("p5", 0, 4 * quarter + 1, NOW)),
        ];
        assert!(backend.commit(&too_large).is_err());
        assert_eq!(ids(&backend), ["p2-0", "p3-0", "p4-0"]);
        put(&backend, state("p6", 0, 4 * quarter, NOW));
        assert_eq!(ids(&backend), ["p6-0"]);
    }

    /// Look at the clock as an opening does: what is left, and what is still
    /// answered.
    fn expire(backend: &LocalSqliteBackend, now_ms: u64) -> (Vec<String>, Vec<String>) {
        backend
            .commit(&[Change::ExpireKept { now_ms }])
            .expect("expired");
        let left = backend.kept(now_ms).expect("kept");
        let names = |rows: Vec<KeptRow>| rows.into_iter().map(|row| row.kept_id).collect();
        let shown = left.iter().filter(|row| row.age_ms < LIMITS.kept_ttl_ms);
        let shown = names(shown.cloned().collect());
        (names(left), shown)
    }

    fn both(ids: &[&str]) -> (Vec<String>, Vec<String>) {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        (ids.clone(), ids)
    }

    /// Thirty days, and not a day earlier, on a device that is used and on one
    /// that was off: there it is out of reach at once and removed a day later.
    #[test]
    fn a_state_goes_after_thirty_days() {
        assert_eq!(LIMITS.kept_ttl_ms, 30 * DAY);
        let (_dir, backend) = open();
        put(&backend, state("a", 0, 1, NOW));
        put(&backend, state("b", 0, 1, NOW + DAY));
        for day in 2..30 {
            assert_eq!(expire(&backend, NOW + day * DAY), both(&["a-0", "b-0"]));
        }
        assert_eq!(expire(&backend, NOW + 30 * DAY - 1), both(&["a-0", "b-0"]));
        assert_eq!(expire(&backend, NOW + 30 * DAY), both(&["b-0"]));
        assert_eq!(expire(&backend, NOW + 31 * DAY), both(&[]));

        let (_dir, backend) = open();
        put(&backend, state("a", 0, 1, NOW));
        let hidden = (vec!["a-0".to_owned()], Vec::new());
        assert_eq!(expire(&backend, NOW + 40 * DAY), hidden, "out of reach");
        put(&backend, state("b", 0, 1, NOW + 40 * DAY));
        let new = ["b-0".to_owned()];
        assert_eq!(
            expire(&backend, NOW + 40 * DAY + 1).1,
            new,
            "a new one is not"
        );
        assert_eq!(expire(&backend, NOW + 41 * DAY), both(&["b-0"]));
        assert_eq!(expire(&backend, NOW + 69 * DAY).1, new);
        assert_eq!(expire(&backend, NOW + 71 * DAY).1, [""; 0]);
    }

    /// A clock that is wrong for a while, a year ahead or a year back, while a
    /// state is kept: the others are not removed by it, and once it is right again
    /// all go after their thirty days and none stays for the year.
    #[test]
    fn a_wrong_clock_neither_hurries_nor_keeps_a_state() {
        for wrong in [NOW + 365 * DAY, NOW - 365 * DAY] {
            let (_dir, backend) = open();
            put(&backend, state("a", 0, 1, NOW));
            put(&backend, state("b", 0, 1, wrong));
            assert_eq!(expire(&backend, wrong + 1).0, ["a-0", "b-0"], "{wrong}");
            let seen = &backend.kept(wrong).expect("kept")[1];
            assert_eq!((seen.age_ms, seen.kept_at_ms), (0, wrong), "{wrong}");
            // The clock is right again.
            assert_eq!(expire(&backend, NOW + 2), both(&["a-0", "b-0"]));
            for row in backend.kept(NOW + 2).expect("kept") {
                assert!(row.kept_at_ms <= NOW + 2, "kept in no future: {row:?}");
                assert!(row.age_ms <= 2, "{row:?}");
            }
            for day in 1..30 {
                assert_eq!(expire(&backend, NOW + day * DAY), both(&["a-0", "b-0"]));
            }
            expire(&backend, NOW + 30 * DAY);
            assert_eq!(expire(&backend, NOW + 31 * DAY), both(&[]), "{wrong}");
        }
        // The order is the one they were kept in, whatever their times say.
        let (_dir, backend) = open();
        for n in 0..=LIMITS.kept_max_states {
            put(&backend, state("d", n, 1, NOW - n * DAY));
        }
        assert_eq!(ids(&backend)[0], "d-1");
    }

    /// Under each bound what a panel was only changed from goes before what an
    /// agent deleted, and that before every other one, however new it is.
    #[test]
    fn what_was_only_replaced_goes_first() {
        let kind = |why, mut state: KeptState| {
            state.why = why;
            state
        };
        for weak in [
            KeptWhy::Replaced,
            KeptWhy::ChangedElsewhere,
            KeptWhy::Deleted,
        ] {
            // Ten of a panel.
            let (_dir, backend) = open();
            put(&backend, state("a", 0, 1, NOW));
            for n in 1..=LIMITS.kept_max_states + 5 {
                put(&backend, kind(weak, state("a", n, 1, NOW)));
            }
            let left = ids(&backend);
            assert_eq!((left.len(), left[0].as_str()), (10, "a-0"), "{weak:?}");
            // Twenty panels.
            for n in 0..LIMITS.kept_max_panels + 5 {
                put(&backend, kind(weak, state(&format!("p{n}"), 0, 1, NOW)));
            }
            assert!(ids(&backend).contains(&"a-0".to_owned()), "{weak:?}");
            // 32 MB.
            let half = usize::try_from(LIMITS.kept_max_bytes / 2).expect("n");
            for n in 0..3 {
                put(&backend, kind(weak, state("large", n, half, NOW)));
            }
            assert!(ids(&backend).contains(&"a-0".to_owned()), "{weak:?}");
        }
        let (_dir, backend) = open();
        put(&backend, kind(KeptWhy::Deleted, state("a", 0, 1, NOW)));
        for n in 1..=LIMITS.kept_max_states {
            put(&backend, kind(KeptWhy::Replaced, state("a", n, 1, NOW)));
        }
        assert_eq!(ids(&backend)[0], "a-0");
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
        assert_eq!(backend.kept_whole("a-0", NOW).expect("read"), None);
    }

    /// A row that is not what it should be, a name that is no UTF-8 or a column of
    /// another type, is passed over; the others are answered.
    #[test]
    fn a_damaged_row_is_passed_over() {
        for edit in [
            "surface_id = CAST(x'ff' AS TEXT)",
            "kept_id = CAST(x'ff' AS TEXT)",
            "panel_id = x'00'",
            "bytes = 'many'",
            "kept_at_ms = 1.5",
        ] {
            let (_dir, backend) = open();
            put(&backend, state("a", 0, 1, NOW));
            put(&backend, state("b", 0, 1, NOW));
            let conn = Connection::open(backend.path()).expect("db");
            // STRICT refuses another type, damage does not ask it.
            conn.execute_batch(
                "PRAGMA writable_schema = ON; \
                 UPDATE sqlite_master SET sql = replace(sql, ') STRICT', ')') WHERE name = 'kept'; \
                 PRAGMA writable_schema = RESET;",
            )
            .expect("no longer strict");
            conn.execute(&format!("UPDATE kept SET {edit} WHERE kept_id = 'a-0'"), [])
                .expect("damaged");
            drop(conn);
            let dir = backend.path().parent().and_then(|dir| dir.parent());
            let again = LocalSqliteBackend::open(dir.expect("dir")).expect("open");
            assert_eq!(ids(&again), ["b-0"], "{edit}");
            assert_eq!(again.kept_whole("a-0", NOW).expect("read"), None, "{edit}");
            assert!(again.kept_whole("b-0", NOW).expect("read").is_some());
        }
    }

    /// Listing and letting go read nothing of what is in the states: it stands in
    /// a table of its own, which here is not there at all.
    #[test]
    fn a_list_does_not_walk_the_states() {
        let (_dir, backend) = open();
        for n in 0..3 {
            put(&backend, state("a", n, 9_000, NOW));
        }
        let conn = Connection::open(backend.path()).expect("db");
        conn.execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE kept_content;")
            .expect("gone");
        assert_eq!(ids(&backend).len(), 3);
        assert!(backend.kept_whole("a-0", NOW).is_err());
    }

    /// Every `item<n>x` that stands in the database or its log.
    fn items_on_disk(backend: &LocalSqliteBackend) -> std::collections::BTreeSet<usize> {
        let log = backend.path().with_extension("db-wal");
        let mut found = std::collections::BTreeSet::new();
        for file in [backend.path().to_owned(), log] {
            let bytes = std::fs::read(file).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            let numbers = text.split("item").skip(1);
            found.extend(numbers.filter_map(|rest| rest.split_once('x')?.0.parse::<usize>().ok()));
        }
        found
    }

    /// What was removed leaves the disk, whatever lay beside it: states of many
    /// sizes come and go in a random order, by hand and by the bounds, and after a
    /// rewrite no word of a gone one is in either file. The rewrite does that
    /// alone: here nothing is overwritten as it is deleted, so all of it stays
    /// behind until then.
    #[test]
    fn many_shapes_leave_no_word_behind() {
        let mut pieces = 0;
        for seed in 1..=8_u64 {
            let (_dir, backend) = open();
            let conn = backend.conn().expect("conn");
            conn.execute_batch("PRAGMA secure_delete = OFF;")
                .expect("nothing is overwritten");
            drop(conn);
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut next = |n: usize| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                usize::try_from(x % 1_000_003).expect("n") % n
            };
            let there = |backend: &LocalSqliteBackend| -> Vec<usize> {
                let ids = ids(backend).into_iter();
                ids.filter_map(|id| id.parse().ok()).collect()
            };
            for n in 0..60 {
                let kept = there(&backend);
                if kept.len() > 3 && next(2) == 0 {
                    let kept_id = kept[next(kept.len())].to_string();
                    backend
                        .commit(&[Change::RemoveKept { kept_id }])
                        .expect("removed");
                } else {
                    let words = [1, 4, 15, 40, 90, 200, 600, 2_000][next(8)];
                    let body = format!("item{n}x ").repeat(words);
                    let mut one = state(&format!("p{}", n % 19), 0, 0, NOW);
                    one.kept_id = n.to_string();
                    let title = Some(format!("item{n}x"));
                    one.content = if next(3) == 0 {
                        KeptContent::Blob {
                            title,
                            definition: body.clone(),
                            snapshot: body.into_bytes(),
                        }
                    } else {
                        KeptContent::Json {
                            title,
                            definition: "{}".to_owned(),
                            state: body,
                        }
                    };
                    put(&backend, one);
                }
                let kept: std::collections::BTreeSet<usize> = there(&backend).into_iter().collect();
                let found = items_on_disk(&backend);
                assert!(found.is_superset(&kept), "what is kept is there");
                pieces += found.difference(&kept).count();
                if n % 20 == 19 {
                    backend.wipe().expect("rewritten");
                    assert_eq!(items_on_disk(&backend), kept, "seed {seed}, step {n}");
                }
            }
        }
        assert!(pieces > 0, "without a rewrite something stays behind");
    }

    /// The sign that a rewrite is owed is written with the removal, and only the
    /// rewrite takes it away: a bound that lets a state go leaves it, and so does
    /// the step to this schema, once.
    #[test]
    fn a_removal_says_that_a_rewrite_is_owed() {
        let (dir, backend) = open();
        let owed =
            |backend: &LocalSqliteBackend| wipe_owed(&backend.conn().expect("conn")).expect("meta");
        assert!(
            owed(&backend),
            "the step itself, for what was removed before it"
        );
        backend.wipe().expect("rewritten");
        assert!(!owed(&backend));
        for n in 0..LIMITS.kept_max_states {
            put(&backend, state("a", n, 1, NOW));
        }
        assert!(!owed(&backend), "nothing went yet");
        put(&backend, state("a", 99, 1, NOW));
        assert!(owed(&backend), "a bound");
        drop(backend);
        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        assert!(owed(&backend), "it is stored");
        backend.wipe().expect("rewritten");
        backend
            .commit(&[Change::RemoveKept {
                kept_id: "nobody".to_owned(),
            }])
            .expect("nothing to remove");
        assert!(!owed(&backend));
        let panel_id = "a".to_owned();
        backend
            .commit(&[Change::RemoveKeptOf { panel_id }])
            .expect("removed");
        assert!(owed(&backend) && ids(&backend).is_empty());
    }

    /// The log is cut after a removal and not after every change: an ordinary
    /// commit stays in it, as it does without all this.
    #[test]
    fn an_ordinary_commit_does_not_cut_the_log() {
        let (dir, backend) = open();
        let length =
            || std::fs::metadata(dir.path().join("a2ui/a2ui.db-wal")).map_or(0, |file| file.len());
        let ordinary = |n: u64| {
            backend
                .commit(&[Change::DropActions {
                    surface_id: "orders".to_owned(),
                    through_seq: n,
                }])
                .and_then(|()| {
                    let conn = backend.conn()?;
                    put_number(&conn, "test", Some(n))
                })
                .expect("a change");
        };
        assert_eq!(length(), 0, "cut as it opens");
        ordinary(1);
        let one = length();
        assert!(one > 0);
        ordinary(2);
        assert!(length() > one, "it grows");
        put(&backend, state("a", 0, 1, NOW));
        assert_eq!(length(), 0, "a change that may have let go of a state");
    }
}
