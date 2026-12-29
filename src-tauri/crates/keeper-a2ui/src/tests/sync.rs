//! E04 story 1's I/O matrix: devices whose stores run on a
//! [`SyncularBackend`] over in-memory replicas of one domain
//! (`keeper-testkit`'s hub, the server between them), with real `a2ui.db`
//! files and real state documents: the contract, composition, coalescing,
//! remote deltas, refused rows, the actions flag, the wire's reach, the
//! offline merge, and epochs.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use keeper_a2ui_api::op::{
    ActionEmitInput, StateGetInput, StatePatch, StatePatchInput, StateWatchInput, SurfaceInput,
    SurfaceRestoreInput, SurfaceUpsertInput,
};
use keeper_a2ui_api::{
    reason, A2uiBatchVm, A2uiMessage, Arrival, Receipt, Remote, CODEC_HEADER, GRAPH_CATALOG_ID,
    LIMITS,
};
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase, WindowState,
};
use keeper_testkit::hub::{Hub, HubReplica};
use loro::LoroDoc;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

use super::{graph_upsert, object, upsert, ManualClock, FINDER_SLOT, T0};
use crate::store::REMOTE_MAX;
use crate::{
    compose, Caller, Clock, Code, Composed, PolicyFn, Store, SyncLink, SyncPolicy, SyncularBackend,
};

const OWNER: &str = "ana";
const DATABASE: &str = "personal";

/// One device: its data directory, its replica of the domain, its store.
struct Device {
    dir: tempfile::TempDir,
    client: String,
    replica: Arc<HubReplica>,
    store: Arc<Store>,
    sync: SyncularBackend,
    policy: PolicyFn,
}

fn source(client: &str, replica: Arc<dyn Replica>) -> Source {
    Source {
        database: DATABASE.to_owned(),
        replica,
        actor: OWNER.to_owned(),
        client: client.to_owned(),
    }
}

fn composed(dir: &Path, clock: &Arc<ManualClock>, link: SyncLink) -> (Arc<Store>, SyncularBackend) {
    let clock: Arc<dyn Clock> = clock.clone();
    let Composed { store, sync } = compose(dir, clock, Some(link)).expect("composes");
    (store, sync.expect("a sync backend"))
}

fn fixed(sync_actions: bool, wire_reach: bool) -> PolicyFn {
    SyncPolicy {
        sync_actions,
        wire_reach,
    }
    .fixed()
}

fn device(hub: &Hub, client: &str, clock: &Arc<ManualClock>, actions: bool, reach: bool) -> Device {
    device_with(hub, client, clock, fixed(actions, reach))
}

fn device_with(hub: &Hub, client: &str, clock: &Arc<ManualClock>, policy: PolicyFn) -> Device {
    let dir = tempfile::tempdir().expect("dir");
    let replica = hub.replica(client);
    let (store, sync) = composed(
        dir.path(),
        clock,
        SyncLink {
            source: source(client, replica.clone()),
            policy: Arc::clone(&policy),
        },
    );
    Device {
        dir,
        client: client.to_owned(),
        replica,
        store,
        sync,
        policy,
    }
}

impl Device {
    /// Drop the store and its backend and compose them again over the same
    /// directory and replica.
    fn reopen(&mut self, clock: &Arc<ManualClock>) {
        let (store, sync) = composed(
            self.dir.path(),
            clock,
            SyncLink {
                source: source(&self.client, self.replica.clone()),
                policy: Arc::clone(&self.policy),
            },
        );
        self.store = store;
        self.sync = sync;
    }

    fn flush(&self, clock: &ManualClock) -> usize {
        self.sync.flush(clock.now_ms()).expect("flush")
    }

    fn state(&self, id: &str) -> Value {
        self.store
            .state_get(Caller::Person, get(id))
            .expect("state_get")
            .value
    }

    fn revision(&self, id: &str) -> u64 {
        self.store
            .state_get(Caller::Person, get(id))
            .expect("state_get")
            .revision
    }

    fn rows(&self, table: &str) -> Vec<Map<String, Value>> {
        self.replica
            .query(&format!("SELECT * FROM {table}"), &[])
            .expect("query")
    }

    /// The definition text `a2ui.db` holds for `id`.
    fn stored_definition(&self, id: &str) -> Option<String> {
        Connection::open(self.dir.path().join("a2ui/a2ui.db"))
            .expect("db")
            .query_row(
                "SELECT definition FROM surface WHERE surface_id = ?1",
                [id],
                |r| r.get(0),
            )
            .expect("row")
    }

    fn watch(&self) -> crate::Watch {
        self.store
            .watch(
                Caller::Person,
                StateWatchInput {
                    surface_id: None,
                    owner_token: None,
                },
            )
            .expect("watch")
    }
}

/// Close every window, write, sync and pull on every device, until the
/// domain is quiet.
fn settle(clock: &ManualClock, devices: &[&Device]) {
    for _ in 0..4 {
        clock.advance(LIMITS.coalesce_window_ms);
        for device in devices {
            device.flush(clock);
        }
        for device in devices {
            device.replica.sync_now();
        }
        for device in devices {
            device.sync.pull().expect("pull");
        }
    }
}

fn get(id: &str) -> StateGetInput {
    StateGetInput {
        surface_id: id.to_owned(),
        owner_token: None,
        path: None,
    }
}

fn patch(id: &str, token: Option<&str>, path: &str, value: Value) -> StatePatchInput {
    StatePatchInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
        patches: vec![StatePatch {
            path: path.to_owned(),
            value,
        }],
    }
}

fn drain(rx: &mut crate::Watch) -> Vec<A2uiBatchVm> {
    let mut out = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        out.push(batch);
    }
    out
}

fn ulid(n: u32) -> String {
    format!("01J{n:023}")
}

fn hex_bytes(row: &Map<String, Value>) -> Vec<u8> {
    hex::decode(
        row["bytes"]["$bytes"]
            .as_str()
            .expect("a {\"$bytes\": hex} value"),
    )
    .expect("hex")
}

/// A different definition: one `Text` reading `/state/note`.
fn redrawn(id: &str) -> SurfaceUpsertInput {
    SurfaceUpsertInput {
        title: Some("Redrawn".to_owned()),
        components: vec![
            object(json!({"id": "root", "component": "Column", "children": ["note"]})),
            object(json!({"id": "note", "component": "Text", "text": {"@path": "/state/note"}})),
        ],
        ..upsert(id)
    }
}

/// E04-REQ-01, E04-REQ-02: schema 19 holds the four tables under
/// `a2ui_owner` on `owner_actor`, `a2uiOwn` subscribes it, and no column
/// holds a draft.
#[test]
fn the_contract_holds_the_four_tables_and_no_draft() {
    let ir: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../syncular/syncular.ir.json"),
        )
        .expect("the IR"),
    )
    .expect("JSON");
    assert!(
        ir["schemaVersion"].as_i64().unwrap_or_default() >= 19,
        "A2UI tables arrive at schema 19"
    );
    let tables = ir["tables"].as_array().expect("tables");
    for table in tables {
        for column in table["columns"].as_array().expect("columns") {
            let name = column["name"].as_str().expect("name");
            assert!(!name.contains("draft"), "{}.{name}", table["name"]);
        }
    }
    let mut found = BTreeSet::new();
    for table in tables {
        let name = table["name"].as_str().expect("name");
        if !name.starts_with("a2ui") {
            continue;
        }
        found.insert(name.to_owned());
        assert_eq!(
            table["scopes"],
            json!([{
                "pattern": "a2ui_owner:{a2ui_owner}",
                "column": "owner_actor",
                "variable": "a2ui_owner",
            }]),
            "{name}"
        );
        let columns: Vec<&str> = table["columns"]
            .as_array()
            .expect("columns")
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        for column in [
            "id",
            "owner_actor",
            "surface_id",
            "epoch",
            "author_actor",
            "author_client",
        ] {
            assert!(columns.contains(&column), "{name}.{column}");
        }
    }
    assert_eq!(
        found,
        BTreeSet::from(
            [
                "a2ui_actions",
                "a2ui_deltas",
                "a2ui_snapshots",
                "a2ui_surfaces"
            ]
            .map(String::from)
        )
    );
    let own = ir["subscriptions"]
        .as_array()
        .expect("subscriptions")
        .iter()
        .find(|s| s["name"] == "a2uiOwn")
        .expect("a2uiOwn");
    assert_eq!(
        own["scopes"],
        json!([{"variable": "a2ui_owner", "value": {"kind": "parameter", "name": "actorId"}}])
    );
}

/// INV-4: the backend moves state bytes as they are: its source calls no
/// codec.
#[test]
fn the_backend_never_decodes_state() {
    let source = include_str!("../syncular.rs").to_lowercase();
    for word in ["loro", "strip_header", "statecodec"] {
        assert!(!source.contains(word), "syncular.rs names {word}");
    }
}

/// E04-REQ-03, E04-REQ-04, E04-REQ-05: with no link the store runs on its
/// own `a2ui.db` and nothing reaches any replica; with one, a create
/// reaches the replica's outbox.
#[test]
fn the_composition_picks_the_backend() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let bystander = hub.replica("dev-a");
    let dir = tempfile::tempdir().expect("dir");
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    let local = compose(dir.path(), dyn_clock, None).expect("local");
    assert!(local.sync.is_none());
    local
        .store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    clock.advance(LIMITS.coalesce_window_ms);
    bystander.sync_now();
    assert_eq!(bystander.outbox_len(), 0);
    assert!(hub.rows("a2ui_surfaces").is_empty());

    let synced = device(&hub, "dev-b", &clock, false, false);
    synced.replica.set_online(false);
    synced
        .store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    clock.advance(LIMITS.coalesce_window_ms);
    assert_eq!(synced.flush(&clock), 1);
    assert_eq!(synced.replica.outbox_len(), 1);
    assert_eq!(synced.rows("a2ui_surfaces").len(), 1);
}

/// E04-REQ-06, E04-REQ-07: a create and 50 patches inside one window are one
/// `mutate`, written only when the window closes: one definition row
/// holding the store's definition, a snapshot and the deltas, every blob
/// headed by the codec line.
#[test]
fn a_window_coalesces_a_surface_into_one_write() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    a.replica.set_online(false);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    for i in 0..50 {
        clock.advance(1);
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(i)))
            .expect("patch");
    }
    let at = |ms: u64| ManualClock::at(T0 + ms);
    assert_eq!(a.flush(&at(100)), 0);
    assert_eq!(a.replica.outbox_len(), 0);
    assert_eq!(a.flush(&at(250)), 1);
    assert_eq!(a.replica.outbox_len(), 1);
    assert_eq!(a.flush(&at(600)), 0, "nothing more to write");

    let surfaces = a.rows("a2ui_surfaces");
    assert_eq!(surfaces.len(), 1);
    let row = &surfaces[0];
    assert_eq!(row["id"], json!("ana:orders"));
    assert_eq!(row["owner_actor"], json!(OWNER));
    assert_eq!(row["author_client"], json!("dev-a"));
    assert_eq!(
        row["definition"].as_str(),
        a.stored_definition("orders").as_deref()
    );
    let snapshots = a.rows("a2ui_snapshots");
    let deltas = a.rows("a2ui_deltas");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["id"], json!("ana:orders:dev-a"));
    assert_eq!(deltas.len(), 50);
    for row in snapshots.iter().chain(&deltas) {
        assert!(hex_bytes(row).starts_with(CODEC_HEADER));
        assert!(row["epoch"].as_u64().is_some());
    }
    assert!(a.rows("a2ui_actions").is_empty());
}

/// A replica that refuses writes while `fail` is set, answers `Closed` while
/// `closed` is, and, while `hold` is, makes a write wait (as the real
/// replica's owner thread does through a sync round) until the test
/// releases it; otherwise the hub's.
struct Flaky {
    inner: Arc<HubReplica>,
    /// Refusals it adds to the hub's outcome journal, as a server that
    /// refuses a commit would record them.
    fail: AtomicBool,
    closed: AtomicBool,
    hold: AtomicBool,
    /// Its outcome journal cannot be read while set (`refused_commits`).
    journal_fails: AtomicBool,
    /// Its next query fails, once.
    query_fails_once: AtomicBool,
    /// Its next query of `a2ui_surfaces` answers no row, once: as the real
    /// replica shows a commit's own rows over the server's while it is in
    /// flight (the hub shows the server's only).
    hide_surfaces_once: AtomicBool,
    /// Told when a held write starts waiting.
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// What a held write waits for.
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl Flaky {
    fn over(inner: Arc<HubReplica>) -> Self {
        Self {
            inner,
            fail: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            hold: AtomicBool::new(false),
            journal_fails: AtomicBool::new(false),
            query_fails_once: AtomicBool::new(false),
            hide_surfaces_once: AtomicBool::new(false),
            entered: Mutex::new(None),
            release: Mutex::new(None),
        }
    }
}

impl Replica for Flaky {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        if self.hold.load(Ordering::SeqCst) {
            if let Some(entered) = self.entered.lock().expect("entered").as_ref() {
                let _ = entered.send(());
            }
            if let Some(release) = self.release.lock().expect("release").as_ref() {
                let _ = release.recv();
            }
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(ReplicaError::Closed);
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(ReplicaError::Client("refused for the test".to_owned()));
        }
        self.inner.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if self.query_fails_once.swap(false, Ordering::SeqCst) {
            return Err(ReplicaError::Client("the replica is busy".to_owned()));
        }
        if sql.contains("a2ui_surfaces") && self.hide_surfaces_once.swap(false, Ordering::SeqCst) {
            return Ok(Vec::new());
        }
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
    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }
    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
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
        if self.journal_fails.load(Ordering::SeqCst) {
            return Err(ReplicaError::Client("the journal is busy".to_owned()));
        }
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
    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.inner.remote_query(operation_id, params)
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.inner.remote_command(operation_id, request_id, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
    }
    fn state(&self) -> ReplicaState {
        self.inner.state()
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

/// E04-REQ-07: a failed `mutate` keeps its rows, and the next window writes
/// them, with what was queued meanwhile, in one write.
#[test]
fn a_failed_write_keeps_its_rows() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let inner = hub.replica("dev-a");
    inner.set_online(false);
    let flaky = Arc::new(Flaky::over(inner.clone()));
    flaky.fail.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().expect("dir");
    let (store, sync) = composed(
        dir.path(),
        &clock,
        SyncLink {
            source: source("dev-a", flaky.clone()),
            policy: fixed(false, false),
        },
    );
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    clock.advance(LIMITS.coalesce_window_ms);
    assert!(sync.flush(clock.now_ms()).is_err());
    assert_eq!(inner.outbox_len(), 0);
    store
        .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(1)))
        .expect("patch");
    flaky.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        sync.flush(clock.now_ms()).expect("not yet"),
        0,
        "a new window"
    );
    clock.advance(LIMITS.coalesce_window_ms);
    assert_eq!(sync.flush(clock.now_ms()).expect("flush"), 1);
    assert_eq!(inner.outbox_len(), 1);
    let rows = |table: &str| {
        inner
            .query(&format!("SELECT * FROM {table}"), &[])
            .expect("query")
            .len()
    };
    assert_eq!(
        (
            rows("a2ui_surfaces"),
            rows("a2ui_snapshots"),
            rows("a2ui_deltas")
        ),
        (1, 1, 1)
    );
}

/// A surface created on A, written, synced, and adopted by B.
fn adopted(clock: &ManualClock, a: &Device, b: &Device, id: &str, state: Value) {
    let mut input = upsert(id);
    input.state = Some(object(state.clone()));
    a.store
        .surface_upsert(Caller::Person, input)
        .expect("create");
    settle(clock, &[a, b]);
    assert_eq!(b.state(id), state, "B adopted {id}");
}

/// E04-REQ-08: A's patch reaches B, whose watcher gets exactly one batch:
/// `/state` at the next revision.
#[test]
fn a_remote_delta_reaches_the_other_store() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "one"}));
    assert_eq!(b.stored_definition("orders"), a.stored_definition("orders"));
    let before = b.revision("orders");
    let mut rx = b.watch();
    assert_eq!(drain(&mut rx).len(), 1, "the full batch");

    a.store
        .state_patch(
            Caller::Person,
            patch("orders", None, "/state/title", json!("two")),
        )
        .expect("patch");
    clock.advance(LIMITS.coalesce_window_ms);
    assert_eq!(a.flush(&clock), 1);
    b.replica.sync_now();
    b.sync.pull().expect("pull");

    assert_eq!(b.state("orders"), json!({"title": "two"}));
    let batches = drain(&mut rx);
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert_eq!(batches[0].revision, before + 1);
    assert!(matches!(
        batches[0].messages.as_slice(),
        [A2uiMessage::UpdateDataModel { update_data_model, .. }]
            if update_data_model.path == "/state"
                && update_data_model.value == json!({"title": "two"})
    ));
    b.sync.pull().expect("again");
    assert!(drain(&mut rx).is_empty(), "nothing is delivered twice");
}

