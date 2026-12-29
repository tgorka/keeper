//! The files half of a keeper-hq for tests, judged by
//! [`keeper_files_api::rules`], together with a [`Replica`] whose
//! [`Replica::query`] runs real SQL over an in-memory SQLite holding the
//! replicated `files_*` tables.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files_api::caller::Caller;
use keeper_files_api::facts::{
    self, Attempt, Catalogue, FactsRefusal, FactsRow, FactsState, Recorded,
};
use keeper_files_api::refusal::{Code, Refusal};
use keeper_files_api::retention::{self, Layer, OldVersion, OldVersionsPage, Setting, Sum};
use keeper_files_api::rows::{Entry, Event, Head, Op, Proposal, ProposalReviewer, Review};
use keeper_files_api::rules::{self, evaluate, Accepted, Manifest, Server};
use keeper_files_api::wire::START_REMOVAL;
use keeper_files_api::CHANGE_LIMIT;
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
    ReplicaError, ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase,
    WindowState,
};
use rusqlite::types::ValueRef;
use serde_json::{json, Map, Value};
use tokio::sync::watch;

const INITIAL_RECORDED_AT_MS: i64 = 1_767_225_600_000;
const RECORDED_AT_STEP_MS: i64 = 1_000;

const CREATE_FILES_ENTRIES: &str = "
CREATE TABLE files_entries (
    id TEXT PRIMARY KEY,
    domain TEXT,
    drive_key TEXT,
    parent_id TEXT,
    name TEXT,
    name_fold TEXT,
    kind TEXT,
    content_id TEXT,
    size INTEGER,
    media_type TEXT,
    mtime_ms INTEGER,
    mode TEXT,
    revision TEXT,
    lifecycle TEXT,
    created_event_id TEXT,
    updated_event_id TEXT,
    updated_seq TEXT,
    author_actor TEXT,
    author_client TEXT
)";

const CREATE_FILES_HEAD: &str = "
CREATE TABLE files_head (
    id TEXT PRIMARY KEY,
    domain TEXT,
    seq TEXT,
    event_id TEXT,
    digest TEXT,
    drives TEXT,
    author_actor TEXT,
    author_client TEXT
)";

const CREATE_FILES_RECEIPTS: &str = "
CREATE TABLE files_receipts (
    id TEXT PRIMARY KEY,
    client_scope TEXT,
    descriptor TEXT,
    request_id TEXT,
    request_digest TEXT,
    outcome TEXT,
    reason TEXT,
    event_id TEXT,
    seq TEXT,
    detail TEXT,
    recorded_at_ms INTEGER,
    author_actor TEXT,
    author_client TEXT
)";

const CREATE_FILES_PROPOSALS: &str = "
CREATE TABLE files_proposals (
    id TEXT PRIMARY KEY,
    domain TEXT,
    proposal_id TEXT,
    revision TEXT,
    status TEXT,
    reason TEXT,
    digest TEXT,
    change TEXT,
    reviewers TEXT,
    expires_at_ms INTEGER,
    proposer_actor TEXT,
    proposer_client TEXT,
    proposer_context TEXT,
    origin_actor TEXT,
    origin_chain TEXT,
    source_labels TEXT,
    created_at_ms INTEGER,
    decided_at_ms INTEGER,
    decided_by TEXT,
    decided_event_id TEXT,
    change_set_id TEXT,
    job_id TEXT,
    job_ordinal INTEGER,
    job_attempt_id TEXT,
    author_actor TEXT,
    author_client TEXT
)";

const CREATE_FILES_PROPOSAL_REVIEWERS: &str = "
CREATE TABLE files_proposal_reviewers (
    id TEXT PRIMARY KEY,
    domain TEXT,
    reviewer_actor TEXT,
    proposal_id TEXT,
    revision TEXT,
    status TEXT,
    proposer_actor TEXT,
    change_set_id TEXT,
    expires_at_ms INTEGER,
    op_count INTEGER,
    author_actor TEXT,
    author_client TEXT
)";

/// The graph rows a files listing joins (story 119.1, `kg_graph`): the
/// columns it reads of `kg_nodes`, `kg_tags`, `kg_node_tags` and
/// `kg_file_refs`.
const CREATE_GRAPH_TABLES: &str = "
CREATE TABLE kg_nodes (id TEXT PRIMARY KEY, graph TEXT, kind TEXT, title TEXT, lifecycle TEXT,
  description TEXT, description_source_id TEXT, properties TEXT, merged_into_id TEXT);
CREATE TABLE kg_tags (id TEXT PRIMARY KEY, graph TEXT, text TEXT);
CREATE TABLE kg_node_tags (id TEXT PRIMARY KEY, graph TEXT, node_id TEXT, tag_id TEXT);
CREATE TABLE kg_file_refs (entry_id TEXT PRIMARY KEY, graph TEXT, node_id TEXT, node_kind TEXT)";

/// `files_facts` (story 122.6) as a device replicates it.
const CREATE_FILES_FACTS: &str = "
CREATE TABLE files_facts (
    id TEXT PRIMARY KEY,
    domain TEXT,
    facts_key TEXT,
    content_id TEXT,
    extractor TEXT,
    extractor_version INTEGER,
    media_type TEXT,
    status TEXT,
    reason TEXT,
    facts TEXT,
    bytes_read INTEGER,
    extracted_at_ms INTEGER,
    job_id TEXT
)";

/// The facts half the server holds (122.6): its rows, and the entries a
/// labelling write marked (120.2's writer, stood in for here).
#[derive(Default, Clone)]
struct FactsHalf {
    rows: BTreeMap<String, FactsRow>,
    labelled: BTreeSet<String>,
}

/// The graph half a files listing reads, as the server holds it.
#[derive(Default, Clone)]
struct GraphRows {
    /// node id → (kind, title, lifecycle)
    nodes: BTreeMap<String, (String, String, String)>,
    /// node id → its properties, where it was given any
    properties: BTreeMap<String, Value>,
    /// tag text → tag id
    tags: BTreeMap<String, String>,
    /// (node id, tag id)
    node_tags: BTreeSet<(String, String)>,
    /// entry id → node id
    file_refs: BTreeMap<String, String>,
}

type ObjectChecker = Box<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Clone)]
struct ReceiptRow {
    id: String,
    client_scope: String,
    descriptor: String,
    request_id: String,
    request_digest: String,
    outcome: String,
    reason: Option<String>,
    event_id: Option<String>,
    seq: Option<String>,
    detail: String,
    recorded_at_ms: i64,
    author_actor: String,
    author_client: String,
}

struct ServerState {
    manifest: Manifest,
    receipts: BTreeMap<String, ReceiptRow>,
    object_check: Option<ObjectChecker>,
    next_time_ms: i64,
    commands: usize,
    /// `files.freshness`'s answer (118.4's server-only record), as a test sets it.
    freshness: Option<Value>,
    old: Option<OldVersions>,
}

/// What a server says of a domain's old versions (graph-modules E09 S4): the
/// test says which there are and when they are due, for the rule is not this
/// crate's. The start is judged by the contract's own function.
#[derive(Debug, Clone, Default)]
pub struct OldVersions {
    pub setting: Option<Setting>,
    pub layer: Option<Layer>,
    /// The setting the owner started, if any did.
    pub started: Option<Setting>,
    /// Another device changes the setting to this one right after the next page was
    /// answered.
    pub moves_to: Option<Setting>,
    /// The server's time.
    pub now_ms: i64,
    /// In whatever order; a removed one is told only of its own file.
    pub versions: Vec<OldVersion>,
}

impl OldVersions {
    /// 0 due, 1 waiting, 2 removed: the order of the list.
    fn group(&self, version: &OldVersion) -> u8 {
        match (version.removed_at_ms, version.due_at_ms) {
            (Some(_), _) => 2,
            (None, Some(last)) if self.now_ms <= last => 1,
            (None, _) => 0,
        }
    }

    fn page(&self, caller: &Caller, params: &Value) -> Result<OldVersionsPage, Refusal> {
        let asked = retention::parse_old_versions(caller, params)?;
        let from: usize = match &asked.after {
            None => 0,
            Some(after) => {
                let at = after.strip_prefix("at/").and_then(|at| at.parse().ok());
                at.ok_or_else(|| Refusal::new(Code::InvalidChange))?
            }
        };
        let mut rows: Vec<&OldVersion> = self
            .versions
            .iter()
            .filter(|row| match &asked.entity_id {
                Some(entry) => row.entity_id == *entry,
                None => row.removed_at_ms.is_none(),
            })
            .collect();
        rows.sort_by_key(|row| {
            let largest = std::cmp::Reverse(row.size);
            (self.group(row), largest, row.entity_id.clone())
        });
        let sum = |group: u8| {
            let own = || rows.iter().filter(|row| self.group(row) == group);
            let once: BTreeMap<&str, u64> = own()
                .map(|row| (row.content_id.as_str(), row.size))
                .collect();
            Sum {
                count: own().count() as u64,
                bytes: once.values().sum(),
            }
        };
        let end = from.saturating_add(asked.limit as usize);
        Ok(OldVersionsPage {
            setting: self.setting.clone(),
            layer: self.layer,
            state: retention::state(self.started.as_ref(), self.setting.as_ref()),
            now_ms: self.now_ms,
            due: sum(0),
            waiting: sum(1),
            versions: rows
                .iter()
                .skip(from)
                .take(asked.limit as usize)
                .map(|row| (*row).clone())
                .collect(),
            next: (end < rows.len()).then(|| format!("at/{end}")),
        })
    }
}

struct Snapshot {
    entries: Vec<(Entry, String, String)>,
    head: Option<(Head, String, String)>,
    receipts: Vec<ReceiptRow>,
    proposals: Vec<Proposal>,
    proposal_reviewers: Vec<(ProposalReviewer, String)>,
}

/// `<a>:<actor><c>:<client>`, where `a` and `c` are the UTF-8 byte lengths.
#[must_use]
pub fn client_scope(actor: &str, client: &str) -> String {
    format!("{}:{actor}{}:{client}", actor.len(), client.len())
}

fn value_to_text(value: Value) -> String {
    match value {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

fn enum_word<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value).map_or_else(|_| String::new(), value_to_text)
}

