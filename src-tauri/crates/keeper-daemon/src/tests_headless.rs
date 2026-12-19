//! `keeperd`'s composition (story E02 S2): the one-time migration into
//! `wire/state.db`, the Local-only `wire` module, the hosted step, the
//! relay to a test-double shell over `UnixStream::pair()` with its caller
//! kept, the steps that run before the proxy, the detach, the drain, the
//! ownership manifest, and the authority matrix of the real composition
//! over real `wire.sock` clients.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_runtime_api::{Effect, ErrorCode, Hosted};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, DataLock, Describe, Detail, Door, WireError};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

use crate::headless::{catalogue, owned_stores, Headless};
use crate::manifest::{self, Hosting, Owner, Store, MODULES, STORES};
use crate::state::{StateStore, KEYS, MIGRATED, STATE_DB};

const SERVER: &str = "https://hq.example";
const DOMAIN: &str = "work";
const WINDOW_CLOSED: &str = "keeper's window is not open";

/// The bound list of the embedded core with an `Hq` (`desktop_tests`'
/// `BOUND`), as `app.modules` sorts it.
const BOUND: [&str; 10] = [
    "a2ui", "accounts", "agents", "app", "files", "graph", "hq", "jobs", "notes", "sessions",
];

fn private_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    dir
}

fn lock(dir: &Path) -> Arc<DataLock> {
    Arc::new(DataLock::acquire(dir, "keeperd test").expect("the lock"))
}

/// `wire/state.db` holding `values`, written before `keeperd` starts.
fn seed(lock: &DataLock, values: &[(&str, &str)]) {
    let store = StateStore::open(lock).expect("the store opens");
    let values: Vec<(&str, String)> = values.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
    store.set_many(&values).expect("seeded");
}

fn listed() -> String {
    json!([{"server": SERVER, "domain": DOMAIN}]).to_string()
}

/// `keeperd` in daemon mode under `values`.
fn start(values: &[(&str, &str)]) -> (tempfile::TempDir, Headless) {
    start_with(values, keeper_wire::Limits::default())
}

fn start_with(
    values: &[(&str, &str)],
    limits: keeper_wire::Limits,
) -> (tempfile::TempDir, Headless) {
    let dir = private_dir();
    let lock = lock(dir.path());
    let mut all = vec![("daemon.mode", "daemon")];
    all.extend_from_slice(values);
    seed(&lock, &all);
    let headless = Headless::start_with(lock, "test-build".into(), limits).expect("keeperd starts");
    (dir, headless)
}

async fn client(dir: &Path) -> Client {
    Client::connect(dir, "keeperd-test")
        .await
        .expect("connects")
}

fn door(door: Door) -> CallOptions {
    CallOptions {
        door: Some(door),
        ..CallOptions::default()
    }
}

fn target() -> Value {
    json!({"target": {"server": SERVER, "domain": DOMAIN}})
}

/// What the double does with a call.
#[derive(Clone, Copy)]
enum Answer {
    /// At once.
    Now,
    /// After this long.
    After(Duration),
    /// Never.
    Hold,
}

