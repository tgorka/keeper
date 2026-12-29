//! The panels' last states in `a2ui.db` (D-125): tables no replicating backend
//! reads. A state is written in the transaction of the change that takes it
//! away, and what passes a bound goes in that transaction too: by weight first
//! (`KeptWhy::weight`), then the oldest.
//!
//! "Oldest" is the order they were kept in, never a time. An age is counted by a
//! time of the table's own ([`Seen`]), which does not believe a clock at once
//! that jumps.

use std::collections::{BTreeMap, BTreeSet};

use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{
    KeptContent, KeptRow, KeptState, KeptWhole, PanelOrigins, PortError, TypedOwner, UndoTarget,
    LIMITS,
};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use sha2::{Digest, Sha256};

use super::{at, from_sql, storage, stored_origins, to_sql, told_origins};

/// Set in `meta` while pieces of a removed state may still lie in the file:
/// [`BY_A_BOUND`] or [`BY_THE_PERSON`].
const WIPE_OWED: &str = "kept_wipe_owed";
/// What is owed can wait: a bound or an age let something go, or it is drawn
/// again.
const BY_A_BOUND: u64 = 1;
/// It cannot. The step to this schema says so too, for what went before it.
const BY_THE_PERSON: u64 = 2;
/// When the file was rewritten last.
const WIPED: &str = "kept_wiped_ms";
/// How often, at most, for what can wait.
const WIPE_EVERY_MS: u64 = 24 * 60 * 60 * 1000;

/// [`Seen`]'s numbers in `meta`.
const TIME: &str = "kept_time_ms";
const AT: &str = "kept_seen_ms";
const TOP: &str = "kept_top_ms";
const TOP_TIME: &str = "kept_top_time_ms";
const JUMP: &str = "kept_jump_ms";
const JUMP_LAST: &str = "kept_jump_last_ms";

/// How far the clock may move between two looks and be believed at once, and how
/// long it has to go on after a jump to be believed then.
const STEP_MS: u64 = 24 * 60 * 60 * 1000;

/// 2025-01-01. There were no kept states then, so a clock before it is wrong: a
/// device that starts in 1970.
const NO_CLOCK_MS: u64 = 1_735_689_600_000;

/// What a state kept while the clock was behind counts from: not known yet, and
/// set when the clock is right again ([`look`]).
const LATER: u64 = i64::MAX.unsigned_abs();

pub(super) fn number(conn: &Connection, key: &str) -> Result<Option<u64>, PortError> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map(|value| value.map(from_sql))
        .map_err(storage)
}

pub(super) fn put_number(
    conn: &Connection,
    key: &str,
    value: Option<u64>,
) -> Result<(), PortError> {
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

/// The time kept states are aged by. It goes with the clock while that moves by no
/// more than [`STEP_MS`] between two looks. A larger move may be a device that was
/// off or a clock that is wrong, and is a jump at first: until it is believed, what
/// would be too old is out of reach and not removed.
///
/// A jump is believed once the clock has gone on from there for [`STEP_MS`]. Where
/// the next look is another jump, it confirms the time up to the first and no more;
/// where the clock comes back, the jump is forgotten. And a clock that went back,
/// was believed there and then comes back to where it was counts from where it was:
/// it is not counted twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    /// The time passed so far.
    time: u64,
    /// The clock that `time` stands for.
    at: u64,
    /// The highest clock ever believed, and the time then.
    top: (u64, u64),
    /// A clock that jumped, as it was seen first and last.
    jump: Option<(u64, u64)>,
}

impl Seen {
    fn of(conn: &Connection, now: u64) -> Result<Self, PortError> {
        let time = number(conn, TIME)?.unwrap_or(0);
        let at = number(conn, AT)?.unwrap_or(now);
        Ok(Self {
            time,
            at,
            top: (
                number(conn, TOP)?.unwrap_or(at),
                number(conn, TOP_TIME)?.unwrap_or(time),
            ),
            jump: number(conn, JUMP)?.zip(number(conn, JUMP_LAST)?),
        })
    }

    fn put(self, conn: &Connection) -> Result<(), PortError> {
        put_number(conn, TIME, Some(self.time))?;
        put_number(conn, AT, Some(self.at))?;
        put_number(conn, TOP, Some(self.top.0))?;
        put_number(conn, TOP_TIME, Some(self.top.1))?;
        put_number(conn, JUMP, self.jump.map(|jump| jump.0))?;
        put_number(conn, JUMP_LAST, self.jump.map(|jump| jump.1))
    }

    fn look(self, now: u64) -> Self {
        if now < NO_CLOCK_MS {
            return Self { jump: None, ..self };
        }
        if now.abs_diff(self.at) <= STEP_MS {
            return self.follow(now);
        }
        if self.at < self.top.0 && now.saturating_add(STEP_MS) >= self.top.0 {
            // Back where it was before it went back.
            return Self {
                time: self.time.max(self.top.1),
                at: self.top.0,
                jump: self.jump.filter(|jump| jump.0 >= self.top.0),
                ..self
            }
            .look(now);
        }
        match self.jump {
            Some((first, last)) if now.abs_diff(last) <= STEP_MS => {
                let first = first.min(now);
                if now - first >= STEP_MS {
                    self.believe(first).follow(now)
                } else {
                    Self {
                        jump: Some((first, now)),
                        ..self
                    }
                }
            }
            // One jump after another, and not one back and then away from here.
            Some((first, last)) if now > last && (first >= self.at || now < self.at) => Self {
                jump: Some((now, now)),
                ..self.believe(first).follow(last)
            },
            _ => Self {
                jump: Some((now, now)),
                ..self
            },
        }
    }

    /// Go with the clock to `now`, back as well as on: a clock that is put back by
    /// a minute takes the minute, and none is counted twice.
    fn follow(self, now: u64) -> Self {
        let time = if now >= self.at {
            self.time.saturating_add(now - self.at)
        } else {
            self.time.saturating_sub(self.at - now)
        };
        let top = if self.at == self.top.0 || now >= self.top.0 {
            (now, time)
        } else {
            self.top
        };
        Self {
            time,
            at: now,
            top,
            jump: None,
        }
    }

    /// The clock was right to jump to `to`. The time up to there has passed where
    /// it is above every clock believed before. Below, one of the two was wrong,
    /// and only what is seen going on from there counts.
    fn believe(self, to: u64) -> Self {
        let mut seen = Self {
            at: to,
            jump: None,
            ..self
        };
        if to >= self.top.0 {
            seen.time = self.told(to);
            seen.top = (to, seen.time);
        }
        seen
    }

    /// Whether a state may count from `now`: this look is believed, or it is above
    /// every clock that was. One behind says nothing of what passed meanwhile.
    fn counts(self, now: u64) -> bool {
        now == self.at || now >= self.top.0
    }

    /// The time it is if the clock is right.
    fn told(self, now: u64) -> u64 {
        if now >= self.top.0 {
            self.time.max(self.top.1.saturating_add(now - self.top.0))
        } else {
            self.time.saturating_add(now.saturating_sub(self.at))
        }
    }
}

/// Look at the clock and remember it. A state kept while it was wrong counts from
/// now: it is neither kept for as long as the clock was ahead, nor old by what the
/// store learns only later.
fn look(tx: &Transaction<'_>, now: u64) -> Result<Seen, PortError> {
    let seen = Seen::of(tx, now)?.look(now);
    if now >= NO_CLOCK_MS || number(tx, AT)?.is_some() {
        // A first look at no clock at all says nothing to go on from.
        seen.put(tx)?;
    }
    if seen.counts(now) {
        tx.execute(
            "UPDATE kept SET counted_from_ms = ?1 WHERE counted_from_ms > ?1",
            [to_sql(seen.told(now))],
        )
        .map_err(storage)?;
    }
    Ok(seen)
}

/// The time passed for this store, as `counted_from_ms` counts it and no date, by a
/// clock that is believed; `now` is what it shows.
pub(super) fn time(tx: &Transaction<'_>, now: u64) -> Result<u64, PortError> {
    Ok(look(tx, now)?.time)
}

/// The same if the clock is right at `now`, which nobody has looked at yet: no state is
/// older than it says.
pub(super) fn time_at_most(conn: &Connection, now: u64) -> Result<u64, PortError> {
    Ok(Seen::of(conn, now)?.told(now))
}

/// Whether [`super::LocalSqliteBackend::wipe`] has something to do at `now`.
pub(super) fn wipe_due(conn: &Connection, now: u64) -> Result<bool, PortError> {
    let Some(owed) = number(conn, WIPE_OWED)? else {
        return Ok(false);
    };
    let last = number(conn, WIPED)?.and_then(|last| now.checked_sub(last));
    Ok(owed >= BY_THE_PERSON || last.is_none_or(|age| age >= WIPE_EVERY_MS))
}

pub(super) fn wiped(conn: &Connection, now: u64) -> Result<(), PortError> {
    put_number(conn, WIPED, Some(now))?;
    put_number(conn, WIPE_OWED, None)
}

/// Say, in the transaction of a removal, that the file is owed a rewrite.
fn owe_a_wipe(tx: &Transaction<'_>, by: u64) -> Result<(), PortError> {
    let owed = number(tx, WIPE_OWED)?.unwrap_or(0);
    put_number(tx, WIPE_OWED, Some(owed.max(by)))
}

/// Run a removal; where it removed a state, the file is owed a rewrite.
fn remove_by(
    tx: &Transaction<'_>,
    by: u64,
    sql: &str,
    values: impl rusqlite::Params,
) -> Result<(), PortError> {
    if tx.execute(sql, values).map_err(storage)? > 0 {
        owe_a_wipe(tx, by)?;
    }
    Ok(())
}

const COLUMNS: &str = "kept_id, panel_id, surface_id, why, kept_at_ms, counted_from_ms, \
     wire_authored, bytes, raw, title";

// The readers below take a column by its name and never by its number. A column more
// in a query moves the numbers of those after it, and what is read then is another
// column, without an error: the one that says what goes first under a bound, say.
// One that the query lacks is no value that cannot be read, and [`at`] says so.

/// A text column that may hold any bytes: `None` where it is no UTF-8.
fn readable(row: &Row<'_>, column: &str) -> Option<String> {
    match at(row, column).ok()? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    }
}

/// A nullable text column, distinguishing SQL `NULL` from invalid UTF-8 or a
/// wrong SQLite storage class.
enum TextColumn {
    Null,
    Text(String),
    Unreadable,
}

fn text_column(row: &Row<'_>, column: &str) -> TextColumn {
    match at(row, column) {
        Ok(ValueRef::Null) => TextColumn::Null,
        Ok(ValueRef::Text(bytes)) => match std::str::from_utf8(bytes) {
            Ok(text) => TextColumn::Text(text.to_owned()),
            Err(_) => TextColumn::Unreadable,
        },
        _ => TextColumn::Unreadable,
    }
}

fn opt_int(row: &Row<'_>, column: &str) -> Option<i64> {
    match at(row, column) {
        Ok(ValueRef::Integer(n)) => Some(n),
        _ => None,
    }
}

fn opt_u64(row: &Row<'_>, column: &str) -> Option<u64> {
    opt_int(row, column).map(from_sql)
}

/// Whether both halves of a typed row's owner can be read.
fn owner_readable(row: &Row<'_>) -> bool {
    readable(row, "owner_server").is_some() && readable(row, "owner_person").is_some()
}

fn opt_blob(row: &Row<'_>, column: &str) -> Option<Vec<u8>> {
    match at(row, column) {
        Ok(ValueRef::Blob(bytes)) => Some(bytes.to_vec()),
        _ => None,
    }
}

/// Validate a retained `definition` JSON column in [`trim`] using the exact
/// [`crate::store::parse_kept_definition`] deserializer that `state_check`
/// uses (rejecting unpaired Unicode surrogates, excessive JSON nesting,
/// non-object components, numeric `slot`, unknown fields, and non-lossless
/// numbers) plus catalog, `slot`, `catalog_digest`, size, and depth bounds.
fn definition_intact(text: &str) -> bool {
    let Some(definition) = crate::store::parse_kept_definition(text) else {
        return false;
    };
    let known_catalog = definition.catalog_id == keeper_a2ui_api::CATALOG_ID
        || definition.catalog_id == keeper_a2ui_api::GRAPH_CATALOG_ID
        || crate::validate::newer_catalog_id(&definition.catalog_id);
    u64::try_from(text.len()).unwrap_or(u64::MAX) <= LIMITS.batch_max_bytes
        && known_catalog
        && definition
            .catalog_digest
            .as_deref()
            .is_none_or(|digest| crate::validate::catalog_digest(digest).is_ok())
        && definition
            .slot
            .as_deref()
            .is_none_or(|slot| crate::validate::slot_id(slot).is_ok())
        && crate::validate::component_count(&definition.components).is_ok()
        && definition.components.iter().all(|component| {
            crate::validate::json_depth(component, crate::validate::COMPONENT_DEPTH).is_ok()
        })
}

