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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::OnceLock;

use keeper_graph_api::{
    GraphCollectionItemVm, GraphCollectionsVm, GraphConnectionVm, GraphDomainVm, GraphEditResultVm,
    GraphEditVm, GraphFileVm, GraphFiledVm, GraphIntentVm, GraphNeighbourhoodVm, GraphNodeAnswerVm,
    GraphNodeRefVm, GraphNodeVm, GraphPendingVm, GraphPropertyVm, GraphRiverPriority,
    GraphStoneMode, GraphStructureEdgeVm, GraphStructureNodeVm, GraphSuggestField,
    GraphSuggestionsVm, GraphSyncLineVm, GraphTagSuggestionVm, GraphTagVm, GraphTargetVm,
    GraphValueInput, GraphValueKind, GraphVersionEditVm,
};
use keeper_ports::outside::{self, Among, MARK};
use keeper_ports::{LinkState, Replica, ReplicaError, Unit};
use keeper_runtime_api::Reply;
use keeper_settings_api::connections::both_ways;
use serde_json::{json, Map, Value};

use crate::annotation::resource_node;
use crate::protocol::change::{Change, ChangeOp, NodeFields};
use crate::protocol::file_ref::{self, EntryKind, SUMMARY};
use crate::protocol::generated::{read_node, revision_text, GENERATED_TITLE};
use crate::protocol::okf::{Sender, PRIORITY, VERSIONS, WRITTEN};
use crate::protocol::scope::GRAPH_VARIABLE;
use crate::protocol::tag::normalise;
use crate::protocol::value::{property_key, RESERVED_MEMBERS};
use crate::protocol::vocabulary::{stored_edge_type, stored_node_kind, RESERVED_RELATIONS};
use crate::protocol::walk::GeneratedField;
use crate::protocol::{is_ulid, Refusal};
use crate::queue::{Intent, State, Written};

#[path = "entry_edits.rs"]
pub(crate) mod entry_edits;
pub(crate) use entry_edits::{content_of, Item};
pub use entry_edits::{DocumentFacts, DocumentLink, DocumentReader, DocumentRules, UNCHANGED};
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "export.rs"]
pub(crate) mod export;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use export::port as bundle;
#[path = "notes.rs"]
pub(crate) mod notes;
#[path = "rules.rs"]
pub(crate) mod rules;
#[path = "source_edits.rs"]
pub(crate) mod source_edits;
#[path = "topic_edits.rs"]
mod topic_edits;
pub use topic_edits::PLAIN_TAG;
#[path = "ties.rs"]
pub mod ties;
#[path = "version_edits.rs"]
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

// ── rows ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
struct NodeRow {
    id: String,
    kind: String,
    title: String,
    description: Option<String>,
    description_source_id: Option<String>,
    properties: Map<String, Value>,
    lifecycle: String,
    merged_into: Option<String>,
    revision: String,
    lifecycle_revision: String,
    /// Only an edit waiting to sync creates it.
    pending: bool,
}

impl NodeRow {
    fn of(row: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            id: text(row, "id")?,
            kind: text(row, "kind")?,
            title: text(row, "title").unwrap_or_default(),
            description: text(row, "description"),
            description_source_id: text(row, "description_source_id"),
            properties: object(row.get("properties")),
            lifecycle: text(row, "lifecycle").unwrap_or_else(|| "active".to_owned()),
            merged_into: text(row, "merged_into_id"),
            revision: row.get("revision").and_then(revision_text)?,
            lifecycle_revision: row
                .get("lifecycle_revision")
                .and_then(revision_text)
                .unwrap_or_else(|| "1".to_owned()),
            pending: false,
        })
    }

    fn active(&self) -> bool {
        self.lifecycle == "active" && self.merged_into.is_none()
    }

    fn reference(&self) -> GraphNodeRefVm {
        GraphNodeRefVm {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            lifecycle: self.lifecycle.clone(),
            pending: self.pending,
        }
    }

    fn image(&self) -> Map<String, Value> {
        let mut image = Map::new();
        image.insert("id".into(), json!(self.id));
        image.insert("title".into(), json!(self.title));
        image.insert("description".into(), json!(self.description));
        image.insert(
            "description_source_id".into(),
            json!(self.description_source_id),
        );
        image.insert("properties".into(), Value::Object(self.properties.clone()));
        image
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EdgeRow {
    id: String,
    from: String,
    to: String,
    relation: String,
    lifecycle: String,
    revision: String,
    pending: bool,
}

impl EdgeRow {
    fn of(row: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            id: text(row, "id")?,
            from: text(row, "from_id")?,
            to: text(row, "to_id")?,
            relation: text(row, "type")?,
            lifecycle: text(row, "lifecycle").unwrap_or_else(|| "active".to_owned()),
            revision: row.get("revision").and_then(revision_text)?,
            pending: false,
        })
    }
}

fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(row: &Map<String, Value>, key: &str) -> u32 {
    row.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

/// A JSON column: an object, or text holding one.
fn object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn absent_table(error: &ReplicaError) -> bool {
    error.to_string().contains("no such table")
}

/// `revision` moved on by `by` changes.
fn plus(revision: &str, by: usize) -> Option<String> {
    let base: u128 = revision.parse().ok()?;
    Some((base + u128::try_from(by).ok()?).to_string())
}

/// Whether decimal revision `at` is at or past `revision`.
fn at_least(at: &str, revision: &str) -> bool {
    let (at, revision) = (at.trim_start_matches('0'), revision.trim_start_matches('0'));
    (at.len(), at) >= (revision.len(), revision)
}

/// The later of decimal revisions `a` and `b`.
fn later<'r>(a: &'r str, b: &'r str) -> &'r str {
    if at_least(a, b) {
        a
    } else {
        b
    }
}

/// The later of the replica's revision and one an accepted edit left.
fn latest(replica: &str, accepted: Option<&str>) -> String {
    accepted
        .map_or(replica, |accepted| later(replica, accepted))
        .to_owned()
}

fn quoted(text: &str) -> String {
    format!("“{text}”")
}

/// One domain's graph rows on this device.
pub struct Graph<'a> {
    replica: &'a dyn Replica,
    domain: &'a str,
    documents: Option<DocumentReader>,
    /// An `archive_tree` lets go of the folders the drive no longer has.
    freeing: bool,
    /// The person at keeper's own window, as the mark's rule asks for them
    /// ([`admits_mark`](crate::protocol::okf::admits_mark)); without them no
    /// node is marked.
    person: Option<Sender>,
    /// What the drive holds of the item an edit files or takes back.
    item: Option<entry_edits::Item>,
    /// Whether the domain takes the address of a place in a program (D-93).
    programs: bool,
    /// The nodes of texts from outside, once they were asked for.
    outside: OnceLock<Vec<String>>,
}

/// Why a read could not be made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// The domain's graph rows are not on this device.
    #[error("{NOT_HERE}")]
    NotHere,
    #[error("this domain's graph could not be read here: {0}")]
    Replica(String),
}

impl ReadError {
    fn sentence(&self) -> String {
        self.to_string()
    }
}

type Rows = Vec<Map<String, Value>>;

/// A page of a node's edges, and its outgoing and incoming counts when
/// either direction has more than the page.
type Page = (Vec<EdgeRow>, Option<(u32, u32)>);

impl<'a> Graph<'a> {
    #[must_use]
    pub fn new(replica: &'a dyn Replica, domain: &'a str) -> Self {
        Self {
            replica,
            domain,
            documents: None,
            freeing: false,
            person: None,
            item: None,
            programs: false,
            outside: OnceLock::new(),
        }
    }

    /// The nodes that were made of a text from outside (D-95): it stands beside
    /// the file it is another version of until a person chooses one, and a person
    /// sees the two as one. As the drive has them when they are first asked for.
    pub(crate) fn texts_from_outside(&self) -> &[String] {
        self.outside.get_or_init(|| {
            self.nodes_of_outside().unwrap_or_else(|error| {
                tracing::debug!(domain = self.domain, %error, "graph: the texts from outside");
                Vec::new()
            })
        })
    }

    fn nodes_of_outside(&self) -> Result<Vec<String>, ReplicaError> {
        let kept = outside::folders(self.replica, both_ways)?;
        if kept.is_empty() {
            return Ok(Vec::new());
        }
        // By the files that have a node: far fewer than the drive's.
        let named = self.replica.query(
            &format!(
                "SELECT r.node_id AS node, f.id AS entry FROM kg_file_refs r \
                 CROSS JOIN files_entries f ON f.id = r.entry_id \
                 WHERE r.graph = ?1 AND f.lifecycle = 'live' AND instr(f.name, '{MARK}') > 0"
            ),
            &[json!(self.domain)],
        );
        let named = match named {
            Err(error) if absent_table(&error) => return Ok(Vec::new()),
            named => named?,
        };
        let entries: Vec<String> = named.iter().filter_map(|row| text(row, "entry")).collect();
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let among = Among::Files(&entries);
        let texts = outside::beside(self.replica, self.domain, &kept, among)?;
        let is_text = |entry: &str| texts.iter().any(|one| one.text == entry);
        let of_texts = named
            .iter()
            .filter(|row| text(row, "entry").is_some_and(|entry| is_text(&entry)));
        Ok(of_texts.filter_map(|row| text(row, "node")).collect())
    }

    /// With what the drive holds of the item an edit files or takes back.
    #[must_use]
    pub(crate) fn with_item(mut self, item: Option<entry_edits::Item>) -> Self {
        self.item = item;
        self
    }

    /// With the person whose own edit this is, made at keeper's own window: a
    /// note they begin there may be marked as theirs.
    #[must_use]
    pub fn by(mut self, person: Option<Sender>) -> Self {
        self.person = person;
        self
    }

    /// With `programs`, a new node may have the address of a place in a
    /// program: the domain's server says that it takes one (D-93).
    #[must_use]
    pub fn taking_programs(mut self, programs: bool) -> Self {
        self.programs = programs;
        self
    }

    /// With `freeing`, an `archive_tree` is planned as the change that lets
    /// go of the deleted folders its collections stand for, and nothing else.
    #[must_use]
    pub fn freeing(mut self, freeing: bool) -> Self {
        self.freeing = freeing;
        self
    }

    /// With `documents`, what a Markdown document's text says of itself: the
    /// composition root's, where the OKF reader is linked.
    #[must_use]
    pub fn reading(mut self, documents: Option<DocumentReader>) -> Self {
        self.documents = documents;
        self
    }

    pub(crate) fn query(&self, sql: &str, params: &[Value]) -> Result<Rows, ReadError> {
        match self.replica.query(sql, params) {
            Ok(rows) => Ok(rows),
            Err(error) if absent_table(&error) => Err(ReadError::NotHere),
            Err(error) => Err(ReadError::Replica(error.to_string())),
        }
    }

    /// Whether this device holds the domain's graph rows: the server
    /// granted the `kg_graph` unit for it and it was pulled, or rows of it
    /// are here (a unit revoked since leaves none: the replica purges them).
    #[must_use]
    pub fn ready(&self) -> bool {
        self.whole()
            || self
                .query(
                    "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 LIMIT 1",
                    &[json!(self.domain)],
                )
                .is_ok_and(|rows| !rows.is_empty())
    }

    /// Whether every graph row of the domain is here: its unit was granted and
    /// its first pull is over. Some rows can be here before that.
    pub(crate) fn whole(&self) -> bool {
        self.replica
            .granted("kg_nodes", GRAPH_VARIABLE)
            .is_ok_and(|granted| granted.iter().any(|d| d == self.domain))
    }

    const NODE_COLUMNS: &'static str = "id, kind, title, description, description_source_id, \
         properties, lifecycle, merged_into_id, revision, lifecycle_revision";

    fn node(&self, id: &str) -> Result<Option<NodeRow>, ReadError> {
        let sql = format!(
            "SELECT {} FROM kg_nodes WHERE graph = ?1 AND id = ?2",
            Self::NODE_COLUMNS
        );
        Ok(self
            .query(&sql, &[json!(self.domain), json!(id)])?
            .first()
            .and_then(NodeRow::of))
    }

    fn nodes(&self, ids: &[String]) -> Result<BTreeMap<String, NodeRow>, ReadError> {
        let mut out = BTreeMap::new();
        for chunk in ids.chunks(CHUNK) {
            let sql = format!(
                "SELECT {} FROM kg_nodes WHERE graph = ?1 AND id IN ({})",
                Self::NODE_COLUMNS,
                placeholders(chunk.len())
            );
            let mut params = vec![json!(self.domain)];
            params.extend(chunk.iter().map(|id| json!(id)));
            for row in self.query(&sql, &params)? {
                if let Some(node) = NodeRow::of(&row) {
                    out.insert(node.id.clone(), node);
                }
            }
        }
        Ok(out)
    }

    fn edge(&self, id: &str) -> Result<Option<EdgeRow>, ReadError> {
        Ok(self
            .query(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ?1 AND id = ?2",
                &[json!(self.domain), json!(id)],
            )?
            .first()
            .and_then(EdgeRow::of))
    }

