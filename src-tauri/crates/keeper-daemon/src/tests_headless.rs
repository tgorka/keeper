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

use keeper_ports::companion::{ProjectRecord, ThreadRecord};
use keeper_testkit::companion::{FakeCompanionServer, Script};

use crate::headless::{catalogue, owned_stores, Headless};
use crate::manifest::{self, Hosting, Owner, MODULES, STORES};
use crate::state::{StateStore, KEYS, MIGRATED, MIGRATED_AGENTS, STATE_DB};

const SERVER: &str = "https://hq.example";
const DOMAIN: &str = "work";
const WINDOW_CLOSED: &str = "keeper's window is not open";

/// The bound list of the embedded core with an `Hq`, `wire` included: one
/// list for both hosts (story E02 S3).
use crate::tests::desktop_tests::BOUND;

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
    let headless =
        Headless::start_with(lock, "test-build".into(), limits, None).expect("keeperd starts");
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

/// The ticked vault the double reports holding (story E05 S1: `notes`, the
/// one module keeper's window still hosts, is the relay's subject).
const VAULT: &str = "main";

fn vault() -> Value {
    json!({"vault": VAULT})
}

/// The wire caller's view of a proxied stream: keeperd's shell channel
/// itself (no shell-hosted module has a stream since story E05 S1), as
/// `ShellHosted`'s stream handler opens it.
fn relayed_watch(
    headless: &Headless,
    operation: &str,
    input: Value,
    door: keeper_runtime_api::Door,
) -> keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply> {
    headless.link().watch(
        "notes",
        operation,
        input,
        &keeper_runtime_api::Caller::Wire { door },
    )
}

/// The next item of a proxied stream, within five seconds.
async fn next(
    stream: &mut keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply>,
) -> keeper_runtime_api::Reply {
    use std::future::poll_fn;
    tokio::time::timeout(
        Duration::from_secs(5),
        poll_fn(|cx| futures_core::Stream::poll_next(stream.as_mut(), cx)),
    )
    .await
    .expect("within five seconds")
    .expect("an item")
}

/// What the double does with a frame.
#[derive(Clone)]
enum Answer {
    /// At once: a call's `reply` (or a stream's one event) echoing what it
    /// saw.
    Now,
    /// The same, after this long.
    After(Duration),
    /// Never.
    Hold,
    /// This wire error: a call's `reply`, or a stream's `end`.
    Error(Value),
}

