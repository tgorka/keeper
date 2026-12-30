//! keeper's own Graph view over a domain this device holds (feature
//! `module`): what the node panel, the structure view, the collections
//! outline and the autocomplete show, and the changes a person's edits are.
//!
//! **Offline first.** Every read here is the domain's local replica
//! (`kg_*` rows under the `kg_graph` unit, [`Replica::query`]); nothing
//! asks the server. An edit becomes a [`Change`] here and is kept by the
//! caller in the domain's durable intent queue (`graph.enqueue` through the
//! graph module, so the module's fences apply), and sent by `graph.resume`
//! once the link is up.
//!
//! **Only accepted revisions are named.** An edit's preconditions are the
//! revisions the server accepted: the replica's, or, while an edit this
//! device made is accepted and its rows have not arrived yet, the revision
//! that edit left (a change moves each node or edge it touches by exactly
//! one revision, the protocol's candidate rule: [`Moves`]). Never a
//! revision an edit still waiting would leave: a second edit of something a
//! waiting edit changes is folded into it while that one was never sent
//! (one change, the waiting one withdrawn), and refused while it is being
//! sent ([`SENDING`]), so no change ever goes out on top of another that
//! may still fail.
//!
//! **Pending is never accepted.** An intent waiting in the queue is shown
//! beside the replica's rows (`pending`), never merged into them; once the
//! server resolves it, its outcome is worded here ([`intent_sentence`]) and
//! the replica's rows take over.

mod overlay;
mod plan;
mod store;
mod views;

use keeper_ports::Unit;

use crate::protocol::file_ref;
use crate::protocol::scope::GRAPH_VARIABLE;
use crate::protocol::tag::normalise;

#[path = "../entry_edits/mod.rs"]
pub(crate) mod entry_edits;
pub(crate) use entry_edits::{content_of, Item};
pub use entry_edits::{DocumentFacts, DocumentLink, DocumentReader, DocumentRules, UNCHANGED};
#[cfg(unix)]
#[path = "../export.rs"]
pub(crate) mod export;
#[cfg(unix)]
pub use export::port as bundle;
#[path = "../notes.rs"]
pub(crate) mod notes;
#[path = "../rules.rs"]
pub(crate) mod rules;
#[path = "../source_edits.rs"]
pub(crate) mod source_edits;
#[path = "../topic_edits.rs"]
mod topic_edits;
pub use topic_edits::PLAIN_TAG;
#[path = "../ties.rs"]
pub mod ties;
#[path = "../version_edits.rs"]
pub(crate) mod version_edits;

/// The most nodes the structure view draws; beyond it the view says so.
pub const MAX_STRUCTURE_NODES: usize = 300;
/// The most edges the structure view reads per hop: a hub (a big folder's
/// collection) is never read whole.
const MAX_STRUCTURE_EDGES: usize = 4 * MAX_STRUCTURE_NODES;
/// The most items one answer lists (search, collections, suggestions).
pub const MAX_LIST: usize = 200;
/// The most connections the node panel lists in each direction.
pub const MAX_CONNECTIONS: usize = 100;
/// Ids bound per SQL `IN (…)`.
const CHUNK: usize = 400;
/// How many nodes' properties are read for the keys in use.
const KEY_SAMPLE: usize = 500;

/// Said when the domain's graph rows are not on this device.
pub const NOT_HERE: &str = "This domain's graph is not on this device yet. It arrives with the \
     domain's next sync; until then there is nothing to show or edit.";
/// Said when a node is neither accepted here nor made by an edit waiting.
pub const NO_NODE: &str = "This node is not in the graph on this device.";
/// Said of an edit of something an earlier edit of this device is being
/// sent for: it would be planned on a revision the server has not accepted.
pub const SENDING: &str = "The previous change of this node is still being sent: make this \
     edit once it is saved.";
/// Said after an edit's summary when it stays kept beside an earlier edit
/// of the same node the send driver took meanwhile ([`keep`]): both name
/// the same revisions, so at most one of them is accepted.
pub const BESIDE: &str = "kept on this device. An earlier edit of this node changed while it \
     was being kept, so this edit may come back as changed elsewhere.";
/// Said of an edit joining an earlier one the queue suspended meanwhile:
/// this device's identity in the domain changed, and an edit is never sent
/// under another identity.
pub const ACCOUNT_CHANGED: &str = "This device's account in this domain changed while the edit \
     was being kept: the earlier edit of this node is not sent under it, and this edit was not \
     kept.";
/// Said of an edit made while the server refuses this device: keeping it
/// would lock the domain's graph on this device (a credential fence).
pub const REFUSED_DEVICE: &str = "The server refused this device: the edit was not kept. \
     Edits are kept again once the server accepts this device.";
/// Said of an edit that undoes a waiting one: nothing is left to send.
pub const TAKEN_BACK: &str = "Taken back before it was sent.";

/// The unit holding a domain's graph rows: the one `keeper-files` holds for
/// every domain it opens (a listing's node marks). Holding it again changes
/// nothing; it is never the receipts, history or proposals, which the app
/// follows only for a domain listed for the local socket (DR-17).
#[must_use]
pub fn rows_unit(domain: &str) -> Unit {
    Unit::of(GRAPH_VARIABLE, domain)
}

/// The domain's graph queue file under the module's state directory
/// (`GraphConfig::state`): the one the graph module's `enqueue` and
/// `resume` open, so a reader here reads the same entries.
#[must_use]
pub fn queue_file(state: &std::path::Path, domain: &str) -> std::path::PathBuf {
    state.join(format!("{domain}.graph-queue"))
}

/// `okf:profile_nodes`, beside `okf:profile_version` on the domain's root.
pub(crate) const PROFILE_NODES: &str = "okf:profile_nodes";

/// The properties only the domain's profile tool writes (`okf-profile.json`:
/// "written only by the profile tool"; keeper-hq refuses any other writer).
pub(crate) const PROFILE_MARKERS: [&str; 2] = [file_ref::PROFILE_VERSION, PROFILE_NODES];

/// Why the collection holding a node that stands for a drive's file or
/// folder is not a person's to change here: the drive's path puts it there
/// (its `contains` parent is the server's, from the path).
pub const PARENT_LOCK: &str = "Set by the drive's path.";

/// Said of an edit that would lay the mark of a person's own writing on a node
/// that stands (D-59): nobody can tell what its file held meanwhile.
pub const MARK_REFUSED: &str = "Whether a note was written in keeper is set by keeper alone, \
     with a note you begin there.";

/// The relation a collection holds its members by.
const CONTAINS: &str = "contains";
/// Where a collection's view lives: `okf:extra.keeper.view` (RJ/AD-5).
const EXTRA: &str = "okf:extra";

use overlay::Pending;
pub use overlay::{
    intent_sentence, moves, pending_vm, queue_sentence, should_send, sync_line, waiting, Moves,
    Overlay, Remembered,
};
use plan::{collection_node, connectable, current, editable, update, Current};
pub use plan::{describe, keep, kept, plan, plan_hand_in, plan_tie, plan_version, Joined, Planned};
pub(crate) use store::UpdatedSchema;
use store::{
    at_least, later, latest, number, object, placeholders, plus, quoted, text, EdgeRow, NodeRow,
};
pub use store::{Graph, ReadError};
use views::find;
#[cfg(test)]
pub(crate) use views::node_vm;
pub use views::{
    collections, domain_vm, entry_answer, link_word, neighbourhood, node_answer, suggest,
};
pub(crate) use views::{
    generated_key, kept_key, left_out, like, node_vm_for_inspector, parent_locked,
};