/// A test double of keeper's window on the shell channel: it answers
/// `hello` with its report, records every frame it is sent, answers each
/// call with what it saw, follows a stream with one event, and hangs up on
/// demand.
struct Double {
    seen: Arc<Mutex<Vec<Value>>>,
    hang_up: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Double {
    fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    async fn hang_up(mut self) {
        if let Some(hang_up) = self.hang_up.take() {
            let _ = hang_up.send(());
        }
        let _ = self.task.await;
    }
}

fn report(modules: &[&str]) -> Value {
    json!({"type": "attach", "wire": "keeper.wire.v1", "modules": modules,
           "domains": [{"server": SERVER, "domain": DOMAIN, "actor": "ana", "eligible": null}],
           "vaults": ["main"]})
}

/// Attach a double hosting `modules` to `headless`; `answer` decides how it
/// answers a call by its operation.
async fn attach(headless: &Headless, modules: &[&str], answer: fn(&str) -> Answer) -> Double {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (hang_up, hung) = oneshot::channel::<()>();
    let attach_report = report(modules);
    let recorded = Arc::clone(&seen);
    let task = tokio::spawn(async move {
        let (read, mut write) = ours.into_split();
        let (out, mut queue) = mpsc::unbounded_channel::<Value>();
        let writer = tokio::spawn(async move {
            while let Some(frame) = queue.recv().await {
                let mut bytes = serde_json::to_vec(&frame).unwrap();
                bytes.push(b'\n');
                if write.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        let mut lines = BufReader::new(read).lines();
        let hello = lines.next_line().await.unwrap().expect("keeperd's hello");
        let hello: Value = serde_json::from_str(&hello).unwrap();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["client"], "keeperd");
        out.send(attach_report).unwrap();
        tokio::pin!(hung);
        loop {
            let line = tokio::select! {
                line = lines.next_line() => line,
                _ = &mut hung => break,
            };
            let Ok(Some(line)) = line else { break };
            let frame: Value = serde_json::from_str(&line).unwrap();
            recorded.lock().unwrap().push(frame.clone());
            let call_id = frame["call_id"].clone();
            let output = json!({"ran": frame["operation"], "caller": frame["caller"],
                                "door": frame["door"], "input": frame["input"]});
            match frame["type"].as_str() {
                Some("call") => {
                    let reply = json!({"type": "reply", "call_id": call_id, "output": output});
                    match answer(frame["operation"].as_str().unwrap_or_default()) {
                        Answer::Now => out.send(reply).unwrap(),
                        Answer::After(wait) => {
                            let out = out.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(wait).await;
                                let _ = out.send(reply);
                            });
                        }
                        Answer::Hold => {}
                    }
                }
                Some("watch") => {
                    out.send(json!({"type": "event", "call_id": call_id, "seq": 1,
                                    "output": output}))
                        .unwrap();
                }
                Some("open_window") => {
                    out.send(json!({"type": "reply", "call_id": call_id,
                                    "output": {"window": "focused", "link": frame["link"]}}))
                        .unwrap();
                }
                _ => {}
            }
        }
        drop(out);
        writer.abort();
    });
    headless
        .attach_shell(theirs)
        .await
        .expect("the double attaches");
    Double {
        seen,
        hang_up: Some(hang_up),
        task,
    }
}

fn now(_: &str) -> Answer {
    Answer::Now
}

fn shell_modules() -> Vec<&'static str> {
    MODULES
        .iter()
        .filter(|(_, hosting)| *hosting == Hosting::Shell)
        .map(|(id, _)| *id)
        .collect()
}

async fn eventually(within: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    done()
}

/// The app's settings table, as keeper-core writes it.
fn keeper_db(dir: &Path, values: &[(&str, &str)]) {
    let conn = rusqlite::Connection::open(dir.join("keeper.db")).unwrap();
    conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .unwrap();
    for (key, value) in values {
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)",
            [key, value],
        )
        .unwrap();
    }
}

fn state_rows(dir: &Path) -> (Vec<(String, String)>, Vec<String>) {
    let conn = rusqlite::Connection::open(dir.join(STATE_DB)).unwrap();
    let mut rows = conn
        .prepare("SELECT key, value FROM settings ORDER BY key")
        .unwrap();
    let settings = rows
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut meta = conn.prepare("SELECT key FROM meta").unwrap();
    let meta = meta
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    (settings, meta)
}

/// E02-REQ-28, E02-REQ-29: the first open copies the keys `keeper.db`
/// holds, and only those, with the marker, into a 0600 `state.db`; a second
/// open never reads `keeper.db` again (here it is no SQLite file at all).
#[test]
fn the_first_open_copies_the_keys_once() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = private_dir();
    keeper_db(
        dir.path(),
        &[
            ("wire.enabled", "1"),
            ("wire.domains", &listed()),
            ("theme", "dark"),
        ],
    );
    let lock = lock(dir.path());
    let store = StateStore::open(&lock).expect("opens");
    assert!(store.migrated().unwrap());
    let (settings, meta) = state_rows(dir.path());
    assert_eq!(
        settings,
        vec![
            ("wire.domains".to_owned(), listed()),
            ("wire.enabled".to_owned(), "1".to_owned())
        ]
    );
    assert_eq!(meta, vec![MIGRATED.to_owned()]);
    let mode = std::fs::metadata(dir.path().join(STATE_DB))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(store.switched_on());
    assert_eq!(store.policy().domains.len(), 1);
    assert_eq!(store.daemon_mode(), keeper_daemon_api::DaemonMode::Embedded);
    drop(store);

    std::fs::write(dir.path().join("keeper.db"), b"not a database").unwrap();
    let again = StateStore::open(&lock).expect("a second open reads no keeper.db");
    assert_eq!(again.get("wire.enabled").unwrap().as_deref(), Some("1"));
    assert!(KEYS.contains(&"daemon.mode"));
}