/// A test double of keeper's window on the shell channel: it says `hello`,
/// reads keeperd's, sends its report, records every frame it is sent (`cancel`
/// included), answers each frame as `answer` says, sends what a test pushes
/// (a `domains` update), and hangs up on demand.
struct Double {
    seen: Arc<Mutex<Vec<Value>>>,
    out: mpsc::UnboundedSender<Value>,
    hang_up: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Double {
    fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    /// The `call_id` keeperd gave the first frame for `operation`.
    fn call_id_of(&self, operation: &str) -> String {
        self.seen()
            .iter()
            .find(|f| f["operation"] == operation)
            .and_then(|f| f["call_id"].as_str())
            .unwrap_or_else(|| panic!("no frame for {operation}"))
            .to_owned()
    }

    /// Whether keeperd sent `cancel` for `call_id`.
    fn cancelled(&self, call_id: &str) -> bool {
        self.seen()
            .iter()
            .any(|f| f["type"] == "cancel" && f["call_id"] == call_id)
    }

    /// Send `frame` to keeperd, as the shell.
    fn push(&self, frame: Value) {
        self.out.send(frame).unwrap();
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
/// answers each `call`, `watch` and `open_window` frame.
async fn attach(headless: &Headless, modules: &[&str], answer: fn(&Value) -> Answer) -> Double {
    let (ours, theirs) = UnixStream::pair().expect("a socket pair");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (hang_up, hung) = oneshot::channel::<()>();
    let attach_report = report(modules);
    let recorded = Arc::clone(&seen);
    let (out, mut queue) = mpsc::unbounded_channel::<Value>();
    let pushed = out.clone();
    let task = tokio::spawn(async move {
        let (read, mut write) = ours.into_split();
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
        // Story E02 S3: the shell speaks first; keeperd's connection answers
        // with its catalogue, then the shell attaches.
        out.send(json!({"type": "hello", "wire": ["keeper.wire.v1"],
                        "client": "keeper-shell-double"}))
            .unwrap();
        let hello = lines.next_line().await.unwrap().expect("keeperd's hello");
        let hello: Value = serde_json::from_str(&hello).unwrap();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["wire"], "keeper.wire.v1");
        assert!(
            hello["catalogue_digest"]
                .as_str()
                .is_some_and(|digest| !digest.is_empty()),
            "{hello}"
        );
        assert!(hello.get("state").is_none(), "{hello}");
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
            let echo = json!({"ran": frame["operation"], "caller": frame["caller"],
                              "door": frame["door"], "input": frame["input"]});
            let kind = frame["type"].as_str().unwrap_or_default().to_owned();
            if !matches!(kind.as_str(), "call" | "watch" | "open_window") {
                continue;
            }
            let ok = |output: Value| match kind.as_str() {
                "watch" => json!({"type": "event", "call_id": call_id, "seq": 1,
                                  "output": output}),
                _ => json!({"type": "reply", "call_id": call_id, "output": output}),
            };
            let failed = |error: Value| match kind.as_str() {
                "watch" => json!({"type": "end", "call_id": call_id, "error": error}),
                _ => json!({"type": "reply", "call_id": call_id, "error": error}),
            };
            let echo = if kind == "open_window" {
                json!({"window": "focused", "link": frame["link"], "shell": "said more"})
            } else {
                echo
            };
            match answer(&frame) {
                Answer::Now => out.send(ok(echo)).unwrap(),
                Answer::Error(error) => out.send(failed(error)).unwrap(),
                Answer::After(wait) => {
                    let out = out.clone();
                    let reply = ok(echo);
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        let _ = out.send(reply);
                    });
                }
                Answer::Hold => {}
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
        out: pushed,
        hang_up: Some(hang_up),
        task,
    }
}

fn now(_: &Value) -> Answer {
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
            // Never copied (D-52): a consent for a group is given here alone.
            ("wire.group_domains", &listed()),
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
    assert_eq!(meta, vec![MIGRATED.to_owned(), MIGRATED_AGENTS.to_owned()]);
    let mode = std::fs::metadata(dir.path().join(STATE_DB))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(store.switched_on());
    assert_eq!(store.policy().domains.len(), 1);
    assert!(store.policy().group_domains.is_empty());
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
    assert_eq!(meta, vec![MIGRATED.to_owned(), MIGRATED_AGENTS.to_owned()]);
    assert!(!dir.path().join("keeper.db").exists());
    assert!(!store.switched_on() || keeper_wire::debug_override());
}

/// E02-REQ-05: `embedded` (the default) refuses to start, and creates
/// nothing: no `wire/`, no `state.db`, no migration marker. A later start
/// with `daemon.mode=daemon` in `keeper.db` migrates then.
#[tokio::test]
async fn embedded_mode_refuses_to_start_and_creates_nothing() {
    let dir = private_dir();
    keeper_db(dir.path(), &[("wire.enabled", "1")]);
    let refused = Headless::start(lock(dir.path()), "test".into()).err();
    assert!(matches!(refused, Some(crate::HeadlessError::Embedded)));
    assert!(!dir.path().join("wire").exists(), "no wire/ is created");
    DataLock::acquire(dir.path(), "after").expect("the lock is free again");

    let conn = rusqlite::Connection::open(dir.path().join("keeper.db")).unwrap();
    conn.execute(
        "INSERT INTO settings(key, value) VALUES ('daemon.mode', 'daemon')",
        [],
    )
    .unwrap();
    drop(conn);
    let headless = Headless::start(lock(dir.path()), "test".into()).expect("daemon mode starts");
    let (settings, meta) = state_rows(dir.path());
    assert_eq!(meta, vec![MIGRATED.to_owned(), MIGRATED_AGENTS.to_owned()]);
    assert!(settings.contains(&("wire.enabled".to_owned(), "1".to_owned())));
    assert!(settings.contains(&("daemon.mode".to_owned(), "daemon".to_owned())));
    drop(headless.stop().await);
}

/// E03-REQ-02 (story E03 S1): started by the service manager, `embedded`
/// (the default, and an explicit value) is no refusal: `keeperd` serves,
/// migrates once as any first start does, and writes no `daemon.mode`.
#[tokio::test]
async fn the_service_start_serves_in_embedded_mode_and_writes_no_mode() {
    let dir = private_dir();
    keeper_db(dir.path(), &[("wire.enabled", "1")]);
    let headless = Headless::start_service(lock(dir.path()), "test".into(), None)
        .expect("the service starts in embedded mode");
    assert!(headless.socket().exists(), "wire.sock is bound");
    assert!(headless.store().switched_on());
    let (settings, meta) = state_rows(dir.path());
    assert_eq!(meta, vec![MIGRATED.to_owned(), MIGRATED_AGENTS.to_owned()]);
    assert!(
        !settings.iter().any(|(key, _)| key == "daemon.mode"),
        "{settings:?}"
    );
    drop(headless.stop().await);

    let lock = lock(dir.path());
    seed(&lock, &[("daemon.mode", "embedded")]);
    let headless = Headless::start_service(lock, "test".into(), None)
        .expect("an explicit embedded is no refusal");
    assert_eq!(
        headless.store().get("daemon.mode").unwrap().as_deref(),
        Some("embedded")
    );
    drop(headless.stop().await);
}

/// Neon review MED 5 (story E03 S1), closed by D2.3: after the one-time copy
/// at the first `keeperd --service` start, a wire switch changed in keeper's
/// window — the embedded host's Settings (`wire.settings_set` over its local
/// dispatcher, into `wire/state.db`) — is what the next `keeperd --service`
/// serves, off and on alike. Nothing reads `keeper.db` for it again.
#[tokio::test]
async fn a_switch_changed_in_the_window_reaches_the_next_service_start() {
    use std::sync::OnceLock;

    use crate::{Core, HostState, Start, StateSlot};

    let dir = private_dir();
    keeper_db(dir.path(), &[("wire.enabled", "1")]);
    let headless =
        Headless::start_service(lock(dir.path()), "test".into(), None).expect("the service starts");
    assert!(headless.store().switched_on(), "the copy carried it over");
    drop(headless.stop().await);

    // keeper.db now says the opposite of what the window will set: it must
    // never be read again.
    for (in_window, keeper_db_says) in [(false, "1"), (true, "0")] {
        rusqlite::Connection::open(dir.path().join("keeper.db"))
            .unwrap()
            .execute(
                "UPDATE settings SET value = ?1 WHERE key = 'wire.enabled'",
                [keeper_db_says],
            )
            .unwrap();
        // keeper's window in embedded mode: the core's host under the lock,
        // its Settings writing through `wire.settings_set`.
        {
            let lock = lock(dir.path());
            let slot = StateSlot {
                store: Box::leak(Box::new(OnceLock::new())),
                host: HostState::Embedded,
            };
            let store = Arc::new(StateStore::open(&lock).expect("wire/state.db opens"));
            assert!(slot.store.set(store).is_ok());
            let core = Core::start(Start {
                build: "test-build".to_owned(),
                reserved_actions: Vec::new(),
                a2ui: None,
                state: Some(slot),
                companion: None,
            })
            .expect("the window's core starts");
            core.local()
                .call("wire.settings_set", json!({ "enabled": in_window }))
                .await
                .expect("Settings switches the wire");
            drop(core);
        }
        let headless = Headless::start_service(lock(dir.path()), "test".into(), None)
            .expect("the service starts again");
        assert_eq!(
            headless.store().switched_on(),
            in_window,
            "keeperd --service serves what the window set, not keeper.db's {keeper_db_says}"
        );
        drop(headless.stop().await);
    }
}

/// Review LOW 4: an existing `wire/state.db` is narrowed to 0600; a
/// symbolic link in its place is refused, and its target is untouched.
#[test]
fn the_state_store_is_narrowed_and_never_followed() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = private_dir();
    let lock = lock(dir.path());
    drop(StateStore::open(&lock).unwrap());
    let path = dir.path().join(STATE_DB);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    drop(StateStore::open(&lock).unwrap());
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let elsewhere = dir.path().join("elsewhere.db");
    std::fs::write(&elsewhere, b"").unwrap();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    assert!(StateStore::open(&lock).is_err(), "a symlink is refused");
    let mode = std::fs::metadata(&elsewhere).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644, "its target is untouched");
    assert_eq!(std::fs::read(&elsewhere).unwrap(), b"");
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
    // `wire.web` is on (set above): the Web door answers as the others.
    for d in [Door::Cli, Door::Mcp, Door::Web] {
        for id in [
            "wire.settings",
            "wire.settings_set",
            "wire.proposals",
            "wire.proposal_decide",
            // The window's alone: what a proposal changes, and what is there now.
            "proposal_statuses",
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
/// `UNAVAILABLE` "keeper's window is not open" before reach, and `describe`
/// lists it `hosted: shell`; `app.*` is keeperd's own, and since story E05
/// S1 so are the domains' modules (`graph`, `sessions`), never
/// `window_closed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_hosted_operation_answers_window_closed_with_no_shell() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.domains", &listed()),
        ("wire.vaults", "[\"main\"]"),
    ]);
    let wire = client(dir.path()).await;
    // Review LOW 5: switched on at the start, the first connection already
    // meets the catalogue.
    assert!(wire.server_hello().state.is_none());
    for d in [Door::Cli, Door::Mcp] {
        let closed = wire.call("notes.list", vault(), door(d)).await.unwrap_err();
        assert_eq!(closed.code, Code::Unavailable);
        assert_eq!(closed.reason.as_deref(), Some("window_closed"));
        assert_eq!(closed.message, WINDOW_CLOSED);
        // keeperd's own, with no domain held here: reach, never the window.
        let held_by_none = wire
            .call("sessions.list", target(), door(d))
            .await
            .unwrap_err();
        assert_eq!(held_by_none.code, Code::NotFound);
    }
    let mut follow = relayed_watch(
        &headless,
        "notes.follow",
        vault(),
        keeper_runtime_api::Door::Cli,
    );
    let ended = next(&mut follow).await.unwrap_err();
    assert_eq!(ended.reason, "window_closed");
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
    assert_eq!(entry("notes.list").hosted.as_deref(), Some("shell"));
    assert_eq!(entry("sessions.list").hosted, None);
    assert_eq!(entry("graph.query").hosted, None);
    assert_eq!(entry("app.health").hosted, None);
    let capabilities = headless
        .local()
        .call("app.capabilities", json!({}))
        .await
        .unwrap();
    let list = capabilities["operations"].as_array().unwrap();
    let notes = list.iter().find(|o| o["id"] == "notes.list").unwrap();
    assert_eq!(notes["available"], false);
    assert_eq!(notes["reason"], WINDOW_CLOSED);
    let session = list.iter().find(|o| o["id"] == "sessions.list").unwrap();
    assert_eq!(session["available"], true);
    drop(headless.stop().await);
}

/// E02-REQ-08: with a double attached, `notes.list` is relayed after the
/// steps, and the double sees the caller and the input verbatim; a write
/// refused by the mode and a vault not ticked never reach it; a local call
/// reaches it as `local`; a domain module's call never reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attached_shell_runs_what_the_steps_let_through() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.domains", &listed()),
        ("wire.vaults", "[\"main\"]"),
        ("wire.writes", "refuse"),
    ]);
    let double = attach(&headless, &shell_modules(), now).await;
    assert_eq!(
        headless.wire().hosted("notes.list"),
        Hosted::Shell { attached: true }
    );
    assert_eq!(headless.wire().hosted("sessions.list"), Hosted::Here);
    let wire = client(dir.path()).await;
    let mut input = vault();
    input["limit"] = json!(3);
    let relayed = wire
        .call("notes.list", input.clone(), door(Door::Cli))
        .await
        .expect("relayed");
    assert_eq!(relayed["ran"], "notes.list");
    assert_eq!(relayed["caller"], "wire");
    assert_eq!(relayed["door"], "cli");
    assert_eq!(relayed["input"], input);

    let before = double.seen().len();
    let refused = wire
        .call(
            "notes.create",
            json!({"vault": VAULT, "title": "t"}),
            door(Door::Cli),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::Refused);
    assert_eq!(refused.reason.as_deref(), Some("writes_refused"));
    let unticked = wire
        .call("notes.list", json!({"vault": "elsewhere"}), door(Door::Mcp))
        .await
        .unwrap_err();
    assert_eq!(unticked.code, Code::NotFound);
    let not_the_windows = wire
        .call("sessions.list", target(), door(Door::Cli))
        .await
        .unwrap_err();
    assert_ne!(not_the_windows.reason.as_deref(), Some("window_closed"));
    assert_eq!(double.seen().len(), before, "the double saw no frame");

    let local = headless
        .local()
        .call("notes.list", vault())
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
    // A fixed acknowledgement, never what the shell said (KD/AD-17).
    assert_eq!(opened, json!({"window": "focused"}));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// Companion E04 S4: the switch is the file's, so an off and on through one