/// Every `reason` field and message the `a2ui` warnings carry.
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

struct Fields(String);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?};", field.name()));
    }
}

impl<S: Subscriber> Layer<S> for Warnings {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        if let Ok(mut all) = self.0.lock() {
            all.push(fields.0);
        }
    }
}

impl Warnings {
    /// A collector for one test's `with_default`. The process's global
    /// subscriber is set first, interested in every event, so no callsite's
    /// interest is cached as "never" by a thread that ran without one: under
    /// a plain parallel `cargo test`, events still reach each test's own
    /// subscriber (Neon round 4).
    fn new() -> Self {
        static GLOBAL: std::sync::Once = std::sync::Once::new();
        GLOBAL.call_once(|| {
            let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry());
            tracing::callsite::rebuild_interest_cache();
        });
        Self::default()
    }

    fn take(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|mut all| std::mem::take(&mut *all))
            .unwrap_or_default()
    }
}

fn state_row(id: &str, epoch: u64, bytes: &[u8]) -> Map<String, Value> {
    object(json!({
        "id": id,
        "owner_actor": OWNER,
        "surface_id": "orders",
        "epoch": epoch,
        "bytes": {"$bytes": hex::encode(bytes)},
        "updated_at_ms": T0,
        "created_at_ms": T0,
        "author_actor": OWNER,
        "author_client": "dev-c",
    }))
}

/// E04-REQ-11: a definition off the catalog, a delta writing a root other
/// than `state`, bytes the codec cannot read and bytes past
/// `a2uiBlobMaxBytes` are each refused with their reason, logged with no
/// payload, change nothing and emit nothing, and are not delivered again
/// until their row changes.
#[test]
fn bad_remote_rows_are_refused_once() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"n": 1}));
    let epoch = b.rows("a2ui_surfaces")[0]["epoch"].as_u64().expect("epoch");
    let mut rx = b.watch();
    drain(&mut rx);
    let revision = b.revision("orders");

    hub.put(
        "a2ui_surfaces",
        object(json!({
            "id": "ana:pictures",
            "owner_actor": OWNER,
            "surface_id": "pictures",
            "epoch": 1,
            "definition_rev": 1,
            "title": "Pictures",
            "definition": json!({
                "catalog_id": keeper_a2ui_api::CATALOG_ID,
                "components": [{"id": "root", "component": "Image", "url": "https://x.example/p.png"}],
            }).to_string(),
            "updated_at_ms": T0,
            "author_actor": OWNER,
            "author_client": "dev-c",
        })),
    );
    let outsider = LoroDoc::new();
    outsider
        .get_map("draft")
        .insert("secret", "typed")
        .expect("insert");
    let outside = [
        CODEC_HEADER,
        &outsider.export(loro::ExportMode::Snapshot).expect("export"),
    ]
    .concat();
    let garbage = [CODEC_HEADER, b"\x00\x01not a document"].concat();
    let huge = [
        CODEC_HEADER.to_vec(),
        vec![7_u8; usize::try_from(LIMITS.blob_max_bytes).expect("n")],
    ]
    .concat();
    for (table, id, bytes) in [
        ("a2ui_deltas", "ana:orders:outside", &outside),
        ("a2ui_deltas", "ana:orders:garbage", &garbage),
        ("a2ui_snapshots", "ana:orders:dev-c", &huge),
    ] {
        hub.put(table, state_row(id, epoch, bytes));
    }
    b.replica.sync_now();

    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        b.sync.pull().expect("pull");
        let logged = warnings.take();
        let reasons: BTreeSet<&str> = [
            reason::NOT_IN_CATALOG,
            reason::OUTSIDE_STATE,
            reason::CODEC,
            reason::BLOB_BYTES,
        ]
        .into_iter()
        .filter(|reason| logged.iter().any(|line| line.contains(reason)))
        .collect();
        assert_eq!(reasons.len(), 4, "{logged:?}");
        let all = logged.join("\n");
        for payload in ["Image", "x.example", "secret", "typed", "0001"] {
            assert!(!all.contains(payload), "a payload in the log: {payload}");
        }
        b.sync.pull().expect("again");
        assert!(
            warnings.take().is_empty(),
            "a refused row is not delivered again"
        );
    });

    assert_eq!(b.state("orders"), json!({"n": 1}));
    assert_eq!(b.revision("orders"), revision);
    assert_eq!(
        b.store
            .state_get(Caller::Person, get("pictures"))
            .expect_err("never drawn")
            .reason(),
        Some(reason::UNKNOWN_SURFACE)
    );
    assert!(drain(&mut rx).is_empty(), "no batch");

    // The row changes: it is delivered again (and taken, now valid).
    let fine = LoroDoc::new();
    fine.get_map("state").insert("m", 2).expect("insert");
    let fine = [
        CODEC_HEADER,
        &fine.export(loro::ExportMode::Snapshot).expect("export"),
    ]
    .concat();
    hub.put("a2ui_deltas", state_row("ana:orders:garbage", epoch, &fine));
    b.replica.sync_now();
    b.sync.pull().expect("pull");
    assert_eq!(b.state("orders"), json!({"n": 1, "m": 2}));
}

fn emit(id: &str, action_id: &str) -> ActionEmitInput {
    ActionEmitInput {
        surface_id: id.to_owned(),
        action_id: action_id.to_owned(),
        source_component_id: "send".to_owned(),
        event: "send".to_owned(),
        context: object(json!({"name": "Ada"})),
        turn: None,
    }
}

/// E04-REQ-09: action rows travel only behind `a2ui.sync_actions`: one row
/// per action, a dismissal's system action included.
#[test]
fn actions_replicate_only_behind_the_flag() {
    for flag in [false, true] {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, flag, false);
        a.replica.set_online(false);
        a.store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create");
        a.store.action_emit(emit("orders", &ulid(1))).expect("emit");
        a.store.action_emit(emit("orders", &ulid(2))).expect("emit");
        a.store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: "orders".to_owned(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
        clock.advance(LIMITS.coalesce_window_ms);
        assert_eq!(a.flush(&clock), 1);
        let actions = a.rows("a2ui_actions");
        if flag {
            let events: BTreeSet<String> = actions
                .iter()
                .map(|row| row["event"].as_str().expect("event").to_owned())
                .collect();
            assert_eq!(actions.len(), 3, "{actions:?}");
            assert_eq!(
                events,
                BTreeSet::from([
                    "send".to_owned(),
                    keeper_a2ui_api::DISMISSED_EVENT.to_owned()
                ])
            );
            assert!(actions
                .iter()
                .any(|row| row["id"] == json!(format!("ana:orders:{}", ulid(1)))));
        } else {
            assert!(actions.is_empty(), "{actions:?}");
        }
        // The dismissal is a definition row with no definition.
        let surfaces = a.rows("a2ui_surfaces");
        assert_eq!(surfaces.len(), 1);
        assert!(surfaces[0]["definition"].is_null());
    }
}

/// E04-REQ-10: with the target off the wire's reach, neither a surface an
/// agent created nor a person's surface an agent later patched leaves the
/// device; a surface only the person touched still does.
#[test]
fn an_agents_surface_stays_unless_the_wire_reaches_the_target() {
    for reach in [false, true] {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, false, reach);
        a.replica.set_online(false);
        a.store
            .surface_upsert(Caller::Agent, upsert("agents_own"))
            .expect("agent create");
        let token = a
            .store
            .surface_upsert(Caller::Person, upsert("touched"))
            .expect("person create")
            .owner_token
            .expect("a token");
        a.store
            .state_patch(
                Caller::Agent,
                patch("touched", Some(&token), "/state/x", json!(1)),
            )
            .expect("agent patch");
        a.store
            .surface_upsert(Caller::Person, upsert("persons"))
            .expect("person create");
        clock.advance(LIMITS.coalesce_window_ms);
        a.flush(&clock);
        let ids = |table: &str| -> BTreeSet<String> {
            a.rows(table)
                .iter()
                .map(|row| row["surface_id"].as_str().expect("id").to_owned())
                .collect()
        };
        let expected: BTreeSet<String> = if reach {
            ["agents_own", "persons", "touched"]
                .map(String::from)
                .into()
        } else {
            ["persons".to_owned()].into()
        };
        assert_eq!(ids("a2ui_surfaces"), expected, "reach {reach}");
        assert_eq!(ids("a2ui_snapshots"), expected, "reach {reach}");
        if !reach {
            assert!(ids("a2ui_deltas").is_empty());
            // Sticky: a later person's patch does not send it either.
            a.store
                .state_patch(Caller::Person, patch("touched", None, "/state/y", json!(2)))
                .expect("person patch");
            clock.advance(LIMITS.coalesce_window_ms);
            a.flush(&clock);
            assert_eq!(ids("a2ui_surfaces"), expected);
            assert!(ids("a2ui_deltas").is_empty());
        }
    }
}

/// D-125, INV-2: a restored panel counts as an agent's, so it stays home
/// while the wire does not reach the target, though its first one, the
/// person's own, travels; and what travels when it does says nothing of the
/// panel's id or of the mark. The other device gives the panel its own id.
#[test]
fn a_restored_panel_out_of_reach_stays_home() {
    let held = |device: &Device, id: &str| -> (String, bool) {
        Connection::open(device.dir.path().join("a2ui/a2ui.db"))
            .expect("db")
            .query_row(
                "SELECT panel_id, restored FROM surface WHERE surface_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("row")
    };
    for reach in [false, true] {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, true, reach);
        let b = device(&hub, "dev-b", &clock, true, reach);
        a.store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("person create");
        let text = a
            .store
            .state_export(
                Caller::Person,
                SurfaceInput {
                    surface_id: "orders".to_owned(),
                    owner_token: None,
                }
                .into(),
            )
            .expect("exported")
            .text;
        let copy = a
            .store
            .surface_restore(&SurfaceRestoreInput {
                text: Some(text),
                ..SurfaceRestoreInput::default()
            })
            .expect("restored")
            .surface_id;
        a.store
            .state_patch(Caller::Person, patch(&copy, None, "/state/y", json!(2)))
            .expect("the person's own patch");
        settle(&clock, &[&a, &b]);
        let ids = |table: &str| -> BTreeSet<String> {
            a.rows(table)
                .iter()
                .map(|row| row["surface_id"].as_str().expect("id").to_owned())
                .collect()
        };
        let mut expected = BTreeSet::from(["orders".to_owned()]);
        if reach {
            expected.insert(copy.clone());
        }
        assert_eq!(ids("a2ui_surfaces"), expected, "reach {reach}");
        assert_eq!(ids("a2ui_snapshots"), expected, "reach {reach}");
        let (panel, restored) = held(&a, "orders");
        assert!(!restored);
        assert_eq!(held(&a, &copy), (panel.clone(), true));
        for table in ["a2ui_surfaces", "a2ui_snapshots", "a2ui_deltas"] {
            for row in a.rows(table) {
                let text = Value::Object(row).to_string();
                assert!(!text.contains(&panel), "{table}: {text}");
                assert!(!text.contains("panel_id") && !text.contains("\"restored\""));
            }
        }
        let there = held(&b, "orders");
        assert!(there.0.len() == 32 && there.0 != panel, "{there:?}");
        assert!(!there.1);
        if reach {
            assert_eq!(b.state(&copy), a.state(&copy));
            assert_ne!(held(&b, &copy).0, panel);
        }
    }
}

/// What `a2ui.db` of `device` holds of `id`: its panel's id and its mark.
fn panel_of(device: &Device, id: &str) -> (String, bool) {
    Connection::open(device.dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .query_row(
            "SELECT panel_id, restored FROM surface WHERE surface_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("row")
}

/// `id` of `device`, restored beside itself: the copy's surface id.
fn restored_beside(device: &Device, id: &str) -> String {
    let exported = device
        .store
        .state_export(Caller::Person, input(id, None).into());
    let text = exported.expect("exported").text;
    let restored = device.store.surface_restore(&SurfaceRestoreInput {
        text: Some(text),
        ..SurfaceRestoreInput::default()
    });
    restored.expect("restored").surface_id
}

/// D-125: another device redraws a restored copy. Here it is still the restored
/// one: its panel's id and its mark stay, the batch says so, and a click on it is
/// refused, after a restart too.
#[test]
fn a_redraw_elsewhere_leaves_the_restored_mark() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, true);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    let copy = restored_beside(&a, "orders");
    settle(&clock, &[&a, &b]);
    let was = panel_of(&a, &copy);
    assert!(was.1);
    let mut rx = a.watch();
    drain(&mut rx);

    let redraw = redrawn(&copy);
    let components = redraw.components.clone();
    b.store
        .surface_upsert(Caller::Person, redraw)
        .expect("redrawn on B");
    settle(&clock, &[&a, &b]);
    let now = a
        .store
        .state_snapshot(Caller::Person, input(&copy, None))
        .expect("live on A");
    assert_eq!(now.components, components, "the redraw arrived");
    let drawn: Vec<A2uiBatchVm> = drain(&mut rx);
    let drawn: Vec<&A2uiBatchVm> = drawn.iter().filter(|b| updates_components(b)).collect();
    assert_eq!(drawn.len(), 1, "{drawn:?}");
    assert_eq!(drawn[0].restored, Some(true));
    for reopened in [false, true] {
        if reopened {
            a.reopen(&clock);
        }
        assert_eq!(panel_of(&a, &copy), was, "reopened {reopened}");
        let click = a.store.action_emit(ActionEmitInput {
            surface_id: copy.clone(),
            action_id: ulid(1),
            source_component_id: "note".to_owned(),
            event: "send".to_owned(),
            context: Map::new(),
            turn: None,
        });
        let refused = click.expect_err("nobody listens").reason();
        assert_eq!(refused, Some(reason::RESTORED));
    }
}

/// A panel that came from another device takes no click here: the agent there
/// polls its own store and would never hear of it. The window learns that with the
/// definition, after a restart and after a redraw there too; where the agent
/// is, a click is taken as ever.
#[test]
fn nobody_hears_a_click_on_a_panel_from_another_device() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, true, true);
    let mut b = device(&hub, "dev-b", &clock, true, true);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    assert_eq!(drain(&mut a.watch())[0].unheard, None);
    let mut n = 0;
    let mut nobody = |b: &Device, when: &str| {
        n += 1;
        let refused = b.store.action_emit(emit("orders", &ulid(n)));
        let refused = refused.expect_err("nobody listens");
        assert_eq!(refused.reason(), Some(reason::UNHEARD), "{when}");
        assert_eq!(refused.code(), Code::InvalidArgument);
    };
    let mut rx = b.watch();
    let opening = only_batch(&mut rx, "orders");
    assert_eq!((opening.unheard, opening.restored), (Some(true), None));
    nobody(&b, "as it came");
    a.store
        .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(1)))
        .expect("patched on A");
    settle(&clock, &[&a, &b]);
    assert_eq!(only_batch(&mut rx, "orders").unheard, None, "a state alone");
    let mut again = upsert("orders");
    again.components[2].insert("label".to_owned(), json!("Send now"));
    a.store
        .surface_upsert(Caller::Person, again)
        .expect("redrawn on A");
    settle(&clock, &[&a, &b]);
    assert_eq!(only_batch(&mut rx, "orders").unheard, Some(true));
    nobody(&b, "redrawn there");
    b.reopen(&clock);
    assert_eq!(only_batch(&mut b.watch(), "orders").unheard, Some(true));
    nobody(&b, "after a restart");
    settle(&clock, &[&a, &b]);
    assert!(hub.rows("a2ui_actions").is_empty(), "nothing was appended");
    a.store.action_emit(emit("orders", &ulid(99))).expect("A's");
}

