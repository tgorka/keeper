//! `graph.find`, `graph.watch` and `graph.edit` (journey story 1.2,
//! RJ/AD-3) over a real on-disk replica seeded as a sync leaves it, through
//! the real dispatchers: the in-process one for a person (Local) and the
//! wire's for a door (`Runtime::wire_dispatcher`). The fixture is fictional:
//! a harbour walk three documents link to, a year of 97 dated entries, and
//! a file and a folder the drive's path places.

use std::future::poll_fn;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_graph_api::{GraphEditAnswerVm, GraphFindVm};
use keeper_ports::server::ServerUrl;
use keeper_ports::{CommandResult, LinkState, Replica, ReplicaError, ReplicaState, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime, WireDispatcher};
use keeper_runtime_api::{
    BoxStream, DomainRef, Door, EdgeFacts, ErrorCode, Facts, Listener, OpError, OpenProposals,
    ProposalMade, Reply, WireHost, WirePolicy, WriteMode,
};
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::queue::{Binding, GraphQueue};
use crate::river_tests::{edge, id, node, open, target, unknown, upsert, Seed, DB, SERVER};

mod edits;
mod river;
mod rules;
mod watch;

// ── fixture ────────────────────────────────────────────────────────────

pub(super) const ROOT: u32 = 1;
pub(super) const NOTES: u32 = 2;
pub(super) const JOURNAL: u32 = 3;
pub(super) const Y2026: u32 = 4;
pub(super) const Y2023: u32 = 5;
pub(super) const WORK: u32 = 6;
pub(super) const SESSIONS: u32 = 7;
/// A folder's collection: `okf:directory` names it.
pub(super) const FOLDER: u32 = 8;
/// A collection whose `okf:extra` holds other keys.
pub(super) const STONE: u32 = 9;
/// A collection whose view is already records / 4 / date.
pub(super) const VIEWED: u32 = 10;
/// Collections whose `okf:extra`, or its `keeper`, is no object.
pub(super) const ODD_EXTRA: u32 = 11;
pub(super) const ODD_KEEPER: u32 = 12;
pub(super) const HARBOR: u32 = 100;
pub(super) const LIGHTS: u32 = 101;
pub(super) const PILOT: u32 = 102;
pub(super) const JETTY: u32 = 103;
pub(super) const WINTER: u32 = 104;
/// A `Concept` no collection holds.
pub(super) const CONCEPT: u32 = 105;
/// A drive's file: `$locator` names it.
pub(super) const FILE: u32 = 106;
pub(super) const CALL: u32 = 107;
pub(super) const LOG: u32 = 108;
pub(super) const ARCHIVED: u32 = 109;
pub(super) const GUIDE: u32 = 110;
pub(super) const VOCAB: u32 = 111;
/// A loop: `Loop a` contains `Loop b`, which contains `Loop a` (and `Loop
/// a` itself).
pub(super) const LOOP_A: u32 = 12_000;
pub(super) const LOOP_B: u32 = 12_001;
/// Held by `Loop b` (inside `Loop a`'s scope) and by `Aside`, a root
/// collection whose title sorts first.
pub(super) const SHARED: u32 = 12_002;
pub(super) const ASIDE: u32 = 12_003;
/// A `guidance_scope` edge from the guidance to the concept.
pub(super) const GUIDE_EDGE: u32 = 90_003;
/// The `contains` edge from 2026 to the file.
pub(super) const FILE_EDGE: u32 = 90_001;
/// An archived `contains` edge from Work to the folder.
pub(super) const FOLDER_EDGE: u32 = 90_002;
pub(super) const TAG: u32 = 95_000;

/// 2023's `n`th entry's date: 97 distinct days.
pub(super) fn day(n: u32) -> String {
    format!("2023-{:02}-{:02}", 1 + n / 28, 1 + n % 28)
}