/// handle is seen through another, and a start after it counts on.
#[test]
fn an_off_and_on_through_another_handle_moves_the_switch() {
    let dir = private_dir();
    let lock = lock(dir.path());
    let open = || StateStore::open(&lock).expect("opens");
    let (one, other) = (open(), open());
    assert_eq!(one.switch(), None);
    one.set("wire.enabled", "1").expect("on");
    let before = one.switch();
    assert!(before.is_some());
    assert_eq!(other.switch(), before);
    one.set("wire.writes", "propose").expect("another setting");
    assert_eq!(one.switch(), before, "only the switch moves it");

    other.set("wire.enabled", "0").expect("off");
    assert_eq!(one.switch(), None);
    other.set("wire.enabled", "1").expect("on");
    let after = one.switch();
    assert!(after.is_some() && after != before, "{before:?} {after:?}");
    other.remove("wire.enabled").expect("unset is off");
    other.set("wire.enabled", "1").expect("on");
    let again = open().switch();
    assert!(again.is_some() && ![before, after].contains(&again));
    assert_eq!(one.switch(), again);
}

/// Companion E04 S4: the person switches the wire off and on again before
/// keeperd's follower of the setting has run, so its listener's mode never
/// moved. The connection whose reads came before that opens nothing and ends;
/// the next one opens. (One thread, so that the follower has no other to run on.)
#[tokio::test]
async fn off_and_on_before_the_follower_ran_opens_nothing_for_what_was_read_before() {
    let (dir, headless) = start(&[("wire.enabled", "1")]);
    let double = attach(&headless, &["notes"], now).await;
    let opened = || {
        let frames = double.seen();
        let opens = frames.iter().filter(|frame| frame["type"] == "open_window");
        opens.count()
    };
    let link = || Some("keeper://view/journey".to_owned());
    let wire = client(dir.path()).await;
    wire.open_window(link()).await.expect("opens");
    assert_eq!(opened(), 1);

    let local = headless.local();
    for enabled in [false, true] {
        local
            .call("wire.settings_set", json!({ "enabled": enabled }))
            .await
            .expect("the person's switch");
    }
    let refused = wire.open_window(link()).await.expect_err("read before");
    assert_eq!(refused.code, Code::Unavailable);
    assert_eq!(refused.reason.as_deref(), Some("switched_on"));
    assert_eq!(opened(), 1);
    assert!(eventually(Duration::from_secs(5), || wire.is_closed()).await);

    let since = client(dir.path()).await;
    since.open_window(link()).await.expect("opens again");
    assert_eq!(opened(), 2);
    double.hang_up().await;
    drop(headless.stop().await);
}

/// E02-REQ-08: the double hangs up with a call and a stream in flight: both
/// end `UNAVAILABLE` `window_closed`, and the module answers `window_closed`
/// again; the launcher answers `window_unstarted`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hang_up_ends_what_was_in_flight_window_closed() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let double = attach(&headless, &shell_modules(), |frame| {
        if frame["type"] == "watch" {
            Answer::Now
        } else {
            Answer::Hold
        }
    })
    .await;
    let wire = Arc::new(client(dir.path()).await);
    let mut follow = relayed_watch(
        &headless,
        "notes.follow",
        vault(),
        keeper_runtime_api::Door::Cli,
    );
    let first = next(&mut follow).await.expect("ok");
    assert_eq!(first["ran"], "notes.follow");
    let held = {
        let wire = Arc::clone(&wire);
        tokio::spawn(async move { wire.call("notes.list", vault(), door(Door::Cli)).await })
    };
    assert!(
        eventually(Duration::from_secs(5), || double
            .seen()
            .iter()
            .any(|f| f["operation"] == "notes.list"))
        .await
    );
    double.hang_up().await;
    let ended = held.await.unwrap().unwrap_err();
    assert_eq!(ended.reason.as_deref(), Some("window_closed"));
    let stream_end = next(&mut follow).await.unwrap_err();
    assert_eq!(stream_end.reason, "window_closed");
    assert!(eventually(Duration::from_secs(5), || !headless.link().attached()).await);
    let again = wire
        .call("notes.list", vault(), door(Door::Cli))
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
    let double = attach(&headless, &["notes"], now).await;
    let (_ours, theirs) = UnixStream::pair().unwrap();
    let refused = headless.attach_shell(theirs).await;
    assert!(matches!(refused, Err(crate::shell::AttachError::Attached)));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// E02-REQ-11: the stop ends an open stream with `end` (`stopping`),
/// answers a proxied command still running with the double's own output,
/// unlinks the socket and frees the lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_ends_streams_and_finishes_a_slow_command() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.vaults", "[\"main\"]"),
        ("wire.surfaces", "on"),
        ("wire.writes", "apply"),
    ]);
    let double = attach(&headless, &shell_modules(), |frame| {
        if frame["operation"] == "notes.create" {
            Answer::After(Duration::from_millis(500))
        } else {
            Answer::Now
        }
    })
    .await;
    let wire = Arc::new(client(dir.path()).await);
    // keeperd's own stream (story E05 S1: no shell-hosted module streams).
    let drawn = wire
        .call("a2ui.surface_upsert", upsert("s_stop"), door(Door::Mcp))
        .await
        .expect("drawn");
    let mut follow = wire
        .watch(
            "a2ui.state_watch",
            json!({"surface_id": "s_stop", "owner_token": drawn["owner_token"]}),
            door(Door::Cli),
        )
        .await;
    follow.next().await.expect("an event").expect("ok");
    let slow = {
        let wire = Arc::clone(&wire);
        tokio::spawn(async move {
            wire.call(
                "notes.create",
                json!({"vault": VAULT, "title": "t"}),
                door(Door::Cli),
            )
            .await
        })
    };
    assert!(
        eventually(Duration::from_secs(5), || double
            .seen()
            .iter()
            .any(|f| f["operation"] == "notes.create"))
        .await
    );
    let socket = headless.socket().to_path_buf();
    let stopping = tokio::spawn(headless.stop());
    let end = loop {
        match follow.next().await.expect("an end") {
            Ok(_) => continue,
            Err(end) => break end,
        }
    };
    assert_eq!(end.code, Code::Unavailable);
    assert_eq!(end.reason.as_deref(), Some("stopping"));
    let answered = slow.await.unwrap().expect("the double's answer");
    assert_eq!(answered["ran"], "notes.create");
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
/// refuses one it lacks and runs the module's own `decide` locally — since
/// story E05 S1 on keeperd's own graph module, never the window's
/// (`tests_replicas` decides one over a real `Hq`).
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
    // The ledger says that a proposal was made, and nothing of what it changes.
    let said: Vec<&str> = ledger["entries"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let of_the_record = [
        "bytes",
        "digest",
        "domain",
        "door",
        "expires_at_ms",
        "gated",
        "made_at_ms",
        "module",
        "proposal_id",
        "revision",
        "server",
    ];
    assert!(
        said.iter().all(|key| of_the_record.contains(key)),
        "{said:?}"
    );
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
        .await;
    // No `Hq` here: keeperd's graph module is bound to no domain, so its
    // own decide does not run; the window is never asked.
    assert!(decided.is_err(), "{decided:?}");
    assert!(
        double
            .seen()
            .iter()
            .all(|f| f["operation"] != "graph.decide"),
        "{:?}",
        double.seen()
    );
    double.hang_up().await;
    drop(headless.stop().await);
}

