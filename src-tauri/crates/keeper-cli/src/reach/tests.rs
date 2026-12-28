#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use keeper_accounts::NotListable;
use keeper_accounts_api::discovery::{Discovery, DomainEntry};
use keeper_accounts_api::DomainKind;
use keeper_graph::wire_host::{eligibility, HeldDomain};
use keeper_ports::server::ServerUrl;
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
    ReplicaError, ReplicaSpec, ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal,
    WindowBase, WindowState,
};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::DomainRef;
use keeper_testkit::scripted::Scripted;
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use super::*;

fn fresh_state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn entry(name: &str, kind: DomainKind) -> DomainEntry {
    DomainEntry {
        name: name.to_owned(),
        mount: format!("/{name}"),
        kind,
        display_name: name.to_owned(),
        replaced_repository: None,
        graph_root: None,
        files_writes: None,
        store: None,
        delegated_keys: None,
        program_locators: false,
        saved_panels_outside: false,
    }
}

fn discovery_body(entries: Vec<DomainEntry>) -> Value {
    serde_json::to_value(Discovery {
        actor_id: "a1".to_owned(),
        client_id: "c1".to_owned(),
        databases: entries,
    })
    .unwrap()
}

struct DiscoveryStandIn {
    addr: SocketAddr,
    body: Arc<Mutex<Value>>,
    auth_headers: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DiscoveryStandIn {
    fn start(initial: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = Arc::new(Mutex::new(initial));
        let auth_headers = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let body_t = Arc::clone(&body);
        let auth_t = Arc::clone(&auth_headers);
        let stop_t = Arc::clone(&stop);

        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_t.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = header.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = trimmed.split_once(':') {
                        if name.eq_ignore_ascii_case("authorization") {
                            auth_t.lock().unwrap().push(value.trim().to_owned());
                        }
                    }
                }

                let is_databases = request_line.starts_with("GET /databases ");
                let (status, payload) = if is_databases {
                    let json = serde_json::to_vec(&*body_t.lock().unwrap()).unwrap();
                    ("200 OK", json)
                } else {
                    ("404 Not Found", b"{}".to_vec())
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
            }
        });

        Self {
            addr,
            body,
            auth_headers,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    fn set_body(&self, value: Value) {
        *self.body.lock().unwrap() = value;
    }

    fn auth_headers(&self) -> Vec<String> {
        self.auth_headers.lock().unwrap().clone()
    }
}

impl Drop for DiscoveryStandIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Wraps a `Scripted` replica and acts as the server answering `Unit::of("dir", db)`:
/// grants `db` and upserts the person's `actors` row when subscribed, instead of hand-setting them.
struct Directory {
    db: String,
    actor: String,
    inner: Arc<Scripted>,
    subscribed: Mutex<Vec<Unit>>,
}