    /// The active edges touching any of `ids`, at most `limit`; `true`
    /// when more are there (a hub is never read whole).
    fn edges_of(&self, ids: &[String], limit: usize) -> Result<(Vec<EdgeRow>, bool), ReadError> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for chunk in ids.chunks(CHUNK / 2) {
            let list = placeholders(chunk.len());
            let sql = format!(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ? AND (from_id IN ({list}) OR to_id IN ({list})) \
                 AND lifecycle = 'active' ORDER BY type, id LIMIT ?"
            );
            let room = limit + 1 - out.len();
            let mut params = vec![json!(self.domain)];
            params.extend(chunk.iter().map(|id| json!(id)));
            params.extend(chunk.iter().map(|id| json!(id)));
            params.push(json!(i64::try_from(room).unwrap_or(i64::MAX)));
            for row in self.query(&sql, &params)? {
                if let Some(edge) = EdgeRow::of(&row) {
                    if seen.insert(edge.id.clone()) {
                        out.push(edge);
                    }
                }
            }
            if out.len() > limit {
                out.truncate(limit);
                return Ok((out, true));
            }
        }
        Ok((out, false))
    }

    /// Whether an active `relation` edge from `from` to `to` is accepted.
    fn edge_between(&self, from: &str, to: &str, relation: &str) -> Result<bool, ReadError> {
        Ok(!self
            .query(
                "SELECT 1 AS one FROM kg_edges WHERE graph = ?1 AND from_id = ?2 AND to_id = ?3 \
                 AND type = ?4 AND lifecycle = 'active' LIMIT 1",
                &[json!(self.domain), json!(from), json!(to), json!(relation)],
            )?
            .is_empty())
    }

    /// `id`'s edges, archived ones too: at most `limit` in each direction,
    /// active ones first, and how many there are in each when either has
    /// more.
    fn connections(&self, id: &str, limit: usize) -> Result<Page, ReadError> {
        let fetch = i64::try_from(limit + 1).unwrap_or(i64::MAX);
        let mut out = Vec::new();
        let mut more = false;
        for column in ["from_id", "to_id"] {
            let sql = format!(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ?1 AND {column} = ?2 \
                 ORDER BY CASE WHEN lifecycle = 'active' THEN 0 ELSE 1 END, type, id LIMIT ?3"
            );
            let mut rows: Vec<EdgeRow> = self
                .query(&sql, &[json!(self.domain), json!(id), json!(fetch)])?
                .iter()
                .filter_map(EdgeRow::of)
                .collect();
            if rows.len() > limit {
                rows.truncate(limit);
                more = true;
            }
            // A loop is both outgoing and incoming: listed once.
            rows.retain(|edge| !out.iter().any(|e: &EdgeRow| e.id == edge.id));
            out.extend(rows);
        }
        if !more {
            return Ok((out, None));
        }
        let count = |column: &str| -> Result<u32, ReadError> {
            let sql =
                format!("SELECT COUNT(*) AS n FROM kg_edges WHERE graph = ?1 AND {column} = ?2");
            Ok(self
                .query(&sql, &[json!(self.domain), json!(id)])?
                .first()
                .map_or(0, |row| number(row, "n")))
        };
        Ok((out, Some((count("from_id")?, count("to_id")?))))
    }

    /// The canonical texts and labels of `id`'s tags.
    fn tags_of(&self, id: &str) -> Result<Vec<(String, Option<String>)>, ReadError> {
        Ok(self
            .query(
                "SELECT t.text AS text, t.label AS label FROM kg_node_tags nt \
                 JOIN kg_tags t ON t.id = nt.tag_id \
                 WHERE nt.graph = ?1 AND nt.node_id = ?2 ORDER BY t.text",
                &[json!(self.domain), json!(id)],
            )?
            .iter()
            .filter_map(|row| Some((text(row, "text")?, text(row, "label"))))
            .collect())
    }

    /// The entries `id` stands for (a page of them).
    fn entries_of(&self, id: &str) -> Result<Vec<String>, ReadError> {
        Ok(self
            .query(
                "SELECT entry_id FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2 \
                 ORDER BY entry_id LIMIT ?3",
                &[json!(self.domain), json!(id), json!(MAX_LIST)],
            )?
            .iter()
            .filter_map(|row| text(row, "entry_id"))
            .collect())
    }

    /// Whether the replica's rows hold what `moves` left: every node and edge
    /// at or past its revision.
    #[must_use]
    pub fn holds(&self, moves: &Moves) -> bool {
        moves.nodes.iter().all(|(id, revision)| {
            matches!(self.node(id), Ok(Some(n)) if at_least(&n.revision, revision))
        }) && moves.lifecycles.iter().all(|(id, revision)| {
            matches!(self.node(id), Ok(Some(n)) if at_least(&n.lifecycle_revision, revision))
        }) && moves.edges.iter().all(|(id, revision)| {
            matches!(self.edge(id), Ok(Some(e)) if at_least(&e.revision, revision))
        }) && moves.contents.iter().all(|(id, revision)| {
            matches!(self.content_revision(id), Ok(Some(at)) if at_least(&at, revision))
        })
    }

    /// The revision of content `id`.
    fn content_revision(&self, id: &str) -> Result<Option<String>, ReadError> {
        let sql = "SELECT revision FROM kg_contents WHERE graph = ?1 AND id = ?2";
        let rows = self.query(sql, &[json!(self.domain), json!(id)])?;
        Ok(rows
            .first()
            .and_then(|row| row.get("revision"))
            .and_then(revision_text))
    }

    /// The node standing for entry `entry_id`, if any.
    fn node_of_entry(&self, entry_id: &str) -> Result<Option<String>, ReadError> {
        Ok(self
            .query(
                "SELECT node_id FROM kg_file_refs WHERE graph = ?1 AND entry_id = ?2",
                &[json!(self.domain), json!(entry_id)],
            )?
            .first()
            .and_then(|row| text(row, "node_id")))
    }
}

// ── this device's edits waiting to sync ────────────────────────────────

/// What a change moves, by the protocol's candidate rule (a change moves
/// each node or edge it touches by exactly one revision; an archive or
/// unarchive moves the node's lifecycle revision too; a created node or
/// edge starts at 1; an edge operation never moves its ends).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moves {
    /// Each node whose revision it moves, with the revision it leaves.
    pub nodes: BTreeMap<String, String>,
    /// Each node whose lifecycle revision it moves, with the one it leaves.
    pub lifecycles: BTreeMap<String, String>,
    /// Each edge it moves or creates, with the revision it leaves.
    pub edges: BTreeMap<String, String>,
    /// Each content it writes, with the revision it leaves.
    pub contents: BTreeMap<String, String>,
    /// The nodes whose lifecycle revision it names (an edge's ends).
    pub ends: BTreeSet<String>,
    /// Every node it names.
    pub named: BTreeSet<String>,
}

impl Moves {
    /// Whether `later`, sent after this change, names a revision this one
    /// moves: it would be right only if this one is accepted.
    #[must_use]
    pub fn under(&self, later: &Moves) -> bool {
        later.nodes.keys().any(|id| self.nodes.contains_key(id))
            || later.ends.iter().any(|id| self.lifecycles.contains_key(id))
            || later.edges.keys().any(|id| self.edges.contains_key(id))
            || later
                .contents
                .keys()
                .any(|id| self.contents.contains_key(id))
    }
}

fn moved_node(moves: &mut Moves, id: &str, expected: &str) {
    moves.named.insert(id.to_owned());
    if let Some(after) = plus(expected, 1) {
        moves.nodes.entry(id.to_owned()).or_insert(after);
    }
}

/// What `ops` move; an archived or restored node's lifecycle revision is
/// `lifecycle`'s (the one accepted), an existing edge's ends `graph`'s.
#[must_use]
pub fn moves(
    graph: &Graph<'_>,
    ops: &[ChangeOp],
    lifecycle: &dyn Fn(&str) -> Option<String>,
) -> Moves {
    let mut moves = Moves::default();
    for op in ops {
        match op {
            ChangeOp::CreateNode { id, .. } => {
                moves.nodes.insert(id.clone(), "1".to_owned());
                moves.lifecycles.insert(id.clone(), "1".to_owned());
                moves.named.insert(id.clone());
            }
            ChangeOp::UpdateNode {
                id,
                expected_revision,
                ..
            }
            | ChangeOp::VerifyAssertion {
                id,
                expected_revision,
                ..
            } => moved_node(&mut moves, id, expected_revision),
            ChangeOp::ArchiveNode {
                id,
                expected_revision,
            }
            | ChangeOp::UnarchiveNode {
                id,
                expected_revision,
            } => {
                moved_node(&mut moves, id, expected_revision);
                if let Some(after) = lifecycle(id).and_then(|l| plus(&l, 1)) {
                    moves.lifecycles.insert(id.clone(), after);
                }
            }
            ChangeOp::CreateEdge {
                id,
                from_id,
                to_id,
                from_lifecycle_revision,
                to_lifecycle_revision,
                ..
            } => {
                moves.edges.insert(id.clone(), "1".to_owned());
                for (end, named) in [
                    (from_id, from_lifecycle_revision),
                    (to_id, to_lifecycle_revision),
                ] {
                    moves.named.insert(end.clone());
                    if named.is_some() {
                        moves.ends.insert(end.clone());
                    }
                }
            }
            ChangeOp::UpdateEdge {
                id,
                expected_revision,
                ..
            }
            | ChangeOp::ArchiveEdge {
                id,
                expected_revision,
                ..
            }
            | ChangeOp::UnarchiveEdge {
                id,
                expected_revision,
                ..
            } => {
                if let Some(after) = plus(expected_revision, 1) {
                    moves.edges.insert(id.clone(), after);
                }
                if let Ok(Some(edge)) = graph.edge(id) {
                    moves.ends.insert(edge.from.clone());
                    moves.ends.insert(edge.to.clone());
                    moves.named.insert(edge.from);
                    moves.named.insert(edge.to);
                }
            }
            // A tag operation moves its node (once a change), named by the
            // revision it names, or created earlier in the change.
            ChangeOp::AddTag {
                node_id,
                expected_revision,
                ..
            }
            | ChangeOp::RemoveTag {
                node_id,
                expected_revision,
                ..
            } => match expected_revision {
                Some(expected) => moved_node(&mut moves, node_id, expected),
                None => {
                    moves.named.insert(node_id.clone());
                }
            },
            ChangeOp::CreateContent {
                id, owner_node_id, ..
            } => {
                moves.contents.insert(id.clone(), "1".to_owned());
                moves.named.insert(owner_node_id.clone());
            }
            ChangeOp::UpdateContent {
                id,
                owner_node_id,
                expected_revision,
                ..
            } => {
                if let Some(after) = plus(expected_revision, 1) {
                    moves.contents.insert(id.clone(), after);
                }
                moves.named.insert(owner_node_id.clone());
            }
            ChangeOp::MergeNodes {
                target_id,
                target_revision,
                absorbed,
                edges,
            } => {
                moved_node(&mut moves, target_id, target_revision);
                for absorbed in absorbed {
                    moved_node(&mut moves, &absorbed.id, &absorbed.expected_revision);
                    if let Some(after) = lifecycle(&absorbed.id).and_then(|l| plus(&l, 1)) {
                        moves.lifecycles.insert(absorbed.id.clone(), after);
                    }
                }
                for edge in edges {
                    if let Some(after) = plus(&edge.expected_revision, 1) {
                        moves.edges.insert(edge.id.clone(), after);
                    }
                }
            }
        }
    }
    moves
}

/// What this run keeps of an edit after the queue deleted its payload (a
/// resolved edit keeps only its outcome there): its summary and what it
/// moves, which name the revisions the server holds once it is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remembered {
    pub summary: String,
    pub moves: Moves,
}

struct Pending {
    intent: Intent,
    change: Option<Change>,
    moves: Moves,
    summary: Option<String>,
    /// This run remembers it already.
    remembered: bool,
}

/// Whether the queue still has to send or resolve an entry in `state`.
#[must_use]
pub fn waiting(state: State) -> bool {
    matches!(
        state,
        State::AwaitingApproval
            | State::Queued
            | State::Submitting
            | State::PendingVisibility
            | State::Unresolved
    )
}

/// This device's edits of one domain, beside the replica's rows.
pub struct Overlay {
    pending: Vec<Pending>,
    /// Why the queue could not be read: nothing is shown as waiting, and
    /// nothing is planned over it.
    pub unreadable: Option<String>,
}

