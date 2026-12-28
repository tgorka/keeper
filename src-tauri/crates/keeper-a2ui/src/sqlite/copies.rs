//! The copy left beside `a2ui.db` before its schema is stepped (D-125).
//!
//! An older keeper refuses a file of a newer schema. So the file is copied first
//! as it stands, `a2ui.db.v7` being one of schema 7, and the way back is to put
//! that one in its place while no keeper runs. No keeper does it by itself: what
//! was drawn since would be gone once the newer one comes back. Where no whole copy
//! can be made nothing is stepped.
//!
//! A copy is a second place for what a person may want gone, so it holds no text
//! they typed and did not send, and no kept state that would pass `a2uiKeptTtlMs`
//! while it lies there. It goes [`STAYS_MS`] after the store it was left for first
//! opened whole, and at once where the person removes a kept state. While that
//! store does not open it is the only one that can be read, and stays.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_a2ui_api::{PortError, LIMITS};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use super::{kept, storage, to_sql, FILE};

/// How long a copy stays, counted from the first opening of the stepped store.
const STAYS_MS: u64 = 14 * 24 * 60 * 60 * 1000;

/// When that opening was, in `meta`; absent, there was none since the last step.
pub(super) const SINCE: &str = "copies_since";

/// The end of a copy's name while it is not known to be whole.
const PART: &str = ".part";

fn named(version: usize) -> String {
    format!("{FILE}.v{version}")
}

/// Whether `name` is a copy's or a part's, or a part's journal. A file a person named
/// in their own way beside them is none.
fn is_ours(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(FILE).and_then(|r| r.strip_prefix(".v")) else {
        return false;
    };
    let version = rest.trim_end_matches("-journal").trim_end_matches(PART);
    !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit())
}

fn all(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_ours))
        .map(|entry| entry.path())
        .collect()
}

fn remove(path: &Path) -> Result<(), PortError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(storage(error)),
        _ => Ok(()),
    }
}

/// Leave a copy of the database behind `conn`, whose schema is `version`, in `dir`.
///
/// # Errors
/// [`PortError::Storage`]: there is no whole copy, and the file must not be stepped.
pub(super) fn leave(conn: &Connection, dir: &Path, version: usize) -> Result<(), PortError> {
    let part = dir.join(named(version) + PART);
    let left = remove(&part)
        .and_then(|()| write(conn, dir, &part, version))
        .and_then(|()| fs::rename(&part, dir.join(named(version))).map_err(storage));
    if let Err(error) = left {
        let _ = remove(&part);
        return Err(PortError::Storage(format!(
            "no copy of a2ui.db could be left, so it stays at schema version {version}: {error}"
        )));
    }
    // The name has to be on the disk before the step is.
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(storage)?;
    tracing::info!(version, "a2ui: a copy of a2ui.db was left before its step");
    Ok(())
}

fn write(conn: &Connection, dir: &Path, part: &Path, version: usize) -> Result<(), PortError> {
    // Empty first, with the file's own rights: nobody reads it who could not read that.
    fs::File::create_new(part).map_err(storage)?;
    let rights = fs::metadata(dir.join(FILE)).map_err(storage)?.permissions();
    fs::set_permissions(part, rights).map_err(storage)?;
    let name = part
        .to_str()
        .ok_or_else(|| storage("the data directory's name is not UTF-8"))?;
    // Read through the open connection, so what lies in the log yet is in it.
    conn.execute("VACUUM INTO ?1", [name]).map_err(storage)?;
    let copy =
        Connection::open_with_flags(part, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(storage)?;
    is_whole(conn, &copy, version)?;
    leave_out(&copy, version, now_ms())?;
    copy.close().map_err(|(_, error)| storage(error))?;
    fs::File::open(part)
        .and_then(|file| file.sync_all())
        .map_err(storage)
}

/// Whether `copy` is what `from` is: its schema, as many rows in every table, and no
/// damage the other has not.
fn is_whole(from: &Connection, copy: &Connection, version: usize) -> Result<(), PortError> {
    let is_sound = |conn: &Connection| -> Result<bool, PortError> {
        conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .map(|said| said == "ok")
            .map_err(storage)
    };
    if super::version(copy)? != version {
        return Err(storage("the copy has another schema version"));
    }
    if !is_sound(copy)? && is_sound(from)? {
        return Err(storage("the copy is damaged"));
    }
    let tables: Vec<String> = from
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .and_then(|mut stmt| stmt.query_map([], |r| r.get(0))?.collect())
        .map_err(storage)?;
    for table in tables {
        let rows = |conn: &Connection| -> Result<i64, PortError> {
            let sql = format!("SELECT COUNT(*) FROM \"{}\"", table.replace('"', "\"\""));
            conn.query_row(&sql, [], |r| r.get(0)).map_err(storage)
        };
        if rows(copy)? != rows(from)? {
            return Err(storage(format!("the copy lacks rows of {table}")));
        }
    }
    Ok(())
}

/// Take out of `copy` what is not to lie in a second place, and its pieces.
fn leave_out(copy: &Connection, version: usize, now: u64) -> Result<(), PortError> {
    copy.execute_batch("PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;")
        .map_err(storage)?;
    if version >= 8 {
        copy.execute_batch(
            "UPDATE kept SET bytes = max(0, bytes - (SELECT \
                 COALESCE(SUM(length(CAST(t.typed AS BLOB))), 0) \
                 FROM kept_typed t WHERE t.kept_seq = kept.seq)); \
             DELETE FROM kept_typed; DELETE FROM typed;",
        )
        .map_err(storage)?;
    }
    if version >= 7 {
        let passed = kept::time_at_most(copy, now)?;
        if let Some(too_old) = passed.checked_sub(LIMITS.kept_ttl_ms.saturating_sub(STAYS_MS)) {
            copy.execute(
                "DELETE FROM kept WHERE counted_from_ms <= ?1",
                params![to_sql(too_old)],
            )
            .map_err(storage)?;
        }
    }
    copy.execute_batch("VACUUM").map_err(storage)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|past| u64::try_from(past.as_millis()).ok())
        .unwrap_or(0)
}

