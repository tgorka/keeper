//! What the members of a described folder say now, from this device's rows
//! ([`members_digest`], D-84): what [`crate::level`] asks before it calls a
//! folder's text current, and what [`crate::watch`] follows.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

use crate::protocol::generated::{members_digest, SOURCE_NAME};

/// The members of those folders of the domain `?1` whose ids `folders`, a
/// value list or a statement, gives. A member whose node is not on this
/// device is a row with no `lifecycle`.
pub(crate) fn members(folders: &str) -> String {
    format!(
        "SELECT DISTINCT e.from_id AS folder, e.to_id AS id, n.lifecycle AS lifecycle, \
           n.description AS description \
         FROM kg_edges e LEFT JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
         WHERE e.graph = ?1 AND e.type = 'contains' AND e.lifecycle = 'active' \
           AND e.from_id IN ({folders})"
    )
}

/// The ids of the domain `?1`'s nodes whose text was made from their members.
pub(crate) fn described() -> String {
    format!(
        "SELECT f.id AS id FROM kg_nodes f WHERE f.graph = ?1 AND instr(f.properties, '{SOURCE_NAME}') > 0 \
         AND json_extract(f.properties, '$.\"{SOURCE_NAME}\".members') IS NOT NULL"
    )
}

/// The digest of each of `folders` by `rows`, its [`members`]; `None` for one
/// with a member this device does not hold.
pub(crate) fn digests(
    folders: &[String],
    rows: &[Map<String, Value>],
) -> HashMap<String, Option<String>> {
    let text = |row: &Map<String, Value>, key: &str| {
        let value = row.get(key).and_then(Value::as_str);
        value.map(str::to_owned)
    };
    let mut said: HashMap<&str, Option<BTreeMap<String, String>>> = folders
        .iter()
        .map(|id| (id.as_str(), Some(BTreeMap::new())))
        .collect();
    for row in rows {
        let folder = row.get("folder").and_then(Value::as_str);
        let (Some(said), Some(id)) = (folder.and_then(|f| said.get_mut(f)), text(row, "id")) else {
            continue;
        };
        match (text(row, "lifecycle").as_deref(), text(row, "description")) {
            (None, _) => *said = None,
            (Some("active"), Some(description)) => {
                if let Some(said) = said {
                    said.insert(id, description);
                }
            }
            _ => {}
        }
    }
    let digest = |said: BTreeMap<String, String>| {
        members_digest(said.iter().map(|(id, text)| (id.as_str(), text.as_str())))
    };
    said.into_iter()
        .map(|(folder, said)| (folder.to_owned(), said.map(digest)))
        .collect()
}
