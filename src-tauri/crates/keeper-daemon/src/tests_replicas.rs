//! Story E05 S1 (D-1): `keeperd` owns keeper-core's `Hq`. A real `Headless`
//! over a real `Hq` holding `tgdrive` (a real replica file, a paired
//! keychain double), the wire on and `tgdrive` listed, with no window
//! attached: the domains' modules answer from keeperd over the real
//! `wire.sock`, `notes` alone stays the window's, Settings learns the held
//! domains from keeperd, and a decision runs on keeperd's own graph module.
//! Then the credential check's one warning, and the settings layers read
//! from `keeper.db` read-only.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, DataLock, Describe, Detail, Door};
use serde_json::json;

use crate::daemon_hq::{layers, preflight, DaemonHq, Preflight, KEEPER_DB_KEYS};
use crate::headless::Headless;
use crate::secrets::{SecretError, Secrets};
use crate::state::StateStore;
use crate::tests::desktop_tests::{holding_tgdrive, holding_tgdrive_seeded};

const WINDOW_CLOSED: &str = "keeper's window is not open";

fn private_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    dir
}

fn door(door: Door) -> CallOptions {
    CallOptions {
        door: Some(door),
        ..CallOptions::default()
    }
}

/// The agents server `dir`'s `Hq` is set to, as the reach list names it.
fn server(dir: &Path) -> String {
    keeper_core::registry::get_agents_server_url(dir)
        .expect("reads")
        .expect("a server")
}

/// The person's domains as discovery last said them, kept for `server`:
/// `tgdrive`, personal (so it may join the reach list, MA/OQ-3).
fn keep_tgdrive(dir: &Path, server: &str) {
    let server = keeper_ports::server::ServerUrl::parse(server)
        .unwrap()
        .unwrap();
    let kept: keeper_accounts::DomainsVm = serde_json::from_value(json!({
        "state": "current", "readAtMs": 1, "left": [],
        "domains": [{"name": "tgdrive", "displayName": "tgdrive", "kind": "personal",
                     "members": null}]
    }))
    .expect("a kept view");
    keeper_core::hq::databases::save_domains(dir, &server, &kept).expect("kept");
}

/// The replica at `path` as if `tgdrive`'s directory had synced: its
/// `actors` unit pulled, naming `ana` as the domain's one person, so
/// `tgdrive` may join the reach list (`keeper_graph::wire_host::eligibility`).
fn directory_synced(path: &Path) {
    let conn = rusqlite::Connection::open(path).expect("the replica");
    conn.execute(
        "INSERT INTO _syncular_units(id, scopes, status, cursor) \
         VALUES ('dir-tgdrive', '{\"dir\":\"tgdrive\"}', 'active', NULL)",
        [],
    )
    .expect("the directory's unit");
    conn.execute(
        "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
         author_client, _syncular_version) \
         VALUES ('ana', 'person', 'Ana', 'tgdrive', 1, 'ana', 'dev1', 1)",
        [],
    )
    .expect("the person");
}

/// keeperd in daemon mode, the wire on and `tgdrive` listed (and `extra`),
/// over a started `Hq` holding `tgdrive`, its directory synced.
async fn keeperd_holding(extra: &[(&str, &str)]) -> (tempfile::TempDir, Headless, String) {
    let dir = private_dir();
    let hq = holding_tgdrive_seeded(dir.path(), directory_synced).await;
    let server = server(dir.path());
    keep_tgdrive(dir.path(), &server);
    let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").expect("the lock"));
    let listed = json!([{"server": server, "domain": "tgdrive"}]).to_string();
    let store = StateStore::open(&lock).expect("the store");
    let mut values: Vec<(&str, String)> = vec![
        ("daemon.mode", "daemon".to_owned()),
        ("wire.enabled", "1".to_owned()),
        ("wire.domains", listed),
    ];
    values.extend(extra.iter().map(|(k, v)| (*k, (*v).to_owned())));
    store.set_many(&values).expect("seeded");
    drop(store);
    let headless = Headless::start_holding(
        lock,
        keeper_wire::Limits::default(),
        DaemonHq::started(hq, dir.path()),
    )
    .expect("keeperd starts");
    assert!(
        headless.inner().bound(Duration::from_secs(10)).await,
        "the inner core bound the Hq's domains"
    );
    (dir, headless, server)
}