/// Validate a retained JSON `/state` column in [`trim`] through the shared
/// lossless parser [`crate::store::parse_kept_json_state`] used by
/// `state_check` and `surface_restore`.
fn json_state_intact(text: &str) -> bool {
    crate::store::parse_kept_json_state(text).is_some()
}

/// Recorded raw-blob inventory and digest for a `raw = 1` kept row.
struct RawIntegrity {
    has_snapshot: Option<i64>,
    delta_count: Option<i64>,
    digest: Option<Vec<u8>>,
}

/// SHA-256 over the ordered `(kind, ordinal, length, bytes)` sequence of a
/// raw-stored kept state (`kind = 0` for snapshot at `seq == 0`, `1` for
/// deltas at `seq > 0`).
fn raw_blob_digest(blobs: &[(i64, &[u8])]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let count = u64::try_from(blobs.len()).unwrap_or(u64::MAX);
    hasher.update(count.to_le_bytes());
    for &(seq, bytes) in blobs {
        let kind = u8::from(seq != 0);
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        hasher.update([kind]);
        hasher.update(seq.to_le_bytes());
        hasher.update(len.to_le_bytes());
        hasher.update(bytes);
    }
    hasher.finalize().into()
}

/// Verify that `blobs` is non-empty, matches the recorded snapshot presence and
/// contiguous `1..=delta_count` delta ordinals, and matches the recorded
/// SHA-256 `raw_digest`.
fn raw_blobs_intact(integrity: &RawIntegrity, blobs: &[(i64, Vec<u8>)]) -> bool {
    if blobs.is_empty() {
        return false;
    }
    let Some(expected_snapshot) = integrity.has_snapshot.filter(|&v| v == 0 || v == 1) else {
        return false;
    };
    let Some(expected_deltas) = integrity.delta_count.and_then(|v| usize::try_from(v).ok()) else {
        return false;
    };
    let Some(expected_digest) = integrity.digest.as_deref().filter(|d| d.len() == 32) else {
        return false;
    };
    let expected_has_snapshot = expected_snapshot == 1;
    let expected_total = usize::from(expected_has_snapshot).saturating_add(expected_deltas);
    if blobs.len() != expected_total {
        return false;
    }
    let mut index = 0usize;
    if expected_has_snapshot {
        if blobs.get(index).is_none_or(|(seq, _)| *seq != 0) {
            return false;
        }
        index += 1;
    }
    for ordinal in 1..=expected_deltas {
        let Ok(expected_seq) = i64::try_from(ordinal) else {
            return false;
        };
        if blobs.get(index).is_none_or(|(seq, _)| *seq != expected_seq) {
            return false;
        }
        index += 1;
    }
    let slices: Vec<(i64, &[u8])> = blobs
        .iter()
        .map(|(seq, bytes)| (*seq, bytes.as_slice()))
        .collect();
    raw_blob_digest(&slices).as_slice() == expected_digest
}

/// A kept state's row at `now`; `None` where a column of it is not what it should
/// be, and for a word of a why this keeper does not know. `other_typed_bytes` is
/// subtracted so one account's private `kept_typed` byte length never leaks into
/// another account's `kept_list` output (Story 1.4, M2).
fn kept_row(
    row: &Row<'_>,
    seen: Seen,
    now: u64,
    has_typed: bool,
    other_typed_bytes: u64,
) -> Option<KeptRow> {
    let number = |column: &str| row.get(column).ok().map(from_sql);
    let total_bytes = row
        .get::<_, i64>("bytes")
        .ok()
        .and_then(|n| u64::try_from(n).ok())?;
    let bytes = total_bytes.saturating_sub(other_typed_bytes);
    let age_ms = seen.told(now).saturating_sub(number("counted_from_ms")?);
    let kept_at_ms = number("kept_at_ms")?;
    Some(KeptRow {
        kept_id: readable(row, "kept_id")?,
        panel_id: readable(row, "panel_id")?,
        surface_id: readable(row, "surface_id")?,
        why: KeptWhy::of(&readable(row, "why")?)?,
        kept_at_ms: if kept_at_ms > now {
            now.saturating_sub(age_ms)
        } else {
            kept_at_ms
        },
        age_ms,
        wire_authored: number("wire_authored")? != 0,
        bytes,
        raw: number("raw")? != 0,
        title: readable(row, "title"),
        has_typed,
    })
}