/// A copy the person dismisses is gone here at once, and the replica learns of
/// it: the other device drops it too, and nothing brings it back. The same where
/// a device dismisses what it only adopted; the one that holds its token keeps it
/// dismissed, for the agent there.
#[test]
fn a_dismissal_without_a_token_removes_the_panel_everywhere() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, true);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    let copy = restored_beside(&a, "orders");
    settle(&clock, &[&a, &b]);
    assert_eq!((stored_count(&a), stored_count(&b)), (2, 2));

    a.store
        .surface_delete(Caller::Person, input(&copy, None))
        .expect("dismissed");
    assert_eq!(stored_count(&a), 1, "gone at once");
    settle(&clock, &[&a, &b]);
    assert!(definition_row(&hub, &copy)["definition"].is_null());
    assert_eq!(surface_rows(&hub, "a2ui_snapshots", &copy), 0);
    assert_eq!(stored_count(&b), 1, "B dropped it");
    a.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert_eq!((stored_count(&a), stored_count(&b)), (1, 1));

    b.store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismissed where it was adopted");
    assert_eq!(stored_count(&b), 0, "gone at once");
    settle(&clock, &[&a, &b]);
    assert!(definition_row(&hub, "orders")["definition"].is_null());
    assert!(a.store.state_get(Caller::Person, get("orders")).is_err());
    assert_eq!(stored_count(&a), 1, "A keeps it dismissed, with its token");
    assert_eq!(stored_count(&b), 0, "and B does not take it back");
}

/// The steps to the present schema on a store as a keeper of v5 or v6 left one: a
/// live panel with a snapshot and deltas, a dismissed one and one that arrived
/// from another device. Cut off inside a step, the file is as it was, and the
/// next start takes every step whole. Then every panel is there, with an id of
/// its own.
#[test]
fn a_store_of_before_opens_whole_after_a_step_cut_off() {
    for (version, cut, mend) in [
        (
            5,
            "CREATE TRIGGER cut BEFORE UPDATE ON surface \
             BEGIN SELECT RAISE(ABORT, 'cut off'); END;",
            "DROP TRIGGER cut",
        ),
        (6, "CREATE TABLE kept_blob (cut);", "DROP TABLE kept_blob"),
    ] {
        opens_whole_from(version, cut, mend);
    }
}

fn opens_whole_from(from: usize, cut: &str, mend: &str) {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "adopted_one", json!({"title": "theirs"}));
    let draw = |id: &str| {
        let created = b.store.surface_upsert(Caller::Agent, upsert(id));
        created.expect("drawn").owner_token.expect("a token")
    };
    let (live, gone) = (draw("live_one"), draw("gone_one"));
    for n in 0..3 {
        b.store
            .state_patch(
                Caller::Agent,
                patch("live_one", Some(&live), &format!("/state/n{n}"), json!(n)),
            )
            .expect("patched");
    }
    b.store
        .surface_delete(Caller::Person, input("gone_one", None))
        .expect("dismissed");
    let ids = ["live_one", "adopted_one"];
    let was = ids.map(|id| (b.state(id), b.revision(id)));
    let Device {
        dir, store, sync, ..
    } = b;
    drop((store, sync));
    crate::sqlite::back_to(from, dir.path());

    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    conn.execute_batch(cut).expect("something in the way");
    let open = || {
        let clock: Arc<dyn Clock> = clock.clone();
        Store::open_local(dir.path(), clock)
    };
    assert!(open().is_err(), "cut off inside the step");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("a version");
    assert_eq!(usize::try_from(version).expect("n"), from);
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('surface') \
             WHERE name IN ('panel_id', 'restored', 'unread_restore')",
            [],
            |r| r.get(0),
        )
        .expect("columns");
    let kept: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'kept'",
            [],
            |r| r.get(0),
        )
        .expect("tables");
    let before = if from < 6 { 0 } else { 2 };
    assert_eq!((columns, kept), (before, 0), "nothing of the steps is left");
    conn.execute_batch(mend).expect("out of the way");
    drop(conn);

    let store = open().expect("the next start takes the step");
    let snapshot = |id: &str| store.state_snapshot(Caller::Person, input(id, None));
    for (id, (state, revision)) in ids.into_iter().zip(was) {
        let now = snapshot(id).expect("live");
        assert_eq!((Value::Object(now.state), now.revision), (state, revision));
    }
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let opening = drain(&mut rx);
    assert_eq!(opening.len(), 2);
    assert!(opening.iter().all(|batch| batch.restored.is_none()));
    let heard = store.action_poll(
        Caller::Agent,
        keeper_a2ui_api::op::ActionPollInput {
            surface_id: "gone_one".to_owned(),
            owner_token: Some(gone),
            cursor: None,
            limit: None,
        },
    );
    let heard = heard.expect("its agent still hears").actions;
    assert_eq!(heard[0].event, keeper_a2ui_api::DISMISSED_EVENT);
    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    let mut rows = conn
        .prepare("SELECT panel_id FROM surface WHERE length(panel_id) = 32 AND restored = 0")
        .expect("a query");
    let panels: BTreeSet<String> = rows
        .query_map([], |r| r.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("ids");
    assert_eq!(panels.len(), 3, "an id of its own for each");
}

mod kept;
mod origin;

/// splitmix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// E04-REQ-12, OKR-2: two devices edit one adopted surface while both are
/// offline, on keys of their own and keys they share; once they reconnect,
/// write, sync and pull, both hold the same `/state`, and every key one side
/// alone wrote holds that side's last write.
#[test]
fn offline_edits_merge_on_reconnect() {
    let base = std::env::var("A2UI_SYNC_SEED")
        .ok()
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0xE04_0012);
    for round in 0..50 {
        let seed = base.wrapping_add(round);
        let mut rng = Rng(seed);
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, false, false);
        let b = device(&hub, "dev-b", &clock, false, false);
        adopted(&clock, &a, &b, "orders", json!({}));
        a.replica.set_online(false);
        b.replica.set_online(false);

        let mut last_a = std::collections::BTreeMap::new();
        let mut last_b = std::collections::BTreeMap::new();
        // Every eighth round writes past a2uiCompactAfterDeltas on a side,
        // so snapshots replace deltas in flight too.
        let patches = if round % 8 == 0 {
            2 * LIMITS.compact_after_deltas + rng.below(20)
        } else {
            5 + rng.below(40)
        };
        for i in 0..patches {
            let on_a = rng.below(2) == 0;
            let (side, own, prefix) = if on_a {
                (&a, &mut last_a, "a")
            } else {
                (&b, &mut last_b, "b")
            };
            let key = if rng.below(3) == 0 {
                format!("shared{}", rng.below(3))
            } else {
                format!("{prefix}{}", rng.below(4))
            };
            let value = json!(format!("{prefix}{i}"));
            side.store
                .state_patch(
                    Caller::Person,
                    patch("orders", None, &format!("/state/{key}"), value.clone()),
                )
                .unwrap_or_else(|e| panic!("seed {seed:#x}: patch: {e:?}"));
            own.insert(key, value);
            clock.advance(rng.below(LIMITS.coalesce_window_ms));
            if rng.below(4) == 0 {
                side.flush(&clock);
            }
        }
        a.replica.set_online(true);
        b.replica.set_online(true);
        settle(&clock, &[&a, &b]);

        let (left, right) = (a.state("orders"), b.state("orders"));
        assert_eq!(
            left, right,
            "seed {seed:#x} (A2UI_SYNC_SEED={base:x}): the devices diverge"
        );
        for (own, other) in [(&last_a, &last_b), (&last_b, &last_a)] {
            for (key, value) in own {
                if !other.contains_key(key) {
                    assert_eq!(
                        &left[key], value,
                        "seed {seed:#x}: {key} lost its last write"
                    );
                }
            }
        }
        assert_eq!(
            a.replica.outbox_len() + b.replica.outbox_len(),
            0,
            "seed {seed:#x}"
        );
    }
}

/// E01.2 defer (A): offline, A dismisses and redraws (and, on a second
/// surface, an agent deletes and re-creates) a surface B holds; B ends with
/// A's new definition and exactly A's new `/state`, never a merge with the
/// old document; rows of an older epoch change nothing; a re-created
/// surface's epoch and revision exceed every earlier one, across a reopen.
#[test]
fn a_new_document_replaces_the_old_everywhere() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, true);
    adopted(&clock, &a, &b, "orders", json!({"old": 1}));
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    a.store
        .state_patch(
            Caller::Agent,
            patch("agents", Some(&token), "/state/old", json!(1)),
        )
        .expect("patch");
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("agents"), json!({"old": 1}));
    // B's own write to the old documents.
    for id in ["orders", "agents"] {
        b.store
            .state_patch(Caller::Person, patch(id, None, "/state/b_old", json!(true)))
            .expect("patch");
    }
    let old_epoch = |device: &Device, id: &str| {
        device
            .rows("a2ui_surfaces")
            .iter()
            .find(|row| row["surface_id"] == json!(id))
            .and_then(|row| row["epoch"].as_u64())
            .expect("epoch")
    };
    let (orders_epoch, agents_epoch) = (old_epoch(&a, "orders"), old_epoch(&a, "agents"));
    let agents_revision = a.revision("agents");

    a.replica.set_online(false);
    a.store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "orders".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");
    let mut input = redrawn("orders");
    input.state = Some(object(json!({"note": "new"})));
    a.store
        .surface_upsert(Caller::Person, input)
        .expect("redraw");
    a.store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "agents".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("agent delete");
    // Across a reopen, the floors hold.
    a.reopen(&clock);
    let mut input = redrawn("agents");
    input.state = Some(object(json!({"note": "again"})));
    let created = a
        .store
        .surface_upsert(Caller::Agent, input)
        .expect("re-create");
    assert!(created.created);
    assert!(
        created.revision > agents_revision,
        "the revision exceeds the old"
    );

    // B wrote to the old documents meanwhile and syncs first.
    settle(&clock, &[&b]);
    assert!(
        hub.rows("a2ui_deltas")
            .iter()
            .any(|row| row["author_client"] == json!("dev-b")),
        "B's writes to the old documents reached the domain"
    );
    a.replica.set_online(true);
    settle(&clock, &[&a, &b]);

    for device in [&a, &b] {
        assert_eq!(device.state("orders"), json!({"note": "new"}));
        assert_eq!(device.state("agents"), json!({"note": "again"}));
        let snapshot = device
            .store
            .state_snapshot(
                Caller::Person,
                SurfaceInput {
                    surface_id: "orders".to_owned(),
                    owner_token: None,
                },
            )
            .expect("snapshot");
        assert_eq!(snapshot.title.as_deref(), Some("Redrawn"));
        assert_eq!(snapshot.components.len(), 2);
    }
    assert_eq!(b.stored_definition("orders"), a.stored_definition("orders"));
    assert!(old_epoch(&a, "orders") > orders_epoch);
    assert!(old_epoch(&a, "agents") > agents_epoch);
    // Nothing of an older epoch is left in the domain.
    assert_eq!(hub.rows("a2ui_snapshots").len(), 2, "A's snapshot of each");
    for table in ["a2ui_snapshots", "a2ui_deltas"] {
        for row in hub.rows(table) {
            let id = row["surface_id"].as_str().expect("id");
            assert_eq!(
                row["epoch"].as_u64(),
                Some(old_epoch(&a, id)),
                "{table}: {row:?}"
            );
        }
    }

    // A row of an older epoch arriving late changes nothing.
    let stale = LoroDoc::new();
    stale.get_map("state").insert("stale", 1).expect("insert");
    let bytes = [
        CODEC_HEADER,
        &stale.export(loro::ExportMode::Snapshot).expect("export"),
    ]
    .concat();
    hub.put(
        "a2ui_deltas",
        state_row("ana:orders:stale", orders_epoch, &bytes),
    );
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("orders"), json!({"note": "new"}));
    assert_eq!(a.state("orders"), json!({"note": "new"}));
}

/// The composition's `run` loop: two devices on the system clock follow
/// their replicas on their own; a create on one reaches the other.
#[test]
fn the_run_loop_writes_and_pulls_by_itself() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let hub = Hub::new();
    let clock: Arc<dyn Clock> = Arc::new(crate::SystemClock);
    let mut devices = Vec::new();
    for client in ["dev-a", "dev-b"] {
        let dir = tempfile::tempdir().expect("dir");
        let replica = hub.replica(client);
        let composed = compose(
            dir.path(),
            Arc::clone(&clock),
            Some(SyncLink {
                source: source(client, replica.clone()),
                policy: fixed(false, false),
            }),
        )
        .expect("composes");
        let sync = composed.sync.clone().expect("sync");
        runtime.spawn(sync.run());
        devices.push((dir, replica, composed.store));
    }
    let mut input = upsert("orders");
    input.state = Some(object(json!({"title": "by itself"})));
    devices[0]
        .2
        .surface_upsert(Caller::Person, input)
        .expect("create");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // The hub has no clock of its own: B's replica asks for a round.
        devices[1].1.sync_now();
        if devices[1]
            .2
            .state_get(Caller::Person, get("orders"))
            .is_ok()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "B never received the surface"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    loop {
        devices[1].1.sync_now();
        let value = devices[1]
            .2
            .state_get(Caller::Person, get("orders"))
            .expect("state")
            .value;
        if value == json!({"title": "by itself"}) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "B never received the state"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    for (_, replica, _) in &devices {
        replica.close();
    }
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
}

/// E04-REQ-01: the contract names the four `a2ui*` queries.
#[test]
fn the_contract_names_the_four_queries() {
    let ir: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../syncular/syncular.queries.ir.json"),
        )
        .expect("the query IR"),
    )
    .expect("JSON");
    let names: BTreeSet<&str> = ir["queries"]
        .as_array()
        .expect("queries")
        .iter()
        .filter_map(|query| query["name"].as_str())
        .collect();
    for name in ["a2uiSurfaces", "a2uiSnapshots", "a2uiDeltas", "a2uiActions"] {
        assert!(names.contains(name), "{name} in {names:?}");
    }
}

/// The epoch `a2ui.db` holds for `id`.
fn stored_epoch(device: &Device, id: &str) -> u64 {
    Connection::open(device.dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .query_row(
            "SELECT epoch FROM surface WHERE surface_id = ?1",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .map(|epoch| u64::try_from(epoch).expect("an epoch"))
        .expect("row")
}

fn input(id: &str, caller: Option<&str>) -> SurfaceInput {
    SurfaceInput {
        surface_id: id.to_owned(),
        owner_token: caller.map(str::to_owned),
    }
}

fn is_delete(batch: &A2uiBatchVm, id: &str) -> bool {
    matches!(
        batch.messages.as_slice(),
        [A2uiMessage::DeleteSurface { delete_surface, .. }] if delete_surface.surface_id == id
    )
}

/// Review 1: two devices that create one id offline, from the same last
/// epoch, write two different epochs; once they reconnect both hold the
/// winner's (the higher key's) definition and exactly its `/state`, never a
/// merge of the two documents.
#[test]
fn two_offline_creates_of_one_id_keep_the_winner_whole() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    a.replica.set_online(false);
    b.replica.set_online(false);
    let mut on_a = upsert("orders");
    on_a.state = Some(object(json!({"title": "from a", "a_only": 1})));
    a.store
        .surface_upsert(Caller::Person, on_a)
        .expect("create on A");
    let mut on_b = redrawn("orders");
    on_b.state = Some(object(json!({"note": "from b", "b_only": 2})));
    b.store
        .surface_upsert(Caller::Person, on_b)
        .expect("create on B");
    let (epoch_a, epoch_b) = (stored_epoch(&a, "orders"), stored_epoch(&b, "orders"));
    assert_ne!(epoch_a, epoch_b, "two writers' documents differ");
    let winner = if epoch_a > epoch_b { &a } else { &b };
    let (state, definition) = (winner.state("orders"), winner.stored_definition("orders"));

    a.replica.set_online(true);
    b.replica.set_online(true);
    settle(&clock, &[&a, &b]);
    for device in [&a, &b] {
        assert_eq!(
            device.stored_definition("orders"),
            definition,
            "{}",
            device.client
        );
        assert_eq!(device.state("orders"), state, "{}", device.client);
        assert_eq!(stored_epoch(device, "orders"), epoch_a.max(epoch_b));
    }
}

fn definition_text(components: &[Map<String, Value>]) -> String {
    json!({"catalog_id": keeper_a2ui_api::CATALOG_ID, "components": components}).to_string()
}

/// Review 2: a remote epoch or `definition_rev` past 2^52 − 1 is refused
/// (so a surface keeps 2^32 documents and 2^52 revisions of headroom above
/// any it took), for a held surface and a new one, a definition or a state
/// blob; 2^52 − 1 itself is taken, and the surface it was taken for still
/// takes a local replace, a dismissal and a redraw, every answer within
/// 2^53 − 1 (Review 2 (Neon), finding 1).
#[test]
fn numbers_past_the_safe_range_are_refused() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let mut created = upsert("orders");
    created.state = Some(object(json!({"title": "kept"})));
    store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    let revision = store
        .state_get(Caller::Person, get("orders"))
        .expect("state")
        .revision;
    let safe = (1_u64 << 53) - 1;
    let top = (1_u64 << 52) - 1;
    let definition = definition_text(&upsert("x").components);
    let surface = |epoch: u64, definition_rev: u64| Remote::Surface {
        epoch,
        definition_rev,
        title: None,
        definition: Some(definition.clone()),
    };
    for remote in [
        surface(safe + 1, 1),
        surface(safe, 1),
        surface(top + 1, 1),
        surface(1 << 20, safe),
        surface(1 << 20, top + 1),
        surface(u64::MAX, 1),
        Remote::State {
            epoch: safe + 1,
            bytes: CODEC_HEADER.to_vec(),
        },
        Remote::State {
            epoch: top + 1,
            bytes: CODEC_HEADER.to_vec(),
        },
    ] {
        for id in ["orders", "fresh"] {
            assert_eq!(
                store.arrive(Arrival {
                    surface_id: id.to_owned(),
                    remote: remote.clone(),
                }),
                Receipt::Refused,
                "{id}: {remote:?}"
            );
        }
    }
    let held = store
        .state_get(Caller::Person, get("orders"))
        .expect("state");
    assert_eq!(
        (held.value, held.revision),
        (json!({"title": "kept"}), revision)
    );
    assert!(store.state_get(Caller::Person, get("fresh")).is_err());
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "fresh".to_owned(),
            remote: surface(top, top),
        }),
        Receipt::Applied
    );
    assert!(store.state_get(Caller::Person, get("fresh")).is_ok());
    let replaced = store
        .surface_upsert(Caller::Person, redrawn("fresh"))
        .expect("a replace over the top definition_rev");
    assert!(replaced.definition_rev <= safe);
    store
        .surface_delete(Caller::Person, input("fresh", None))
        .expect("a dismissal over the top epoch");
    store
        .surface_upsert(Caller::Person, upsert("fresh"))
        .expect("a redraw over the top epoch");
}