/// E05-REQ-01, E05-REQ-02, E05-REQ-04, INV-1: with no window attached,
/// `graph.status` and `sessions.list` answer from keeperd over the real
/// socket (never `window_closed`), `notes.list` answers `window_closed`,
/// `describe` marks the graph keeperd's own, and `wire.settings` lists the
/// held domain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_domains_answer_from_keeperd_with_no_window() {
    let (dir, headless, server) = keeperd_holding(&[("wire.vaults", "[\"main\"]")]).await;
    assert!(!headless.link().attached(), "no window");
    let wire = Client::connect(dir.path(), "keeperd-replicas-test")
        .await
        .expect("connects");
    let target = json!({"target": {"server": server, "domain": "tgdrive"}});

    let status = wire
        .call("graph.status", target.clone(), door(Door::Cli))
        .await
        .expect("graph.status answers from keeperd");
    assert!(status.is_object(), "{status}");

    // Sessions run over the `Hq` keeperd holds: the held domain, never
    // linked (its agents server never answers), lists none.
    let sessions = wire
        .call("sessions.list", target.clone(), door(Door::Mcp))
        .await
        .expect("sessions.list answers from keeperd");
    assert_eq!(sessions, json!({"sessions": []}));

    let closed = wire
        .call("notes.list", json!({"vault": "main"}), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(closed.code, Code::Unavailable);
    assert_eq!(closed.reason.as_deref(), Some("window_closed"));
    assert_eq!(closed.message, WINDOW_CLOSED);

    let described = wire
        .describe(Describe {
            door: Some(Door::Cli),
            detail: Some(Detail::Concise),
            ..Describe::default()
        })
        .await
        .expect("describe");
    let entry = |id: &str| {
        described
            .operations
            .iter()
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("{id} listed"))
            .clone()
    };
    assert_eq!(entry("graph.status").hosted, None, "graph is keeperd's");
    assert_eq!(
        entry("sessions.list").hosted,
        None,
        "sessions are keeperd's"
    );
    assert_eq!(entry("notes.list").hosted.as_deref(), Some("shell"));

    let settings = headless
        .local()
        .call("wire.settings", json!({}))
        .await
        .expect("wire.settings");
    let held = settings["held"].as_array().expect("held");
    assert!(
        held.iter().any(|d| d["domain"] == "tgdrive"
            && d["server"] == server.as_str()
            && d["eligible"].is_null()),
        "{settings}"
    );
    assert_eq!(settings["host"], "daemon");
    drop(headless.stop().await);
}

/// The person's decision of a proposal the ledger holds runs on keeperd's
/// own graph module (`graph.decide` over the replica), never in a window:
/// with no such proposal on the replica, the graph's own refusal, neither an
/// unknown operation nor `window_closed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proposal_is_decided_on_keeperds_graph() {
    let (dir, headless, server) = keeperd_holding(&[]).await;
    let record = json!({"proposal_id": "01JF0000000000000000000009", "revision": "r1",
                        "digest": "old", "server": server, "domain": "tgdrive", "at_ms": 1,
                        "expires_at_ms": null, "door": "mcp", "bytes": 10, "gated": false});
    std::fs::write(
        keeper_graph::wire_host::record_path(dir.path()),
        format!("{record}\n"),
    )
    .unwrap();
    let local = headless.local();
    let ledger = local.call("wire.proposals", json!({})).await.unwrap();
    assert_eq!(ledger["entries"][0]["module"], "graph");
    let answer = local
        .call(
            "wire.proposal_decide",
            json!({"proposal_id": "01JF0000000000000000000009", "revision": "r1",
                   "digest": "seen", "approve": true}),
        )
        .await;
    // keeperd's graph module reads the decision against the replica, which
    // holds no such proposal: its own refusal of the change.
    let refused = answer.unwrap_err();
    assert_eq!(refused.code, keeper_runtime_api::ErrorCode::InvalidArgument);
    assert_eq!(refused.reason, "invalid_change", "{refused:?}");
    assert!(!headless.link().attached());
    drop(headless.stop().await);
}