fn collect_content_ids(params: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(payload) = params.get("payload") else {
        return ids;
    };
    if let Some(cid) = payload
        .get("operation")
        .and_then(|op| op.get("content_id"))
        .and_then(Value::as_str)
    {
        ids.push(cid.to_owned());
    }
    if let Some(ops) = payload.get("operations").and_then(Value::as_array) {
        for op in ops {
            if let Some(cid) = op.get("content_id").and_then(Value::as_str) {
                ids.push(cid.to_owned());
            }
        }
    }
    if let Some(ops) = payload
        .get("change")
        .and_then(|c| c.get("operations"))
        .and_then(Value::as_array)
    {
        for op in ops {
            if let Some(cid) = op.get("content_id").and_then(Value::as_str) {
                ids.push(cid.to_owned());
            }
        }
    }
    ids
}

/// Which commands' parameters a validator of the server throws on.
type Breaks = Box<dyn Fn(&Value) -> bool + Send + Sync>;

/// The requests a throwing validator refused, and which it refuses.
#[derive(Default)]
struct Broken {
    breaks: Option<Breaks>,
    /// By client and request: the code the request is bound to for good.
    bound: BTreeMap<(String, String), String>,
}

/// The code of a validator that threw instead of judging.
const VALIDATOR_ERROR: &str = "sync.validator_error";

/// The files half of a keeper-hq: one domain's manifest judged by the
/// contract's reference rules.
pub struct FilesServer {
    state: Mutex<ServerState>,
    graph: Mutex<GraphRows>,
    facts: Mutex<FactsHalf>,
    broken: Mutex<Broken>,
    next_id: AtomicU64,
}

impl FilesServer {
    /// Creates an empty files server for `domain`.
    #[must_use]
    pub fn new(domain: &str) -> Arc<FilesServer> {
        let manifest = Manifest {
            domain: domain.to_owned(),
            ..Manifest::default()
        };
        Arc::new(Self {
            state: Mutex::new(ServerState {
                manifest,
                receipts: BTreeMap::new(),
                object_check: None,
                next_time_ms: INITIAL_RECORDED_AT_MS,
                commands: 0,
                freshness: None,
                old: None,
            }),
            graph: Mutex::new(GraphRows::default()),
            facts: Mutex::new(FactsHalf::default()),
            broken: Mutex::default(),
            next_id: AtomicU64::new(1),
        })
    }

    /// From now on a validator of the server throws on each command whose
    /// parameters `breaks` names, as a fault of the server's own does: no
    /// change, no decision and no receipt, and the request is bound to that
    /// answer for good, also once [`FilesServer::mend_validator`] was called.
    pub fn break_validator(&self, breaks: impl Fn(&Value) -> bool + Send + Sync + 'static) {
        self.broken().breaks = Some(Box::new(breaks));
    }

    /// The validator throws no more. What it threw on keeps its answer.
    pub fn mend_validator(&self) {
        self.broken().breaks = None;
    }

    fn broken(&self) -> MutexGuard<'_, Broken> {
        self.broken.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The answer of a validator that throws on `request` of `client`: the
    /// first time the command's own rejected result, and ever after that the
    /// refusal of a request that is bound to it.
    fn undecided(&self, client: &str, request: &str, params: &Value) -> Option<ReplicaError> {
        let key = (client.to_owned(), request.to_owned());
        let mut broken = self.broken();
        if let Some(code) = broken.bound.get(&key) {
            return Some(ReplicaError::Remote {
                code: "operation.forbidden".to_owned(),
                message: code.clone(),
                retryable: false,
            });
        }
        if !broken.breaks.as_ref().is_some_and(|breaks| breaks(params)) {
            return None;
        }
        // A request that was decided before keeps its receipt.
        if self
            .lock()
            .receipts
            .values()
            .any(|receipt| receipt.request_id == request && receipt.author_client == client)
        {
            return None;
        }
        broken.bound.insert(key, VALIDATOR_ERROR.to_owned());
        Some(ReplicaError::Rejected {
            code: VALIDATOR_ERROR.to_owned(),
            message: "a validator failed".to_owned(),
        })
    }

    /// Bind file entry `entry_id` to a graph node of `kind` (`Resource` or
    /// `Collection`) titled `title`, as 116.5's `kg_file_refs` does; the
    /// node's id.
    pub fn bind_node(&self, entry_id: &str, kind: &str, title: &str) -> String {
        let node_id = self.next_id();
        let mut graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
        graph.nodes.insert(
            node_id.clone(),
            (kind.to_owned(), title.to_owned(), "active".to_owned()),
        );
        graph.file_refs.insert(entry_id.to_owned(), node_id.clone());
        node_id
    }

    /// Tag node `node_id` with `text` (one tag row per text).
    pub fn tag_node(&self, node_id: &str, text: &str) {
        let fresh = self.next_id();
        let mut graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
        let tag_id = graph.tags.entry(text.to_owned()).or_insert(fresh).clone();
        graph.node_tags.insert((node_id.to_owned(), tag_id));
    }

    /// Set node `node_id`'s lifecycle (`active`, `archived`, `merged`).
    pub fn set_node_lifecycle(&self, node_id: &str, lifecycle: &str) {
        let mut graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(node) = graph.nodes.get_mut(node_id) {
            lifecycle.clone_into(&mut node.2);
        }
    }

    /// Give node `node_id` the properties `properties`, an object.
    pub fn set_node_properties(&self, node_id: &str, properties: Value) {
        let mut graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
        graph.properties.insert(node_id.to_owned(), properties);
    }

    /// `files.record_facts` judged by the contract's reference rule against
    /// this server's manifest, labelled entries and rows; `current` is the
    /// attempt the registration point would judge current. An accepted call
    /// writes and deletes `files_facts` rows only: no event, no head.
    pub fn record_facts(
        &self,
        catalogue: &Catalogue,
        current: Option<&Attempt>,
        params: &Value,
    ) -> Result<Recorded, FactsRefusal> {
        let mut state = self.lock();
        let now_ms = state.next_time_ms;
        state.next_time_ms += RECORDED_AT_STEP_MS;
        let mut half = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        let recorded = facts::record(
            catalogue,
            &FactsState {
                manifest: &state.manifest,
                labelled: &half.labelled,
                rows: &half.rows,
            },
            current,
            params,
            now_ms,
        )?;
        for id in &recorded.deletes {
            half.rows.remove(id);
        }
        for row in &recorded.writes {
            half.rows.insert(row.id.clone(), row.clone());
        }
        Ok(recorded)
    }

    /// Label entry `entry_id` (its `sources` set), deleting its content's
    /// facts in the same step: the stand-in for 120.2's labelling writer
    /// (122.6-AC7 (a)).
    pub fn label_entry(&self, entry_id: &str) {
        let content = self.entry(entry_id).and_then(|entry| entry.content_id);
        let mut half = self.facts.lock().unwrap_or_else(PoisonError::into_inner);
        half.labelled.insert(entry_id.to_owned());
        if let Some(content) = content {
            half.rows.retain(|_, row| row.content_id != content);
        }
    }

    /// Every `files_facts` row the server holds, by id.
    #[must_use]
    pub fn facts_rows(&self) -> BTreeMap<String, FactsRow> {
        self.facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .rows
            .clone()
    }

    fn graph_rows(&self) -> GraphRows {
        self.graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn lock(&self) -> MutexGuard<'_, ServerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_id(&self) -> String {
        let n = self.next_id.fetch_add(1, Ordering::SeqCst);
        format!("01J{n:023}")
    }

    /// Registers what the object store holds: consulted for every content id
    /// a command names (`content_id` in `payload.operation` or
    /// `payload.operations[*]`) before evaluating; ids it answers `true` for
    /// are inserted into `manifest.objects`.
    pub fn set_objects(&self, has: impl Fn(&str) -> bool + Send + Sync + 'static) {
        self.lock().object_check = Some(Box::new(has));
    }

    /// Marks a content id present in the store.
    pub fn add_object(&self, content_id: &str) {
        self.lock().manifest.objects.insert(content_id.to_owned());
    }

    /// Sets `actor`'s domain role in the manifest.
    pub fn set_role(&self, actor: &str, role: Role) {
        self.lock().manifest.roles.insert(actor.to_owned(), role);
    }

    fn make_server(&self, recorded_at_ms: i64, client_id: &str) -> Server {
        Server {
            event_id: self.next_id(),
            recorded_at_ms,
            client_id: client_id.to_owned(),
            review_id: Some(self.next_id()),
            event_ids: (0..127).map(|_| self.next_id()).collect(),
            review_ids: (0..127).map(|_| self.next_id()).collect(),
            release: None,
        }
    }

    fn prepare_caller_and_objects(
        state: &mut ServerState,
        caller: &Caller,
        params: &Value,
    ) -> Caller {
        let content_ids = collect_content_ids(params);
        if let Some(has) = &state.object_check {
            for cid in &content_ids {
                if has(cid) {
                    state.manifest.objects.insert(cid.clone());
                }
            }
        }
        let mut effective = caller.clone();
        match &mut effective {
            Caller::Agent {
                verified_uploads, ..
            }
            | Caller::Tool {
                verified_uploads, ..
            }
            | Caller::Job {
                verified_uploads, ..
            } => {
                for cid in content_ids {
                    if state.manifest.objects.contains(&cid) && !verified_uploads.contains(&cid) {
                        verified_uploads.push(cid);
                    }
                }
            }
            Caller::Person { .. } | Caller::Import { .. } | Caller::Admin { .. } => {}
        }
        effective
    }

