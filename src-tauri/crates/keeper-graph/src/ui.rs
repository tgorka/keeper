//! keeper's own Graph view over a domain this device holds (feature
//! `module`): what the node panel, the structure view, the collections
//! outline and the autocomplete show, and the changes a person's edits are.
//!
//! **Offline first.** Every read here is the domain's local replica
//! (`kg_*` rows under the `kg_graph` unit, [`Replica::query`]); nothing
//! asks the server. An edit becomes a [`Change`] here and is kept by the
//! caller in the domain's durable intent queue (`graph.enqueue` through the
//! graph module, so the module's fences apply), and sent by `graph.resume`
//! once the link is up. Its preconditions are the replica's revisions,
//! moved on by the edits of this device still waiting ahead of it
//! ([`Overlay`]): a change moves each node or edge it touches by exactly
//! one revision (the protocol's candidate rule), so an edit made offline
//! after another of the same node names the revision the first leaves.
//!
//! **Pending is never accepted.** An intent waiting in the queue is shown
//! beside the replica's rows (`pending`), never merged into them; once the
//! server resolves it, its outcome is worded here ([`intent_sentence`]) and
//! the replica's rows take over.

use std::collections::{BTreeMap, BTreeSet};

use keeper_graph_api::{
    GraphCollectionItemVm, GraphCollectionsVm, GraphConnectionVm, GraphDomainVm, GraphEditResultVm,
    GraphEditVm, GraphFileVm, GraphIntentVm, GraphNeighbourhoodVm, GraphNodeAnswerVm,
    GraphNodeRefVm, GraphNodeVm, GraphPendingVm, GraphPropertyVm, GraphStructureEdgeVm,
    GraphStructureNodeVm, GraphSuggestField, GraphSuggestionsVm, GraphTagSuggestionVm, GraphTagVm,
    GraphTargetVm, GraphValueInput, GraphValueKind,
};
use keeper_ports::{LinkState, Replica, ReplicaError, Unit};
use keeper_runtime_api::Reply;
use serde_json::{json, Map, Value};

use crate::annotation::resource_node;
use crate::protocol::change::{Change, ChangeOp, NodeFields};
use crate::protocol::file_ref::{self, SUMMARY};
use crate::protocol::generated::{
    read_node, revision_text, GENERATED_TITLE, GENERATOR_NAME, MODEL_NAME, SOURCE_NAME,
};
use crate::protocol::scope::GRAPH_VARIABLE;
use crate::protocol::tag::normalise;
use crate::protocol::value::{property_key, RESERVED_MEMBERS};
use crate::protocol::vocabulary::{stored_edge_type, stored_node_kind, RESERVED_RELATIONS};
use crate::protocol::walk::GeneratedField;
use crate::protocol::{is_ulid, Refusal};
use crate::queue::{Intent, State};

/// The most nodes the structure view draws; beyond it the view says so.
pub const MAX_STRUCTURE_NODES: usize = 300;
/// The most items one answer lists (search, collections, suggestions).
pub const MAX_LIST: usize = 200;
/// Ids bound per SQL `IN (…)`.
const CHUNK: usize = 400;
/// How many nodes' properties are read for the keys in use.
const KEY_SAMPLE: usize = 500;

/// Said when the domain's graph rows are not on this device.
pub const NOT_HERE: &str = "This domain's graph is not on this device yet. It arrives with the \
     domain's next sync; until then there is nothing to show or edit.";
/// Said when a node is neither accepted here nor made by an edit waiting.
pub const NO_NODE: &str = "This node is not in the graph on this device.";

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

/// Whether decimal position `at` is at or past `seq`.
fn reached(at: &str, seq: &str) -> bool {
    let (at, seq) = (at.trim_start_matches('0'), seq.trim_start_matches('0'));
    (at.len(), at) >= (seq.len(), seq)
}

fn quoted(text: &str) -> String {
    format!("“{text}”")
}

/// One domain's graph rows on this device.
pub struct Graph<'a> {
    replica: &'a dyn Replica,
    domain: &'a str,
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

