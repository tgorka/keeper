//! Who reads a drive, and the person's yes to them (CO/AD-13, D-53): before keeper
//! writes a room or a person into a session's README, which everyone with that
//! drive reads, it names them and asks. The companion names the same readers
//! before it keeps a conversation there; its choices are its own.
//!
//! Everything is asked of the server this device is paired with now, as the
//! person it is paired as: another server's domain of the same name, or another
//! person's yes, says nothing. A yes is kept in `wire/state.db`, for the drive
//! and exactly those readers, and holds the ids of neither: two digests.

use keeper_companion_api::{CompanionReaderVm, DriveReadersVm};
use keeper_hq_client::Hq;
use keeper_ports::companion::Reader;
use keeper_ports::Source;
use rusqlite::{params, OptionalExtension as _};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::state::{StateError, StateStore};

/// Each yes: the drive as this person has it, and the readers they saw.
pub(crate) const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS drive_yes(
        drive TEXT PRIMARY KEY NOT NULL,
        readers TEXT NOT NULL) WITHOUT ROWID;";

/// The drive that is asked about.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveAt {
    pub server: String,
    pub domain: String,
    pub drive: String,
}

/// This device holds no such drive for the person it is paired as now.
pub const NOT_HELD: &str = "This device holds no such drive.";

/// Everyone in the domain's directory, people first: who reads its drives, a
/// drive being its domain's (AD-433). `None` while the directory has not
/// arrived or does not read.
pub(crate) fn readers(source: &keeper_ports::Source) -> Option<Vec<Reader>> {
    let rows = source
        .replica
        .query(
            "SELECT id, kind, display_name FROM actors WHERE dir = ?1",
            &[Value::from(source.database.as_str())],
        )
        .map_err(|error| {
            tracing::debug!(domain = %source.database, %error, "a domain's readers were not read");
        })
        .ok()?;
    let text = |row: &serde_json::Map<String, Value>, column: &str| {
        row.get(column).and_then(Value::as_str).map(str::to_owned)
    };
    let mut readers: Vec<Reader> = rows
        .iter()
        .filter_map(|row| {
            let id = text(row, "id")?;
            Some(Reader {
                name: text(row, "display_name").unwrap_or_else(|| id.clone()),
                agent: text(row, "kind").as_deref() != Some("person"),
                id,
            })
        })
        .collect();
    readers.sort_by(|a, b| (a.agent, &a.name, &a.id).cmp(&(b.agent, &b.name, &b.id)));
    (!readers.is_empty()).then_some(readers)
}

/// The person's own link to the domain of `at`, on the very server it names.
fn source(hq: &Hq, at: &DriveAt) -> Option<Source> {
    let link = hq.domain_link(&at.domain)?;
    (link.server == at.server).then_some(link.source)
}

fn digest(of: &Value) -> String {
    let hash = Sha256::digest(of.to_string().as_bytes());
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a yes is remembered by.
fn drive_of(at: &DriveAt, actor: &str) -> String {
    digest(&json!([at.server, at.domain, at.drive, actor]))
}

/// Exactly `ids`, in whatever order they come.
fn set_of<'a>(ids: impl Iterator<Item = &'a str>) -> String {
    let ids: std::collections::BTreeSet<&str> = ids.collect();
    digest(&json!(ids))
}

/// Who reads the drive `at` now, and whether the person said yes to them. Without
/// `store` nothing is remembered.
///
/// # Errors
/// [`NOT_HELD`], or a store that does not read.
pub fn drive_readers(
    hq: &Hq,
    store: Option<&StateStore>,
    at: &DriveAt,
) -> Result<DriveReadersVm, String> {
    let source = source(hq, at).ok_or_else(|| NOT_HELD.to_owned())?;
    let Some(readers) = readers(&source) else {
        return Ok(DriveReadersVm {
            readers: None,
            agreed: false,
        });
    };
    let now = set_of(readers.iter().map(|reader| reader.id.as_str()));
    let seen: Option<String> = match store {
        None => None,
        Some(store) => store
            .sql(|conn| {
                conn.query_row(
                    "SELECT readers FROM drive_yes WHERE drive = ?1",
                    [drive_of(at, &source.actor)],
                    |row| row.get(0),
                )
                .optional()
            })
            .map_err(|error: StateError| error.to_string())?,
    };
    let reader = |Reader { id, name, agent }| CompanionReaderVm { id, name, agent };
    Ok(DriveReadersVm {
        readers: Some(readers.into_iter().map(reader).collect()),
        agreed: seen == Some(now),
    })
}

/// The person said yes to `seen`, the ids they were shown: kept, and `true`, while
/// those are who reads the drive `at`. `false` when it is anyone else by now, or
/// keeper does not know who: that yes was to nobody here.
///
/// # Errors
/// [`NOT_HELD`], or a store that does not write.
pub fn agree(
    hq: &Hq,
    store: Option<&StateStore>,
    at: &DriveAt,
    seen: &[String],
) -> Result<bool, String> {
    let source = source(hq, at).ok_or_else(|| NOT_HELD.to_owned())?;
    let now = readers(&source).map(|now| set_of(now.iter().map(|reader| reader.id.as_str())));
    let seen = set_of(seen.iter().map(String::as_str));
    if now.as_ref() != Some(&seen) {
        return Ok(false);
    }
    let Some(store) = store else {
        return Ok(true);
    };
    store
        .sql(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO drive_yes(drive, readers) VALUES (?1, ?2)",
                params![drive_of(at, &source.actor), seen],
            )
        })
        .map(|_| true)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
#[path = "tests_drive_readers.rs"]
mod tests;