    #[allow(clippy::too_many_arguments)]
    fn record_receipt(
        state: &mut ServerState,
        caller: &Caller,
        client_id: &str,
        descriptor: &str,
        params: &Value,
        recorded_at_ms: i64,
        outcome: String,
        reason: Option<String>,
        event_id: Option<String>,
        seq: Option<String>,
        detail: String,
    ) {
        let request_id = params
            .get("request_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let scope = client_scope(caller.actor_id(), client_id);
        let receipt_id = format!("{descriptor}/{request_id}/{scope}");
        state.receipts.insert(
            receipt_id.clone(),
            ReceiptRow {
                id: receipt_id,
                client_scope: scope,
                descriptor: descriptor.to_owned(),
                request_id,
                request_digest: String::new(),
                outcome,
                reason,
                event_id,
                seq,
                detail,
                recorded_at_ms,
                author_actor: caller.actor_id().to_owned(),
                author_client: client_id.to_owned(),
            },
        );
    }

    fn refusal_receipt_fields(refusal: &Refusal) -> (String, Option<String>, String) {
        let detail = refusal.detail.as_ref().map_or_else(
            || "{}".to_owned(),
            |d| serde_json::to_string(d).unwrap_or_else(|_| "{}".to_owned()),
        );
        if refusal.code == Code::Conflict {
            ("conflict".to_owned(), None, detail)
        } else {
            ("rejected".to_owned(), Some(enum_word(refusal.code)), detail)
        }
    }

    /// Runs one command (`files.propose`, `files.decide`, or any `evaluate`
    /// command) as `caller` from device `client_id` and records its receipt.
    /// Returns `Ok(Some(seq))` when an event was accepted, or `Ok(None)` when
    /// no single event sequence was assigned (e.g. `proposed` or a list).
    pub fn command(
        &self,
        caller: &Caller,
        client_id: &str,
        descriptor: &str,
        params: Value,
    ) -> Result<Option<String>, Refusal> {
        match descriptor {
            "files.propose" => {
                let mut state = self.lock();
                state.commands += 1;
                let effective = Self::prepare_caller_and_objects(&mut state, caller, &params);
                let recorded_at_ms = state.next_time_ms;
                state.next_time_ms += RECORDED_AT_STEP_MS;
                let server = self.make_server(recorded_at_ms, client_id);
                let result = rules::propose(&mut state.manifest, &effective, &params, &server);
                let (outcome, reason, detail) = match &result {
                    Ok(detail) => (
                        "proposed".to_owned(),
                        None,
                        serde_json::to_string(detail).unwrap_or_else(|_| "{}".to_owned()),
                    ),
                    Err(refusal) => Self::refusal_receipt_fields(refusal),
                };
                Self::record_receipt(
                    &mut state,
                    caller,
                    client_id,
                    descriptor,
                    &params,
                    recorded_at_ms,
                    outcome,
                    reason,
                    None,
                    None,
                    detail,
                );
                result.map(|_| None)
            }
            "files.decide" => {
                let mut state = self.lock();
                state.commands += 1;
                let effective = Self::prepare_caller_and_objects(&mut state, caller, &params);
                let recorded_at_ms = state.next_time_ms;
                state.next_time_ms += RECORDED_AT_STEP_MS;
                let server = self.make_server(recorded_at_ms, client_id);
                let result = rules::decide(&mut state.manifest, &effective, &params, &server);
                let (outcome, reason, event_id, seq, detail) = match &result {
                    Ok(receipt) => (
                        enum_word(receipt.outcome),
                        receipt.code.map(enum_word),
                        receipt.event_id.clone(),
                        receipt.seq.clone(),
                        serde_json::to_string(&receipt.detail).unwrap_or_else(|_| "[]".to_owned()),
                    ),
                    Err(refusal) => {
                        let (outcome, reason, detail) = Self::refusal_receipt_fields(refusal);
                        (outcome, reason, None, None, detail)
                    }
                };
                Self::record_receipt(
                    &mut state,
                    caller,
                    client_id,
                    descriptor,
                    &params,
                    recorded_at_ms,
                    outcome,
                    reason,
                    event_id,
                    seq,
                    detail,
                );
                result.map(|receipt| receipt.seq)
            }
            START_REMOVAL => {
                let mut state = self.lock();
                state.commands += 1;
                let recorded_at_ms = state.next_time_ms;
                state.next_time_ms += RECORDED_AT_STEP_MS;
                let present = state.old.as_ref().and_then(|old| old.setting.clone());
                let result = retention::start(caller, &params, present.as_ref());
                let (outcome, reason, detail) = match &result {
                    Ok(_) => ("accepted".to_owned(), None, "{}".to_owned()),
                    Err(refusal) => Self::refusal_receipt_fields(refusal),
                };
                if let (Ok(started), Some(old)) = (&result, &mut state.old) {
                    old.started = Some(started.clone());
                }
                Self::record_receipt(
                    &mut state,
                    caller,
                    client_id,
                    descriptor,
                    &params,
                    recorded_at_ms,
                    outcome,
                    reason,
                    None,
                    None,
                    detail,
                );
                result.map(|_| None)
            }
            _ => self
                .apply(caller, client_id, descriptor, params)
                .map(|accepted| Some(accepted.event.seq)),
        }
    }

    /// From now on this server knows of old versions, and says `old` of them;
    /// before that it is one that is older than the query.
    pub fn set_old_versions(&self, old: OldVersions) {
        self.lock().old = Some(old);
    }

    /// Changes what [`FilesServer::set_old_versions`] was given last.
    pub fn change_old_versions(&self, change: impl FnOnce(&mut OldVersions)) {
        change(self.lock().old.get_or_insert_default());
    }

    /// What this server knows of old versions, as it stands.
    #[must_use]
    pub fn old_versions(&self) -> Option<OldVersions> {
        self.lock().old.clone()
    }

    /// When the content `id` was removed.
    fn removed_at(state: &ServerState, id: &str) -> Option<i64> {
        let gone = state.old.iter().flat_map(|old| &old.versions);
        gone.filter(|one| one.content_id == id)
            .find_map(|one| one.removed_at_ms)
    }

    /// Sets what `files.freshness` answers (the import's record, 118.4).
    pub fn set_freshness(&self, answer: Value) {
        self.lock().freshness = Some(answer);
    }

    /// Evaluates one read query (`files.history`, `files.preview_reversal`,
    /// `files.proposal`, `files.proposals`, `files.unreviewed`,
    /// `files.freshness`) as `caller`.
    pub fn query(
        &self,
        caller: &Caller,
        operation: &str,
        params: &Value,
    ) -> Result<Value, Refusal> {
        let mut state = self.lock();
        match operation {
            "files.history" => {
                let page = rules::history(&state.manifest, caller, params)?;
                serde_json::to_value(page).map_err(|_| Refusal::new(Code::InvalidChange))
            }
            "files.preview_reversal" => {
                let preview = rules::preview_reversal(&state.manifest, caller, params)?;
                serde_json::to_value(preview).map_err(|_| Refusal::new(Code::InvalidChange))
            }
            "files.proposal" => {
                let proposals = rules::proposal(&state.manifest, caller, params)?;
                let value = serde_json::to_value(proposals)
                    .map_err(|_| Refusal::new(Code::InvalidChange))?;
                Ok(json!({ "proposals": value }))
            }
            "files.proposals" => {
                let page = rules::proposals(&state.manifest, caller, params, state.next_time_ms)?;
                serde_json::to_value(page).map_err(|_| Refusal::new(Code::InvalidChange))
            }
            "files.unreviewed" => {
                let page = rules::unreviewed(&state.manifest, caller, params)?;
                serde_json::to_value(page).map_err(|_| Refusal::new(Code::InvalidChange))
            }
            retention::OLD_VERSIONS => {
                let page = state.old.clone().unwrap_or_default().page(caller, params)?;
                if let Some(old) = &mut state.old {
                    old.setting = old.moves_to.take().or(old.setting.take());
                }
                serde_json::to_value(page).map_err(|_| Refusal::new(Code::InvalidChange))
            }
            "files.freshness" => {
                if params.get("domain").and_then(Value::as_str)
                    != Some(state.manifest.domain.as_str())
                {
                    return Err(Refusal::new(Code::Forbidden));
                }
                Ok(state
                    .freshness
                    .clone()
                    .unwrap_or_else(|| json!({ "last_commit_time_ms": null, "last_run": null })))
            }
            // As the server does (`files/resolve.ts`, `graph/reads.ts`), and as strictly: a
            // question that lacks a member is refused, however often it is asked.
            "files.resource_of" => {
                let entry_id = params.get("entry_id").and_then(Value::as_str);
                let entry_id = entry_id.ok_or_else(|| Refusal::new(Code::InvalidChange))?;
                let graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
                let node = graph.file_refs.get(entry_id);
                Ok(match node.and_then(|id| Some((id, graph.nodes.get(id)?))) {
                    None => json!({"status": "none"}),
                    Some((id, (kind, _, lifecycle))) => json!({
                        "status": "found", "entry_id": entry_id, "node_id": id,
                        "node_kind": kind, "lifecycle": lifecycle,
                    }),
                })
            }
            "graph.get_node" => {
                let archived = params.get("include_archived").and_then(Value::as_bool);
                let id = params.get("id").and_then(Value::as_str);
                let (Some(Value::Null), Some(archived), Some(id)) =
                    (params.get("context_id"), archived, id)
                else {
                    return Err(Refusal::new(Code::InvalidChange));
                };
                let graph = self.graph.lock().unwrap_or_else(PoisonError::into_inner);
                let node = graph.nodes.get(id);
                Ok(match node.filter(|node| archived || node.2 == "active") {
                    None => Value::Null,
                    Some((kind, title, lifecycle)) => json!({
                        "id": id, "kind": kind, "title": title, "lifecycle": lifecycle,
                        "properties": graph.properties.get(id).cloned().unwrap_or_else(|| json!({})),
                        "tags": [],
                    }),
                })
            }
            _ => Err(Refusal::new(Code::InvalidChange)),
        }
    }

    /// Runs one command as `caller` from device `client_id` against the
    /// contract's reference rules and records its receipt row.
    pub fn apply(
        &self,
        caller: &Caller,
        client_id: &str,
        descriptor: &str,
        params: Value,
    ) -> Result<Accepted, Refusal> {
        let mut state = self.lock();
        state.commands += 1;

        let effective = Self::prepare_caller_and_objects(&mut state, caller, &params);

        let recorded_at_ms = state.next_time_ms;
        state.next_time_ms += RECORDED_AT_STEP_MS;
        let server = self.make_server(recorded_at_ms, client_id);

        let mut removed = None;
        for id in collect_content_ids(&params) {
            if let Some(at_ms) = Self::removed_at(&state, &id) {
                state.manifest.objects.remove(&id);
                removed = Some(at_ms);
            }
        }
        let result = evaluate(
            &mut state.manifest,
            &effective,
            descriptor,
            &params,
            &server,
        )
        .map_err(|refusal| match removed {
            Some(at_ms) if refusal.code == Code::ContentAbsent => Refusal::version_removed(at_ms),
            _ => refusal,
        });

        let (outcome, reason, event_id, seq, detail) = match &result {
            Ok(accepted) => (
                "accepted".to_owned(),
                None,
                Some(accepted.event.id.clone()),
                Some(accepted.event.seq.clone()),
                "{}".to_owned(),
            ),
            Err(refusal) => {
                let (outcome, reason, detail) = Self::refusal_receipt_fields(refusal);
                (outcome, reason, None, None, detail)
            }
        };

        Self::record_receipt(
            &mut state,
            caller,
            client_id,
            descriptor,
            &params,
            recorded_at_ms,
            outcome,
            reason,
            event_id,
            seq,
            detail,
        );

        result
    }

    /// Seeds a drive named `name` as `owner` (Owner role) and returns its
    /// root entry id.
    pub fn create_drive(&self, owner: &str, name: &str) -> String {
        let id = self.next_id();
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operations": [{
                    "op": "create",
                    "id": id,
                    "kind": "dir",
                    "parent_id": null,
                    "name": name,
                }]
            }
        });
        let caller = Caller::Person {
            actor_id: owner.to_owned(),
            role: Role::Owner,
            domain_person: false,
        };
        self.apply(&caller, "seed", "files.change", params)
            .expect("create_drive refused");
        id
    }

    /// Creates the drive `name` as the operator on the admin path (story
    /// 121.2's `hq-admin files create-drive`), the reserved logs drive
    /// included, and returns its root entry id.
    pub fn admin_create_drive(&self, name: &str) -> String {
        let id = self.next_id();
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operations": [{
                    "op": "create",
                    "id": id,
                    "kind": "dir",
                    "parent_id": null,
                    "name": name,
                }]
            }
        });
        let caller = Caller::Admin {
            actor_id: "operator".to_owned(),
        };
        self.apply(&caller, "admin", "files.change", params)
            .expect("admin create_drive refused");
        id
    }

    /// Seeds a directory named `name` under `parent_id` as `actor` (Editor
    /// role) and returns its entry id.
    pub fn mkdir(&self, actor: &str, parent_id: &str, name: &str) -> String {
        let id = self.next_id();
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operations": [{
                    "op": "create",
                    "id": id,
                    "kind": "dir",
                    "parent_id": parent_id,
                    "name": name,
                }]
            }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.apply(&caller, "seed", "files.change", params)
            .expect("mkdir refused");
        id
    }

    /// Seeds a file with `content_id` and `size` under `parent_id` as `actor`
    /// (Editor role), marking the object present first, and returns its id.
    pub fn create_file(
        &self,
        actor: &str,
        parent_id: &str,
        name: &str,
        content_id: &str,
        size: u64,
    ) -> String {
        self.add_object(content_id);
        let id = self.next_id();
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operation": {
                    "op": "create",
                    "id": id,
                    "kind": "file",
                    "parent_id": parent_id,
                    "name": name,
                    "content_id": content_id,
                    "size": size,
                }
            }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.apply(&caller, "seed", "files.put", params)
            .expect("create_file refused");
        id
    }

    /// Seeds one file per name of `names` under `parent_id` as `actor` (Editor
    /// role), each with `content_id` and `size`, marking the object present
    /// first, and returns their ids in the order of `names`.
    ///
    /// They go in changes of [`CHANGE_LIMIT`] operations, as a device sends a
    /// folder it mirrors. The rules look at every sibling's name once a
    /// command, so [`FilesServer::create_file`] for each of many files costs
    /// the square of their number.
    pub fn create_files(
        &self,
        actor: &str,
        parent_id: &str,
        names: &[String],
        content_id: &str,
        size: u64,
    ) -> Vec<String> {
        self.add_object(content_id);
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        let mut ids = Vec::with_capacity(names.len());
        for batch in names.chunks(CHANGE_LIMIT) {
            let request_id = self.next_id();
            let mut operations = Vec::with_capacity(batch.len());
            for name in batch {
                let id = self.next_id();
                operations.push(json!({
                    "op": "create",
                    "id": id,
                    "kind": "file",
                    "parent_id": parent_id,
                    "name": name,
                    "content_id": content_id,
                    "size": size,
                }));
                ids.push(id);
            }
            let params = json!({
                "version": 1,
                "request_id": request_id,
                "context_id": null,
                "payload": { "operations": operations }
            });
            self.apply(&caller, "seed", "files.change", params)
                .expect("create_files refused");
        }
        ids
    }

    /// Moves `id` to (`parent_id`, `name`) at its current revision as `actor`
    /// (Editor role).
    pub fn move_entry(&self, actor: &str, id: &str, parent_id: &str, name: &str) {
        let expected_revision = self
            .entry(id)
            .expect("move_entry: entry not found")
            .revision;
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operation": {
                    "op": "move",
                    "id": id,
                    "expected_revision": expected_revision,
                    "parent_id": parent_id,
                    "name": name,
                }
            }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.apply(&caller, "seed", "files.move", params)
            .expect("move_entry refused");
    }

    /// Deletes `id` at its current revision as `actor` (Editor role).
    pub fn delete_entry(&self, actor: &str, id: &str) {
        let expected_revision = self
            .entry(id)
            .expect("delete_entry: entry not found")
            .revision;
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operation": {
                    "op": "delete",
                    "id": id,
                    "expected_revision": expected_revision,
                }
            }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.apply(&caller, "seed", "files.delete", params)
            .expect("delete_entry refused");
    }

    /// Replaces file `id`'s bytes with `content_id` (`size` bytes) at its
    /// current revision as `actor` (Editor role), marking the object present.
    pub fn replace_file(&self, actor: &str, id: &str, content_id: &str, size: u64) {
        self.add_object(content_id);
        let expected_revision = self
            .entry(id)
            .expect("replace_file: entry not found")
            .revision;
        let request_id = self.next_id();
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "operation": {
                    "op": "replace",
                    "id": id,
                    "expected_revision": expected_revision,
                    "content_id": content_id,
                    "size": size,
                }
            }
        });
        let caller = Caller::Person {
            actor_id: actor.to_owned(),
            role: Role::Editor,
            domain_person: false,
        };
        self.apply(&caller, "seed", "files.put", params)
            .expect("replace_file refused");
    }

    /// Returns the entry with `id`, if present.
    #[must_use]
    pub fn entry(&self, id: &str) -> Option<Entry> {
        self.lock().manifest.entries.get(id).cloned()
    }

    /// Returns every entry currently in the manifest.
    #[must_use]
    pub fn entries(&self) -> Vec<Entry> {
        self.lock().manifest.entries.values().cloned().collect()
    }

    /// Returns the number of commands applied so far (seed helpers included).
    #[must_use]
    pub fn commands(&self) -> usize {
        self.lock().commands
    }

    /// Returns every proposal revision currently in the manifest, ascending by id.
    #[must_use]
    pub fn proposals(&self) -> Vec<Proposal> {
        self.lock()
            .manifest
            .proposals
            .values()
            .map(|state| state.row.clone())
            .collect()
    }

    /// Returns every proposal-reviewer inbox row currently in the manifest.
    #[must_use]
    pub fn inbox(&self) -> Vec<ProposalReviewer> {
        self.lock().manifest.inbox.values().cloned().collect()
    }

    /// Returns every review row currently in the manifest.
    #[must_use]
    pub fn reviews(&self) -> Vec<Review> {
        self.lock().manifest.reviews.values().cloned().collect()
    }

    /// Returns every accepted event with its operations, ascending by numeric sequence.
    #[must_use]
    pub fn events(&self) -> Vec<(Event, Vec<Op>)> {
        let mut out: Vec<(Event, Vec<Op>)> =
            self.lock().manifest.events.values().cloned().collect();
        out.sort_by(|(a, _), (b, _)| {
            a.seq
                .len()
                .cmp(&b.seq.len())
                .then_with(|| a.seq.cmp(&b.seq))
        });
        out
    }

    /// Returns the domain head row, if any event has been accepted.
    #[must_use]
    pub fn head(&self) -> Option<Head> {
        self.lock().manifest.head.clone()
    }

    fn snapshot(
        &self,
        drives: &BTreeSet<String>,
        domains: &BTreeSet<String>,
        clients: &BTreeSet<String>,
        proposers: &BTreeSet<String>,
        reviewers: &BTreeSet<String>,
    ) -> Snapshot {
        let state = self.lock();
        let entries = state
            .manifest
            .entries
            .values()
            .filter(|entry| drives.contains(&entry.drive_key))
            .map(|entry| {
                let (actor, client) = state
                    .manifest
                    .events
                    .get(&entry.updated_event_id)
                    .map_or_else(
                        || (String::new(), String::new()),
                        |(ev, _)| (ev.actor_id.clone(), ev.client_id.clone()),
                    );
                (entry.clone(), actor, client)
            })
            .collect();
        let head = state
            .manifest
            .head
            .as_ref()
            .filter(|head| domains.contains(&head.domain))
            .map(|head| {
                let (actor, client) = state.manifest.events.get(&head.event_id).map_or_else(
                    || (String::new(), String::new()),
                    |(ev, _)| (ev.actor_id.clone(), ev.client_id.clone()),
                );
                (head.clone(), actor, client)
            });
        let receipts = state
            .receipts
            .values()
            .filter(|receipt| clients.contains(&receipt.client_scope))
            .cloned()
            .collect();
        let proposals = state
            .manifest
            .proposals
            .values()
            .map(|p| &p.row)
            .filter(|row| proposers.contains(&row.proposer_actor))
            .cloned()
            .collect();
        let proposal_reviewers = state
            .manifest
            .inbox
            .values()
            .filter(|row| reviewers.contains(&row.reviewer_actor))
            .map(|row| {
                let key = format!("{}/{}", row.proposal_id, row.revision);
                let client = state
                    .manifest
                    .proposals
                    .get(&key)
                    .map(|p| p.row.proposer_client.clone())
                    .unwrap_or_default();
                (row.clone(), client)
            })
            .collect();
        Snapshot {
            entries,
            head,
            receipts,
            proposals,
            proposal_reviewers,
        }
    }
}