/// D-80: what a result handed in is tied to is in the ledger's answer, so Settings can
/// show it; and the person's approval of it is noted before the decision goes, so that a
/// stop of keeper after it loses nothing. A rejection, and a file nobody handed in, leave
/// no note.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_of_a_hand_in_is_noted_before_it_is_sent() {
    let (dir, headless) = start(&[]);
    let record = |id: &str, more: Value| {
        let mut record = json!({"proposal_id": id, "revision": "1", "digest": "d",
                                "server": SERVER, "domain": DOMAIN, "at_ms": 1,
                                "expires_at_ms": null, "door": "mcp", "bytes": 10, "gated": false,
                                "module": "files"});
        let all = record.as_object_mut().unwrap();
        all.extend(more.as_object().cloned().unwrap());
        record.to_string()
    };
    let handed = json!({"entry_id": "e1", "place": "n1", "sources": ["n2", "n3"]});
    let lines = [
        record("plain", json!({})),
        record("kept", json!({"hand_in": handed})),
        record("refused", json!({"hand_in": handed})),
    ];
    let path = keeper_graph::wire_host::record_path(dir.path());
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    let local = headless.local();
    let ledger = local.call("wire.proposals", json!({})).await.unwrap();
    assert_eq!(ledger["entries"][1]["hand_in"], handed, "{ledger}");
    assert_eq!(ledger["entries"][0].get("hand_in"), None);

    for (id, approve) in [("plain", true), ("refused", false), ("kept", true)] {
        // No `Hq` here: the decision itself reaches no server.
        let decided = local
            .call(
                "wire.proposal_decide",
                json!({"proposal_id": id, "revision": "1", "digest": "d", "approve": approve}),
            )
            .await;
        assert!(decided.is_err(), "{decided:?}");
    }
    let after = std::fs::read_to_string(&path).unwrap();
    let noted: Vec<Value> = after
        .lines()
        .skip(lines.len())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let approved = json!({"hand_in": "approved", "proposal_id": "kept", "revision": "1"});
    assert_eq!(noted, [approved]);
    // The note is no proposal.
    let ledger = local.call("wire.proposals", json!({})).await.unwrap();
    assert_eq!(ledger["entries"].as_array().unwrap().len(), lines.len());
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
        ("wire.web", "on"),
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
    assert!(walled.contains(&"graph.export"));
    let check = |answers: Vec<(String, WireError)>| {
        for (id, error) in answers {
            assert_eq!(error, unknown, "{id}");
        }
    };
    let mut answers = Vec::new();
    for d in [Door::Cli, Door::Mcp, Door::Web] {
        for id in &walled {
            let error = wire.call(id, target(), door(d)).await.unwrap_err();
            answers.push(((*id).to_owned(), error));
        }
    }
    check(answers);

    let double = attach(&headless, &shell_modules(), now).await;
    let mut answers = Vec::new();
    for d in [Door::Cli, Door::Mcp, Door::Web] {
        for id in &walled {
            let error = wire.call(id, target(), door(d)).await.unwrap_err();
            answers.push(((*id).to_owned(), error));
        }
        for id in ["notes.list", "notes.vaults", "notes.tags"] {
            wire.call(id, vault(), door(d)).await.expect(id);
        }
        wire.call(
            "notes.create",
            json!({"vault": VAULT, "title": "t"}),
            door(Door::Cli),
        )
        .await
        .expect("notes.create");
    }
    check(answers);
    let frames = double.seen();
    assert!(frames.len() >= 10, "{frames:?}");
    for frame in &frames {
        assert_eq!(frame["caller"], "wire", "{frame}");
        assert!(
            matches!(frame["door"].as_str(), Some("cli" | "mcp" | "web")),
            "{frame}"
        );
        let walled_op = frame["operation"]
            .as_str()
            .is_some_and(|op| walled.contains(&op));
        assert!(!walled_op, "a walled operation reached the shell: {frame}");
    }
    assert!(frames.iter().any(|f| f["door"] == "mcp"));
    assert!(frames.iter().any(|f| f["door"] == "web"));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// graph-modules E06 S6 (D-96): the person at keeper's own window has the export
/// of a collection, which every door calls an unknown operation: what it is told
/// is of the domain it asks for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keepers_window_has_the_export_no_door_has() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.domains", &listed())]);
    let input = json!({"target": {"server": "https://none.example", "domain": "none"},
        "collection": "01JE0000000000000000000001", "folder": "/none"});
    let at_the_window = headless.local().call("graph.export", input.clone()).await;
    assert_eq!(at_the_window.unwrap_err().reason, "unknown_domain");
    let wire = client(dir.path()).await;
    for d in [Door::Cli, Door::Mcp] {
        let refused = wire.call("graph.export", input.clone(), door(d)).await;
        let nobodys = wire.call("graph.nope", input.clone(), door(d)).await;
        assert_eq!(refused, nobodys, "{d:?}");
        assert_eq!(refused.unwrap_err().code, Code::NotFound);
    }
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
    // Story E05 S2: keeperd's own `window` module (the window's Hq-backed
    // features over its pair).
    expected.insert("window".to_owned());
    assert_eq!(ids, expected);
    let listed: BTreeSet<String> = MODULES.iter().map(|(id, _)| (*id).to_owned()).collect();
    assert_eq!(listed, expected, "every manifest module is in the list");

    let catalogue_ids = headless.runtime().catalogue();
    // Every module beyond keeperd's own three: a proxy (`notes`) or bound
    // over keeperd's `Hq` (story E05 S1), each with its `-api` catalogue.
    let modules: Vec<&str> = MODULES
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| catalogue(id).is_some())
        .collect();
    assert_eq!(shell_modules(), ["notes"], "notes alone is the window's");
    for module in modules {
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
        // The `window` module (story E05 S2) is keeper's window's own
        // requests over its pair: named for who asks, it opens nothing, and
        // every one of its operations is the person's alone.
        // The companion window's two (CO/AD-4) answer an address for keeper's
        // own native opener and open nothing; they are `secret`, and the
        // shell's window gate refuses them to every webview.
        if keeper_companion_api::NATIVE_ONLY.contains(&spec.id) {
            assert_eq!(spec.effect, keeper_runtime_api::Effect::Secret);
            continue;
        }
        if let Some(name) = spec.id.strip_prefix("window.") {
            if spec.id == keeper_daemon_api::WINDOW_SHOW {
                assert_eq!(spec.effect, keeper_runtime_api::Effect::Present);
            } else {
                assert!(
                    matches!(
                        spec.effect,
                        keeper_runtime_api::Effect::Decide | keeper_runtime_api::Effect::Secret
                    ),
                    "{} is the person's",
                    spec.id
                );
            }
            assert!(!name.contains("window") && !name.contains("focus"));
            continue;
        }
        let id = spec.id.to_ascii_lowercase();
        assert!(
            !id.contains("window") && !id.contains("focus"),
            "{} opens or focuses a window",
            spec.id
        );
    }
    drop(headless.stop().await);
}