impl Overlay {
    /// No edit waiting.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            pending: Vec::new(),
            unreadable: None,
        }
    }

    /// The queue could not be read, for the reason `sentence` says.
    #[must_use]
    pub fn unreadable(sentence: String) -> Self {
        Self {
            pending: Vec::new(),
            unreadable: Some(sentence),
        }
    }

    /// `intents` (the domain queue's person entries, oldest first) over
    /// `graph`, with what `remembered` keeps of edits made in this run.
    #[must_use]
    pub fn new(
        graph: &Graph<'_>,
        intents: Vec<Intent>,
        remembered: &BTreeMap<String, Remembered>,
    ) -> Self {
        // The lifecycle revision an archive waiting to sync names: the
        // replica's, or one an accepted edit of this run left.
        let lifecycle = |id: &str| -> Option<String> {
            let replica = graph.node(id).ok().flatten()?.lifecycle_revision;
            let accepted = intents
                .iter()
                .filter(|i| i.state == State::Accepted)
                .filter_map(|i| remembered.get(&i.request_id)?.moves.lifecycles.get(id))
                .fold(None, |best: Option<&str>, r| {
                    Some(best.map_or(r.as_str(), |b| later(b, r)))
                });
            Some(latest(&replica, accepted))
        };
        let pending = intents
            .iter()
            .map(|intent| {
                let change = intent
                    .payload
                    .as_ref()
                    .and_then(|payload| crate::protocol::change::parse(payload, normalise).ok());
                let kept = remembered.get(&intent.request_id);
                let (moves, summary) = match (&change, kept) {
                    (_, Some(kept)) => (kept.moves.clone(), Some(kept.summary.clone())),
                    (Some(change), None) => (
                        moves(graph, change.ops(), &lifecycle),
                        Some(describe(graph, change)),
                    ),
                    (None, None) => (Moves::default(), None),
                };
                Pending {
                    intent: intent.clone(),
                    change,
                    moves,
                    summary,
                    remembered: kept.is_some(),
                }
            })
            .collect();
        Self {
            pending,
            unreadable: None,
        }
    }

    /// The value of property `key` of node `id` the latest waiting edit
    /// never sent sets (`Some(None)`: it removes it), if one does.
    pub(crate) fn waiting_property(&self, id: &str, key: &str) -> Option<Option<Value>> {
        let mut found = None;
        for pending in self
            .pending
            .iter()
            .filter(|p| waiting(p.intent.state) && p.intent.state.never_sent())
        {
            let Some(change) = &pending.change else {
                continue;
            };
            for op in change.ops() {
                match op {
                    ChangeOp::CreateNode {
                        id: made,
                        properties,
                        ..
                    } if made == id => found = Some(properties.get(key).cloned()),
                    ChangeOp::UpdateNode {
                        id: updated,
                        set_properties,
                        remove_properties,
                        ..
                    } if updated == id => {
                        if let Some(value) = set_properties.get(key) {
                            found = Some(Some(value.clone()));
                        } else if remove_properties.iter().any(|k| k == key) {
                            found = Some(None);
                        }
                    }
                    _ => {}
                }
            }
        }
        found
    }

    /// `node` as the edits waiting to sync, never sent, leave it, and the tags
    /// they leave of `tags`: what an edit of a document saved twice offline
    /// compares with, since it joins those edits.
    fn waited(&self, node: NodeRow, tags: &mut BTreeSet<String>) -> NodeRow {
        let changes = self.pending.iter();
        let changes = changes.filter(|p| waiting(p.intent.state) && p.intent.state.never_sent());
        left(changes.filter_map(|p| p.change.as_ref()), node, tags)
    }

    /// `node` and `tags` as every edit waiting to sync leaves them, sent or
    /// not: what a person is shown as set.
    fn shown_as(&self, node: NodeRow, tags: &mut BTreeSet<String>) -> NodeRow {
        left(self.open_changes(), node, tags)
    }

    /// The edges an edit waiting to sync archives.
    fn archived_edges(&self) -> BTreeSet<&str> {
        self.open_changes()
            .flat_map(Change::ops)
            .filter_map(|op| match op {
                ChangeOp::ArchiveEdge { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    /// The edges an edit waiting to sync takes up again.
    fn restored_edges(&self) -> BTreeSet<&str> {
        self.open_changes()
            .flat_map(Change::ops)
            .filter_map(|op| match op {
                ChangeOp::UnarchiveEdge { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    fn open_changes(&self) -> impl Iterator<Item = &Change> {
        self.pending
            .iter()
            .filter(|p| waiting(p.intent.state))
            .filter_map(|p| p.change.as_ref())
    }

    /// The latest revision of `id` (in `of`'s map) an accepted edit of
    /// this device left: the server holds it even while the replica's
    /// rows have not arrived. Never one an edit still waiting would leave.
    fn accepted(&self, of: impl Fn(&Moves) -> &BTreeMap<String, String>, id: &str) -> Option<&str> {
        self.pending
            .iter()
            .filter(|p| p.intent.state == State::Accepted)
            .filter_map(|p| of(&p.moves).get(id))
            .fold(None, |best: Option<&str>, r| {
                Some(best.map_or(r.as_str(), |b| later(b, r)))
            })
    }

    /// The nodes only an edit waiting to sync creates.
    fn created_nodes(&self) -> Vec<NodeRow> {
        let mut out = Vec::new();
        for change in self.open_changes() {
            for op in change.ops() {
                if let ChangeOp::CreateNode {
                    id,
                    kind,
                    title,
                    description,
                    properties,
                } = op
                {
                    out.push(NodeRow {
                        id: id.clone(),
                        kind: kind.clone(),
                        title: title.clone(),
                        description: description.clone(),
                        description_source_id: None,
                        properties: properties.clone(),
                        lifecycle: "active".to_owned(),
                        merged_into: None,
                        revision: "1".to_owned(),
                        lifecycle_revision: "1".to_owned(),
                        pending: true,
                    });
                }
            }
        }
        out
    }

    fn created_node(&self, id: &str) -> Option<NodeRow> {
        self.created_nodes().into_iter().find(|node| node.id == id)
    }

    /// The edges only an edit waiting to sync creates.
    fn created_edges(&self) -> Vec<EdgeRow> {
        let mut out = Vec::new();
        for change in self.open_changes() {
            for op in change.ops() {
                if let ChangeOp::CreateEdge {
                    id,
                    from_id,
                    to_id,
                    edge_type,
                    ..
                } = op
                {
                    out.push(EdgeRow {
                        id: id.clone(),
                        from: from_id.clone(),
                        to: to_id.clone(),
                        relation: edge_type.clone(),
                        lifecycle: "active".to_owned(),
                        revision: "1".to_owned(),
                        pending: true,
                    });
                }
            }
        }
        out
    }

    /// Whether an edit waiting to sync archives node `id`: no connection
    /// to it may be made or restored meanwhile (the change joining it would
    /// leave an active edge at an archived node, which the server refuses).
    fn archiving(&self, id: &str) -> bool {
        self.open_changes().any(|change| {
            change.ops().iter().any(
                |op| matches!(op, ChangeOp::ArchiveNode { id: archived, .. } if archived == id),
            )
        })
    }

    /// Whether an edit of node `id` is being sent: what it leaves is not known
    /// yet, so nothing is planned from it.
    fn sending(&self, id: &str) -> bool {
        self.pending.iter().any(|p| {
            waiting(p.intent.state)
                && !p.intent.state.never_sent()
                && p.moves.nodes.contains_key(id)
        })
    }

    /// Each open edit's ops, with the canonical tag of a tag op.
    fn open_ops(&self) -> Vec<(&ChangeOp, Option<&str>)> {
        self.open_changes()
            .flat_map(|change| {
                change
                    .ops()
                    .iter()
                    .enumerate()
                    .map(move |(i, op)| (op, change.canonical_tag(i)))
            })
            .collect()
    }

    /// The intents a person sees: every one but a withdrawn one (an edit
    /// another kept change holds, [`keep`]), oldest first.
    fn shown(&self) -> impl Iterator<Item = &Pending> {
        self.pending
            .iter()
            .filter(|p| p.intent.state != State::Withdrawn)
    }

    /// The intents naming node `id`, oldest first.
    fn intents_of(&self, id: &str) -> Vec<GraphIntentVm> {
        self.shown()
            .filter(|p| p.moves.named.contains(id))
            .map(intent_vm)
            .collect()
    }

    /// Every intent shown, oldest first.
    #[must_use]
    pub fn intents(&self) -> Vec<GraphIntentVm> {
        self.shown().map(intent_vm).collect()
    }

    /// How many edits still wait to reach the server.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.pending
            .iter()
            .filter(|p| waiting(p.intent.state))
            .count()
    }

    /// The entries whose record may be acknowledged: the accepted edits
    /// whose rows `graph` now holds (every node and edge they moved at or
    /// past the revision they left; one whose moves this run never learned,
    /// too: the replica's rows have taken over), and the withdrawn ones
    /// (held by another change kept since).
    #[must_use]
    pub fn settled(&self, graph: &Graph<'_>) -> Vec<String> {
        self.pending
            .iter()
            .filter(|p| match p.intent.state {
                State::Accepted => graph.holds(&p.moves),
                State::Withdrawn => true,
                _ => false,
            })
            .map(|p| p.intent.request_id.clone())
            .collect()
    }

    /// The waiting edits this run does not remember yet (kept before a
    /// restart, or over the socket), with what they move: remembered, their
    /// accepted revisions outlive the payload the queue deletes.
    #[must_use]
    pub fn learned(&self) -> Vec<(String, Remembered)> {
        self.pending
            .iter()
            .filter(|p| !p.remembered && waiting(p.intent.state))
            .filter_map(|p| {
                Some((
                    p.intent.request_id.clone(),
                    Remembered {
                        summary: p.summary.clone()?,
                        moves: p.moves.clone(),
                    },
                ))
            })
            .collect()
    }
}

/// `node` as `changes` leave it, and the tags they leave of `tags`.
fn left<'c>(
    changes: impl Iterator<Item = &'c Change>,
    mut node: NodeRow,
    tags: &mut BTreeSet<String>,
) -> NodeRow {
    for op in changes.flat_map(Change::ops) {
        match op {
            ChangeOp::UpdateNode {
                id,
                set,
                set_properties,
                remove_properties,
                ..
            } if *id == node.id => {
                if let Some(title) = &set.title {
                    node.title.clone_from(title);
                }
                if let Some(description) = &set.description {
                    node.description.clone_from(description);
                    node.description_source_id = None;
                }
                node.properties.extend(set_properties.clone());
                for key in remove_properties {
                    node.properties.remove(key);
                }
            }
            ChangeOp::CreateNode {
                id,
                title,
                description,
                properties,
                ..
            } if *id == node.id => {
                node.title.clone_from(title);
                node.description.clone_from(description);
                node.properties.clone_from(properties);
            }
            ChangeOp::AddTag { node_id, tag, .. } if *node_id == node.id => {
                tags.extend(normalise(tag));
            }
            ChangeOp::RemoveTag { node_id, tag, .. } if *node_id == node.id => {
                if let Some(tag) = normalise(tag) {
                    tags.remove(&tag);
                }
            }
            _ => {}
        }
    }
    node
}

fn intent_vm(pending: &Pending) -> GraphIntentVm {
    let (tone, sentence) =
        intent_sentence(pending.intent.state, pending.intent.outcome_code.as_deref());
    GraphIntentVm {
        request_id: pending.intent.request_id.clone(),
        summary: pending.summary.clone(),
        state: pending.intent.state.as_str().to_owned(),
        resolved: !waiting(pending.intent.state),
        tone: tone.to_owned(),
        sentence,
        nodes: pending.moves.named.iter().cloned().collect(),
    }
}

/// What an entry of the queue in `state` (with outcome `code`) tells a
/// person: its tone (`waiting`, `saved`, `proposed`, `conflict`, `refused`)
/// and its sentence.
#[must_use]
pub fn intent_sentence(state: State, code: Option<&str>) -> (&'static str, String) {
    let (tone, sentence): (&str, &str) = match state {
        State::Queued => (
            "waiting",
            "Waiting to sync: kept on this device and sent once the server can be reached.",
        ),
        State::AwaitingApproval => ("waiting", "Waiting for approval."),
        State::Submitting => ("waiting", "Sending to the server."),
        State::PendingVisibility => ("waiting", "Saved on the server; arriving on this device."),
        State::Unresolved => (
            "waiting",
            "Sent; waiting for the server to say what became of it.",
        ),
        State::Suspended => (
            "refused",
            "Not sent: it was made under another account on this device.",
        ),
        State::Disabled => (
            "refused",
            "Not sent: this domain's graph was withdrawn from this device.",
        ),
        State::Accepted => ("saved", "Saved."),
        State::Proposed => (
            "proposed",
            "Sent for review: it lands once a reviewer approves it.",
        ),
        State::Conflict => (
            "conflict",
            "Changed elsewhere before this edit arrived: reload and make it again.",
        ),
        State::Rejected | State::TechnicalRefusal => {
            return (
                "refused",
                format!("Refused by the server: {}.", reason(code)),
            );
        }
        State::IdempotencyMismatch => (
            "refused",
            "Refused: the server holds a different edit under the same request.",
        ),
        State::Unsupported => (
            "refused",
            "Refused: the server does not read this version of the edit.",
        ),
        State::Withdrawn => ("refused", "Discarded on this device; never sent."),
        State::RefusedLocally => ("refused", "Ended on this device; never sent."),
    };
    (tone, sentence.to_owned())
}

/// A server refusal's code, worded.
fn reason(code: Option<&str>) -> String {
    match code {
        Some("forbidden" | "unauthorised") => "you may not change this domain's graph".to_owned(),
        Some("invalid_change") => "the edit breaks the graph's rules".to_owned(),
        Some("change_limit") => "the edit is too large".to_owned(),
        Some("revision_conflict") => "it was changed elsewhere first".to_owned(),
        Some("storage_unavailable") => "the server could not store it now".to_owned(),
        Some("unsupported_version") => "the server does not read this version".to_owned(),
        Some(other) => other.replace('_', " "),
        None => "no reason was given".to_owned(),
    }
}

/// A domain's queue as the pending list shows it, with why it could not
/// be read.
#[must_use]
pub fn pending_vm(domain: &str, overlay: &Overlay) -> GraphPendingVm {
    let waiting = overlay.waiting();
    GraphPendingVm {
        domain: domain.to_owned(),
        waiting: u32::try_from(waiting).unwrap_or(u32::MAX),
        caption: match waiting {
            0 => None,
            1 => Some("1 edit waiting to sync".to_owned()),
            n => Some(format!("{n} edits waiting to sync")),
        },
        intents: overlay.intents(),
        sentence: overlay.unreadable.clone(),
    }
}

/// A domain's graph edits as the Sync pane says them.
#[must_use]
pub fn sync_line(overlay: &Overlay) -> GraphSyncLineVm {
    let waiting = overlay.waiting();
    GraphSyncLineVm {
        waiting: u32::try_from(waiting).unwrap_or(u32::MAX),
        caption: match waiting {
            0 => None,
            1 => Some("1 graph edit waiting to sync".to_owned()),
            n => Some(format!("{n} graph edits waiting to sync")),
        },
        locked: overlay.unreadable.clone(),
    }
}

/// Why a domain's queue cannot be read (its error code), worded.
#[must_use]
pub fn queue_sentence(code: &str) -> String {
    match code {
        "forbidden" => "This domain's graph is locked on this device: its access was \
             withdrawn or refused, so the edits kept here are not sent and none can be made. \
             It unlocks only once the server grants this device the domain's graph again; \
             the app cannot do that yet."
            .to_owned(),
        _ => format!(
            "This device's graph edits could not be read: {}. They are kept; none can be \
             made until they can be read.",
            code.replace('_', " ")
        ),
    }
}

/// Whether the edits of a domain should be sent now: one waits and the
/// replica is connected (`graph.resume` waits for a connected link; it is
/// never started without one).
#[must_use]
pub fn should_send(link: LinkState, overlay: &Overlay) -> bool {
    link == LinkState::Connected && overlay.waiting() > 0
}

// ── what the views show ────────────────────────────────────────────────

/// The replica's link, worded for the domain picker.
#[must_use]
pub fn link_word(link: LinkState) -> &'static str {
    match link {
        LinkState::Connected => "Connected",
        LinkState::Connecting => "Connecting",
        LinkState::Offline => "Offline: edits wait on this device",
        LinkState::Local => "Not linked to the server",
        LinkState::Refused => "The server refused this device",
        LinkState::Closed => "Closed",
    }
}

/// One held domain for the picker.
#[must_use]
pub fn domain_vm(graph: &Graph<'_>, link: LinkState) -> GraphDomainVm {
    let ready = graph.ready();
    let nodes = graph
        .query(
            "SELECT COUNT(*) AS n FROM kg_nodes WHERE graph = ?1 AND lifecycle = 'active'",
            &[json!(graph.domain)],
        )
        .ok()
        .and_then(|rows| rows.first().map(|row| number(row, "n")))
        .unwrap_or(0);
    GraphDomainVm {
        domain: graph.domain.to_owned(),
        ready,
        nodes,
        link: link_word(link).to_owned(),
        sentence: (!ready).then(|| NOT_HERE.to_owned()),
    }
}

/// The node `id` as accepted, or as only a waiting edit creates it.
fn find(graph: &Graph<'_>, overlay: &Overlay, id: &str) -> Result<Option<NodeRow>, ReadError> {
    match graph.node(id)? {
        Some(node) => Ok(Some(node)),
        None => Ok(overlay.created_node(id)),
    }
}

/// Whether `key` is model text (`okf-profile.json`'s `modelText`): the
/// summary, the generated title and their provenance, from the protocol's
/// own lists, never a copy of them.
pub(crate) fn generated_key(key: &str) -> bool {
    key == SUMMARY || key == GENERATED_TITLE || file_ref::PROVENANCE.contains(&key)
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

/// Whether a node with `properties` stands for a drive's file or folder
/// (`$locator`, `okf:directory`), so its `contains` parent is
/// [`PARENT_LOCK`]ed. No path places what is outside keeper: a person does.
pub(crate) fn parent_locked(properties: &Map<String, Value>) -> bool {
    properties.contains_key(file_ref::DIRECTORY)
        || (properties.contains_key(crate::protocol::locator::MEMBER)
            && !source_edits::outside(properties))
}

/// The sentence of an edit refused because it would move a node
/// [`parent_locked`] in or out of a collection.
fn parent_refused() -> String {
    format!("Its collection is not a person's to change here. {PARENT_LOCK}")
}

/// Why property `key` is not a person's to change here, if it is not.
pub(crate) fn kept_key(key: &str) -> Option<&'static str> {
    if key == crate::protocol::locator::MEMBER {
        Some("Names the file this node stands for.")
    } else if key == file_ref::DIRECTORY {
        Some("Names the folder this collection stands for.")
    } else if key == crate::protocol::assertion::MEMBER {
        Some("An assertion's status: only a review verifies it.")
    } else if key == crate::protocol::vocabulary::DEFINITION_MEMBER {
        Some("A vocabulary definition.")
    } else if RESERVED_MEMBERS.contains(&key) || key.starts_with('$') {
        Some("Kept by keeper.")
    } else if PROFILE_MARKERS.contains(&key) {
        Some("Set by the domain's profile tool.")
    } else if generated_key(key) {
        Some("Written with a model's description of this node; it changes with it.")
    } else if key == VERSIONS {
        Some(version_edits::NAMES_ELSEWHERE)
    } else {
        None
    }
}

fn display(value: &Value) -> (String, GraphValueKind) {
    match value {
        Value::String(s) => (s.clone(), GraphValueKind::Text),
        Value::Number(n) => (n.to_string(), GraphValueKind::Number),
        Value::Bool(b) => (b.to_string(), GraphValueKind::Boolean),
        other => (other.to_string(), GraphValueKind::Structured),
    }
}

fn property_vm(key: &str, value: &Value, pending: Option<&str>) -> GraphPropertyVm {
    let (display, value_kind) = if key == crate::protocol::locator::MEMBER {
        display(&source_edits::shown(value))
    } else {
        display(value)
    };
    let kept = if key == crate::protocol::locator::MEMBER && source_edits::outside_kind(value) {
        Some("Names what this node stands for outside keeper.")
    } else {
        kept_key(key)
    };
    let structured = value_kind == GraphValueKind::Structured;
    let mark = key == WRITTEN;
    GraphPropertyVm {
        key: key.to_owned(),
        display,
        value_kind,
        editable: kept.is_none() && !structured && !mark,
        removable: kept.is_none(),
        reason: kept.map(str::to_owned).or_else(|| {
            if mark {
                return Some(MARK_REFUSED.to_owned());
            }
            structured.then(|| "A structured value: it can be removed here, not edited.".to_owned())
        }),
        pending: pending.map(str::to_owned),
    }
}

/// The node panel's answer for node `id`; `files` places an entry
/// (`(drive, path)`) when this device's manifest knows it.
#[must_use]
pub fn node_answer(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
    files: &dyn Fn(&str) -> Option<(String, String)>,
) -> GraphNodeAnswerVm {
    let mut answer = GraphNodeAnswerVm {
        domain: graph.domain.to_owned(),
        node: None,
        sentence: None,
        create_for_entry: None,
        create_title: None,
        archived_node: None,
        queue_sentence: overlay.unreadable.clone(),
    };
    match node_vm(graph, overlay, id, files) {
        Ok(Some(mut node)) => {
            for property in &mut node.properties {
                let names = version_edits::shown_of(&property.key, &property.display);
                property.display = names.unwrap_or_else(|| std::mem::take(&mut property.display));
            }
            answer.node = Some(node);
        }
        Ok(None) => answer.sentence = Some(NO_NODE.to_owned()),
        Err(error) => answer.sentence = Some(error.sentence()),
    }
    answer
}

/// The node panel's answer for entry `entry_id` (a file or folder, a
/// note): its node; or, without one, that one can be made (titled `title`,
/// the entry's name) or its archived node restored.
#[must_use]
pub fn entry_answer(
    graph: &Graph<'_>,
    overlay: &Overlay,
    entry_id: &str,
    title: Option<&str>,
    files: &dyn Fn(&str) -> Option<(String, String)>,
) -> GraphNodeAnswerVm {
    let mut answer = GraphNodeAnswerVm {
        domain: graph.domain.to_owned(),
        node: None,
        sentence: None,
        create_for_entry: None,
        create_title: None,
        archived_node: None,
        queue_sentence: overlay.unreadable.clone(),
    };
    if !graph.ready() {
        answer.sentence = Some(NOT_HERE.to_owned());
        return answer;
    }
    let bound = match graph.node_of_entry(entry_id) {
        Ok(bound) => bound,
        Err(error) => {
            answer.sentence = Some(error.sentence());
            return answer;
        }
    };
    // A node an edit waiting to sync makes for the entry.
    let waiting_for = || {
        overlay.created_nodes().into_iter().find(|node| {
            file_ref::named(&node.image_with_kind()).is_some_and(|named| named.entry_id == entry_id)
        })
    };
    let node_id = bound.or_else(|| waiting_for().map(|node| node.id));
    let Some(node_id) = node_id else {
        answer.sentence = Some("This item has no node in the graph yet.".to_owned());
        answer.create_for_entry = Some(entry_id.to_owned());
        answer.create_title = title.map(str::to_owned);
        return answer;
    };
    match node_vm(graph, overlay, &node_id, files) {
        Ok(Some(node)) if node.lifecycle == "archived" && node.merged_into.is_none() => {
            answer.sentence = Some("This item's node is archived.".to_owned());
            answer.archived_node = Some(GraphNodeRefVm {
                id: node.id.clone(),
                kind: node.kind.clone(),
                title: node.title.clone(),
                lifecycle: node.lifecycle.clone(),
                pending: node.pending,
            });
            answer.node = Some(node);
        }
        Ok(Some(node)) => answer.node = Some(node),
        Ok(None) => answer.sentence = Some(NO_NODE.to_owned()),
        Err(error) => answer.sentence = Some(error.sentence()),
    }
    answer
}

impl NodeRow {
    /// The image `file_ref::named` reads (it needs the kind and the
    /// properties).
    fn image_with_kind(&self) -> Map<String, Value> {
        let mut image = self.image();
        image.insert("kind".into(), json!(self.kind));
        image
    }
}

pub(crate) fn node_vm(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
    files: &dyn Fn(&str) -> Option<(String, String)>,
) -> Result<Option<GraphNodeVm>, ReadError> {
    if !graph.ready() && overlay.created_node(id).is_none() {
        return Err(ReadError::NotHere);
    }
    let Some(node) = find(graph, overlay, id)? else {
        return Ok(None);
    };
    let reading = read_node(&node.image(), None, None, None);
    let open = overlay.open_ops();

    // Properties: the accepted ones, with what waiting edits set or remove.
    let mut setting: BTreeMap<String, Value> = BTreeMap::new();
    let mut removing: BTreeSet<String> = BTreeSet::new();
    let mut tags_adding: Vec<String> = Vec::new();
    let mut tags_removing: BTreeSet<String> = BTreeSet::new();
    let mut edges_archiving: BTreeSet<String> = BTreeSet::new();
    let mut edges_restoring: BTreeSet<String> = BTreeSet::new();
    for (op, tag) in &open {
        match op {
            ChangeOp::UpdateNode {
                id: target,
                set_properties,
                remove_properties,
                ..
            } if target == id => {
                setting.extend(set_properties.iter().map(|(k, v)| (k.clone(), v.clone())));
                removing.extend(remove_properties.iter().cloned());
            }
            ChangeOp::AddTag { node_id, .. } if node_id == id => {
                tags_adding.extend(tag.map(str::to_owned));
            }
            ChangeOp::RemoveTag { node_id, .. } if node_id == id => {
                tags_removing.extend(tag.map(str::to_owned));
            }
            ChangeOp::ArchiveEdge { id: edge, .. } => {
                edges_archiving.insert(edge.clone());
            }
            ChangeOp::UnarchiveEdge { id: edge, .. } => {
                edges_restoring.insert(edge.clone());
            }
            _ => {}
        }
    }
    let mut properties: Vec<GraphPropertyVm> = node
        .properties
        .iter()
        .map(|(key, value)| {
            let pending = if removing.contains(key) {
                Some("removing")
            } else if setting.contains_key(key) {
                Some("setting")
            } else {
                None
            };
            property_vm(key, value, pending)
        })
        .collect();
    for (key, value) in &setting {
        if !node.properties.contains_key(key) {
            properties.push(property_vm(key, value, Some("setting")));
        }
    }

    let mut tags: Vec<GraphTagVm> = if node.pending {
        Vec::new()
    } else {
        graph
            .tags_of(id)?
            .into_iter()
            .map(|(text, label)| GraphTagVm {
                pending: tags_removing.contains(&text).then(|| "removing".to_owned()),
                text,
                label,
            })
            .collect()
    };
    for text in tags_adding {
        if !tags.iter().any(|tag| tag.text == text) {
            tags.push(GraphTagVm {
                text,
                label: None,
                pending: Some("adding".to_owned()),
            });
        }
    }

    // Connections: archived ones too, at most a page in each direction (a
    // big folder's collection is never read whole), and the waiting ones.
    let (mut edges, counts) = if node.pending {
        (Vec::new(), None)
    } else {
        graph.connections(id, MAX_CONNECTIONS)?
    };
    let connections_sentence = counts.map(|(outgoing, incoming)| {
        format!(
            "{outgoing} outgoing and {incoming} incoming connections: the first \
             {MAX_CONNECTIONS} of each are listed. Find a node to reach the others."
        )
    });
    edges.extend(
        overlay
            .created_edges()
            .into_iter()
            .filter(|edge| edge.from == id || edge.to == id),
    );
    let others: Vec<String> = edges
        .iter()
        .map(|edge| {
            if edge.from == id {
                edge.to.clone()
            } else {
                edge.from.clone()
            }
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut known = graph.nodes(&others)?;
    for created in overlay.created_nodes() {
        known.entry(created.id.clone()).or_insert(created);
    }
    let connections = edges
        .iter()
        .filter_map(|edge| {
            let outgoing = edge.from == id;
            let other = if outgoing { &edge.to } else { &edge.from };
            let other = known.get(other)?.reference();
            let pending = if edge.pending {
                Some("adding")
            } else if edges_archiving.contains(&edge.id) {
                Some("archiving")
            } else if edges_restoring.contains(&edge.id) {
                Some("restoring")
            } else {
                None
            };
            Some(GraphConnectionVm {
                edge_id: edge.id.clone(),
                relation: edge.relation.clone(),
                direction: if outgoing { "out" } else { "in" }.to_owned(),
                other,
                lifecycle: edge.lifecycle.clone(),
                pending: pending.map(str::to_owned),
            })
        })
        .collect();

    let mut entries = if node.pending {
        Vec::new()
    } else {
        graph.entries_of(id)?
    };
    if let Some(named) = file_ref::named(&node.image_with_kind()) {
        if !entries.contains(&named.entry_id) {
            entries.push(named.entry_id);
        }
    }
    let files = entries
        .into_iter()
        .map(|entry_id| match files(&entry_id) {
            Some((drive, path)) => GraphFileVm {
                place: if path.is_empty() {
                    drive.clone()
                } else {
                    format!("{drive}/{path}")
                },
                entry_id,
                folder: Some(
                    std::path::Path::new(&path)
                        .parent()
                        .and_then(std::path::Path::to_str)
                        .unwrap_or_default()
                        .to_owned(),
                ),
                drive: Some(drive),
                path: Some(path),
            },
            None => GraphFileVm {
                entry_id,
                place: "Not in a drive this device holds.".to_owned(),
                drive: None,
                path: None,
                folder: None,
            },
        })
        .collect();

    let merged_into = match &node.merged_into {
        Some(survivor) => Some(
            find(graph, overlay, survivor)?
                .map(|n| n.reference())
                .unwrap_or_else(|| GraphNodeRefVm {
                    id: survivor.clone(),
                    kind: String::new(),
                    title: survivor.clone(),
                    lifecycle: String::new(),
                    pending: false,
                }),
        ),
        None => None,
    };
    let read_only_reason = if let Some(survivor) = &merged_into {
        Some(format!(
            "Merged into {}: edit that node instead.",
            quoted(&survivor.title)
        ))
    } else if node.lifecycle != "active" {
        Some("Archived: restore it to edit it.".to_owned())
    } else {
        None
    };

    Ok(Some(GraphNodeVm {
        domain: graph.domain.to_owned(),
        id: node.id.clone(),
        kind: node.kind.clone(),
        title: node.title.clone(),
        description: node.description.clone(),
        title_generated: reading.has(GeneratedField::Title),
        description_generated: reading.has(GeneratedField::Description),
        lifecycle: node.lifecycle.clone(),
        merged_into,
        revision: (!node.pending).then(|| node.revision.clone()),
        pending: node.pending,
        properties,
        tags,
        connections,
        connections_sentence,
        files,
        intents: overlay.intents_of(id),
        editable: read_only_reason.is_none(),
        read_only_reason,
    }))
}

/// The neighbourhood of `focus` to `depth` (1 or 2) hops over active
/// edges, at most `limit` nodes ([`MAX_STRUCTURE_NODES`] at most), the
/// waiting edits' nodes and edges included.
#[must_use]
pub fn neighbourhood(
    graph: &Graph<'_>,
    overlay: &Overlay,
    focus: &str,
    depth: u32,
    limit: usize,
) -> GraphNeighbourhoodVm {
    let depth = depth.clamp(1, 2);
    let limit = limit.clamp(1, MAX_STRUCTURE_NODES);
    let mut vm = GraphNeighbourhoodVm {
        domain: graph.domain.to_owned(),
        focus: focus.to_owned(),
        depth,
        nodes: Vec::new(),
        edges: Vec::new(),
        truncated: false,
        sentence: None,
        kinds: Vec::new(),
    };
    match walk(graph, overlay, focus, depth, limit, &mut vm) {
        Ok(()) if vm.nodes.is_empty() => vm.sentence = Some(NO_NODE.to_owned()),
        Ok(()) if vm.truncated => {
            vm.sentence = Some(format!(
                "More nodes are near than the {limit} shown: focus a neighbour to see further."
            ));
        }
        Ok(()) => {}
        Err(error) => vm.sentence = Some(error.sentence()),
    }
    vm
}

fn walk(
    graph: &Graph<'_>,
    overlay: &Overlay,
    focus: &str,
    depth: u32,
    limit: usize,
    vm: &mut GraphNeighbourhoodVm,
) -> Result<(), ReadError> {
    let Some(root) = find(graph, overlay, focus)? else {
        return Ok(());
    };
    let created = overlay.created_nodes();
    let created_edges = overlay.created_edges();
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut order: Vec<(NodeRow, u32)> = vec![(root.clone(), 0)];
    seen.insert(root.id.clone(), 0);
    let mut edges: BTreeMap<String, EdgeRow> = BTreeMap::new();
    let mut frontier = vec![root.id];
    'hops: for hop in 1..=depth {
        let (mut found, cut) = graph.edges_of(&frontier, MAX_STRUCTURE_EDGES)?;
        vm.truncated |= cut;
        let at: HashSet<&str> = frontier.iter().map(String::as_str).collect();
        found.extend(
            created_edges
                .iter()
                .filter(|e| at.contains(e.from.as_str()) || at.contains(e.to.as_str()))
                .cloned(),
        );
        let mut next: Vec<String> = Vec::new();
        let mut queued: HashSet<String> = HashSet::new();
        for edge in found {
            for end in [&edge.from, &edge.to] {
                if !seen.contains_key(end) && queued.insert(end.clone()) {
                    next.push(end.clone());
                }
            }
            edges.insert(edge.id.clone(), edge);
        }
        // Node rows are read a chunk at a time, only until the view is full.
        let mut admitted = Vec::new();
        for chunk in next.chunks(CHUNK) {
            let mut rows = graph.nodes(chunk)?;
            for node in &created {
                if !rows.contains_key(&node.id) && chunk.contains(&node.id) {
                    rows.insert(node.id.clone(), node.clone());
                }
            }
            for id in chunk {
                let Some(node) = rows.remove(id) else {
                    continue;
                };
                if !node.active() {
                    continue;
                }
                if order.len() >= limit {
                    vm.truncated = true;
                    break 'hops;
                }
                seen.insert(id.clone(), hop);
                order.push((node, hop));
                admitted.push(id.clone());
            }
        }
        frontier = admitted;
    }
    for (node, depth) in order {
        if !vm.kinds.contains(&node.kind) {
            vm.kinds.push(node.kind.clone());
        }
        vm.nodes.push(GraphStructureNodeVm {
            node: node.reference(),
            depth,
        });
    }
    vm.edges = edges
        .into_values()
        .filter(|e| seen.contains_key(&e.from) && seen.contains_key(&e.to))
        .map(|e| GraphStructureEdgeVm {
            id: e.id,
            from: e.from,
            to: e.to,
            relation: e.relation,
            pending: e.pending,
        })
        .collect();
    Ok(())
}

/// One level of the `contains` hierarchy: the top-level collections
/// (collections nothing contains) when `parent` is `None`, else `parent`'s
/// members, collections first.
#[must_use]
pub fn collections(graph: &Graph<'_>, parent: Option<&str>, limit: usize) -> GraphCollectionsVm {
    let limit = limit.clamp(1, MAX_LIST);
    let mut vm = GraphCollectionsVm {
        domain: graph.domain.to_owned(),
        parent: None,
        items: Vec::new(),
        truncated: false,
        sentence: None,
    };
    if let Err(error) = level(graph, parent, limit, &mut vm) {
        vm.sentence = Some(error.sentence());
    } else if vm.items.is_empty() {
        vm.sentence = Some(match parent {
            None => "This domain's graph has no collection yet.".to_owned(),
            Some(_) => "This collection is empty.".to_owned(),
        });
    }
    vm
}

fn level(
    graph: &Graph<'_>,
    parent: Option<&str>,
    limit: usize,
    vm: &mut GraphCollectionsVm,
) -> Result<(), ReadError> {
    if !graph.ready() {
        return Err(ReadError::NotHere);
    }
    let fetch = i64::try_from(limit + 1).unwrap_or(i64::MAX);
    let columns = Graph::NODE_COLUMNS
        .split(", ")
        .map(|c| format!("n.{c} AS {c}"))
        .collect::<Vec<_>>()
        .join(", ");
    let rows = match parent {
        None => graph.query(
            &format!(
                "SELECT {columns} FROM kg_nodes n WHERE n.graph = ?1 AND n.kind = 'Collection' \
                 AND n.lifecycle = 'active' AND n.merged_into_id IS NULL AND NOT EXISTS ( \
                   SELECT 1 FROM kg_edges e WHERE e.graph = n.graph AND e.to_id = n.id \
                   AND e.type = 'contains' AND e.lifecycle = 'active') \
                 ORDER BY n.title, n.id LIMIT ?2"
            ),
            &[json!(graph.domain), json!(fetch)],
        )?,
        Some(parent) => {
            vm.parent = graph.node(parent)?.map(|n| n.reference());
            let (left_out, outside) = left_out("n.id", graph.texts_from_outside());
            let asked = [json!(graph.domain), json!(parent)].into_iter();
            let asked: Vec<Value> = asked.chain(outside).chain([json!(fetch)]).collect();
            graph.query(
                &format!(
                    "SELECT {columns} FROM kg_edges e JOIN kg_nodes n \
                       ON n.graph = e.graph AND n.id = e.to_id \
                     WHERE e.graph = ? AND e.from_id = ? AND e.type = 'contains' \
                     AND e.lifecycle = 'active' AND n.lifecycle = 'active' \
                     AND n.merged_into_id IS NULL{left_out} \
                     ORDER BY CASE WHEN n.kind = 'Collection' THEN 0 ELSE 1 END, n.title, n.id \
                     LIMIT ?"
                ),
                &asked,
            )?
        }
    };
    let mut nodes: Vec<NodeRow> = rows.iter().filter_map(NodeRow::of).collect();
    if nodes.len() > limit {
        nodes.truncate(limit);
        vm.truncated = true;
    }
    let ids: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    let (left_out, outside) = left_out("to_id", graph.texts_from_outside());
    for chunk in ids.chunks(CHUNK) {
        let sql = format!(
            "SELECT from_id, COUNT(*) AS n FROM kg_edges WHERE graph = ? AND type = 'contains' \
             AND lifecycle = 'active' AND from_id IN ({}){left_out} GROUP BY from_id",
            placeholders(chunk.len())
        );
        let mut params = vec![json!(graph.domain)];
        params.extend(chunk.iter().map(|id| json!(id)));
        params.extend(outside.clone());
        for row in graph.query(&sql, &params)? {
            if let Some(id) = text(&row, "from_id") {
                counts.insert(id, number(&row, "n"));
            }
        }
    }
    vm.items = nodes
        .into_iter()
        .map(|node| GraphCollectionItemVm {
            members: counts.get(&node.id).copied().unwrap_or(0),
            node: node.reference(),
        })
        .collect();
    Ok(())
}

/// That `column` is none of the nodes `outside`, as the end of a condition, with
/// what it binds; nothing where there are none, which is nearly always.
pub(crate) fn left_out(column: &str, outside: &[String]) -> (String, Option<Value>) {
    if outside.is_empty() {
        return (String::new(), None);
    }
    let sql = format!(" AND {column} NOT IN (SELECT value FROM json_each(?))");
    (sql, Some(json!(json!(outside).to_string())))
}

/// `%` and `_` taken literally in a `LIKE … ESCAPE '\'`.
pub(crate) fn like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// What `field` offers for `typed`: nodes by title (prefix matches first,
/// then containing ones; archived and merged ones never; `kinds` when not
/// empty), tags by canonical text or label, the relations in use with the
/// reserved ones, and the property keys in use (for nodes of `kind` when
/// given).
#[must_use]
pub fn suggest(
    graph: &Graph<'_>,
    overlay: &Overlay,
    field: GraphSuggestField,
    typed: &str,
    kinds: &[String],
    limit: usize,
) -> GraphSuggestionsVm {
    let typed = typed.trim();
    let limit = limit.clamp(1, MAX_LIST);
    let mut vm = GraphSuggestionsVm {
        nodes: Vec::new(),
        tags: Vec::new(),
        relations: Vec::new(),
        property_keys: Vec::new(),
        preview: None,
        can_create: false,
    };
    match field {
        GraphSuggestField::Nodes => {
            vm.nodes = suggest_nodes(graph, overlay, typed, kinds, limit).unwrap_or_default();
            vm.can_create = !typed.is_empty();
        }
        GraphSuggestField::Tags => {
            let canonical = normalise(typed);
            vm.tags = suggest_tags(graph, typed, canonical.as_deref(), limit).unwrap_or_default();
            if !typed.is_empty() {
                vm.can_create = canonical
                    .as_ref()
                    .is_some_and(|c| !vm.tags.iter().any(|t| &t.text == c));
                vm.preview = Some(match canonical {
                    Some(canonical) => canonical,
                    None => "Not a tag: it needs a letter or a digit.".to_owned(),
                });
            }
        }
        GraphSuggestField::Relations => {
            vm.relations = suggest_relations(graph, typed, limit).unwrap_or_default();
            if !typed.is_empty() && !vm.relations.iter().any(|r| r == typed) {
                vm.can_create = relation_ok(typed).is_ok();
                if let Err(sentence) = relation_ok(typed) {
                    vm.preview = Some(sentence);
                }
            }
        }
        GraphSuggestField::PropertyKeys => {
            vm.property_keys = suggest_keys(graph, typed, kinds.first().map(String::as_str), limit)
                .unwrap_or_default();
            if !typed.is_empty() && !vm.property_keys.iter().any(|k| k == typed) {
                vm.can_create = key_ok(typed).is_ok();
                if let Err(sentence) = key_ok(typed) {
                    vm.preview = Some(sentence);
                }
            }
        }
    }
    vm
}

fn suggest_nodes(
    graph: &Graph<'_>,
    overlay: &Overlay,
    typed: &str,
    kinds: &[String],
    limit: usize,
) -> Result<Vec<GraphNodeRefVm>, ReadError> {
    let fetch = i64::try_from(limit).unwrap_or(i64::MAX);
    let kind_filter = if kinds.is_empty() {
        String::new()
    } else {
        format!(" AND kind IN ({})", placeholders(kinds.len()))
    };
    let mut out: Vec<NodeRow> = Vec::new();
    let patterns = if typed.is_empty() {
        vec!["%".to_owned()]
    } else {
        vec![format!("{}%", like(typed)), format!("%{}%", like(typed))]
    };
    for pattern in patterns {
        if out.len() >= limit {
            break;
        }
        let sql = format!(
            "SELECT {} FROM kg_nodes WHERE graph = ? AND lifecycle = 'active' \
             AND merged_into_id IS NULL AND title LIKE ? ESCAPE '\\'{kind_filter} \
             ORDER BY title, id LIMIT ?",
            Graph::NODE_COLUMNS
        );
        let mut params = vec![json!(graph.domain), json!(pattern)];
        params.extend(kinds.iter().map(|k| json!(k)));
        params.push(json!(fetch));
        for row in graph.query(&sql, &params)? {
            if let Some(node) = NodeRow::of(&row) {
                if !out.iter().any(|n| n.id == node.id) && out.len() < limit {
                    out.push(node);
                }
            }
        }
    }
    let folded = typed.to_lowercase();
    for created in overlay.created_nodes() {
        if out.len() < limit
            && created.title.to_lowercase().contains(&folded)
            && (kinds.is_empty() || kinds.contains(&created.kind))
        {
            out.push(created);
        }
    }
    Ok(out.iter().map(NodeRow::reference).collect())
}

fn suggest_tags(
    graph: &Graph<'_>,
    typed: &str,
    canonical: Option<&str>,
    limit: usize,
) -> Result<Vec<GraphTagSuggestionVm>, ReadError> {
    let fetch = i64::try_from(limit).unwrap_or(i64::MAX);
    let prefix = format!("{}%", like(canonical.unwrap_or("")));
    let label = format!("%{}%", like(typed));
    let rows = graph.query(
        "SELECT t.text AS text, t.label AS label, \
           (SELECT COUNT(*) FROM kg_node_tags nt WHERE nt.tag_id = t.id) AS uses \
         FROM kg_tags t WHERE t.graph = ?1 AND (t.text LIKE ?2 ESCAPE '\\' \
           OR t.label LIKE ?3 ESCAPE '\\') \
         ORDER BY CASE WHEN t.text LIKE ?2 ESCAPE '\\' THEN 0 ELSE 1 END, uses DESC, t.text \
         LIMIT ?4",
        &[
            json!(graph.domain),
            json!(prefix),
            json!(label),
            json!(fetch),
        ],
    )?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(GraphTagSuggestionVm {
                text: text(row, "text")?,
                label: text(row, "label"),
                uses: number(row, "uses"),
            })
        })
        .collect())
}

/// The reserved relation types a person may make here: not `HAS_TAG` (a
/// tag) nor `sources` (a model's description writes them, with typed
/// references).
fn reserved_relations() -> impl Iterator<Item = &'static str> {
    RESERVED_RELATIONS
        .into_iter()
        .filter(|r| !matches!(*r, "HAS_TAG" | "sources"))
}

fn suggest_relations(
    graph: &Graph<'_>,
    typed: &str,
    limit: usize,
) -> Result<Vec<String>, ReadError> {
    let rows = graph.query(
        "SELECT type, COUNT(*) AS n FROM kg_edges WHERE graph = ?1 AND lifecycle = 'active' \
         GROUP BY type ORDER BY n DESC, type",
        &[json!(graph.domain)],
    )?;
    let folded = typed.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let in_use = rows.iter().filter_map(|row| text(row, "type"));
    for relation in in_use.chain(reserved_relations().map(str::to_owned)) {
        if relation.to_lowercase().contains(&folded) && !out.contains(&relation) {
            out.push(relation);
        }
    }
    // Prefix matches first, in their order.
    out.sort_by_key(|r| !r.to_lowercase().starts_with(&folded));
    out.truncate(limit);
    Ok(out)
}

fn suggest_keys(
    graph: &Graph<'_>,
    typed: &str,
    kind: Option<&str>,
    limit: usize,
) -> Result<Vec<String>, ReadError> {
    let sample = i64::try_from(KEY_SAMPLE).unwrap_or(i64::MAX);
    let rows = match kind {
        Some(kind) => graph.query(
            "SELECT properties FROM kg_nodes WHERE graph = ?1 AND kind = ?2 \
             AND lifecycle = 'active' LIMIT ?3",
            &[json!(graph.domain), json!(kind), json!(sample)],
        )?,
        None => graph.query(
            "SELECT properties FROM kg_nodes WHERE graph = ?1 AND lifecycle = 'active' LIMIT ?2",
            &[json!(graph.domain), json!(sample)],
        )?,
    };
    let mut uses: BTreeMap<String, usize> = BTreeMap::new();
    for row in &rows {
        for key in object(row.get("properties")).keys() {
            if kept_key(key).is_none() {
                *uses.entry(key.clone()).or_default() += 1;
            }
        }
    }
    let folded = typed.to_lowercase();
    let mut keys: Vec<(String, usize)> = uses
        .into_iter()
        .filter(|(key, _)| key.to_lowercase().contains(&folded))
        .collect();
    keys.sort_by(|a, b| {
        let prefix = |k: &str| !k.to_lowercase().starts_with(&folded);
        (prefix(&a.0), std::cmp::Reverse(a.1), &a.0).cmp(&(
            prefix(&b.0),
            std::cmp::Reverse(b.1),
            &b.0,
        ))
    });
    Ok(keys.into_iter().take(limit).map(|(key, _)| key).collect())
}

/// Said of an edit that would lay the mark of a person's own writing on a node
/// that stands (D-59): nobody can tell what its file held meanwhile.
pub const MARK_REFUSED: &str = "Whether a note was written in keeper is set by keeper alone, \
     with a note you begin there.";

fn relation_ok(relation: &str) -> Result<(), String> {
    if relation == "HAS_TAG" {
        return Err("A tag is added as a tag, not as a connection.".to_owned());
    }
    if relation == "sources" {
        return Err("Sources are written with a model's description, not here.".to_owned());
    }
    stored_edge_type(relation).map_err(|_| {
        "A relation of your own is written as namespace:name, for example my:cites.".to_owned()
    })
}

fn key_ok(key: &str) -> Result<(), String> {
    if key == WRITTEN {
        return Err(MARK_REFUSED.to_owned());
    }
    if let Some(kept) = kept_key(key) {
        return Err(format!("{key} is not a person's to set here. {kept}"));
    }
    if property_key(key) {
        Ok(())
    } else {
        Err(
            "Not a property name: it must not be empty, start with $, or be one of a node's \
             own fields (id, kind, title, …)."
                .to_owned(),
        )
    }
}

fn kind_ok(kind: &str) -> Result<(), String> {
    const SAID: &str = "A kind is Concept, Collection, Resource or Guidance, or one of your own \
         written as namespace:Name.";
    if kind == "Vocabulary" {
        return Err(SAID.to_owned());
    }
    stored_node_kind(kind).map_err(|_| SAID.to_owned())
}

// ── edits ──────────────────────────────────────────────────────────────

/// An edit as the change it is, ready to keep.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub change: Change,
    pub summary: String,
    pub moves: Moves,
    /// The node the edit creates, when it makes one.
    pub created_node: Option<String>,
    /// The waiting edits, never sent, this change holds as well: withdrawn
    /// once it is kept ([`keep`]).
    pub replaces: Vec<Joined>,
    /// The node it makes with the mark `keeper:written`, if one, and what its
    /// file holds: kept beside the change, or the mark is never sent.
    pub written: Vec<Written>,
    /// What it changed of an item it files.
    pub filed: Option<GraphFiledVm>,
    /// What a person should know of it, though it is kept.
    pub note: Option<String>,
    /// Filing could not read all it needed of an item.
    pub unread: bool,
    /// The edit undoes the waiting ones it `replaces` and nothing is left of
    /// them: they are withdrawn, and `change`, the first of them, is not kept
    /// again.
    pub takes_back: bool,
}