/// Replace the replica's `files_facts` rows with the server's rows whose
/// `facts_key` a held `files_facts` unit names (122.6).
fn replicate_facts(db: &rusqlite::Connection, keys: &BTreeSet<String>, rows: &[FactsRow]) {
    db.execute_batch("DELETE FROM files_facts;")
        .expect("clear files_facts");
    for row in rows.iter().filter(|row| keys.contains(&row.facts_key)) {
        db.execute(
            "INSERT INTO files_facts (id, domain, facts_key, content_id, extractor, \
             extractor_version, media_type, status, reason, facts, bytes_read, extracted_at_ms, \
             job_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            rusqlite::params![
                row.id,
                row.domain,
                row.facts_key,
                row.content_id,
                row.extractor,
                row.extractor_version,
                row.media_type,
                enum_word(row.status),
                row.reason.map(enum_word),
                row.facts.as_ref().map(Value::to_string),
                i64::try_from(row.bytes_read).expect("bytes_read fits i64"),
                row.extracted_at_ms,
                row.job_id,
            ],
        )
        .expect("insert files_facts");
    }
}

/// Replace the replica's graph rows with the server's when a unit of the
/// server's `kg_graph` scope is held, else leave none (a profile with no
/// graph unit holds no graph rows).
fn replicate_graph(
    db: &rusqlite::Connection,
    domain: &str,
    graphs: &BTreeSet<String>,
    rows: &GraphRows,
) {
    db.execute_batch(
        "DELETE FROM kg_nodes; DELETE FROM kg_tags; DELETE FROM kg_node_tags; DELETE FROM kg_file_refs;",
    )
    .expect("clear graph tables");
    if !graphs.contains(domain) {
        return;
    }
    for (id, (kind, title, lifecycle)) in &rows.nodes {
        db.execute(
            "INSERT INTO kg_nodes (id, graph, kind, title, lifecycle, properties) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                id,
                domain,
                kind,
                title,
                lifecycle,
                rows.properties.get(id).map(Value::to_string)
            ],
        )
        .expect("insert kg_nodes");
    }
    for (text, id) in &rows.tags {
        db.execute(
            "INSERT INTO kg_tags (id, graph, text) VALUES (?1, ?2, ?3)",
            rusqlite::params![id, domain, text],
        )
        .expect("insert kg_tags");
    }
    for (node_id, tag_id) in &rows.node_tags {
        db.execute(
            "INSERT INTO kg_node_tags (id, graph, node_id, tag_id) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![format!("{node_id}/{tag_id}"), domain, node_id, tag_id],
        )
        .expect("insert kg_node_tags");
    }
    for (entry_id, node_id) in &rows.file_refs {
        let kind = rows.nodes.get(node_id).map(|node| node.0.clone());
        db.execute(
            "INSERT INTO kg_file_refs (entry_id, graph, node_id, node_kind) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![entry_id, domain, node_id, kind],
        )
        .expect("insert kg_file_refs");
    }
}