/// The units `tgdrive`'s replica has subscribed, by their scopes.
fn units(dir: &Path, server: &str) -> Vec<String> {
    let server = keeper_ports::server::ServerUrl::parse(server)
        .unwrap()
        .unwrap();
    let path = keeper_core::hq::databases::replica(dir, &server, "tgdrive", "ana");
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut rows = conn.prepare("SELECT scopes FROM _syncular_units").unwrap();
    rows.query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Review fix (E05 S1): the wire switched on after keeperd bound its
/// domains subscribes the listed domain to the graph's units then, not only
/// at a binding made while it is on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_the_wire_on_later_follows_the_listed_domains_graph() {
    let (dir, headless, server) = keeperd_holding(&[("wire.enabled", "0")]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = units(dir.path(), &server);
    assert!(
        before.iter().all(|scopes| !scopes.contains("graph")),
        "the switch is off: {before:?}"
    );
    headless.store().set("wire.enabled", "1").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = units(dir.path(), &server);
        if now.len() > before.len() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the listed domain's graph was not followed: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(headless.stop().await);
}

/// E05-REQ-11: a sync target keeperd's `Hq` does not link in time (its
/// agents server never answers, so `tgdrive` is held but not linked): the
/// store opens on this device alone, and Settings says the panels are
/// local.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unlinked_sync_target_keeps_the_panels_local() {
    let dir = private_dir();
    let hq = holding_tgdrive(dir.path()).await;
    let server = server(dir.path());
    let target = json!({"server": server, "domain": "tgdrive"}).to_string();
    let (_dir, headless, _) = {
        let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").expect("the lock"));
        let store = StateStore::open(&lock).expect("the store");
        store
            .set_many(&[
                ("daemon.mode", "daemon".to_owned()),
                ("a2ui.sync_target", target),
            ])
            .expect("seeded");
        drop(store);
        let headless = Headless::start_holding(
            lock,
            keeper_wire::Limits::default(),
            DaemonHq::started(hq, dir.path()),
        )
        .expect("keeperd starts");
        (dir, headless, server)
    };
    let deadline =
        tokio::time::Instant::now() + crate::a2ui_sync::LINK_WAIT + Duration::from_secs(10);
    while headless.a2ui().is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the store opened local-only after the link wait"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let settings = headless
        .local()
        .call("wire.settings", json!({}))
        .await
        .expect("wire.settings");
    assert_eq!(settings["panels_local"], true, "{settings}");
    drop(headless.stop().await);
}

/// A store that never answers.
struct Silent;

impl Secrets for Silent {
    fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
        Err(SecretError(
            "org.freedesktop.secrets was not provided".to_owned(),
        ))
    }
    fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        Err(SecretError("silent".to_owned()))
    }
    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Err(SecretError("silent".to_owned()))
    }
}

/// The log lines a closure writes, as text.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

