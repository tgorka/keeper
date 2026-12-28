//! Graph annotations read directly from a domain's local replica.
//!
//! Reads `kg_file_refs`, `kg_nodes`, `kg_node_tags`, and `kg_tags` under the
//! `kg_graph` scope (whose value is the domain name) using only `Replica::query`
//! so a files listing can show each entry's bound node, tags, and collection
//! without a graph query language, worker, or network request.

use std::collections::{BTreeMap, BTreeSet};

use keeper_graph_protocol::generated::read_node;
use keeper_graph_protocol::walk::GeneratedField;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use ts_rs::TS;

use crate::{Files, FilesError};

/// The scope variable of a domain's graph rows.
pub const GRAPH_VARIABLE: &str = "kg_graph";

/// Maximum number of ids bound per SQL `IN (...)` clause.
const CHUNK_SIZE: usize = 500;

/// The graph node bound to a file or folder entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NodeMark {
    /// The graph node's identifier.
    pub id: String,
    /// `Resource` or `Collection`.
    pub kind: String,
    /// The graph node's title.
    pub title: String,
    /// The node's lifecycle (`active`, `archived`, `merged`, ...), so an archived or merged node reads as such.
    pub lifecycle: String,
    /// Whether the title is one a model wrote (an approved `okf.describe` proposal), by the contract's one rule.
    pub title_generated: bool,
}

/// One entry's node and its tags' texts (sorted, deduplicated).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Annotation {
    /// The graph node bound to the entry, if any.
    pub node: Option<NodeMark>,
    /// The texts of the tags bound to the node, sorted and deduplicated.
    pub tags: Vec<String>,
}

impl Files {
    /// The graph node bound to `entry_id`, whatever its lifecycle; `None` while it has
    /// none, as a file that was made this moment.
    ///
    /// # Errors
    ///
    /// Any [`FilesError`] reading the replica.
    pub fn node_of_entry(&self, entry_id: &str) -> Result<Option<NodeMark>, FilesError> {
        let mut found = self.annotations(&[entry_id])?;
        Ok(found.remove(entry_id).and_then(|one| one.node))
    }

    /// The node and tags of each of `entry_ids` that has a node, keyed by entry id. A replica
    /// that holds no graph tables (its error message contains "no such table") answers an empty map; any other
    /// replica error is returned.
    pub(crate) fn annotations(
        &self,
        entry_ids: &[&str],
    ) -> Result<BTreeMap<String, Annotation>, FilesError> {
        if entry_ids.is_empty() {
            return Ok(BTreeMap::new());
        }

        let domain = self.at().domain.as_str();
        let mut annotations = BTreeMap::new();

        for chunk in entry_ids.chunks(CHUNK_SIZE) {
            let placeholders = placeholders(chunk.len());
            let sql = format!(
                "SELECT r.entry_id AS entry_id, n.id AS id, n.kind AS kind, n.title AS title, \
                        n.lifecycle AS lifecycle, n.description AS description, \
                        n.description_source_id AS description_source_id, n.properties AS properties \
                 FROM kg_file_refs r \
                 JOIN kg_nodes n ON n.id = r.node_id \
                 WHERE r.graph = ? AND r.entry_id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(json!(domain));
            params.extend(chunk.iter().map(|id| json!(*id)));

            let rows = match self.source.replica.query(&sql, &params) {
                Ok(rows) => rows,
                Err(err) if absent_table(&err) => return Ok(BTreeMap::new()),
                Err(err) => return Err(FilesError::from(err)),
            };

            for row in rows {
                let entry_id = text(&row, "entry_id");
                let id = text(&row, "id");
                if entry_id.is_empty() || id.is_empty() {
                    continue;
                }
                let node = NodeMark {
                    id,
                    kind: text(&row, "kind"),
                    title: text(&row, "title"),
                    lifecycle: text(&row, "lifecycle"),
                    title_generated: title_generated(&row),
                };
                annotations.insert(
                    entry_id,
                    Annotation {
                        node: Some(node),
                        tags: Vec::new(),
                    },
                );
            }
        }

        if annotations.is_empty() {
            return Ok(annotations);
        }

        let node_ids: Vec<&str> = annotations
            .values()
            .filter_map(|annotation| annotation.node.as_ref().map(|node| node.id.as_str()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let mut tags_by_node: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for chunk in node_ids.chunks(CHUNK_SIZE) {
            let placeholders = placeholders(chunk.len());
            let sql = format!(
                "SELECT nt.node_id AS node_id, t.text AS text \
                 FROM kg_node_tags nt \
                 JOIN kg_tags t ON t.id = nt.tag_id \
                 WHERE nt.graph = ? AND nt.node_id IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(json!(domain));
            params.extend(chunk.iter().map(|id| json!(*id)));

            let rows = match self.source.replica.query(&sql, &params) {
                Ok(rows) => rows,
                Err(err) if absent_table(&err) => break,
                Err(err) => return Err(FilesError::from(err)),
            };

            for row in rows {
                let node_id = text(&row, "node_id");
                let tag = text(&row, "text");
                if node_id.is_empty() || tag.is_empty() {
                    continue;
                }
                tags_by_node.entry(node_id).or_default().insert(tag);
            }
        }

        for annotation in annotations.values_mut() {
            let Some(node) = &annotation.node else {
                continue;
            };
            if let Some(tags) = tags_by_node.get(&node.id) {
                annotation.tags = tags.iter().cloned().collect();
            }
        }

        Ok(annotations)
    }
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn text(row: &serde_json::Map<String, Value>, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn absent_table(error: &keeper_ports::ReplicaError) -> bool {
    error.to_string().contains("no such table")
}

fn parse_properties(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::Object(map)) => Some(Value::Object(map.clone())),
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => Some(Value::Object(map)),
            _ => None,
        },
        _ => None,
    }
}

fn title_generated(row: &Map<String, Value>) -> bool {
    let Some(properties) = parse_properties(row.get("properties")) else {
        return false;
    };
    let mut image = Map::with_capacity(5);
    for key in ["id", "title", "description", "description_source_id"] {
        if let Some(value) = row.get(key) {
            image.insert(key.to_owned(), value.clone());
        }
    }
    image.insert("properties".to_owned(), properties);
    read_node(&image, None, None, None).has(GeneratedField::Title)
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Map, Value};

    use super::title_generated;

    fn node_row(title: &str, properties: Value) -> Map<String, Value> {
        let mut row = Map::new();
        row.insert("id".to_owned(), json!("01JN0000000000000000000001"));
        row.insert("title".to_owned(), json!(title));
        row.insert("description".to_owned(), Value::Null);
        row.insert("description_source_id".to_owned(), Value::Null);
        row.insert("properties".to_owned(), properties);
        row
    }

    #[test]
    fn a_generated_title_is_marked() {
        let props = json!({
            "okf:generator": "okf.describe",
            "okf:generated_title": "Quarterly Report",
        })
        .to_string();

        let generated = node_row("Quarterly Report", Value::String(props.clone()));
        assert!(title_generated(&generated));

        let edited = node_row("My Q4 Notes", Value::String(props));
        assert!(!title_generated(&edited));

        let invalid = node_row("Quarterly Report", Value::String("{not json".to_owned()));
        assert!(!title_generated(&invalid));

        let missing = node_row("Quarterly Report", Value::Null);
        assert!(!title_generated(&missing));
    }
}