fn tag_rows(s: &mut Seed, text: &str, nodes: &[u32]) {
    s.ops.push(upsert(
        "kg_tags",
        json!({"graph": DB, "id": id(TAG), "text": text, "label": null, "revision": "1",
               "created_event_id": "e", "updated_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    ));
    for (i, n) in nodes.iter().enumerate() {
        s.ops.push(upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": id(TAG + 1 + u32::try_from(i).expect("few")),
                   "node_id": id(*n), "tag_id": id(TAG), "created_event_id": "e",
                   "author_actor": "server", "author_client": "server"}),
        ));
    }
}

/// A node row at `revision`, else as [`node`] writes it.
pub(super) fn node_at(n: u32, kind: &str, title: &str, properties: Value, revision: &str) -> RowOp {
    let RowOp::Upsert { table, values, .. } = node(n, kind, title, properties) else {
        panic!("an upsert");
    };
    let mut values = values;
    values.insert("revision".into(), json!(revision));
    RowOp::Upsert {
        table,
        values,
        base_version: None,
    }
}

pub(super) fn seeded(replica: &SyncularReplica) {
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "tgdrive",
        json!({"okf:profile_version": 2}),
    );
    let member = |s: &mut Seed, owner: u32, n: u32, kind: &str, title: &str, props: Value| {
        s.member(owner, n, kind, title, props, Some("m"));
    };
    member(
        &mut s,
        ROOT,
        NOTES,
        "Collection",
        "Notes",
        json!({"keeper:priority": 10}),
    );
    member(&mut s, NOTES, JOURNAL, "Collection", "Journal", json!({}));
    member(&mut s, JOURNAL, Y2026, "Collection", "2026", json!({}));
    member(&mut s, JOURNAL, Y2023, "Collection", "2023", json!({}));
    member(&mut s, NOTES, WORK, "Collection", "Work", json!({}));
    member(&mut s, NOTES, SESSIONS, "Collection", "Sessions", json!({}));
    member(
        &mut s,
        NOTES,
        FOLDER,
        "Collection",
        "Photos",
        json!({"okf:directory": format!("files:{DB}/{}", id(5001))}),
    );
    member(
        &mut s,
        NOTES,
        STONE,
        "Collection",
        "Stone",
        json!({"okf:extra": {"other": 1, "keeper": {"x": 2}}}),
    );
    member(
        &mut s,
        NOTES,
        VIEWED,
        "Collection",
        "Viewed",
        json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 4, "sort": "date"}}}}),
    );
    member(
        &mut s,
        NOTES,
        ODD_EXTRA,
        "Collection",
        "Odd extra",
        json!({"okf:extra": "plain"}),
    );
    member(
        &mut s,
        NOTES,
        ODD_KEEPER,
        "Collection",
        "Odd keeper",
        json!({"okf:extra": {"keeper": 5}}),
    );
    member(
        &mut s,
        Y2026,
        HARBOR,
        "Resource",
        "Harbor walk",
        json!({"keeper:priority": 20, "okf:status": "draft", "flag": true,
               "okf:extra": {"date": "2026-12-18"}}),
    );
    member(
        &mut s,
        Y2026,
        LIGHTS,
        "Resource",
        "Harbor lights",
        json!({"okf:status": "done", "flag": 1, "okf:extra": {"date": "2026-12-10"}}),
    );
    member(
        &mut s,
        Y2026,
        PILOT,
        "Resource",
        "Pilot station",
        json!({"keeper:priority": 80}),
    );
    // Found by its description.
    if let Some(RowOp::Upsert { values, .. }) = s.ops.iter_mut().rev().nth(1) {
        values.insert("description".into(), json!("Near the HARBOR mouth"));
    }
    member(
        &mut s,
        Y2026,
        JETTY,
        "Resource",
        "Jetty repairs",
        json!({"okf:status": "draft", "flag": "true",
               "okf:extra": {"place": "the harbor front"}}),
    );
    member(&mut s, Y2026, WINTER, "Resource", "Winter light", json!({}));
    s.node(CONCEPT, "Concept", "Harbor", json!({}));
    s.node(
        FILE,
        "Resource",
        "Tide table",
        json!({"$locator": {"kind": "internal", "management": "managed",
                            "locator": format!("files:{DB}/{}", id(5000)),
                            "selector": null, "version": null, "format": "markdown"}}),
    );
    s.ops.push(edge(
        FILE_EDGE,
        "contains",
        Y2026,
        FILE,
        json!({"order_key": "m"}),
    ));
    s.ops.push(upsert(
        "kg_edges",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server",
            "id": id(FOLDER_EDGE), "from_id": id(WORK), "to_id": id(FOLDER), "type": "contains",
            "properties": "{}", "lifecycle": "archived", "revision": "2",
            "created_event_id": "e", "updated_event_id": "e",
        }),
    ));
    member(&mut s, WORK, CALL, "Resource", "Client call", json!({}));
    member(&mut s, SESSIONS, LOG, "Resource", "Session log", json!({}));
    for from in [CALL, LOG] {
        s.edge("okf:links_to", from, HARBOR, json!({}));
    }
    // An archived harbour note: never found.
    let RowOp::Upsert { mut values, .. } = node(ARCHIVED, "Resource", "Harbor archive", json!({}))
    else {
        panic!("an upsert");
    };
    values.insert("lifecycle".into(), json!("archived"));
    s.ops.push(RowOp::Upsert {
        table: "kg_nodes".into(),
        values,
        base_version: None,
    });
    s.edge("contains", Y2026, ARCHIVED, json!({}));
    tag_rows(&mut s, "harbor", &[HARBOR, LIGHTS]);
    s.node(GUIDE, "Guidance", "Guide", json!({}));
    s.node(VOCAB, "Vocabulary", "Vocab", json!({}));
    s.ops.push(edge(
        GUIDE_EDGE,
        "guidance_scope",
        GUIDE,
        CONCEPT,
        json!({}),
    ));
    member(&mut s, NOTES, LOOP_A, "Collection", "Loop a", json!({}));
    member(&mut s, LOOP_A, LOOP_B, "Collection", "Loop b", json!({}));
    s.edge("contains", LOOP_B, LOOP_A, json!({}));
    s.edge("contains", LOOP_A, LOOP_A, json!({}));
    member(&mut s, LOOP_B, SHARED, "Resource", "Loop shared", json!({}));
    member(&mut s, ROOT, ASIDE, "Collection", "Aside", json!({}));
    s.edge("contains", ASIDE, SHARED, json!({}));
    for i in 0..97u32 {
        member(
            &mut s,
            Y2023,
            2000 + i,
            "Resource",
            &format!("Entry {i:02}"),
            json!({"okf:extra": {"date": day(i)}}),
        );
    }
    replica.mutate(s.ops).expect("seeded");
}