/// E05-REQ-01: the secret store does not answer for a server that is set:
/// the domains kept for it stay closed, with exactly one warning naming the
/// server and the domains; a store that answers lets the start go on.
#[test]
fn a_silent_secret_store_warns_once_naming_the_server_and_domains() {
    let dir = private_dir();
    let raw = "https://hq.example";
    let server = keeper_ports::server::ServerUrl::parse(raw)
        .unwrap()
        .unwrap();
    keep_tgdrive(dir.path(), raw);

    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let checked =
        tracing::subscriber::with_default(subscriber, || preflight(dir.path(), Some(raw), &Silent));
    assert!(matches!(checked, Preflight::Silent(_)), "{checked:?}");
    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let warnings: Vec<&str> = text.lines().filter(|l| l.contains("WARN")).collect();
    assert_eq!(warnings.len(), 1, "{text}");
    let warning = warnings[0];
    assert!(
        warning.contains("the secret store did not answer"),
        "{warning}"
    );
    assert!(warning.contains("tgdrive"), "{warning}");
    assert!(warning.contains(server.as_str()), "{warning}");

    /// A store holding the credential.
    struct Holding;
    impl Secrets for Holding {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            Ok(key.starts_with("agents-server/").then(|| "item".to_owned()))
        }
        fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
    }
    assert_eq!(preflight(dir.path(), Some(raw), &Holding), Preflight::Ready);
    assert_eq!(
        preflight(dir.path(), None, &Silent),
        Preflight::Ready,
        "no server: nothing to read"
    );
}

/// A secret store answering as `answers` says, call by call (the last
/// answer repeats), counting its reads.
struct Scripted {
    answers: Vec<Result<Option<String>, SecretError>>,
    reads: AtomicUsize,
}

impl Scripted {
    fn new(answers: Vec<Result<Option<String>, SecretError>>) -> Arc<Self> {
        Arc::new(Self {
            answers,
            reads: AtomicUsize::new(0),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl Secrets for Scripted {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        if !key.starts_with("agents-server/") {
            return Ok(None);
        }
        let at = self.reads.fetch_add(1, Ordering::SeqCst);
        self.answers[at.min(self.answers.len() - 1)].clone()
    }
    fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

fn silent() -> Result<Option<String>, SecretError> {
    Err(SecretError(
        "org.freedesktop.secrets was not provided".to_owned(),
    ))
}

fn paired() -> Result<Option<String>, SecretError> {
    Ok(Some(
        json!({"token": "keeper-test", "actorId": "ana", "clientId": "dev1", "name": "x"})
            .to_string(),
    ))
}

/// The process's log, captured (nextest runs each test in a process of its
/// own, so the global subscriber is this test's), and the count of the
/// credential warning in it.
fn capture() -> impl Fn() -> usize {
    let captured = Captured::default();
    let _ = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .try_init();
    move || {
        String::from_utf8_lossy(&captured.0.lock().unwrap())
            .lines()
            .filter(|line| line.contains("the secret store did not answer"))
            .count()
    }
}

/// A data directory naming an agents server nothing answers at, and keeperd's
/// `Hq` over it with `secrets`, retried from 20 ms.
fn daemon_hq(secrets: Arc<Scripted>) -> (tempfile::TempDir, DaemonHq) {
    let dir = private_dir();
    let server = keeper_ports::server::ServerUrl::parse("http://127.0.0.1:9")
        .unwrap()
        .unwrap();
    keeper_core::registry::set_agents_server_url(dir.path(), Some(&server)).unwrap();
    let hq = DaemonHq::open_with(dir.path(), secrets)
        .with_retry(Duration::from_millis(20), Duration::from_millis(80));
    (dir, hq)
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

/// The `Hq` started: its status names the server set.
fn started(hq: &DaemonHq) -> bool {
    hq.hq().status().borrow().server.is_some()
}

/// The store answers with no credential: one warning, and the `Hq` starts
/// anyway (unpaired).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_absent_credential_warns_once_and_starts_unpaired() {
    let warnings = capture();
    let secrets = Scripted::new(vec![Ok(None)]);
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets));
    hq.start(|| {});
    assert!(eventually(Duration::from_secs(10), || started(&hq)).await);
    assert!(hq.is_ready());
    assert_eq!(warnings(), 1);
    assert_eq!(secrets.reads(), 2, "the check, then the Hq's own read");
    hq.shutdown().await;
}

/// The store does not answer at first: one warning, the start counts as
/// ended (nothing waits), the check is asked again quietly, and once the
/// store answers the `Hq` starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_store_is_asked_again_and_the_hq_starts_once_it_answers() {
    let warnings = capture();
    let secrets = Scripted::new(vec![silent(), silent(), silent(), paired()]);
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets));
    let ended = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ended);
    hq.start(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    assert!(eventually(Duration::from_secs(5), || ended.load(Ordering::SeqCst) == 1).await);
    assert!(hq.is_ready(), "nothing waits for the retries");
    assert!(eventually(Duration::from_secs(10), || started(&hq)).await);
    assert!(secrets.reads() >= 4, "{}", secrets.reads());
    assert_eq!(warnings(), 1, "the retries say nothing");
    assert!(eventually(Duration::from_secs(5), || ended.load(Ordering::SeqCst) == 2).await);
    hq.shutdown().await;
}

