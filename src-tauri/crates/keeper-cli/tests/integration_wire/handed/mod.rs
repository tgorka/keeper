//! A keeper with one drive and its graph, behind a real `keeper-wire` server: the files
//! and the graph modules as the app composes them, over a real replica file. The files
//! server judges by the contract's own rules; the graph's takes the nodes and edges it
//! is sent. So one call of a program can be followed to what its person decides.

#![allow(dead_code)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_accounts_api::Role;
use keeper_files::module::{FilesBinding, FilesModule};
use keeper_files::{Files, Layout};
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule, Sender};
use keeper_graph::protocol::request;
use keeper_graph::protocol::scope::{client_scope, receipt_id};
use keeper_graph::wire_host::{GraphWireHost, HeldDomain};
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaSpec, ReplicaState, RowOp, RowWrites, Source, StoreSlot, Unit, UploadRefusal,
    WindowBase, WindowState,
};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_replica::SyncularReplica;
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
use keeper_runtime_api::{DomainRef, Listener, WireHost as _, WirePolicy, WriteMode};
use keeper_testkit::files::{FilesReplica, FilesServer};
use keeper_testkit::store::StandIn;
use keeper_wire::{Hooks, Limits, Server};
use keeper_wire_api::DataLock;
use serde_json::{json, Map, Value};
use tokio::sync::watch;

pub const URL: &str = "http://stand-in";
pub const DOMAIN: &str = "harbor";
pub const DRIVE: &str = "notes";
const ME: &str = "ana";
const CLIENT: &str = "ana.1";

/// The tables the files server's rows come in.
const OF_THE_DRIVE: [&str; 5] = [
    "files_entries",
    "files_head",
    "files_receipts",
    "files_proposals",
    "files_proposal_reviewers",
];

/// One replica of the drive and the graph.
struct Both {
    rows: Arc<SyncularReplica>,
    drive: Arc<FilesReplica>,
    /// Each change of the graph that was sent.
    sent: Mutex<Vec<Value>>,
}

fn upsert(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("a row is an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

impl Both {
    /// What the files server has now, as a pull brings it.
    fn bring(&self) {
        self.drive.pull();
        let rows = OF_THE_DRIVE.iter().flat_map(|table| {
            let rows = self.drive.query(&format!("SELECT * FROM {table}"), &[]);
            let upsert = |row| upsert(table, Value::Object(row));
            rows.expect("the drive's rows")
                .into_iter()
                .map(upsert)
                .collect::<Vec<_>>()
        });
        self.rows.mutate(rows.collect()).expect("brought");
    }

    /// The nodes and edges of a change, taken as they are sent, with its receipt.
    fn take(&self, sent: &Value) {
        let by = json!({"graph": DOMAIN, "created_event_id": "e", "updated_event_id": "e",
                        "author_actor": ME, "author_client": CLIENT, "revision": "1",
                        "lifecycle": "active"});
        let row = |table: &str, more: Value| {
            let mut values = by.clone();
            let all = values.as_object_mut().expect("an object");
            all.extend(more.as_object().cloned().expect("an object"));
            upsert(table, values)
        };
        let mut rows = Vec::new();
        for op in sent["payload"]["ops"].as_array().expect("operations") {
            let properties = op["properties"].to_string();
            rows.push(match op["op"].as_str().expect("a name") {
                "create_node" => row(
                    "kg_nodes",
                    json!({"id": op["id"], "kind": op["kind"], "title": op["title"],
                           "description": op["description"], "description_source_id": null,
                           "properties": properties, "merged_into_id": null,
                           "lifecycle_revision": "1"}),
                ),
                "create_edge" => row(
                    "kg_edges",
                    json!({"id": op["id"], "from_id": op["from_id"], "to_id": op["to_id"],
                           "type": op["type"], "properties": properties}),
                ),
                other => panic!("{other} is not served here"),
            });
        }
        let request_id = sent["request_id"].as_str().expect("an id");
        let scope = client_scope(ME, CLIENT);
        let read = request::parse(sent.to_string().as_bytes()).expect("a request");
        rows.push(upsert(
            "kg_receipts",
            json!({
                "id": receipt_id("graph.apply", request_id, &scope), "client_scope": scope,
                "descriptor": "graph.apply", "request_id": request_id,
                "request_digest": request::digest("graph.apply", &read).expect("a digest"),
                "outcome": "accepted", "reason": null, "event_id": "01JE0000000000000000000001",
                "graph_seq": "2", "detail": "{}", "recorded_at_ms": 1,
                "author_actor": ME, "author_client": CLIENT,
            }),
        ));
        // First: a test that sees the rows asks at once what was sent.
        self.sent.lock().unwrap().push(sent["payload"].clone());
        self.rows.mutate(rows).expect("taken");
    }
}

impl Replica for Both {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.rows.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.rows.query(sql, params)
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
        self.drive.subscribe(unit)
    }
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.drive.set_window(base, units)
    }
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.drive.window_state(base)
    }
    fn set_presence(&self, _: &str, _: Option<Value>) -> Result<(), ReplicaError> {
        Ok(())
    }
    fn presence(&self, _: &str) -> Result<Vec<Peer>, ReplicaError> {
        Ok(Vec::new())
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.rows.commit_with_blobs(blobs, ops)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.rows.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.rows.cached_blob(blob)
    }
    fn delivery(&self, commit: &str) -> Result<Delivery, ReplicaError> {
        self.rows.delivery(commit)
    }
    fn row_writes(
        &self,
        table: &str,
        id: &str,
        before: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.rows.row_writes(table, id, before)
    }
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.rows.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        match table {
            "files_head" | "files_entries" => self.drive.granted(table, variable),
            _ => Ok(vec![DOMAIN.to_owned()]),
        }
    }
    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        self.drive.awaited(unit)
    }
    fn revoked_units(&self, _: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        Ok(Vec::new())
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        Ok(0)
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        over: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.rows.mutate_superseding(ops, over)
    }
    fn remote_query(
        &self,
        operation: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if operation.starts_with("graph.") {
            return Ok(Vec::new());
        }
        self.drive.remote_query(operation, params)
    }
    fn remote_command(
        &self,
        operation: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        if operation == "graph.apply" {
            self.take(&params);
            return Ok(CommandResult {
                request_id: request_id.to_owned(),
                commit_seq: None,
                cached: false,
            });
        }
        let answer = self.drive.remote_command(operation, request_id, params);
        self.bring();
        answer
    }
    fn sync_now(&self) {
        self.bring();
    }
    fn state(&self) -> ReplicaState {
        self.drive.state()
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.drive.watch()
    }
    fn close(&self) {
        self.rows.close();
    }
    fn join(&self) -> bool {
        self.rows.join()
    }
}

