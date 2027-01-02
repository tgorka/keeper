//! A keeper-hq's graph beside one replica ([`GraphServer`]): each command a
//! device sends is judged by the contract's own rules
//! (`keeper_graph_protocol::candidate`) against the rows of that replica, and
//! what a sync would bring — the rows and the receipt — is written there at
//! once. So a test of a graph edit is refused what a server refuses.
//!
//! It answers `graph.apply`, `graph.preview_reversal` and `graph.reverse`, and,
//! for what a test files with [`GraphServer::propose`], `graph.proposals`,
//! `graph.proposal` and `graph.decide`: a decision ends a proposal, or leaves it
//! open, as keeper-hq's does. Who may propose what is left out.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keeper_graph_protocol::candidate::{self, Effects, Retained, Stamp, State, Verdict};
use keeper_graph_protocol::change;
use keeper_graph_protocol::file_ref::Write;
use keeper_graph_protocol::generated::{is_describe, summary_ref, GENERATOR};
use keeper_graph_protocol::inbox;
use keeper_graph_protocol::inverse;
use keeper_graph_protocol::proposal::{self, Proposal};
use keeper_graph_protocol::request;
use keeper_graph_protocol::scope::{client_scope, receipt_id};
use keeper_graph_protocol::tag::normalise;
use keeper_graph_protocol::vocabulary::{EntityType, Operation};
use keeper_graph_protocol::wire::{Event, EventHeader, ProposalRow};
use keeper_graph_protocol::Refusal;
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
    ReplicaError, ReplicaState, RowOp, RowWrites, Unit, UploadRefusal, WindowBase, WindowState,
};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

type Image = Map<String, Value>;

/// One domain's graph on a server, over the replica of one device.
pub struct GraphServer {
    inner: Arc<dyn Replica>,
    domain: String,
    actor: String,
    client: String,
    link: Mutex<LinkState>,
    events: Mutex<Vec<Event>>,
    sent: Mutex<Vec<(String, Value)>>,
    minted: AtomicU64,
    proposals: Mutex<Vec<ProposalRow>>,
    /// The nodes it takes no approval for.
    inadmissible: Mutex<Vec<String>>,
    /// The operations a device read with.
    queried: Mutex<Vec<String>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: match values {
            Value::Object(values) => values,
            _ => Map::new(),
        },
        base_version: None,
    }
}

impl GraphServer {
    /// The graph of `domain`, which `inner`'s rows are, for the device `client`
    /// of `actor`. Its link is up.
    #[must_use]
    pub fn new(inner: Arc<dyn Replica>, domain: &str, actor: &str, client: &str) -> Arc<Self> {
        Arc::new(Self {
            inner,
            domain: domain.to_owned(),
            actor: actor.to_owned(),
            client: client.to_owned(),
            link: Mutex::new(LinkState::Connected),
            events: Mutex::new(Vec::new()),
            sent: Mutex::new(Vec::new()),
            minted: AtomicU64::new(1),
            proposals: Mutex::new(Vec::new()),
            inadmissible: Mutex::new(Vec::new()),
            queried: Mutex::new(Vec::new()),
        })
    }

    /// File a proposal of `change` for this device's person to review: its id.
    ///
    /// # Panics
    /// The contract takes no such change, or no such proposal.
    pub fn propose(&self, change: &Value) -> String {
        let id = self.mint();
        let parsed = change::parse(change, normalise).expect("a change");
        let reviewers = vec![self.actor.clone()];
        let made = Proposal::new(id.clone(), None, parsed, reviewers.clone(), None);
        let digest = proposal::digest(&self.domain, &made.expect("a proposal")).expect("a digest");
        let mut proposals = held(&self.proposals);
        let at = u64::try_from(proposals.len()).unwrap_or(0) + 1;
        proposals.push(ProposalRow {
            id: format!("{id}/1"),
            proposal_id: id.clone(),
            revision: "1".to_owned(),
            status: inbox::OPEN.to_owned(),
            reason: None,
            digest,
            change: change.clone(),
            reviewers,
            expires_at_ms: None,
            proposer_actor: "tool-describe".to_owned(),
            created_at_ms: at,
            decided_at_ms: None,
            decided_by: None,
            decided_event_id: None,
        });
        id
    }