/// Review 2 (Neon), finding 1: one hostile row at the top of the epoch range
/// exhausts no surface but its own, and that one not either: every other
/// surface (and a new one) still takes a new document, across a reopen and
/// after the hostile surface is deleted; a row past the range is refused.
#[test]
fn a_hostile_epoch_exhausts_no_surface() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut b = device(&hub, "dev-b", &clock, false, false);
    b.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let definition = definition_text(&upsert("x").components);
    let hostile = |id: &str, epoch: u64| {
        object(json!({
            "id": format!("{OWNER}:{id}"),
            "owner_actor": OWNER,
            "surface_id": id,
            "epoch": epoch,
            "definition_rev": 1,
            "title": null,
            "definition": definition,
            "updated_at_ms": T0,
            "author_actor": OWNER,
            "author_client": "dev-c",
        }))
    };
    hub.put("a2ui_surfaces", hostile("evil", (1_u64 << 53) - 1));
    hub.put("a2ui_surfaces", hostile("edge", (1_u64 << 52) - 1));
    b.replica.sync_now();
    b.sync.pull().expect("pull");
    assert!(
        b.store.state_get(Caller::Person, get("evil")).is_err(),
        "past the range: refused"
    );
    assert!(
        b.store.state_get(Caller::Person, get("edge")).is_ok(),
        "the top of the range: taken"
    );
    for reopen in [false, true] {
        if reopen {
            b.reopen(&clock);
        }
        b.store
            .surface_delete(Caller::Person, input("orders", None))
            .expect("a dismissal");
        b.store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("a redraw");
        b.store
            .surface_upsert(Caller::Person, upsert(&format!("new{reopen}")))
            .expect("a create");
        // Floors are per surface: the hostile one raised no other's.
        for id in ["orders".to_owned(), format!("new{reopen}")] {
            assert!(stored_epoch(&b, &id) >> 20 < 16, "{id}");
        }
    }
    b.store
        .surface_delete(Caller::Person, input("edge", None))
        .expect("the hostile surface's own dismissal");
    b.store
        .surface_upsert(Caller::Person, upsert("edge"))
        .expect("its redraw");
}

/// Review 3: a tombstone of a surface this store never held is taken (there
/// is nothing to do) even when the store is full; a live definition of a
/// new one waits for a free place.
#[test]
fn a_tombstone_of_an_unknown_surface_is_taken_by_a_full_store() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    for i in 0..LIMITS.max_surfaces {
        store
            .surface_upsert(Caller::Person, upsert(&format!("s{i:02}")))
            .expect("create");
    }
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "elsewhere".to_owned(),
            remote: Remote::Surface {
                epoch: 5,
                definition_rev: 2,
                title: None,
                definition: None,
            },
        }),
        Receipt::Applied
    );
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "elsewhere".to_owned(),
            remote: Remote::Surface {
                epoch: 5,
                definition_rev: 3,
                title: None,
                definition: Some(definition_text(&upsert("x").components)),
            },
        }),
        Receipt::Deferred
    );
}

/// Review 5: a replica that hands a JSON column already parsed (an object,
/// not its text) still delivers a live definition.
#[test]
fn a_definition_parsed_by_the_replica_is_adopted_live() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let b = device(&hub, "dev-b", &clock, false, false);
    let components = upsert("x").components;
    hub.put(
        "a2ui_surfaces",
        object(json!({
            "id": "ana:parsed",
            "owner_actor": OWNER,
            "surface_id": "parsed",
            "epoch": 1 << 20,
            "definition_rev": 1,
            "title": "Parsed",
            "definition": {"catalog_id": keeper_a2ui_api::CATALOG_ID, "components": components},
            "updated_at_ms": T0,
            "author_actor": OWNER,
            "author_client": "dev-c",
        })),
    );
    b.replica.sync_now();
    b.sync.pull().expect("pull");
    let snapshot = b
        .store
        .state_snapshot(Caller::Person, input("parsed", None))
        .expect("adopted live");
    assert_eq!(snapshot.components, components);
    assert_eq!(snapshot.title.as_deref(), Some("Parsed"));
}

/// A policy whose wire reach a test flips.
fn flipping(reach: &Arc<AtomicBool>) -> PolicyFn {
    let reach = Arc::clone(reach);
    Arc::new(move || SyncPolicy {
        sync_actions: false,
        wire_reach: reach.load(Ordering::SeqCst),
    })
}

/// The replica's definition row of `id`.
fn definition_row(hub: &Hub, id: &str) -> Map<String, Value> {
    hub.rows("a2ui_surfaces")
        .into_iter()
        .find(|row| row["surface_id"] == json!(id))
        .expect("a definition row")
}

fn surface_rows(hub: &Hub, table: &str, id: &str) -> usize {
    hub.rows(table)
        .iter()
        .filter(|row| row["surface_id"] == json!(id))
        .count()
}

/// Review 12: the policy is read at every decision. An agent's surface
/// replicates while the wire reaches the target; once it does not, the next
/// write withdraws it: the replica's definition row becomes a tombstone,
/// this device's state rows go, and no new delta appears. The device keeps
/// its own copy; the other device's goes.
#[test]
fn an_agents_surface_is_withdrawn_when_the_wire_stops_reaching() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let reach = Arc::new(AtomicBool::new(true));
    let a = device_with(&hub, "dev-a", &clock, flipping(&reach));
    let b = device(&hub, "dev-b", &clock, false, false);
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    a.store
        .state_patch(
            Caller::Agent,
            patch("agents", Some(&token), "/state/title", json!("one")),
        )
        .expect("patch");
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("agents"), json!({"title": "one"}));
    assert!(!definition_row(&hub, "agents")["definition"].is_null());

    reach.store(false, Ordering::SeqCst);
    a.store
        .state_patch(
            Caller::Agent,
            patch("agents", Some(&token), "/state/title", json!("two")),
        )
        .expect("patch");
    settle(&clock, &[&a, &b]);
    let tombstone = definition_row(&hub, "agents");
    assert!(tombstone["definition"].is_null(), "{tombstone:?}");
    assert!(tombstone["title"].is_null());
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "agents"), 0);
    assert_eq!(surface_rows(&hub, "a2ui_snapshots", "agents"), 0);
    assert_eq!(
        a.state("agents"),
        json!({"title": "two"}),
        "A keeps its own"
    );
    assert_eq!(
        b.store
            .state_get(Caller::Person, get("agents"))
            .expect_err("withdrawn")
            .reason(),
        Some(reason::UNKNOWN_SURFACE)
    );

    // Once: later writes send nothing of it.
    let version = tombstone["_sync_version"].clone();
    a.store
        .state_patch(
            Caller::Agent,
            patch("agents", Some(&token), "/state/title", json!("three")),
        )
        .expect("patch");
    settle(&clock, &[&a, &b]);
    assert_eq!(definition_row(&hub, "agents")["_sync_version"], version);
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "agents"), 0);
    assert_eq!(a.state("agents"), json!({"title": "three"}));
}

/// Review 12: a person's surface that replicated, then is patched by an
/// agent while the wire does not reach the target, is tombstoned once; the
/// other device's copy goes, this device keeps its own.
#[test]
fn a_persons_surface_an_agent_patches_is_withdrawn_once() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    let mut created = upsert("touched");
    created.state = Some(object(json!({"title": "person"})));
    let token = a
        .store
        .surface_upsert(Caller::Person, created)
        .expect("create")
        .owner_token
        .expect("token");
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("touched"), json!({"title": "person"}));

    a.store
        .state_patch(
            Caller::Agent,
            patch("touched", Some(&token), "/state/title", json!("agent")),
        )
        .expect("agent patch");
    settle(&clock, &[&a, &b]);
    let tombstone = definition_row(&hub, "touched");
    assert!(tombstone["definition"].is_null(), "{tombstone:?}");
    assert_eq!(surface_rows(&hub, "a2ui_snapshots", "touched"), 0);
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "touched"), 0);
    assert!(b.store.state_get(Caller::Person, get("touched")).is_err());
    assert_eq!(a.state("touched"), json!({"title": "agent"}));

    let version = tombstone["_sync_version"].clone();
    for value in ["again", "and again"] {
        a.store
            .state_patch(
                Caller::Person,
                patch("touched", None, "/state/title", json!(value)),
            )
            .expect("patch");
        settle(&clock, &[&a, &b]);
    }
    assert_eq!(
        definition_row(&hub, "touched")["_sync_version"],
        version,
        "withdrawn once"
    );
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "touched"), 0);
}

/// Review 13: `run` writes every row still waiting as it ends, whatever
/// its window: the clock never moves, so only that last write sends them.
/// (Review 2, finding 5: no sleep; `run` ends whether or not it was
/// following the replica when it closed.)
#[test]
fn the_run_loop_writes_what_waits_as_it_ends() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    a.replica.set_online(false);
    let task = runtime.spawn(a.sync.clone().run());
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    assert_eq!(a.replica.outbox_len(), 0, "the window is still open");
    a.replica.close();
    runtime
        .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(10), task).await })
        .expect("run ends")
        .expect("run");
    assert_eq!(a.replica.outbox_len(), 1);
    assert_eq!(a.rows("a2ui_surfaces").len(), 1);
}

/// Review 14a: a dismissal on A, and an agent's delete on A, reach B's live
/// copy: it answers unknown, and B's watcher gets exactly one
/// `deleteSurface` at the next revision.
#[test]
fn a_remote_dismissal_or_delete_reaches_a_live_copy() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    settle(&clock, &[&a, &b]);
    assert!(b.store.state_get(Caller::Person, get("agents")).is_ok());

    for (id, caller, token) in [
        ("orders", Caller::Person, None),
        ("agents", Caller::Agent, Some(token.as_str())),
    ] {
        let revision = b.revision(id);
        let mut rx = b.watch();
        drain(&mut rx);
        a.store
            .surface_delete(caller, input(id, token))
            .expect("delete");
        settle(&clock, &[&a, &b]);
        assert_eq!(
            b.store
                .state_get(Caller::Person, get(id))
                .expect_err("gone")
                .reason(),
            Some(reason::UNKNOWN_SURFACE),
            "{id}"
        );
        let batches = drain(&mut rx);
        assert_eq!(batches.len(), 1, "{id}: {batches:?}");
        assert!(is_delete(&batches[0], id), "{batches:?}");
        assert_eq!(batches[0].revision, revision + 1);
    }
}

/// Review 14b: a definition replaced over the same document on A reaches B
/// as one batch of new components; B's `/state` (both devices' writes) is
/// untouched and no batch replaces it whole.
#[test]
fn a_remote_definition_replace_keeps_the_state() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    a.store
        .state_patch(Caller::Person, patch("orders", None, "/state/a", json!(1)))
        .expect("patch on A");
    b.store
        .state_patch(Caller::Person, patch("orders", None, "/state/b", json!(2)))
        .expect("patch on B");
    settle(&clock, &[&a, &b]);
    let state = b.state("orders");
    assert_eq!(state, json!({"title": "x", "a": 1, "b": 2}));
    assert_eq!(a.state("orders"), state);
    let epoch = stored_epoch(&b, "orders");
    let mut rx = b.watch();
    drain(&mut rx);

    let replaced = redrawn("orders");
    let components = replaced.components.clone();
    let out = a
        .store
        .surface_upsert(Caller::Person, replaced)
        .expect("replace");
    assert!(!out.created);
    settle(&clock, &[&a, &b]);

    let snapshot = b
        .store
        .state_snapshot(Caller::Person, input("orders", None))
        .expect("snapshot");
    assert_eq!(snapshot.components, components);
    assert_eq!(snapshot.title.as_deref(), Some("Redrawn"));
    assert_eq!(b.state("orders"), state);
    assert_eq!(stored_epoch(&b, "orders"), epoch, "the same document");
    let batches = drain(&mut rx);
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert!(batches[0]
        .messages
        .iter()
        .any(|m| matches!(m, A2uiMessage::UpdateComponents { .. })));
    assert!(!batches[0].messages.iter().any(|m| matches!(
        m,
        A2uiMessage::UpdateDataModel { update_data_model, .. } if update_data_model.path == "/state"
    )));
}

/// Review 14d: an eviction is this device's alone: A evicts a surface B
/// holds to make room, and B keeps it live, as the replica keeps its
/// definition.
#[test]
fn an_eviction_is_not_replicated() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "victim", json!({"title": "kept"}));
    for i in 1..LIMITS.max_surfaces {
        clock.advance(1);
        a.store
            .surface_upsert(Caller::Person, upsert(&format!("s{i:02}")))
            .expect("create");
    }
    settle(&clock, &[&a, &b]);
    clock.advance(LIMITS.surface_idle_ttl_ms);
    a.store
        .surface_upsert(Caller::Person, upsert("one_more"))
        .expect("evicts the oldest idle");
    assert!(a.store.state_get(Caller::Person, get("victim")).is_err());
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("victim"), json!({"title": "kept"}));
    assert!(!definition_row(&hub, "victim")["definition"].is_null());
}

/// The rows `a2ui.db` holds in `surface`.
fn stored_count(device: &Device) -> u64 {
    let n: i64 = Connection::open(device.dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .query_row("SELECT COUNT(*) FROM surface", [], |r| r.get(0))
        .expect("count");
    u64::try_from(n).expect("n")
}

/// Review 14e: an arrival never evicts: B at `a2uiMaxSurfaces` takes A's
/// new surface only once it has room.
#[test]
fn an_arrival_waits_for_room_in_a_full_store() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    // B's own surfaces, an agent's on a target the wire does not reach:
    // they stay on B.
    let mut tokens = Vec::new();
    for i in 0..LIMITS.max_surfaces {
        tokens.push(
            b.store
                .surface_upsert(Caller::Agent, upsert(&format!("b{i:02}")))
                .expect("create")
                .owner_token
                .expect("token"),
        );
    }
    clock.advance(LIMITS.surface_idle_ttl_ms);
    let mut created = upsert("fresh");
    created.state = Some(object(json!({"title": "from a"})));
    a.store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    settle(&clock, &[&a, &b]);
    assert_eq!(stored_count(&b), LIMITS.max_surfaces);
    assert!(b.store.state_get(Caller::Person, get("fresh")).is_err());
    for i in 0..LIMITS.max_surfaces {
        let id = format!("b{i:02}");
        assert!(b.store.state_get(Caller::Person, get(&id)).is_ok(), "{id}");
    }

    b.store
        .surface_delete(Caller::Agent, input("b00", Some(&tokens[0])))
        .expect("delete");
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("fresh"), json!({"title": "from a"}));
    assert_eq!(stored_count(&b), LIMITS.max_surfaces);
}