/// Remove every copy: the person removed something, and it may be in one.
pub(super) fn forget(dir: &Path) {
    for copy in all(dir) {
        if let Err(error) = remove(&copy) {
            tracing::warn!(%error, "a2ui: a copy of a2ui.db could not be removed");
        }
    }
}

/// Look at the copies while the store is open: the first look begins their days, and
/// the last one ends them. By the clock the kept states go by, so one that is wrong for
/// a while takes none away.
pub(super) fn grow_old(conn: &mut Connection, dir: &Path, now: u64) -> Result<(), PortError> {
    if all(dir).is_empty() {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let time = kept::time(&tx, now)?;
    let since = kept::number(&tx, SINCE)?.filter(|since| *since <= time);
    let is_over = since.is_some_and(|since| time - since >= STAYS_MS);
    if since.is_none() {
        kept::put_number(&tx, SINCE, Some(time))?;
    }
    tx.commit().map_err(storage)?;
    if is_over {
        forget(dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::LocalSqliteBackend;

    const DAY: u64 = 24 * 60 * 60 * 1000;

    #[test]
    fn only_what_keeper_names_so_is_a_copy() {
        for ours in [
            "a2ui.db.v7",
            "a2ui.db.v12",
            "a2ui.db.v7.part",
            "a2ui.db.v7.part-journal",
        ] {
            assert!(is_ours(ours), "{ours}");
        }
        for other in [
            "a2ui.db",
            "a2ui.db-wal",
            "a2ui.db.v",
            "a2ui.db.v7-mine",
            "a2ui.db.v7.old",
            "a2ui.db.before",
            "my-a2ui.db.v7",
        ] {
            assert!(!is_ours(other), "{other}");
        }
    }

    /// Nothing typed and not sent, and no kept state that would be too old before the copy
    /// goes; the younger one stays, whose count is of the time passed and no date.
    #[test]
    fn a_copy_leaves_out_what_was_typed_and_what_is_too_old_for_it() {
        let dir = tempfile::tempdir().expect("dir");
        let backend = LocalSqliteBackend::open(dir.path()).expect("open");
        let conn = Connection::open(backend.path()).expect("conn");
        let now = now_ms();
        for (key, value) in [
            ("kept_time_ms", 40 * DAY),
            ("kept_seen_ms", now),
            ("kept_top_ms", now),
            ("kept_top_time_ms", 40 * DAY),
        ] {
            conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![key, to_sql(value)],
            )
            .expect("the time passed");
        }
        assert_eq!(kept::time_at_most(&conn, now).expect("time"), 40 * DAY);
        for (seq, days) in [(1_i64, 23_u64), (2, 25)] {
            conn.execute(
                "INSERT INTO kept (seq, kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
                 counted_from_ms, wire_authored, bytes, raw) \
                 VALUES (?1, 'k' || ?1, 'p', 's', 'dismissed', 2, ?2, ?3, 0, 100, 0)",
                params![seq, to_sql(now), to_sql(days * DAY)],
            )
            .expect("a kept state");
            conn.execute(
                "INSERT INTO kept_typed (kept_seq, owner_server, owner_person, typed, bytes) \
                 VALUES (?1, '', '', '{\"/draft/a\":\"typed by hand\"}', 28)",
                [seq],
            )
            .expect("typed on it");
        }
        let into = dir.path().join("a2ui");
        leave(&conn, &into, 8).expect("a copy");

        let path = into.join("a2ui.db.v8");
        let bytes = fs::read(&path).expect("the copy");
        let has = |text: &[u8]| bytes.windows(text.len()).any(|at| at == text);
        assert!(!has(b"typed by hand"), "no piece of it either");
        let copy = Connection::open(&path).expect("the copy opens");
        let kept: Vec<(i64, i64)> = copy
            .prepare("SELECT seq, bytes FROM kept")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            })
            .expect("rows");
        assert_eq!(kept, [(2, 72)]);
        let there: i64 = conn
            .query_row("SELECT COUNT(*) FROM kept_typed", [], |r| r.get(0))
            .expect("rows");
        assert_eq!(there, 2, "the store itself keeps them");
    }
}