    /// Have `actor` be who proposed `id`.
    pub fn proposed_by(&self, id: &str, actor: &str) {
        for row in held(&self.proposals).iter_mut() {
            if row.proposal_id == id {
                actor.clone_into(&mut row.proposer_actor);
            }
        }
    }

    /// Refuse every approval that would write node `node`, as keeper-hq does once
    /// a text may not be made from its source any more.
    pub fn refuse(&self, node: &str) {
        held(&self.inadmissible).push(node.to_owned());
    }

    /// How proposal `id` stands.
    #[must_use]
    pub fn status(&self, id: &str) -> Option<String> {
        let proposals = held(&self.proposals);
        let row = proposals.iter().find(|row| row.proposal_id == id)?;
        Some(row.status.clone())
    }

    /// How often `operation` was read.
    #[must_use]
    pub fn queries(&self, operation: &str) -> usize {
        let queried = held(&self.queried);
        queried.iter().filter(|id| *id == operation).count()
    }

    /// Every decision sent, in order: the proposal it names, and what it says.
    #[must_use]
    pub fn decisions(&self) -> Vec<(String, String)> {
        let sent = held(&self.sent);
        let of = |sent: &Value, key: &str| sent["payload"][key].as_str().map(str::to_owned);
        let decided = sent.iter().filter(|(id, _)| id == proposal::DECIDE);
        decided
            .filter_map(|(_, sent)| Some((of(sent, "proposal_id")?, of(sent, "decision")?)))
            .collect()
    }

    pub fn set_online(&self, online: bool) {
        *held(&self.link) = match online {
            true => LinkState::Connected,
            false => LinkState::Offline,
        };
    }

    /// The events accepted so far, oldest first.
    #[must_use]
    pub fn events(&self) -> Vec<Event> {
        held(&self.events).clone()
    }

    /// The operations of every change sent, in the order they came.
    #[must_use]
    pub fn changes(&self) -> Vec<Vec<Value>> {
        let sent = held(&self.sent);
        let changes = sent.iter().filter(|(id, _)| id == "graph.apply");
        changes
            .map(|(_, sent)| {
                let ops = sent["payload"]["ops"].as_array();
                ops.cloned().unwrap_or_default()
            })
            .collect()
    }

    /// An id of the server's own.
    fn mint(&self) -> String {
        format!("01JH{:022}", self.minted.fetch_add(1, Ordering::SeqCst))
    }

    fn rows(&self, sql: &str, params: &[Value]) -> Vec<Image> {
        self.inner.query(sql, params).unwrap_or_default()
    }

    /// The rows of `table` that `such` keeps, as the contract's images.
    fn images(&self, table: &str, columns: &str, such: &str, params: &[Value]) -> Vec<Image> {
        let sql = format!("SELECT {columns} FROM {table} WHERE {such}");
        let mut rows = self.rows(&sql, params);
        for row in &mut rows {
            for key in ["properties", "body"] {
                let read = match row.get(key) {
                    Some(Value::String(text)) => serde_json::from_str(text).ok(),
                    _ => None,
                };
                if let Some(read) = read {
                    row.insert(key.to_owned(), read);
                }
            }
        }
        rows
    }

    fn nodes(&self, such: &str, params: &[Value]) -> Vec<Image> {
        const COLUMNS: &str = "id, kind, title, description, description_source_id, properties, \
             lifecycle, merged_into_id, revision, lifecycle_revision";
        self.images("kg_nodes", COLUMNS, such, params)
    }

    fn edges(&self, such: &str, params: &[Value]) -> Vec<Image> {
        const COLUMNS: &str = "id, from_id, to_id, type, properties, lifecycle, revision";
        self.images("kg_edges", COLUMNS, such, params)
    }

    fn contents(&self, such: &str, params: &[Value]) -> Vec<Image> {
        const COLUMNS: &str = "id, owner_node_id, revision, body";
        self.images("kg_contents", COLUMNS, such, params)
    }

