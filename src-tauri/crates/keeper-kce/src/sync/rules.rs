//! The rules a person wrote for places, as version 3 of the replica sends them.
//! They are the one part of it that is handed on as instructions, so a set that
//! is not word for word what was agreed on takes the whole generation with it.

use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::Value;

use super::{decimal, projection::decode, INVALID};

/// As many as the server sends for a domain, and as many bytes of text.
const MAX_RULES: usize = 256;
const MAX_TEXT: usize = 512 * 1024;

/// A replica that has this table is of a server that knows rules.
pub(crate) const TABLE: &str = "rules";
/// Which rule is written on which node.
pub(crate) const BY_PLACE: &str = "rule_places";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    title: String,
    text: String,
    revision: String,
    places: Vec<String>,
}

/// Whether `ids` stand in order, each once and none empty.
fn ordered<'a>(ids: impl IntoIterator<Item = &'a String>) -> bool {
    let mut last = "";
    ids.into_iter().all(|id| {
        let after = last < id.as_str();
        last = id;
        after
    })
}

/// Replace every rule of the stage by `rules`; `None`, of a server that knows
/// none, leaves no table of them.
pub(super) fn replace(db: &Connection, rules: Option<Vec<Value>>) -> Result<()> {
    db.execute_batch(&format!(
        "DROP TABLE IF EXISTS {BY_PLACE}; DROP TABLE IF EXISTS {TABLE};"
    ))?;
    let Some(rows) = rules else {
        return Ok(());
    };
    ensure!(rows.len() <= MAX_RULES, INVALID);
    // Serde also accepts positional sequences for structs. Require named fields.
    ensure!(rows.iter().all(Value::is_object), INVALID);
    let rules: Vec<Rule> = rows.into_iter().map(decode).collect::<Result<_>>()?;
    ensure!(
        rules.iter().map(|rule| rule.text.len()).sum::<usize>() <= MAX_TEXT
            && ordered(rules.iter().map(|rule| &rule.id)),
        INVALID
    );
    db.execute_batch(&format!(
        "CREATE TABLE {TABLE}(id TEXT PRIMARY KEY,title TEXT NOT NULL,text TEXT NOT NULL,\
           revision TEXT NOT NULL) WITHOUT ROWID;
         CREATE TABLE {BY_PLACE}(node_id TEXT,rule_id TEXT REFERENCES {TABLE},\
           PRIMARY KEY(node_id,rule_id)) WITHOUT ROWID;"
    ))?;
    let mut insert = db.prepare(&format!("INSERT INTO {TABLE} VALUES (?,?,?,?)"))?;
    let mut written = db.prepare(&format!("INSERT INTO {BY_PLACE} VALUES (?,?)"))?;
    for rule in rules {
        ensure!(
            !rule.title.trim().is_empty()
                && decimal(&rule.revision)
                && !rule.places.is_empty()
                && ordered(&rule.places),
            INVALID
        );
        insert.execute(params![rule.id, rule.title, rule.text, rule.revision])?;
        for place in &rule.places {
            written.execute(params![place, rule.id])?;
        }
    }
    Ok(())
}