/// Review 14f: the replicated action log keeps `a2uiMaxRetainedActions`
/// rows of a surface, as the store's own log does.
#[test]
fn the_replicated_action_log_is_trimmed() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, true, false);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    let max = u32::try_from(LIMITS.max_retained_actions).expect("max");
    for i in 0..max - 10 {
        a.store.action_emit(emit("orders", &ulid(i))).expect("emit");
    }
    settle(&clock, &[&a]);
    for i in max - 10..max + 15 {
        a.store.action_emit(emit("orders", &ulid(i))).expect("emit");
    }
    settle(&clock, &[&a]);
    let rows = hub.rows("a2ui_actions");
    assert_eq!(
        u64::try_from(rows.len()).expect("n"),
        LIMITS.max_retained_actions
    );
    assert!(rows.iter().all(|row| row["surface_id"] == json!("orders")));
    let kept: BTreeSet<String> = rows
        .iter()
        .map(|row| row["action_id"].as_str().expect("id").to_owned())
        .collect();
    assert!(!kept.contains(&ulid(0)), "the oldest went");
    assert!(kept.contains(&ulid(max + 14)), "the newest stayed");
}

// ---- Review 2 (Neon) ------------------------------------------------------

const PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);

/// A store over a [`Flaky`] replica of the hub, with `policy`.
fn flaky_store(
    hub: &Hub,
    client: &str,
    clock: &Arc<ManualClock>,
) -> (
    tempfile::TempDir,
    Arc<HubReplica>,
    Arc<Flaky>,
    Arc<Store>,
    SyncularBackend,
) {
    let inner = hub.replica(client);
    let flaky = Arc::new(Flaky::over(inner.clone()));
    let dir = tempfile::tempdir().expect("dir");
    let (store, sync) = composed(
        dir.path(),
        clock,
        SyncLink {
            source: source(client, flaky.clone()),
            policy: fixed(false, false),
        },
    );
    (dir, inner, flaky, store, sync)
}

/// Make the next write wait: answers what tells that it waits and what
/// releases it.
fn hold(flaky: &Flaky) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *flaky.entered.lock().expect("entered") = Some(entered_tx);
    *flaky.release.lock().expect("release") = Some(release_rx);
    flaky.hold.store(true, Ordering::SeqCst);
    (entered_rx, release_tx)
}

/// Run `write` on its own thread: whether it answered within
/// [`PATIENCE`], and with success.
fn answers_in_time(write: impl FnOnce() -> bool + Send + 'static) -> Option<bool> {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(write());
    });
    done_rx.recv_timeout(PATIENCE).ok()
}

/// Review 2 (Neon), finding 2: a write the replica keeps waiting (its owner
/// thread busy with a sync round) holds no store write up; when the held
/// write fails, its rows come back only where nothing newer replaced them,
/// so the next window writes the newer definition and the old snapshot.
#[test]
fn a_store_write_completes_while_a_flush_is_blocked() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let (_dir, inner, flaky, store, sync) = flaky_store(&hub, "dev-a", &clock);
    let mut created = upsert("orders");
    created.state = Some(object(json!({"title": "one"})));
    store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    clock.advance(LIMITS.coalesce_window_ms);
    let (entered, release) = hold(&flaky);
    flaky.fail.store(true, Ordering::SeqCst);
    let flushing = {
        let sync = sync.clone();
        let now = clock.now_ms();
        std::thread::spawn(move || sync.flush(now))
    };
    entered.recv_timeout(PATIENCE).expect("the write waits");
    let answered = {
        let store = Arc::clone(&store);
        answers_in_time(move || {
            store
                .surface_upsert(Caller::Person, redrawn("orders"))
                .is_ok()
        })
    };
    release.send(()).expect("release");
    assert_eq!(answered, Some(true), "a store write waited for the replica");
    assert!(
        flushing.join().expect("the flush thread").is_err(),
        "the held write failed"
    );
    flaky.hold.store(false, Ordering::SeqCst);
    flaky.fail.store(false, Ordering::SeqCst);
    clock.advance(LIMITS.coalesce_window_ms);
    assert_eq!(sync.flush(clock.now_ms()).expect("flush"), 1);
    inner.sync_now();
    assert_eq!(definition_row(&hub, "orders")["title"], json!("Redrawn"));
    assert_eq!(surface_rows(&hub, "a2ui_snapshots", "orders"), 1);
}

/// Review 2 (Neon), finding 2: what a commit deletes while a write of the
/// same rows is held is deleted once that write lands: a dismissal during
/// the create's write leaves no state row of the old document behind.
#[test]
fn rows_in_flight_are_deleted_by_what_follows() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let (_dir, inner, flaky, store, sync) = flaky_store(&hub, "dev-a", &clock);
    let mut created = upsert("orders");
    created.state = Some(object(json!({"title": "one"})));
    store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    store
        .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(1)))
        .expect("patch");
    clock.advance(LIMITS.coalesce_window_ms);
    let (entered, release) = hold(&flaky);
    let flushing = {
        let sync = sync.clone();
        let now = clock.now_ms();
        std::thread::spawn(move || sync.flush(now))
    };
    entered.recv_timeout(PATIENCE).expect("the write waits");
    let answered = {
        let store = Arc::clone(&store);
        answers_in_time(move || {
            store
                .surface_delete(Caller::Person, input("orders", None))
                .is_ok()
        })
    };
    release.send(()).expect("release");
    assert_eq!(answered, Some(true), "a dismissal waited for the replica");
    assert_eq!(
        flushing.join().expect("the flush thread").expect("flush"),
        1
    );
    flaky.hold.store(false, Ordering::SeqCst);
    clock.advance(LIMITS.coalesce_window_ms);
    sync.flush(clock.now_ms()).expect("flush");
    inner.sync_now();
    assert!(definition_row(&hub, "orders")["definition"].is_null());
    assert_eq!(surface_rows(&hub, "a2ui_snapshots", "orders"), 0);
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "orders"), 0);
}

fn by_client(hub: &Hub, table: &str, client: &str) -> usize {
    hub.rows(table)
        .iter()
        .filter(|row| row["author_client"] == json!(client))
        .count()
}

/// Review 2 (Neon), finding 3: a restart uploads nothing that arrived from
/// another device, its deltas the writer compacted away included.
#[test]
fn a_restart_never_uploads_what_arrived() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "one"}));
    for i in 0..5 {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(i)))
            .expect("patch");
    }
    settle(&clock, &[&a, &b]);
    // A compacts: its snapshot replaces its deltas, which it deletes.
    for i in 0..LIMITS.compact_after_deltas {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/m", json!(i)))
            .expect("patch");
    }
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("orders"), a.state("orders"));
    b.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert_eq!(
        (
            by_client(&hub, "a2ui_snapshots", "dev-b"),
            by_client(&hub, "a2ui_deltas", "dev-b")
        ),
        (0, 0),
        "B wrote nothing of its own"
    );
    assert_eq!(b.state("orders"), a.state("orders"));
}

/// Review 2 (Neon), finding 3: a restart under a newer tombstone the replica
/// already holds writes nothing of the old document.
#[test]
fn a_restart_uploads_nothing_under_a_newer_tombstone() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "one"}));
    b.replica.set_online(false);
    b.store
        .state_patch(Caller::Person, patch("orders", None, "/state/b", json!(1)))
        .expect("patch on B");
    a.store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismiss on A");
    settle(&clock, &[&a]);
    b.replica.set_online(true);
    b.replica.sync_now();
    // B's queue is lost; a2ui.db holds its patch.
    b.reopen(&clock);
    clock.advance(LIMITS.coalesce_window_ms);
    assert_eq!(b.flush(&clock), 0, "nothing of the old document is written");
    settle(&clock, &[&a, &b]);
    assert!(b.store.state_get(Caller::Person, get("orders")).is_err());
}

/// The deltas `a2ui.db` holds for `id`.
fn stored_deltas(device: &Device, id: &str) -> usize {
    let n: i64 = Connection::open(device.dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .query_row(
            "SELECT COUNT(*) FROM delta WHERE surface_id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("count");
    usize::try_from(n).expect("n")
}

/// Review 2 (Neon), finding 12: a compaction whose rows were lost (the
/// process ended inside the window) is repaired at the next start: the own
/// snapshot is written and the own deltas it covers are deleted.
#[test]
fn a_restart_after_a_lost_compaction_deletes_the_covered_deltas() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    settle(&clock, &[&a]);
    for i in 0..3 {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(i)))
            .expect("patch");
    }
    settle(&clock, &[&a]);
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "orders"), 3);
    a.replica.set_online(false);
    for i in 0..LIMITS.compact_after_deltas {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/m", json!(i)))
            .expect("patch");
    }
    a.reopen(&clock);
    a.replica.set_online(true);
    settle(&clock, &[&a]);
    assert_eq!(
        surface_rows(&hub, "a2ui_deltas", "orders"),
        stored_deltas(&a, "orders"),
        "the replica holds the deltas a2ui.db holds, no covered one"
    );
}

fn surface_row(id: &str, epoch: u64, title: Value, definition: Value) -> Map<String, Value> {
    object(json!({
        "id": format!("{OWNER}:{id}"),
        "owner_actor": OWNER,
        "surface_id": id,
        "epoch": epoch,
        "definition_rev": 1,
        "title": title,
        "definition": definition,
        "updated_at_ms": T0,
        "author_actor": OWNER,
        "author_client": "dev-c",
    }))
}

/// Review 2 (Neon), finding 4: a tombstone that keeps a title is refused
/// (a definition row's title goes with its definition), as is a definition
/// past `a2uiBatchMaxBytes`; neither changes what the store holds.
#[test]
fn a_tombstone_with_a_title_is_refused() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"n": 1}));
    let epoch = definition_row(&hub, "orders")["epoch"]
        .as_u64()
        .expect("epoch");
    hub.put(
        "a2ui_surfaces",
        surface_row("orders", epoch + (1 << 20), json!("still"), Value::Null),
    );
    let text = "a".repeat(usize::try_from(LIMITS.batch_max_bytes).expect("n"));
    hub.put(
        "a2ui_surfaces",
        surface_row(
            "big",
            1 << 20,
            Value::Null,
            json!(json!({
                "catalog_id": keeper_a2ui_api::CATALOG_ID,
                "components": [{"id": "root", "component": "Text", "text": text}],
            })
            .to_string()),
        ),
    );
    b.replica.sync_now();
    let revision = b.revision("orders");
    b.sync.pull().expect("pull");
    b.sync.pull().expect("again");
    assert_eq!(b.state("orders"), json!({"n": 1}));
    assert_eq!(b.revision("orders"), revision);
    assert!(b.store.state_get(Caller::Person, get("big")).is_err());
}

/// Review 2 (Neon), finding 8: a definition row whose id is not its
/// surface's, and any row another actor wrote, are refused.
#[test]
fn rows_another_actor_or_id_wrote_are_refused() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"n": 1}));
    let definition = json!(definition_text(&upsert("x").components));
    let mut mismatched = surface_row("mismatched", 1 << 20, Value::Null, definition.clone());
    mismatched.insert("id".to_owned(), json!(format!("{OWNER}:elsewhere")));
    let mut forged = surface_row("forged", 1 << 20, Value::Null, definition);
    forged.insert("author_actor".to_owned(), json!("eve"));
    hub.put("a2ui_surfaces", mismatched);
    hub.put("a2ui_surfaces", forged);
    let epoch = definition_row(&hub, "orders")["epoch"]
        .as_u64()
        .expect("epoch");
    let doc = LoroDoc::new();
    doc.get_map("state").insert("m", 2).expect("insert");
    let bytes = [
        CODEC_HEADER,
        &doc.export(loro::ExportMode::Snapshot).expect("export"),
    ]
    .concat();
    let mut delta = state_row("ana:orders:forged", epoch, &bytes);
    delta.insert("author_actor".to_owned(), json!("eve"));
    hub.put("a2ui_deltas", delta);
    b.replica.sync_now();
    b.sync.pull().expect("pull");
    for id in ["mismatched", "elsewhere", "forged"] {
        assert!(b.store.state_get(Caller::Person, get(id)).is_err(), "{id}");
    }
    assert_eq!(b.state("orders"), json!({"n": 1}));
}

/// Review 2 (Neon), finding 5: `run` ends at once on a replica closed
/// before it began to follow it, and writes what waits as it ends.
#[test]
fn run_ends_when_the_replica_closed_before_it_started() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    a.replica.set_online(false);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    a.replica.close();
    let ended =
        runtime.block_on(async { tokio::time::timeout(PATIENCE, a.sync.clone().run()).await });
    assert!(ended.is_ok(), "run followed a closed replica forever");
    assert_eq!(a.replica.outbox_len(), 1);
}

/// Review 2 (Neon), finding 5: a closed replica refuses `run`'s last write
/// (the real one stops taking writes when it closes): `run` still ends, and
/// the rows wait, for the next start's catch-up.
#[test]
fn the_last_write_keeps_its_rows_when_the_replica_is_closed() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let (_dir, inner, flaky, store, sync) = flaky_store(&hub, "dev-a", &clock);
    store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    flaky.closed.store(true, Ordering::SeqCst);
    inner.close();
    let ended =
        runtime.block_on(async { tokio::time::timeout(PATIENCE, sync.clone().run()).await });
    assert!(ended.is_ok(), "run ends");
    assert_eq!(inner.outbox_len(), 0);
    assert!(sync.next_flush_ms().is_some(), "the rows wait");
}

/// Review 2 (Neon), finding 6: a dismissal or a delete elsewhere drops a
/// surface this device only adopted (it holds no token of it), instead of
/// keeping a dismissed copy that fills its store; the writer keeps its own
/// dismissed surface (its token and action log).
#[test]
fn a_remote_delete_drops_an_adopted_copy() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    settle(&clock, &[&a, &b]);
    assert_eq!(stored_count(&b), 2);
    a.store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismiss");
    a.store
        .surface_delete(Caller::Agent, input("agents", Some(&token)))
        .expect("delete");
    settle(&clock, &[&a, &b]);
    assert_eq!(stored_count(&b), 0, "B keeps nothing of either");
    assert_eq!(stored_count(&a), 1, "A keeps its dismissed surface");
}

/// Review 2 (Neon), finding 6: a store full of idle dismissed surfaces makes
/// room for an arrival by evicting the oldest of them.
#[test]
fn an_arrival_evicts_an_idle_dismissed_surface() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    for i in 0..LIMITS.max_surfaces {
        let id = format!("b{i:02}");
        b.store
            .surface_upsert(Caller::Person, upsert(&id))
            .expect("create");
        b.store
            .surface_delete(Caller::Person, input(&id, None))
            .expect("dismiss");
    }
    settle(&clock, &[&a, &b]);
    assert_eq!(stored_count(&b), LIMITS.max_surfaces);
    clock.advance(LIMITS.surface_idle_ttl_ms);
    let mut created = upsert("fresh");
    created.state = Some(object(json!({"title": "from a"})));
    a.store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("fresh"), json!({"title": "from a"}));
    assert_eq!(stored_count(&b), LIMITS.max_surfaces);
}

/// Review 2 (Neon), finding 7: a newer definition taken from the replica
/// drops this device's own older one still waiting for its window, so the
/// window does not write it over the newer.
#[test]
fn an_arrival_drops_a_stale_queued_definition() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "x"}));
    a.replica.set_online(false);
    a.store
        .surface_upsert(Caller::Person, redrawn("orders"))
        .expect("replace on A");
    b.store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismiss on B");
    b.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("redraw on B");
    settle(&clock, &[&b]);
    let newer = definition_row(&hub, "orders")["epoch"].clone();
    a.replica.set_online(true);
    a.replica.sync_now();
    a.sync.pull().expect("pull");
    clock.advance(LIMITS.coalesce_window_ms);
    a.flush(&clock);
    a.replica.sync_now();
    assert_eq!(definition_row(&hub, "orders")["epoch"], newer);
    settle(&clock, &[&a, &b]);
    assert_eq!(a.stored_definition("orders"), b.stored_definition("orders"));
}