/// The real shell crate's sources (plus its extracted `keeper-recorder`
/// sibling), relative to their `src/` roots.
fn shell_sources() -> Vec<(String, String)> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for (dir_name, prefix) in [("keeper", ""), ("keeper-recorder", "keeper-recorder/")] {
        let root = manifest.join(format!("../{dir_name}/src"));
        assert!(root.is_dir(), "expected {}", root.display());
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("the shell's sources") {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let relative =
                        format!("{prefix}{}", path.strip_prefix(&root).unwrap().display());
                    found.push((relative, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
    }
    assert!(found.len() > 50, "the shell crate's sources");
    found
}

/// E02-REQ-09, E02-REQ-16: the real manifest holds against the real shell
/// sources with its allowances, each a file that opens a daemon store only
/// as the embedded core's host; without them, the scan names
/// `a2ui_store.rs`, which opens `a2ui/a2ui.db` (now keeperd's), and every
/// allowance names a file the scan would otherwise refuse.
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
    let found = manifest::violations_with(STORES, &[], &sources);
    assert!(
        found
            .iter()
            .any(|v| v.file == "a2ui_store.rs" && v.store == "a2ui/a2ui.db"),
        "{found:?}"
    );
    // Story E05 S1: the embedded app's `Hq` is the one opener of `hq/` in the
    // shell crate.
    assert!(
        found.iter().any(|v| v.file == "hq_ipc.rs"
            && v.store == manifest::HQ_REPLICA
            && v.token == "Hq::new"),
        "{found:?}"
    );
    for allowance in manifest::EMBEDDED_ONLY {
        assert!(
            found
                .iter()
                .any(|v| v.file == allowance.file && v.store == allowance.store),
            "{} is allowed {} but names none of it",
            allowance.file,
            allowance.store
        );
    }
    assert!(
        found.iter().all(|v| v.file != "wire_ipc.rs"),
        "Settings reaches the daemon's stores only through the wire module: {found:?}"
    );
}

/// E05-REQ-07: a shell file outside `EMBEDDED_ONLY` that names a daemon
/// store's opener (`SyncularOpener`, `Hq::new`: keeper-core's `Hq`) is a
/// violation; a directory store's own name (`hq`) is never matched, so a
/// file that merely says `hq` (`crate::hq_ipc`, a variable) is not one, and
/// an allowance covers only its own file.
#[test]
fn a_foreign_opener_of_hq_is_a_violation() {
    let fixture = |name: &str, source: &str| vec![(name.to_owned(), source.to_owned())];
    let opener = fixture(
        "drives_view.rs",
        "use keeper_replica::SyncularOpener;\nfn open() { let _ = SyncularOpener; }\n",
    );
    let found = manifest::violations(STORES, &opener);
    assert!(
        found
            .iter()
            .any(|v| v.store == manifest::HQ_REPLICA && v.token == "SyncularOpener"),
        "{found:?}"
    );
    let built = fixture(
        "pairing_view.rs",
        "fn build() { let hq = keeper_hq_client::Hq::new(a, b, c, d, e, f); }\n",
    );
    assert!(manifest::violations(STORES, &built)
        .iter()
        .any(|v| v.store == manifest::HQ_REPLICA && v.token == "Hq::new"));
    let named = fixture(
        "status.rs",
        "fn hq() -> Option<u8> { let hq = crate::hq_ipc::service(); None } // Hq::new\n",
    );
    assert!(
        manifest::violations(STORES, &named).is_empty(),
        "a directory store's name and a comment are not opens"
    );
    // The embedded app's allowance is its file's alone.
    let elsewhere = fixture("hq_ipc_copy.rs", "let hq = Hq::new(a, b, c, d, e, f);\n");
    assert!(!manifest::violations(STORES, &elsewhere).is_empty());
    let allowed = fixture("hq_ipc.rs", "let hq = Hq::new(a, b, c, d, e, f);\n");
    assert!(manifest::violations(STORES, &allowed).is_empty());
}

#[test]
fn store_manifest_preserves_pending_work_and_device_state() {
    let store = |path: &str| STORES.iter().find(|s| s.path == path).expect("listed");
    let mut paths = std::collections::BTreeSet::new();
    for entry in STORES {
        assert!(paths.insert(entry.path), "duplicate {}", entry.path);
    }
    for path in [
        "a2ui/a2ui.db",
        "accounts/*/sdk/",
        "hq/local/local.sqlite",
        "hq/servers/*/*/*.files/cache/sha256/",
        "hq/servers/*/*/*.files/live-drafts/*.json",
        "databases/indexeddb/",
        "localstorage/",
    ] {
        assert!(store(path).may_hold_unsent_work(), "{path}");
        assert!(!store(path).can_rebuild(), "{path}");
    }
    use manifest::Close;
    for entry in STORES.iter().chain(manifest::OTHER_ROOTS) {
        if let Close::Plain(reason) = entry.close {
            assert!(!reason.is_empty(), "{}", entry.path);
            assert!(!entry.may_hold_unsent_work(), "{}", entry.path);
        }
        if matches!(entry.kind, manifest::Kind::Bodies | manifest::Kind::Webview)
            || entry.path.contains(".projection/") && entry.kind != manifest::Kind::Lock
        {
            assert_eq!(entry.close, Close::Folder, "{}", entry.path);
        }
    }
    for path in ["<recordings>/", "$KEEPER_CONTEXT_DIR/state-*/"] {
        let entry = manifest::OTHER_ROOTS
            .iter()
            .find(|s| s.path == path)
            .expect("separate root");
        assert_eq!(entry.close, Close::Folder);
    }
    assert_eq!(store("account.toml").write, manifest::Write::Replace);
    assert_eq!(store("account.toml").close, Close::Sealed);
    assert_eq!(store("wire/state.db").close, Close::Database);
    assert_eq!(store("a2ui/a2ui.db").close, Close::Database);
    assert_eq!(store("wire/proposals.jsonl").close, Close::Folder);
    assert_eq!(store("device-source/program/").close, Close::Folder);
    assert!(!store("settings-device-id").can_rebuild());
    assert!(store("hq/servers/*/*/*.search").can_rebuild());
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
    assert_eq!(
        owned_stores(),
        [
            "wire/state.db",
            "private.db",
            "wire/proposals.jsonl",
            "a2ui/a2ui.db",
            "a2ui/a2ui.db.v*",
            "wire/wire.sock",
            "keeper.lock",
            "shell/blobs/",
            "device-source.json",
            "device-source/notes.json",
            "device-source/notes.part",
            "hq"
        ]
    );
    for module in [
        "graph", "files", "accounts", "jobs", "sessions", "agents", "hq", "link",
    ] {
        assert!(
            MODULES
                .iter()
                .any(|(id, hosting)| *id == module && *hosting == Hosting::Daemon),
            "{module} is daemon-hosted"
        );
    }
    for allowance in manifest::EMBEDDED_ONLY {
        assert!(STORES
            .iter()
            .any(|s| s.path == allowance.store && s.owner == Owner::Daemon));
        assert!(
            allowance
                .why
                .contains("the_shell_attaches_and_opens_no_daemon_store"),
            "{} names the shell-mode test that proves it: {}",
            allowance.file,
            allowance.why
        );
    }
    assert!(manifest::SHELL_MODE_PROOF.contains("the_shell_attaches_and_opens_no_daemon_store"));
}

/// Review MED 2: an attach whose shell never answers, cancelled, leaves the
/// link free for the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_attach_does_not_wedge_the_next() {
    let (_dir, headless) = start(&[]);
    let (_silent, theirs) = UnixStream::pair().unwrap();
    let cancelled =
        tokio::time::timeout(Duration::from_millis(100), headless.attach_shell(theirs)).await;
    assert!(
        cancelled.is_err(),
        "the silent shell's attach was still waiting"
    );
    let double = attach(&headless, &["notes"], now).await;
    assert!(headless.link().attached());
    double.hang_up().await;
    drop(headless.stop().await);
}

/// The double's errors, by what the frame asks.
fn failing(frame: &Value) -> Answer {
    match frame["input"]["case"].as_str() {
        Some("refused") => Answer::Error(json!({"code": "REFUSED",
            "message": "the shell's own words", "retryable": false,
            "reason": "writes_refused"})),
        Some("invalid") => Answer::Error(json!({"code": "INVALID_ARGUMENT",
            "message": "the shell's own words", "retryable": false, "field": "/limit"})),
        Some("projection") => Answer::Error(json!({"code": "UNAVAILABLE",
            "message": "the shell's own words", "retryable": true,
            "reason": "projection_unavailable"})),
        _ if frame["type"] == "open_window" => Answer::Error(json!({"code": "INTERNAL",
            "message": "the shell's own words", "retryable": false})),
        _ => Answer::Now,
    }
}

/// Review MED 3 (2): the shell's errors reach a wire caller as keeperd's
/// own wire answers them: the code, the fixed sentence, the reason and the
/// field; never the shell's words. A refused `open_window` is
/// `window_closed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shells_errors_come_back_as_keepers_own() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let double = attach(&headless, &shell_modules(), failing).await;
    let wire = client(dir.path()).await;
    let with = |case: &str| {
        let mut input = vault();
        input["case"] = json!(case);
        input
    };
    let refused = wire
        .call("notes.list", with("refused"), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::Refused);
    assert_eq!(refused.reason.as_deref(), Some("writes_refused"));
    assert_eq!(
        refused.message,
        "this device's wire does not accept changes"
    );
    let invalid = wire
        .call("notes.list", with("invalid"), door(Door::Mcp))
        .await
        .unwrap_err();
    assert_eq!(invalid.code, Code::InvalidArgument);
    assert_eq!(invalid.field.as_deref(), Some("/limit"));
    assert_eq!(invalid.message, "the input or the frame is not valid");
    // A proxied stream's end keeps the shell's code and reason (the wire
    // writes keeper's own sentence for them, as for the calls above).
    let mut follow = relayed_watch(
        &headless,
        "notes.follow",
        with("projection"),
        keeper_runtime_api::Door::Cli,
    );
    let ended = next(&mut follow).await.unwrap_err();
    assert_eq!(ended.code, ErrorCode::Unavailable);
    assert_eq!(ended.reason, "projection_unavailable");
    let closed = wire.open_window(None).await.unwrap_err();
    assert_eq!(closed.reason.as_deref(), Some("window_closed"));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// Review MED 3 (3): a wire query dropped by its caller, and a proxied