/// A waiting edit a planned change holds as well.
#[derive(Clone, Debug, PartialEq)]
pub struct Joined {
    pub request_id: String,
    /// Its change, kept again should the joining change be withdrawn after
    /// this one already was.
    pub change: Change,
}

/// The node `id` as an edit must name it: the revision and lifecycle
/// revision the server accepted last (the replica's, or one this device's
/// accepted edit left before its rows arrived).
struct Current {
    node: NodeRow,
    revision: String,
    lifecycle_revision: String,
}

fn current(graph: &Graph<'_>, overlay: &Overlay, id: &str) -> Result<Current, String> {
    let node = find(graph, overlay, id)
        .map_err(|e| e.sentence())?
        .ok_or_else(|| NO_NODE.to_owned())?;
    let revision = latest(&node.revision, overlay.accepted(|m| &m.nodes, id));
    let lifecycle_revision = latest(
        &node.lifecycle_revision,
        overlay.accepted(|m| &m.lifecycles, id),
    );
    Ok(Current {
        node,
        revision,
        lifecycle_revision,
    })
}

fn editable(current: &Current) -> Result<(), String> {
    if current.node.merged_into.is_some() {
        Err("This node was merged into another: edit that node instead.".to_owned())
    } else if current.node.lifecycle != "active" {
        Err("This node is archived: restore it to edit it.".to_owned())
    } else {
        Ok(())
    }
}