/// Review 2 (Neon), finding 9: an agent's delete outlives a replace another
/// device made offline over the old document: neither device brings the
/// surface back, and the domain ends on the tombstone.
#[test]
fn an_agent_delete_outlives_a_stale_offline_replace() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, false);
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    settle(&clock, &[&a, &b]);
    assert!(b.store.state_get(Caller::Person, get("agents")).is_ok());
    b.replica.set_online(false);
    b.store
        .surface_upsert(Caller::Person, redrawn("agents"))
        .expect("replace on B");
    let mut again = redrawn("agents");
    again.title = Some("Again".to_owned());
    b.store
        .surface_upsert(Caller::Person, again)
        .expect("replace on B again");
    a.store
        .surface_delete(Caller::Agent, input("agents", Some(&token)))
        .expect("agent delete on A");
    settle(&clock, &[&a]);
    b.replica.set_online(true);
    settle(&clock, &[&a, &b]);
    settle(&clock, &[&a, &b]);
    for device in [&a, &b] {
        assert!(
            device
                .store
                .state_get(Caller::Person, get("agents"))
                .is_err(),
            "{} brought it back",
            device.client
        );
    }
    assert!(definition_row(&hub, "agents")["definition"].is_null());
}

/// Review 2 (Neon), finding 10: the policy (the device's settings) is never
/// read inside a store write; a flush or a pull reads it.
#[test]
fn the_policy_is_read_outside_the_store_writes() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let reads = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let policy: PolicyFn = {
        let reads = Arc::clone(&reads);
        Arc::new(move || {
            reads.fetch_add(1, Ordering::SeqCst);
            SyncPolicy::default()
        })
    };
    let a = device_with(&hub, "dev-a", &clock, policy);
    let before = reads.load(Ordering::SeqCst);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    for i in 0..10 {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(i)))
            .expect("patch");
    }
    assert_eq!(
        reads.load(Ordering::SeqCst),
        before,
        "a store write read the settings"
    );
    settle(&clock, &[&a]);
    assert!(reads.load(Ordering::SeqCst) > before);
    assert_eq!(surface_rows(&hub, "a2ui_surfaces", "orders"), 1);
}

/// Review 2 (Neon), finding 6: a copy dropped under a tombstone of its own
/// document (a withdrawal's) takes this device's state rows of it out of
/// the domain too.
#[test]
fn a_dropped_copy_leaves_no_rows_of_its_own() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let reach = Arc::new(AtomicBool::new(true));
    let a = device_with(&hub, "dev-a", &clock, flipping(&reach));
    let b = device(&hub, "dev-b", &clock, false, false);
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    settle(&clock, &[&a, &b]);
    b.store
        .state_patch(Caller::Person, patch("agents", None, "/state/b", json!(1)))
        .expect("patch on B");
    settle(&clock, &[&a, &b]);
    assert_eq!(by_client(&hub, "a2ui_deltas", "dev-b"), 1);
    reach.store(false, Ordering::SeqCst);
    a.store
        .state_patch(
            Caller::Agent,
            patch("agents", Some(&token), "/state/a", json!(2)),
        )
        .expect("patch on A");
    settle(&clock, &[&a, &b]);
    assert!(b.store.state_get(Caller::Person, get("agents")).is_err());
    assert_eq!(stored_count(&b), 0);
    assert_eq!(surface_rows(&hub, "a2ui_deltas", "agents"), 0);
}

/// Review 2 (Neon), finding 9: an agent's delete whose tombstone was lost
/// (the process ended inside the window) is not undone by the replica's
/// older definition at the next start: the floor it left answers it with
/// the tombstone, and the other device drops its copy.
#[test]
fn a_lost_delete_tombstone_is_written_at_the_next_start() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, false);
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create")
        .owner_token
        .expect("token");
    settle(&clock, &[&a, &b]);
    a.replica.set_online(false);
    a.store
        .surface_delete(Caller::Agent, input("agents", Some(&token)))
        .expect("agent delete");
    a.reopen(&clock);
    a.replica.set_online(true);
    settle(&clock, &[&a, &b]);
    for device in [&a, &b] {
        assert!(
            device
                .store
                .state_get(Caller::Person, get("agents"))
                .is_err(),
            "{} holds it",
            device.client
        );
    }
    assert!(definition_row(&hub, "agents")["definition"].is_null());
}

// ---- Review 3 (Neon) ------------------------------------------------------

/// Review 3 (Neon), finding 1: a write the replica holds and then refuses
/// never gives back a definition row a replica's greater one replaced while
/// it was held: the next window writes nothing over the newer redraw or
/// tombstone.
#[test]
fn a_failed_held_write_never_restores_a_superseded_definition() {
    for redraw in [true, false] {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, false, false);
        let (_dir, inner, flaky, store, sync) = flaky_store(&hub, "dev-b", &clock);
        a.store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create on A");
        settle(&clock, &[&a]);
        inner.sync_now();
        sync.pull().expect("adopt on B");
        assert!(store.state_get(Caller::Person, get("orders")).is_ok());
        // B replaces the definition (same document); its row waits.
        store
            .surface_upsert(Caller::Person, redrawn("orders"))
            .expect("replace on B");
        clock.advance(LIMITS.coalesce_window_ms);
        let (entered, release) = hold(&flaky);
        flaky.fail.store(true, Ordering::SeqCst);
        let flushing = {
            let sync = sync.clone();
            let now = clock.now_ms();
            std::thread::spawn(move || sync.flush(now))
        };
        entered.recv_timeout(PATIENCE).expect("the write waits");
        // Meanwhile A dismisses (a tombstone over a new document) and, in
        // one run, draws it again; B takes that while its write is held.
        a.store
            .surface_delete(Caller::Person, input("orders", None))
            .expect("dismiss on A");
        if redraw {
            a.store
                .surface_upsert(Caller::Person, upsert("orders"))
                .expect("redraw on A");
        }
        settle(&clock, &[&a]);
        let newer = definition_row(&hub, "orders");
        inner.sync_now();
        sync.pull().expect("pull on B");
        release.send(()).expect("release");
        assert!(
            flushing.join().expect("the flush thread").is_err(),
            "the held write failed"
        );
        flaky.hold.store(false, Ordering::SeqCst);
        flaky.fail.store(false, Ordering::SeqCst);
        clock.advance(LIMITS.coalesce_window_ms);
        sync.flush(clock.now_ms()).expect("flush");
        inner.sync_now();
        let now = definition_row(&hub, "orders");
        for column in ["epoch", "definition_rev", "definition", "author_client"] {
            assert_eq!(now[column], newer[column], "redraw {redraw}: {column}");
        }
    }
}

/// Review 3 (Neon), finding 2: a restart's catch-up ignores a definition
/// row whose shape `found` refuses (another actor's, or one numbered past
/// what a store takes): it never suppresses this device's own upload.
#[test]
fn a_restart_uploads_under_a_refused_definition_row() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    for id in ["orders", "notes"] {
        let mut created = upsert(id);
        created.state = Some(object(json!({"title": id})));
        a.store
            .surface_upsert(Caller::Person, created)
            .expect("create");
    }
    // Nothing was written yet; the replica takes two hostile rows over the
    // surfaces' definition ids.
    let mut forged = surface_row("orders", REMOTE_MAX, Value::Null, Value::Null);
    forged.insert("author_actor".to_owned(), json!("eve"));
    hub.put("a2ui_surfaces", forged);
    hub.put(
        "a2ui_surfaces",
        surface_row("notes", REMOTE_MAX + 1, Value::Null, Value::Null),
    );
    a.replica.sync_now();
    // The queue is lost; a2ui.db holds both surfaces.
    a.reopen(&clock);
    settle(&clock, &[&a]);
    for id in ["orders", "notes"] {
        let row = definition_row(&hub, id);
        assert_eq!(row["author_client"], json!("dev-a"), "{id}: {row:?}");
        assert_eq!(row["author_actor"], json!(OWNER), "{id}");
        assert!(row["definition"].is_string(), "{id}");
    }
    assert_eq!(by_client(&hub, "a2ui_snapshots", "dev-a"), 2);
}

/// Review 3 (Neon), finding 3: a compaction an arrival triggers folds this
/// device's own unsent edit into its snapshot; a restart before the window
/// closed still sends it (the snapshot is this device's, not the replica's).
#[test]
fn a_restart_sends_an_own_edit_an_arrival_compacted() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "one"}));
    b.store
        .state_patch(Caller::Person, patch("orders", None, "/state/b", json!(1)))
        .expect("patch on B");
    // A's patches arrive at B, one at a time, until B compacts; B's own
    // edit is never flushed.
    for i in 0..LIMITS.compact_after_deltas + 2 {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(i)))
            .expect("patch on A");
        clock.advance(LIMITS.coalesce_window_ms);
        a.flush(&clock);
        a.replica.sync_now();
        b.replica.sync_now();
        b.sync.pull().expect("pull on B");
    }
    assert_eq!(by_client(&hub, "a2ui_deltas", "dev-b"), 0, "not sent yet");
    assert_eq!(b.state("orders")["b"], json!(1));
    b.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert_eq!(a.state("orders")["b"], json!(1), "B's edit reached A");
    assert_eq!(a.state("orders"), b.state("orders"));
}

/// Review 3 (Neon), finding 4: a refused row's surface id is logged only
/// when it is well formed (E02.1's log hygiene).
#[test]
fn a_refused_rows_surface_id_is_logged_only_when_well_formed() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let definition = json!(definition_text(&upsert("x").components));
    let mut forged = surface_row("Sneaky Name!", 1 << 20, Value::Null, definition);
    forged.insert("author_actor".to_owned(), json!("eve"));
    hub.put("a2ui_surfaces", forged);
    a.replica.sync_now();
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        a.sync.pull().expect("pull");
        let all = warnings.take().join("\n");
        assert!(all.contains("<invalid>"), "{all}");
        assert!(!all.contains("Sneaky"), "{all}");
    });
}

/// Review 3 (Neon), finding 5: an agent's delete of a surface that never
/// left this device writes no tombstone into the domain, even after a
/// restart: another device's surface of the same id stays.
#[test]
fn a_local_only_delete_never_tombstones_the_domain() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    let token = a
        .store
        .surface_upsert(Caller::Agent, upsert("agents"))
        .expect("agent create on A")
        .owner_token
        .expect("token");
    a.store
        .surface_delete(Caller::Agent, input("agents", Some(&token)))
        .expect("agent delete on A");
    settle(&clock, &[&a]);
    assert_eq!(surface_rows(&hub, "a2ui_surfaces", "agents"), 0);
    b.store
        .surface_upsert(Caller::Person, upsert("agents"))
        .expect("create on B");
    settle(&clock, &[&b]);
    a.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert!(b.store.state_get(Caller::Person, get("agents")).is_ok());
    let row = definition_row(&hub, "agents");
    assert_eq!(row["author_client"], json!("dev-b"));
    assert!(row["definition"].is_string());
}

/// Review 3 (Neon), finding 6: a tombstone of the same document (another
/// device's withdrawal) over a copy this device keeps dismissed takes this
/// device's state rows of that document out of the domain at once.
#[test]
fn a_same_epoch_tombstone_takes_this_devices_state_rows() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut created = upsert("orders");
    created.state = Some(object(json!({"title": "one"})));
    a.store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    a.store
        .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(1)))
        .expect("patch");
    settle(&clock, &[&a]);
    assert!(
        by_client(&hub, "a2ui_snapshots", "dev-a") + by_client(&hub, "a2ui_deltas", "dev-a") > 0
    );
    let held = definition_row(&hub, "orders");
    let mut tombstone = surface_row(
        "orders",
        held["epoch"].as_u64().expect("epoch"),
        Value::Null,
        Value::Null,
    );
    tombstone.insert(
        "definition_rev".to_owned(),
        json!(held["definition_rev"].as_u64().expect("rev") + 1),
    );
    hub.put("a2ui_surfaces", tombstone);
    settle(&clock, &[&a]);
    assert_eq!(stored_count(&a), 1, "A keeps its dismissed surface");
    assert_eq!(
        (
            by_client(&hub, "a2ui_snapshots", "dev-a"),
            by_client(&hub, "a2ui_deltas", "dev-a")
        ),
        (0, 0)
    );
}

/// Each delta row's `created_at_ms`, by id.
fn created_at(hub: &Hub) -> std::collections::BTreeMap<String, Value> {
    hub.rows("a2ui_deltas")
        .into_iter()
        .map(|row| {
            (
                row["id"].as_str().expect("id").to_owned(),
                row["created_at_ms"].clone(),
            )
        })
        .collect()
}

/// keeper-hq E04.2: the server refuses a change of an existing row's
/// `created_at_ms` (`hq.created_at_changed`). A delta sent again (a fresh
/// replica's catch-up, before its first pull) carries the time it was
/// first written, kept in `a2ui.db` with the delta.
#[test]
fn a_delta_sent_again_keeps_its_created_at() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    for i in 0..2 {
        a.store
            .state_patch(Caller::Person, patch("orders", None, "/state/n", json!(i)))
            .expect("patch");
        clock.advance(1);
    }
    settle(&clock, &[&a]);
    let first = created_at(&hub);
    assert_eq!(first.len(), 2);
    clock.advance(60_000);
    // A replica file rebuilt: it holds nothing until its first pull, so the
    // catch-up sends every own delta again.
    a.replica = hub.replica("dev-a");
    a.reopen(&clock);
    clock.advance(LIMITS.coalesce_window_ms);
    assert_eq!(a.flush(&clock), 1, "the surface's rows were sent again");
    a.replica.sync_now();
    assert_eq!(created_at(&hub), first);
}

/// A definition text drawn from `catalog_id`, recording `digest` when given.
fn catalog_definition(
    catalog_id: &str,
    digest: Option<&str>,
    components: &[Map<String, Value>],
) -> String {
    let mut definition = json!({"catalog_id": catalog_id, "components": components});
    if let (Some(digest), Value::Object(fields)) = (digest, &mut definition) {
        fields.insert("catalog_digest".to_owned(), json!(digest));
    }
    definition.to_string()
}

/// A definition row of `id` at `epoch` and `definition_rev`, titled `T`.
fn arrive_definition(
    store: &Store,
    id: &str,
    epoch: u64,
    definition_rev: u64,
    text: String,
) -> Receipt {
    store.arrive(Arrival {
        surface_id: id.to_owned(),
        remote: Remote::Surface {
            epoch,
            definition_rev,
            title: Some("T".to_owned()),
            definition: Some(text),
        },
    })
}

/// The one batch the watch holds for `id`.
fn only_batch(rx: &mut crate::Watch, id: &str) -> A2uiBatchVm {
    let batches: Vec<A2uiBatchVm> = drain(rx)
        .into_iter()
        .filter(|batch| batch.surface_id == id)
        .collect();
    assert_eq!(batches.len(), 1, "{id}: {batches:?}");
    batches.into_iter().next().expect("one batch")
}

fn updates_components(batch: &A2uiBatchVm) -> bool {
    batch
        .messages
        .iter()
        .any(|message| matches!(message, A2uiMessage::UpdateComponents { .. }))
}

/// Components no `keeper:a2ui/v1` holds: a newer catalog's.
fn future_components() -> Vec<Map<String, Value>> {
    vec![
        object(json!({"id": "root", "component": "Tabs", "tabs": ["send"]})),
        object(json!({"id": "send", "component": "Button", "label": "Send",
            "action": {"event": {"name": "send"}}})),
    ]
}

fn person_watch(store: &Store) -> crate::Watch {
    store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch")
}

/// E03-REQ-32, E03-REQ-33, E03-REQ-34: a definition at the baseline digest
/// (named, or absent) is validated and drawn; one naming a digest outside
/// the history, or a newer `keeper:a2ui/vN`, is held undrawn: its batch
/// carries `newerCatalog`, `createSurface` and `/state`, and no
/// `updateComponents`.
#[test]
fn a_known_digest_draws_and_a_newer_catalog_is_held_undrawn() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let mut rx = person_watch(&store);
    let catalog = keeper_a2ui_api::Catalog::v1().expect("catalog");
    let components = upsert("x").components;
    for (id, digest) in [
        ("known_named", Some(catalog.baseline())),
        ("known_bare", None),
    ] {
        let text = catalog_definition(keeper_a2ui_api::CATALOG_ID, digest, &components);
        assert_eq!(
            arrive_definition(&store, id, 1 << 20, 1, text),
            Receipt::Applied
        );
        let batch = only_batch(&mut rx, id);
        assert_eq!(batch.newer_catalog, None, "{id}");
        assert!(updates_components(&batch), "{id}");
        assert_eq!(
            store
                .state_snapshot(Caller::Person, input(id, None))
                .expect("drawn")
                .components,
            components
        );
    }
    let unknown = "f".repeat(64);
    for (id, catalog_id, digest) in [
        (
            "newer_digest",
            keeper_a2ui_api::CATALOG_ID,
            Some(unknown.as_str()),
        ),
        ("newer_id", "keeper:a2ui/v2", None),
        ("newer_both", "keeper:a2ui/v12", Some(unknown.as_str())),
    ] {
        let text = catalog_definition(catalog_id, digest, &future_components());
        assert_eq!(
            arrive_definition(&store, id, 1 << 20, 1, text),
            Receipt::Applied,
            "{id}"
        );
        let batch = only_batch(&mut rx, id);
        assert_eq!(batch.newer_catalog, Some(true), "{id}");
        assert_eq!(
            batch.messages,
            vec![
                A2uiMessage::create_surface(id, catalog_id),
                A2uiMessage::update_data_model(id, "/state", json!({})),
            ],
            "{id}"
        );
        assert_eq!(batch.title.as_deref(), Some("T"));
        assert!(
            store.state_get(Caller::Person, get(id)).is_ok(),
            "{id} held"
        );
    }
    // A new subscription opens with the same: held undrawn, flagged.
    let opening = drain(&mut person_watch(&store));
    for batch in &opening {
        let newer = batch.surface_id.starts_with("newer_");
        assert_eq!(batch.newer_catalog, newer.then_some(true), "{batch:?}");
        assert_eq!(updates_components(batch), !newer, "{batch:?}");
    }
    assert_eq!(opening.len(), 5);
}