/// E02-REQ-29: with no `keeper.db`, an empty store with the marker, and no
/// `keeper.db` is created.
#[test]
fn no_keeper_db_leaves_an_empty_store_and_creates_none() {
    let dir = private_dir();
    let lock = lock(dir.path());
    let store = StateStore::open(&lock).expect("opens");
    assert!(store.migrated().unwrap());
    let (settings, meta) = state_rows(dir.path());
    assert!(settings.is_empty());
    assert_eq!(meta, vec![MIGRATED.to_owned()]);
    assert!(!dir.path().join("keeper.db").exists());
    assert!(!store.switched_on() || keeper_wire::debug_override());
}

/// E02-REQ-05: `embedded` (the default) refuses to start.
#[tokio::test]
async fn embedded_mode_refuses_to_start() {
    let dir = private_dir();
    let refused = Headless::start(lock(dir.path()), "test".into()).err();
    assert!(matches!(refused, Some(crate::HeadlessError::Embedded)));
    assert!(!dir.path().join("wire").join("wire.sock").exists());
    DataLock::acquire(dir.path(), "after").expect("the lock is free again");
}

/// E02-REQ-30: the settings operations round-trip through `state.db` for
/// `Caller::Local`, a bad input names its field, and every wire door gets
/// the bytes of an unknown id; `describe` lists none of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settings_operations_are_local_only() {
    let (dir, headless) = start(&[("wire.enabled", "1")]);
    let local = headless.local();
    let set = local
        .call(
            "wire.settings_set",
            json!({"domains": [{"server": SERVER, "domain": DOMAIN}], "writes": "propose",
                   "surfaces": true, "web": true}),
        )
        .await
        .expect("set");
    assert_eq!(set["writes"], "propose");
    let read = local.call("wire.settings", json!({})).await.expect("read");
    assert_eq!(read, set);
    assert_eq!(read["domains"][0]["domain"], DOMAIN);
    assert_eq!(read["enabled"], true);
    assert_eq!(read["surfaces"], true);
    assert_eq!(read["web"], true);
    assert_eq!(read["daemon_mode"], "daemon");
    assert_eq!(
        headless.store().get("wire.writes").unwrap().as_deref(),
        Some("propose")
    );
    let bad = local
        .call("wire.settings_set", json!({"writes": "sometimes"}))
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidArgument);
    assert_eq!(bad.reason, "writes");
    let empty = local
        .call(
            "wire.settings_set",
            json!({"domains": [{"server": "", "domain": DOMAIN}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(empty.code, ErrorCode::InvalidArgument);
    assert_eq!(empty.reason, "domains.0.server");

    let wire = client(dir.path()).await;
    let unknown = wire
        .call("wire.nope", json!({}), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, Code::NotFound);
    for d in [Door::Cli, Door::Mcp] {
        for id in [
            "wire.settings",
            "wire.settings_set",
            "wire.proposals",
            "wire.proposal_decide",
        ] {
            let refused = wire
                .call(id, json!({"enabled": false}), door(d))
                .await
                .unwrap_err();
            assert_eq!(refused, unknown, "{id} over {d:?}");
        }
        let described = wire
            .describe(Describe {
                door: Some(d),
                detail: Some(Detail::Concise),
                ..Describe::default()
            })
            .await
            .expect("describe");
        assert!(described
            .operations
            .iter()
            .all(|e| !e.id.starts_with("wire.")));
    }
    assert_eq!(
        read["enabled"], true,
        "the wire's own refusals changed nothing"
    );
    drop(headless.stop().await);
}

/// E02-REQ-06, E02-REQ-07: with no shell, a shell-hosted operation answers
/// `UNAVAILABLE` "keeper's window is not open" before reach (its domain is
/// held by no one), and `describe` lists it `hosted: shell`; `app.*` is
/// keeperd's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_hosted_operation_answers_window_closed_with_no_shell() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.domains", &listed())]);
    let wire = client(dir.path()).await;
    for d in [Door::Cli, Door::Mcp] {
        let closed = wire
            .call("sessions.list", target(), door(d))
            .await
            .unwrap_err();
        assert_eq!(closed.code, Code::Unavailable);
        assert_eq!(closed.reason.as_deref(), Some("window_closed"));
        assert_eq!(closed.message, WINDOW_CLOSED);
    }
    let mut follow = wire
        .watch("sessions.follow", target(), door(Door::Cli))
        .await;
    let ended = follow.next().await.expect("an end").unwrap_err();
    assert_eq!(ended.reason.as_deref(), Some("window_closed"));
    let health = wire
        .call("app.health", json!({}), door(Door::Mcp))
        .await
        .expect("app.health is keeperd's");
    assert_eq!(health["state"], "serving");

    let described = wire
        .describe(Describe {
            door: Some(Door::Cli),
            detail: Some(Detail::Concise),
            ..Describe::default()
        })
        .await
        .unwrap();
    let entry = |id: &str| {
        described
            .operations
            .iter()
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("{id} listed"))
            .clone()
    };
    assert_eq!(entry("sessions.list").hosted.as_deref(), Some("shell"));
    assert_eq!(entry("graph.query").hosted.as_deref(), Some("shell"));
    assert_eq!(entry("app.health").hosted, None);
    let capabilities = headless
        .local()
        .call("app.capabilities", json!({}))
        .await
        .unwrap();
    let list = capabilities["operations"].as_array().unwrap();
    let session = list.iter().find(|o| o["id"] == "sessions.list").unwrap();
    assert_eq!(session["available"], false);
    assert_eq!(session["reason"], WINDOW_CLOSED);
    drop(headless.stop().await);
}

/// E02-REQ-08: with a double attached, `sessions.list` is relayed after the
/// steps, and the double sees the caller and the input verbatim; a write
/// refused by the mode and a domain not listed never reach it; a local call
/// reaches it as `local`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attached_shell_runs_what_the_steps_let_through() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.domains", &listed()),
        ("wire.writes", "refuse"),
    ]);
    let double = attach(&headless, &shell_modules(), now).await;
    assert_eq!(
        headless.wire().hosted("sessions.list"),
        Hosted::Shell { attached: true }
    );
    let wire = client(dir.path()).await;
    let mut input = target();
    input["limit"] = json!(3);
    let relayed = wire
        .call("sessions.list", input.clone(), door(Door::Cli))
        .await
        .expect("relayed");
    assert_eq!(relayed["ran"], "sessions.list");
    assert_eq!(relayed["caller"], "wire");
    assert_eq!(relayed["door"], "cli");
    assert_eq!(relayed["input"], input);

    let before = double.seen().len();
    let refused = wire
        .call("sessions.send", target(), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::Refused);
    assert_eq!(refused.reason.as_deref(), Some("writes_refused"));
    let unlisted = wire
        .call(
            "sessions.list",
            json!({"target": {"server": SERVER, "domain": "elsewhere"}}),
            door(Door::Mcp),
        )
        .await
        .unwrap_err();
    assert_eq!(unlisted.code, Code::NotFound);
    assert_eq!(double.seen().len(), before, "the double saw no frame");

    let local = headless
        .local()
        .call("sessions.list", target())
        .await
        .expect("a local call");
    assert_eq!(local["caller"], "local");
    assert!(local["door"].is_null());
    let frames = double.seen();
    let last = frames.last().unwrap();
    assert_eq!(last["caller"], "local");
    assert!(last.get("door").is_none(), "a local frame names no door");

    // The launcher frame reaches the attached shell.
    let opened = wire
        .open_window(Some("keeper://view/journey".into()))
        .await
        .unwrap();
    assert_eq!(opened["window"], "focused");
    double.hang_up().await;
    drop(headless.stop().await);
}

