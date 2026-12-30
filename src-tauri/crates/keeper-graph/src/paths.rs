//! Where an entry is in its drive, from the drive's rows on this device
//! (feature `module`): what [`crate::search`] says of a file, and
//! [`crate::river`] of what a node stands for. On every platform.

use std::collections::{HashMap, HashSet};

use keeper_files_api::rules::is_reserved_drive_key;
use keeper_files_api::MAX_DEPTH;
use keeper_graph_api::Until;
use serde_json::{json, Map, Value};

use crate::river::{self, Reader, RiverError};
use crate::ui::ReadError;

/// How many files one statement is given.
const BATCH: usize = 500;

/// The rows of `sql` for each batch of `ids`, given after the domain as one
/// JSON array, stopping early and returning `Ok(None)` when `until` has passed.
/// A replica with a graph alone has no files.
pub(crate) fn rows_of_until(
    reader: &Reader<'_>,
    sql: &str,
    ids: &[String],
    until: Option<&Until>,
) -> Result<Option<Vec<Map<String, Value>>>, RiverError> {
    let mut rows = Vec::new();
    for part in ids.chunks(BATCH) {
        if until.is_some_and(Until::over) {
            return Ok(None);
        }
        let ids = json!(part).to_string();
        match reader.query(sql, &[json!(reader.domain), json!(ids)]) {
            Ok(found) => rows.extend(found),
            Err(ReadError::NotHere) => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(Some(rows))
}

/// The folders above each of `entries`, from its drive's root (which has no
/// name in a path), joined by `/`. An entry whose folders are not all here is
/// left out: no path leads to it.
pub(crate) fn folders(
    reader: &Reader<'_>,
    entries: &[String],
) -> Result<HashMap<String, String>, RiverError> {
    Ok(folders_until(reader, entries, None)?.unwrap_or_default())
}

/// [`folders`], stopping early and returning `Ok(None)` when `until` has passed.
pub(crate) fn folders_until(
    reader: &Reader<'_>,
    entries: &[String],
    until: Option<&Until>,
) -> Result<Option<HashMap<String, String>>, RiverError> {
    if until.is_some_and(Until::over) {
        return Ok(None);
    }
    if entries.is_empty() {
        return Ok(Some(HashMap::new()));
    }
    let unique: Vec<String>;
    let entries = if entries.len() > 1 {
        let mut seen: HashSet<&str> = HashSet::with_capacity(entries.len());
        unique = entries
            .iter()
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect();
        unique.as_slice()
    } else {
        entries
    };
    // A drive's root is its own parent. Drive from `entries` directly into
    // `files_entries`'s primary key `id` so SQLite never scans by `domain`.
    let rows = if entries.len() == 1 {
        let sql = format!(
            "WITH RECURSIVE above (entry, id, parent, name, depth) AS ( \
               SELECT f.id, p.id, p.parent_id, p.name, 0 FROM files_entries f \
                 JOIN files_entries p ON p.id = f.parent_id AND p.domain = f.domain \
                 WHERE f.id = ?2 AND f.domain = ?1 \
               UNION ALL \
               SELECT a.entry, p.id, p.parent_id, p.name, a.depth + 1 FROM above a \
                 JOIN files_entries p ON p.id = a.parent \
                 WHERE a.id <> a.parent AND a.depth < {MAX_DEPTH}) \
             SELECT entry, name, id = parent AS root FROM above ORDER BY entry, depth DESC"
        );
        match reader.query(&sql, &[json!(reader.domain), json!(&entries[0])]) {
            Ok(found) => found,
            Err(ReadError::NotHere) => Vec::new(),
            Err(error) => return Err(error.into()),
        }
    } else {
        let sql = format!(
            "WITH RECURSIVE above (entry, id, parent, name, depth) AS ( \
               SELECT f.id, p.id, p.parent_id, p.name, 0 \
                 FROM (SELECT DISTINCT value FROM json_each(?2)) a \
                 CROSS JOIN files_entries f ON f.id = a.value AND f.domain = ?1 \
                 JOIN files_entries p ON p.id = f.parent_id AND p.domain = f.domain \
               UNION ALL \
               SELECT a.entry, p.id, p.parent_id, p.name, a.depth + 1 FROM above a \
                 JOIN files_entries p ON p.id = a.parent \
                 WHERE a.id <> a.parent AND a.depth < {MAX_DEPTH}) \
             SELECT entry, name, id = parent AS root FROM above ORDER BY entry, depth DESC"
        );
        let Some(rows) = rows_of_until(reader, &sql, entries, until)? else {
            return Ok(None);
        };
        rows
    };
    let mut paths: HashMap<String, String> = HashMap::new();
    for row in rows {
        let (Some(entry), Some(name)) = (river::text(&row, "entry"), river::text(&row, "name"))
        else {
            continue;
        };
        if row.get("root").and_then(Value::as_i64) == Some(1) {
            paths.insert(entry, String::new());
        } else if let Some(path) = paths.get_mut(&entry) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&name);
        }
    }
    Ok(Some(paths))
}

/// Where the live `entry` is in its drive, without the drive's root, which is
/// itself `""`. `None` where that is not known here: a row of the way there is
/// missing, or the domain's files are not on this device.
pub(crate) fn path_of(reader: &Reader<'_>, entry: &str) -> Result<Option<String>, RiverError> {
    let entries = [entry.to_owned()];
    let sql = "SELECT f.name AS name, f.drive_key AS drive, f.id = f.parent_id AS root \
         FROM files_entries f WHERE f.id = ?2 AND f.domain = ?1 AND f.lifecycle = 'live'";
    let rows = match reader.query(sql, &[json!(reader.domain), json!(entry)]) {
        Ok(found) => found,
        Err(ReadError::NotHere) => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if river::text(row, "drive").is_none_or(|drive| is_reserved_drive_key(&drive)) {
        return Ok(None);
    }
    if row.get("root").and_then(Value::as_i64) == Some(1) {
        return Ok(Some(String::new()));
    }
    let above = folders(reader, &entries)?.remove(entry);
    Ok(above.zip(river::text(row, "name")).map(under))
}

/// `name` in `folder`, both of a drive.
pub(crate) fn under((folder, name): (String, String)) -> String {
    match folder.as_str() {
        "" => name,
        folder => format!("{folder}/{name}"),
    }
}