impl Directory {
    fn open(state: &Path, db: &str, actor: &str) -> Arc<Self> {
        let raw = SyncularReplica::open(ReplicaSpec {
            database: db.to_owned(),
            path: state.join(format!("{db}.sqlite")),
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .unwrap();
        let scripted = Arc::new(Scripted::new(Arc::new(raw)));
        Arc::new(Self {
            db: db.to_owned(),
            actor: actor.to_owned(),
            inner: scripted,
            subscribed: Mutex::new(Vec::new()),
        })
    }

    fn subscribed(&self) -> Vec<Unit> {
        self.subscribed.lock().unwrap().clone()
    }
}

impl Replica for Directory {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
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
        self.subscribed.lock().unwrap().push(unit.clone());
        if unit == Unit::of("dir", &self.db) {
            self.inner.set_granted(&[self.db.as_str()]);
            let Value::Object(values) = json!({
                "id": self.actor,
                "kind": "person",
                "display_name": self.actor,
                "family": null,
                "dir": self.db,
                "created_at_ms": 1,
                "author_actor": "server",
                "author_client": "server",
            }) else {
                unreachable!()
            };
            self.inner.mutate(vec![RowOp::Upsert {
                table: "actors".to_owned(),
                values,
                base_version: None,
            }])?;
        }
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

fn held_directory(state: &Path, url: &str, db: &str) -> (HeldDomain, Arc<Directory>) {
    let dir = Directory::open(state, db, "a1");
    let held = HeldDomain {
        domain: DomainRef::new(url, db),
        source: Source {
            database: db.to_owned(),
            replica: Arc::clone(&dir) as Arc<dyn Replica>,
            actor: "a1".to_owned(),
            client: "c1".to_owned(),
        },
    };
    (held, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_state_lists_the_person_s_personal_domain() {
    let dir = fresh_state_dir();
    let state = dir.path();
    let server = DiscoveryStandIn::start(discovery_body(vec![
        entry("mine", DomainKind::Personal),
        entry("team", DomainKind::Group),
    ]));
    let url = server.url();

    let (mine, _mine_dir) = held_directory(state, &url, "mine");
    let (team, _team_dir) = held_directory(state, &url, "team");
    let held = vec![mine, team];

    keep_discovered(state, &url, "tok").unwrap();
    follow_directory(
        &held,
        &[DomainRef::new(&url, "mine"), DomainRef::new(&url, "team")],
        Duration::from_secs(5),
    )
    .await;

    assert_eq!(eligibility(&held[0].source), Ok(()));
    assert_eq!(keeper_accounts::listable_now(state, &url, "mine"), Ok(()));
    assert_eq!(
        keeper_accounts::listable_now(state, &url, "team").unwrap_err(),
        NotListable::Group.sentence()
    );
    assert_eq!(server.auth_headers(), vec!["Bearer tok"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unlisted_held_domain_is_not_subscribed() {
    let dir = fresh_state_dir();
    let state = dir.path();
    let url = "http://127.0.0.1:9/";

    let (mine, mine_dir) = held_directory(state, url, "mine");
    let (team, team_dir) = held_directory(state, url, "team");
    let held = vec![mine, team];

    follow_directory(
        &held,
        &[DomainRef::new(url, "mine")],
        Duration::from_secs(5),
    )
    .await;

    assert!(mine_dir.subscribed().contains(&Unit::of("dir", "mine")));
    assert_eq!(eligibility(&held[0].source), Ok(()));
    assert!(
        team_dir.subscribed().is_empty(),
        "unlisted domain must not be subscribed, got: {:?}",
        team_dir.subscribed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_kept_view_follows_the_server() {
    let dir = fresh_state_dir();
    let state = dir.path();
    let server = DiscoveryStandIn::start(discovery_body(vec![entry("mine", DomainKind::Personal)]));
    let url = server.url();

    keep_discovered(state, &url, "tok").unwrap();
    assert_eq!(keeper_accounts::listable_now(state, &url, "mine"), Ok(()));

    server.set_body(discovery_body(vec![entry("mine", DomainKind::Group)]));
    keep_discovered(state, &url, "tok").unwrap();
    assert_eq!(
        keeper_accounts::listable_now(state, &url, "mine").unwrap_err(),
        NotListable::Group.sentence()
    );

    server.set_body(discovery_body(Vec::new()));
    keep_discovered(state, &url, "tok").unwrap();
    assert_eq!(
        keeper_accounts::listable_now(state, &url, "mine").unwrap_err(),
        NotListable::KindUnknown.sentence()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_server_leaves_the_view_untouched() {
    let dir = fresh_state_dir();
    let state = dir.path();
    let url = "http://127.0.0.1:9/";

    assert!(keep_discovered(state, url, "tok").is_err());
    let server = ServerUrl::parse(url).unwrap().unwrap();
    assert!(!keeper_accounts::kept_view_path(state, &server).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_stops_when_the_link_stops_trying() {
    let dir = fresh_state_dir();
    let state = dir.path();
    let url = "http://127.0.0.1:9/";

    let raw = SyncularReplica::open(ReplicaSpec {
        database: "mine".to_owned(),
        path: state.join("mine.sqlite"),
        client_id: Some("c1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .unwrap();
    let replica: Arc<dyn Replica> = Arc::new(raw);
    assert_eq!(replica.state().link, LinkState::Local);

    let held = vec![HeldDomain {
        domain: DomainRef::new(url, "mine"),
        source: Source {
            database: "mine".to_owned(),
            replica,
            actor: "a1".to_owned(),
            client: "c1".to_owned(),
        },
    }];

    let started = Instant::now();
    follow_directory(
        &held,
        &[DomainRef::new(url, "mine")],
        Duration::from_secs(20),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "follow_directory waited {elapsed:?} for a Local replica"
    );
}