/// E02-REQ-08: the double hangs up with a call and a stream in flight: both
/// end `UNAVAILABLE` `window_closed`, and the module answers `window_closed`
/// again; the launcher answers `window_unstarted`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hang_up_ends_what_was_in_flight_window_closed() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.domains", &listed())]);
    let double = attach(&headless, &shell_modules(), |_| Answer::Hold).await;
    let wire = Arc::new(client(dir.path()).await);
    let mut follow = wire
        .watch("sessions.follow", target(), door(Door::Cli))
        .await;
    let first = follow.next().await.expect("an event").expect("ok");
    assert_eq!(first["ran"], "sessions.follow");
    let held = {
        let wire = Arc::clone(&wire);
        tokio::spawn(async move { wire.call("sessions.list", target(), door(Door::Cli)).await })
    };
    assert!(
        eventually(Duration::from_secs(5), || double
            .seen()
            .iter()
            .any(|f| f["operation"] == "sessions.list"))
        .await
    );
    double.hang_up().await;
    let ended = held.await.unwrap().unwrap_err();
    assert_eq!(ended.reason.as_deref(), Some("window_closed"));
    let stream_end = follow.next().await.expect("an end").unwrap_err();
    assert_eq!(stream_end.reason.as_deref(), Some("window_closed"));
    assert!(eventually(Duration::from_secs(5), || !headless.link().attached()).await);
    let again = wire
        .call("sessions.list", target(), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(again.reason.as_deref(), Some("window_closed"));
    let unstarted = wire.open_window(None).await.unwrap_err();
    assert_eq!(unstarted.code, Code::Unavailable);
    assert_eq!(unstarted.reason.as_deref(), Some("window_unstarted"));
    drop(headless.stop().await);
}