/// E03-REQ-33: a definition of another catalog id, a malformed digest, a
/// newer one past a bound (a string, the component count) is refused with
/// its reason, held nowhere and emitted to no one.
#[test]
fn a_newer_definition_is_held_only_within_its_bounds() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let mut rx = person_watch(&store);
    let unknown = "f".repeat(64);
    let long = object(json!({"id": "root", "component": "Text",
        "text": "x".repeat(usize::try_from(LIMITS.string_max_bytes + 1).expect("n"))}));
    let many: Vec<Map<String, Value>> = (0..=LIMITS.max_components)
        .map(|i| object(json!({"id": format!("c{i}"), "component": "Future"})))
        .collect();
    let forbidden = object(json!({"id": "root", "component": "Text",
        "text": {"@path": "/state/__proto__"}}));
    let cases = [
        (
            "other_catalog",
            catalog_definition("other:x", None, &future_components()),
            reason::NOT_IN_CATALOG,
        ),
        (
            "zero_catalog",
            catalog_definition("keeper:a2ui/v0", None, &future_components()),
            reason::NOT_IN_CATALOG,
        ),
        (
            "bad_digest",
            catalog_definition(
                keeper_a2ui_api::CATALOG_ID,
                Some("ZZ"),
                &future_components(),
            ),
            reason::DEFINITION,
        ),
        (
            "long_string",
            catalog_definition(keeper_a2ui_api::CATALOG_ID, Some(&unknown), &[long]),
            reason::STRING_LENGTH,
        ),
        (
            "many_components",
            catalog_definition("keeper:a2ui/v2", None, &many),
            reason::COMPONENTS,
        ),
        (
            "forbidden_pointer",
            catalog_definition("keeper:a2ui/v2", None, &[forbidden]),
            reason::FORBIDDEN_SEGMENT,
        ),
    ];
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        for (id, text, expected) in cases {
            assert_eq!(
                arrive_definition(&store, id, 1 << 20, 1, text),
                Receipt::Refused,
                "{id}"
            );
            let logged = warnings.take();
            assert!(
                logged.iter().any(|line| line.contains(expected)),
                "{id}: {logged:?}"
            );
            assert!(store.state_get(Caller::Person, get(id)).is_err(), "{id}");
        }
    });
    assert!(drain(&mut rx).is_empty(), "no batch");
}

/// E03-REQ-34: one surface's definition rising known → newer → newer →
/// known: a change between two drawn definitions updates the components
/// alone; every change into, out of or within a newer catalog is a full
/// batch carrying (or not) `newerCatalog`, over the same `/state`.
#[test]
fn a_surface_crossing_into_and_out_of_a_newer_catalog_is_redrawn_whole() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let mut rx = person_watch(&store);
    let id = "orders";
    let epoch = 1 << 20;
    let known = |components: &[Map<String, Value>]| {
        catalog_definition(keeper_a2ui_api::CATALOG_ID, None, components)
    };
    let unknown = "f".repeat(64);
    assert_eq!(
        arrive_definition(&store, id, epoch, 1, known(&upsert(id).components)),
        Receipt::Applied
    );
    let first = only_batch(&mut rx, id);
    assert!(updates_components(&first) && first.newer_catalog.is_none());
    store
        .state_patch(
            Caller::Person,
            patch(id, None, "/state/title", json!("kept")),
        )
        .expect("patch");
    drain(&mut rx);

    let steps: [(String, Option<bool>, bool); 4] = [
        (known(&redrawn(id).components), None, false),
        (
            catalog_definition(
                keeper_a2ui_api::CATALOG_ID,
                Some(&unknown),
                &future_components(),
            ),
            Some(true),
            true,
        ),
        (
            catalog_definition("keeper:a2ui/v2", None, &future_components()),
            Some(true),
            true,
        ),
        (known(&upsert(id).components), None, true),
    ];
    let mut revision = first.revision + 1;
    for (rev, (text, newer, whole)) in (2_u64..).zip(steps) {
        assert_eq!(
            arrive_definition(&store, id, epoch, rev, text),
            Receipt::Applied
        );
        let batch = only_batch(&mut rx, id);
        assert!(batch.revision > revision, "rising revisions");
        revision = batch.revision;
        assert_eq!(batch.newer_catalog, newer, "rev {rev}");
        let creates = batch
            .messages
            .iter()
            .any(|message| matches!(message, A2uiMessage::CreateSurface { .. }));
        assert_eq!(creates, whole, "rev {rev}: {batch:?}");
        assert_eq!(updates_components(&batch), newer.is_none(), "rev {rev}");
        if whole {
            assert!(batch.messages.contains(&A2uiMessage::update_data_model(
                id,
                "/state",
                json!({"title": "kept"})
            )));
        }
    }
    assert_eq!(
        store
            .state_get(Caller::Person, get(id))
            .expect("state")
            .value,
        json!({"title": "kept"})
    );
}

/// E03-REQ-36: the person's action on a surface held undrawn is refused
/// with `a2ui_action` and appends nothing; once the person draws it anew
/// from this keeper's catalog (a full batch, no longer newer) it takes one.
#[test]
fn an_undrawn_surface_takes_no_action() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let id = "orders";
    // Drawn here, so that an agent of this device hears of it.
    store
        .surface_upsert(Caller::Person, upsert(id))
        .expect("drawn");
    let recorded = store
        .action_emit(emit(id, &ulid(9)))
        .expect("a drawn surface takes an action");
    assert_eq!(
        arrive_definition(
            &store,
            id,
            1 << 40,
            2,
            catalog_definition("keeper:a2ui/v2", None, &future_components()),
        ),
        Receipt::Applied
    );
    // An action recorded before still answers its receipt.
    assert_eq!(
        store.action_emit(emit(id, &ulid(9))).expect("its receipt"),
        recorded
    );
    let refused = store
        .action_emit(emit(id, &ulid(1)))
        .expect_err("an undrawn surface takes no action");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(refused.reason(), Some(reason::ACTION));
    let mut rx = person_watch(&store);
    drain(&mut rx);
    store
        .surface_upsert(Caller::Person, upsert(id))
        .expect("drawn anew");
    let batch = only_batch(&mut rx, id);
    assert_eq!(batch.newer_catalog, None);
    assert!(updates_components(&batch));
    assert!(batch
        .messages
        .iter()
        .any(|message| matches!(message, A2uiMessage::CreateSurface { .. })));
    store.action_emit(emit(id, &ulid(2))).expect("an action");
}

/// Review of E03.2 (important 2): a definition this device adopted (an
/// undrawn one of a newer catalog above all, which it never validated) is
/// never written to the replica as its own: not by the pull that finds a
/// lower definition there, not by a restart's catch-up.
#[test]
fn an_adopted_definition_is_never_uploaded_as_its_own() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "one"}));
    assert_eq!(by_client(&hub, "a2ui_surfaces", "dev-b"), 0);
    // A newer catalog's definition of the same surface reaches B by another
    // way than this replica (another domain, a relay), above A's row.
    use keeper_a2ui_api::StateBackend as _;
    let row = b.sync.surface("orders").expect("read").expect("held").row;
    let newer = catalog_definition("keeper:a2ui/v2", None, &future_components());
    assert_eq!(
        arrive_definition(
            &b.store,
            "orders",
            row.epoch,
            row.definition_rev + 4,
            newer.clone()
        ),
        Receipt::Applied
    );
    // A replaces its definition: a row below B's adopted one reaches B's
    // pull, which must not answer it with the adopted definition as B's.
    let mut replaced = upsert("orders");
    replaced.title = Some("Orders 2".to_owned());
    a.store
        .surface_upsert(Caller::Person, replaced)
        .expect("replace on A");
    // Another device's surface that only arrived, never in this replica.
    assert_eq!(
        arrive_definition(&b.store, "relayed", 1 << 20, 1, newer),
        Receipt::Applied
    );
    settle(&clock, &[&a, &b]);
    assert_eq!(
        by_client(&hub, "a2ui_surfaces", "dev-b"),
        0,
        "the pull put no adopted definition back as B's"
    );
    b.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert_eq!(
        by_client(&hub, "a2ui_surfaces", "dev-b"),
        0,
        "the restart's catch-up uploaded no adopted definition"
    );
    // B's own definition still goes up.
    b.store
        .surface_upsert(Caller::Person, upsert("mine"))
        .expect("create");
    settle(&clock, &[&a, &b]);
    assert_eq!(by_client(&hub, "a2ui_surfaces", "dev-b"), 1);
}

/// The definition a replica row carries, as JSON.
fn row_definition(row: &Map<String, Value>) -> Value {
    match &row["definition"] {
        Value::String(text) => serde_json::from_str(text).expect("definition JSON"),
        other => other.clone(),
    }
}

/// E03-REQ-17: a slotted graph definition travels with its `slot` in the
/// synced envelope, and arrives on the peer with its slot and its digest,
/// drawn.
#[test]
fn a_slotted_definition_travels_with_its_slot() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    a.store
        .surface_upsert_declared(
            Caller::Person,
            graph_upsert("finder_help", Some(FINDER_SLOT)),
            &[FINDER_SLOT],
        )
        .expect("create");
    let mut rx = b.watch();
    drain(&mut rx);
    settle(&clock, &[&a, &b]);
    let envelope = row_definition(&definition_row(&hub, "finder_help"));
    assert_eq!(envelope["slot"], json!(FINDER_SLOT));
    assert_eq!(envelope["catalog_id"], json!("keeper:graph/v1"));
    let graph = keeper_a2ui_api::Catalog::graph_v1().expect("graph");
    assert_eq!(envelope["catalog_digest"], json!(graph.digest));
    assert_eq!(
        b.stored_definition("finder_help"),
        a.stored_definition("finder_help")
    );
    let batch = only_batch(&mut rx, "finder_help");
    assert_eq!(batch.slot.as_deref(), Some(FINDER_SLOT));
    assert_eq!(batch.newer_catalog, None);
    assert!(updates_components(&batch));
    // An unslotted definition's envelope carries no `slot` key.
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create");
    settle(&clock, &[&a, &b]);
    assert!(row_definition(&definition_row(&hub, "orders"))
        .get("slot")
        .is_none());
}

/// E03-REQ-17: a remote slot is checked for its grammar only (which slots
/// this composition declares is no peer's question): a malformed one is
/// refused, a well-formed one this device does not host is held. A later
/// `keeper:graph/vN` is held undrawn.
#[test]
fn a_remote_slot_is_checked_for_its_grammar() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let mut rx = person_watch(&store);
    let graph = keeper_a2ui_api::Catalog::graph_v1().expect("graph");
    let components = graph_upsert("x", None).components;
    let slotted = |slot: &str| {
        let mut definition: Value = serde_json::from_str(&catalog_definition(
            keeper_a2ui_api::GRAPH_CATALOG_ID,
            Some(&graph.digest),
            &components,
        ))
        .expect("json");
        definition["slot"] = json!(slot);
        definition.to_string()
    };
    for bad in ["../x/v1", "graph/x", "Graph/x/v1", ""] {
        assert_eq!(
            arrive_definition(&store, "bad_slot", 1 << 20, 1, slotted(bad)),
            Receipt::Refused,
            "{bad}"
        );
    }
    assert!(drain(&mut rx).is_empty());
    assert_eq!(
        arrive_definition(&store, "elsewhere", 1 << 20, 1, slotted("notes/side/v1")),
        Receipt::Applied
    );
    let batch = only_batch(&mut rx, "elsewhere");
    assert_eq!(batch.slot.as_deref(), Some("notes/side/v1"));
    assert_eq!(batch.newer_catalog, None);
    let text = catalog_definition("keeper:graph/v2", Some(&graph.digest), &future_components());
    assert_eq!(
        arrive_definition(&store, "graph_next", 1 << 20, 1, text),
        Receipt::Applied
    );
    let batch = only_batch(&mut rx, "graph_next");
    assert_eq!(batch.newer_catalog, Some(true));
    assert!(!updates_components(&batch));
}

/// E03-REQ-11: an older keeper-hq refuses a graph definition's commit
/// (`hq.a2ui.definition`): the surface stays in the local store, and the
/// refusal is logged once, with its surface id and code and no payload,
/// The warnings an upstream refusal logged, from `lines`.
fn refusal_lines(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|line| line.contains("hq.a2ui.definition"))
        .collect()
}

/// A hub whose server refuses every `keeper:graph/v1` definition, as a
/// keeper-hq whose pin lacks the graph catalog does.
fn refusing_hub() -> Hub {
    let hub = Hub::new();
    hub.refuse_writes(
        "a2ui_surfaces",
        GRAPH_CATALOG_ID,
        keeper_ports::Rejection::new(
            "hq.a2ui.definition",
            "SECRET a definition outside the pinned catalog",
        ),
    );
    hub
}

/// E03-REQ-11: a server that refuses a new graph surface's definition and
/// rolls it back leaves the surface on the device; the definition is
/// uploaded once and logged once, across many sync rounds and a restart,
/// and the log carries no payload. A changed definition is sent once more.
#[test]
fn an_upstream_refusal_keeps_the_surface_and_logs_once() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        a.store
            .surface_upsert_declared(
                Caller::Person,
                graph_upsert("finder_help", Some(FINDER_SLOT)),
                &[FINDER_SLOT],
            )
            .expect("create");
        for _ in 0..5 {
            settle(&clock, &[&a]);
        }
        a.reopen(&clock);
        for _ in 0..5 {
            settle(&clock, &[&a]);
        }
    });
    assert_eq!(hub.refused_writes(), 1, "one upload, refused once");
    assert!(
        hub.rows("a2ui_surfaces").is_empty(),
        "nothing reached the server"
    );
    let logged = refusal_lines(warnings.take());
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("finder_help"), "{logged:?}");
    for payload in ["SECRET", "NodeRef", "harbor_walk"] {
        assert!(
            !logged[0].contains(payload),
            "a payload in the log: {payload}"
        );
    }
    let snapshot = a
        .store
        .state_snapshot(Caller::Person, input("finder_help", None))
        .expect("the surface stays on this device");
    assert_eq!(snapshot.catalog_id, GRAPH_CATALOG_ID);

    // A changed definition is a new one: sent (and refused) once more.
    let mut changed = graph_upsert("finder_help", Some(FINDER_SLOT));
    changed.title = Some("Look there".to_owned());
    a.store
        .surface_upsert_declared(Caller::Person, changed, &[FINDER_SLOT])
        .expect("redefine");
    for _ in 0..5 {
        settle(&clock, &[&a]);
    }
    assert_eq!(hub.refused_writes(), 2);
}