/// What hears each query before it is answered, and may fail it.
type Listener = Box<dyn Fn(&str, &[Value]) -> Result<(), ReplicaError> + Send + Sync>;

/// What answers a command in the server's stead, before it gets there.
type Doorkeeper = Box<dyn Fn(&str, &Value) -> Option<ReplicaError> + Send + Sync>;

/// A device's local replica of a [`FilesServer`]'s files tables.
pub struct FilesReplica {
    listener: Mutex<Option<Listener>>,
    door: Mutex<Option<Doorkeeper>>,
    /// The entries' rows stay as they are while everything else is pulled.
    entries_late: AtomicBool,
    server: Arc<FilesServer>,
    caller: Caller,
    client: String,
    online: AtomicBool,
    behind: AtomicBool,
    requests: AtomicUsize,
    /// How long the server works on the next command ([`FilesReplica::slow_next`]).
    slow: Mutex<Option<Duration>>,
    /// The requests the server is at work on, and has not answered.
    at_work: Arc<Mutex<BTreeSet<String>>>,
    units: Mutex<Vec<Unit>>,
    windows: Mutex<Vec<(WindowBase, Vec<String>)>>,
    /// `Some` once [`FilesReplica::step_rounds`] is called: the rounds
    /// asked for and not run yet, each over the units held when it was asked.
    rounds: Mutex<Option<VecDeque<Vec<Unit>>>>,
    /// The scopes of the units the last round pulled.
    pulled: Mutex<BTreeSet<BTreeMap<String, String>>>,
    /// The scopes of the units the server refuses ([`FilesReplica::revoke`]).
    revoked: Mutex<BTreeSet<BTreeMap<String, String>>>,
    /// Units whose rows are on their way and come in parts ([`FilesReplica::come_in_parts`]).
    in_parts: Mutex<BTreeSet<BTreeMap<String, String>>>,
    db: Mutex<rusqlite::Connection>,
    state: watch::Sender<ReplicaState>,
}

impl FilesReplica {
    /// Opens a new connected replica for (`actor`, `client`, `role`) backed
    /// by an in-memory SQLite database holding the files tables.
    #[must_use]
    pub fn new(
        server: Arc<FilesServer>,
        actor: &str,
        client: &str,
        role: Role,
    ) -> Arc<FilesReplica> {
        Self::with_caller(
            server,
            Caller::Person {
                actor_id: actor.to_owned(),
                role,
                domain_person: false,
            },
            client,
        )
    }

    /// Opens a new connected replica for `caller` and device `client` backed
    /// by an in-memory SQLite database holding the files tables.
    #[must_use]
    pub fn with_caller(server: Arc<FilesServer>, caller: Caller, client: &str) -> Arc<Self> {
        let conn = rusqlite::Connection::open_in_memory().expect("open in-memory sqlite");
        conn.execute_batch(&format!(
            "{CREATE_FILES_ENTRIES};{CREATE_FILES_HEAD};{CREATE_FILES_RECEIPTS};{CREATE_FILES_PROPOSALS};{CREATE_FILES_PROPOSAL_REVIEWERS};{CREATE_GRAPH_TABLES};{CREATE_FILES_FACTS};"
        ))
        .expect("create files tables");
        let (state, _) = watch::channel(ReplicaState {
            link: LinkState::Connected,
            outbox: 0,
            directory: 0,
            rows: 0,
            claims: 0,
            presence: 0,
            presence_known: false,
        });
        Arc::new(Self {
            listener: Mutex::new(None),
            door: Mutex::new(None),
            entries_late: AtomicBool::new(false),
            server,
            caller,
            client: client.to_owned(),
            online: AtomicBool::new(true),
            behind: AtomicBool::new(false),
            requests: AtomicUsize::new(0),
            slow: Mutex::new(None),
            at_work: Arc::default(),
            units: Mutex::new(Vec::new()),
            windows: Mutex::new(Vec::new()),
            rounds: Mutex::new(None),
            pulled: Mutex::new(BTreeSet::new()),
            revoked: Mutex::new(BTreeSet::new()),
            in_parts: Mutex::new(BTreeSet::new()),
            db: Mutex::new(conn),
            state,
        })
    }

    /// Sets whether this replica can reach the server and publishes
    /// [`LinkState::Connected`] or [`LinkState::Offline`].
    pub fn set_online(&self, online: bool) {
        self.online.store(online, Ordering::SeqCst);
        let link = if online {
            LinkState::Connected
        } else {
            LinkState::Offline
        };
        self.state.send_modify(|state| state.link = link);
    }

    /// Sets whether this replica knows that it lacks something the next round brings
    /// ([`Replica::is_behind`]), while the server is there.
    pub fn set_behind(&self, behind: bool) {
        self.behind.store(behind, Ordering::SeqCst);
    }

    /// The server takes `work` for the next command, longer than its sender
    /// listens: it is not heard, is done all the same, and asked about
    /// meanwhile the server answers that its outcome is not resolved.
    pub fn slow_next(&self, work: Duration) {
        *self.slow.lock().unwrap_or_else(PoisonError::into_inner) = Some(work);
    }

    /// Whether the server is still at work on a request it has not answered
    /// ([`FilesReplica::slow_next`]).
    #[must_use]
    pub fn is_at_work(&self) -> bool {
        let at_work = self.at_work.lock().unwrap_or_else(PoisonError::into_inner);
        !at_work.is_empty()
    }

    /// While `late`, a round brings everything but the drives' entries, as
    /// one does whose drive follows in the next: a receipt may be here before
    /// the row it speaks of.
    pub fn entries_come_late(&self, late: bool) {
        self.entries_late.store(late, Ordering::SeqCst);
    }