/// A connection to `current` may be made or restored: no edit waiting to
/// sync archives it.
fn connectable(overlay: &Overlay, current: &Current) -> Result<(), String> {
    if overlay.archiving(&current.node.id) {
        Err(format!(
            "{} is waiting to be archived: it cannot be connected until that is saved.",
            quoted(&current.node.title)
        ))
    } else {
        Ok(())
    }
}

fn update(current: &Current) -> ChangeOp {
    ChangeOp::UpdateNode {
        id: current.node.id.clone(),
        expected_revision: current.revision.clone(),
        set: NodeFields::default(),
        set_properties: Map::new(),
        remove_properties: Vec::new(),
    }
}

/// The change `edit` is over `graph` and this device's waiting edits, its
/// new ids from `mint`; or the sentence of why it is refused before
/// anything is kept. `entry_kind` answers what an entry is by this
/// device's manifest: a folder's node is a `Collection` naming it by
/// `okf:directory` (the server binds a `Collection` to a `dir` only), any
/// other entry's a `Resource`.
pub fn plan(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphEditVm,
    entry_kind: &dyn Fn(&str) -> Option<EntryKind>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let mut created_node = None;
    let mut written = Vec::new();
    let mut filed = None;
    let mut note = None;
    let mut unread = false;
    let (ops, summary) = match edit {
        GraphEditVm::SetTitle { node_id, title } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let title = title.trim();
            if title.is_empty() {
                return Err("A node needs a title.".to_owned());
            }
            if title == now.node.title {
                return Err("That is already its title.".to_owned());
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set, .. } = &mut op {
                set.title = Some(title.to_owned());
            }
            (vec![op], format!("Rename to {}", quoted(title)))
        }
        GraphEditVm::SetDescription {
            node_id,
            description,
        } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let description = description
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty());
            if description == now.node.description.as_deref() {
                return Err("That is already its description.".to_owned());
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set, .. } = &mut op {
                set.description = Some(description.map(str::to_owned));
            }
            let summary = if description.is_some() {
                "Change the description"
            } else {
                "Clear the description"
            };
            (vec![op], summary.to_owned())
        }
        GraphEditVm::SetProperty {
            node_id,
            key,
            value,
        } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let key = key.trim();
            key_ok(key)?;
            let value = match value {
                GraphValueInput::Text(text) => json!(text),
                GraphValueInput::Boolean(b) => json!(b),
                GraphValueInput::Number(typed) => {
                    let n: f64 = typed
                        .trim()
                        .parse()
                        .ok()
                        .filter(|n: &f64| n.is_finite())
                        .ok_or_else(|| format!("{} is not a number.", quoted(typed.trim())))?;
                    serde_json::Number::from_f64(n)
                        .map(Value::Number)
                        .ok_or_else(|| format!("{} is not a number.", quoted(typed.trim())))?
                }
            };
            if now.node.properties.get(key) == Some(&value) {
                return Err(format!("{key} already holds that value."));
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
                set_properties.insert(key.to_owned(), value);
            }
            (vec![op], format!("Set {key}"))
        }
        GraphEditVm::RemoveProperty { node_id, key } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            if let Some(kept) = kept_key(key) {
                return Err(format!("{key} is not a person's to remove here. {kept}"));
            }
            if !now.node.properties.contains_key(key) {
                return Err(format!("This node has no {key}."));
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode {
                remove_properties, ..
            } = &mut op
            {
                remove_properties.push(key.clone());
            }
            (vec![op], format!("Remove {key}"))
        }
        GraphEditVm::AddTag { node_id, tag } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let canonical = normalise(tag)
                .ok_or_else(|| "Not a tag: it needs a letter or a digit.".to_owned())?;
            let held = if now.node.pending {
                Vec::new()
            } else {
                graph.tags_of(node_id).map_err(|e| e.sentence())?
            };
            if held.iter().any(|(text, _)| *text == canonical) {
                return Err(format!("It already has the tag {}.", quoted(&canonical)));
            }
            (
                vec![ChangeOp::AddTag {
                    node_id: node_id.clone(),
                    tag: canonical.clone(),
                    expected_revision: Some(now.revision.clone()),
                }],
                format!("Add the tag {}", quoted(&canonical)),
            )
        }
        GraphEditVm::RemoveTag { node_id, tag } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let canonical = normalise(tag).ok_or_else(|| "Not a tag.".to_owned())?;
            let held = graph.tags_of(node_id).map_err(|e| e.sentence())?;
            if !held.iter().any(|(text, _)| *text == canonical) {
                return Err(format!("It has no tag {}.", quoted(&canonical)));
            }
            (
                vec![ChangeOp::RemoveTag {
                    node_id: node_id.clone(),
                    tag: canonical.clone(),
                    expected_revision: Some(now.revision.clone()),
                }],
                format!("Remove the tag {}", quoted(&canonical)),
            )
        }
        GraphEditVm::Connect {
            node_id,
            relation,
            outgoing,
            target,
        } => {
            let relation = relation.trim();
            relation_ok(relation)?;
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            connectable(overlay, &now)?;
            let now_locked = parent_locked(&now.node.properties);
            let mut other_locked = false;
            let mut ops = Vec::new();
            let (other_id, other_title, other_lifecycle) = match target {
                GraphTargetVm::Existing { id } => {
                    let other = current(graph, overlay, id)?;
                    editable(&other)?;
                    connectable(overlay, &other)?;
                    other_locked = parent_locked(&other.node.properties);
                    (id.clone(), other.node.title, Some(other.lifecycle_revision))
                }
                GraphTargetVm::New {
                    title,
                    node_kind,
                    address,
                } => {
                    let mut properties = Map::new();
                    if let Some(address) = address {
                        let held = *outgoing
                            && relation == CONTAINS
                            && node_kind == "Resource"
                            && now.node.kind == "Collection";
                        if !held {
                            return Err(source_edits::NO_PLACE.to_owned());
                        }
                        let named = source_edits::named(address, graph.programs)?;
                        if source_edits::standing(graph, overlay, node_id, address)
                            .map_err(|e| e.sentence())?
                            .is_some()
                        {
                            return Err(source_edits::STANDS.to_owned());
                        }
                        properties.insert(crate::protocol::locator::MEMBER.to_owned(), named);
                    }
                    let title = title.trim();
                    if title.is_empty() {
                        return Err("A new node needs a title.".to_owned());
                    }
                    kind_ok(node_kind)?;
                    let id = mint();
                    ops.push(ChangeOp::CreateNode {
                        id: id.clone(),
                        kind: node_kind.clone(),
                        title: title.to_owned(),
                        description: None,
                        properties,
                    });
                    created_node = Some(id.clone());
                    (id, title.to_owned(), None)
                }
            };
            let (from, to) = if *outgoing {
                (node_id.clone(), other_id.clone())
            } else {
                (other_id.clone(), node_id.clone())
            };
            // A node standing for a drive's file or folder is held where the
            // drive's path puts it: no `contains` edge into it is a person's.
            if relation == CONTAINS {
                let member = if *outgoing {
                    &other_locked
                } else {
                    &now_locked
                };
                if *member {
                    return Err(parent_refused());
                }
            }
            if created_node.is_none() {
                let held = !now.node.pending
                    && graph
                        .edge_between(&from, &to, relation)
                        .map_err(|e| e.sentence())?;
                if held
                    || overlay
                        .created_edges()
                        .iter()
                        .any(|e| e.from == from && e.to == to && e.relation == relation)
                {
                    return Err("They are already connected this way.".to_owned());
                }
            }
            let (from_lifecycle, to_lifecycle) = if *outgoing {
                (Some(now.lifecycle_revision.clone()), other_lifecycle)
            } else {
                (other_lifecycle, Some(now.lifecycle_revision.clone()))
            };
            ops.push(ChangeOp::CreateEdge {
                id: mint(),
                from_id: from,
                to_id: to,
                edge_type: relation.to_owned(),
                properties: Map::new(),
                from_lifecycle_revision: from_lifecycle,
                to_lifecycle_revision: to_lifecycle,
            });
            let (a, b) = if *outgoing {
                (now.node.title.as_str(), other_title.as_str())
            } else {
                (other_title.as_str(), now.node.title.as_str())
            };
            let verb = if created_node.is_some() {
                "Create and connect"
            } else {
                "Connect"
            };
            (
                ops,
                format!("{verb} {} —{relation}→ {}", quoted(a), quoted(b)),
            )
        }
        GraphEditVm::ArchiveConnection { edge_id } | GraphEditVm::RestoreConnection { edge_id } => {
            let archive = matches!(edit, GraphEditVm::ArchiveConnection { .. });
            let edge = graph
                .edge(edge_id)
                .map_err(|e| e.sentence())?
                .ok_or_else(|| {
                    "This connection is not on this device yet: wait for it to sync.".to_owned()
                })?;
            if archive != (edge.lifecycle == "active") {
                return Err(if archive {
                    "This connection is already archived.".to_owned()
                } else {
                    "This connection is not archived.".to_owned()
                });
            }
            let expected_revision = latest(&edge.revision, overlay.accepted(|m| &m.edges, edge_id));
            let from = current(graph, overlay, &edge.from)?;
            let to = current(graph, overlay, &edge.to)?;
            if edge.relation == CONTAINS && parent_locked(&to.node.properties) {
                return Err(parent_refused());
            }
            if !archive {
                if !from.node.active() || !to.node.active() {
                    return Err("Restore both of its nodes first.".to_owned());
                }
                connectable(overlay, &from)?;
                connectable(overlay, &to)?;
            }
            let summary = format!(
                "{} {} —{}→ {}",
                if archive { "Archive" } else { "Restore" },
                quoted(&from.node.title),
                edge.relation,
                quoted(&to.node.title)
            );
            let (id, from_lifecycle_revision, to_lifecycle_revision) = (
                edge_id.clone(),
                from.lifecycle_revision,
                to.lifecycle_revision,
            );
            let op = if archive {
                ChangeOp::ArchiveEdge {
                    id,
                    expected_revision,
                    from_lifecycle_revision,
                    to_lifecycle_revision,
                }
            } else {
                ChangeOp::UnarchiveEdge {
                    id,
                    expected_revision,
                    from_lifecycle_revision,
                    to_lifecycle_revision,
                }
            };
            (vec![op], summary)
        }
        GraphEditVm::CreateNode { title, node_kind } => {
            let title = title.trim();
            if title.is_empty() {
                return Err("A node needs a title.".to_owned());
            }
            kind_ok(node_kind)?;
            let id = mint();
            created_node = Some(id.clone());
            (
                vec![ChangeOp::CreateNode {
                    id,
                    kind: node_kind.clone(),
                    title: title.to_owned(),
                    description: None,
                    properties: Map::new(),
                }],
                format!("Create {node_kind} {}", quoted(title)),
            )
        }
        GraphEditVm::ArchiveNode { node_id } | GraphEditVm::RestoreNode { node_id } => {
            let archive = matches!(edit, GraphEditVm::ArchiveNode { .. });
            let now = current(graph, overlay, node_id)?;
            // One only a waiting edit creates is taken back with that edit.
            if now.node.pending && !archive {
                return Err("This node is not on the server yet: wait for it to sync.".to_owned());
            }
            // One an edit still waiting archives is brought back with that edit.
            let active = now.node.lifecycle == "active" && !overlay.archiving(node_id);
            if now.node.merged_into.is_some() {
                return Err("This node was merged into another.".to_owned());
            }
            if archive != active {
                return Err(if archive {
                    "This node is already archived.".to_owned()
                } else {
                    "This node is not archived.".to_owned()
                });
            }
            let summary = format!(
                "{} {}",
                if archive { "Archive" } else { "Restore" },
                quoted(&now.node.title)
            );
            let (id, expected_revision) = (node_id.clone(), now.revision);
            let op = if archive {
                ChangeOp::ArchiveNode {
                    id,
                    expected_revision,
                }
            } else {
                ChangeOp::UnarchiveNode {
                    id,
                    expected_revision,
                }
            };
            (vec![op], summary)
        }
        GraphEditVm::CreateEntryNode { entry_id, title } => {
            if !is_ulid(entry_id) {
                return Err("This item cannot have a node.".to_owned());
            }
            let title = title.trim();
            if title.is_empty() {
                return Err("A node needs a title.".to_owned());
            }
            if graph
                .node_of_entry(entry_id)
                .map_err(|e| e.sentence())?
                .is_some()
            {
                return Err("This item already has a node: reload to see it.".to_owned());
            }
            let id = mint();
            created_node = Some(id.clone());
            if entry_kind(entry_id) == Some(EntryKind::Dir) {
                (
                    vec![collection_node(&id, graph.domain, entry_id, title)],
                    format!("Create a collection for {}", quoted(title)),
                )
            } else {
                (
                    vec![resource_node(&id, graph.domain, entry_id, title)],
                    format!("Create a node for {}", quoted(title)),
                )
            }
        }
        GraphEditVm::AddEntry {
            entry_id,
            text,
            target,
            written: begun,
            said,
        } => {
            let asked = entry_edits::Adding {
                entry: entry_id,
                text: text.as_deref(),
                target: target.as_deref(),
                written: *begun == Some(true),
                said: said.as_ref(),
                variant_of: None,
            };
            let added = entry_edits::add(graph, overlay, &asked, mint)?;
            created_node = added.node;
            written.extend(added.written);
            (added.ops, added.summary)
        }
        GraphEditVm::HoldEntry { node_id } => entry_edits::hold(graph, overlay, node_id, mint)?,
        GraphEditVm::FileEntry {
            entry_id,
            folder,
            named,
        } => {
            let asked = entry_edits::Filing {
                entry: entry_id,
                folder: folder.as_deref(),
                named: named.as_deref(),
            };
            let done = entry_edits::file(graph, overlay, &asked, mint)?;
            created_node = done.node;
            filed = Some(done.filed);
            note = done.note.map(str::to_owned);
            unread = note.is_some();
            (done.ops, done.summary)
        }
        GraphEditVm::UnfileEntry {
            entry_id,
            folder,
            filed,
        } => {
            let (ops, summary, said) =
                entry_edits::unfile(graph, overlay, (entry_id, folder), filed.as_deref(), mint)?;
            note = (!said.is_empty()).then(|| said.join(" "));
            (ops, summary)
        }
        GraphEditVm::SyncDocument {
            node_id,
            before,
            text,
        } => entry_edits::sync(graph, overlay, node_id, before, text, mint)?,
        GraphEditVm::SetFields {
            node_id,
            title,
            description,
            add_tags,
            remove_tags,
        } => notes::set(
            graph,
            overlay,
            node_id,
            &notes::Fields {
                title: title.as_deref(),
                description: description.as_deref(),
                add: add_tags,
                remove: remove_tags,
            },
        )?,
        GraphEditVm::ArchiveTree { node_id } => entry_edits::archive_tree(graph, overlay, node_id)?,
        GraphEditVm::SetPriority { node_id, priority } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            // A number inside the band is a place someone gave it: kept, and
            // given back when a waiting edit never sent had moved it.
            let inside = |value: Option<&Value>| {
                let number = value.and_then(crate::river::number);
                number.filter(|_| crate::river::priority(number) == *priority)
            };
            let accepted = inside(now.node.properties.get(PRIORITY));
            let waiting = overlay.waiting_property(node_id, PRIORITY);
            let has = match &waiting {
                Some(value) => inside(value.as_ref()),
                None => accepted,
            };
            if has.is_some() {
                return Err("It already has that priority.".to_owned());
            }
            let value = json!(accepted.unwrap_or(crate::river::number_of(*priority)));
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
                set_properties.insert(PRIORITY.to_owned(), value);
            }
            let band = match priority {
                GraphRiverPriority::High => "high",
                GraphRiverPriority::Normal => "normal",
                GraphRiverPriority::Low => "low",
            };
            (vec![op], format!("Set the priority to {band}"))
        }
        GraphEditVm::SetView {
            node_id,
            mode,
            rows,
            sort,
        } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            // A waiting edit never sent that sets this node's `okf:extra`
            // is what this one joins: merge onto its value, not the
            // replica's, so neither edit's fields are lost.
            let waiting = overlay.waiting_property(node_id, EXTRA);
            let before = match &waiting {
                Some(value) => value.as_ref(),
                None => now.node.properties.get(EXTRA),
            };
            let extra = view_update(&now.node, before, *mode, *rows, sort.as_deref())?;
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
                set_properties.insert(EXTRA.to_owned(), extra);
            }
            (vec![op], "Change the view".to_owned())
        }
        GraphEditVm::AddTopic { .. } => {
            let (made, ops, summary) = topic_edits::add(graph, overlay, edit, mint)?;
            created_node = Some(made);
            (ops, summary)
        }
        GraphEditVm::MoveTopic { node_id, from, to } => {
            topic_edits::move_page(graph, overlay, node_id, from, to)?
        }
        GraphEditVm::SetRules {
            node_id,
            rules,
            before,
        } => {
            let (made, ops, summary) =
                rules::set(graph, overlay, node_id, rules, before.as_deref(), mint)?;
            created_node = made;
            (ops, summary)
        }
    };
    let made = (created_node, written);
    let files = matches!(
        edit,
        GraphEditVm::FileEntry { .. }
            | GraphEditVm::UnfileEntry { .. }
            | GraphEditVm::SetFields { .. }
    );
    Ok(Planned {
        filed,
        note,
        unread,
        ..planned(graph, overlay, ops, summary, made, files)?
    })
}