    /// What `verdict` leaves of the rows, and the receipt; the event it made.
    fn write(
        &self,
        descriptor: &str,
        sent: &Value,
        verdict: Verdict,
    ) -> Result<Option<String>, ReplicaError> {
        let settled = match verdict {
            Verdict::Accepted(effects) => ("accepted", None, effects.detail(), Some(effects)),
            Verdict::Conflict(detail) => ("rejected", Some("conflict".to_owned()), detail, None),
            Verdict::Refused(refusal) => {
                ("rejected", Some(refusal.code().to_owned()), json!({}), None)
            }
        };
        self.settle(descriptor, sent, settled)
    }

    /// Write the receipt of an outcome with its reason, its detail and, of an
    /// accepted one, what it does.
    fn settle(
        &self,
        descriptor: &str,
        sent: &Value,
        (outcome, reason, detail, effects): (&str, Option<String>, Value, Option<Effects>),
    ) -> Result<Option<String>, ReplicaError> {
        let mut rows = Vec::new();
        let mut event = None;
        if let Some(effects) = effects {
            let header = self.header(descriptor, &effects);
            rows.extend(self.accepted(&effects, &header.id));
            event = Some((header.id.clone(), header.graph_seq.clone()));
            held(&self.events).push(Event {
                event: header,
                ops: effects.ops,
            });
        }
        let request_id = sent["request_id"].as_str().unwrap_or_default();
        let scope = client_scope(&self.actor, &self.client);
        let digest = request::parse(sent.to_string().as_bytes())
            .and_then(|request| request::digest(descriptor, &request))
            .map_err(|refusal| ReplicaError::Client(refusal.code().to_owned()))?;
        rows.push(upsert(
            "kg_receipts",
            json!({
                "id": receipt_id(descriptor, request_id, &scope), "client_scope": scope,
                "descriptor": descriptor, "request_id": request_id, "request_digest": digest,
                "outcome": outcome, "reason": reason,
                "event_id": event.as_ref().map(|(id, _)| id),
                "graph_seq": event.as_ref().map(|(_, seq)| seq),
                "detail": detail.to_string(), "recorded_at_ms": 1,
                "author_actor": self.actor, "author_client": self.client,
            }),
        ));
        self.inner.mutate(rows)?;
        Ok(event.map(|(id, _)| id))
    }

    /// `graph.decide`: the decision ends an open proposal, but one the contract
    /// admits no text for stays open for its reviewer to refuse.
    fn decide(&self, sent: &Value) -> Result<(), ReplicaError> {
        let refused = |code: &str| ("rejected", Some(code.to_owned()), json!({}), None);
        let mut end: Option<(&str, Option<String>)> = None;
        let mut row = None;
        let settled = match proposal::parse_decide(&sent["payload"]) {
            Err(refusal) => refused(refusal.code()),
            Ok(asked) => {
                let proposals = held(&self.proposals);
                row = proposals
                    .iter()
                    .find(|row| {
                        row.proposal_id == asked.proposal_id
                            && row.revision == asked.proposal_revision
                    })
                    .cloned();
                drop(proposals);
                match &row {
                    None => refused("forbidden"),
                    Some(row)
                        if row.status != inbox::OPEN || row.digest != asked.proposal_digest =>
                    {
                        refused("proposal_stale")
                    }
                    Some(_) if asked.verdict == proposal::Verdict::Reject => {
                        end = Some(("rejected", None));
                        ("proposed", None, proposal::decided_detail(&asked), None)
                    }
                    Some(row) => match self.judged(&row.change) {
                        Verdict::Accepted(effects) if self.admits(&effects) => {
                            ("accepted", None, effects.detail(), Some(effects))
                        }
                        Verdict::Accepted(_) => refused(Refusal::InvalidChange.code()),
                        Verdict::Conflict(_) | Verdict::Refused(_) => {
                            end = Some(("rejected", Some("proposal_stale".to_owned())));
                            refused("proposal_stale")
                        }
                    },
                }
            }
        };
        let event = self.settle(proposal::DECIDE, sent, settled)?;
        if event.is_some() {
            end = Some(("approved", None));
        }
        if let (Some(row), Some((status, reason))) = (row, end) {
            for one in held(&self.proposals).iter_mut() {
                if one.id == row.id {
                    status.clone_into(&mut one.status);
                    one.reason.clone_from(&reason);
                    one.decided_event_id.clone_from(&event);
                }
            }
        }
        Ok(())
    }