    /// From now on `door` hears each command with its parameters before the
    /// server does; an answer of its is the command's, and the server never
    /// hears of it.
    pub fn at_the_door(
        &self,
        door: impl Fn(&str, &Value) -> Option<ReplicaError> + Send + Sync + 'static,
    ) {
        *self.door.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(door));
    }

    /// From now on `listener` hears each query with its parameters before it
    /// is answered; an error of its is the query's answer. It must not query
    /// this replica itself.
    pub fn listen(
        &self,
        listener: impl Fn(&str, &[Value]) -> Result<(), ReplicaError> + Send + Sync + 'static,
    ) {
        let mut heard = self.listener.lock().unwrap_or_else(PoisonError::into_inner);
        *heard = Some(Box::new(listener));
    }

    /// Hold entry `entry_id` of `domain` as labelled with `sources` in this
    /// replica's `files_entry_sources` (made on first use), as a replica
    /// holding the labelled-entry rows receives them (ruling 56).
    pub fn hold_sources(&self, domain: &str, entry_id: &str, sources: &[&str]) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS files_entry_sources \
             (id TEXT PRIMARY KEY, domain TEXT, sources TEXT)",
        )
        .expect("create files_entry_sources");
        db.execute(
            "INSERT OR REPLACE INTO files_entry_sources (id, domain, sources) VALUES (?1, ?2, ?3)",
            rusqlite::params![entry_id, domain, serde_json::json!(sources).to_string()],
        )
        .expect("insert files_entry_sources");
    }

    /// Hold the rows by which a device knows a text from outside (D-95): the
    /// `document` of a connection of `domain`, and `people`, the persons and
    /// agents its directory names. A tool stands in no directory.
    pub fn hold_connection(&self, domain: &str, document: &str, people: &[&str]) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS config_values \
             (key TEXT PRIMARY KEY, dir TEXT, value TEXT, value_blob TEXT); \
             CREATE TABLE IF NOT EXISTS actors (id TEXT PRIMARY KEY, dir TEXT, kind TEXT)",
        )
        .expect("create the directory's tables");
        let key = "connections/papers.toml";
        db.execute(
            "INSERT OR REPLACE INTO config_values (key, dir, value) VALUES (?1, ?2, ?3)",
            [key, domain, &serde_json::json!(document).to_string()],
        )
        .expect("insert a connection");
        for id in people {
            db.execute(
                "INSERT OR REPLACE INTO actors (id, dir, kind) VALUES (?1, ?2, 'person')",
                [*id, domain],
            )
            .expect("insert an actor");
        }
    }

    /// Say of the file reference of `entry_id` here that it is of `graph`, as a
    /// row of another domain's graph would be; until the next pull.
    pub fn set_graph(&self, entry_id: &str, graph: &str) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute(
            "UPDATE kg_file_refs SET graph = ?2 WHERE entry_id = ?1",
            rusqlite::params![entry_id, graph],
        )
        .expect("update kg_file_refs");
    }

    /// Hold `domain`'s definition of `name`, as a domain of a profile that has
    /// it does.
    pub fn hold_name(&self, domain: &str, name: &str) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let properties = serde_json::json!({"$definition": {"defines": name, "status": "active"}});
        db.execute(
            "INSERT OR REPLACE INTO kg_nodes (id, graph, kind, title, lifecycle, properties) \
             VALUES (?1, ?2, 'Vocabulary', ?1, 'active', ?3)",
            rusqlite::params![name, domain, properties.to_string()],
        )
        .expect("insert a definition");
    }

    /// Hold node `id` of `domain`, which stands for the file `entry_id`, with the
    /// names of versions `names` (`keeper:versions`) in lifecycle `lifecycle`.
    pub fn hold_names(
        &self,
        domain: &str,
        (id, lifecycle): (&str, &str),
        entry_id: &str,
        names: &serde_json::Value,
    ) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let properties = serde_json::json!({
            "$locator": {"kind": "internal", "locator": format!("files:{domain}/{entry_id}")},
            "keeper:versions": names,
        });
        db.execute(
            "INSERT OR REPLACE INTO kg_nodes (id, graph, kind, title, lifecycle, properties) \
             VALUES (?1, ?2, 'Resource', 'A file', ?3, ?4)",
            rusqlite::params![id, domain, lifecycle, properties.to_string()],
        )
        .expect("insert a node with names");
    }

    /// Hold a node of `domain` that calls the text of entry `entry_id` its
    /// person's own writing (`keeper:written`, D-59), as its pull brings one.
    pub fn hold_mark(&self, domain: &str, entry_id: &str) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let properties = serde_json::json!({
            "$locator": {"kind": "internal", "locator": format!("files:{domain}/{entry_id}")},
            "keeper:written": true,
        });
        db.execute(
            "INSERT OR REPLACE INTO kg_nodes (id, graph, kind, title, lifecycle, properties) \
             VALUES (?1, ?2, 'Resource', 'A note', 'active', ?3)",
            rusqlite::params![format!("node-{entry_id}"), domain, properties.to_string()],
        )
        .expect("insert a marked node");
    }

    /// Returns the total number of `remote_command` and `remote_query` calls
    /// attempted, whether or not they reached the server.
    #[must_use]
    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    /// Builds a [`Source`] for `database` over this replica.
    #[must_use]
    pub fn source(self: &Arc<Self>, database: &str) -> Source {
        Source {
            database: database.to_owned(),
            replica: Arc::clone(self) as Arc<dyn Replica>,
            actor: self.caller.actor_id().to_owned(),
            client: self.client.clone(),
        }
    }

    /// From now on, rounds run as Syncular's owner thread runs them, not
    /// when asked: each `subscribe`, `set_window` and `sync_now` asks for a
    /// round over the units held at that moment, and each look at
    /// [`Replica::state`] runs the oldest round asked for, if any, before
    /// answering. A caller that looks at the state between two of its own
    /// subscriptions thus sees the first round land while the second waits,
    /// as it does against the owner thread.
    pub fn step_rounds(&self) {
        *self.rounds.lock().unwrap_or_else(PoisonError::into_inner) = Some(VecDeque::new());
    }

    /// The server refuses `unit` from now on: no round pulls it, and a window
    /// holding its value names it revoked ([`Replica::revoked_units`]).
    pub fn revoke(&self, unit: Unit) {
        self.pulled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&unit.scopes);
        self.in_parts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&unit.scopes);
        self.revoked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(unit.scopes);
    }

    /// The server serves `unit` again after [`FilesReplica::revoke`], and its rows are on their way
    /// until `here`: no round brings them, a window names them pending, and a test puts in what has
    /// come so far ([`FilesReplica::alter`]). With `here` the next round brings all.
    pub fn come_in_parts(&self, unit: &Unit, here: bool) {
        self.revoked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&unit.scopes);
        if here {
            self.in_parts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&unit.scopes);
        } else {
            self.pulled
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&unit.scopes);
            self.in_parts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(unit.scopes.clone());
        }
    }

    /// Runs `sql` in the replica's own file: what the server's word did to its rows.
    pub fn alter(&self, sql: &str) {
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute_batch(sql).expect("alters the replica");
    }

    /// The units held: those subscribed, then each window's not among them.
    fn held(&self) -> Vec<Unit> {
        let mut held = self
            .units
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
        for (base, values) in windows.iter() {
            for value in values {
                let unit = base.unit(value);
                if !held.contains(&unit) {
                    held.push(unit);
                }
            }
        }
        held
    }

    /// Asks for a round when rounds are stepped; whether they are.
    fn ask_round(&self) -> bool {
        let mut rounds = self.rounds.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(rounds) = rounds.as_mut() else {
            return false;
        };
        rounds.push_back(self.held());
        true
    }

    /// The values `base`'s window holds, sorted.
    fn window_values(&self, base: &WindowBase) -> Vec<String> {
        self.windows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(held, _)| held == base)
            .map(|(_, values)| values.clone())
            .unwrap_or_default()
    }

    /// Pulls subscribed rows from the server now if online.
    pub fn pull(&self) {
        self.pull_units(&self.held());
    }

    /// One round over `units`, the revoked left out: every replicated table
    /// is rebuilt from what they cover.
    fn pull_units(&self, units: &[Unit]) {
        if !self.online.load(Ordering::SeqCst) {
            return;
        }
        let units: Vec<&Unit> = {
            let revoked = self.revoked.lock().unwrap_or_else(PoisonError::into_inner);
            let parts = self.in_parts.lock().unwrap_or_else(PoisonError::into_inner);
            let is_served =
                |unit: &&Unit| !revoked.contains(&unit.scopes) && !parts.contains(&unit.scopes);
            units.iter().filter(is_served).collect()
        };

        let mut drives = BTreeSet::new();
        let mut domains = BTreeSet::new();
        let mut clients = BTreeSet::new();
        let mut proposers = BTreeSet::new();
        let mut reviewers = BTreeSet::new();
        let mut graphs = BTreeSet::new();
        let mut facts_keys = BTreeSet::new();
        for unit in &units {
            if let Some(drive) = unit.scopes.get("files_drive") {
                drives.insert(drive.clone());
            }
            if let Some(domain) = unit.scopes.get("files_domain") {
                domains.insert(domain.clone());
            }
            if let Some(client) = unit.scopes.get("files_client") {
                clients.insert(client.clone());
            }
            if let Some(proposer) = unit.scopes.get("files_proposal") {
                proposers.insert(proposer.clone());
            }
            if let Some(reviewer) = unit.scopes.get("files_reviewer") {
                reviewers.insert(reviewer.clone());
            }
            if let Some(graph) = unit.scopes.get("kg_graph") {
                graphs.insert(graph.clone());
            }
            if let Some(key) = unit.scopes.get(facts::VARIABLE) {
                facts_keys.insert(key.clone());
            }
        }

        let snapshot = self
            .server
            .snapshot(&drives, &domains, &clients, &proposers, &reviewers);
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.execute_batch(
            "DELETE FROM files_head; DELETE FROM files_receipts; DELETE FROM files_proposals; DELETE FROM files_proposal_reviewers;",
        )
        .expect("clear files tables");
        let entries_late = self.entries_late.load(Ordering::SeqCst);
        if !entries_late {
            db.execute_batch("DELETE FROM files_entries;")
                .expect("clear files_entries");
        }
        replicate_graph(
            &db,
            &self.server.lock().manifest.domain,
            &graphs,
            &self.server.graph_rows(),
        );
        let facts_rows: Vec<FactsRow> = self.server.facts_rows().into_values().collect();
        replicate_facts(&db, &facts_keys, &facts_rows);

        {
            let mut stmt = db
                .prepare(
                    "INSERT INTO files_entries (
                        id, domain, drive_key, parent_id, name, name_fold, kind,
                        content_id, size, media_type, mtime_ms, mode, revision,
                        lifecycle, created_event_id, updated_event_id, updated_seq,
                        author_actor, author_client
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                )
                .expect("prepare insert files_entries");
            let entries = if entries_late {
                &[][..]
            } else {
                &snapshot.entries[..]
            };
            for (entry, author_actor, author_client) in entries {
                let kind =
                    value_to_text(serde_json::to_value(entry.kind).expect("serialize entry kind"));
                let mode =
                    value_to_text(serde_json::to_value(entry.mode).expect("serialize entry mode"));
                let lifecycle = value_to_text(
                    serde_json::to_value(entry.lifecycle).expect("serialize entry lifecycle"),
                );
                let size = entry
                    .size
                    .map(|s| i64::try_from(s).expect("entry size fits i64"));
                stmt.execute(rusqlite::params![
                    entry.id,
                    entry.domain,
                    entry.drive_key,
                    entry.parent_id,
                    entry.name,
                    entry.name_fold,
                    kind,
                    entry.content_id,
                    size,
                    entry.media_type,
                    entry.mtime_ms,
                    mode,
                    entry.revision,
                    lifecycle,
                    entry.created_event_id,
                    entry.updated_event_id,
                    entry.updated_seq,
                    author_actor,
                    author_client,
                ])
                .expect("insert files_entries row");
            }
        }

        if let Some((head, author_actor, author_client)) = &snapshot.head {
            let drives_json = serde_json::to_string(&head.drives).expect("serialize head drives");
            db.execute(
                "INSERT INTO files_head (
                    id, domain, seq, event_id, digest, drives, author_actor, author_client
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    head.id,
                    head.domain,
                    head.seq,
                    head.event_id,
                    head.digest,
                    drives_json,
                    author_actor,
                    author_client,
                ],
            )
            .expect("insert files_head row");
        }

        {
            let mut stmt = db
                .prepare(
                    "INSERT INTO files_receipts (
                        id, client_scope, descriptor, request_id, request_digest,
                        outcome, reason, event_id, seq, detail, recorded_at_ms,
                        author_actor, author_client
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                )
                .expect("prepare insert files_receipts");
            for receipt in &snapshot.receipts {
                stmt.execute(rusqlite::params![
                    receipt.id,
                    receipt.client_scope,
                    receipt.descriptor,
                    receipt.request_id,
                    receipt.request_digest,
                    receipt.outcome,
                    receipt.reason,
                    receipt.event_id,
                    receipt.seq,
                    receipt.detail,
                    receipt.recorded_at_ms,
                    receipt.author_actor,
                    receipt.author_client,
                ])
                .expect("insert files_receipts row");
            }
        }

        insert_proposals(&db, &snapshot.proposals);
        insert_proposal_reviewers(&db, &snapshot.proposal_reviewers);

        drop(db);
        *self.pulled.lock().unwrap_or_else(PoisonError::into_inner) =
            units.iter().map(|unit| unit.scopes.clone()).collect();
        self.state.send_modify(|state| state.rows += 1);
    }
}