/// The change `tie` is, as [`plan`] says an edit's; [`UNCHANGED`] when the two are
/// tied already.
pub fn plan_tie(
    graph: &Graph<'_>,
    overlay: &Overlay,
    tie: &ties::Tie,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let (ops, summary, created_node) = ties::plan(graph, overlay, tie, mint)?;
    // A marked node of a waiting edit it joins is kept beside the queue already.
    let made = (created_node, Vec::new());
    planned(graph, overlay, ops, summary, made, false)
}

/// The change `edit` is (D-90), as [`plan`] says an edit's: a name given, changed or
/// taken away, or a new file tied to its main file.
pub fn plan_version(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphVersionEditVm,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let mut note = None;
    let (created_node, ops, summary) = match edit {
        GraphVersionEditVm::Name {
            entry_id,
            revision,
            name,
        } => {
            note = name.is_none().then(|| version_edits::UNNAMED.to_owned());
            let at = (entry_id.as_str(), revision.as_str());
            version_edits::name(graph, overlay, at, name.as_deref(), mint)?
        }
        GraphVersionEditVm::Variant { entry_id, of } => {
            let asked = entry_edits::Adding {
                entry: entry_id,
                text: None,
                target: None,
                written: false,
                said: None,
                variant_of: Some(of),
            };
            let added = entry_edits::add(graph, overlay, &asked, mint)?;
            (added.node, added.ops, added.summary)
        }
    };
    let made = (created_node, Vec::new());
    Ok(Planned {
        note,
        ..planned(graph, overlay, ops, summary, made, true)?
    })
}