impl<'a> Graph<'a> {
    #[must_use]
    pub fn new(replica: &'a dyn Replica, domain: &'a str) -> Self {
        Self { replica, domain }
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Rows, ReadError> {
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
        self.replica
            .granted("kg_nodes", GRAPH_VARIABLE)
            .is_ok_and(|granted| granted.iter().any(|d| d == self.domain))
            || self
                .query(
                    "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 LIMIT 1",
                    &[json!(self.domain)],
                )
                .is_ok_and(|rows| !rows.is_empty())
    }

    /// The accepted position the replica holds (`kg_head`), if any.
    #[must_use]
    pub fn head(&self) -> Option<String> {
        self.query(
            "SELECT graph_seq FROM kg_head WHERE graph = ?1",
            &[json!(self.domain)],
        )
        .ok()?
        .first()
        .and_then(|row| row.get("graph_seq"))
        .and_then(revision_text)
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

    /// The edges touching any of `ids`, active only unless `archived`.
    fn edges_of(&self, ids: &[String], archived: bool) -> Result<Vec<EdgeRow>, ReadError> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for chunk in ids.chunks(CHUNK / 2) {
            let list = placeholders(chunk.len());
            let lifecycle = if archived {
                ""
            } else {
                " AND lifecycle = 'active'"
            };
            let sql = format!(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ? AND (from_id IN ({list}) OR to_id IN ({list})){lifecycle} \
                 ORDER BY type, id"
            );
            let mut params = vec![json!(self.domain)];
            params.extend(chunk.iter().map(|id| json!(id)));
            params.extend(chunk.iter().map(|id| json!(id)));
            for row in self.query(&sql, &params)? {
                if let Some(edge) = EdgeRow::of(&row) {
                    if seen.insert(edge.id.clone()) {
                        out.push(edge);
                    }
                }
            }
        }
        Ok(out)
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

    /// The entries `id` stands for.
    fn entries_of(&self, id: &str) -> Result<Vec<String>, ReadError> {
        Ok(self
            .query(
                "SELECT entry_id FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2 \
                 ORDER BY entry_id",
                &[json!(self.domain), json!(id)],
            )?
            .iter()
            .filter_map(|row| text(row, "entry_id"))
            .collect())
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

/// What a change moves: the nodes whose revision it moves, those whose
/// lifecycle it moves, the edges whose revision it moves, and every node it
/// names (created ones and an edge's endpoints included).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Touch {
    pub nodes: BTreeSet<String>,
    pub lifecycles: BTreeSet<String>,
    pub edges: BTreeSet<String>,
    pub named: BTreeSet<String>,
}

/// What [`Touch`]es `change` makes, an existing edge's endpoints read from
/// `graph`.
#[must_use]
pub fn touch(graph: &Graph<'_>, change: &Change) -> Touch {
    let mut touch = Touch::default();
    for op in change.ops() {
        match op {
            ChangeOp::CreateNode { id, .. } => {
                touch.named.insert(id.clone());
            }
            ChangeOp::UpdateNode { id, .. } => {
                touch.nodes.insert(id.clone());
                touch.named.insert(id.clone());
            }
            ChangeOp::ArchiveNode { id, .. } | ChangeOp::UnarchiveNode { id, .. } => {
                touch.nodes.insert(id.clone());
                touch.lifecycles.insert(id.clone());
                touch.named.insert(id.clone());
            }
            ChangeOp::CreateEdge { from_id, to_id, .. } => {
                touch.named.insert(from_id.clone());
                touch.named.insert(to_id.clone());
            }
            ChangeOp::UpdateEdge { id, .. }
            | ChangeOp::ArchiveEdge { id, .. }
            | ChangeOp::UnarchiveEdge { id, .. } => {
                touch.edges.insert(id.clone());
                if let Ok(Some(edge)) = graph.edge(id) {
                    touch.named.insert(edge.from);
                    touch.named.insert(edge.to);
                }
            }
            ChangeOp::AddTag {
                node_id,
                expected_revision,
                ..
            }
            | ChangeOp::RemoveTag {
                node_id,
                expected_revision,
                ..
            } => {
                if expected_revision.is_some() {
                    touch.nodes.insert(node_id.clone());
                }
                touch.named.insert(node_id.clone());
            }
            ChangeOp::CreateContent { owner_node_id, .. }
            | ChangeOp::UpdateContent { owner_node_id, .. } => {
                touch.named.insert(owner_node_id.clone());
            }
            ChangeOp::MergeNodes {
                target_id,
                absorbed,
                ..
            } => {
                touch.nodes.insert(target_id.clone());
                touch.named.insert(target_id.clone());
                for node in absorbed {
                    touch.nodes.insert(node.id.clone());
                    touch.lifecycles.insert(node.id.clone());
                    touch.named.insert(node.id.clone());
                }
            }
            ChangeOp::VerifyAssertion { id, .. } => {
                touch.nodes.insert(id.clone());
                touch.named.insert(id.clone());
            }
        }
    }
    touch
}

/// What this device remembers of an edit it kept in this run: its summary
/// and touches, for after the queue deleted its payload (a resolved edit
/// keeps only its outcome there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remembered {
    pub summary: String,
    pub touch: Touch,
}

struct Pending {
    intent: Intent,
    change: Option<Change>,
    touch: Touch,
    summary: Option<String>,
    /// Its revisions are not in the replica yet: open, or accepted and not
    /// arrived.
    ahead: bool,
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
}

impl Overlay {
    /// No edit waiting.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            pending: Vec::new(),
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
        let head = graph.head();
        let pending = intents
            .into_iter()
            .map(|intent| {
                let change = intent
                    .payload
                    .as_ref()
                    .and_then(|payload| crate::protocol::change::parse(payload, normalise).ok());
                let kept = remembered.get(&intent.request_id);
                let touch = match (&change, kept) {
                    (_, Some(kept)) => kept.touch.clone(),
                    (Some(change), None) => touch(graph, change),
                    (None, None) => Touch::default(),
                };
                let summary = match (&change, kept) {
                    (_, Some(kept)) => Some(kept.summary.clone()),
                    (Some(change), None) => Some(describe(graph, change)),
                    (None, None) => None,
                };
                let arrived = match (&intent.graph_seq, &head) {
                    (Some(seq), Some(head)) => reached(head, seq),
                    _ => false,
                };
                let ahead = (waiting(intent.state) && change.is_some())
                    || (intent.state == State::Accepted && !arrived);
                Pending {
                    intent,
                    change,
                    touch,
                    summary,
                    ahead,
                }
            })
            .collect();
        Self { pending }
    }

    fn open_changes(&self) -> impl Iterator<Item = &Change> {
        self.pending
            .iter()
            .filter(|p| waiting(p.intent.state))
            .filter_map(|p| p.change.as_ref())
    }

    fn node_bumps(&self, id: &str) -> usize {
        self.pending
            .iter()
            .filter(|p| p.ahead && p.touch.nodes.contains(id))
            .count()
    }

    fn lifecycle_bumps(&self, id: &str) -> usize {
        self.pending
            .iter()
            .filter(|p| p.ahead && p.touch.lifecycles.contains(id))
            .count()
    }

    fn edge_bumps(&self, id: &str) -> usize {
        self.pending
            .iter()
            .filter(|p| p.ahead && p.touch.edges.contains(id))
            .count()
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

    /// The intents naming node `id`, oldest first.
    fn intents_of(&self, id: &str) -> Vec<GraphIntentVm> {
        self.pending
            .iter()
            .filter(|p| p.touch.named.contains(id))
            .map(intent_vm)
            .collect()
    }

    /// Every intent, oldest first.
    #[must_use]
    pub fn intents(&self) -> Vec<GraphIntentVm> {
        self.pending.iter().map(intent_vm).collect()
    }

    /// How many edits still wait to reach the server.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.pending
            .iter()
            .filter(|p| waiting(p.intent.state))
            .count()
    }

    /// The accepted intents whose event the replica now holds: their record
    /// may be acknowledged (the replica's rows have taken over).
    #[must_use]
    pub fn arrived(&self) -> Vec<String> {
        self.pending
            .iter()
            .filter(|p| p.intent.state == State::Accepted && !p.ahead)
            .map(|p| p.intent.request_id.clone())
            .collect()
    }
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
        nodes: pending.touch.named.iter().cloned().collect(),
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

/// A domain's queue as the pending list shows it; `fenced` is why the
/// queue could not be read.
#[must_use]
pub fn pending_vm(domain: &str, overlay: &Overlay, fenced: Option<String>) -> GraphPendingVm {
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
        sentence: fenced,
    }
}

/// Why a domain's queue cannot be read (its error code), worded.
#[must_use]
pub fn queue_sentence(code: &str) -> String {
    match code {
        "forbidden" => "This domain's graph is locked on this device: its access was \
             withdrawn or refused. Edits are kept but not sent."
            .to_owned(),
        _ => format!(
            "This device's graph edits could not be read: {}.",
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

const GENERATED_KEYS: [&str; 5] = [
    GENERATOR_NAME,
    GENERATED_TITLE,
    MODEL_NAME,
    SOURCE_NAME,
    SUMMARY,
];

/// Why property `key` is not a person's to change here, if it is not.
fn kept_key(key: &str) -> Option<&'static str> {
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
    } else if GENERATED_KEYS.contains(&key) {
        Some("Written with a model's description of this node; it changes with it.")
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
    let (display, value_kind) = display(value);
    let kept = kept_key(key);
    let structured = value_kind == GraphValueKind::Structured;
    GraphPropertyVm {
        key: key.to_owned(),
        display,
        value_kind,
        editable: kept.is_none() && !structured,
        removable: kept.is_none(),
        reason: kept.map(str::to_owned).or_else(|| {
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
    };
    match node_vm(graph, overlay, id, files) {
        Ok(Some(node)) => answer.node = Some(node),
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

fn node_vm(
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
    let reading = read_node(&node.image(), None, None);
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

    // Connections: every edge, archived ones too, and the waiting ones.
    let mut edges = if node.pending {
        Vec::new()
    } else {
        graph.edges_of(&[id.to_owned()], true)?
    };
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
                drive: Some(drive),
                path: Some(path),
            },
            None => GraphFileVm {
                entry_id,
                place: "Not in a drive this device holds.".to_owned(),
                drive: None,
                path: None,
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
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    let mut order: Vec<(NodeRow, u32)> = vec![(root.clone(), 0)];
    seen.insert(root.id.clone(), 0);
    let mut edges: BTreeMap<String, EdgeRow> = BTreeMap::new();
    let mut frontier = vec![root.id];
    for hop in 1..=depth {
        let mut found = graph.edges_of(&frontier, false)?;
        found.extend(
            created_edges
                .iter()
                .filter(|e| frontier.contains(&e.from) || frontier.contains(&e.to))
                .cloned(),
        );
        let mut next: Vec<String> = Vec::new();
        for edge in found {
            for end in [&edge.from, &edge.to] {
                if !seen.contains_key(end) && !next.contains(end) {
                    next.push(end.clone());
                }
            }
            edges.insert(edge.id.clone(), edge);
        }
        let mut rows = graph.nodes(&next)?;
        for node in &created {
            if next.contains(&node.id) {
                rows.entry(node.id.clone()).or_insert_with(|| node.clone());
            }
        }
        let mut admitted = Vec::new();
        for id in next {
            let Some(node) = rows.remove(&id) else {
                continue;
            };
            if !node.active() {
                continue;
            }
            if order.len() >= limit {
                vm.truncated = true;
                break;
            }
            seen.insert(id.clone(), hop);
            order.push((node, hop));
            admitted.push(id);
        }
        if vm.truncated {
            break;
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
            graph.query(
                &format!(
                    "SELECT {columns} FROM kg_edges e JOIN kg_nodes n ON n.id = e.to_id \
                     WHERE e.graph = ?1 AND e.from_id = ?2 AND e.type = 'contains' \
                     AND e.lifecycle = 'active' AND n.lifecycle = 'active' \
                     ORDER BY CASE WHEN n.kind = 'Collection' THEN 0 ELSE 1 END, n.title, n.id \
                     LIMIT ?3"
                ),
                &[json!(graph.domain), json!(parent), json!(fetch)],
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
    for chunk in ids.chunks(CHUNK) {
        let sql = format!(
            "SELECT from_id, COUNT(*) AS n FROM kg_edges WHERE graph = ? AND type = 'contains' \
             AND lifecycle = 'active' AND from_id IN ({}) GROUP BY from_id",
            placeholders(chunk.len())
        );
        let mut params = vec![json!(graph.domain)];
        params.extend(chunk.iter().map(|id| json!(id)));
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

/// `%` and `_` taken literally in a `LIKE … ESCAPE '\'`.
fn like(text: &str) -> String {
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

/// The reserved relation types a person may make (`HAS_TAG` is a tag).
fn reserved_relations() -> impl Iterator<Item = &'static str> {
    RESERVED_RELATIONS.into_iter().filter(|r| *r != "HAS_TAG")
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

fn relation_ok(relation: &str) -> Result<(), String> {
    if relation == "HAS_TAG" {
        return Err("A tag is added as a tag, not as a connection.".to_owned());
    }
    stored_edge_type(relation).map_err(|_| {
        "A relation of your own is written as namespace:name, for example my:cites.".to_owned()
    })
}

fn key_ok(key: &str) -> Result<(), String> {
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
    stored_node_kind(kind).map_err(|_| {
        "A kind is Concept, Collection, Resource or Guidance, or one of your own written as \
         namespace:Name."
            .to_owned()
    })
}

// ── edits ──────────────────────────────────────────────────────────────

/// An edit as the change it is, ready to keep.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub change: Change,
    pub summary: String,
    pub touch: Touch,
    /// The node the edit creates, when it makes one.
    pub created_node: Option<String>,
}

/// The node `id` as an edit must name it: its revision and lifecycle
/// revision moved on by this device's edits still ahead of it.
struct Current {
    node: NodeRow,
    revision: String,
    lifecycle_revision: String,
}

fn current(graph: &Graph<'_>, overlay: &Overlay, id: &str) -> Result<Current, String> {
    let node = find(graph, overlay, id)
        .map_err(|e| e.sentence())?
        .ok_or_else(|| NO_NODE.to_owned())?;
    let revision = plus(&node.revision, overlay.node_bumps(id))
        .ok_or_else(|| "This node's revision is not one keeper reads.".to_owned())?;
    let lifecycle_revision = plus(&node.lifecycle_revision, overlay.lifecycle_bumps(id))
        .ok_or_else(|| "This node's revision is not one keeper reads.".to_owned())?;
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
/// anything is kept.
pub fn plan(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphEditVm,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    let mut created_node = None;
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
            let mut ops = Vec::new();
            let (other_id, other_title, other_lifecycle) = match target {
                GraphTargetVm::Existing { id } => {
                    let other = current(graph, overlay, id)?;
                    editable(&other)?;
                    (id.clone(), other.node.title, Some(other.lifecycle_revision))
                }
                GraphTargetVm::New { title, node_kind } => {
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
                        properties: Map::new(),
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
            if created_node.is_none() {
                let mut existing = if now.node.pending {
                    Vec::new()
                } else {
                    graph
                        .edges_of(std::slice::from_ref(node_id), false)
                        .map_err(|e| e.sentence())?
                };
                existing.extend(overlay.created_edges());
                if existing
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
            let expected_revision = plus(&edge.revision, overlay.edge_bumps(edge_id))
                .ok_or_else(|| "This connection's revision is not one keeper reads.".to_owned())?;
            let from = current(graph, overlay, &edge.from)?;
            let to = current(graph, overlay, &edge.to)?;
            if !archive && (!from.node.active() || !to.node.active()) {
                return Err("Restore both of its nodes first.".to_owned());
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
            if now.node.pending {
                return Err("This node is not on the server yet: wait for it to sync.".to_owned());
            }
            if now.node.merged_into.is_some() {
                return Err("This node was merged into another.".to_owned());
            }
            if archive != (now.node.lifecycle == "active") {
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
            (
                vec![resource_node(&id, graph.domain, entry_id, title)],
                format!("Create a node for {}", quoted(title)),
            )
        }
    };
    let change = Change::new(ops, None, None, normalise).map_err(refused)?;
    let mut touched = touch(graph, &change);
    // The new node of a connection is named too (the touch already holds
    // it); an edge archived or restored names both its nodes.
    if let Some(id) = &created_node {
        touched.named.insert(id.clone());
    }
    Ok(Planned {
        change,
        summary,
        touch: touched,
        created_node,
    })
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
            _ => "Change the graph".to_owned(),
        })
        .filter(|w| !w.is_empty())
        .collect();
    words.join("; ")
}