fn insert_proposals(db: &rusqlite::Connection, proposals: &[Proposal]) {
    let Ok(mut stmt) = db.prepare(
        "INSERT INTO files_proposals (
            id, domain, proposal_id, revision, status, reason, digest,
            change, reviewers, expires_at_ms, proposer_actor, proposer_client,
            proposer_context, origin_actor, origin_chain, source_labels,
            created_at_ms, decided_at_ms, decided_by, decided_event_id,
            change_set_id, job_id, job_ordinal, job_attempt_id,
            author_actor, author_client
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26
        )",
    ) else {
        return;
    };
    for proposal in proposals {
        let status = enum_word(proposal.status);
        let change = serde_json::to_string(&proposal.change).unwrap_or_else(|_| "{}".to_owned());
        let reviewers =
            serde_json::to_string(&proposal.reviewers).unwrap_or_else(|_| "[]".to_owned());
        let origin_chain = proposal
            .origin_chain
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let source_labels =
            serde_json::to_string(&proposal.source_labels).unwrap_or_else(|_| "[]".to_owned());
        let _ = stmt.execute(rusqlite::params![
            proposal.id,
            proposal.domain,
            proposal.proposal_id,
            proposal.revision,
            status,
            proposal.reason,
            proposal.digest,
            change,
            reviewers,
            proposal.expires_at_ms,
            proposal.proposer_actor,
            proposal.proposer_client,
            proposal.proposer_context,
            proposal.origin_actor,
            origin_chain,
            source_labels,
            proposal.created_at_ms,
            proposal.decided_at_ms,
            proposal.decided_by,
            proposal.decided_event_id,
            proposal.change_set_id,
            proposal.job_id,
            proposal.job_ordinal,
            proposal.job_attempt_id,
            proposal.proposer_actor,
            proposal.proposer_client,
        ]);
    }
}

fn insert_proposal_reviewers(
    db: &rusqlite::Connection,
    proposal_reviewers: &[(ProposalReviewer, String)],
) {
    let Ok(mut stmt) = db.prepare(
        "INSERT INTO files_proposal_reviewers (
            id, domain, reviewer_actor, proposal_id, revision, status,
            proposer_actor, change_set_id, expires_at_ms, op_count,
            author_actor, author_client
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    ) else {
        return;
    };
    for (row, author_client) in proposal_reviewers {
        let status = enum_word(row.status);
        let op_count = i64::from(row.op_count);
        let _ = stmt.execute(rusqlite::params![
            row.id,
            row.domain,
            row.reviewer_actor,
            row.proposal_id,
            row.revision,
            status,
            row.proposer_actor,
            row.change_set_id,
            row.expires_at_ms,
            op_count,
            row.proposer_actor,
            author_client,
        ]);
    }
}

fn json_to_sql(value: &Value) -> Result<rusqlite::types::Value, ReplicaError> {
    match value {
        Value::Null => Ok(rusqlite::types::Value::Null),
        Value::Bool(b) => Ok(rusqlite::types::Value::Integer(i64::from(*b))),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(rusqlite::types::Value::Integer(i))
            } else if let Some(u) = n.as_u64() {
                let i = i64::try_from(u)
                    .map_err(|_| ReplicaError::Client(format!("integer out of range: {u}")))?;
                Ok(rusqlite::types::Value::Integer(i))
            } else if let Some(f) = n.as_f64() {
                Ok(rusqlite::types::Value::Real(f))
            } else {
                Ok(rusqlite::types::Value::Null)
            }
        }
        Value::String(s) => Ok(rusqlite::types::Value::Text(s.clone())),
        Value::Array(_) | Value::Object(_) => Ok(rusqlite::types::Value::Text(value.to_string())),
    }
}

fn sql_to_json(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => Value::String(hex::encode(bytes)),
    }
}

fn offline_error() -> ReplicaError {
    ReplicaError::Unheard {
        code: "transport.failed".to_owned(),
        message: "offline".to_owned(),
        retryable: true,
    }
}

impl Replica for FilesReplica {
    fn is_behind(&self) -> bool {
        self.behind.load(Ordering::SeqCst)
    }