    fn judged(&self, change: &Value) -> Verdict {
        match change::parse(change, normalise) {
            Ok(change) => candidate::apply(self, &change, &self.stamp(), &mut || self.mint()),
            Err(refusal) => Verdict::Refused(refusal),
        }
    }

    fn admits(&self, effects: &Effects) -> bool {
        let refused = held(&self.inadmissible);
        !effects.ops.iter().any(|op| refused.contains(&op.entity_id))
    }

    /// `graph.proposals` and `graph.proposal`, by the contract's own list.
    fn reviewed(&self, operation: &str, params: &Value) -> Result<Vec<Image>, ReplicaError> {
        let proposals = held(&self.proposals);
        if operation == "graph.proposal" {
            let rows = proposals
                .iter()
                .filter(|row| params["proposal_id"] == row.proposal_id.as_str());
            return Ok(rows.filter_map(as_row).collect());
        }
        let revisions: Vec<inbox::Revision> = proposals
            .iter()
            .map(|row| inbox::Revision {
                id: row.id.clone(),
                graph: self.domain.clone(),
                proposal_id: row.proposal_id.clone(),
                revision: row.revision.clone(),
                status: row.status.clone(),
                digest: row.digest.clone(),
                reviewers: row.reviewers.clone(),
                expires_at_ms: row.expires_at_ms,
                proposer_actor: row.proposer_actor.clone(),
                created_at_ms: row.created_at_ms,
                source_labels: Vec::new(),
                op_count: row.change["ops"]
                    .as_array()
                    .and_then(|ops| u32::try_from(ops.len()).ok())
                    .unwrap_or(0),
            })
            .collect();
        let caller = inbox::Caller {
            actor_id: self.actor.clone(),
            kind: inbox::CallerKind::Person,
            reads_graph: true,
            reviewer: true,
            labels: Vec::new(),
        };
        let page = inbox::list(&self.domain, &revisions, &caller, params, 1)
            .map_err(|refusal| ReplicaError::Client(refusal.code().to_owned()))?;
        Ok(as_row(&page).into_iter().collect())
    }

    fn header(&self, descriptor: &str, effects: &Effects) -> EventHeader {
        let seq = held(&self.events).len() + 1;
        let header = json!({
            "id": self.mint(), "graph_seq": seq.to_string(), "descriptor": descriptor,
            "request_id": self.mint(), "request_digest": effects.delta_digest,
            "actor_id": self.actor, "client_id": self.client, "origin_class": "human",
            "origin_actor": null, "origin_chain": null, "context_id": null,
            "approval_basis": null, "reverses_event_id": null, "event_time_ms": null,
            "recorded_at_ms": 1, "op_count": effects.ops.len(),
            "delta_digest": effects.delta_digest,
        });
        match serde_json::from_value(header) {
            Ok(header) => header,
            Err(error) => panic!("an event's header: {error}"),
        }
    }

