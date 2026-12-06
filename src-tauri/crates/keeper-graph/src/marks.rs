//! The mark where a person reads (story 117.3, T2): the inputs the
//! contract's one rule needs, read from the server that answered the node,
//! so every surface asks [`node_reading`] (or
//! [`crate::protocol::generated::read_node`] with its own inputs) and none
//! decides for itself.
//!
//! The rule is `keeper-graph-protocol`'s ([`read_node`], [`is_note`],
//! [`names_content`]). Its inputs come from where the node came from, never
//! from this device's replica, which may lag the node or hold no files at
//! all (a graph-only state subscribes no file unit): the content
//! `okf:summary` names through the same typed reads (`graph.get_content`),
//! and the document `okf:source_content_id` names through the server's files
//! read rule (`files.resolve`, [`GraphClient::document`]). A document the
//! person may not see leaves the staleness unknown.

use serde_json::{Map, Value};

use crate::client::{GraphClient, GraphClientError};
use crate::protocol::generated::{is_describe, source_doc, summary_ref};
pub use crate::protocol::generated::{
    is_note, names_content, read_node, revision_text, Reading, SourceDoc,
};

/// An entry of this domain as the server's files read rule shows it to
/// this person (`files.resolve`, `status: "resolved"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// The entry's current revision.
    pub revision: String,
    /// Its place: the drive's name, then each folder's and its own, joined
    /// by `/` (the drive alone for its root); `None` when the server derived
    /// none.
    pub path: Option<String>,
}

impl Document {
    /// The document a `files.resolve` row for `entry_id` names, when it is
    /// resolved to that entry.
    #[must_use]
    pub fn of(entry_id: &str, row: &Map<String, Value>) -> Option<Self> {
        if row.get("status").and_then(Value::as_str) != Some("resolved")
            || row.get("entry_id").and_then(Value::as_str) != Some(entry_id)
        {
            return None;
        }
        let revision = row.get("revision").and_then(revision_text)?;
        // `drive_key` is `<domain>/<drive>`; `path` is drive-relative.
        let drive = row
            .get("drive_key")
            .and_then(Value::as_str)
            .and_then(|key| key.split_once('/'))
            .map(|(_, drive)| drive);
        let path = match (drive, row.get("path").and_then(Value::as_str)) {
            (Some(drive), Some("")) => Some(drive.to_owned()),
            (Some(drive), Some(path)) => Some(format!("{drive}/{path}")),
            _ => None,
        };
        Some(Self { revision, path })
    }
}

/// The rule over `node` (a node image the typed reads answered), its inputs
/// read through the same `client`: the summary content as the server holds
/// it now, and the document's current revision. A read that fails is the
/// caller's answer, never a reading without its input.
pub fn node_reading(
    client: &GraphClient,
    node: &Map<String, Value>,
) -> Result<Reading, GraphClientError> {
    // Nothing of a node no describe wrote is generated: no read to make.
    if !is_describe(node) {
        return Ok(read_node(node, None, None));
    }
    let summary = match summary_ref(node) {
        Some((id, _)) => client.get_content(&id, true)?,
        None => None,
    };
    let document = document_revision(client, node)?;
    Ok(read_node(node, summary.as_ref(), document.as_deref()))
}

/// The current revision of the document `node`'s `okf:source_content_id`
/// names, as the server shows it to this person; `None` when the node
/// names none or the person may not see it.
pub fn document_revision(
    client: &GraphClient,
    node: &Map<String, Value>,
) -> Result<Option<String>, GraphClientError> {
    let Some(doc) = source_doc(node) else {
        return Ok(None);
    };
    Ok(client.document(&doc.entry_id)?.map(|d| d.revision))
}

#[cfg(test)]
#[path = "marks_tests.rs"]
mod tests;
