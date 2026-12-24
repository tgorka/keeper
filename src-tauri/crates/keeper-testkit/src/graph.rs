//! A keeper-hq's graph beside one replica ([`GraphServer`]): each command a
//! device sends is judged by the contract's own rules
//! (`keeper_graph_protocol::candidate`) against the rows of that replica, and
//! what a sync would bring — the rows and the receipt — is written there at
//! once. So a test of a graph edit is refused what a server refuses.
//!
//! It answers `graph.apply`, `graph.preview_reversal` and `graph.reverse`.
//! Content bodies and proposals are left out.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keeper_graph_protocol::candidate::{self, Effects, Retained, Stamp, State, Verdict};
use keeper_graph_protocol::change;
use keeper_graph_protocol::file_ref::Write;
use keeper_graph_protocol::inverse;
use keeper_graph_protocol::request;
use keeper_graph_protocol::scope::{client_scope, receipt_id};
use keeper_graph_protocol::tag::normalise;
use keeper_graph_protocol::vocabulary::{EntityType, Operation};
use keeper_graph_protocol::wire::{Event, EventHeader};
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
        })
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

    /// What `effects` leave of the rows, and the receipt.
    fn write(&self, descriptor: &str, sent: &Value, verdict: Verdict) -> Result<(), ReplicaError> {
        let (outcome, reason, detail, effects) = match verdict {
            Verdict::Accepted(effects) => ("accepted", None, effects.detail(), Some(effects)),
            Verdict::Conflict(detail) => ("rejected", Some("conflict".to_owned()), detail, None),
            Verdict::Refused(refusal) => {
                ("rejected", Some(refusal.code().to_owned()), json!({}), None)
            }
        };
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
        self.inner.mutate(rows).map(drop)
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
        let refused = |refusal: keeper_graph_protocol::Refusal| Verdict::Refused(refusal);
        let mut mint = || self.mint();
        let verdict = match operation {
            "graph.apply" => match change::parse(&sent["payload"], normalise) {
                Ok(change) => candidate::apply(self, &change, &self.stamp(), &mut mint),
                Err(refusal) => refused(refusal),
            },
            "graph.reverse" => match inverse::parse_reverse(&sent["payload"]) {
                Ok(asked) => match self.event(&asked.target.event_id) {
                    Some(event) => inverse::reverse(self, &event, &asked, &self.stamp(), &mut mint),
                    None => refused(keeper_graph_protocol::Refusal::InvalidChange),
                },
                Err(refusal) => refused(refusal),
            },
            _ => return Err(unheard(operation)),
        };
        self.write(operation, sent, verdict)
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
        if operation_id != "graph.preview_reversal" {
            return Err(unheard(operation_id));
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
