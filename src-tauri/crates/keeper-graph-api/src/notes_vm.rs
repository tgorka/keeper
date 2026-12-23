//! `graph.notes`' answer: what the map says of a folder's Markdown files, for
//! the index of a person's notes. Data only: every decision is
//! `keeper-graph`'s, read from the domain's local replica.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One page of a folder's files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNotesVm {
    /// Always `true`, as in `graph.find`'s page.
    pub ok: bool,
    /// Stands for everything this is read from: another where any of it moved.
    pub mark: String,
    /// `mark` is the one the caller holds: `notes` is left out.
    pub unchanged: bool,
    /// The folder is on the map, so a file made in it can have a node.
    pub placed: bool,
    pub notes: Vec<GraphNoteVm>,
    /// The next page's `after`, `None` on the last page.
    pub next: Option<String>,
}

/// One live Markdown file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNoteVm {
    /// Its path from the folder asked about.
    pub path: String,
    /// Its entry's id, which a move keeps.
    pub entry: String,
    /// What its newest version holds: `sha256:<hex>`.
    pub content: Option<String>,
    /// When that version was written, in ms since 1970.
    pub changed_ms: Option<i64>,
    /// This device sent it.
    pub here: bool,
    /// `None`: it has no node here.
    pub node: Option<GraphNoteNodeVm>,
}

/// The file's node, with this device's edits still waiting to sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNoteNodeVm {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    /// Canonical texts, sorted.
    pub tags: Vec<String>,
    /// The file's own `created`, as the node keeps it.
    pub created: Option<String>,
    /// An edit of it waits on this device.
    pub waiting: bool,
    /// It came from quick capture.
    pub captured: bool,
    /// The template it was made from: its path in the vault, and its id.
    pub from_template: Option<String>,
    pub from_template_id: Option<String>,
}