/// A second shell is refused while one is attached.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_shell_is_refused() {
    let (_dir, headless) = start(&[]);
    let double = attach(&headless, &["sessions"], now).await;
    let (_ours, theirs) = UnixStream::pair().unwrap();
    let refused = headless.attach_shell(theirs).await;
    assert!(matches!(refused, Err(crate::shell::AttachError::Attached)));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// E02-REQ-11: the stop ends an open proxied stream with `end`
/// (`stopping`), answers a proxied command still running with the double's
/// own output, unlinks the socket and frees the lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_ends_streams_and_finishes_a_slow_command() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.domains", &listed()),
        ("wire.writes", "apply"),
    ]);
    let double = attach(&headless, &shell_modules(), |op| {
        if op == "sessions.send" {
            Answer::After(Duration::from_millis(500))
        } else {
            Answer::Now
        }
    })
    .await;
    let wire = Arc::new(client(dir.path()).await);
    let mut follow = wire
        .watch("sessions.follow", target(), door(Door::Cli))
        .await;
    follow.next().await.expect("an event").expect("ok");
    let slow = {
        let wire = Arc::clone(&wire);
        tokio::spawn(async move { wire.call("sessions.send", target(), door(Door::Cli)).await })
    };
    assert!(
        eventually(Duration::from_secs(5), || double
            .seen()
            .iter()
            .any(|f| f["operation"] == "sessions.send"))
        .await
    );
    let socket = headless.socket().to_path_buf();
    let stopping = tokio::spawn(headless.stop());
    let end = follow.next().await.expect("an end").unwrap_err();
    assert_eq!(end.code, Code::Unavailable);
    assert_eq!(end.reason.as_deref(), Some("stopping"));
    let answered = slow.await.unwrap().expect("the double's answer");
    assert_eq!(answered["ran"], "sessions.send");
    let lock = tokio::time::timeout(Duration::from_secs(10), stopping)
        .await
        .expect("the stop ends")
        .unwrap();
    assert!(!socket.exists(), "the socket is unlinked");
    assert!(
        DataLock::acquire(dir.path(), "during").is_err(),
        "the stop hands the lock back held"
    );
    drop(lock);
    DataLock::acquire(dir.path(), "after").expect("the lock is free");
    double.hang_up().await;
}