/// stream dropped, each tell the shell `cancel` for the `call_id` it was
/// given.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_call_or_stream_cancels_in_the_shell() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let double = attach(&headless, &shell_modules(), |frame| {
        if frame["type"] == "watch" {
            Answer::Now
        } else {
            Answer::Hold
        }
    })
    .await;
    let wire = client(dir.path()).await;
    let gave_up = tokio::time::timeout(
        Duration::from_millis(200),
        wire.call("notes.list", vault(), door(Door::Cli)),
    )
    .await;
    assert!(gave_up.is_err(), "the shell held the call");
    let list = double.call_id_of("notes.list");
    assert!(
        eventually(Duration::from_secs(5), || double.cancelled(&list)).await,
        "the shell is told cancel for {list}"
    );

    let mut follow = relayed_watch(
        &headless,
        "notes.follow",
        vault(),
        keeper_runtime_api::Door::Cli,
    );
    next(&mut follow).await.expect("ok");
    drop(follow);
    let followed = double.call_id_of("notes.follow");
    assert!(
        eventually(Duration::from_secs(5), || double.cancelled(&followed)).await,
        "the shell is told cancel for {followed}"
    );
    double.hang_up().await;
    drop(headless.stop().await);
}

/// Review MED 3 (3), restored by story E05 S1: keeperd's stop ends a
/// stream still relayed from the shell with `stopping` and tells the shell
/// `cancel` for its `call_id` before the pair ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_cancels_a_relayed_stream_in_the_shell() {
    let (_dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let double = attach(&headless, &shell_modules(), now).await;
    let mut follow = relayed_watch(
        &headless,
        "notes.follow",
        vault(),
        keeper_runtime_api::Door::Mcp,
    );
    next(&mut follow).await.expect("ok");
    let followed = double.call_id_of("notes.follow");
    let lock = headless.stop().await;
    let end = next(&mut follow).await.unwrap_err();
    assert_eq!(end.reason, "stopping");
    assert!(
        eventually(Duration::from_secs(5), || double.cancelled(&followed)).await,
        "the stop tells the shell cancel for {followed}"
    );
    drop(lock);
    double.hang_up().await;
}

/// Story E05 S1 (J3.1 review): keeperd hosts the graph, so its registry
/// carries what the graph's own module declares — the River view and every
/// agent slot its views offer (`graph/journey-finder-agent/v1` and
/// `graph/journey-inspector-agent/v1` once the graph declares them), which
/// `a2ui` admits surfaces into in daemon mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keeperds_registry_carries_the_graphs_own_contributions() {
    use keeper_runtime_api::Module as _;
    let (_dir, headless) = start(&[]);
    let registry = headless.runtime().shell_registry();
    let graph = crate::graph_parts("", PathBuf::new(), Vec::new()).1;
    let own = graph.manifest().contributions;
    for view in own.views {
        assert!(
            registry
                .views
                .iter()
                .any(|v| v.id == view.id && v.module == "graph"),
            "{} in {:?}",
            view.id,
            registry.views
        );
    }
    assert!(registry
        .views
        .iter()
        .any(|v| v.id == keeper_graph_api::JOURNEY_VIEW));
    let slots: BTreeSet<&str> = registry
        .slots
        .iter()
        .filter(|slot| slot.module == "graph")
        .map(|slot| slot.id.as_str())
        .collect();
    let declared: BTreeSet<&str> = own.slots.iter().map(|slot| slot.id).collect();
    assert_eq!(slots, declared);
    drop(headless.stop().await);
}

/// Review MED 3 (4): a `domains` report that drops a ticked vault takes it
/// out of reach at the next call; a `present` operation is refused while
/// `wire.surfaces` is off, and drawn in keeperd's own store once it is on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_and_the_surfaces_switch_are_read_at_every_call() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let double = attach(&headless, &shell_modules(), now).await;
    let wire = client(dir.path()).await;
    wire.call("notes.list", vault(), door(Door::Cli))
        .await
        .expect("reached while the window holds the vault");
    double.push(json!({"type": "domains", "domains": [], "vaults": []}));
    let link = headless.link().clone();
    assert!(
        eventually(Duration::from_secs(5), || link
            .report()
            .is_some_and(|report| report.vaults.is_empty()))
        .await
    );
    let left = wire
        .call("notes.list", vault(), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(left.code, Code::NotFound);

    // Story E02 S3: `a2ui` is keeperd's own; the double never sees it.
    let surface = upsert("s1_surface");
    let refused = wire
        .call("a2ui.surface_upsert", surface.clone(), door(Door::Mcp))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::Refused);
    assert_eq!(refused.reason.as_deref(), Some("surfaces_refused"));
    headless.store().set("wire.surfaces", "on").unwrap();
    let drawn = wire
        .call("a2ui.surface_upsert", surface.clone(), door(Door::Mcp))
        .await
        .expect("drawn in keeperd");
    assert!(drawn["owner_token"].is_string(), "{drawn}");
    // RJ/AD-7 (Neon review): keeperd's proxy of graph declares the journey's
    // agent slots, so a surface may ask for one; a fill-only slot (Files'
    // header) stays refused.
    let mut slotted = upsert("s1_finder");
    slotted["slot"] = Value::from(keeper_graph_api::JOURNEY_FINDER_AGENT_SLOT);
    wire.call("a2ui.surface_upsert", slotted, door(Door::Mcp))
        .await
        .expect("a journey slot in daemon mode");
    let mut fill = upsert("s1_fill");
    fill["slot"] = Value::from("files/selection-actions/v1");
    let refused = wire
        .call("a2ui.surface_upsert", fill, door(Door::Mcp))
        .await
        .unwrap_err();
    // The wire names an `INVALID_ARGUMENT`'s reason as its field.
    assert_eq!(refused.code, Code::InvalidArgument, "{refused:?}");
    assert_eq!(refused.field.as_deref(), Some("/a2ui_slot"), "{refused:?}");
    assert!(double
        .seen()
        .iter()
        .all(|f| f["operation"] != "a2ui.surface_upsert"));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// The first accepted C3 vector's upsert (`syncular/a2ui.vectors.json`),
/// under `surface_id`.
pub(crate) fn upsert(surface_id: &str) -> Value {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../../syncular/a2ui.vectors.json")).unwrap();
    let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
    input["surface_id"] = Value::from(surface_id);
    input
}

/// E03 S1's idle-wake budget (coordinator, 2026-12-19): keeperd does not
/// poll `wire/state.db`. A write through its own store (Settings over the
/// pair) flips the socket within a fraction of the slow fallback, both ways.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settings_write_flips_the_switch_without_polling() {
    if keeper_wire::debug_override() {
        return;
    }
    let (_dir, headless) = start(&[]);
    let switch_on = Duration::from_secs(1);
    assert!(switch_on < crate::headless::SWITCH_FALLBACK);
    assert!(!headless.serves_catalogue());
    headless
        .store()
        .set("wire.enabled", "1")
        .expect("switch on");
    assert!(
        eventually(switch_on, || headless.serves_catalogue()).await,
        "the write woke the switch"
    );
    headless
        .store()
        .set("wire.enabled", "0")
        .expect("switch off");
    assert!(
        eventually(switch_on, || !headless.serves_catalogue()).await,
        "the write woke the switch"
    );
    let _ = headless.stop().await;
}

const WEB_OFF: &str = "keeper's browser door is off: switch it on in keeper's Settings";

/// What the scripted companion server holds that no door may show.
const TITLE: &str = "SENTINEL-TITLE";

/// A companion server keeper is connected to, holding one conversation of one
/// project.
fn companion_server() -> FakeCompanionServer {
    FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: TITLE.to_owned(),
            workspace_root: Some(format!("/work/{TITLE}")),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![ThreadRecord {
            id: "t1".to_owned(),
            project_id: "p1".to_owned(),
            title: TITLE.to_owned(),
            ..ThreadRecord::default()
        }],
        ..Script::connected()
    })
}