/// A stop ends the retries: the store is not asked again, and the `Hq`
/// never starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_retries() {
    let _warnings = capture();
    let secrets = Scripted::new(vec![silent()]);
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets));
    hq.start(|| {});
    assert!(eventually(Duration::from_secs(5), || secrets.reads() >= 3).await);
    hq.shutdown().await;
    // A check already asked may still finish.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let after = secrets.reads();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(secrets.reads(), after, "no read after the stop");
    assert!(!started(&hq));
}

/// The app's `keeper.db` holding `values` in its settings table.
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

/// Decision D-3: the keys are read from `keeper.db` read-only (its
/// bytes and time unchanged) and held as overrides, `""` for one it does
/// not hold; a file layer's value wins; a missing `keeper.db` is not
/// created.
#[test]
fn the_layers_read_keeper_db_read_only_and_create_none() {
    let dir = private_dir();
    keeper_db(
        dir.path(),
        &[
            ("agents.server_url", "https://hq.example"),
            ("device.name", "desk"),
            ("theme", "dark"),
        ],
    );
    let path = dir.path().join("keeper.db");
    let before = (
        std::fs::read(&path).unwrap(),
        std::fs::metadata(&path).unwrap().modified().unwrap(),
    );
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".keeper")).unwrap();
    let mut file = std::fs::File::create(home.path().join(".keeper/keeper.toml")).unwrap();
    writeln!(file, "[settings]\n\"agents.view_mode\" = \"thinking\"").unwrap();
    drop(file);

    let read = layers(dir.path(), Some(home.path()), "test-host").expect("read");
    let value = |key: &str| read.overrides.get(key).map(|o| o.value.clone());
    assert_eq!(
        value("agents.server_url").as_deref(),
        Some("https://hq.example")
    );
    assert_eq!(value("device.name").as_deref(), Some("desk"));
    assert_eq!(value("agents.default").as_deref(), Some(""));
    for key in KEEPER_DB_KEYS {
        assert!(read.overrides.contains_key(key), "{key}");
    }
    assert!(
        !read.overrides.contains_key("theme"),
        "only the agents server's keys"
    );
    let after = (
        std::fs::read(&path).unwrap(),
        std::fs::metadata(&path).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after, "keeper.db is read, never written");
    assert_eq!(
        value("agents.view_mode").as_deref(),
        Some("thinking"),
        "a file's value wins"
    );

    let empty = private_dir();
    let none = layers(empty.path(), None, "test-host").expect("read");
    assert!(KEEPER_DB_KEYS
        .iter()
        .all(|key| none.overrides.get(*key).is_some_and(|o| o.value.is_empty())));
    assert!(!empty.path().join("keeper.db").exists(), "none is created");
}

/// Exactly the keys the `Hq` reads, by their registry names.
#[test]
fn the_overridden_keys_are_the_ones_the_hq_reads() {
    assert_eq!(
        KEEPER_DB_KEYS,
        [
            "agents.server_url",
            "agents.default",
            keeper_core::registry::AGENTS_VIEW_MODE_KEY,
            "device.name",
            "ui.default_agent_chooser_dismissed"
        ]
    );
}