/// E02-REQ-30: `wire.proposals` reads the ledger; `wire.proposal_decide`
/// refuses one it lacks and runs the module's own `decide` locally, with
/// the digest the person saw.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proposal_is_decided_through_its_modules_decide() {
    let (dir, headless) = start(&[]);
    let record = json!({"proposal_id": "p1", "revision": "r1", "digest": "old",
                        "server": SERVER, "domain": DOMAIN, "at_ms": 1,
                        "expires_at_ms": null, "door": "mcp", "bytes": 10, "gated": false});
    std::fs::write(
        keeper_graph::wire_host::record_path(dir.path()),
        format!("{record}\n"),
    )
    .unwrap();
    let local = headless.local();
    let ledger = local.call("wire.proposals", json!({})).await.unwrap();
    assert_eq!(ledger["entries"][0]["module"], "graph");
    assert_eq!(ledger["entries"][0]["proposal_id"], "p1");
    let unknown = local
        .call(
            "wire.proposal_decide",
            json!({"proposal_id": "p9", "revision": "r1", "digest": "d", "approve": true}),
        )
        .await
        .unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);

    let double = attach(&headless, &shell_modules(), now).await;
    let decided = local
        .call(
            "wire.proposal_decide",
            json!({"proposal_id": "p1", "revision": "r1", "digest": "seen", "approve": true}),
        )
        .await
        .unwrap();
    assert_eq!(decided["operation"], "graph.decide");
    let sent = &decided["answer"]["input"];
    assert_eq!(sent["proposal_digest"], "seen");
    assert_eq!(sent["decision"], "approve");
    assert_eq!(decided["answer"]["caller"], "local");
    double.hang_up().await;
    drop(headless.stop().await);
}

/// The keeperd matrix (E02-REQ-12, E02-REQ-21, INV-3): every `decide` and
/// `secret` operation of the real composition, `wire.*` among them, is the
/// bytes of an unknown id on both doors, shell attached or not; and every
/// frame the double receives from a wire caller says `wire`, with the door
/// the caller declared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wall_holds_and_no_wire_frame_reaches_the_shell_as_local() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.domains", &listed()),
        ("wire.writes", "apply"),
        ("wire.vaults", "[\"main\"]"),
    ]);
    let wire = client(dir.path()).await;
    let unknown = wire
        .call("app.nope", json!({}), door(Door::Cli))
        .await
        .unwrap_err();
    let walled: Vec<&str> = headless
        .runtime()
        .catalogue()
        .into_iter()
        .filter(|spec| matches!(spec.effect, Effect::Decide | Effect::Secret))
        .map(|spec| spec.id)
        .collect();
    assert!(walled.contains(&"wire.settings_set"));
    assert!(walled.contains(&"graph.decide"));
    let check = |answers: Vec<(String, WireError)>| {
        for (id, error) in answers {
            assert_eq!(error, unknown, "{id}");
        }
    };
    let mut answers = Vec::new();
    for d in [Door::Cli, Door::Mcp] {
        for id in &walled {
            let error = wire.call(id, target(), door(d)).await.unwrap_err();
            answers.push(((*id).to_owned(), error));
        }
    }
    check(answers);

    let double = attach(&headless, &shell_modules(), now).await;
    let mut answers = Vec::new();
    for d in [Door::Cli, Door::Mcp] {
        for id in &walled {
            let error = wire.call(id, target(), door(d)).await.unwrap_err();
            answers.push(((*id).to_owned(), error));
        }
        for id in ["sessions.list", "graph.status", "agents.list", "hq.status"] {
            wire.call(id, target(), door(d)).await.expect(id);
        }
        wire.call("notes.list", json!({"vault": "main"}), door(d))
            .await
            .expect("notes.list");
        wire.call("sessions.send", target(), door(Door::Cli))
            .await
            .expect("sessions.send");
    }
    check(answers);
    let frames = double.seen();
    assert!(frames.len() >= 10, "{frames:?}");
    for frame in &frames {
        assert_eq!(frame["caller"], "wire", "{frame}");
        assert!(
            matches!(frame["door"].as_str(), Some("cli" | "mcp")),
            "{frame}"
        );
        let walled_op = frame["operation"]
            .as_str()
            .is_some_and(|op| walled.contains(&op));
        assert!(!walled_op, "a walled operation reached the shell: {frame}");
    }
    assert!(frames.iter().any(|f| f["door"] == "mcp"));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// The composition's ids: the bound list of the embedded core and `wire`;