    fn mutate(&self, _: Vec<RowOp>) -> Result<String, ReplicaError> {
        Err(ReplicaError::Client(
            "files rows are written by commands".to_owned(),
        ))
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let listener = self.listener.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(listener) = listener.as_ref() {
            listener(sql, params)?;
        }
        drop(listener);
        let sql_params: Vec<rusqlite::types::Value> =
            params.iter().map(json_to_sql).collect::<Result<_, _>>()?;
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stmt = db
            .prepare(sql)
            .map_err(|err| ReplicaError::Client(err.to_string()))?;
        let cols: Vec<String> = stmt.column_names().map(str::to_owned).collect();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(sql_params), |row| {
                let mut map = Map::with_capacity(cols.len());
                for (idx, col) in cols.iter().enumerate() {
                    let val = sql_to_json(row.get_ref(idx)?);
                    map.insert(col.clone(), val);
                }
                Ok(map)
            })
            .map_err(|err| ReplicaError::Client(err.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| ReplicaError::Client(err.to_string()))?;
        Ok(rows)
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        _: &WindowBase,
        _: &[String],
    ) -> Result<Covered, ReplicaError> {
        Ok((self.query(sql, params)?, Vec::new()))
    }

    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        let already_held = self.held().contains(&unit);
        {
            let mut units = self.units.lock().unwrap_or_else(PoisonError::into_inner);
            if !units.contains(&unit) {
                units.push(unit.clone());
            }
        }
        // Re-subscribing an already-held unit re-arms a transient revocation,
        // matching `SyncularReplica::subscribe`. A unit revoked before its
        // initial subscription models a server policy refusal (e.g. a member
        // without access to the reserved logs drive) and stays revoked.
        if already_held {
            self.revoked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&unit.scopes);
        }
        self.ask_round();
        Ok(())
    }

    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        let mut values = units.to_vec();
        values.sort();
        values.dedup();
        {
            let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
            match windows.iter_mut().find(|(held, _)| held == base) {
                Some((_, held)) => *held = values,
                None => windows.push((base.clone(), values)),
            }
        }
        self.ask_round();
        Ok(())
    }

    /// A value is pending until a round pulled its unit, as Syncular's
    /// window oracle answers: a revoked unit is never pulled, so it stays.
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        let units = self.window_values(base);
        let pulled = self
            .pulled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let revoked = self
            .revoked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let parts = self
            .in_parts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let is_whole = |value: &str| {
            let scopes = base.unit(value).scopes;
            pulled.contains(&scopes) && !revoked.contains(&scopes) && !parts.contains(&scopes)
        };
        let pending = units
            .iter()
            .filter(|value| !is_whole(value))
            .cloned()
            .collect();
        Ok(WindowState { units, pending })
    }

    fn set_presence(&self, _: &str, _: Option<Value>) -> Result<(), ReplicaError> {
        Ok(())
    }

    fn presence(&self, _: &str) -> Result<Vec<Peer>, ReplicaError> {
        Ok(Vec::new())
    }

    fn commit_with_blobs(&self, _: Vec<BlobBody>, _: Vec<RowOp>) -> Result<String, ReplicaError> {
        Err(ReplicaError::Client(
            "files rows are written by commands".to_owned(),
        ))
    }

    fn fetch_blob(&self, _: &str) -> Result<Vec<u8>, ReplicaError> {
        Err(ReplicaError::Client(
            "files replica does not serve syncular blobs".to_owned(),
        ))
    }

    fn cached_blob(&self, _: &str) -> Result<Vec<u8>, ReplicaError> {
        Err(ReplicaError::Client(
            "files replica does not serve syncular blobs".to_owned(),
        ))
    }

    fn delivery(&self, _: &str) -> Result<Delivery, ReplicaError> {
        Ok(Delivery::Unknown)
    }

    fn row_writes(&self, _: &str, _: &str, _: Option<&str>) -> Result<RowWrites, ReplicaError> {
        Ok(RowWrites::default())
    }

    fn refused_commits(&self, _: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        Ok(Vec::new())
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        // The tables a reader of files asks this of.
        if !["files_head", "files_entries", "kg_nodes"].contains(&table) {
            return Ok(Vec::new());
        }
        let pulled = self
            .pulled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let revoked = self
            .revoked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let parts = self
            .in_parts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Ok(pulled
            .iter()
            .filter(|scopes| !revoked.contains(*scopes) && !parts.contains(*scopes))
            .filter_map(|scopes| scopes.get(variable).cloned())
            .collect())
    }

    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        if !self.held().contains(unit) {
            return Ok(false);
        }
        let revoked = self
            .revoked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if revoked.contains(&unit.scopes) {
            return Ok(false);
        }
        let pulled = self
            .pulled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let parts = self
            .in_parts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Ok(!pulled.contains(&unit.scopes) || parts.contains(&unit.scopes))
    }

    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        let revoked = self.revoked.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(self
            .window_values(base)
            .into_iter()
            .filter(|value| revoked.contains(&base.unit(value).scopes))
            .collect())
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        Ok(0)
    }

    fn mutate_superseding(&self, _: Vec<RowOp>, _: Vec<String>) -> Result<String, ReplicaError> {
        Err(ReplicaError::Client(
            "files rows are written by commands".to_owned(),
        ))
    }

    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        if !self.online.load(Ordering::SeqCst) {
            return Err(offline_error());
        }
        // A server that is older than the query says so of any it does not know.
        if operation_id == retention::OLD_VERSIONS && self.server.old_versions().is_none() {
            return Err(ReplicaError::Remote {
                code: "operation.unknown".to_owned(),
                message: "unknown operation".to_owned(),
                retryable: false,
            });
        }
        match self.server.query(&self.caller, operation_id, &params) {
            Ok(Value::Object(map)) => Ok(vec![map]),
            Ok(_) => Ok(Vec::new()),
            Err(refusal) => Err(ReplicaError::Remote {
                code: enum_word(refusal.code),
                message: String::new(),
                retryable: false,
            }),
        }
    }

    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        if !self.online.load(Ordering::SeqCst) {
            return Err(offline_error());
        }
        let door = self.door.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = door.as_ref().and_then(|door| door(operation_id, &params)) {
            return Err(answer);
        }
        drop(door);
        let mut at_work = self.at_work.lock().unwrap_or_else(PoisonError::into_inner);
        if at_work.contains(request_id) {
            return Err(ReplicaError::Remote {
                code: "operation.forbidden".to_owned(),
                message: "outcome_unresolved".to_owned(),
                retryable: false,
            });
        }
        let slow = self
            .slow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(work) = slow {
            at_work.insert(request_id.to_owned());
            let (server, ended) = (Arc::clone(&self.server), Arc::clone(&self.at_work));
            let (caller, client) = (self.caller.clone(), self.client.clone());
            let (operation, request) = (operation_id.to_owned(), request_id.to_owned());
            std::thread::spawn(move || {
                std::thread::sleep(work);
                if server.undecided(&client, &request, &params).is_none() {
                    let _ = server.command(&caller, &client, &operation, params);
                }
                let mut at_work = ended.lock().unwrap_or_else(PoisonError::into_inner);
                at_work.remove(&request);
            });
            return Err(offline_error());
        }
        drop(at_work);
        if let Some(answer) = self.server.undecided(&self.client, request_id, &params) {
            return Err(answer);
        }
        match self
            .server
            .command(&self.caller, &self.client, operation_id, params)
        {
            Ok(seq) => Ok(CommandResult {
                request_id: request_id.to_owned(),
                commit_seq: seq.and_then(|s| s.parse().ok()),
                cached: false,
            }),
            Err(_) => Ok(CommandResult {
                request_id: request_id.to_owned(),
                commit_seq: None,
                cached: false,
            }),
        }
    }

    /// One round, where the server can be reached.
    fn caught_up(&self, _gives_up: &dyn Fn() -> bool) -> Result<bool, ReplicaError> {
        let is_online = self.online.load(Ordering::SeqCst);
        if is_online {
            self.pull();
        }
        Ok(is_online)
    }
    fn sync_now(&self) {
        if !self.ask_round() {
            self.pull();
        }
    }

    fn state(&self) -> ReplicaState {
        let next = self
            .rounds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            .and_then(VecDeque::pop_front);
        if let Some(units) = next {
            self.pull_units(&units);
        }
        *self.state.borrow()
    }

    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.state.subscribe()
    }

    fn close(&self) {
        self.set_online(false);
    }

    fn join(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_replicates_entries_and_offline_command_is_unheard() {
        let server = FilesServer::new("alpha");
        let root = server.create_drive("owner-1", "notes");
        let content_id = crate::blob_id(b"hello");
        server.add_object(&content_id);
        let _file = server.create_file("editor-1", &root, "readme.md", &content_id, 5);

        let replica = FilesReplica::new(Arc::clone(&server), "editor-1", "dev-1", Role::Editor);
        replica
            .subscribe(Unit::of("files_drive", "alpha/notes"))
            .expect("subscribe drive");
        replica
            .subscribe(Unit::of("files_domain", "alpha"))
            .expect("subscribe domain");
        replica.pull();

        let rows = replica
            .query(
                "SELECT name FROM files_entries WHERE parent_id = ? AND id <> parent_id",
                &[Value::String(root)],
            )
            .expect("query entries");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].get("name").and_then(Value::as_str),
            Some("readme.md")
        );

        replica.set_online(false);
        let err = replica
            .remote_command("files.put", "01J00000000000000000000099", json!({}))
            .expect_err("offline command must fail");
        assert!(matches!(
            err,
            ReplicaError::Unheard {
                retryable: true,
                ..
            }
        ));
        assert_eq!(replica.requests(), 1);
    }

    /// What a seeded file is, whichever command brought it: its row without
    /// its id and what its event wrote.
    fn seeded(server: &FilesServer, id: &str) -> Entry {
        let mut entry = server.entry(id).expect("seeded entry");
        for own in [
            &mut entry.id,
            &mut entry.parent_id,
            &mut entry.created_event_id,
            &mut entry.updated_event_id,
            &mut entry.updated_seq,
        ] {
            own.clear();
        }
        entry
    }

    #[test]
    fn create_files_seeds_the_files_create_file_seeds_in_fewer_commands() {
        let content_id = crate::blob_id(b"abc");
        let names: Vec<String> = (0..=CHANGE_LIMIT).map(|i| format!("f{i:05}.txt")).collect();

        let one_by_one = FilesServer::new("alpha");
        let root = one_by_one.create_drive("owner-1", "notes");
        let singles: Vec<String> = names
            .iter()
            .map(|name| one_by_one.create_file("editor-1", &root, name, &content_id, 3))
            .collect();

        let at_once = FilesServer::new("alpha");
        let root = at_once.create_drive("owner-1", "notes");
        let before = at_once.commands();
        let batched = at_once.create_files("editor-1", &root, &names, &content_id, 3);

        assert_eq!(at_once.commands() - before, 2);
        assert_eq!(at_once.entries().len(), one_by_one.entries().len());
        assert_eq!(batched.len(), names.len());
        for ((single, batched), name) in singles.iter().zip(&batched).zip(&names) {
            let entry = seeded(&at_once, batched);
            assert_eq!(entry, seeded(&one_by_one, single));
            assert_eq!(entry.name, *name);
        }
    }

    #[test]
    #[should_panic(expected = "create_files refused")]
    fn create_files_is_refused_a_name_an_earlier_change_took() {
        let server = FilesServer::new("alpha");
        let root = server.create_drive("owner-1", "notes");
        let mut names: Vec<String> = (0..CHANGE_LIMIT).map(|i| format!("f{i:05}.txt")).collect();
        names.push("F00000.TXT".to_owned());
        server.create_files("editor-1", &root, &names, &crate::blob_id(b"abc"), 3);
    }

    #[test]
    fn propose_replicates_to_proposer_and_reviewer_and_lists_via_query() {
        let server = FilesServer::new("alpha");
        let root = server.create_drive("owner-1", "notes");
        server.set_role("r", Role::Reviewer);
        let content_id = crate::blob_id(b"draft");
        server.add_object(&content_id);

        let proposer = FilesReplica::new(Arc::clone(&server), "editor-1", "dev-1", Role::Editor);
        proposer
            .subscribe(Unit::of("files_proposal", "editor-1"))
            .expect("subscribe proposer");

        let reviewer = FilesReplica::new(Arc::clone(&server), "r", "dev-2", Role::Reviewer);
        reviewer
            .subscribe(Unit::of("files_reviewer", "r"))
            .expect("subscribe reviewer");

        let request_id = "01J00000000000000000000100";
        let proposal_id = "01J00000000000000000000101";
        let entry_id = "01J00000000000000000000102";
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": {
                "proposal_id": proposal_id,
                "base_revision": null,
                "change": {
                    "operations": [
                        {
                            "op": "create",
                            "id": entry_id,
                            "kind": "file",
                            "parent_id": root,
                            "name": "draft.md",
                            "content_id": content_id,
                            "size": 5
                        }
                    ]
                },
                "reviewers": ["r"],
                "expires_at_ms": null
            }
        });

        let cmd = proposer
            .remote_command("files.propose", request_id, params)
            .expect("propose command");
        assert_eq!(cmd.commit_seq, None);
        assert_eq!(server.proposals().len(), 1);
        assert_eq!(server.inbox().len(), 1);

        proposer.pull();
        reviewer.pull();

        let proposer_rows = proposer
            .query("SELECT proposal_id, status FROM files_proposals", &[])
            .expect("query proposer files_proposals");
        assert_eq!(proposer_rows.len(), 1);
        assert_eq!(
            proposer_rows[0].get("proposal_id").and_then(Value::as_str),
            Some(proposal_id)
        );
        assert_eq!(
            proposer_rows[0].get("status").and_then(Value::as_str),
            Some("open")
        );

        let reviewer_inbox = reviewer
            .query(
                "SELECT reviewer_actor, proposal_id, status FROM files_proposal_reviewers",
                &[],
            )
            .expect("query reviewer files_proposal_reviewers");
        assert_eq!(reviewer_inbox.len(), 1);
        assert_eq!(
            reviewer_inbox[0]
                .get("reviewer_actor")
                .and_then(Value::as_str),
            Some("r")
        );
        assert_eq!(
            reviewer_inbox[0].get("proposal_id").and_then(Value::as_str),
            Some(proposal_id)
        );

        let reviewer_proposals = reviewer
            .query("SELECT id FROM files_proposals", &[])
            .expect("query reviewer files_proposals");
        assert!(reviewer_proposals.is_empty());

        let pages = reviewer
            .remote_query("files.proposals", json!({ "version": 1, "limit": 10 }))
            .expect("query files.proposals");
        assert_eq!(pages.len(), 1);
        let listed = pages[0]
            .get("proposals")
            .and_then(Value::as_array)
            .expect("proposals array");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].get("proposal_id").and_then(Value::as_str),
            Some(proposal_id)
        );
    }
}