/// A2UI/AD-19 in keeperd's own composition: the conversation a connection says
/// comes through its listener to the panel, keeper adds the environment of the
/// T3 it is connected to, and only the person reads that: the agent's own export
/// of the panel names neither, for nobody knows where the agent puts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panel_drawn_in_t3_names_keepers_own_environment() {
    let dir = private_dir();
    let headless = crate::test_support::keeperd_beside(
        dir.path(),
        Arc::new(companion_server()),
        &[("wire.enabled", "1"), ("wire.surfaces", "on")],
    );
    let wire = Client::connect_from(dir.path(), "keeperd-test", Some("t1"))
        .await
        .expect("connects");
    // The companion has found its server once it says so.
    let status = wire
        .call(keeper_companion_api::STATUS, json!({}), door(Door::Mcp))
        .await
        .expect("a status");
    assert_eq!(status["connected"], true);
    let drawn = wire
        .call("a2ui.surface_upsert", upsert("in_t3"), door(Door::Mcp))
        .await
        .expect("drawn");
    let mut shown = headless.local().watch("a2ui.state_watch", json!({}));
    let batch = next(&mut shown).await.expect("a batch");
    assert_eq!(
        batch["origin"],
        json!({"told_by": "t3", "t3_environment": "env-fake", "t3_thread": "t1"})
    );
    let own = json!({"surface_id": "in_t3", "owner_token": drawn["owner_token"]});
    let file = wire
        .call("a2ui.state_export", own, door(Door::Mcp))
        .await
        .expect("its own");
    let file = file["text"].as_str().expect("a text");
    for word in ["t3_thread", "\"t1\"", "env-fake"] {
        assert!(!file.contains(word), "{word} in {file}");
    }
    assert!(!file.contains(TITLE), "{file}");
    wire.close().await;
}

/// E01-REQ-02, OKR-3 (story companion E01 S1): over keeperd's wire, beside a
/// companion server it is connected to, every operation of the companion's
/// catalogue through each door that is on: `companion.status` answers, with
/// no title, project or count in it; every other one is the bytes of an
/// unknown id, and the server is never asked for it; `describe` lists
/// `companion.status` alone; and with `wire.web` off every one is `REFUSED`
/// `web_off` on the Web door, before its effect is looked at.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_companion_answers_its_status_alone_through_every_door() {
    let dir = private_dir();
    let server = companion_server();
    let headless = crate::test_support::keeperd_beside(
        dir.path(),
        Arc::new(server.clone()),
        &[("wire.enabled", "1"), ("wire.web", "on")],
    );
    let wire = client(dir.path()).await;
    let unknown = wire
        .call("companion.nope", json!({}), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, Code::NotFound);
    for d in [Door::Cli, Door::Mcp, Door::Web] {
        // C2-REQ-09 / CV/AD-3 / C5-REQ-11: send, stop, transcript and workflow ops are NOT_FOUND through every door.
        for id in [
            keeper_companion_api::SEND,
            keeper_companion_api::STOP,
            keeper_companion_api::TRANSCRIPT,
            keeper_companion_api::WORKFLOWS,
            keeper_companion_api::WORKFLOW_ANSWER,
            keeper_companion_api::WORKFLOW_CANCEL,
            keeper_companion_api::WORKFLOW_START,
        ] {
            assert!(
                keeper_companion_api::OPERATIONS
                    .iter()
                    .any(|spec| spec.id == id),
                "{id} is in the companion catalogue"
            );
        }
        for spec in keeper_companion_api::OPERATIONS {
            let before = server.commands();
            let answer = wire.call(spec.id, json!({}), door(d)).await;
            if spec.id == keeper_companion_api::STATUS {
                let status = answer.unwrap_or_else(|e| panic!("status over {d:?}: {e:?}"));
                assert_eq!(status["connected"], true, "{d:?}");
                assert_eq!(status["enabled"], true, "{d:?}");
                assert_eq!(status["reason"], "no_consent", "{d:?}");
                let said = status.to_string();
                for kept in [TITLE, "p1", "t1", "env-fake"] {
                    assert!(!said.contains(kept), "{kept} over {d:?}: {said}");
                }
                assert!(
                    status.as_object().unwrap().values().all(|v| !v.is_number()),
                    "no count: {said}"
                );
            } else {
                assert_eq!(answer.unwrap_err(), unknown, "{} over {d:?}", spec.id);
                assert_eq!(server.commands(), before, "{} over {d:?}", spec.id);
            }
        }
        let described = wire
            .describe(Describe {
                door: Some(d),
                detail: Some(Detail::Concise),
                ..Describe::default()
            })
            .await
            .expect("describe");
        let companion: Vec<&str> = described
            .operations
            .iter()
            .map(|e| e.id.as_str())
            .filter(|id| id.starts_with("companion."))
            .collect();
        assert_eq!(companion, [keeper_companion_api::STATUS], "{d:?}");
    }
    assert!(server.commands().is_empty(), "no door commanded the server");

    headless
        .local()
        .call("wire.settings_set", json!({"web": false}))
        .await
        .expect("the Web door off");
    for spec in keeper_companion_api::OPERATIONS {
        let refused = wire
            .call(spec.id, json!({}), door(Door::Web))
            .await
            .unwrap_err();
        assert_eq!(refused.code, Code::Refused, "{}", spec.id);
        assert_eq!(refused.reason.as_deref(), Some("web_off"), "{}", spec.id);
        assert_eq!(refused.message, WEB_OFF, "{}", spec.id);
    }
    wire.call(keeper_companion_api::STATUS, json!({}), door(Door::Cli))
        .await
        .expect("the Cli door still answers");
    drop(headless.stop().await);
}

/// E01-REQ-03, E01-REQ-16: the companion is switched where the socket is, by
/// the person alone (`wire.settings_set`, `decide`), and off is off at once:
/// nothing is asked of the server any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_companion_is_switched_through_the_settings_setter() {
    let dir = private_dir();
    let lock = lock(dir.path());
    seed(&lock, &[("daemon.mode", "daemon")]);
    let server = companion_server();
    let headless = Headless::start_beside(
        lock,
        keeper_wire::Limits::default(),
        Arc::new(server.clone()),
    )
    .expect("keeperd starts");
    let local = headless.local();
    let status = || local.call(keeper_companion_api::STATUS, json!({}));
    let switch = |on: bool| local.call("wire.settings_set", json!({"companion": on}));
    let settings = local.call("wire.settings", json!({})).await.unwrap();
    assert_eq!(settings["companion"], false, "off by default");
    assert_eq!(status().await.unwrap()["reason"], "off");
    assert!(server.calls().is_empty(), "{:?}", server.calls());

    assert_eq!(switch(true).await.unwrap()["companion"], true);
    let shown = local
        .call(keeper_companion_api::SETTINGS, json!({}))
        .await
        .unwrap();
    assert_eq!(shown["status"]["connected"], true, "{shown}");
    assert_eq!(shown["server"]["origin"], "http://127.0.0.1:1", "{shown}");

    assert_eq!(switch(false).await.unwrap()["companion"], false);
    let asked = server.calls().len();
    assert_eq!(status().await.unwrap()["reason"], "off");
    let shown = local
        .call(keeper_companion_api::SETTINGS, json!({}))
        .await
        .unwrap();
    assert_eq!(shown["server"], Value::Null, "{shown}");
    assert_eq!(server.calls().len(), asked);
    drop(headless.stop().await);
}

/// E04-REQ-02, E04-REQ-06 (story E04 S1): with the wire on and `wire.web`
/// absent, every Web call — a read, a walled id, an unknown one — and its
/// `describe` are `REFUSED` `web_off` while the Cli door answers; once the
/// person switches it on through the Local-only settings, the Web door
/// answers, and off again it refuses again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_web_door_answers_only_while_wire_web_is_on() {
    let (dir, headless) = start(&[("wire.enabled", "1")]);
    let wire = client(dir.path()).await;
    let mut refusals = Vec::new();
    for id in ["app.health", "wire.settings_set", "app.nope"] {
        let refused = wire.call(id, json!({}), door(Door::Web)).await.unwrap_err();
        assert_eq!(refused.code, Code::Refused, "{id}");
        assert_eq!(refused.reason.as_deref(), Some("web_off"), "{id}");
        assert_eq!(refused.message, WEB_OFF, "{id}");
        refusals.push(refused);
    }
    assert!(refusals.windows(2).all(|pair| pair[0] == pair[1]));
    let described = wire
        .describe(Describe {
            door: Some(Door::Web),
            ..Describe::default()
        })
        .await
        .unwrap_err();
    assert_eq!(described.reason.as_deref(), Some("web_off"));
    wire.call("app.health", json!({}), door(Door::Cli))
        .await
        .expect("the Cli door answers");

    let local = headless.local();
    local
        .call("wire.settings_set", json!({"web": true}))
        .await
        .expect("set");
    let health = wire
        .call("app.health", json!({}), door(Door::Web))
        .await
        .expect("the Web door answers once on");
    assert_eq!(health["state"], "serving");
    // KD/AD-6: the browser door's catalogue holds no agent surface.
    let listed = |d: Door| {
        let wire = &wire;
        async move {
            wire.describe(Describe {
                door: Some(d),
                detail: Some(Detail::Concise),
                ..Describe::default()
            })
            .await
            .expect("describe")
            .operations
            .into_iter()
            .filter(|e| e.id.starts_with("a2ui."))
            .count()
        }
    };
    assert!(listed(Door::Cli).await > 0);
    assert_eq!(listed(Door::Web).await, 0);
    let walled = wire
        .call("a2ui.state_get", json!({}), door(Door::Web))
        .await
        .unwrap_err();
    assert_eq!(walled.reason.as_deref(), Some("surfaces_refused"));

    local
        .call("wire.settings_set", json!({"web": false}))
        .await
        .expect("set");
    let refused = wire
        .call("app.health", json!({}), door(Door::Web))
        .await
        .unwrap_err();
    assert_eq!(refused.reason.as_deref(), Some("web_off"));
    drop(headless.stop().await);
}

