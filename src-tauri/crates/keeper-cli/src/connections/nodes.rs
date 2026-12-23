//! The folders a run gives a place on the map: each one `Collection`, bound to
//! its folder by `okf:directory`, with a title, a line about it and the
//! address it follows (graph-modules E11 S1).
//!
//! - **Nothing is written that stands already.** A node equal to its line
//!   sends no command, so a run that changes no title, description or address
//!   makes no graph event (E11-REQ-14).
//! - **A person's words stay (INV-3).** Before a title or a description is
//!   replaced, the graph's own history says who wrote it last; anybody but
//!   this caller keeps it, and so does one nobody can say anything about. A
//!   node somebody took off the map is not put back.
//! - **The address** is the property `okf:resource`: the contract gives a
//!   `$locator` to a `Resource` alone, never to a `Collection`. It is admitted
//!   by the same grammar.
//! - **Below what the map holds.** A new node hangs under the nearest folder
//!   above it that is on the map. This makes no other node.
//!
//! What the graph refuses never keeps a run open: its files are in the drive,
//! so the refusal is told in the run's result instead. Only a server that does
//! not answer is an error, for the same call to get past.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use keeper_files::Files;
use keeper_files_api::rows::Entry;
use keeper_graph::outcome::{GraphOutcome, GraphRequests};
use keeper_graph::protocol::change::{Change, ChangeOp, NodeFields, DESCRIPTOR};
use keeper_graph::protocol::okf::later_key;
use keeper_graph::protocol::request::Request;
use keeper_graph::protocol::tag::normalise;
use keeper_graph::protocol::wire::{admit_read_params, ADMIT_READ};
use keeper_graph::protocol::{file_ref, locator};
use keeper_ports::ReplicaError;
use keeper_settings_api::connections::Document;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{files_failure, folder_at, offline, replica_failure, Domain};

/// Where a folder's address stands.
const ADDRESS: &str = "okf:resource";
/// What marks a node whose words come from outside content.
const INTEGRITY: &str = "okf:integrity";
const UNTRUSTED: &str = "untrusted";
const COLLECTION: &str = "Collection";
const CONTAINS: &str = "contains";
const ORDER_KEY: &str = "order_key";
/// The operation that opens a tool's run on the graph.
const OPEN_RUN: &str = "hq.tool.open_run";
/// The most operations one change holds; an event has room for 128.
const BATCH: usize = 120;
/// The graph's word for a change outside the caller's grant.
const FORBIDDEN: &str = "forbidden";
/// How often the lines are read against the graph again when it moved.
const TRIES: usize = 4;
/// The waits before a change's outcome is asked for again.
const OUTCOME_WAITS_MS: [u64; 6] = [0, 100, 300, 1_000, 3_000, 9_000];

/// The nodes file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct File {
    pub(super) nodes: Vec<Line>,
}

/// One folder, by its path below the connection's target.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Line {
    path: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    url: String,
}

impl Line {
    fn description(&self) -> Option<&str> {
        self.description
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }

    /// Whether it can be a node at all.
    fn is_sound(&self) -> bool {
        !self.title.trim().is_empty()
            && ["https://", "git://"]
                .iter()
                .any(|s| self.url.starts_with(s))
            && locator::check_text(&self.url).is_ok()
    }
}

/// What became of the lines: those with no node, and why.
#[derive(Debug, Default)]
pub(super) struct Brought {
    left_out: Vec<(String, String)>,
}

impl Brought {
    fn leave_out(&mut self, line: &Line, why: &str) {
        self.left_out.push((line.path.clone(), why.to_owned()));
    }

    pub(super) fn none(lines: &[Line], why: &str) -> Self {
        Self {
            left_out: lines
                .iter()
                .map(|line| (line.path.clone(), why.to_owned()))
                .collect(),
        }
    }

    /// Say it in the run's result, as one thing that was skipped, if there is
    /// room for it.
    pub(super) fn tell(&self, result: &mut Map<String, Value>) {
        let Some((path, why)) = self.left_out.first() else {
            return;
        };
        let more = match self.left_out.len() - 1 {
            0 => String::new(),
            more => format!(", and {more} more"),
        };
        let mut told = result.clone();
        let line = json!({"path": path, "reason": format!("not on the map: {why}{more}")});
        match told.get_mut("skipped") {
            Some(Value::Array(skipped)) => skipped.push(line),
            _ => {
                told.insert("skipped".to_owned(), json!([line]));
            }
        }
        told.insert("outcome".to_owned(), json!("partial"));
        let fits = keeper_jobs_api::canonical(&json!(told))
            .is_ok_and(|bytes| bytes.len() as u64 <= keeper_jobs_api::LIMITS.inline_max_bytes);
        if fits {
            *result = told;
        }
    }
}