/// E03-REQ-11, Neon review: a synced v1 surface an agent redefines under
/// `keeper:graph/v1` is refused and rolled back to the server's v1 row; the
/// lower remote definition never makes this device write the refused one
/// again, before or after a restart, and the surface stays a graph one
/// here.
#[test]
fn a_refused_redefinition_is_not_written_again_over_the_older_row() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    a.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("create v1");
    settle(&clock, &[&a]);
    assert_eq!(
        hub.rows("a2ui_surfaces").len(),
        1,
        "the v1 definition is synced"
    );
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut graph = graph_upsert("orders", None);
        graph.surface_id = "orders".to_owned();
        a.store
            .surface_upsert(Caller::Person, graph)
            .expect("redefine as graph");
        for _ in 0..6 {
            settle(&clock, &[&a]);
        }
        a.reopen(&clock);
        for _ in 0..6 {
            settle(&clock, &[&a]);
        }
    });
    assert_eq!(hub.refused_writes(), 1, "the refused definition went once");
    assert_eq!(refusal_lines(warnings.take()).len(), 1);
    let rows = hub.rows("a2ui_surfaces");
    assert_eq!(rows.len(), 1);
    assert!(
        !rows[0]["definition"].to_string().contains(GRAPH_CATALOG_ID),
        "the server keeps the v1 row"
    );
    let snapshot = a
        .store
        .state_snapshot(Caller::Person, input("orders", None))
        .expect("orders");
    assert_eq!(snapshot.catalog_id, GRAPH_CATALOG_ID);
}

/// A remote definition that moves a drawn surface to another catalog, over
/// the same document, is a full batch naming the new catalog.
#[test]
fn a_remote_catalog_change_redraws_the_surface_whole() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    let store = super::open(dir.path(), &clock);
    let mut rx = person_watch(&store);
    let v1 = catalog_definition(keeper_a2ui_api::CATALOG_ID, None, &upsert("x").components);
    assert_eq!(
        arrive_definition(&store, "moving", 1 << 20, 1, v1),
        Receipt::Applied
    );
    drain(&mut rx);
    let graph = keeper_a2ui_api::Catalog::graph_v1().expect("graph");
    let text = catalog_definition(
        keeper_a2ui_api::GRAPH_CATALOG_ID,
        Some(&graph.digest),
        &graph_upsert("x", None).components,
    );
    assert_eq!(
        arrive_definition(&store, "moving", 1 << 20, 2, text),
        Receipt::Applied
    );
    let batch = only_batch(&mut rx, "moving");
    assert_eq!(
        batch.messages[0],
        A2uiMessage::create_surface("moving", keeper_a2ui_api::GRAPH_CATALOG_ID)
    );
    assert!(updates_components(&batch));
}

/// The `refusal_logged:` rows of the device's `a2ui.db` `meta`.
fn logged_refusal_rows(dir: &Path) -> i64 {
    let conn = Connection::open(dir.join("a2ui").join("a2ui.db")).expect("a2ui.db");
    conn.query_row(
        "SELECT COUNT(*) FROM meta WHERE key LIKE 'refusal_logged:%'",
        [],
        |r| r.get(0),
    )
    .expect("count")
}

/// Neon re-check, finding 1: while the replica's outcome journal cannot
/// be read, nothing known refused is forgotten: no pull, flush or restart
/// writes the refused definition again, no logged refusal leaves
/// `a2ui.db`, and once the journal reads again nothing is logged twice.
#[test]
fn an_unreadable_refusal_journal_forgets_nothing() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    let link = || SyncLink {
        source: source("dev-a", flaky.clone()),
        policy: fixed(false, false),
    };
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    let round = |sync: &SyncularBackend| {
        clock.advance(LIMITS.coalesce_window_ms);
        sync.flush(clock.now_ms()).expect("flush");
        flaky.sync_now();
        sync.pull().expect("pull");
    };
    tracing::subscriber::with_default(subscriber, || {
        let (store, sync) = composed(dir.path(), &clock, link());
        store
            .surface_upsert_declared(
                Caller::Person,
                graph_upsert("finder_help", Some(FINDER_SLOT)),
                &[FINDER_SLOT],
            )
            .expect("create");
        for _ in 0..4 {
            round(&sync);
        }
        assert_eq!(hub.refused_writes(), 1);
        assert_eq!(logged_refusal_rows(dir.path()), 1);

        flaky.journal_fails.store(true, Ordering::SeqCst);
        for _ in 0..4 {
            round(&sync);
        }
        drop((store, sync));
        let (_store, sync) = composed(dir.path(), &clock, link());
        for _ in 0..4 {
            round(&sync);
        }
        assert_eq!(hub.refused_writes(), 1, "nothing written while unreadable");
        assert_eq!(logged_refusal_rows(dir.path()), 1, "nothing forgotten");

        flaky.journal_fails.store(false, Ordering::SeqCst);
        for _ in 0..4 {
            round(&sync);
        }
    });
    assert_eq!(hub.refused_writes(), 1);
    assert_eq!(
        refusal_lines(warnings.take()).len(),
        1,
        "logged once in all"
    );
}

/// Neon re-check, finding 2: however often a refused surface is written
/// again, its new definition sets the earlier refusal aside: the journal
/// holds one refused commit for it and `a2ui.db` one logged row, never one
/// per write. Its tombstone sets the last aside too.
#[test]
fn a_refused_surface_keeps_one_refusal_however_often_it_is_written() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let a = device(&hub, "dev-a", &clock, false, false);
    let writes = 30;
    for i in 0..writes {
        let mut input = graph_upsert("finder_help", Some(FINDER_SLOT));
        input.title = Some(format!("Look here {i}"));
        a.store
            .surface_upsert_declared(Caller::Person, input, &[FINDER_SLOT])
            .expect("write");
        settle(&clock, &[&a]);
        let standing = a.replica.refused_commits("a2ui_surfaces").expect("journal");
        assert_eq!(standing.len(), 1, "after write {i}: {standing:?}");
        assert!(logged_refusal_rows(a.dir.path()) <= 1, "after write {i}");
    }
    assert_eq!(hub.refused_writes(), writes);
    a.store
        .surface_delete(Caller::Person, input("finder_help", None))
        .expect("dismiss");
    settle(&clock, &[&a]);
    assert!(
        a.replica
            .refused_commits("a2ui_surfaces")
            .expect("journal")
            .len()
            <= 1
    );
}

/// A store over a [`Flaky`] replica of `hub`, in `dir`.
fn over_flaky(
    dir: &Path,
    clock: &Arc<ManualClock>,
    flaky: &Arc<Flaky>,
) -> (Arc<Store>, SyncularBackend) {
    composed(
        dir,
        clock,
        SyncLink {
            source: source("dev-a", flaky.clone()),
            policy: fixed(false, false),
        },
    )
}

/// One window, written, synced and pulled.
fn round_over(clock: &ManualClock, flaky: &Flaky, sync: &SyncularBackend) {
    clock.advance(LIMITS.coalesce_window_ms);
    sync.flush(clock.now_ms()).expect("flush");
    flaky.sync_now();
    sync.pull().expect("pull");
}

/// Neon round 3, finding 1: a synced v1 surface redefined as a graph one,
/// refused and rolled back to the server's v1 row; after a restart whose
/// journal cannot be read, the lower remote row never makes this device
/// write the refused definition again (unknown is not "nothing refused"),
/// before or after the journal reads again.
#[test]
fn a_cold_start_without_the_journal_never_rewrites_a_refused_redefinition() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        let (store, sync) = over_flaky(dir.path(), &clock, &flaky);
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create v1");
        for _ in 0..3 {
            round_over(&clock, &flaky, &sync);
        }
        let mut graph = graph_upsert("orders", None);
        graph.surface_id = "orders".to_owned();
        store
            .surface_upsert(Caller::Person, graph)
            .expect("redefine as graph");
        for _ in 0..3 {
            round_over(&clock, &flaky, &sync);
        }
        assert_eq!(hub.refused_writes(), 1);
        drop((store, sync));

        flaky.journal_fails.store(true, Ordering::SeqCst);
        let (store, sync) = over_flaky(dir.path(), &clock, &flaky);
        for _ in 0..5 {
            round_over(&clock, &flaky, &sync);
        }
        assert_eq!(hub.refused_writes(), 1, "nothing rewritten while unknown");
        flaky.journal_fails.store(false, Ordering::SeqCst);
        for _ in 0..5 {
            round_over(&clock, &flaky, &sync);
        }
        assert_eq!(hub.refused_writes(), 1, "nothing rewritten once known");
        let snapshot = store
            .state_snapshot(Caller::Person, input("orders", None))
            .expect("orders");
        assert_eq!(snapshot.catalog_id, GRAPH_CATALOG_ID);
    });
    assert_eq!(refusal_lines(warnings.take()).len(), 1);
}

/// Neon round 3, finding 2: rows a restart's catch-up could not write
/// (the journal unreadable at open) go once it reads, without a restart;
/// the outage is warned about once.
#[test]
fn a_catch_up_skipped_at_open_runs_once_the_journal_reads() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    {
        let (store, _sync) = over_flaky(dir.path(), &clock, &flaky);
        let mut created = upsert("orders");
        created.state = Some(object(json!({"title": "one"})));
        store
            .surface_upsert(Caller::Person, created)
            .expect("create");
        // Closed before its window: the queue is lost, a2ui.db holds it.
    }
    assert!(hub.rows("a2ui_surfaces").is_empty());
    flaky.journal_fails.store(true, Ordering::SeqCst);
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        let (_store, sync) = over_flaky(dir.path(), &clock, &flaky);
        for _ in 0..3 {
            round_over(&clock, &flaky, &sync);
        }
        assert!(
            hub.rows("a2ui_surfaces").is_empty(),
            "nothing while unknown"
        );
        flaky.journal_fails.store(false, Ordering::SeqCst);
        for _ in 0..3 {
            round_over(&clock, &flaky, &sync);
        }
    });
    assert_eq!(by_client(&hub, "a2ui_surfaces", "dev-a"), 1, "caught up");
    assert_eq!(by_client(&hub, "a2ui_snapshots", "dev-a"), 1);
    let outage: Vec<String> = warnings
        .take()
        .into_iter()
        .filter(|line| line.contains("cannot be read"))
        .collect();
    assert_eq!(outage.len(), 1, "{outage:?}");
}

/// Neon round 3, finding 4: the live snapshot and deltas of a refused
/// definition wait here; once its definition is one the server takes,
/// they go with it.
#[test]
fn a_refused_definitions_state_waits_for_an_accepted_definition() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut created = graph_upsert("finder_help", None);
    created.state = Some(object(json!({"n": 0})));
    a.store
        .surface_upsert(Caller::Person, created)
        .expect("create");
    settle(&clock, &[&a]);
    assert_eq!(hub.refused_writes(), 1);
    for i in 1..4 {
        a.store
            .state_patch(
                Caller::Person,
                patch("finder_help", None, "/state/n", json!(i)),
            )
            .expect("patch");
        settle(&clock, &[&a]);
    }
    assert_eq!(by_client(&hub, "a2ui_snapshots", "dev-a"), 0);
    assert_eq!(by_client(&hub, "a2ui_deltas", "dev-a"), 0);
    assert_eq!(
        hub.refused_writes(),
        1,
        "no state row was sent to be refused"
    );

    let mut v1 = upsert("finder_help");
    v1.state = None;
    a.store
        .surface_upsert(Caller::Person, v1)
        .expect("redefine as v1");
    settle(&clock, &[&a]);
    assert_eq!(by_client(&hub, "a2ui_surfaces", "dev-a"), 1);
    assert!(
        by_client(&hub, "a2ui_snapshots", "dev-a") + by_client(&hub, "a2ui_deltas", "dev-a") > 0,
        "the held state went with the accepted definition"
    );
}

/// One window, written, synced and pulled; a pull's failure is the
/// replica's for this round, and the next round goes on.
fn round_tolerant(clock: &ManualClock, flaky: &Flaky, sync: &SyncularBackend) {
    clock.advance(LIMITS.coalesce_window_ms);
    let _ = sync.flush(clock.now_ms());
    flaky.sync_now();
    let _ = sync.pull();
}

/// Neon round 4, finding 1: a retried catch-up whose replica read fails
/// keeps the surface pending; a later pull catches it up.
#[test]
fn a_failed_read_in_a_retried_catch_up_is_retried() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    {
        let (store, _sync) = over_flaky(dir.path(), &clock, &flaky);
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create");
    }
    flaky.journal_fails.store(true, Ordering::SeqCst);
    let (_store, sync) = over_flaky(dir.path(), &clock, &flaky);
    round_over(&clock, &flaky, &sync);
    assert!(hub.rows("a2ui_surfaces").is_empty());
    flaky.journal_fails.store(false, Ordering::SeqCst);
    // The journal reads again; the retry's first row read fails.
    flaky.query_fails_once.store(true, Ordering::SeqCst);
    round_tolerant(&clock, &flaky, &sync);
    for _ in 0..3 {
        round_tolerant(&clock, &flaky, &sync);
    }
    assert_eq!(
        by_client(&hub, "a2ui_surfaces", "dev-a"),
        1,
        "caught up later"
    );
}

/// Neon round 4, finding 2: a retry that read a surface before the store
/// changed it never writes the stale row over what the store queued since.
#[test]
fn a_retried_catch_up_never_writes_a_stale_surface() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    {
        let (store, _sync) = over_flaky(dir.path(), &clock, &flaky);
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create");
    }
    flaky.journal_fails.store(true, Ordering::SeqCst);
    let (store, sync) = over_flaky(dir.path(), &clock, &flaky);
    flaky.journal_fails.store(false, Ordering::SeqCst);
    // The retry reads the live surface; the person dismisses it before the
    // retry writes.
    let stale = sync.stored("orders").expect("read").expect("held");
    store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismiss");
    sync.retry_with(stale).expect("retry");
    for _ in 0..3 {
        round_over(&clock, &flaky, &sync);
    }
    for row in hub.rows("a2ui_surfaces") {
        if row["surface_id"] == json!("orders") {
            assert!(
                row["definition"].is_null(),
                "a stale live row went: {row:?}"
            );
        }
    }
}

/// Neon round 4, finding 3: a journal that stops reading mid-session
/// holds a lower remote's surface back (neither written again nor
/// settled), so a redefinition refused during the outage goes once; the
/// outage is warned about once.
#[test]
fn a_mid_session_journal_outage_rewrites_nothing() {
    let clock = ManualClock::at(T0);
    let hub = refusing_hub();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    let warnings = Warnings::new();
    let subscriber = tracing_subscriber::registry().with(warnings.clone());
    tracing::subscriber::with_default(subscriber, || {
        let (store, sync) = over_flaky(dir.path(), &clock, &flaky);
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create v1");
        for _ in 0..3 {
            round_over(&clock, &flaky, &sync);
        }
        flaky.journal_fails.store(true, Ordering::SeqCst);
        let mut graph = graph_upsert("orders", None);
        graph.surface_id = "orders".to_owned();
        store
            .surface_upsert(Caller::Person, graph)
            .expect("redefine as graph");
        round_over(&clock, &flaky, &sync);
        assert_eq!(hub.refused_writes(), 1);
        // The server's v1 row stops being settled, as when the replica
        // showed the refused commit's row over it until the refusal came.
        flaky.hide_surfaces_once.store(true, Ordering::SeqCst);
        for _ in 0..5 {
            round_over(&clock, &flaky, &sync);
        }
        assert_eq!(
            hub.refused_writes(),
            1,
            "nothing rewritten during the outage"
        );
        flaky.journal_fails.store(false, Ordering::SeqCst);
        for _ in 0..5 {
            round_over(&clock, &flaky, &sync);
        }
        assert_eq!(hub.refused_writes(), 1, "nothing rewritten after it");
    });
    let lines = warnings.take();
    let outage = lines
        .iter()
        .filter(|line| line.contains("cannot be read"))
        .count();
    assert_eq!(outage, 1, "{lines:?}");
}

/// Neon round 5: a retry that read a surface before the person used it
/// keeps the action this backend learned since: the stale list it read
/// never replaces the live one (an action moves no key the retry checks).
#[test]
fn a_retried_catch_up_keeps_an_action_emitted_since_its_read() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let flaky = Arc::new(Flaky::over(hub.replica("dev-a")));
    let dir = tempfile::tempdir().expect("dir");
    {
        let (store, _sync) = over_flaky(dir.path(), &clock, &flaky);
        store
            .surface_upsert(Caller::Person, upsert("orders"))
            .expect("create");
    }
    flaky.journal_fails.store(true, Ordering::SeqCst);
    let (store, sync) = over_flaky(dir.path(), &clock, &flaky);
    flaky.journal_fails.store(false, Ordering::SeqCst);
    let stale = sync.stored("orders").expect("read").expect("held");
    assert!(stale.actions.is_empty());
    let action = "01J0000000000000000000000A";
    store
        .action_emit(emit("orders", action))
        .expect("the person's click");
    assert_eq!(sync.action_ids("orders").expect("actions"), vec![action]);
    sync.retry_with(stale).expect("retry");
    assert_eq!(
        sync.action_ids("orders").expect("actions"),
        vec![action],
        "the emitted action is still known"
    );
}