pub(super) fn info() -> AppInfo {
    AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

pub(super) fn module(state: &Path, replica: Arc<dyn Replica>) -> GraphModule {
    GraphModule::new(
        GraphConfig {
            state: state.to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
            source: Ok(Source {
                database: DB.to_owned(),
                replica,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
    )
}

pub(super) struct World {
    pub(super) dir: tempfile::TempDir,
    pub(super) replica: Arc<SyncularReplica>,
    pub(super) d: LocalDispatcher,
}

pub(super) fn world() -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = crate::river_tests::dispatcher(dir.path(), &replica);
    World { dir, replica, d }
}

impl World {
    pub(super) async fn find(&self, mut input: Value) -> Reply {
        input["target"] = target();
        self.d.call("graph.find", input).await
    }

    pub(super) async fn found(&self, input: Value) -> GraphFindVm {
        let answer = self.find(input).await.expect("a page");
        serde_json::from_value(answer).expect("a page's shape")
    }

    pub(super) async fn edit(&self, edit: Value) -> GraphEditAnswerVm {
        let answer = self
            .d
            .call("graph.edit", json!({"target": target(), "edit": edit}))
            .await
            .expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    /// The queue's entries: request id and payload.
    pub(super) fn queued(&self) -> Vec<(String, Option<Value>)> {
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let url = ServerUrl::parse(SERVER).ok().flatten().expect("a server");
        let path = crate::ui::queue_file(self.dir.path(), DB);
        if !path.exists() {
            return Vec::new();
        }
        GraphQueue::open(&path, Binding::of(&url, &source))
            .and_then(|q| q.intents())
            .expect("the queue")
            .into_iter()
            .map(|i| (i.request_id, i.payload))
            .collect()
    }

    /// Node `n`'s properties as the replica holds them.
    pub(super) fn properties(&self, n: u32) -> Value {
        let rows = self
            .replica
            .query(
                "SELECT properties FROM kg_nodes WHERE graph = ?1 AND id = ?2",
                &[json!(DB), json!(id(n))],
            )
            .expect("read");
        let raw = rows[0]["properties"].as_str().expect("text").to_owned();
        serde_json::from_str(&raw).expect("JSON")
    }
}

/// The ids of a page's hits, in order.
pub(super) fn hits(page: &GraphFindVm) -> Vec<String> {
    page.groups
        .iter()
        .flat_map(|g| g.hits.iter().map(|h| h.node.id.clone()))
        .collect()
}

pub(super) fn ids(ns: &[u32]) -> Vec<String> {
    ns.iter().map(|n| id(*n)).collect()
}

pub(super) fn invalid(answer: Reply, pointer: &str) {
    let error = answer.expect_err("refused");
    assert_eq!(error.code, ErrorCode::InvalidArgument, "{error:?}");
    assert_eq!(error.reason, pointer, "{error:?}");
}

pub(super) async fn next(stream: &mut BoxStream<'static, Reply>) -> Option<Reply> {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("the stream answers in time")
}

// ── E01-REQ-15, E01-REQ-20 ─────────────────────────────────────────────

/// What a server does with a command, and what it answers a question with.
pub(crate) type Serve = Box<dyn Fn(&SyncularReplica, &Value) + Send + Sync>;
pub(crate) type Answers = Box<dyn Fn(&str, &Value) -> Vec<Map<String, Value>> + Send + Sync>;

/// The replica a wire test runs over: the real one, with a link said to be
/// `link`, and every server call recorded instead of made.
pub(crate) struct Recording {
    inner: Arc<SyncularReplica>,
    pub(crate) link: Mutex<LinkState>,
    /// For a test whose edits and questions are answered.
    pub(crate) serve: Option<Serve>,
    pub(crate) answers: Option<Answers>,
    /// A server with a graph of its own, for a test of who is behind whom.
    pub(crate) hq: Option<Arc<crate::written::tests::Hq>>,
    /// The directories granted beside the replica's own.
    pub(crate) directories: Vec<String>,
    /// The graphs granted and pulled beside the replica's own.
    pub(crate) graphs: Vec<String>,
    /// The drives whose files are, each `<domain>/<drive>`.
    pub(crate) drives: Vec<String>,
    /// How long the next question to the rows takes, once.
    pub(crate) held_up: Mutex<Option<Duration>>,
    commands: Mutex<Vec<(String, Value)>>,
    queries: AtomicUsize,
}

impl Recording {
    pub(crate) fn new(inner: Arc<SyncularReplica>, link: LinkState) -> Self {
        Self {
            inner,
            link: Mutex::new(link),
            serve: None,
            answers: None,
            hq: None,
            directories: Vec::new(),
            graphs: Vec::new(),
            drives: Vec::new(),
            held_up: Mutex::default(),
            commands: Mutex::new(Vec::new()),
            queries: AtomicUsize::new(0),
        }
    }

    pub(crate) fn commands(&self) -> Vec<(String, Value)> {
        self.commands.lock().expect("lock").clone()
    }

    pub(super) fn remote(&self) -> usize {
        self.commands().len() + self.queries.load(Ordering::SeqCst)
    }
}

impl Replica for Recording {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if let Some(long) = self.held_up.lock().expect("lock").take() {
            std::thread::sleep(long);
        }
        self.inner.query(sql, params)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(&self, key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(key, doc)
    }
    fn presence(&self, key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
        self.inner.presence(key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<keeper_ports::BlobBody>,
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
    fn delivery(&self, commit: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
        self.inner.delivery(commit)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        let mut granted = self.inner.granted(table, variable)?;
        if table == "actors" {
            granted.extend(self.directories.clone());
        }
        if table == "kg_nodes" {
            granted.extend(self.graphs.clone());
        }
        if table == "files_entries" {
            granted.extend(self.drives.clone());
        }
        Ok(granted)
    }
    fn revoked_units(&self, base: &keeper_ports::WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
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
    fn remote_query(
        &self,
        operation: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        match (&self.hq, &self.answers) {
            (Some(hq), _) => hq.query(operation, &params),
            (None, Some(answers)) => Ok(answers(operation, &params)),
            (None, None) => Ok(Vec::new()),
        }
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        if let Some(serve) = &self.serve {
            serve(&self.inner, &params);
        }
        self.commands
            .lock()
            .expect("lock")
            .push((operation_id.to_owned(), params.clone()));
        if let Some(hq) = &self.hq {
            hq.command(&self.inner, operation_id, &params)?;
        }
        Ok(CommandResult {
            request_id: request_id.to_owned(),
            commit_seq: None,
            cached: false,
        })
    }
    fn sync_now(&self) {}
    fn state(&self) -> ReplicaState {
        ReplicaState {
            link: *self.link.lock().expect("lock"),
            ..self.inner.state()
        }
    }
    fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

/// keeper's own listener with `tgdrive` listed and writes applied, so the
/// MCP door writes proposals; it records each proposal made.
pub(super) struct Host {
    replica: Arc<SyncularReplica>,
    pub(super) proposed: Mutex<Vec<(String, String)>>,
}

struct ReplicaFacts<'a>(&'a SyncularReplica);

impl Facts for ReplicaFacts<'_> {
    fn node_kind(&self, id: &str) -> Option<String> {
        self.0
            .query(
                "SELECT kind FROM kg_nodes WHERE graph = ?1 AND id = ?2",
                &[json!(DB), json!(id)],
            )
            .ok()?
            .first()?
            .get("kind")?
            .as_str()
            .map(str::to_owned)
    }
    fn edge(&self, id: &str) -> Option<EdgeFacts> {
        let row = self
            .0
            .query(
                "SELECT e.type AS type, f.kind AS from_kind, t.kind AS to_kind FROM kg_edges e \
                 LEFT JOIN kg_nodes f ON f.graph = e.graph AND f.id = e.from_id \
                 LEFT JOIN kg_nodes t ON t.graph = e.graph AND t.id = e.to_id \
                 WHERE e.graph = ?1 AND e.id = ?2",
                &[json!(DB), json!(id)],
            )
            .ok()?
            .into_iter()
            .next()?;
        let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(EdgeFacts {
            edge_type: text("type")?,
            from_kind: text("from_kind"),
            to_kind: text("to_kind"),
        })
    }
}

impl WireHost for Host {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            listener: Listener::App,
            domains: vec![DomainRef::new(SERVER, DB)],
            group_domains: Vec::new(),
            writes: WriteMode::Apply,
            surfaces: false,
            web: true,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        vec![DomainRef::new(SERVER, DB)]
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Ok(())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(ReplicaFacts(&self.replica))
    }
    // Nothing here is marked private.
    fn names_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: &serde_json::Value,
        _: bool,
    ) -> Result<bool, keeper_runtime_api::Unsettled> {
        Ok(false)
    }
    fn settled(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: Option<&keeper_runtime_api::Settled>,
        _: std::time::Duration,
    ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
        Ok(keeper_runtime_api::Settled::nothing())
    }
    fn without_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, keeper_runtime_api::Unsettled> {
        Ok(Some(answer))
    }
    fn actor(&self, _: &DomainRef) -> Option<String> {
        Some("ana".to_owned())
    }
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        self.proposed
            .lock()
            .expect("lock")
            .push((made.requested.to_owned(), made.operation.to_owned()));
        Ok(())
    }
}

pub(crate) struct Wire {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) replica: Arc<SyncularReplica>,
    pub(crate) recording: Arc<Recording>,
    pub(super) host: Arc<Host>,
    pub(crate) local: LocalDispatcher,
    pub(crate) wire: WireDispatcher,
}

pub(crate) fn wire() -> Wire {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let recording = Arc::new(Recording::new(Arc::clone(&replica), LinkState::Connected));
    let (runtime, local) = Runtime::build(
        info(),
        vec![Arc::new(module(
            dir.path(),
            Arc::clone(&recording) as Arc<dyn Replica>,
        ))],
    )
    .expect("starts");
    let host = Arc::new(Host {
        replica: Arc::clone(&replica),
        proposed: Mutex::new(Vec::new()),
    });
    let wire = runtime.wire_dispatcher(Arc::clone(&host) as Arc<dyn WireHost>);
    Wire {
        dir,
        replica,
        recording,
        host,
        local,
        wire,
    }
}

/// The first `ops` array anywhere in `value`.
pub(super) fn ops_in(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Object(map) => map
            .get("ops")
            .and_then(Value::as_array)
            .or_else(|| map.values().find_map(ops_in)),
        Value::Array(items) => items.iter().find_map(ops_in),
        _ => None,
    }
}

impl Wire {
    pub(super) async fn pending(&self) -> Vec<(String, String)> {
        let pending = self
            .local
            .call("graph.pending", json!({"target": target()}))
            .await
            .expect("pending");
        pending["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|e| {
                (
                    e["request_id"].as_str().unwrap_or_default().to_owned(),
                    e["state"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    pub(super) async fn cli_edit(&self, call_id: &str, edit: Value) -> Reply {
        self.wire
            .call(
                Door::Cli,
                call_id,
                "graph.edit",
                json!({"target": target(), "edit": edit}),
            )
            .await
    }
}
