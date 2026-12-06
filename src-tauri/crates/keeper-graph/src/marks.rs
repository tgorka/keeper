//! The mark where a person reads (story 117.3, T2): the replica lookups
//! the contract's one rule needs, so every surface asks
//! [`node_reading`] (or [`crate::protocol::generated::read_node`] with its
//! own inputs) and none decides for itself.
//!
//! The rule is `keeper-graph-protocol`'s ([`read_node`], [`is_note`],
//! [`names_content`]); this module only finds its inputs in the domain's
//! local replica: the content `okf:summary` names (`kg_contents`) and the
//! revision of the entry `okf:source_content_id` names (`files_entries`).
//! A replica without those tables answers `None`, and the rule then reads
//! the summary as not generated and the staleness as unknown.

use keeper_ports::Source;
use serde_json::{Map, Value};

pub use crate::protocol::generated::{
    is_note, names_content, read_node, revision_text, Reading, SourceDoc,
};
use crate::protocol::generated::{source_doc, summary_ref};

/// The deepest folder chain a path is walked through.
const PATH_DEPTH_MAX: usize = 256;

fn first(source: &Source, sql: &str, params: &[Value]) -> Option<Map<String, Value>> {
    source.replica.query(sql, params).ok()?.into_iter().next()
}

/// Content `id` of this domain's graph as the replica holds it:
/// `{id, owner_node_id, revision, generated_by}` (no body).
#[must_use]
pub fn content_row(source: &Source, id: &str) -> Option<Map<String, Value>> {
    let mut row = first(
        source,
        "SELECT id, owner_node_id, revision, generated_by FROM kg_contents \
         WHERE id = ?1 AND graph = ?2",
        &[
            Value::String(id.to_owned()),
            Value::String(source.database.clone()),
        ],
    )?;
    // A replica row may hold the revision as a number; the rule reads text.
    let revision = row.get("revision").and_then(revision_text)?;
    row.insert("revision".to_owned(), Value::String(revision));
    Some(row)
}

/// Entry `id`'s current revision as the replica knows it.
#[must_use]
pub fn entry_revision(source: &Source, id: &str) -> Option<String> {
    first(
        source,
        "SELECT revision FROM files_entries WHERE id = ?1",
        &[Value::String(id.to_owned())],
    )?
    .get("revision")
    .and_then(revision_text)
}

/// Entry `id`'s place as the replica knows it: its drive's name, then each
/// folder's and its own, joined by `/` (a drive's root is the row that is
/// its own parent).
#[must_use]
pub fn entry_path(source: &Source, id: &str) -> Option<String> {
    let mut names = Vec::new();
    let mut current = id.to_owned();
    for _ in 0..PATH_DEPTH_MAX {
        let row = first(
            source,
            "SELECT name, parent_id FROM files_entries WHERE id = ?1",
            &[Value::String(current.clone())],
        )?;
        names.push(row.get("name")?.as_str()?.to_owned());
        let parent = row.get("parent_id")?.as_str()?;
        if parent == current {
            names.reverse();
            return Some(names.join("/"));
        }
        parent.clone_into(&mut current);
    }
    None
}

/// The rule over `node` (a node image), its inputs read from `source`'s
/// replica: the summary content's current revision and owner, and the
/// document's current revision.
#[must_use]
pub fn node_reading(source: &Source, node: &Map<String, Value>) -> Reading {
    let summary = summary_ref(node).and_then(|(id, _)| content_row(source, &id));
    let document = source_doc(node).and_then(|doc| entry_revision(source, &doc.entry_id));
    read_node(node, summary.as_ref(), document.as_deref())
}

#[cfg(test)]
#[path = "marks_tests.rs"]
mod tests;