/// The change that ties a result handed in (D-80), as [`plan`] says an edit's;
/// [`UNCHANGED`] when nothing is left of it.
pub fn plan_hand_in(
    graph: &Graph<'_>,
    overlay: &Overlay,
    asked: &keeper_files_api::hand_in::HandIn,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let (created_node, ops, summary) = entry_edits::handed_in(graph, overlay, asked, mint)?;
    let made = (created_node, Vec::new());
    planned(graph, overlay, ops, summary, made, false)
}

/// `ops` as one change over the waiting edits it joins; `summary` words it,
/// `created_node` is the node it makes, when it makes one, and `written` what the
/// file of that one holds, when it is marked. Of one that `files` an item, or
/// takes that back, sets the fields of a note or names a version, what the node says already is
/// left out once it is joined: an undo of a filing never sent sets back what was
/// never changed, and so does a title typed back.
fn planned(
    graph: &Graph<'_>,
    overlay: &Overlay,
    ops: Vec<ChangeOp>,
    summary: String,
    (created_node, written): (Option<String>, Vec<Written>),
    files: bool,
) -> Result<Planned, String> {
    let lifecycle = |id: &str| {
        current(graph, overlay, id)
            .ok()
            .map(|c| c.lifecycle_revision)
    };
    let moved = moves(graph, &ops, &lifecycle);
    // An edit of something a waiting edit changes is never planned on the
    // revision that one would leave: it joins it while it was never sent,
    // and waits for it while it is being sent.
    let under: Vec<&Pending> = overlay
        .pending
        .iter()
        .filter(|p| waiting(p.intent.state) && p.change.is_some() && p.moves.under(&moved))
        .collect();
    if under.iter().any(|p| !p.intent.state.never_sent()) {
        return Err(SENDING.to_owned());
    }
    let (ops, summary, replaces) = if under.is_empty() {
        (ops, summary, Vec::new())
    } else {
        let mut joined: Vec<ChangeOp> = Vec::new();
        let mut summaries = Vec::new();
        for pending in &under {
            if let Some(change) = &pending.change {
                joined = fold(joined, change.ops().to_vec())?;
            }
            summaries.extend(pending.summary.clone());
        }
        summaries.push(summary);
        let mut ops = fold(joined, ops)?;
        if files {
            ops.retain_mut(|op| !says_nothing_new(graph, op));
        }
        (
            ops,
            summaries.join("; "),
            under
                .iter()
                .filter_map(|p| {
                    Some(Joined {
                        request_id: p.intent.request_id.clone(),
                        change: p.change.clone()?,
                    })
                })
                .collect(),
        )
    };
    if let (true, Some(first)) = (ops.is_empty(), replaces.first()) {
        return Ok(Planned {
            change: first.change.clone(),
            summary,
            moves: Moves::default(),
            created_node: None,
            replaces,
            written: Vec::new(),
            filed: None,
            note: None,
            unread: false,
            takes_back: true,
        });
    }
    let change = Change::new(ops, None, None, normalise).map_err(refused)?;
    let mut moved = moves(graph, change.ops(), &lifecycle);
    // The new node of a connection is named too; an edge archived or
    // restored names both its nodes.
    if let Some(id) = &created_node {
        moved.named.insert(id.clone());
    }
    Ok(Planned {
        change,
        summary,
        moves: moved,
        created_node,
        replaces,
        written,
        filed: None,
        note: None,
        unread: false,
        takes_back: false,
    })
}

/// Take out of `op`, an update of a node, what the node holds already, as the
/// server has it: whether nothing is left of it. Where the server's own row is
/// not here yet, nobody can say.
fn says_nothing_new(graph: &Graph<'_>, op: &mut ChangeOp) -> bool {
    let ChangeOp::UpdateNode {
        id,
        expected_revision,
        set,
        set_properties,
        remove_properties,
    } = op
    else {
        return false;
    };
    let Ok(Some(node)) = graph.node(id) else {
        return false;
    };
    if node.revision != *expected_revision {
        return false;
    }
    if set.title.as_ref() == Some(&node.title) {
        set.title = None;
    }
    // A description made by a machine is a person's once a person sets it.
    if set.description.as_ref() == Some(&node.description) && node.description_source_id.is_none() {
        set.description = None;
    }
    set_properties.retain(|key, value| node.properties.get(key) != Some(value));
    remove_properties.retain(|key| node.properties.contains_key(key));
    *set == NodeFields::default() && set_properties.is_empty() && remove_properties.is_empty()
}

/// The `create_node` of folder entry `entry_id`'s `Collection` node `id` in
/// `domain`, titled `title`: its `okf:directory` names the entry.
fn collection_node(id: &str, domain: &str, entry_id: &str, title: &str) -> ChangeOp {
    let mut properties = Map::new();
    properties.insert(
        file_ref::DIRECTORY.to_owned(),
        Value::String(file_ref::text(domain, entry_id)),
    );
    ChangeOp::CreateNode {
        id: id.to_owned(),
        kind: "Collection".to_owned(),
        title: title.to_owned(),
        description: None,
        properties,
    }
}

/// The relation a collection holds its members by.
const CONTAINS: &str = "contains";
/// Where a collection's view lives: `okf:extra.keeper.view` (RJ/AD-5).
const EXTRA: &str = "okf:extra";

/// `before` (`node`'s `okf:extra`, as accepted or as a waiting edit sets
/// it) with the given view fields merged into
/// `keeper.view` (RJ/AD-5): every other key of `okf:extra`, and of
/// `keeper`, stays as it was; a `view` that is no object starts afresh.
/// Refused for a node that is no collection, with no field given, a field
/// out of bounds, an `okf:extra` or `keeper` that is no object (left as it
/// is), or a view already so.
fn view_update(
    node: &NodeRow,
    before: Option<&Value>,
    mode: Option<GraphStoneMode>,
    rows: Option<u32>,
    sort: Option<&str>,
) -> Result<Value, String> {
    if node.kind != "Collection" {
        return Err("Only a collection has a view.".to_owned());
    }
    if mode.is_none() && rows.is_none() && sort.is_none() {
        return Err("Choose what the view shows: its display, rows or sort.".to_owned());
    }
    let max_rows = keeper_graph_api::RIVER_LIMITS.max_rows;
    if rows.is_some_and(|rows| !(1..=max_rows).contains(&rows)) {
        return Err(format!("A stone shows 1 to {max_rows} rows."));
    }
    let sort = sort.map(str::trim);
    if sort.is_some_and(|sort| !crate::river::sort_ok(sort)) {
        return Err("A view sorts by order, title, date or a property name.".to_owned());
    }
    let mut extra = match before {
        None => Map::new(),
        Some(Value::Object(extra)) => extra.clone(),
        Some(_) => {
            return Err("okf:extra is not an object on this node: it is left as it is.".to_owned())
        }
    };
    let mut keeper = match extra.get("keeper") {
        None => Map::new(),
        Some(Value::Object(keeper)) => keeper.clone(),
        Some(_) => {
            return Err(
                "okf:extra.keeper is not an object on this node: it is left as it is.".to_owned(),
            )
        }
    };
    let mut view = match keeper.get("view") {
        Some(Value::Object(view)) => view.clone(),
        _ => Map::new(),
    };
    if let Some(mode) = mode {
        view.insert(
            "mode".to_owned(),
            serde_json::to_value(mode).map_err(|e| e.to_string())?,
        );
    }
    if let Some(rows) = rows {
        view.insert("rows".to_owned(), json!(rows));
    }
    if let Some(sort) = sort {
        view.insert("sort".to_owned(), json!(sort));
    }
    keeper.insert("view".to_owned(), Value::Object(view));
    extra.insert("keeper".to_owned(), Value::Object(keeper));
    let extra = Value::Object(extra);
    if before == Some(&extra) {
        return Err("That is already its view.".to_owned());
    }
    Ok(extra)
}

/// Said of an edit that cannot be one change with the waiting edit of the
/// same node it would join.
const NOT_JOINED: &str = "This edit cannot join the edit of this node still waiting to sync: \
     make it once that one is saved.";