/// The graph rows a line is read against.
struct NodeRow {
    id: String,
    kind: String,
    title: String,
    description: Option<String>,
    properties: Map<String, Value>,
    active: bool,
    revision: String,
    lifecycle_revision: String,
}

fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// A JSON column, whether the replica answers its text or its value.
fn object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::String(raw)) => serde_json::from_str(raw).unwrap_or_default(),
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    }
}

struct Graph<'d> {
    domain: &'d Domain,
}

impl Graph<'_> {
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, Value> {
        self.domain
            .source
            .replica
            .query(sql, params)
            .map_err(|error| replica_failure(&error))
    }

    /// The node bound to the folder `entry`, on the map or taken off it.
    fn node_of(&self, entry: &str) -> Result<Option<NodeRow>, Value> {
        let rows = self.query(
            "SELECT n.* FROM kg_file_refs r JOIN kg_nodes n ON n.id = r.node_id \
             WHERE r.entry_id = ?",
            &[json!(entry)],
        )?;
        Ok(rows.first().and_then(|row| {
            Some(NodeRow {
                id: text(row, "id")?,
                kind: text(row, "kind")?,
                title: text(row, "title")?,
                description: text(row, "description"),
                properties: object(row.get("properties")),
                active: text(row, "lifecycle")? == "active",
                revision: text(row, "revision")?,
                lifecycle_revision: text(row, "lifecycle_revision")?,
            })
        }))
    }

    /// The nearest folder above `entry` that is on the map.
    fn holder(&self, files: &Files, entry: &Entry) -> Result<Option<NodeRow>, Value> {
        let mut at = entry.clone();
        while !at.is_root() {
            let Some(above) = files.entry(&at.parent_id).map_err(|e| files_failure(&e))? else {
                return Ok(None);
            };
            at = above;
            let node = self.node_of(&at.id)?;
            if let Some(node) = node.filter(|n| n.active && n.kind == COLLECTION) {
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    /// The order keys of what `collection` holds.
    fn order_keys(&self, collection: &str) -> Result<Vec<String>, Value> {
        let rows = self.query(
            "SELECT properties FROM kg_edges WHERE from_id = ? AND type = 'contains' \
             AND lifecycle = 'active'",
            &[json!(collection)],
        )?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                Some(
                    object(row.get("properties"))
                        .get(ORDER_KEY)?
                        .as_str()?
                        .to_owned(),
                )
            })
            .collect())
    }

    /// Whether `field` of node `id` is this caller's to replace: the last
    /// change of it was its own, or nobody ever wrote it.
    fn is_ours(&self, id: &str, field: &str) -> Result<bool, Value> {
        let rows = self.query(
            "SELECT o.operation, o.before_value, o.after_value, e.actor_id \
             FROM kg_event_ops o JOIN kg_events e ON e.id = o.event_id \
             WHERE o.entity_type = 'node' AND o.entity_id = ? \
             ORDER BY CAST(e.graph_seq AS INTEGER) DESC, o.ordinal DESC",
            &[json!(id)],
        )?;
        let mut created = false;
        for row in &rows {
            let said = |column: &str| {
                object(row.get(column))
                    .get(field)
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            if said("before_value") != said("after_value") {
                let actor = row.get("actor_id").and_then(Value::as_str);
                return Ok(actor == Some(&self.domain.source.actor));
            }
            created |= row.get("operation").and_then(Value::as_str) == Some("create");
        }
        // Known from its making on, and never written.
        Ok(created)
    }
}