    fn accepted(&self, effects: &Effects, event: &str) -> Vec<RowOp> {
        let by = json!({"graph": self.domain, "author_actor": self.actor,
            "author_client": self.client});
        // The contents a node of this event names as a model's.
        let marks: Vec<String> = effects
            .ops
            .iter()
            .filter(|op| op.entity_type == EntityType::Node)
            .filter_map(|op| op.after_value.as_ref()?.as_object())
            .filter(|node| is_describe(node))
            .filter_map(|node| Some(summary_ref(node)?.0))
            .collect();
        let mut rows = Vec::new();
        for op in &effects.ops {
            let table = match op.entity_type {
                EntityType::Node => "kg_nodes",
                EntityType::Edge => "kg_edges",
                EntityType::Tag => "kg_tags",
                EntityType::NodeTag => "kg_node_tags",
                EntityType::Content => "kg_contents",
                _ => continue,
            };
            if op.operation == Operation::Remove {
                rows.push(RowOp::Delete {
                    table: table.to_owned(),
                    row_id: op.entity_id.clone(),
                    base_version: None,
                });
                continue;
            }
            let Some(Value::Object(after)) = op.after_value.clone() else {
                continue;
            };
            let mut row = after;
            for (key, value) in by.as_object().into_iter().flatten() {
                row.insert(key.clone(), value.clone());
            }
            for key in ["properties", "body"] {
                if let Some(value) = row.get(key).filter(|value| !value.is_string()) {
                    let text = json!(value.to_string());
                    row.insert(key.to_owned(), text);
                }
            }
            if op.entity_type == EntityType::Content {
                let marked = marks.contains(&op.entity_id) || self.marked(&op.entity_id);
                row.insert(
                    "generated_by".to_owned(),
                    json!(marked.then_some(GENERATOR)),
                );
            }
            row.insert("created_event_id".to_owned(), json!(event));
            if op.entity_type != EntityType::NodeTag {
                row.insert("updated_event_id".to_owned(), json!(event));
            }
            rows.push(upsert(table, Value::Object(row)));
        }
        for write in &effects.file_refs {
            rows.push(match write {
                Write::Upsert(row) => upsert(
                    "kg_file_refs",
                    json!({"entry_id": row.entry_id, "graph": self.domain,
                        "node_id": row.node_id, "node_kind": row.node_kind}),
                ),
                Write::Delete { entry_id } => RowOp::Delete {
                    table: "kg_file_refs".to_owned(),
                    row_id: entry_id.clone(),
                    base_version: None,
                },
            });
        }
        rows
    }

    /// Whether the content `id` has its mark already: nothing takes it away.
    fn marked(&self, id: &str) -> bool {
        let such = "SELECT id FROM kg_contents WHERE id = ?1 AND generated_by IS NOT NULL";
        !self.rows(such, &[json!(id)]).is_empty()
    }

    fn stamp(&self) -> Stamp<'_> {
        Stamp {
            time_ms: 1,
            actor_id: &self.actor,
        }
    }

    fn event(&self, id: &str) -> Option<Event> {
        held(&self.events)
            .iter()
            .find(|e| e.event.id == id)
            .cloned()
    }

    fn command(&self, operation: &str, sent: &Value) -> Result<(), ReplicaError> {
        let refused = |refusal: Refusal| Verdict::Refused(refusal);
        let mut mint = || self.mint();
        let verdict = match operation {
            proposal::DECIDE => return self.decide(sent),
            "graph.apply" => self.judged(&sent["payload"]),
            "graph.reverse" => match inverse::parse_reverse(&sent["payload"]) {
                Ok(asked) => match self.event(&asked.target.event_id) {
                    Some(event) => inverse::reverse(self, &event, &asked, &self.stamp(), &mut mint),
                    None => refused(Refusal::InvalidChange),
                },
                Err(refusal) => refused(refusal),
            },
            _ => return Err(unheard(operation)),
        };
        self.write(operation, sent, verdict).map(drop)
    }
}

/// `value` as the one row an answer is.
fn as_row(value: &impl serde::Serialize) -> Option<Image> {
    match serde_json::to_value(value) {
        Ok(Value::Object(row)) => Some(row),
        _ => None,
    }
}

fn unheard(operation: &str) -> ReplicaError {
    ReplicaError::Unheard {
        code: "offline".to_owned(),
        message: operation.to_owned(),
        retryable: true,
    }
}