/// `later` joined to `ops` (one change sent instead of two, as if made at
/// once): an update of a node `ops` creates goes into its creation, one of
/// a node `ops` updates into that update, a tag or archive `later` undoes
/// drops both, archiving a node `ops` creates drops all that `ops` say of it,
/// and every precondition `later` names for what `ops` names is the one `ops`
/// named (a node created there is named `null`). `Err`: they cannot be one
/// change, or `later` asks again for what waits.
fn fold(mut ops: Vec<ChangeOp>, later: Vec<ChangeOp>) -> Result<Vec<ChangeOp>, String> {
    for op in later {
        let created = |ops: &[ChangeOp], id: &str| {
            ops.iter()
                .any(|o| matches!(o, ChangeOp::CreateNode { id: made, .. } if made == id))
        };
        let named = |ops: &[ChangeOp], id: &str| -> Option<String> {
            ops.iter().find_map(|o| match o {
                ChangeOp::UpdateNode {
                    id: n,
                    expected_revision,
                    ..
                }
                | ChangeOp::ArchiveNode {
                    id: n,
                    expected_revision,
                }
                | ChangeOp::UnarchiveNode {
                    id: n,
                    expected_revision,
                } if n == id => Some(expected_revision.clone()),
                ChangeOp::AddTag {
                    node_id,
                    expected_revision: Some(r),
                    ..
                }
                | ChangeOp::RemoveTag {
                    node_id,
                    expected_revision: Some(r),
                    ..
                } if node_id == id => Some(r.clone()),
                _ => None,
            })
        };
        let explicit = |ops: &[ChangeOp], id: &str| {
            ops.iter().position(|o| match o {
                ChangeOp::CreateNode { id: n, .. }
                | ChangeOp::UpdateNode { id: n, .. }
                | ChangeOp::ArchiveNode { id: n, .. }
                | ChangeOp::UnarchiveNode { id: n, .. } => n == id,
                _ => false,
            })
        };
        let archive_node = matches!(op, ChangeOp::ArchiveNode { .. });
        match op {
            ChangeOp::UpdateNode {
                id,
                expected_revision,
                set,
                set_properties,
                remove_properties,
            } => match explicit(&ops, &id).map(|at| &mut ops[at]) {
                Some(ChangeOp::CreateNode {
                    title,
                    description,
                    properties,
                    ..
                }) => {
                    if let Some(new) = set.title {
                        *title = new;
                    }
                    if let Some(new) = set.description {
                        *description = new;
                    }
                    properties.extend(set_properties);
                    for key in &remove_properties {
                        properties.remove(key);
                    }
                }
                Some(ChangeOp::UpdateNode {
                    set: was,
                    set_properties: setting,
                    remove_properties: removing,
                    ..
                }) => {
                    was.title = set.title.or(was.title.take());
                    if set.description.is_some() {
                        was.description = set.description;
                        was.description_source = set.description_source;
                    }
                    for (key, value) in set_properties {
                        removing.retain(|k| *k != key);
                        setting.insert(key, value);
                    }
                    for key in remove_properties {
                        setting.remove(&key);
                        if !removing.contains(&key) {
                            removing.push(key);
                        }
                    }
                }
                Some(_) => return Err(NOT_JOINED.to_owned()),
                None => ops.push(ChangeOp::UpdateNode {
                    expected_revision: named(&ops, &id).unwrap_or(expected_revision),
                    id,
                    set,
                    set_properties,
                    remove_properties,
                }),
            },
            ChangeOp::ArchiveNode {
                id,
                expected_revision,
            }
            | ChangeOp::UnarchiveNode {
                id,
                expected_revision,
            } => {
                let archive = archive_node;
                match explicit(&ops, &id) {
                    Some(at) => match &ops[at] {
                        ChangeOp::ArchiveNode { .. } if !archive => {
                            ops.remove(at);
                        }
                        ChangeOp::UnarchiveNode { .. } if archive => {
                            ops.remove(at);
                        }
                        ChangeOp::CreateNode { .. } if archive => {
                            // What waits here inside it would be left nowhere.
                            let holds = |o: &ChangeOp| {
                                matches!(o, ChangeOp::CreateEdge { from_id, to_id, edge_type, .. }
                                    if *from_id == id && edge_type == CONTAINS
                                        && created(&ops, to_id))
                            };
                            if ops.iter().any(holds) {
                                return Err(NOT_JOINED.to_owned());
                            }
                            let tied = ties::tied_stands(&ops);
                            ops.retain(|op| !says_of(op, &id));
                            // What was made only to be tied to it is made no more.
                            let left = ties::tied_stands(&ops);
                            for alone in tied.difference(&left) {
                                ops.retain(|op| !says_of(op, alone));
                            }
                        }
                        _ => return Err(NOT_JOINED.to_owned()),
                    },
                    None => {
                        let expected_revision = named(&ops, &id).unwrap_or(expected_revision);
                        ops.push(if archive {
                            ChangeOp::ArchiveNode {
                                id,
                                expected_revision,
                            }
                        } else {
                            ChangeOp::UnarchiveNode {
                                id,
                                expected_revision,
                            }
                        });
                    }
                }
            }
            ChangeOp::AddTag {
                ref node_id,
                ref tag,
                ..
            }
            | ChangeOp::RemoveTag {
                ref node_id,
                ref tag,
                ..
            } => {
                let add = matches!(op, ChangeOp::AddTag { .. });
                let canonical = normalise(tag);
                let same = ops.iter().position(|o| match o {
                    ChangeOp::AddTag {
                        node_id: n, tag: t, ..
                    }
                    | ChangeOp::RemoveTag {
                        node_id: n, tag: t, ..
                    } => n == node_id && normalise(t) == canonical,
                    _ => false,
                });
                if let Some(at) = same {
                    if matches!(ops[at], ChangeOp::AddTag { .. }) == add {
                        return Err("That is already waiting to sync.".to_owned());
                    }
                    ops.remove(at);
                    continue;
                }
                let expected = if created(&ops, node_id) {
                    None
                } else {
                    named(&ops, node_id).or_else(|| match &op {
                        ChangeOp::AddTag {
                            expected_revision, ..
                        }
                        | ChangeOp::RemoveTag {
                            expected_revision, ..
                        } => expected_revision.clone(),
                        _ => None,
                    })
                };
                let (node_id, tag) = (node_id.clone(), tag.clone());
                ops.push(if add {
                    ChangeOp::AddTag {
                        node_id,
                        tag,
                        expected_revision: expected,
                    }
                } else {
                    ChangeOp::RemoveTag {
                        node_id,
                        tag,
                        expected_revision: expected,
                    }
                });
            }
            ChangeOp::CreateEdge {
                id,
                from_id,
                to_id,
                edge_type,
                properties,
                from_lifecycle_revision,
                to_lifecycle_revision,
            } => {
                let end = |node: &str, named: Option<String>| {
                    if created(&ops, node) {
                        None
                    } else {
                        named
                    }
                };
                let from_lifecycle_revision = end(&from_id, from_lifecycle_revision);
                let to_lifecycle_revision = end(&to_id, to_lifecycle_revision);
                ops.push(ChangeOp::CreateEdge {
                    id,
                    from_id,
                    to_id,
                    edge_type,
                    properties,
                    from_lifecycle_revision,
                    to_lifecycle_revision,
                });
            }
            ChangeOp::ArchiveEdge { ref id, .. } | ChangeOp::UnarchiveEdge { ref id, .. } => {
                let archive = matches!(op, ChangeOp::ArchiveEdge { .. });
                // One that was never made is not made and archived: neither.
                let making = ops
                    .iter()
                    .position(|o| matches!(o, ChangeOp::CreateEdge { id: made, .. } if made == id));
                if let (true, Some(at)) = (archive, making) {
                    ops.remove(at);
                    continue;
                }
                let same = ops.iter().position(|o| {
                    matches!(o, ChangeOp::ArchiveEdge { id: e, .. }
                        | ChangeOp::UnarchiveEdge { id: e, .. } if e == id)
                });
                match same {
                    Some(at) if matches!(ops[at], ChangeOp::ArchiveEdge { .. }) == archive => {
                        return Err("That is already waiting to sync.".to_owned());
                    }
                    Some(at) => {
                        ops.remove(at);
                    }
                    None => ops.push(op),
                }
            }
            // A text written twice is written once, over what the first one had.
            ChangeOp::UpdateContent {
                id,
                owner_node_id,
                expected_revision,
                body,
            } => {
                let same = ops.iter_mut().find_map(|o| match o {
                    ChangeOp::CreateContent { id: c, body, .. }
                    | ChangeOp::UpdateContent { id: c, body, .. }
                        if *c == id =>
                    {
                        Some(body)
                    }
                    _ => None,
                });
                match same {
                    Some(was) => *was = body,
                    None => ops.push(ChangeOp::UpdateContent {
                        id,
                        owner_node_id,
                        expected_revision,
                        body,
                    }),
                }
            }
            other => ops.push(other),
        }
    }
    Ok(ops)
}

/// Whether `op`, of a change that creates node `id`, creates it or says
/// something of it.
fn says_of(op: &ChangeOp, id: &str) -> bool {
    match op {
        ChangeOp::CreateNode { id: node, .. }
        | ChangeOp::AddTag { node_id: node, .. }
        | ChangeOp::RemoveTag { node_id: node, .. }
        | ChangeOp::CreateContent {
            owner_node_id: node,
            ..
        }
        | ChangeOp::UpdateContent {
            owner_node_id: node,
            ..
        } => node == id,
        ChangeOp::CreateEdge { from_id, to_id, .. } => from_id == id || to_id == id,
        _ => false,
    }
}

fn refused(refusal: Refusal) -> String {
    match refusal {
        Refusal::ChangeLimit => "This edit is too large for one change.".to_owned(),
        _ => "This edit breaks the graph's rules: check the names and values.".to_owned(),
    }
}

/// What keeping `planned` came to: the graph module's `graph.enqueue`
/// answer.
#[must_use]
pub fn kept(reply: &Reply, planned: &Planned) -> GraphEditResultVm {
    match reply {
        Ok(answer) => match answer.get("request_id").and_then(Value::as_str) {
            Some(request_id) => GraphEditResultVm {
                kept: true,
                request_id: Some(request_id.to_owned()),
                sentence: format!(
                    "{}: kept on this device and sent to the server as soon as it can be reached.",
                    planned.summary
                ),
                created_node: planned.created_node.clone(),
            },
            None => GraphEditResultVm {
                kept: false,
                request_id: None,
                sentence: "Not kept: the graph's queue gave no request.".to_owned(),
                created_node: None,
            },
        },
        Err(error) => GraphEditResultVm {
            kept: false,
            request_id: None,
            sentence: match error.reason.as_str() {
                "forbidden" => "This domain's graph is locked on this device: its access was \
                     withdrawn or refused. Nothing was kept."
                    .to_owned(),
                "unknown_domain" => "This domain is not open on this device.".to_owned(),
                _ => format!("Not kept: {}.", error.detail),
            },
            created_node: None,
        },
    }
}

/// Keep `planned` in the domain's graph queue through the graph module:
/// `call` dispatches `graph.enqueue`, then `graph.discard` for each waiting
/// edit the change holds as well (each input names `target`). Refused
/// before anything is asked while the server refuses this device (`link`):
/// the module would take that as a credential fence and lock every edit
/// waiting here.
///
/// A joined edit may have changed between planning and keeping: the send
/// driver took it (it left the never-sent state, so it cannot be
/// withdrawn), or this device's identity changed and the queue suspended
/// it (withdrawn, it says so). Either way the change just kept must not
/// stand on it, so it is withdrawn, but only after each joined edit it
/// already withdrew that was never sent is kept again as it was: at every
/// moment an open entry holds those edits. A suspended edit is never kept
/// again (that would send it under another identity). When a joined edit
/// cannot be kept again, or the change just kept was itself taken
/// meanwhile, the change stays kept beside the edit being sent: they name
/// the same revisions, so at most one of them is accepted, and the person
/// is told this one may come back as changed elsewhere.
pub async fn keep<F, Fut>(
    planned: &Planned,
    link: LinkState,
    target: &Value,
    call: F,
) -> GraphEditResultVm
where
    F: Fn(&'static str, Value) -> Fut,
    Fut: Future<Output = Reply>,
{
    if link == LinkState::Refused {
        return not_kept(REFUSED_DEVICE);
    }
    let enqueue = |change: &Change| {
        let mut input = change.payload();
        if let Value::Object(fields) = &mut input {
            fields.insert("target".to_owned(), target.clone());
        }
        call("graph.enqueue", input)
    };
    let discard = |request_id: &str| {
        call(
            "graph.discard",
            json!({"target": target, "request_id": request_id}),
        )
    };
    let vm = if planned.takes_back {
        GraphEditResultVm {
            kept: true,
            request_id: None,
            sentence: TAKEN_BACK.to_owned(),
            created_node: None,
        }
    } else {
        kept(&enqueue(&planned.change).await, planned)
    };
    let own = vm.request_id.clone().filter(|_| vm.kept);
    if own.is_none() && !planned.takes_back {
        return vm;
    }
    let mut withdrawn: Vec<&Joined> = Vec::new();
    let mut changed = None;
    for joined in &planned.replaces {
        match discard(&joined.request_id).await {
            Ok(answer) if was_never_sent(&answer) => withdrawn.push(joined),
            Ok(_) => {
                tracing::info!(request_id = %joined.request_id,
                    "graph: a joined edit was suspended meanwhile; it is not kept again");
                changed = Some(ACCOUNT_CHANGED);
                break;
            }
            Err(error) => {
                tracing::info!(request_id = %joined.request_id, reason = %error.reason,
                    "graph: a joined edit is being sent; the edit joining it is withdrawn");
                changed = Some(SENDING);
                break;
            }
        }
    }
    let Some(sentence) = changed else {
        return vm;
    };
    let beside = || GraphEditResultVm {
        sentence: format!("{}: {BESIDE}", planned.summary),
        ..vm.clone()
    };
    for earlier in withdrawn {
        if let Err(error) = enqueue(&earlier.change).await {
            tracing::warn!(request_id = %earlier.request_id, reason = %error.reason,
                "graph: a withdrawn joined edit was not kept again; the edit holding it stays");
            return beside();
        }
    }
    if let Some(own) = own {
        if let Err(error) = discard(&own).await {
            tracing::warn!(request_id = %own, reason = %error.reason,
                "graph: the joining edit was taken too; at most one of them is accepted");
            return beside();
        }
    }
    not_kept(sentence)
}

fn not_kept(sentence: &str) -> GraphEditResultVm {
    GraphEditResultVm {
        kept: false,
        request_id: None,
        sentence: sentence.to_owned(),
        created_node: None,
    }
}

/// Whether `graph.discard` withdrew an entry never sent (`was`), which may
/// be kept again under a new request id.
fn was_never_sent(answer: &Value) -> bool {
    answer
        .get("was")
        .and_then(Value::as_str)
        .is_some_and(|was| was == State::Queued.as_str() || was == State::AwaitingApproval.as_str())
}

/// One change's operations, worded (for an edit whose summary this run
/// does not remember).
#[must_use]
pub fn describe(graph: &Graph<'_>, change: &Change) -> String {
    let title = |id: &str| -> String {
        let created = change.ops().iter().find_map(|op| match op {
            ChangeOp::CreateNode {
                id: made, title, ..
            } if made == id => Some(title.clone()),
            _ => None,
        });
        created
            .or_else(|| graph.node(id).ok().flatten().map(|n| n.title))
            .map_or_else(|| "a node".to_owned(), |t| quoted(&t))
    };
    let words: Vec<String> = change
        .ops()
        .iter()
        .enumerate()
        .map(|(i, op)| match op {
            ChangeOp::CreateNode { kind, title, .. } => format!("Create {kind} {}", quoted(title)),
            ChangeOp::UpdateNode {
                set,
                set_properties,
                remove_properties,
                ..
            } => {
                let mut parts = Vec::new();
                if let Some(t) = &set.title {
                    parts.push(format!("Rename to {}", quoted(t)));
                }
                match &set.description {
                    Some(Some(_)) => parts.push("Change the description".to_owned()),
                    Some(None) => parts.push("Clear the description".to_owned()),
                    None => {}
                }
                parts.extend(set_properties.keys().map(|k| format!("Set {k}")));
                parts.extend(remove_properties.iter().map(|k| format!("Remove {k}")));
                parts.join(", ")
            }
            ChangeOp::ArchiveNode { id, .. } => format!("Archive {}", title(id)),
            ChangeOp::UnarchiveNode { id, .. } => format!("Restore {}", title(id)),
            ChangeOp::CreateEdge {
                from_id,
                to_id,
                edge_type,
                ..
            } => format!("Connect {} —{edge_type}→ {}", title(from_id), title(to_id)),
            ChangeOp::ArchiveEdge { .. } => "Archive a connection".to_owned(),
            ChangeOp::UnarchiveEdge { .. } => "Restore a connection".to_owned(),
            ChangeOp::AddTag { tag, .. } => format!(
                "Add the tag {}",
                quoted(change.canonical_tag(i).unwrap_or(tag))
            ),
            ChangeOp::RemoveTag { tag, .. } => format!(
                "Remove the tag {}",
                quoted(change.canonical_tag(i).unwrap_or(tag))
            ),
            ChangeOp::CreateContent { owner_node_id, .. }
            | ChangeOp::UpdateContent { owner_node_id, .. } => {
                format!("Write the text of {}", title(owner_node_id))
            }
            _ => "Change the graph".to_owned(),
        })
        .filter(|w| !w.is_empty())
        .collect();
    words.join("; ")
}