/// The operations one line takes: none when its node says the same already.
enum Planned {
    Nothing,
    Ops(Vec<ChangeOp>),
    LeftOut(&'static str),
}

/// What is known of the graph while the lines are read against it.
#[derive(Default)]
struct Seen {
    /// The folders a line was read for: one folder has one node.
    folders: BTreeSet<String>,
    /// The order keys of what each collection holds, new nodes included.
    keys: BTreeMap<String, Vec<String>>,
}

/// Bring `lines` to the graph. An error is one a later call may get past.
pub(super) fn bring(
    domain: &Domain,
    files: &Files,
    drive: &str,
    document: &Document,
    lines: &[Line],
) -> Result<Brought, Value> {
    let name = [domain.name().to_owned()];
    if !domain.hold(keeper_files::graph::GRAPH_VARIABLE, &name)? {
        return Ok(Brought::none(lines, "the graph is not open to this runner"));
    }
    let graph = Graph { domain };
    let mut context: Option<Option<String>> = None;
    let mut history = false;
    for _ in 0..TRIES {
        let rows = domain.source.replica.state().rows;
        let mut brought = Brought::default();
        let mut seen = Seen::default();
        // The lines of each change, with the operations each one takes.
        let mut batches: Vec<Vec<(&Line, Vec<ChangeOp>)>> = Vec::new();
        for line in lines {
            // The history is large, and only a change of words asks for it.
            let mut ours = |id: &str, field: &str| -> Result<bool, Value> {
                if !history {
                    history =
                        domain.hold(keeper_graph::protocol::scope::HISTORY_VARIABLE, &name)?;
                }
                Ok(history && graph.is_ours(id, field)?)
            };
            match plan(&graph, files, drive, document, line, &mut seen, &mut ours)? {
                Planned::Nothing => {}
                Planned::LeftOut(why) => brought.leave_out(line, why),
                Planned::Ops(ops) => match batches.last_mut() {
                    Some(batch) if held(batch) + ops.len() <= BATCH => batch.push((line, ops)),
                    _ => batches.push(vec![(line, ops)]),
                },
            }
        }
        let mut moved = false;
        while let Some(batch) = batches.pop() {
            let context = match &context {
                Some(context) => context.clone(),
                None => context.insert(open_run(domain)?).clone(),
            };
            let ops = batch.iter().flat_map(|(_, ops)| ops.clone()).collect();
            match send(domain, ops, context)? {
                Sent::Accepted => {}
                Sent::Moved => {
                    moved = true;
                    break;
                }
                // One line the graph does not take keeps no other out. A grant
                // that does not reach there says the same of each.
                Sent::Refused(code) if batch.len() > 1 && code != FORBIDDEN => {
                    batches.extend(batch.into_iter().map(|line| vec![line]));
                }
                Sent::Refused(code) => {
                    for (line, _) in batch {
                        brought.leave_out(line, &code);
                    }
                }
            }
        }
        if !moved {
            return Ok(brought);
        }
        catch_up(domain, rows);
    }
    // The next run finds it at rest.
    Ok(Brought::none(lines, "the graph kept changing"))
}

fn held(batch: &[(&Line, Vec<ChangeOp>)]) -> usize {
    batch.iter().map(|(_, ops)| ops.len()).sum()
}

/// What `line` asks of the graph as this device holds it.
fn plan(
    graph: &Graph<'_>,
    files: &Files,
    drive: &str,
    document: &Document,
    line: &Line,
    seen: &mut Seen,
    ours: &mut dyn FnMut(&str, &str) -> Result<bool, Value>,
) -> Result<Planned, Value> {
    const NO_FOLDER: &str = "the drive has no such folder";
    if !line.is_sound() {
        return Ok(Planned::LeftOut(
            "its title or its address cannot stand there",
        ));
    }
    if !is_below(&line.path) {
        return Ok(Planned::LeftOut(NO_FOLDER));
    }
    let path = format!("{}/{}", document.target, line.path);
    let Some(entry) = folder_at(files, drive, &path)?
        .map(|id| files.entry(&id).map_err(|e| files_failure(&e)))
        .transpose()?
        .flatten()
    else {
        return Ok(Planned::LeftOut(NO_FOLDER));
    };
    if !seen.folders.insert(entry.id.clone()) {
        return Ok(Planned::LeftOut("another line names the same folder"));
    }
    if let Some(node) = graph.node_of(&entry.id)? {
        // Somebody took it off the map, or made something else of it.
        if !node.active || node.kind != COLLECTION {
            return Ok(Planned::Nothing);
        }
        let mut set = NodeFields::default();
        if node.title != line.title && ours(&node.id, "title")? {
            set.title = Some(line.title.clone());
        }
        if node.description.as_deref() != line.description() && ours(&node.id, "description")? {
            set.description = Some(line.description().map(str::to_owned));
        }
        let mut set_properties = Map::new();
        if node.properties.get(ADDRESS).and_then(Value::as_str) != Some(&line.url) {
            set_properties.insert(ADDRESS.to_owned(), json!(line.url));
        }
        if set == NodeFields::default() && set_properties.is_empty() {
            return Ok(Planned::Nothing);
        }
        // The source's words are marked as such on a node made by somebody
        // else too, and on one that was made while the source was trusted.
        let marked = node.properties.get(INTEGRITY).and_then(Value::as_str) == Some(UNTRUSTED);
        if set != NodeFields::default() && !document.trusted && !marked {
            set_properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
        }
        return Ok(Planned::Ops(vec![ChangeOp::UpdateNode {
            id: node.id,
            expected_revision: node.revision,
            set,
            set_properties,
            remove_properties: Vec::new(),
        }]));
    }

    let Some(holder) = graph.holder(files, &entry)? else {
        return Ok(Planned::LeftOut("no folder above it is on the map"));
    };
    let id = ulid::Ulid::new().to_string();
    let mut properties = Map::new();
    properties.insert(
        file_ref::DIRECTORY.to_owned(),
        json!(file_ref::text(graph.domain.name(), &entry.id)),
    );
    properties.insert(ADDRESS.to_owned(), json!(line.url));
    if !document.trusted {
        properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
    }
    if !seen.keys.contains_key(&holder.id) {
        let held = graph.order_keys(&holder.id)?;
        seen.keys.insert(holder.id.clone(), held);
    }
    let siblings = seen.keys.entry(holder.id.clone()).or_default();
    let held: Vec<&str> = siblings.iter().map(String::as_str).collect();
    let mut order = Map::new();
    if let Some(key) = later_key(&entry.name, &held) {
        order.insert(ORDER_KEY.to_owned(), json!(key));
        siblings.push(key);
    }
    Ok(Planned::Ops(vec![
        ChangeOp::CreateNode {
            id: id.clone(),
            kind: COLLECTION.to_owned(),
            title: line.title.clone(),
            description: line.description().map(str::to_owned),
            properties,
        },
        ChangeOp::CreateEdge {
            id: ulid::Ulid::new().to_string(),
            from_id: holder.id,
            to_id: id,
            edge_type: CONTAINS.to_owned(),
            properties: order,
            from_lifecycle_revision: Some(holder.lifecycle_revision),
            to_lifecycle_revision: None,
        },
    ]))
}

/// Whether `path` names something below the target, and nothing else.
fn is_below(path: &str) -> bool {
    path.split('/')
        .all(|name| keeper_files_api::names::admit_name(name).is_ok())
}

/// The context this caller's changes are made in. A tool acts in a run the
/// server opens for it; a person's device is refused one and needs none.
fn open_run(domain: &Domain) -> Result<Option<String>, Value> {
    let ask = |operation: &str, params: Value| -> Result<Option<String>, Value> {
        match domain.source.replica.remote_query(operation, params) {
            Ok(rows) => Ok(rows.first().and_then(|row| text(row, "context"))),
            Err(
                ReplicaError::Rejected { .. }
                | ReplicaError::Remote {
                    retryable: false, ..
                },
            ) => Ok(None),
            Err(error) => Err(replica_failure(&error)),
        }
    };
    let Some(context) = ask(OPEN_RUN, json!({"version": 1}))? else {
        return Ok(None);
    };
    // The run says what it reads before it writes there.
    ask(ADMIT_READ, admit_read_params(&context, domain.name()))?;
    Ok(Some(context))
}

enum Sent {
    Accepted,
    /// The graph is not what the change was planned from.
    Moved,
    Refused(String),
}

/// Send `ops` as one change and wait for its outcome.
fn send(domain: &Domain, ops: Vec<ChangeOp>, context: Option<String>) -> Result<Sent, Value> {
    let refused = |code: &str| Ok(Sent::Refused(code.to_owned()));
    let change = match Change::new(ops, None, None, normalise) {
        Ok(change) => change,
        Err(refusal) => return refused(refusal.code()),
    };
    let requests = GraphRequests::new(domain.source.clone());
    let request = Request {
        request_id: ulid::Ulid::new().to_string(),
        context_id: context,
        payload: change.payload(),
    };
    let key = match requests.key(DESCRIPTOR, &request) {
        Ok(key) => key,
        Err(refusal) => return refused(refusal.code()),
    };
    let unheard = |_| offline();
    let mut attempt = requests.submit(&key, &request).map_err(unheard)?;
    for wait in OUTCOME_WAITS_MS {
        std::thread::sleep(Duration::from_millis(wait));
        let receipt = requests
            .remote_receipt(&key, request.context_id.as_deref())
            .unwrap_or_default();
        match requests.resolve(&key, &attempt, receipt.as_ref()) {
            GraphOutcome::Accepted { .. } => return Ok(Sent::Accepted),
            GraphOutcome::Conflict { .. } => return Ok(Sent::Moved),
            GraphOutcome::PendingVisibility { .. } => {}
            GraphOutcome::Pending { .. } => {
                // A refusal before the command ran names its code.
                if let Err(
                    ReplicaError::Remote {
                        code,
                        retryable: false,
                        ..
                    }
                    | ReplicaError::Rejected { code, .. },
                ) = attempt.result()
                {
                    return refused(code);
                }
                // Not heard: the same request again, which is applied once.
                attempt = requests.submit(&key, &request).map_err(unheard)?;
            }
            outcome => return refused(outcome.code(&key).unwrap_or("refused")),
        }
    }
    Err(offline())
}

/// Let the replica hear what moved since `rows`.
fn catch_up(domain: &Domain, rows: u64) {
    let replica = &domain.source.replica;
    replica.sync_now();
    for _ in 0..100 {
        if replica.state().rows != rows {
            return;
        }
        std::thread::sleep(super::POLL);
    }
}