/// The nodes the graph holds from the start, by what they are.
pub struct Nodes {
    /// The folder `A`, a place.
    pub place: String,
    pub plan: String,
    pub log: String,
    /// A folder of another domain in the same rows.
    pub elsewhere: String,
}

pub struct Keeper {
    pub state: tempfile::TempDir,
    pub drive: Arc<FilesServer>,
    pub nodes: Nodes,
    pub host: Arc<GraphWireHost>,
    /// keeper's own window: the person.
    pub local: LocalDispatcher,
    pub sender: Sender,
    _store: Arc<StandIn>,
    both: Arc<Both>,
    mode: Arc<Mutex<WriteMode>>,
    server: Option<Server>,
}

fn files_over(both: &Arc<Both>, store: &StandIn, dir: &Path) -> Result<Files, String> {
    let wait = Duration::from_secs(5);
    let slot = StoreSlot::default();
    slot.set(
        announced_store(&store.server_url(), DOMAIN, store.token(), wait)
            .map_err(|e| e.to_string())?,
    );
    let grants =
        HttpGrants::new(&store.base_url(), store.token(), wait).map_err(|e| e.to_string())?;
    let config = TransferConfig::contract(dir.join("plans"));
    let transfer = StoreTransfer::new(Arc::new(grants), &store.base_url(), slot, config)
        .map_err(|e| e.to_string())?;
    let source = source(both);
    Files::new(URL, source, Some(Arc::new(transfer)), &Layout::under(dir))
        .map(|files| files.with_receipt_wait(Duration::from_millis(500)))
        .map_err(|e| e.to_string())
}

fn source(both: &Arc<Both>) -> Source {
    Source {
        database: DOMAIN.to_owned(),
        replica: Arc::clone(both) as Arc<dyn Replica>,
        actor: ME.to_owned(),
        client: CLIENT.to_owned(),
    }
}