/// Every kept state without its content, oldest first, marking `has_typed` and
/// projecting owner-visible `bytes` strictly for `owner`.
pub(super) fn all(
    conn: &Connection,
    now: u64,
    owner: &TypedOwner,
) -> Result<Vec<KeptRow>, PortError> {
    let seen = Seen::of(conn, now)?;
    let rows = conn
        .prepare(&format!(
            "SELECT {COLUMNS}, \
             EXISTS (SELECT 1 FROM kept_typed kt \
                     WHERE kt.kept_seq = kept.seq \
                       AND kt.owner_server IS ?1 \
                       AND kt.owner_person IS ?2) AS has_typed, \
             COALESCE((SELECT SUM(length(CAST(kt2.typed AS BLOB))) FROM kept_typed kt2 \
                       WHERE kt2.kept_seq = kept.seq \
                         AND (kt2.owner_server IS NOT ?1 OR kt2.owner_person IS NOT ?2)), 0) \
             AS other_typed_bytes \
             FROM kept ORDER BY seq"
        ))
        .map_err(storage)?
        .query_map(params![owner.server, owner.person], |row| {
            let has_typed = row.get::<_, bool>("has_typed").unwrap_or(false);
            let other_bytes = row
                .get::<_, i64>("other_typed_bytes")
                .ok()
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or(0);
            Ok(kept_row(row, seen, now, has_typed, other_bytes))
        })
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

/// One kept state whole, exposing only `owner`'s unsent typed text and
/// owner-visible byte count.
pub(super) fn whole(
    conn: &Connection,
    kept_id: &str,
    now: u64,
    owner: &TypedOwner,
) -> Result<Option<KeptWhole>, PortError> {
    let seen = Seen::of(conn, now)?;
    let found = conn
        .query_row(
            &format!(
                "SELECT {COLUMNS}, title IS NOT NULL AS titled, seq, \
                 COALESCE((SELECT SUM(length(CAST(kt2.typed AS BLOB))) FROM kept_typed kt2 \
                           WHERE kt2.kept_seq = kept.seq \
                             AND (kt2.owner_server IS NOT ?2 OR kt2.owner_person IS NOT ?3)), 0) \
                 AS other_typed_bytes \
                 FROM kept WHERE kept_id = ?1"
            ),
            params![kept_id, owner.server, owner.person],
            |row| {
                let titled: bool = row.get("titled")?;
                let seq: i64 = row.get("seq")?;
                let other_bytes = row
                    .get::<_, i64>("other_typed_bytes")
                    .ok()
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0);
                Ok(kept_row(row, seen, now, false, other_bytes).map(|read| (read, titled, seq)))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some(Some((mut row, titled, seq))) = found else {
        return Ok(None);
    };
    let typed_col = conn
        .query_row(
            "SELECT typed FROM kept_typed \
             WHERE kept_seq = ?1 AND owner_server IS ?2 AND owner_person IS ?3",
            params![seq, owner.server, owner.person],
            |row| Ok(text_column(row, "typed")),
        )
        .optional()
        .map_err(storage)?;
    let (typed, typed_lost, has_typed) = match typed_col {
        None => (None, false, false),
        Some(TextColumn::Text(text)) => (Some(text), false, true),
        Some(TextColumn::Null | TextColumn::Unreadable) => (None, true, true),
    };
    row.has_typed = has_typed;
    let content = conn
        .query_row(
            "SELECT definition, state, raw_has_snapshot, raw_delta_count, raw_digest, \
             undo_epoch, undo_definition_rev, undo_revision, origin, saved_origin \
             FROM kept_content WHERE seq = ?1",
            [seq],
            |row| {
                let undo_target = match (
                    opt_u64(row, "undo_epoch"),
                    opt_u64(row, "undo_definition_rev"),
                    opt_u64(row, "undo_revision"),
                ) {
                    (Some(epoch), Some(definition_rev), Some(revision)) => Some(UndoTarget {
                        epoch,
                        definition_rev,
                        revision,
                    }),
                    _ => None,
                };
                Ok((
                    text_column(row, "definition"),
                    text_column(row, "state"),
                    RawIntegrity {
                        has_snapshot: opt_int(row, "raw_has_snapshot"),
                        delta_count: opt_int(row, "raw_delta_count"),
                        digest: opt_blob(row, "raw_digest"),
                    },
                    undo_target,
                    told_origins(row),
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let mut raw_blobs = Vec::new();
    let mut blob_lost = false;
    {
        let mut stmt = conn
            .prepare("SELECT seq, bytes FROM kept_blob WHERE kept_seq = ?1 ORDER BY seq")
            .map_err(storage)?;
        let mut rows = stmt.query([seq]).map_err(storage)?;
        while let Some(blob_row) = rows.next().map_err(storage)? {
            match (blob_row.get_ref(0), blob_row.get_ref(1)) {
                (Ok(ValueRef::Integer(blob_seq)), Ok(ValueRef::Blob(bytes))) => {
                    raw_blobs.push((blob_seq, bytes.to_owned()));
                }
                _ => blob_lost = true,
            }
        }
    }
    let (definition, state, mut state_lost, undo_target, origins) = match content {
        Some((definition, state, integrity, undo_target, origins)) => {
            let definition = match definition {
                TextColumn::Text(text) => Some(text),
                TextColumn::Null | TextColumn::Unreadable => None,
            };
            let (state, state_lost) = match (row.raw, state) {
                (false, TextColumn::Text(text)) => (Some(text), false),
                (false, TextColumn::Null | TextColumn::Unreadable) => (None, true),
                (true, TextColumn::Null) => (None, !raw_blobs_intact(&integrity, &raw_blobs)),
                (true, TextColumn::Text(_) | TextColumn::Unreadable) => (None, true),
            };
            (definition, state, state_lost, undo_target, origins)
        }
        None => (None, None, true, None, PanelOrigins::default()),
    };
    state_lost |= blob_lost;
    let blobs = raw_blobs.into_iter().map(|(_, bytes)| bytes).collect();
    Ok(Some(KeptWhole {
        title_lost: titled && row.title.is_none(),
        state_lost,
        typed_lost,
        row,
        definition,
        state,
        blobs,
        origins,
        typed,
        undo_target,
    }))
}

/// Read one surface's live unsent typed text JSON for `owner`.
///
/// # Errors
/// [`PortError::Storage`] if the stored row for `owner` is unreadable (invalid
/// UTF-8 or wrong SQLite storage class) rather than silently returning `None`.
pub(super) fn typed_get(
    conn: &Connection,
    surface_id: &str,
    owner: &TypedOwner,
) -> Result<Option<String>, PortError> {
    conn.query_row(
        "SELECT typed FROM typed \
         WHERE surface_id = ?1 AND owner_server IS ?2 AND owner_person IS ?3",
        params![surface_id, owner.server, owner.person],
        |row| Ok(text_column(row, "typed")),
    )
    .optional()
    .map_err(storage)?
    .map_or(Ok(None), |col| match col {
        TextColumn::Text(text) => Ok(Some(text)),
        TextColumn::Null | TextColumn::Unreadable => Err(PortError::Storage(
            "stored typed text cannot be read".to_owned(),
        )),
    })
}

/// Upsert `owner`'s live typed row for `surface_id`. Returns `true` (and marks
/// a person-initiated disk rewrite) when an existing row had bytes removed,
/// shortened, replaced, or corrupted so old plaintext must be physically
/// erased from SQLite pages and the WAL (Story 1.4, AD-18).
pub(super) fn put_typed(
    tx: &Transaction<'_>,
    surface_id: &str,
    owner: &TypedOwner,
    typed: &str,
    bytes: u64,
    updated_at_ms: u64,
) -> Result<bool, PortError> {
    let previous = tx
        .query_row(
            "SELECT typed FROM typed \
             WHERE surface_id = ?1 AND owner_server IS ?2 AND owner_person IS ?3",
            params![surface_id, owner.server, owner.person],
            |row| Ok(text_column(row, "typed")),
        )
        .optional()
        .map_err(storage)?;
    let removed_or_replaced = match previous {
        None => false,
        Some(TextColumn::Null | TextColumn::Unreadable) => true,
        Some(TextColumn::Text(old_raw)) => match (
            crate::store::parse_kept_typed(&old_raw),
            crate::store::parse_kept_typed(typed),
        ) {
            (Some(old_map), Some(new_map)) => {
                crate::validate::typed_removed_or_replaced(&old_map, &new_map)
            }
            _ => old_raw != typed,
        },
    };
    tx.prepare_cached(
        "INSERT INTO typed (surface_id, owner_server, owner_person, typed, bytes, \
         updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (surface_id, owner_server, owner_person) DO UPDATE SET \
         typed = excluded.typed, bytes = excluded.bytes, \
         updated_at_ms = excluded.updated_at_ms",
    )
    .and_then(|mut stmt| {
        stmt.execute(params![
            surface_id,
            owner.server,
            owner.person,
            typed,
            to_sql(bytes),
            to_sql(updated_at_ms),
        ])
    })
    .map_err(storage)?;
    if removed_or_replaced {
        owe_a_wipe(tx, BY_THE_PERSON)?;
    }
    Ok(removed_or_replaced)
}

/// Every owner's raw live `typed` JSON text for `surface_id` (`None` where a
/// stored row is NULL or not valid UTF-8 text).
pub(super) fn surface_typed_raw(
    conn: &Connection,
    surface_id: &str,
) -> Result<Vec<Option<String>>, PortError> {
    let mut stmt = conn
        .prepare("SELECT typed FROM typed WHERE surface_id = ?1")
        .map_err(storage)?;
    let mut rows = stmt.query([surface_id]).map_err(storage)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(storage)? {
        match text_column(row, "typed") {
            TextColumn::Text(text) => out.push(Some(text)),
            TextColumn::Null | TextColumn::Unreadable => out.push(None),
        }
    }
    Ok(out)
}

/// Re-filter every owner's live `typed` row and historical `kept_typed` rows
/// for `surface_id` (and its `panel_id`) against `secret_paths` when a surface
/// definition reclassifies fields as secret. Strips matching entries (deleting
/// rows emptied by stripping), updates `kept.bytes` accurately, and marks a
/// person-priority disk wipe if any bytes were removed (Story 1.4, H7).
pub(super) fn strip_surface_typed_secrets(
    tx: &Transaction<'_>,
    surface_id: &str,
    secret_paths: &[String],
) -> Result<bool, PortError> {
    if secret_paths.is_empty() {
        return Ok(false);
    }
    let secrets: BTreeSet<String> = secret_paths.iter().cloned().collect();
    let mut stripped_any = strip_live_typed_secrets(tx, surface_id, &secrets)?;
    if strip_kept_typed_secrets(tx, surface_id, &secrets)? {
        stripped_any = true;
    }
    if stripped_any {
        owe_a_wipe(tx, BY_THE_PERSON)?;
    }
    Ok(stripped_any)
}

/// Constant non-JSON sentinel replacing an unreadable or corrupt `typed` /
/// `kept_typed` payload when a surface definition reclassifies fields as
/// secret. Contains zero original plaintext so physical disk erasure removes
/// all reclassified bytes while `parse_kept_typed` continues to report damaged
/// typed state (`SavedPart::Typed`) and refuse destructive restore.
const DAMAGED_TYPED_SENTINEL: &str = "[damaged]";

fn strip_live_typed_secrets(
    tx: &Transaction<'_>,
    surface_id: &str,
    secrets: &BTreeSet<String>,
) -> Result<bool, PortError> {
    let existing: Vec<(i64, bool, TextColumn)> = {
        let mut stmt = tx
            .prepare(
                "SELECT rowid AS rowid, owner_server, owner_person, typed FROM typed \
                 WHERE surface_id = ?1",
            )
            .map_err(storage)?;
        let mut rows = stmt.query([surface_id]).map_err(storage)?;
        let mut list = Vec::new();
        while let Some(row) = rows.next().map_err(storage)? {
            if let Some(rowid) = opt_int(row, "rowid") {
                let owner_ok = owner_readable(row);
                list.push((rowid, owner_ok, text_column(row, "typed")));
            }
        }
        list
    };
    let mut stripped_any = false;
    for (rowid, owner_ok, col) in existing {
        let raw = match col {
            TextColumn::Text(raw) => Some(raw),
            TextColumn::Null | TextColumn::Unreadable => None,
        };
        let parsed = if owner_ok {
            raw.as_deref().and_then(crate::store::parse_kept_typed)
        } else {
            None
        };
        let Some(mut map) = parsed else {
            if raw.as_deref() == Some(DAMAGED_TYPED_SENTINEL) {
                continue;
            }
            stripped_any = true;
            let bytes = u64::try_from(DAMAGED_TYPED_SENTINEL.len()).unwrap_or(u64::MAX);
            tx.execute(
                "UPDATE typed SET typed = ?2, bytes = ?3 WHERE rowid = ?1",
                params![rowid, DAMAGED_TYPED_SENTINEL, to_sql(bytes)],
            )
            .map_err(storage)?;
            continue;
        };
        let original = map.clone();
        crate::validate::strip_secret_typed(&mut map, secrets);
        if map == original {
            continue;
        }
        stripped_any = true;
        if map.is_empty() {
            tx.execute("DELETE FROM typed WHERE rowid = ?1", [rowid])
                .map_err(storage)?;
        } else {
            let ordered = crate::store::keys_in_order(map);
            let json = serde_json::to_string(&ordered).map_err(storage)?;
            crate::validate::typed_map_stored(&ordered).map_err(storage)?;
            let stored_bytes = u64::try_from(json.len()).unwrap_or(u64::MAX);
            tx.execute(
                "UPDATE typed SET typed = ?2, bytes = ?3 WHERE rowid = ?1",
                params![rowid, json, to_sql(stored_bytes)],
            )
            .map_err(storage)?;
        }
    }
    Ok(stripped_any)
}

fn strip_kept_typed_secrets(
    tx: &Transaction<'_>,
    surface_id: &str,
    secrets: &BTreeSet<String>,
) -> Result<bool, PortError> {
    let panel_id: Option<String> = tx
        .query_row(
            "SELECT panel_id FROM surface WHERE surface_id = ?1",
            [surface_id],
            |row| Ok(readable(row, "panel_id")),
        )
        .optional()
        .map_err(storage)?
        .flatten()
        .filter(|pid| !pid.is_empty());
    let kept_rows: Vec<(i64, i64, bool, TextColumn, u64)> = {
        let mut stmt = match &panel_id {
            Some(_) => tx.prepare(
                "SELECT kt.rowid AS rowid, kt.kept_seq AS kept_seq, \
                 kt.owner_server AS owner_server, kt.owner_person AS owner_person, \
                 kt.typed AS typed, \
                 COALESCE(length(CAST(kt.typed AS BLOB)), 0) AS typed_len \
                 FROM kept_typed kt \
                 JOIN kept k ON k.seq = kt.kept_seq \
                 WHERE k.panel_id = ?1 OR (COALESCE(k.panel_id, '') = '' AND k.surface_id = ?2)",
            ),
            None => tx.prepare(
                "SELECT kt.rowid AS rowid, kt.kept_seq AS kept_seq, \
                 kt.owner_server AS owner_server, kt.owner_person AS owner_person, \
                 kt.typed AS typed, \
                 COALESCE(length(CAST(kt.typed AS BLOB)), 0) AS typed_len \
                 FROM kept_typed kt \
                 JOIN kept k ON k.seq = kt.kept_seq \
                 WHERE COALESCE(k.panel_id, '') = '' AND k.surface_id = ?1",
            ),
        }
        .map_err(storage)?;
        let mut rows = match &panel_id {
            Some(pid) => stmt.query(params![pid, surface_id]),
            None => stmt.query([surface_id]),
        }
        .map_err(storage)?;
        let mut list = Vec::new();
        while let Some(row) = rows.next().map_err(storage)? {
            if let (Some(rowid), Some(seq)) = (opt_int(row, "rowid"), opt_int(row, "kept_seq")) {
                let owner_ok = owner_readable(row);
                let old_len = opt_int(row, "typed_len")
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0);
                list.push((rowid, seq, owner_ok, text_column(row, "typed"), old_len));
            }
        }
        list
    };
    let mut stripped_any = false;
    for (rowid, kept_seq, owner_ok, col, old_bytes) in kept_rows {
        let raw = match col {
            TextColumn::Text(raw) => Some(raw),
            TextColumn::Null | TextColumn::Unreadable => None,
        };
        let parsed = if owner_ok {
            raw.as_deref().and_then(crate::store::parse_kept_typed)
        } else {
            None
        };
        let new_bytes = match parsed {
            Some(mut map) => {
                let original = map.clone();
                crate::validate::strip_secret_typed(&mut map, secrets);
                if map == original {
                    continue;
                }
                stripped_any = true;
                if map.is_empty() {
                    tx.execute("DELETE FROM kept_typed WHERE rowid = ?1", [rowid])
                        .map_err(storage)?;
                    0_u64
                } else {
                    let ordered = crate::store::keys_in_order(map);
                    let json = serde_json::to_string(&ordered).map_err(storage)?;
                    crate::validate::typed_map_stored(&ordered).map_err(storage)?;
                    let stored_bytes = u64::try_from(json.len()).unwrap_or(u64::MAX);
                    tx.execute(
                        "UPDATE kept_typed SET typed = ?2, bytes = ?3 WHERE rowid = ?1",
                        params![rowid, json, to_sql(stored_bytes)],
                    )
                    .map_err(storage)?;
                    stored_bytes
                }
            }
            None => {
                if raw.as_deref() == Some(DAMAGED_TYPED_SENTINEL) {
                    continue;
                }
                stripped_any = true;
                let bytes = u64::try_from(DAMAGED_TYPED_SENTINEL.len()).unwrap_or(u64::MAX);
                tx.execute(
                    "UPDATE kept_typed SET typed = ?2, bytes = ?3 WHERE rowid = ?1",
                    params![rowid, DAMAGED_TYPED_SENTINEL, to_sql(bytes)],
                )
                .map_err(storage)?;
                bytes
            }
        };
        let current_bytes: Option<i64> = tx
            .query_row("SELECT bytes FROM kept WHERE seq = ?1", [kept_seq], |r| {
                r.get(0)
            })
            .optional()
            .map_err(storage)?;
        if let Some(cur) = current_bytes.and_then(|n| u64::try_from(n).ok()) {
            let next = cur.saturating_sub(old_bytes).saturating_add(new_bytes);
            let next_sql = i64::try_from(next).unwrap_or(i64::MAX);
            tx.execute(
                "UPDATE kept SET bytes = ?2 WHERE seq = ?1",
                params![kept_seq, next_sql],
            )
            .map_err(storage)?;
        }
    }
    Ok(stripped_any)
}

/// How many kept states holding unsent typed text for `owner` were dropped
/// under a storage bound, clamping corrupt negative or non-integer values to 0.
pub(super) fn typed_dropped(conn: &Connection, owner: &TypedOwner) -> Result<u64, PortError> {
    let count: Option<u64> = conn
        .query_row(
            "SELECT count FROM kept_typed_dropped \
             WHERE owner_server IS ?1 AND owner_person IS ?2",
            params![owner.server, owner.person],
            |row| match row.get_ref(0)? {
                ValueRef::Integer(n) if n > 0 => Ok(u64::try_from(n).unwrap_or(0)),
                _ => Ok(0),
            },
        )
        .optional()
        .map_err(storage)?;
    Ok(count.unwrap_or(0))
}

/// Delete `owner`'s live typed row for `surface_id`, marking a person-initiated
/// disk rewrite when a row was removed.
pub(super) fn delete_typed(
    tx: &Transaction<'_>,
    surface_id: &str,
    owner: &TypedOwner,
) -> Result<(), PortError> {
    remove_by(
        tx,
        BY_THE_PERSON,
        "DELETE FROM typed WHERE surface_id = ?1 AND owner_server IS ?2 AND owner_person IS ?3",
        params![surface_id, owner.server, owner.person],
    )
}

/// Clear all owners' live typed rows for a surface that has been dismissed or
/// replaced (after `KeepState` carried them into `kept_typed`).
pub(super) fn clear_surface_typed(tx: &Transaction<'_>, surface_id: &str) -> Result<(), PortError> {
    remove_by(
        tx,
        BY_A_BOUND,
        "DELETE FROM typed WHERE surface_id = ?1",
        [surface_id],
    )
}

/// Compact retained `kept` sequences into `1..=n` in ascending `seq` order,
/// updating `kept`, `kept_content`, and `kept_blob` in lockstep when
/// `max_seq == i64::MAX`. Renumbers through distinct unused negative temporary
/// values first with foreign-key checks deferred to `COMMIT`, so there are zero
/// `PRIMARY KEY` / `UNIQUE` or `FOREIGN KEY` collisions.
fn compact_sequences(tx: &Transaction<'_>) -> Result<i64, PortError> {
    let old_seqs: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT seq FROM kept ORDER BY seq ASC")
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        rows
    };
    if old_seqs.is_empty() {
        return Ok(0);
    }
    let existing: BTreeSet<i64> = old_seqs.iter().copied().collect();
    let mut temps = Vec::with_capacity(old_seqs.len());
    let mut candidate = -1_i64;
    while temps.len() < old_seqs.len() {
        if !existing.contains(&candidate) {
            temps.push(candidate);
        }
        candidate = candidate.checked_sub(1).ok_or_else(|| {
            PortError::Storage("could not allocate temporary kept sequences".to_owned())
        })?;
    }
    tx.pragma_update(None, "defer_foreign_keys", true)
        .map_err(storage)?;
    {
        let mut update_kept = tx
            .prepare("UPDATE kept SET seq = ?2 WHERE seq = ?1")
            .map_err(storage)?;
        let mut update_content = tx
            .prepare("UPDATE kept_content SET seq = ?2 WHERE seq = ?1")
            .map_err(storage)?;
        let mut update_blob = tx
            .prepare("UPDATE kept_blob SET kept_seq = ?2 WHERE kept_seq = ?1")
            .map_err(storage)?;
        let mut update_typed = tx
            .prepare("UPDATE kept_typed SET kept_seq = ?2 WHERE kept_seq = ?1")
            .map_err(storage)?;
        for (&old, &tmp) in old_seqs.iter().zip(&temps) {
            update_kept.execute(params![old, tmp]).map_err(storage)?;
            update_content.execute(params![old, tmp]).map_err(storage)?;
            update_blob.execute(params![old, tmp]).map_err(storage)?;
            update_typed.execute(params![old, tmp]).map_err(storage)?;
        }
        for (index, &tmp) in temps.iter().enumerate() {
            let new_seq = i64::try_from(index + 1).map_err(storage)?;
            update_kept
                .execute(params![tmp, new_seq])
                .map_err(storage)?;
            update_content
                .execute(params![tmp, new_seq])
                .map_err(storage)?;
            update_blob
                .execute(params![tmp, new_seq])
                .map_err(storage)?;
            update_typed
                .execute(params![tmp, new_seq])
                .map_err(storage)?;
        }
    }
    i64::try_from(old_seqs.len()).map_err(storage)
}

/// What one commit keeps: [`keep`] notes each state, and [`trim`] lets go for all of
/// them at its end.
#[derive(Default)]
pub(super) struct JustKept {
    panels: BTreeSet<PanelKey>,
    /// The ids of those that are the last of their panel's state: it goes, or a
    /// person replaces it. Not of one that is only changed.
    leaving: BTreeSet<String>,
    /// Of these the ones without which the commit is not to be done.
    owed: Vec<String>,
}

/// Keep `state`; what passes a bound for it goes with [`trim`].
///
/// # Errors
/// [`PortError::Storage`]: it cannot be kept, and the commit fails with it.
pub(super) fn keep(
    tx: &Transaction<'_>,
    state: &KeptState,
    just_kept: &mut JustKept,
) -> Result<(), PortError> {
    let now = state.kept_at_ms;
    let seen = look(tx, now)?;
    let counted_from = if seen.counts(now) {
        seen.told(now)
    } else {
        LATER
    };
    let id = &state.surface_id;
    let typed_bytes: u64 = tx
        .query_row(
            "SELECT COALESCE(SUM(length(CAST(typed AS BLOB))), 0) FROM typed WHERE surface_id = ?1",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .map(from_sql)
        .map_err(storage)?;
    let base_bytes = match state.content {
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
    let (origin, saved_origin) = stored_origins(&state.origins)?;
    let origin_bytes: usize = [&origin, &saved_origin]
        .into_iter()
        .flatten()
        .map(String::len)
        .sum();
    let bytes = base_bytes
        .saturating_add(typed_bytes)
        .saturating_add(u64::try_from(origin_bytes).unwrap_or(u64::MAX));
    if bytes > LIMITS.kept_max_bytes {
        // It would push out every other one and still not fit.
        return Err(PortError::Storage(format!(
            "a panel's last state of {bytes} bytes is larger than a2uiKeptMaxBytes"
        )));
    }
    let (title, is_raw) = match &state.content {
        KeptContent::Json { title, .. } => (title.as_deref(), false),
        KeptContent::Blob { title, .. } => (title.as_deref(), true),
        KeptContent::Held => (None, true),
    };
    // Remove orphaned child rows left by any prior inconsistent edit and pick
    // the next `seq` above every table so an unrelated save never fails with
    // `UNIQUE constraint failed`.
    let orphaned_content = tx
        .execute(
            "DELETE FROM kept_content \
             WHERE NOT EXISTS (SELECT 1 FROM kept WHERE kept.seq = kept_content.seq)",
            [],
        )
        .map_err(storage)?;
    let orphaned_blobs = tx
        .execute(
            "DELETE FROM kept_blob \
             WHERE NOT EXISTS (SELECT 1 FROM kept WHERE kept.seq = kept_blob.kept_seq)",
            [],
        )
        .map_err(storage)?;
    let orphaned_typed = tx
        .execute(
            "DELETE FROM kept_typed \
             WHERE NOT EXISTS (SELECT 1 FROM kept WHERE kept.seq = kept_typed.kept_seq)",
            [],
        )
        .map_err(storage)?;
    if orphaned_content > 0 || orphaned_blobs > 0 || orphaned_typed > 0 {
        owe_a_wipe(tx, BY_A_BOUND)?;
    }
    let max_seq: i64 = tx
        .query_row(
            "SELECT MAX(seq) FROM (\
                 SELECT COALESCE(MAX(CASE WHEN typeof(seq) = 'integer' THEN seq END), 0) AS seq \
                 FROM kept \
                 UNION ALL \
                 SELECT COALESCE(MAX(CASE WHEN typeof(seq) = 'integer' THEN seq END), 0) AS seq \
                 FROM kept_content \
                 UNION ALL \
                 SELECT COALESCE(MAX(CASE WHEN typeof(kept_seq) = 'integer' THEN kept_seq END), 0) \
                 AS seq FROM kept_blob \
                 UNION ALL \
                 SELECT COALESCE(MAX(CASE WHEN typeof(kept_seq) = 'integer' THEN kept_seq END), 0) \
                 AS seq FROM kept_typed\
             )",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let max_seq = if max_seq == i64::MAX {
        compact_sequences(tx)?
    } else {
        max_seq
    };
    let seq = max_seq
        .max(0)
        .checked_add(1)
        .ok_or_else(|| PortError::Storage("the kept sequence counter is exhausted".to_owned()))?;
    tx.execute(
        "INSERT INTO kept (seq, kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
         counted_from_ms, wire_authored, bytes, raw, title) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            seq,
            state.kept_id,
            state.panel_id,
            id,
            state.why.as_str(),
            state.why.weight(),
            to_sql(state.kept_at_ms),
            to_sql(counted_from),
            i64::from(state.wire_authored),
            to_sql(bytes),
            i64::from(is_raw),
            title,
        ],
    )
    .map_err(storage)?;
    let undo_epoch = state.undo_target.map(|t| to_sql(t.epoch));
    let undo_definition_rev = state.undo_target.map(|t| to_sql(t.definition_rev));
    let undo_revision = state.undo_target.map(|t| to_sql(t.revision));
    match &state.content {
        KeptContent::Json {
            definition, state, ..
        } => {
            tx.execute(
                "INSERT INTO kept_content \
                 (seq, definition, state, undo_epoch, undo_definition_rev, undo_revision) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    seq,
                    definition,
                    state,
                    undo_epoch,
                    undo_definition_rev,
                    undo_revision,
                ],
            )
            .map_err(storage)?;
        }
        KeptContent::Blob {
            definition,
            snapshot,
            ..
        } => {
            let digest = raw_blob_digest(&[(0, snapshot.as_slice())]);
            tx.execute(
                "INSERT INTO kept_content \
                 (seq, definition, state, raw_has_snapshot, raw_delta_count, raw_digest, \
                  undo_epoch, undo_definition_rev, undo_revision) \
                 VALUES (?1, ?2, NULL, 1, 0, ?3, ?4, ?5, ?6)",
                params![
                    seq,
                    definition,
                    digest.as_slice(),
                    undo_epoch,
                    undo_definition_rev,
                    undo_revision,
                ],
            )
            .map_err(storage)?;
            tx.execute(
                "INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (?1, 0, ?2)",
                params![seq, snapshot],
            )
            .map_err(storage)?;
        }
        // Copied inside the database: no text byte of it is decoded, for
        // something of it may not be UTF-8. Deltas are numbered contiguously
        // from 1 after any snapshot at 0, and their inventory + SHA-256 digest
        // are recorded on `kept_content`.
        KeptContent::Held => {
            tx.execute(
                "UPDATE kept SET title = (SELECT title FROM surface WHERE surface_id = ?2) \
                 WHERE seq = ?1",
                params![seq, id],
            )
            .map_err(storage)?;
            tx.execute(
                "INSERT INTO kept_content (seq, definition) \
                 SELECT ?1, definition FROM surface WHERE surface_id = ?2",
                params![seq, id],
            )
            .map_err(storage)?;
            tx.execute(
                "INSERT INTO kept_blob (kept_seq, seq, bytes) \
                 SELECT ?1, 0, bytes FROM snapshot WHERE surface_id = ?2",
                params![seq, id],
            )
            .map_err(storage)?;
            tx.execute(
                "INSERT INTO kept_blob (kept_seq, seq, bytes) \
                 SELECT ?1, ROW_NUMBER() OVER (ORDER BY seq), bytes \
                 FROM delta WHERE surface_id = ?2",
                params![seq, id],
            )
            .map_err(storage)?;
            let mut copied = Vec::new();
            let mut all_valid = true;
            {
                let mut stmt = tx
                    .prepare("SELECT seq, bytes FROM kept_blob WHERE kept_seq = ?1 ORDER BY seq")
                    .map_err(storage)?;
                let mut rows = stmt.query([seq]).map_err(storage)?;
                while let Some(row) = rows.next().map_err(storage)? {
                    match (row.get_ref(0), row.get_ref(1)) {
                        (Ok(ValueRef::Integer(blob_seq)), Ok(ValueRef::Blob(bytes))) => {
                            copied.push((blob_seq, bytes.to_owned()));
                        }
                        _ => all_valid = false,
                    }
                }
            }
            if all_valid {
                let has_snapshot = i64::from(copied.first().is_some_and(|(s, _)| *s == 0));
                let delta_count = i64::try_from(copied.iter().filter(|(s, _)| *s > 0).count())
                    .map_err(storage)?;
                let slices: Vec<(i64, &[u8])> =
                    copied.iter().map(|(s, b)| (*s, b.as_slice())).collect();
                let digest = raw_blob_digest(&slices);
                tx.execute(
                    "UPDATE kept_content \
                     SET raw_has_snapshot = ?2, raw_delta_count = ?3, raw_digest = ?4 \
                     WHERE seq = ?1",
                    params![seq, has_snapshot, delta_count, digest.as_slice()],
                )
                .map_err(storage)?;
            }
        }
    }
    if origin_bytes > 0 {
        tx.execute(
            "UPDATE kept_content SET origin = ?2, saved_origin = ?3 WHERE seq = ?1",
            params![seq, origin, saved_origin],
        )
        .map_err(storage)?;
    }
    // Carry every owner's live unsent typed text for `surface_id` into
    // `kept_typed` in the same transaction, preserving strict owner isolation.
    tx.execute(
        "INSERT INTO kept_typed (kept_seq, owner_server, owner_person, typed, bytes) \
         SELECT ?1, owner_server, owner_person, typed, length(CAST(typed AS BLOB)) \
         FROM typed WHERE surface_id = ?2",
        params![seq, id],
    )
    .map_err(storage)?;
    let_go_of_old(tx, seen)?;
    just_kept
        .panels
        .insert(PanelKey::Text(state.panel_id.as_bytes().to_vec()));
    if state.why.weight() > 0 {
        just_kept.leaving.insert(state.kept_id.clone());
    }
    if matches!(state.why, KeptWhy::RestoredOver | KeptWhy::Saved) {
        just_kept.owed.push(state.kept_id.clone());
    }
    Ok(())
}

/// A raw SQLite value used as a grouping key for `panel_id` in [`trim`], so
/// even a damaged non-UTF-8 or non-text `panel_id` groups cleanly without
/// stopping unrelated saves.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PanelKey {
    Null,
    Int(i64),
    Float(u64),
    Text(Vec<u8>),
    Blob(Vec<u8>),
}

impl PanelKey {
    fn of(value: ValueRef<'_>) -> Self {
        match value {
            ValueRef::Null => Self::Null,
            ValueRef::Integer(n) => Self::Int(n),
            ValueRef::Real(f) => Self::Float(f.to_bits()),
            ValueRef::Text(bytes) => Self::Text(bytes.to_vec()),
            ValueRef::Blob(bytes) => Self::Blob(bytes.to_vec()),
        }
    }
}

struct TrimRow {
    seq: i64,
    panel: PanelKey,
    /// Left in this very commit ([`JustKept::leaving`]).
    leaving: bool,
    /// The person put it here (`KeptWhy::Saved`): it stands on their shelf.
    saved: bool,
    has_typed: bool,
    /// `KeptWhy::weight`; `-1` for what cannot be read.
    rank: i8,
    bytes: u64,
}

/// What a state, and a panel by the highest of its states, is held by.
type Priority = (bool, bool, bool, i8, i64);

impl TrimRow {
    /// The one order of all three bounds, the first of these the last to go:
    /// 1. what is left right now, so that nothing goes without its last state;
    /// 2. what the person saved, for they were told that it is kept;
    /// 3. of the rest typed text before none, then the higher weight, then the newer;
    /// 4. what cannot be read.
    fn priority(&self) -> Priority {
        let readable = self.rank >= 0;
        (
            self.leaving,
            self.saved && readable,
            self.has_typed,
            self.rank,
            self.seq,
        )
    }
}

/// Let go what passes a bound now that a commit kept states. What the person saved
/// and what keeper keeps by itself are two shelves, each with `a2uiKeptMaxStates` of
/// a panel and `a2uiKeptMaxPanels` of its own, so neither pushes the other out there;
/// `a2uiKeptMaxBytes` is common to both. The order is [`TrimRow::priority`] throughout.
///
/// Whenever a kept state holding typed text is dropped under a bound,
/// `kept_typed_dropped` records it per owner. Computed in Rust over validated
/// sizes and saturating `u128` sums so one damaged `bytes` or `weight` column
/// never overflows SQLite or stops an unrelated save.
///
/// # Errors
/// [`PortError::Storage`]: what the commit is not to be done without did not stay,
/// where one commit alone passes a bound.
pub(super) fn trim(tx: &Transaction<'_>, just_kept: &JustKept) -> Result<(), PortError> {
    if just_kept.panels.is_empty() {
        return Ok(());
    }
    let mut blob_bytes: BTreeMap<i64, u64> = BTreeMap::new();
    {
        let mut stmt = tx
            .prepare("SELECT kept_seq, length(CAST(bytes AS BLOB)) AS len FROM kept_blob")
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            if let Ok(kept_seq) = row.get::<_, i64>("kept_seq") {
                let len = row
                    .get::<_, Option<i64>>("len")
                    .ok()
                    .flatten()
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0);
                let total = blob_bytes.entry(kept_seq).or_insert(0);
                *total = total.saturating_add(len);
            }
        }
    }

    let mut typed_bytes: BTreeMap<i64, u64> = BTreeMap::new();
    let mut has_typed_seqs: BTreeSet<i64> = BTreeSet::new();
    let mut corrupt_typed_seqs: BTreeSet<i64> = BTreeSet::new();
    {
        let mut stmt = tx
            .prepare(
                "SELECT kept_seq, length(CAST(typed AS BLOB)) AS len, typed, owner_server, \
                 owner_person \
                 FROM kept_typed",
            )
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            if let Ok(kept_seq) = row.get::<_, i64>("kept_seq") {
                let len = row
                    .get::<_, Option<i64>>("len")
                    .ok()
                    .flatten()
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0);
                let total = typed_bytes.entry(kept_seq).or_insert(0);
                *total = total.saturating_add(len);
                let owner_ok = owner_readable(row);
                let intact = owner_ok
                    && matches!(
                        text_column(row, "typed"),
                        TextColumn::Text(ref text) if crate::store::parse_kept_typed(text).is_some()
                    );
                if intact {
                    has_typed_seqs.insert(kept_seq);
                } else {
                    corrupt_typed_seqs.insert(kept_seq);
                }
            }
        }
    }

    let mut rows = Vec::new();
    {
        let mut blob_stmt = tx
            .prepare("SELECT seq, bytes FROM kept_blob WHERE kept_seq = ?1 ORDER BY seq")
            .map_err(storage)?;
        let mut stmt = tx
            .prepare(
                "SELECT k.seq AS seq, k.panel_id AS panel_id, k.weight AS weight, \
                 k.bytes AS bytes, \
                 COALESCE(length(CAST(k.title AS BLOB)), 0) AS title_len, \
                 c.seq IS NOT NULL AS has_content, \
                 COALESCE(length(CAST(c.definition AS BLOB)), 0) AS definition_len, \
                 COALESCE(length(CAST(c.state AS BLOB)), 0) AS state_len, \
                 c.definition AS definition, \
                 c.state AS state, \
                 k.raw AS raw, \
                 c.raw_has_snapshot AS raw_has_snapshot, \
                 c.raw_delta_count AS raw_delta_count, \
                 c.raw_digest AS raw_digest, \
                 COALESCE(length(CAST(c.origin AS BLOB)), 0) AS origin_len, \
                 COALESCE(length(CAST(c.saved_origin AS BLOB)), 0) AS saved_origin_len, \
                 k.why AS why, \
                 k.kept_id AS kept_id \
                 FROM kept k LEFT JOIN kept_content c ON c.seq = k.seq",
            )
            .map_err(storage)?;
        let mut query = stmt.query([]).map_err(storage)?;
        while let Some(row) = query.next().map_err(storage)? {
            let seq: i64 = row.get("seq").map_err(storage)?;
            let panel = PanelKey::of(row.get_ref("panel_id").map_err(storage)?);
            let bytes_valid = matches!(row.get_ref("bytes"), Ok(ValueRef::Integer(n)) if n >= 0);
            let length = |column: &str| -> u64 {
                opt_int(row, column)
                    .and_then(|n| u64::try_from(n).ok())
                    .unwrap_or(0)
            };
            let has_content = row.get::<_, bool>("has_content").unwrap_or(false);
            let raw = match row.get_ref("raw") {
                Ok(ValueRef::Integer(n)) => Some(n),
                _ => None,
            };
            let blobs_len = blob_bytes.get(&seq).copied().unwrap_or(0);
            let definition_ok = has_content
                && matches!(
                    text_column(row, "definition"),
                    TextColumn::Text(ref text) if definition_intact(text)
                );
            let state_ok = if bytes_valid && definition_ok {
                match raw {
                    Some(0) => matches!(
                        text_column(row, "state"),
                        TextColumn::Text(ref text) if json_state_intact(text)
                    ),
                    Some(1) if matches!(text_column(row, "state"), TextColumn::Null) => {
                        let integrity = RawIntegrity {
                            has_snapshot: opt_int(row, "raw_has_snapshot"),
                            delta_count: opt_int(row, "raw_delta_count"),
                            digest: opt_blob(row, "raw_digest"),
                        };
                        let mut raw_blobs = Vec::new();
                        let mut blob_lost = false;
                        {
                            let mut blob_rows = blob_stmt.query([seq]).map_err(storage)?;
                            while let Some(blob_row) = blob_rows.next().map_err(storage)? {
                                match (blob_row.get_ref(0), blob_row.get_ref(1)) {
                                    (
                                        Ok(ValueRef::Integer(blob_seq)),
                                        Ok(ValueRef::Blob(bytes)),
                                    ) => {
                                        raw_blobs.push((blob_seq, bytes.to_owned()));
                                    }
                                    _ => blob_lost = true,
                                }
                            }
                        }
                        !blob_lost && raw_blobs_intact(&integrity, &raw_blobs)
                    }
                    _ => false,
                }
            } else {
                false
            };
            let typed_ok = !corrupt_typed_seqs.contains(&seq);
            let content_intact = bytes_valid && definition_ok && state_ok && typed_ok;
            // Corrupt or missing-content rows get the lowest priority (`-1`)
            // and only their actual remaining payload bytes (never claimed
            // `kept.bytes`), so they are evicted first and never displace valid
            // history.
            let rank = if content_intact {
                match row.get_ref("weight") {
                    Ok(ValueRef::Integer(weight)) if (0..=3).contains(&weight) => {
                        i8::try_from(weight).unwrap_or(-1)
                    }
                    _ => -1,
                }
            } else {
                -1
            };
            let actual = length("title_len")
                .saturating_add(length("definition_len"))
                .saturating_add(length("state_len"))
                .saturating_add(length("origin_len"))
                .saturating_add(length("saved_origin_len"))
                .saturating_add(blobs_len)
                .saturating_add(typed_bytes.get(&seq).copied().unwrap_or(0));
            rows.push(TrimRow {
                seq,
                panel,
                leaving: readable(row, "kept_id").is_some_and(|id| just_kept.leaving.contains(&id)),
                saved: readable(row, "why").as_deref() == Some(KeptWhy::Saved.as_str()),
                has_typed: content_intact && has_typed_seqs.contains(&seq),
                rank,
                bytes: actual,
            });
        }
    }

    let mut dropped = BTreeSet::new();

    let max_states = usize::try_from(LIMITS.kept_max_states).unwrap_or(usize::MAX);
    let max_panels = usize::try_from(LIMITS.kept_max_panels).unwrap_or(usize::MAX);
    for shelf in [true, false] {
        let on_shelf = || rows.iter().filter(move |row| row.saved == shelf);

        // 1. At most `a2uiKeptMaxStates` of each panel that got one.
        for panel in &just_kept.panels {
            let mut of_panel: Vec<&TrimRow> =
                on_shelf().filter(|row| row.panel == *panel).collect();
            of_panel.sort_by_key(|row| std::cmp::Reverse(row.priority()));
            dropped.extend(of_panel.into_iter().skip(max_states).map(|row| row.seq));
        }

        // 2. At most `a2uiKeptMaxPanels` panels; each stands at its highest state.
        let mut panel_top: BTreeMap<&PanelKey, Priority> = BTreeMap::new();
        for row in on_shelf().filter(|row| !dropped.contains(&row.seq)) {
            let key = row.priority();
            panel_top
                .entry(&row.panel)
                .and_modify(|top| *top = (*top).max(key))
                .or_insert(key);
        }
        let mut ranked: Vec<(Priority, &PanelKey)> = panel_top
            .into_iter()
            .map(|(panel, top)| (top, panel))
            .collect();
        ranked.sort_by(|a, b| b.cmp(a));
        let gone: BTreeSet<&PanelKey> = ranked
            .into_iter()
            .skip(max_panels)
            .map(|(_, panel)| panel)
            .collect();
        let of_gone = on_shelf().filter(|row| gone.contains(&row.panel));
        dropped.extend(of_gone.map(|row| row.seq));
    }

    // 3. At most `a2uiKeptMaxBytes` together, summed safely in `u128`.
    let mut surviving: Vec<&TrimRow> = rows
        .iter()
        .filter(|row| !dropped.contains(&row.seq))
        .collect();
    surviving.sort_by_key(|row| std::cmp::Reverse(row.priority()));
    let max_bytes = u128::from(LIMITS.kept_max_bytes);
    let mut upto: u128 = 0;
    for row in surviving {
        upto = upto.saturating_add(u128::from(row.bytes));
        if upto > max_bytes {
            dropped.insert(row.seq);
        }
    }

    if !dropped.is_empty() {
        let dropped_seqs: Vec<i64> = dropped.into_iter().collect();
        record_typed_drops(tx, &dropped_seqs)?;
        let mut stmt = tx
            .prepare("DELETE FROM kept WHERE seq = ?1")
            .map_err(storage)?;
        let mut removed = 0usize;
        for seq in dropped_seqs {
            removed += stmt.execute([seq]).map_err(storage)?;
        }
        if removed > 0 {
            owe_a_wipe(tx, BY_A_BOUND)?;
        }
    }
    for kept_id in &just_kept.owed {
        let there: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM kept WHERE kept_id = ?1)",
                [kept_id],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !there {
            return Err(PortError::Storage(
                "a panel's last state did not stay among the kept ones".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Record per-owner `kept_typed_dropped` increments for every `kept.seq` in
/// `seqs` that holds a `kept_typed` row. Shared by capacity trimming ([`trim`])
/// and 30-day expiration ([`let_go_of_old`]) so no typed text vanishes
/// silently. Saturates at `i64::MAX` and clamps corrupt negative values to `0`
/// in Rust so integer overflow or corruption never blocks expiration (M1).
fn record_typed_drops(tx: &Transaction<'_>, seqs: &[i64]) -> Result<(), PortError> {
    if seqs.is_empty() {
        return Ok(());
    }
    let mut deltas: BTreeMap<(String, String), u64> = BTreeMap::new();
    {
        let mut find_owners = tx
            .prepare("SELECT owner_server, owner_person FROM kept_typed WHERE kept_seq = ?1")
            .map_err(storage)?;
        for &seq in seqs {
            let owners: Vec<(String, String)> = find_owners
                .query_map([seq], |row| {
                    Ok((readable(row, "owner_server"), readable(row, "owner_person")))
                })
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?
                .into_iter()
                .filter_map(|(server, person)| Some((server?, person?)))
                .collect();
            for key in owners {
                let entry = deltas.entry(key).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
    }
    if deltas.is_empty() {
        return Ok(());
    }
    let mut read_count = tx
        .prepare(
            "SELECT count FROM kept_typed_dropped \
             WHERE owner_server IS ?1 AND owner_person IS ?2",
        )
        .map_err(storage)?;
    let mut write_count = tx
        .prepare(
            "INSERT INTO kept_typed_dropped (owner_server, owner_person, count) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT (owner_server, owner_person) DO UPDATE SET count = excluded.count",
        )
        .map_err(storage)?;
    for ((owner_server, owner_person), delta) in deltas {
        let cur: i64 = read_count
            .query_row(params![owner_server, owner_person], |row| {
                match row.get_ref(0)? {
                    ValueRef::Integer(n) => Ok(n.max(0)),
                    _ => Ok(0),
                }
            })
            .optional()
            .map_err(storage)?
            .unwrap_or(0);
        let add = i64::try_from(delta).unwrap_or(i64::MAX);
        let next = cur.saturating_add(add);
        write_count
            .execute(params![owner_server, owner_person, next])
            .map_err(storage)?;
    }
    Ok(())
}

/// Remove what is `a2uiKeptTtlMs` old, by a clock that is believed. Every row is
/// asked, one that cannot be read and one of a later keeper too. Any expired row
/// holding unsent typed text increments `kept_typed_dropped` for its owner(s).
fn let_go_of_old(tx: &Transaction<'_>, seen: Seen) -> Result<(), PortError> {
    let Some(cutoff) = seen.time.checked_sub(LIMITS.kept_ttl_ms) else {
        return Ok(());
    };
    let expired_seqs: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT seq FROM kept WHERE counted_from_ms <= ?1")
            .map_err(storage)?;
        let rows = stmt
            .query_map([to_sql(cutoff)], |r| r.get::<_, i64>(0))
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        rows
    };
    if expired_seqs.is_empty() {
        return Ok(());
    }
    record_typed_drops(tx, &expired_seqs)?;
    remove_by(
        tx,
        BY_A_BOUND,
        "DELETE FROM kept WHERE counted_from_ms <= ?1",
        [to_sql(cutoff)],
    )
}

/// [`let_go_of_old`] at `now_ms`. Where nothing is kept there is nothing to look at
/// the clock for, and nothing is written.
pub(super) fn expire(tx: &Transaction<'_>, now_ms: u64) -> Result<(), PortError> {
    let any: bool = tx
        .query_row("SELECT EXISTS (SELECT 1 FROM kept)", [], |r| r.get(0))
        .map_err(storage)?;
    if !any {
        return Ok(());
    }
    let seen = look(tx, now_ms)?;
    let_go_of_old(tx, seen)
}

/// Whether any account other than `owner` (including malformed `NULL` owner
/// columns on a non-STRICT table) holds a `kept_typed` row on `seq`.
fn has_other_owner_typed(
    tx: &Transaction<'_>,
    seq: i64,
    owner: &TypedOwner,
) -> Result<bool, PortError> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM kept_typed \
         WHERE kept_seq = ?1 AND (owner_server IS NOT ?2 OR owner_person IS NOT ?3))",
        params![seq, owner.server, owner.person],
        |r| r.get(0),
    )
    .map_err(storage)
}

/// Delete only `owner`'s own `kept_typed` row from `seq` (when the parent
/// `kept` row must stay because another account holds `kept_typed` on it),
/// updating `kept.bytes` safely without integer underflow. Returns `true` if a
/// row was deleted.
fn delete_own_kept_typed(
    tx: &Transaction<'_>,
    seq: i64,
    owner: &TypedOwner,
) -> Result<bool, PortError> {
    let own_bytes: Option<i64> = tx
        .query_row(
            "SELECT COALESCE(length(CAST(typed AS BLOB)), 0) FROM kept_typed \
             WHERE kept_seq = ?1 AND owner_server IS ?2 AND owner_person IS ?3",
            params![seq, owner.server, owner.person],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(own_bytes) = own_bytes else {
        return Ok(false);
    };
    let deleted = tx
        .execute(
            "DELETE FROM kept_typed \
             WHERE kept_seq = ?1 AND owner_server IS ?2 AND owner_person IS ?3",
            params![seq, owner.server, owner.person],
        )
        .map_err(storage)?;
    if deleted == 0 {
        return Ok(false);
    }
    let current_bytes: Option<i64> = tx
        .query_row("SELECT bytes FROM kept WHERE seq = ?1", [seq], |r| r.get(0))
        .optional()
        .map_err(storage)?;
    if let Some(cur) = current_bytes {
        if cur >= 0 && own_bytes > 0 {
            let next = cur.saturating_sub(own_bytes).max(0);
            tx.execute(
                "UPDATE kept SET bytes = ?2 WHERE seq = ?1",
                params![seq, next],
            )
            .map_err(storage)?;
        }
    }
    Ok(true)
}

/// Take out one that is drawn again; requires matching an existing row so two
/// concurrent restores for the same owner cannot both consume it. When another
/// account holds `kept_typed` on the row, preserves the `kept` row and that
/// account's typing intact while clearing only `owner`'s own `kept_typed` (H2).
pub(super) fn take(
    tx: &Transaction<'_>,
    kept_id: &str,
    owner: &TypedOwner,
) -> Result<(), PortError> {
    let seq: Option<i64> = tx
        .query_row("SELECT seq FROM kept WHERE kept_id = ?1", [kept_id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(storage)?;
    let Some(seq) = seq else {
        return Err(PortError::UnknownKept);
    };
    if has_other_owner_typed(tx, seq, owner)? {
        if delete_own_kept_typed(tx, seq, owner)? {
            owe_a_wipe(tx, BY_A_BOUND)?;
        }
        return Ok(());
    }
    let changed = tx
        .execute("DELETE FROM kept WHERE seq = ?1", [seq])
        .map_err(storage)?;
    if changed != 1 {
        return Err(PortError::UnknownKept);
    }
    owe_a_wipe(tx, BY_A_BOUND)
}

/// Remove one by `kept_id` on behalf of `owner`, regardless of metadata
/// readability; refuses with [`PortError::OtherOwnerTyped`] (deleting nothing)
/// when another account holds `kept_typed` on it (H2), or
/// [`PortError::UnknownKept`] if zero rows matched.
pub(super) fn remove(
    tx: &Transaction<'_>,
    kept_id: &str,
    owner: &TypedOwner,
) -> Result<u64, PortError> {
    let seq: Option<i64> = tx
        .query_row("SELECT seq FROM kept WHERE kept_id = ?1", [kept_id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(storage)?;
    let Some(seq) = seq else {
        return Err(PortError::UnknownKept);
    };
    if has_other_owner_typed(tx, seq, owner)? {
        return Err(PortError::OtherOwnerTyped);
    }
    let changed = tx
        .execute("DELETE FROM kept WHERE seq = ?1", [seq])
        .map_err(storage)?;
    if changed == 0 {
        return Err(PortError::UnknownKept);
    }
    owe_a_wipe(tx, BY_THE_PERSON)?;
    Ok(u64::try_from(changed).unwrap_or(u64::MAX))
}

/// Remove every kept state of `panel_id` on behalf of `owner`, preserving any
/// row that holds another account's `kept_typed` (deleting only `owner`'s own
/// `kept_typed` from shared rows) (H2). Returns the number of `kept` rows
/// deleted, [`PortError::UnknownKept`] if zero rows matched, or
/// [`PortError::OtherOwnerTyped`] if every row belonged exclusively to another
/// account's typing.
pub(super) fn remove_of(
    tx: &Transaction<'_>,
    panel_id: &str,
    owner: &TypedOwner,
) -> Result<u64, PortError> {
    let seqs: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT seq FROM kept WHERE panel_id = ?1")
            .map_err(storage)?;
        let rows = stmt
            .query_map([panel_id], |r| r.get::<_, i64>(0))
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        rows
    };
    if seqs.is_empty() {
        return Err(PortError::UnknownKept);
    }
    let mut deleted_kept = 0_u64;
    let mut deleted_own_typed = 0_u64;
    for seq in seqs {
        if has_other_owner_typed(tx, seq, owner)? {
            if delete_own_kept_typed(tx, seq, owner)? {
                deleted_own_typed += 1;
            }
        } else {
            let changed = tx
                .execute("DELETE FROM kept WHERE seq = ?1", [seq])
                .map_err(storage)?;
            deleted_kept = deleted_kept.saturating_add(u64::try_from(changed).unwrap_or(u64::MAX));
        }
    }
    if deleted_kept == 0 && deleted_own_typed == 0 {
        return Err(PortError::OtherOwnerTyped);
    }
    owe_a_wipe(tx, BY_THE_PERSON)?;
    Ok(deleted_kept)
}

/// Refuse `Change::RemoveLeft` with [`PortError::OtherOwnerTyped`] when any
/// live `typed` row on `surface_id` belongs to another account (including
/// malformed `NULL`-owner rows, using null-safe `IS NOT`).
pub(super) fn ensure_left_removable(
    tx: &Transaction<'_>,
    surface_id: &str,
    owner: &TypedOwner,
) -> Result<(), PortError> {
    let has_other_owner: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM typed WHERE surface_id = ?1 \
             AND (owner_server IS NOT ?2 OR owner_person IS NOT ?3))",
            params![surface_id, owner.server, owner.person],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if has_other_owner {
        return Err(PortError::OtherOwnerTyped);
    }
    Ok(())
}

/// A surface that was left where it lay went at the person's word.
pub(super) fn left_is_removed(tx: &Transaction<'_>) -> Result<(), PortError> {
    owe_a_wipe(tx, BY_THE_PERSON)
}

#[cfg(test)]
mod tests {
    use keeper_a2ui_api::{A2uiPanelOrigin, A2uiToldBy, Change, SavedWord, StateBackend};

    use super::*;
    use crate::sqlite::LocalSqliteBackend;

    const DAY: u64 = 24 * 60 * 60 * 1000;
    const NOW: u64 = 1_766_016_000_000;

    const TEST_DEFINITION: &str = r#"{"catalog_id":"keeper:a2ui/v1","components":[]}"#;

    /// The state `n` of `panel`, `bytes` long (exact for `bytes >= 55`), kept at `at`.
    fn state(panel: &str, n: u64, bytes: usize, at: u64) -> KeptState {
        let state_json = if bytes >= TEST_DEFINITION.len() + 8 {
            format!(
                r#"{{"v":"{}"}}"#,
                "y".repeat(bytes - TEST_DEFINITION.len() - 8)
            )
        } else {
            "{}".to_owned()
        };
        KeptState {
            kept_id: format!("{panel}-{n}"),
            panel_id: panel.to_owned(),
            surface_id: "orders".to_owned(),
            why: KeptWhy::Evicted,
            kept_at_ms: at,
            wire_authored: true,
            origins: PanelOrigins::default(),
            content: KeptContent::Json {
                title: None,
                definition: TEST_DEFINITION.to_owned(),
                state: state_json,
            },
            undo_target: None,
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
        let kept = backend
            .kept(NOW, &TypedOwner::local_unpaired())
            .expect("kept");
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
                owner: TypedOwner::local_unpaired(),
            },
            Change::KeepState(state("p5", 0, 4 * quarter + 1, NOW)),
        ];
        assert!(backend.commit(&too_large).is_err());
        assert_eq!(ids(&backend), ["p2-0", "p3-0", "p4-0"]);
        put(&backend, state("p6", 0, 4 * quarter, NOW));
        assert_eq!(ids(&backend), ["p6-0"]);
    }

    /// Every part of a state counts under the bound, who drew it among them, and
    /// no more than once: at the bound to the byte all stay, one byte on the oldest
    /// goes. A query that lost a column, or read another in its place, says
    /// otherwise.
    #[test]
    fn who_drew_a_panel_counts_to_the_byte() {
        let told = |name: &str| A2uiPanelOrigin {
            told_by: A2uiToldBy::Agent,
            agent: Some(name.to_owned()),
            t3_environment: None,
            t3_thread: None,
        };
        let origins = PanelOrigins {
            own: Some(told("Sedge")),
            saved: Some(SavedWord(Some(told("Rushes")))),
        };
        let (own, saved) = stored_origins(&origins).expect("JSON");
        let extra = own.expect("told").len() + saved.expect("said").len();
        let half = usize::try_from(LIMITS.kept_max_bytes / 2).expect("n");
        for over in [0, 1] {
            let (_dir, backend) = open();
            for n in 0..2 {
                let bytes = half - extra + if n == 1 { over } else { 0 };
                let mut state = state(&format!("p{n}"), 0, bytes, NOW);
                state.origins = origins.clone();
                put(&backend, state);
            }
            let rows = backend
                .kept(NOW, &TypedOwner::local_unpaired())
                .expect("kept");
            let bytes: u64 = rows.iter().map(|row| row.bytes).sum();
            let left: Vec<&str> = rows.iter().map(|row| row.kept_id.as_str()).collect();
            if over == 0 {
                assert_eq!(left, ["p0-0", "p1-0"], "exactly the bound");
                assert_eq!(bytes, LIMITS.kept_max_bytes);
            } else {
                assert_eq!(left, ["p1-0"], "one byte more");
            }
            let whole = backend.kept_whole("p1-0", NOW, &TypedOwner::local_unpaired());
            assert_eq!(whole.expect("read").expect("there").origins, origins);
        }
    }

    /// Look at the clock as an opening does: what is left, and what is still
    /// answered.
    fn expire(backend: &LocalSqliteBackend, now_ms: u64) -> (Vec<String>, Vec<String>) {
        backend
            .commit(&[Change::ExpireKept { now_ms }])
            .expect("expired");
        let left = backend
            .kept(now_ms, &TypedOwner::local_unpaired())
            .expect("kept");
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
            let seen = &backend
                .kept(wrong, &TypedOwner::local_unpaired())
                .expect("kept")[1];
            assert_eq!((seen.age_ms, seen.kept_at_ms), (0, wrong), "{wrong}");
            // The clock is right again.
            assert_eq!(expire(&backend, NOW + 2), both(&["a-0", "b-0"]));
            for row in backend
                .kept(NOW + 2, &TypedOwner::local_unpaired())
                .expect("kept")
            {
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

    /// Jumps in a row confirm nothing but the time up to the one before: a week that
    /// a device was off and then a clock a year ahead is a week, and a clock that
    /// was behind and then ahead is no time at all.
    #[test]
    fn jumps_in_a_row_are_not_believed() {
        const YEAR: u64 = 365 * DAY;
        for looks in [
            vec![NOW + 7 * DAY, NOW + YEAR],
            vec![NOW - 60_000, NOW + YEAR],
            vec![0, NOW + YEAR],
            vec![0, 3 * DAY, 9 * DAY, NOW + YEAR],
            vec![NOW + YEAR, 0, NOW + 2 * YEAR],
        ] {
            let (_dir, backend) = open();
            put(&backend, state("a", 0, 1, NOW));
            for at in &looks {
                assert_eq!(expire(&backend, *at).0, ["a-0"], "{looks:?} at {at}");
            }
            // Right again, for the rest of the thirty days.
            for day in 8..30 {
                assert_eq!(expire(&backend, NOW + day * DAY).0, ["a-0"], "{looks:?}");
            }
            for day in 30..34 {
                expire(&backend, NOW + day * DAY);
            }
            assert_eq!(ids(&backend), [""; 0], "{looks:?}");
        }
    }

    /// A clock that walks: the device is used, or off for minutes or weeks, and now
    /// and then the clock is wrong: by a minute, behind by a year or by all it had,
    /// or ahead for a look. No state goes before thirty days have really passed
    /// since it was kept (a clock that is ahead by less than a day may take that day
    /// off), and once the clock is right they all go. Two things no store can see,
    /// and they are not asked: a first look that is wrong, and a clock that is
    /// behind by just the time the device was off.
    #[test]
    fn no_walk_of_the_clock_takes_a_state_early() {
        for seed in 1..=25_u64 {
            let (_dir, backend) = open();
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut next = |n: u64| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 11) % n
            };
            let mut real = NOW;
            let mut born: Vec<(String, u64)> = Vec::new();
            let mut ahead = false;
            for step in 0..70 {
                real += match next(10) {
                    0..=3 => next(DAY / 24),
                    4..=7 => next(DAY),
                    8 => next(10 * DAY),
                    _ => next(45 * DAY),
                };
                let year = 365 * DAY;
                let clock = match next(10) {
                    _ if step == 0 => real,
                    0 => next(real - year),
                    1 => real - year - next(300 * DAY),
                    2 => real - next(60_000),
                    3 if !ahead => real + next(9_000 * DAY),
                    _ => real,
                };
                ahead = clock > real;
                if born.len() < 18 && next(3) == 0 {
                    let one = state(&format!("p{step}"), 0, 1, clock);
                    born.push((one.kept_id.clone(), real));
                    put(&backend, one);
                } else {
                    expire(&backend, clock);
                }
                let left = ids(&backend);
                for (id, since) in &born {
                    let early = !left.contains(id) && real - since < 29 * DAY;
                    let days = (real - since) / DAY;
                    assert!(
                        !early,
                        "seed {seed}, step {step}: {id} went after {days} days"
                    );
                }
            }
            for _ in 0..36 {
                real += DAY;
                expire(&backend, real);
            }
            assert_eq!(ids(&backend), [""; 0], "seed {seed}: all go in the end");
        }
    }

    /// A process that runs on without a restart, and nobody who opens the list: a
    /// state goes with the first one that is kept after its thirty days.
    #[test]
    fn a_keep_lets_go_of_what_is_too_old() {
        let (_dir, backend) = open();
        put(&backend, state("old", 0, 1, NOW));
        for day in 1..=30 {
            assert!(ids(&backend).contains(&"old-0".to_owned()), "day {day}");
            put(&backend, state("busy", day, 1, NOW + day * DAY));
        }
        assert!(!ids(&backend).contains(&"old-0".to_owned()));
    }

    /// What a person's act left stands above everything else, a loss above what an
    /// agent deleted, and that above what was only changed: each of a lower kind
    /// gives way first, under each bound and however new it is.
    #[test]
    fn a_persons_act_stands_above_every_other() {
        use KeptWhy::{
            ChangedElsewhere, Deleted, Dismissed, Evicted, Refused, RemovedElsewhere, Replaced,
            ReplacedByPerson, ReplacedElsewhere, RestoredOver, Saved,
        };
        let ranks: [&[KeptWhy]; 4] = [
            &[Replaced, ChangedElsewhere],
            &[Deleted],
            &[Evicted, Refused, ReplacedElsewhere, RemovedElsewhere],
            &[ReplacedByPerson, RestoredOver, Dismissed, Saved],
        ];
        let kind = |why, mut state: KeptState| {
            state.why = why;
            state
        };
        for (rank, whys) in ranks.iter().enumerate().skip(1) {
            for high in *whys {
                for low in ranks[..rank].iter().copied().flatten() {
                    let (_dir, backend) = open();
                    let mut all = vec![kind(*high, state("a", 0, 1, NOW))];
                    for n in 1..=LIMITS.kept_max_states {
                        all.push(kind(*low, state("a", n, 1, NOW)));
                    }
                    for n in 0..LIMITS.kept_max_panels {
                        all.push(kind(*low, state(&format!("p{n}"), 0, 1, NOW)));
                    }
                    let all: Vec<Change> = all.into_iter().map(Change::KeepState).collect();
                    backend.commit(&all).expect("kept");
                    assert_eq!(ids(&backend)[0], "a-0", "{high:?} over {low:?}");
                }
            }
        }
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

    /// 32 MB full of what the person saved leave room for what is left right now, and
    /// one of theirs goes for it; a panel that was only changed takes none.
    #[test]
    fn a_full_shelf_of_saved_states_leaves_room_for_what_goes() {
        let quarter = usize::try_from(LIMITS.kept_max_bytes / 4).expect("n");
        let kind = |why, mut state: KeptState| {
            state.why = why;
            state
        };
        for why in [KeptWhy::Dismissed, KeptWhy::Deleted, KeptWhy::Evicted] {
            let (_dir, backend) = open();
            for n in 0..4 {
                let saved = state(&format!("s{n}"), 0, quarter, NOW);
                put(&backend, kind(KeptWhy::Saved, saved));
            }
            put(&backend, kind(KeptWhy::Replaced, state("p", 0, 60, NOW)));
            assert_eq!(ids(&backend), ["s0-0", "s1-0", "s2-0", "s3-0"]);
            put(&backend, kind(why, state("p", 1, 60, NOW)));
            assert_eq!(ids(&backend), ["s1-0", "s2-0", "s3-0", "p-1"], "{why:?}");
        }
    }

    /// Every state that one commit leaves stays, the weakest kind too, and what stood
    /// there before goes for them: twenty panels of a person's acts, then two evicted
    /// at once and one deleted.
    #[test]
    fn all_that_one_commit_leaves_stays() {
        let (_dir, backend) = open();
        let kind = |why, mut state: KeptState| {
            state.why = why;
            state
        };
        for n in 0..LIMITS.kept_max_panels {
            let dismissed = state(&format!("d{n}"), 0, 1, NOW);
            put(&backend, kind(KeptWhy::Dismissed, dismissed));
        }
        let changes = [
            (KeptWhy::Deleted, "a"),
            (KeptWhy::Evicted, "b"),
            (KeptWhy::Evicted, "c"),
        ];
        let changes = changes.map(|(why, id)| Change::KeepState(kind(why, state(id, 0, 1, NOW))));
        backend.commit(&changes).expect("kept");
        let left = ids(&backend);
        assert_eq!(left.len(), 20);
        assert_eq!(left[17..], ["a-0", "b-0", "c-0"]);
        assert!(!left.contains(&"d2-0".to_owned()) && left.contains(&"d3-0".to_owned()));
        // The next one takes the deleted one, which is left no more.
        put(&backend, kind(KeptWhy::Evicted, state("e", 0, 1, NOW)));
        assert!(!ids(&backend).contains(&"a-0".to_owned()));
        assert!(ids(&backend).contains(&"d3-0".to_owned()));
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
        assert_eq!(
            backend
                .kept_whole("a-0", NOW, &TypedOwner::local_unpaired())
                .expect("read"),
            None
        );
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
            assert_eq!(
                again
                    .kept_whole("a-0", NOW, &TypedOwner::local_unpaired())
                    .expect("read"),
                None,
                "{edit}"
            );
            assert!(again
                .kept_whole("b-0", NOW, &TypedOwner::local_unpaired())
                .expect("read")
                .is_some());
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
        assert!(backend
            .kept_whole("a-0", NOW, &TypedOwner::local_unpaired())
            .is_err());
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
                        .commit(&[Change::RemoveKept {
                            kept_id,
                            owner: TypedOwner::local_unpaired(),
                        }])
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
                    // What a bound let go waits for the next day.
                    let later = u64::try_from(n).expect("n") * DAY;
                    backend.wipe(NOW + later).expect("rewritten");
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
        let owed = |backend: &LocalSqliteBackend| {
            let conn = backend.conn().expect("conn");
            number(&conn, WIPE_OWED).expect("meta").is_some()
        };
        assert!(
            owed(&backend),
            "the step itself, for what was removed before it"
        );
        backend.wipe(NOW).expect("rewritten");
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
        backend.wipe(NOW + DAY).expect("rewritten");
        assert_eq!(
            backend.commit(&[Change::RemoveKept {
                kept_id: "nobody".to_owned(),
                owner: TypedOwner::local_unpaired(),
            }]),
            Err(PortError::UnknownKept),
            "nothing to remove"
        );
        assert!(!owed(&backend));
        let panel_id = "a".to_owned();
        backend
            .commit(&[Change::RemoveKeptOf {
                panel_id,
                owner: TypedOwner::local_unpaired(),
            }])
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

    /// MEDIUM 6: confirmed-expired rows are pruned before applying capacity
    /// limits, so 20 dismissed panels reaching day 30 do not displace a newly
    /// deleted panel.
    #[test]
    fn expired_states_are_pruned_before_capacity_trimming() {
        let (_dir, backend) = open();
        for n in 0..LIMITS.kept_max_panels {
            let mut dismissed = state(&format!("d{n}"), 0, 1, NOW);
            dismissed.why = KeptWhy::Dismissed;
            put(&backend, dismissed);
        }
        assert_eq!(ids(&backend).len(), 20);
        // Walk day by day so the clock is believed up to day 30.
        for day in 1..30 {
            expire(&backend, NOW + day * DAY);
            assert_eq!(ids(&backend).len(), 20, "day {day}");
        }
        // Day 30: all 20 dismissed panels are expired; a newly deleted (weight 1)
        // panel must survive instead of being evicted by the expired weight-3 rows.
        let mut deleted = state("fresh", 0, 1, NOW + 30 * DAY);
        deleted.why = KeptWhy::Deleted;
        put(&backend, deleted);
        assert_eq!(ids(&backend), ["fresh-0"]);
    }

    /// MEDIUM 7: a corrupt `bytes` column (`i64::MAX`, negative, non-integer, or
    /// inconsistent with actual content) never causes SQLite `SUM(bytes)` integer
    /// overflow or blocks unrelated saves/deletes.
    #[test]
    fn corrupt_bytes_metadata_never_blocks_unrelated_saves() {
        // (a) i64::MAX in `bytes` (with content row) must not overflow on next keep.
        {
            let (_dir, backend) = open();
            put(&backend, state("bad", 0, 50, NOW));
            let conn = Connection::open(backend.path()).expect("db");
            conn.execute(
                "UPDATE kept SET bytes = ?1 WHERE kept_id = 'bad-0'",
                [i64::MAX],
            )
            .expect("corrupted");
            drop(conn);
            put(&backend, state("good", 0, 50, NOW));
            assert!(ids(&backend).contains(&"good-0".to_owned()));
        }

        // (b) Negative `bytes` (`-1` and `i64::MIN`) must not block unrelated saves
        //     and must not appear as a giant u64 in `kept()`.
        for neg in [-1_i64, i64::MIN] {
            let (_dir, backend) = open();
            put(&backend, state("neg", 0, 50, NOW));
            let conn = Connection::open(backend.path()).expect("db");
            conn.execute("UPDATE kept SET bytes = ?1 WHERE kept_id = 'neg-0'", [neg])
                .expect("corrupted");
            drop(conn);
            put(&backend, state("good", 0, 50, NOW));
            assert_eq!(ids(&backend), ["good-0"], "negative {neg}");
        }

        // (c) Inconsistent understated `bytes` (claims 1 byte while actual payload
        //     is 20 MB) is reconciled against actual content length during trim.
        {
            let (_dir, backend) = open();
            let twenty_mb = 20 * 1024 * 1024;
            put(&backend, state("big1", 0, twenty_mb, NOW));
            let conn = Connection::open(backend.path()).expect("db");
            conn.execute("UPDATE kept SET bytes = 1 WHERE kept_id = 'big1-0'", [])
                .expect("understated");
            drop(conn);
            put(&backend, state("big2", 0, twenty_mb, NOW));
            assert_eq!(
                ids(&backend),
                ["big2-0"],
                "actual 20 MB + 20 MB > 32 MB evicts older big1"
            );
        }

        // (d) Corrupt `bytes = i64::MAX` + corrupt `weight` on an orphan row with
        //     no `kept_content` row must still not block an unrelated save.
        {
            let (_dir, backend) = open();
            let conn = Connection::open(backend.path()).expect("db");
            conn.execute(
                "INSERT INTO kept (kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
                 counted_from_ms, wire_authored, bytes, raw) \
                 VALUES ('orphan', 'p0', 'old', 'evicted', 999, ?1, 0, 1, ?2, 0)",
                params![to_sql(NOW), i64::MAX],
            )
            .expect("orphan");
            drop(conn);
            put(&backend, state("good", 0, 50, NOW));
            assert!(ids(&backend).contains(&"good-0".to_owned()));
        }
    }

    /// M2: a dismissed row whose `kept_content` row is missing and claims
    /// `bytes = 32 MiB` contributes 0 actual payload bytes and lowest trim
    /// priority, so it never displaces a newly deleted valid panel.
    #[test]
    fn missing_content_row_claiming_max_bytes_never_displaces_valid_history() {
        let (_dir, backend) = open();
        let conn = Connection::open(backend.path()).expect("db");
        conn.execute(
            "INSERT INTO kept (kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
             counted_from_ms, wire_authored, bytes, raw) \
             VALUES ('ghost-0', 'ghost', 'old', 'dismissed', 3, ?1, 0, 1, ?2, 0)",
            params![to_sql(NOW), to_sql(LIMITS.kept_max_bytes)],
        )
        .expect("missing-content dismissed row");
        drop(conn);

        let mut deleted = state("fresh", 0, 1_024, NOW);
        deleted.why = KeptWhy::Deleted;
        put(&backend, deleted);
        assert!(
            ids(&backend).contains(&"fresh-0".to_owned()),
            "valid agent deletion must survive despite missing-content 32 MiB row"
        );
        assert!(backend
            .kept_whole("fresh-0", NOW, &TypedOwner::local_unpaired())
            .expect("read")
            .is_some());

        // Even with 20 missing-content dismissed rows (at the panel cap) each
        // claiming 32 MiB, a newly deleted valid panel still survives and
        // evicts a corrupt row instead.
        let (_dir, backend) = open();
        let conn = Connection::open(backend.path()).expect("db");
        for i in 0..LIMITS.kept_max_panels {
            conn.execute(
                "INSERT INTO kept (kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
                 counted_from_ms, wire_authored, bytes, raw) \
                 VALUES (?1, ?2, 'old', 'dismissed', 3, ?3, 0, 1, ?4, 0)",
                params![
                    format!("ghost-{i}"),
                    format!("gp{i}"),
                    to_sql(NOW),
                    to_sql(LIMITS.kept_max_bytes),
                ],
            )
            .expect("ghost row");
        }
        drop(conn);
        let mut deleted = state("fresh", 0, 1_024, NOW);
        deleted.why = KeptWhy::Deleted;
        put(&backend, deleted);
        assert!(
            ids(&backend).contains(&"fresh-0".to_owned()),
            "valid panel beats missing-content dismissed rows under max_panels too"
        );
    }

    /// M3: orphaned `kept_content` and `kept_blob` rows at `seq = 1` / `seq = 10`
    /// with no parent in `kept` are cleaned up inside the keep transaction and
    /// never cause `UNIQUE constraint failed` on the next unrelated save.
    #[test]
    fn orphaned_kept_child_rows_do_not_block_unrelated_saves() {
        let (_dir, backend) = open();
        let conn = Connection::open(backend.path()).expect("db");
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF; \
             INSERT INTO kept_content (seq, definition, state) VALUES (1, '{}', '{}'); \
             INSERT INTO kept_content (seq, definition, state) VALUES (10, '{}', '{}'); \
             INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (1, 0, x'0102'); \
             INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (10, 0, x'0304');",
        )
        .expect("orphaned child rows");
        drop(conn);

        put(&backend, state("fresh", 0, 64, NOW));
        assert_eq!(ids(&backend), ["fresh-0"]);
        let whole = backend
            .kept_whole("fresh-0", NOW, &TypedOwner::local_unpaired())
            .expect("read")
            .expect("present");
        assert!(!whole.state_lost);
        assert_eq!(
            whole.state.as_deref(),
            Some(
                format!(
                    r#"{{"v":"{}"}}"#,
                    "y".repeat(64 - TEST_DEFINITION.len() - 8)
                )
                .as_str()
            )
        );

        // Orphans were cleaned up.
        let conn = Connection::open(backend.path()).expect("db");
        let content_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM kept_content", [], |r| r.get(0))
            .expect("count");
        let blob_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM kept_blob", [], |r| r.get(0))
            .expect("count");
        assert_eq!((content_count, blob_count), (1, 0));
    }

    /// LOW 4 (sqlite unit): compacting sequences when a retained row sits at
    /// `seq = i64::MAX` (including alongside an existing negative `seq` and
    /// `kept_blob` children, plus triggering `trim` eviction in the same commit)
    /// succeeds, preserves ascending order and children, and passes
    /// `PRAGMA foreign_key_check`.
    #[test]
    fn sequence_compaction_at_i64_max_handles_negative_seqs_blobs_and_trim() {
        let (_dir, backend) = open();
        for n in 0..9 {
            put(&backend, state("p", n, 64, NOW));
        }
        let mut raw_state = state("p", 9, 64, NOW);
        raw_state.content = KeptContent::Blob {
            title: Some("raw".to_owned()),
            definition: TEST_DEFINITION.to_owned(),
            snapshot: b"raw-blob-payload".to_vec(),
        };
        put(&backend, raw_state);
        assert_eq!(ids(&backend).len(), 10);

        let conn = Connection::open(backend.path()).expect("db");
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("fk off");
        // Move seq = 1 to -1 (pre-existing negative seq) and seq = 10 (raw) to i64::MAX.
        conn.execute("UPDATE kept SET seq = -1 WHERE seq = 1", [])
            .expect("neg kept");
        conn.execute("UPDATE kept_content SET seq = -1 WHERE seq = 1", [])
            .expect("neg content");
        conn.execute("UPDATE kept SET seq = ?1 WHERE seq = 10", [i64::MAX])
            .expect("max kept");
        conn.execute(
            "UPDATE kept_content SET seq = ?1 WHERE seq = 10",
            [i64::MAX],
        )
        .expect("max content");
        conn.execute(
            "UPDATE kept_blob SET kept_seq = ?1 WHERE kept_seq = 10",
            [i64::MAX],
        )
        .expect("max blob");
        drop(conn);

        // 11th keep compacts 1..=10, inserts at 11, and trims oldest (`p-0`).
        put(&backend, state("p", 10, 64, NOW));
        let expected: Vec<String> = (1..=10).map(|n| format!("p-{n}")).collect();
        assert_eq!(ids(&backend), expected);

        let raw_whole = backend
            .kept_whole("p-9", NOW, &TypedOwner::local_unpaired())
            .expect("read raw")
            .expect("present");
        assert!(!raw_whole.state_lost);
        assert_eq!(raw_whole.blobs, vec![b"raw-blob-payload".to_vec()]);

        let conn = Connection::open(backend.path()).expect("db");
        let fk_errors: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .expect("fk check");
        assert_eq!(fk_errors, 0);
    }
}
