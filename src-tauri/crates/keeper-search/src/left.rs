//! What the drive leaves out of the search (D-60): the rules it goes by, and
//! what they leave of its files and of the nodes they are of. A pass compares
//! that as it compares a revision, so what a rule takes away goes with the next
//! one, and comes back with the one after it ends.

use std::collections::HashMap;

use keeper_ports::Replica;
use keeper_settings_api::search::{Reach, SearchDoc, SEARCH_KEY};
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::drive::Drive;
use crate::store::{self, Trouble};
use crate::write::{number, rows, text, Folders, Place, Stopping, PAGE};

/// The document last gone by, for when the drive's own cannot be read.
const LAST: &str = "left out";

/// The rules `drive` goes by: its own document, else the general domain's, else
/// none but `temp`. One that cannot be read or followed changes nothing: what
/// was left out before still is.
pub fn rules(drive: &Drive, db: &Connection) -> Result<SearchDoc, Trouble> {
    let found = match document(drive.source.replica.as_ref()) {
        Ok(None) => drive.default.as_deref().map_or(Ok(None), document),
        own => own,
    };
    let read = found.and_then(|text| match text {
        Some(text) => SearchDoc::parse(&text).map_err(|fault| fault.to_string()),
        None => Ok(SearchDoc::default()),
    });
    let last = store::get(db, LAST)?;
    match read {
        Ok(rules) => {
            let now = rules.render();
            if last.as_deref() != Some(&now) {
                store::set(db, LAST, &now)?;
            }
            Ok(rules)
        }
        Err(why) => {
            tracing::debug!(
                domain = %drive.source.database, %why,
                "search: what the drive leaves out is not read, and stays as it was"
            );
            let last = last.and_then(|last| SearchDoc::parse(&last).ok());
            Ok(last.unwrap_or_default())
        }
    }
}

/// The text of a domain's document; `None` where it has none.
fn document(replica: &dyn Replica) -> Result<Option<String>, String> {
    let sql = "SELECT key, value, value_blob FROM config_values WHERE key = ?1";
    let found = match replica.query(sql, &[json!(SEARCH_KEY)]) {
        Ok(rows) => rows.into_iter().find(|row| text(row, "key") == SEARCH_KEY),
        // An older schema.
        Err(error) if error.to_string().contains("no such table") => None,
        Err(error) => return Err(error.to_string()),
    };
    let Some(row) = found else {
        return Ok(None);
    };
    let column = |key: &str| serde_json::from_str::<Value>(text(&row, key)).unwrap_or_default();
    if let Value::String(text) = column("value") {
        return Ok(Some(text));
    }
    let blob = column("value_blob");
    let blob = blob.get("blobId").and_then(Value::as_str);
    let blob = blob.ok_or_else(|| "it has no text".to_owned())?;
    let bytes = replica
        .cached_blob(blob)
        .map_err(|error| error.to_string())?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// What is left of the nodes and the files a rule names. What is in neither is
/// all there, but for its size and, a file, its folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Left {
    /// By a node's own tags, and by where its file or its folder is.
    pub nodes: HashMap<String, Reach>,
    /// By the tags of a file's node.
    pub files: HashMap<String, Reach>,
}

/// What `rules` leave of the drive, whose folders are `folders`.
pub fn left(
    drive: &Drive,
    rules: &SearchDoc,
    folders: &Folders,
    stopping: Stopping<'_>,
) -> Result<Left, Trouble> {
    if !rules.has_tags() && folders.values().all(|at| at.reach() == Reach::Meaning) {
        return Ok(Left::default());
    }
    let mut tagged: HashMap<String, Reach> = HashMap::new();
    if rules.has_tags() {
        const TAGS: &str = "SELECT nt.id AS id, nt.node_id || ' ' || t.text AS record \
             FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
             JOIN kg_nodes n ON n.graph = nt.graph AND n.id = nt.node_id \
             WHERE nt.graph = ?1 AND nt.id > ?2 AND n.lifecycle = 'active' \
             AND n.merged_into_id IS NULL ORDER BY nt.id LIMIT ?3";
        records(drive, TAGS, stopping, |record| {
            let Some((node, tag)) = record.split_once(' ') else {
                return;
            };
            let reach = rules.tag(tag);
            if reach < Reach::Meaning {
                let least = tagged.entry(node.to_owned()).or_insert(reach);
                *least = reach.min(*least);
            }
        })?;
    }
    let mut left = Left::default();
    // By where they are; a node of several files is held by the one that is
    // left out least.
    let mut placed: HashMap<String, Reach> = HashMap::new();
    const FILES: &str = "SELECT r.entry_id AS id, r.entry_id || ' ' || r.node_id || ' ' || \
         e.kind || ' ' || e.parent_id AS record \
         FROM kg_file_refs r JOIN files_entries e ON e.id = r.entry_id \
         WHERE r.graph = ?1 AND r.entry_id > ?2 ORDER BY r.entry_id LIMIT ?3";
    records(drive, FILES, stopping, |record| {
        let mut fields = record.splitn(4, ' ');
        let (Some(entry), Some(node), Some(kind), Some(parent)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return;
        };
        let reach = match (kind, folders.get(entry), folders.get(parent)) {
            // `temp` itself is on the map, and its name is found.
            ("dir", Some(Place::Temp), Some(Place::At(..)) | None) => Reach::Name,
            ("dir", Some(place), _) | (_, _, Some(place)) => place.reach(),
            _ => Reach::Meaning,
        };
        let most = placed.entry(node.to_owned()).or_insert(reach);
        *most = reach.max(*most);
        if let Some(reach) = tagged.get(node).filter(|_| kind == "file") {
            left.files.insert(entry.to_owned(), *reach);
        }
    })?;
    left.nodes = tagged;
    for (node, reach) in placed {
        if reach < Reach::Meaning {
            let least = left.nodes.entry(node).or_insert(reach);
            *least = reach.min(*least);
        }
    }
    Ok(left)
}

/// Every `record` of `sql`, which reads at most `?3` rows of the domain `?1`
/// after the one called `?2`, in the order of their `id`. As one text a page: a
/// row of values each would be a dozen small ones.
fn records(
    drive: &Drive,
    sql: &str,
    stopping: Stopping<'_>,
    mut each: impl FnMut(&str),
) -> Result<(), Trouble> {
    let sql = format!(
        "SELECT group_concat(record, char(10)) AS page, max(id) AS last, count(*) AS n FROM ({sql})"
    );
    let mut after = String::new();
    loop {
        stopping()?;
        let asked = [json!(drive.source.database), json!(after), json!(PAGE)];
        let found = rows(&drive.source, &sql, &asked)?;
        let Some(page) = found.first() else {
            return Ok(());
        };
        text(page, "page").lines().for_each(&mut each);
        if number(page, "n").unwrap_or_default() < PAGE as i64 {
            return Ok(());
        }
        after = text(page, "last").to_owned();
    }
}
