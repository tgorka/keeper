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
//! read rule (`files.resolve`, [`GraphClient::document`]), or what the members
//! of a folder say through the walking read (`graph.neighbours`,
//! [`members_now`]). A document the person may not see, or a member whose
//! words are not all told, leaves the staleness unknown.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::client::{GraphClient, GraphClientError};
use crate::protocol::generated::{
    is_describe, is_from_members, members_digest, source_doc, summary_ref,
};
pub use crate::protocol::generated::{
    is_note, names_content, read_node, revision_text, Reading, SourceDoc,
};
use crate::protocol::walk::{self, WalkNode};

/// The most pages of a folder's members one reading asks for.
const MEMBER_PAGES: usize = 5;
/// The most members one reading asks for by themselves, since the walk cut
/// their descriptions.
const CUT_MEMBERS: usize = 32;
/// The title a walk row has in the place of words it withholds (contract,
/// *What is withheld*).
const WITHHELD: &str = "outside content";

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
        return Ok(read_node(node, None, None, None));
    }
    let summary = match summary_ref(node) {
        Some((id, _)) => client.get_content(&id, true)?,
        None => None,
    };
    let document = document_revision(client, node)?;
    let members = members_now(client, node)?;
    Ok(read_node(
        node,
        summary.as_ref(),
        document.as_deref(),
        members.as_deref(),
    ))
}

/// What the members of the folder `node` say now ([`members_digest`]), as the
/// server's walk tells it; `None` when the node's text was not made from
/// members, and when not all of them can be known: the folder is not active,
/// has more members than are asked for, or has one whose words are withheld.
pub fn members_now(
    client: &GraphClient,
    node: &Map<String, Value>,
) -> Result<Option<String>, GraphClientError> {
    let of = |key: &str| node.get(key).and_then(Value::as_str);
    // The walk answers nothing for a folder that is not active, as for an empty one.
    let (true, Some(id), Some("active")) = (is_from_members(node), of("id"), of("lifecycle"))
    else {
        return Ok(None);
    };
    let (folder, contains) = (walk::Subject::Node(id), ["contains".to_owned()]);
    let most = *walk::NEIGHBOURS_LIMIT.end();
    let mut said: BTreeMap<String, String> = BTreeMap::new();
    let (mut after, mut cut, mut empty) = (None, 0, true);
    for _ in 0..MEMBER_PAGES {
        let out = walk::Direction::Out;
        let page = client.neighbours(folder, out, &contains, after.as_deref(), most)?;
        empty &= page.rows.is_empty();
        for row in &page.rows {
            let member = walk::parse_row(row)
                .map_err(GraphClientError::Unreadable)?
                .node;
            if withheld(&member) {
                return Ok(None);
            }
            let description = if member.cut {
                cut += 1;
                if cut > CUT_MEMBERS {
                    return Ok(None);
                }
                let Some(whole) = client.get_node(&member.id, false)? else {
                    return Ok(None);
                };
                let text = whole.image.get("description").and_then(Value::as_str);
                text.map(str::to_owned)
            } else {
                member.description
            };
            if let Some(description) = description {
                said.insert(member.id, description);
            }
        }
        after = page.after;
        if after.is_none() {
            // Archived since it was read, it would look like one without members.
            if empty && client.get_node(id, false)?.is_none() {
                return Ok(None);
            }
            let said = said.iter().map(|(id, text)| (id.as_str(), text.as_str()));
            return Ok(Some(members_digest(said)));
        }
    }
    Ok(None)
}

/// Whether the walk told no words of `member`, so that it may have a
/// description all the same.
fn withheld(member: &WalkNode) -> bool {
    member.description.is_none() && member.title.as_deref() == Some(WITHHELD)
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