impl Keeper {
    #[allow(clippy::too_many_lines)]
    pub fn start() -> Self {
        let state = super::mcp_common::private_dir();
        let store = Arc::new(StandIn::start(DOMAIN));
        let drive = FilesServer::new(DOMAIN);
        let holds = Arc::clone(&store);
        drive.set_objects(move |content| holds.prepare_naming(content));
        drive.set_role(ME, Role::Owner);
        let root = drive.create_drive(ME, DRIVE);
        let folder = drive.mkdir(ME, &root, "A");
        let inbox = drive.mkdir(ME, &root, "inbox");
        let new = drive.mkdir(ME, &inbox, "new");
        drive.mkdir(ME, &inbox, "review");
        let file = |parent: &str, name: &str, text: &[u8]| {
            let content = store.seed(text);
            drive.create_file(ME, parent, name, &content, text.len() as u64)
        };
        let plan = file(&folder, "plan.md", b"A plan.\n");
        let log = file(&folder, "log.md", b"A log.\n");
        let idea = file(&new, "idea.md", b"My own words.\n");

        let replica = FilesReplica::new(Arc::clone(&drive), ME, CLIENT, Role::Owner);
        for unit in keeper_files::units(DOMAIN, ME, CLIENT) {
            replica.subscribe(unit).expect("a unit");
        }
        let rows = SyncularReplica::open(ReplicaSpec {
            database: DOMAIN.to_owned(),
            path: state.path().join("harbor.sqlite"),
            client_id: Some(CLIENT.to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("a replica");
        let both = Arc::new(Both {
            rows: Arc::new(rows),
            drive: replica,
            sent: Mutex::default(),
        });
        both.bring();

        let id = |n: u32| super::mcp_common::node_id(n);
        let nodes = Nodes {
            place: id(11),
            plan: id(12),
            log: id(13),
            elsewhere: id(15),
        };
        let folder_of = |entry: &str| json!({"okf:directory": format!("files:{DOMAIN}/{entry}")});
        let file_of = |entry: &str, more: Value| {
            let mut held = json!({"$locator": {
                "kind": "internal", "management": "managed",
                "locator": format!("files:{DOMAIN}/{entry}"),
                "selector": null, "version": null, "format": null}});
            let all = held.as_object_mut().expect("an object");
            all.extend(more.as_object().cloned().expect("an object"));
            held
        };
        let name = json!({"$definition": {"defines": "keeper:target", "of": "relation",
                                          "status": "active"}});
        let own = json!({"keeper:written": true});
        let node = super::mcp_common::node_row;
        let mut seeded = vec![
            node(
                DOMAIN,
                1,
                "Collection",
                DOMAIN,
                json!({"okf:profile_version": 5}),
            ),
            node(DOMAIN, 2, "Vocabulary", "keeper:target", name),
            node(DOMAIN, 3, "Collection", DRIVE, folder_of(&root)),
            super::mcp_common::contains_row(DOMAIN, 103, 1, 3),
            node(DOMAIN, 11, "Collection", "A", folder_of(&folder)),
            super::mcp_common::contains_row(DOMAIN, 111, 3, 11),
            node(DOMAIN, 12, "Resource", "Plan", file_of(&plan, json!({}))),
            node(DOMAIN, 13, "Resource", "Log", file_of(&log, json!({}))),
            // The note in `inbox/new`, its person's own text by its mark.
            node(DOMAIN, 14, "Resource", "Idea", file_of(&idea, own)),
            node("quayside", 15, "Collection", "Elsewhere", json!({})),
            upsert(
                "actors",
                json!({"id": ME, "kind": "person", "display_name": ME, "family": null,
                       "dir": DOMAIN, "created_at_ms": 1, "author_actor": "server",
                       "author_client": "server"}),
            ),
        ];
        for (entry, n, kind) in [
            (&root, 3, "Collection"),
            (&folder, 11, "Collection"),
            (&plan, 12, "Resource"),
            (&log, 13, "Resource"),
            (&idea, 14, "Resource"),
        ] {
            seeded.push(upsert(
                "kg_file_refs",
                json!({"entry_id": entry, "graph": DOMAIN, "node_id": id(n), "node_kind": kind}),
            ));
        }
        both.rows.mutate(seeded).expect("the graph");

        let open = {
            let (both, store) = (Arc::clone(&both), Arc::clone(&store));
            let dir = state.path().join("files");
            Arc::new(move || files_over(&both, &store, &dir))
        };
        let first = open().expect("the files");
        first.subscribe_drives().expect("the drives");
        both.bring();
        let files = FilesModule::new(vec![FilesBinding {
            server: URL.to_owned(),
            domain: DOMAIN.to_owned(),
            open,
        }]);
        let door = files.door(None);
        let files = files.behind(door.clone());
        let graph = GraphModule::new(
            GraphConfig {
                state: state.path().to_path_buf(),
                worker: None,
                macos_evidence: false,
                worker_sha256: None,
                ledger: None,
            },
            vec![DomainBinding {
                server: URL.to_owned(),
                database: DOMAIN.to_owned(),
                actor: ME.to_owned(),
                client: CLIENT.to_owned(),
                source: Ok(source(&both)),
            }],
        )
        .tying(state.path().to_path_buf())
        .behind(door.clone());
        let sender = graph.sender();
        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let modules: Vec<Arc<dyn keeper_runtime_api::Module>> = vec![
            keeper_runtime::app_module(),
            Arc::new(files),
            Arc::new(graph),
        ];
        let (runtime, local) = Runtime::build(info, modules).expect("the modules start");

        let mode = Arc::new(Mutex::new(WriteMode::Refuse));
        let here = DomainRef::new(URL, DOMAIN);
        let policy = {
            let (mode, here) = (Arc::clone(&mode), here.clone());
            move || WirePolicy {
                domains: vec![here.clone()],
                writes: *mode.lock().unwrap(),
                ..WirePolicy::closed(Listener::App)
            }
        };
        let held = HeldDomain {
            domain: here,
            source: source(&both),
        };
        let host = Arc::new(
            GraphWireHost::new(
                policy,
                vec![held],
                |_: &DomainRef| Ok(()),
                state.path().to_path_buf(),
                Arc::new(keeper_runtime::system_now_ms),
            )
            .behind(door),
        );
        assert_eq!(host.held().len(), 1);
        let dispatch = Arc::new(runtime.wire_dispatcher(Arc::clone(&host) as _));
        let lock = Arc::new(DataLock::acquire(state.path(), "handed").expect("the lock"));
        let server =
            Server::start(lock, dispatch, Limits::default(), Hooks::default()).expect("it listens");
        Self {
            state,
            drive,
            nodes,
            host,
            local,
            sender,
            _store: store,
            both,
            mode,
            server: Some(server),
        }
    }

    pub fn set_mode(&self, mode: WriteMode) {
        *self.mode.lock().unwrap() = mode;
    }

    /// The record of the socket's proposals as it stands.
    pub fn record(&self) -> String {
        let path = keeper_graph::wire_host::record_path(self.state.path());
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// Everything the drive and the graph hold that a change would move.
    pub fn stands(&self) -> Value {
        let count = |table: &str| {
            let rows = self
                .both
                .rows
                .query(&format!("SELECT COUNT(*) AS n FROM {table}"), &[]);
            rows.expect("read")[0]["n"].clone()
        };
        json!({
            "head": self.drive.head(), "nodes": count("kg_nodes"), "edges": count("kg_edges"),
            "sent": *self.both.sent.lock().unwrap(),
        })
    }

    /// The live files in the folder `inbox/<list>`, by name, with their contents.
    pub fn files_in(&self, list: &str) -> Vec<(String, String)> {
        use keeper_files_api::rows::Lifecycle;
        let entries = self.drive.entries();
        let folder = entries
            .iter()
            .find(|entry| entry.name == list)
            .expect("a folder");
        let mut found: Vec<_> = entries
            .iter()
            .filter(|e| e.parent_id == folder.id && e.lifecycle == Lifecycle::Live)
            .map(|e| (e.name.clone(), e.content_id.clone().unwrap_or_default()))
            .collect();
        found.sort();
        found
    }

    /// What the node of the file `name` leads to, each `relation title`.
    pub fn leads(&self, name: &str) -> Vec<String> {
        let entries = self.drive.entries();
        let Some(entry) = entries.iter().find(|entry| entry.name == name) else {
            return Vec::new();
        };
        let rows = self.both.rows.query(
            "SELECT e.type AS type, t.title AS title FROM kg_nodes n \
             JOIN kg_edges e ON e.from_id = n.id JOIN kg_nodes t ON t.id = e.to_id \
             WHERE n.properties LIKE ?1 AND e.lifecycle = 'active' ORDER BY e.type, t.title",
            &[json!(format!("%{}%", entry.id))],
        );
        let said = |row: &Map<String, Value>, key: &str| row[key].as_str().unwrap().to_owned();
        let rows = rows.expect("read");
        rows.iter()
            .map(|row| format!("{} {}", said(row, "type"), said(row, "title")))
            .collect()
    }

    pub async fn stop(mut self) {
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }
}