impl State for GraphServer {
    fn node(&self, id: &str) -> Option<Image> {
        self.nodes("id = ?1", &[json!(id)]).pop()
    }
    fn edge(&self, id: &str) -> Option<Image> {
        self.edges("id = ?1", &[json!(id)]).pop()
    }
    fn tag(&self, text: &str) -> Option<Image> {
        self.images(
            "kg_tags",
            "id, text, label, revision",
            "text = ?1",
            &[json!(text)],
        )
        .pop()
    }
    fn membership(&self, node_id: &str, tag_id: &str) -> Option<Image> {
        let such = "node_id = ?1 AND tag_id = ?2";
        let of = [json!(node_id), json!(tag_id)];
        self.images("kg_node_tags", "id, node_id, tag_id", such, &of)
            .pop()
    }
    fn contains_into(&self, to_ids: &[String], limit: usize) -> Vec<Image> {
        let such = "type = 'contains' AND lifecycle = 'active' \
             AND to_id IN (SELECT value FROM json_each(?1)) ORDER BY id LIMIT ?2";
        self.edges(such, &[json!(json!(to_ids).to_string()), json!(limit)])
    }
    fn content(&self, id: &str) -> Option<Image> {
        self.contents("id = ?1", &[json!(id)]).pop()
    }
    fn contents_of(&self, owner_id: &str, limit: usize) -> Vec<Image> {
        let such = "owner_node_id = ?1 ORDER BY id LIMIT ?2";
        self.contents(such, &[json!(owner_id), json!(limit)])
    }
    fn sources_from(&self, from_id: &str, limit: usize) -> Vec<Image> {
        let such = "type = 'sources' AND lifecycle = 'active' AND from_id = ?1 \
             ORDER BY id LIMIT ?2";
        self.edges(such, &[json!(from_id), json!(limit)])
    }
    fn incident_active(&self, node_ids: &[String], limit: usize) -> Vec<Image> {
        let such = "lifecycle = 'active' AND (from_id IN (SELECT value FROM json_each(?1)) \
             OR to_id IN (SELECT value FROM json_each(?1))) ORDER BY id LIMIT ?2";
        self.edges(such, &[json!(json!(node_ids).to_string()), json!(limit)])
    }
    fn merged_into(&self, node_ids: &[String], limit: usize) -> Vec<Image> {
        let such = "merged_into_id IN (SELECT value FROM json_each(?1)) ORDER BY id LIMIT ?2";
        self.nodes(such, &[json!(json!(node_ids).to_string()), json!(limit)])
    }
    fn file_ref(&self, entry_id: &str) -> Option<Image> {
        let columns = "entry_id, node_id, node_kind";
        self.images("kg_file_refs", columns, "entry_id = ?1", &[json!(entry_id)])
            .pop()
    }
}

impl Retained for GraphServer {
    fn written_at(&self, id: &str) -> Option<u64> {
        let events = held(&self.events);
        let wrote = |event: &&Event| event.ops.iter().any(|op| op.entity_id == id);
        let last = events.iter().rev().find(wrote)?;
        last.event.graph_seq.parse().ok()
    }
    fn referrers(&self, _: &str, _: usize) -> Vec<String> {
        Vec::new()
    }
}

impl Replica for GraphServer {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Image>, ReplicaError> {
        self.inner.query(sql, params)
    }
    fn graph_table_generations(&self) -> Option<(u64, u64)> {
        self.inner.graph_table_generations()
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(&self, key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(key, doc)
    }
    fn presence(&self, key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }
    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(&self, operation_id: &str, params: Value) -> Result<Vec<Image>, ReplicaError> {
        if *held(&self.link) != LinkState::Connected {
            return Err(unheard(operation_id));
        }
        held(&self.queried).push(operation_id.to_owned());
        match operation_id {
            "graph.preview_reversal" => {}
            "graph.proposals" | "graph.proposal" => return self.reviewed(operation_id, &params),
            _ => return Err(unheard(operation_id)),
        }
        let event = params["event_id"].as_str().and_then(|id| self.event(id));
        let event = event.ok_or_else(|| unheard(operation_id))?;
        match serde_json::to_value(inverse::preview(self, &event, &self.stamp())) {
            Ok(Value::Object(preview)) => Ok(vec![preview]),
            _ => Err(unheard(operation_id)),
        }
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        if *held(&self.link) != LinkState::Connected {
            return Err(unheard(operation_id));
        }
        self.command(operation_id, &params)?;
        held(&self.sent).push((operation_id.to_owned(), params));
        Ok(CommandResult {
            request_id: request_id.to_owned(),
            commit_seq: None,
            cached: false,
        })
    }
    fn sync_now(&self) {}
    fn state(&self) -> ReplicaState {
        ReplicaState {
            link: *held(&self.link),
            ..self.inner.state()
        }
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}
