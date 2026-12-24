//! Device intent queue overlay, revision moves and sync sentences.

use std::collections::{BTreeMap, BTreeSet};

use keeper_graph_api::{GraphIntentVm, GraphPendingVm, GraphSyncLineVm};
use keeper_ports::LinkState;
use serde_json::Value;

use super::{describe, later, latest, plus, EdgeRow, Graph, NodeRow};
use crate::protocol::change::{Change, ChangeOp};
use crate::protocol::tag::normalise;
use crate::queue::{Intent, State};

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

pub(super) struct Pending {
    pub(super) intent: Intent,
    pub(super) change: Option<Change>,
    pub(super) moves: Moves,
    pub(super) summary: Option<String>,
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
    pub(super) pending: Vec<Pending>,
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
    pub(super) fn waited(&self, node: NodeRow, tags: &mut BTreeSet<String>) -> NodeRow {
        let changes = self.pending.iter();
        let changes = changes.filter(|p| waiting(p.intent.state) && p.intent.state.never_sent());
        left(changes.filter_map(|p| p.change.as_ref()), node, tags)
    }

    /// `node` and `tags` as every edit waiting to sync leaves them, sent or
    /// not: what a person is shown as set.
    pub(super) fn shown_as(&self, node: NodeRow, tags: &mut BTreeSet<String>) -> NodeRow {
        left(self.open_changes(), node, tags)
    }

    /// The edges an edit waiting to sync archives.
    pub(super) fn archived_edges(&self) -> BTreeSet<&str> {
        self.open_changes()
            .flat_map(Change::ops)
            .filter_map(|op| match op {
                ChangeOp::ArchiveEdge { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    /// The edges an edit waiting to sync takes up again.
    pub(super) fn restored_edges(&self) -> BTreeSet<&str> {
        self.open_changes()
            .flat_map(Change::ops)
            .filter_map(|op| match op {
                ChangeOp::UnarchiveEdge { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn open_changes(&self) -> impl Iterator<Item = &Change> {
        self.pending
            .iter()
            .filter(|p| waiting(p.intent.state))
            .filter_map(|p| p.change.as_ref())
    }

    /// The latest revision of `id` (in `of`'s map) an accepted edit of
    /// this device left: the server holds it even while the replica's
    /// rows have not arrived. Never one an edit still waiting would leave.
    pub(super) fn accepted(
        &self,
        of: impl Fn(&Moves) -> &BTreeMap<String, String>,
        id: &str,
    ) -> Option<&str> {
        self.pending
            .iter()
            .filter(|p| p.intent.state == State::Accepted)
            .filter_map(|p| of(&p.moves).get(id))
            .fold(None, |best: Option<&str>, r| {
                Some(best.map_or(r.as_str(), |b| later(b, r)))
            })
    }

    /// The nodes only an edit waiting to sync creates.
    pub(super) fn created_nodes(&self) -> Vec<NodeRow> {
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

    pub(super) fn created_node(&self, id: &str) -> Option<NodeRow> {
        self.created_nodes().into_iter().find(|node| node.id == id)
    }

    /// The edges only an edit waiting to sync creates.
    pub(super) fn created_edges(&self) -> Vec<EdgeRow> {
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
    pub(super) fn archiving(&self, id: &str) -> bool {
        self.open_changes().any(|change| {
            change.ops().iter().any(
                |op| matches!(op, ChangeOp::ArchiveNode { id: archived, .. } if archived == id),
            )
        })
    }

    /// Whether an edit of node `id` is being sent: what it leaves is not known
    /// yet, so nothing is planned from it.
    pub(super) fn sending(&self, id: &str) -> bool {
        self.pending.iter().any(|p| {
            waiting(p.intent.state)
                && !p.intent.state.never_sent()
                && p.moves.nodes.contains_key(id)
        })
    }

    /// Each open edit's ops, with the canonical tag of a tag op.
    pub(super) fn open_ops(&self) -> Vec<(&ChangeOp, Option<&str>)> {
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
    pub(super) fn shown(&self) -> impl Iterator<Item = &Pending> {
        self.pending
            .iter()
            .filter(|p| p.intent.state != State::Withdrawn)
    }

    /// The intents naming node `id`, oldest first.
    pub(super) fn intents_of(&self, id: &str) -> Vec<GraphIntentVm> {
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