/// each proxy holds exactly its module's `-api` catalogue; no operation opens
/// or focuses a window (E02-REQ-33).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_composition_is_the_bound_list_and_wire() {
    let (_dir, headless) = start(&[]);
    let answer = headless
        .local()
        .call("app.modules", json!({}))
        .await
        .unwrap();
    let ids: BTreeSet<String> = answer["modules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect();
    let mut expected: BTreeSet<String> = BOUND.iter().map(|id| (*id).to_owned()).collect();
    expected.insert("wire".to_owned());
    assert_eq!(ids, expected);
    let listed: BTreeSet<String> = MODULES.iter().map(|(id, _)| (*id).to_owned()).collect();
    assert_eq!(listed, expected, "every manifest module is in the list");

    let catalogue_ids = headless.runtime().catalogue();
    for module in shell_modules() {
        let proxied: Vec<&str> = catalogue_ids
            .iter()
            .filter(|spec| spec.module() == module)
            .map(|spec| spec.id)
            .collect();
        let mut own: Vec<&str> = catalogue(module).unwrap().iter().map(|s| s.id).collect();
        own.sort_unstable();
        assert_eq!(proxied, own, "{module}");
    }
    for spec in &catalogue_ids {
        let id = spec.id.to_ascii_lowercase();
        assert!(
            !id.contains("window") && !id.contains("focus"),
            "{} opens or focuses a window",
            spec.id
        );
    }
    drop(headless.stop().await);
}

/// The real shell crate's sources, relative to its `src/`.
fn shell_sources() -> Vec<(String, String)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../keeper/src");
    let mut found = Vec::new();
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("the shell's sources") {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let relative = path.strip_prefix(&root).unwrap().display().to_string();
                found.push((relative, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    assert!(found.len() > 50, "the shell crate's sources");
    found
}

/// E02-REQ-09: the real manifest holds against the real shell sources; a
/// manifest that gives `a2ui/a2ui.db` to the daemon names `a2ui_store.rs`.
#[test]
fn the_shell_opens_no_store_the_daemon_owns() {
    let sources = shell_sources();
    let found = manifest::violations(STORES, &sources);
    assert!(
        found.is_empty(),
        "{}",
        found
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
    let moved: Vec<Store> = STORES
        .iter()
        .map(|store| {
            let mut store = *store;
            if store.path == "a2ui/a2ui.db" {
                store.owner = Owner::Daemon;
            }
            store
        })
        .collect();
    let found = manifest::violations(&moved, &sources);
    assert!(
        found
            .iter()
            .any(|v| v.file == "a2ui_store.rs" && v.store == "a2ui/a2ui.db"),
        "{found:?}"
    );
}

/// E02-REQ-09: every store's module is a module of the manifest, every
/// daemon store belongs to a daemon-hosted module, and `daemon.stores` names
/// exactly the daemon's stores.
#[test]
fn every_daemon_store_belongs_to_a_daemon_hosted_module() {
    for store in STORES.iter().filter(|s| s.owner == Owner::Daemon) {
        let module = store.module.expect("a daemon store's module");
        assert!(
            MODULES
                .iter()
                .any(|(id, hosting)| *id == module && *hosting == Hosting::Daemon),
            "{}",
            store.path
        );
    }
    for store in STORES {
        if let Some(module) = store.module {
            assert!(
                MODULES.iter().any(|(id, _)| *id == module),
                "{} names module {module}, which the manifest does not list",
                store.path
            );
        }
    }
    assert_eq!(owned_stores(), ["wire/state.db", "wire/proposals.jsonl"]);
    for allowance in manifest::EMBEDDED_ONLY {
        assert!(STORES
            .iter()
            .any(|s| s.path == allowance.store && s.owner == Owner::Daemon));
        assert!(allowance.why.contains("D2.3"));
    }
}