/// Security review (E04 S1, LOW 3 and LOW 5): over the real socket with a
/// shell attached and both `wire.web` and `wire.surfaces` on, the Web door
/// reaches no `a2ui.*` operation whatever frame asks: a `present` call, a
/// stream, and a mismatched frame (a `call` for the stream, a `watch` for a
/// query) are all `REFUSED surfaces_refused`, and the shell sees none of
/// them; through the Mcp door the same `present` call is relayed and the
/// mismatched frame stays the envelope's `INVALID_ARGUMENT` on `/type`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_web_door_reaches_no_agent_surface_whatever_the_frame() {
    let (dir, headless) = start(&[
        ("wire.enabled", "1"),
        ("wire.web", "on"),
        ("wire.surfaces", "on"),
        ("wire.domains", &listed()),
    ]);
    let double = attach(&headless, &shell_modules(), now).await;
    let wire = client(dir.path()).await;
    let refused = |error: &keeper_wire_api::WireError, what: &str| {
        assert_eq!(error.code, Code::Refused, "{what}: {error:?}");
        assert_eq!(
            error.reason.as_deref(),
            Some("surfaces_refused"),
            "{what}: {error:?}"
        );
    };

    let surface = upsert("s1_surface");
    let upserted = wire
        .call("a2ui.surface_upsert", surface.clone(), door(Door::Web))
        .await
        .unwrap_err();
    refused(&upserted, "present through Web");
    let mut stream = wire
        .watch("a2ui.state_watch", json!({}), door(Door::Web))
        .await;
    let ended = stream.next().await.expect("an end").unwrap_err();
    refused(&ended, "the stream through Web");
    let called_stream = wire
        .call("a2ui.state_watch", json!({}), door(Door::Web))
        .await
        .unwrap_err();
    refused(&called_stream, "a call frame for the stream through Web");
    let mut watched_query = wire
        .watch("a2ui.state_get", json!({}), door(Door::Web))
        .await;
    let ended = watched_query.next().await.expect("an end").unwrap_err();
    refused(&ended, "a watch frame for the query through Web");
    assert!(
        double
            .seen()
            .iter()
            .all(|f| !f["operation"].as_str().unwrap_or("").starts_with("a2ui.")),
        "the shell saw no a2ui frame: {:?}",
        double.seen()
    );

    // Story E02 S3: `a2ui` is keeperd's own; through Mcp it is drawn there.
    let drawn = wire
        .call("a2ui.surface_upsert", surface, door(Door::Mcp))
        .await
        .expect("drawn through Mcp");
    assert!(drawn["owner_token"].is_string(), "{drawn}");
    let mismatched = wire
        .call("a2ui.state_watch", json!({}), door(Door::Mcp))
        .await
        .unwrap_err();
    assert_eq!(mismatched.code, Code::InvalidArgument);
    assert_eq!(mismatched.field.as_deref(), Some("/type"));

    // `a2ui.action_emit` is `decide` (a person's click): through Web, with a
    // call frame and a watch frame alike, it does not exist — the bytes of
    // an unknown id, so the door's reach never names a walled operation.
    let unknown = wire
        .call("a2ui.nope", json!({}), door(Door::Web))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, Code::NotFound);
    let emitted = wire
        .call("a2ui.action_emit", json!({}), door(Door::Web))
        .await
        .unwrap_err();
    let mut watched = wire
        .watch("a2ui.action_emit", json!({}), door(Door::Web))
        .await;
    let watched = watched.next().await.expect("an end").unwrap_err();
    let mut watched_unknown = wire.watch("a2ui.nope", json!({}), door(Door::Web)).await;
    let watched_unknown = watched_unknown.next().await.expect("an end").unwrap_err();
    let bytes = |error: &keeper_wire_api::WireError| serde_json::to_string(error).unwrap();
    assert_eq!(bytes(&emitted), bytes(&unknown), "a call frame");
    assert_eq!(bytes(&watched), bytes(&watched_unknown), "a watch frame");
    assert_eq!(bytes(&watched), bytes(&unknown));
    double.hang_up().await;
    drop(headless.stop().await);
}

/// E04-REQ-16: switching `wire.web` writes the browser host manifests
/// beside the install and removes them when it goes off; a Nix install
/// writes none; a missing host fails nothing but the manifests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_wire_web_writes_and_removes_the_manifests() {
    use crate::settings::Manifests;
    for nix in [false, true] {
        let dir = private_dir();
        let lock = lock(dir.path());
        seed(&lock, &[("daemon.mode", "daemon")]);
        let place = tempfile::tempdir().unwrap();
        let host_exe = place.path().join("bin").join("keeper-web-host");
        std::fs::create_dir_all(host_exe.parent().unwrap()).unwrap();
        std::fs::write(&host_exe, b"").unwrap();
        let config_dir = place.path().join("config");
        let manifests = Manifests {
            host_exe: host_exe.clone(),
            config_dir: config_dir.clone(),
            nix,
        };
        let headless = Headless::start_with_manifests(
            lock,
            "test-build".into(),
            keeper_wire::Limits::default(),
            Some(manifests),
        )
        .expect("keeperd starts");
        let local = headless.local();
        let paths = keeper_wire_api::browser::user_manifest_paths(&config_dir);
        assert_eq!(paths.len(), 2);
        local
            .call("wire.settings_set", json!({"web": true}))
            .await
            .expect("set");
        for path in &paths {
            assert_eq!(path.exists(), !nix, "{}", path.display());
        }
        if !nix {
            let written: Value =
                serde_json::from_slice(&std::fs::read(&paths[0]).unwrap()).unwrap();
            assert_eq!(written["path"], host_exe.to_string_lossy().as_ref());
            assert_eq!(
                written["allowed_origins"],
                json!([keeper_wire_api::browser::origin()])
            );
        }
        local
            .call("wire.settings_set", json!({"web": false}))
            .await
            .expect("set");
        assert!(paths.iter().all(|path| !path.exists()));

        // The host gone: the setting is still set, nothing is written.
        std::fs::remove_file(&host_exe).unwrap();
        let set = local
            .call("wire.settings_set", json!({"web": true}))
            .await
            .expect("the setting is set whatever the manifests");
        assert_eq!(set["web"], true);
        assert!(paths.iter().all(|path| !path.exists()));
        drop(headless.stop().await);
    }
}

/// E04-REQ-16: a start with `wire.web` on writes the manifests again for
/// this install's host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_with_wire_web_on_writes_the_manifests() {
    use crate::settings::Manifests;
    let dir = private_dir();
    let lock = lock(dir.path());
    seed(&lock, &[("daemon.mode", "daemon"), ("wire.web", "on")]);
    let place = tempfile::tempdir().unwrap();
    let host_exe = place.path().join("bin").join("keeper-web-host");
    std::fs::create_dir_all(host_exe.parent().unwrap()).unwrap();
    std::fs::write(&host_exe, b"").unwrap();
    let config_dir = place.path().join("config");
    let headless = Headless::start_with_manifests(
        lock,
        "test-build".into(),
        keeper_wire::Limits::default(),
        Some(Manifests {
            host_exe: host_exe.clone(),
            config_dir: config_dir.clone(),
            nix: false,
        }),
    )
    .expect("keeperd starts");
    let paths = keeper_wire_api::browser::user_manifest_paths(&config_dir);
    assert_eq!(paths.len(), 2);
    for path in &paths {
        let written: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(written["path"], host_exe.to_string_lossy().as_ref());
    }
    drop(headless.stop().await);
}
