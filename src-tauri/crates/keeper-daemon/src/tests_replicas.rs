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

use crate::daemon_hq::{
    agent_layers, file_layers, file_set, preflight, DaemonHq, Preflight, AGENT_KEYS,
};
use crate::headless::Headless;
use crate::secrets::{SecretError, Secrets};
use crate::state::StateStore;
use crate::tests::desktop_tests::{holding_tgdrive, holding_tgdrive_seeded};

const WINDOW_CLOSED: &str = "keeper's window is not open";

pub(crate) fn private_dir() -> tempfile::TempDir {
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
pub(crate) fn server(dir: &Path) -> String {
    keeper_core::registry::get_agents_server_url(dir)
        .expect("reads")
        .expect("a server")
}

/// The person's domains as discovery last said them, kept for `server`:
/// `tgdrive`, personal (so it may join the reach list, MA/OQ-3).
pub(crate) fn keep_tgdrive(dir: &Path, server: &str) {
    let server = keeper_ports::server::ServerUrl::parse(server)
        .unwrap()
        .unwrap();
    let kept: keeper_accounts::DomainsVm = serde_json::from_value(json!({
        "state": "current", "readAtMs": 1, "left": [],
        "domains": [{"name": "tgdrive", "displayName": "tgdrive", "kind": "personal",
                     "members": null}]
    }))
    .expect("a kept view");
    keeper_hq_client::databases::save_domains(dir, &server, &kept).expect("kept");
}

/// The replica at `path` as if `tgdrive`'s directory had synced: its
/// `actors` unit pulled, naming `ana` as the domain's one person, so
/// `tgdrive` may join the reach list (`keeper_graph::wire_host::eligibility`).
pub(crate) fn directory_synced(path: &Path) {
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
async fn keeperd_holding_with(
    extra: &[(&str, &str)],
    seed: impl FnOnce(&Path),
) -> (tempfile::TempDir, Headless, String) {
    let (dir, headless, server) = keeperd_holding_seeded(extra, seed).await;
    // Core::bound signals the first settled binding. A fixture that promises
    // a synced personal domain also needs its live actor directory readable.
    // Keep the actual wire calls single-shot, including graph.watch.
    let host = headless.inner().live_host();
    assert!(
        eventually(Duration::from_secs(10), || {
            host.held().iter().any(|domain| {
                domain.server == server
                    && domain.domain == "tgdrive"
                    && host.eligible(domain).is_ok()
            })
        })
        .await,
        "keeperd holds the seeded personal domain and can read its synced directory"
    );
    (dir, headless, server)
}

async fn keeperd_holding(extra: &[(&str, &str)]) -> (tempfile::TempDir, Headless, String) {
    keeperd_holding_with(extra, directory_synced).await
}

/// [`keeperd_holding`] with `seed` run on the replica's file before the
/// `Hq` opens it.
pub(crate) async fn keeperd_holding_seeded(
    extra: &[(&str, &str)],
    seed: impl FnOnce(&Path),
) -> (tempfile::TempDir, Headless, String) {
    let dir = private_dir();
    // The kept domains are written before the `Hq` starts: once it runs,
    // its own discovery writes the same file (through the same staged
    // name), and two writers race (S3's report).
    let data = dir.path().to_path_buf();
    let hq = holding_tgdrive_seeded(dir.path(), move |replica| {
        keep_tgdrive(&data, crate::test_support::TEST_SERVER);
        seed(replica);
    })
    .await;
    keeperd_over(dir, hq, extra).await
}

/// [`keeperd_holding_seeded`] over `routes` (a discovery that links
/// `tgdrive`, so `keeper-files` opens it).
pub(crate) async fn keeperd_holding_routed(
    seed: impl FnOnce(&Path),
    routes: Arc<dyn keeper_hq_client::routes::Routes>,
) -> (tempfile::TempDir, Headless, String) {
    let dir = private_dir();
    // Its discovery answers: the `Hq` keeps the domains itself.
    let hq = crate::test_support::holding_tgdrive_routed(dir.path(), seed, routes).await;
    keeperd_over(dir, hq, &[]).await
}

async fn keeperd_over(
    dir: tempfile::TempDir,
    hq: Arc<keeper_hq_client::Hq>,
    extra: &[(&str, &str)],
) -> (tempfile::TempDir, Headless, String) {
    let server = server(dir.path());
    let headless = crate::test_support::keeperd_over(dir.path(), hq, extra).await;
    (dir, headless, server)
}

/// E05-REQ-01, E05-REQ-02, E05-REQ-04, INV-1: with no window attached,
/// `graph.status` and `sessions.list` answer from keeperd over the real
/// socket (never `window_closed`), `notes.list` answers `window_closed`,
/// `describe` marks the graph keeperd's own, and `wire.settings` lists the
/// held domain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_domains_answer_from_keeperd_with_no_window() {
    let (dir, headless, server) = keeperd_holding_with(&[("wire.vaults", "[\"main\"]")], |path| {
        directory_synced(path);
        crate::test_support::graph_synced(path, "tgdrive");
    })
    .await;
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
    let path = keeper_hq_client::databases::replica(dir, &server, "tgdrive", "ana");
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
pub(crate) struct Captured(pub(crate) Arc<Mutex<Vec<u8>>>);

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
    /// Reads that might have raised the desktop's unlock prompt.
    prompts: AtomicUsize,
}

impl Scripted {
    fn new(answers: Vec<Result<Option<String>, SecretError>>) -> Arc<Self> {
        Arc::new(Self {
            answers,
            reads: AtomicUsize::new(0),
            prompts: AtomicUsize::new(0),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn prompts(&self) -> usize {
        self.prompts.load(Ordering::SeqCst)
    }
}

impl Secrets for Scripted {
    fn get_prompting(&self, key: &str) -> Result<Option<String>, SecretError> {
        if key.starts_with("agents-server/") {
            self.prompts.fetch_add(1, Ordering::SeqCst);
        }
        self.get(key)
    }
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
fn daemon_hq(secrets: Arc<dyn Secrets>) -> (tempfile::TempDir, DaemonHq) {
    let dir = private_dir();
    let server = keeper_ports::server::ServerUrl::parse("http://127.0.0.1:9")
        .unwrap()
        .unwrap();
    keeper_core::registry::set_agents_server_url(dir.path(), Some(&server)).unwrap();
    let hq = DaemonHq::open_with(dir.path(), secrets, dir.path().join("account.toml"))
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

/// The `Hq` started past preflight: its status names the server set and is no
/// longer held in `KeyringClosed`.
fn started(hq: &DaemonHq) -> bool {
    let status = hq.hq().status();
    let now = status.borrow();
    now.server.is_some() && now.phase != keeper_hq_client::vm::HqPhase::KeyringClosed
}

/// The store answers with no credential: one warning, and the `Hq` starts
/// anyway (unpaired).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_absent_credential_warns_once_and_starts_unpaired() {
    let warnings = capture();
    let secrets = Scripted::new(vec![Ok(None)]);
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets) as Arc<dyn Secrets>);
    hq.start(|| {});
    // The `Hq` names its server while it starts; ready is said, and its own
    // read of the credential is over, once the start has ended.
    assert!(eventually(Duration::from_secs(10), || hq.is_ready()).await);
    assert!(started(&hq));
    // The warning's line is written by the logger, maybe after that: wait for
    // it, then hold that there is exactly one.
    assert!(eventually(Duration::from_secs(10), || warnings() >= 1).await);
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
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets) as Arc<dyn Secrets>);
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
    assert_eq!(
        secrets.prompts(),
        1,
        "only the start's first check may prompt; every retry reads quietly"
    );
    assert!(eventually(Duration::from_secs(5), || ended.load(Ordering::SeqCst) == 2).await);
    hq.shutdown().await;
}

/// A stop ends the retries: the store is not asked again, and the `Hq`
/// never starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_retries() {
    let _warnings = capture();
    let secrets = Scripted::new(vec![silent()]);
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets) as Arc<dyn Secrets>);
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

/// A secret store whose prompting read waits (a desktop unlock dialog
/// nobody answers) until released.
struct Prompting {
    entered: AtomicUsize,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Secrets for Prompting {
    fn get_prompting(&self, key: &str) -> Result<Option<String>, SecretError> {
        if key.starts_with("agents-server/") {
            self.entered.fetch_add(1, Ordering::SeqCst);
            let _ = self
                .release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(20));
        }
        self.get(key)
    }
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        if key.starts_with("agents-server/") {
            paired()
        } else {
            Ok(None)
        }
    }
    fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

/// Security review, finding 1: a stop while the start's credential check
/// waits on an unlock prompt returns at once, and once the prompt is
/// answered nothing starts: no replica, no file under `hq/`, after the stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_a_slow_prompt_returns_at_once_and_opens_nothing() {
    let (release, waiting) = std::sync::mpsc::channel();
    let secrets = Arc::new(Prompting {
        entered: AtomicUsize::new(0),
        release: std::sync::Mutex::new(waiting),
    });
    let (dir, hq) = daemon_hq(Arc::clone(&secrets) as Arc<dyn Secrets>);
    hq.start(|| {});
    assert!(
        eventually(Duration::from_secs(5), || secrets
            .entered
            .load(Ordering::SeqCst)
            == 1)
        .await,
        "the check waits on its prompt"
    );
    let began = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(2), hq.shutdown())
        .await
        .expect("the stop does not wait on the prompt");
    assert!(began.elapsed() < Duration::from_secs(2));
    release.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!started(&hq), "no start after the stop");
    assert!(hq.hq().sources().is_empty(), "no replica");
    assert!(!dir.path().join("hq").exists(), "nothing under hq/");
}

/// The app's `keeper.db` holding `values` in its settings table.
pub(crate) fn keeper_db(dir: &Path, values: &[(&str, &str)]) {
    let conn = rusqlite::Connection::open(dir.join("keeper.db")).unwrap();
    // As keeper-core's registry opens it (`registry.rs` `open`).
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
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

/// Story E05 S2 (D-3): the agents server's keys are copied from
/// `keeper.db` into `wire/state.db` once, read-only (its bytes and time
/// unchanged), under their own marker; a later open reads `state.db` only,
/// whatever `keeper.db` says then. A key `keeper.db` lacks stays unset.
#[test]
fn the_agents_keys_are_copied_once_read_only() {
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
    let lock = DataLock::acquire(dir.path(), "keeperd test").expect("the lock");
    let store = StateStore::open(&lock).expect("the store");
    assert!(store.migrated_agents().unwrap());
    let value = |store: &StateStore, key: &str| {
        store
            .agent_settings()
            .into_iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v)
    };
    assert_eq!(
        value(&store, "agents.server_url").as_deref(),
        Some("https://hq.example")
    );
    assert_eq!(value(&store, "device.name").as_deref(), Some("desk"));
    assert_eq!(value(&store, "agents.default"), None, "absent: no row");
    assert_eq!(store.get("theme").unwrap(), None, "only the agents keys");
    let after = (
        std::fs::read(&path).unwrap(),
        std::fs::metadata(&path).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after, "keeper.db is read, never written");
    drop(store);

    // The window changes its own copy later: keeperd's store keeps its own,
    // and a second open copies nothing.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE settings SET value = 'laptop' WHERE key = 'device.name'",
        [],
    )
    .unwrap();
    drop(conn);
    let store = StateStore::open(&lock).expect("the store again");
    assert_eq!(value(&store, "device.name").as_deref(), Some("desk"));
    // A write of one of the keys goes to the store; any other key is refused.
    store
        .set_agent_setting("agents.default", Some("nixie"))
        .unwrap();
    assert_eq!(value(&store, "agents.default").as_deref(), Some("nixie"));
    store.set_agent_setting("agents.default", None).unwrap();
    assert_eq!(value(&store, "agents.default"), None);
    assert!(store.set_agent_setting("wire.enabled", Some("1")).is_err());
}

/// With no `keeper.db`, nothing is copied and none is created; the marker
/// is set, so a `keeper.db` written later is never read.
#[test]
fn an_absent_keeper_db_copies_nothing_and_creates_none() {
    let dir = private_dir();
    let lock = DataLock::acquire(dir.path(), "keeperd test").expect("the lock");
    let store = StateStore::open(&lock).expect("the store");
    assert!(store.migrated_agents().unwrap());
    assert!(store.agent_settings().iter().all(|(_, v)| v.is_none()));
    assert!(!dir.path().join("keeper.db").exists(), "none is created");
    drop(store);
    keeper_db(dir.path(), &[("agents.server_url", "https://late.example")]);
    let store = StateStore::open(&lock).expect("the store again");
    assert!(store.agent_settings().iter().all(|(_, v)| v.is_none()));
}

/// The account layer holds every key no settings file sets, as the store
/// holds it (`""` unset); a key a file sets is left out, so the file keeps
/// deciding it.
#[test]
fn a_file_set_key_is_left_to_its_file() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".keeper")).unwrap();
    let mut file = std::fs::File::create(home.path().join(".keeper/keeper.toml")).unwrap();
    writeln!(file, "[settings]\n\"agents.view_mode\" = \"thinking\"").unwrap();
    drop(file);
    let files = file_layers(Some(home.path()), "test-host");
    let set = file_set(&files);
    assert_eq!(set, vec!["agents.view_mode"]);
    assert_eq!(
        files
            .overrides
            .get("agents.view_mode")
            .map(|o| o.value.as_str()),
        Some("thinking")
    );
    let dir = private_dir();
    let layers = agent_layers(
        dir.path(),
        &[
            ("agents.server_url", Some("https://hq.example".to_owned())),
            ("agents.view_mode", Some("verbose".to_owned())),
        ],
        &set,
    );
    let value = |key: &str| layers.overrides.get(key).map(|o| o.value.clone());
    assert_eq!(
        value("agents.server_url").as_deref(),
        Some("https://hq.example")
    );
    assert_eq!(value("agents.view_mode"), None, "the file's");
    assert_eq!(value("agents.default").as_deref(), Some(""), "unset");
    assert!(file_layers(None, "test-host").overrides.is_empty());
}

/// The security review: the window holds its WAL-mode `keeper.db` open with
/// a write still in the log (not checkpointed); keeperd's read-only reader
/// sees the committed value and writes nothing.
#[test]
fn the_layers_read_a_wal_keeper_db_the_window_holds_open() {
    let dir = private_dir();
    keeper_db(dir.path(), &[("agents.server_url", "https://old.example")]);
    let app = rusqlite::Connection::open(dir.path().join("keeper.db")).unwrap();
    app.pragma_update(None, "journal_mode", "WAL").unwrap();
    app.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    app.execute(
        "UPDATE settings SET value = ?1 WHERE key = 'agents.server_url'",
        ["https://hq.example"],
    )
    .unwrap();
    assert!(
        dir.path().join("keeper.db-wal").exists(),
        "the write is in the log"
    );
    // Story E05 S2: the one reader of `keeper.db` left is the store's
    // one-time copy of the agents keys.
    let read = crate::state::read_keeper_db(dir.path(), &AGENT_KEYS).expect("read");
    assert_eq!(
        read.iter()
            .find(|(key, _)| *key == "agents.server_url")
            .map(|(_, value)| value.as_str()),
        Some("https://hq.example")
    );
    drop(app);
}

/// The security review: `keeper.db` opened `NOFOLLOW` — a symbolic link in
/// its place (a same-user process pointing keeperd at another database) is
/// refused, never read.
#[test]
fn a_symlinked_keeper_db_is_refused() {
    let elsewhere = private_dir();
    keeper_db(
        elsewhere.path(),
        &[("agents.server_url", "https://elsewhere.example")],
    );
    let dir = private_dir();
    std::os::unix::fs::symlink(
        elsewhere.path().join("keeper.db"),
        dir.path().join("keeper.db"),
    )
    .unwrap();
    let read = crate::state::read_keeper_db(dir.path(), &AGENT_KEYS);
    assert!(
        read.is_err(),
        "a linked keeper.db is not read: {:?}",
        read.map(|values| values.len())
    );
}

/// Exactly the keys the `Hq` reads, by their registry names.
#[test]
fn the_overridden_keys_are_the_ones_the_hq_reads() {
    assert_eq!(
        AGENT_KEYS,
        [
            "agents.server_url",
            "agents.default",
            keeper_core::registry::AGENTS_VIEW_MODE_KEY,
            "device.name",
            "ui.default_agent_chooser_dismissed"
        ]
    );
}

/// Security review, finding 5: a stream (`graph.watch`) and `link.resolve`
/// run on keeperd's own binding through `DaemonBound` once it is bound, over
/// the real `wire.sock` with no window.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_and_a_link_run_on_keeperds_binding() {
    let (dir, headless, server) = keeperd_holding(&[]).await;
    let wire = Client::connect(dir.path(), "keeperd-replicas-test")
        .await
        .expect("connects");
    let target = json!({"target": {"server": server, "domain": "tgdrive"}});
    // `graph.watch` ticks only after a commit: on keeperd's bound replica
    // it stays open with nothing to say, while a domain not bound here is
    // the stream's one answer at once (an error), as an unbound operation
    // or `domains_opening` would be.
    let mut watching = wire.watch("graph.watch", target, door(Door::Cli)).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), watching.next())
            .await
            .is_err(),
        "graph.watch is open on keeperd's replica, with no error"
    );
    drop(watching);
    let elsewhere = json!({"target": {"server": server, "domain": "elsewhere"}});
    let mut refused = wire.watch("graph.watch", elsewhere, door(Door::Cli)).await;
    let answer = tokio::time::timeout(Duration::from_secs(10), refused.next())
        .await
        .expect("the stream answers")
        .expect("one item");
    let error = answer.expect_err("a domain not bound here");
    assert_eq!(error.code, Code::NotFound, "{error:?}");
    drop(refused);

    let link = keeper_link_api::node_link("tgdrive", "01JF0000000000000000000001");
    let resolved = wire
        .call("link.resolve", json!({"link": link}), door(Door::Cli))
        .await
        .expect("link.resolve answers from keeperd's binding");
    assert_eq!(resolved["server"], json!(server), "{resolved}");
    assert_eq!(resolved["domain"], "tgdrive", "{resolved}");
    assert_eq!(resolved["node"], "01JF0000000000000000000001", "{resolved}");
    assert!(!headless.link().attached());
    drop(headless.stop().await);
}

/// Story 0.6: while the secret store is silent/locked, `DaemonHq` publishes
/// `HqPhase::KeyringClosed` (with `server` populated, no offer, `Unavailable`
/// sign-in, `pair_redeem` refused, zero files deleted) and transitions
/// straight to `HqPhase::Paired` once the store answers — never passing
/// through `NoServer` or `NotPaired`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mock_store_transitions_closed_to_open_without_not_paired() {
    use keeper_hq_client::vm::{HqHolderVm, HqPhase, HqSignInState};

    let _warnings = capture();
    let unlocked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reads = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(AtomicUsize::new(0));

    struct GatedStore {
        unlocked: Arc<std::sync::atomic::AtomicBool>,
        reads: Arc<AtomicUsize>,
        prompts: Arc<AtomicUsize>,
    }

    impl Secrets for GatedStore {
        fn get_prompting(&self, key: &str) -> Result<Option<String>, SecretError> {
            if key.starts_with("agents-server/") {
                self.prompts.fetch_add(1, Ordering::SeqCst);
            }
            self.get(key)
        }
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            if !key.starts_with("agents-server/") {
                return Ok(None);
            }
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.unlocked.load(Ordering::SeqCst) {
                paired()
            } else {
                silent()
            }
        }
        fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
    }

    let store = Arc::new(GatedStore {
        unlocked: Arc::clone(&unlocked),
        reads: Arc::clone(&reads),
        prompts: Arc::clone(&prompts),
    });
    let (dir, hq) = daemon_hq(Arc::clone(&store) as Arc<dyn Secrets>);
    let marker = dir.path().join("kept-file-must-survive.txt");
    std::fs::write(&marker, b"untouched").unwrap();

    let seen_phases = Arc::new(Mutex::new(Vec::<HqPhase>::new()));
    let mut watch = hq.hq().status();
    let seen_clone = Arc::clone(&seen_phases);
    let observer = tokio::spawn(async move {
        while watch.changed().await.is_ok() {
            let phase = watch.borrow_and_update().phase;
            seen_clone.lock().unwrap().push(phase);
        }
    });

    hq.start(|| {});
    assert!(
        eventually(Duration::from_secs(5), || {
            hq.hq().status().borrow().phase == HqPhase::KeyringClosed
                && seen_phases
                    .lock()
                    .unwrap()
                    .contains(&HqPhase::KeyringClosed)
        })
        .await,
        "must enter KeyringClosed when secret store is silent"
    );
    {
        let status = hq.hq().status().borrow().clone();
        assert_eq!(status.phase, HqPhase::KeyringClosed);
        assert_eq!(status.server.as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(status.offer, None);
        assert_eq!(status.sign_in.state, HqSignInState::Unavailable);
        assert_eq!(status.holder, Some(HqHolderVm::Failed));
    }
    assert!(
        hq.hq()
            .pair_redeem("0123456789ABCDEFGHJKMNPQ")
            .await
            .is_err(),
        "pair_redeem must be refused while KeyringClosed"
    );

    // Unlock the secret store and wake retry immediately.
    unlocked.store(true, Ordering::SeqCst);
    hq.wake_retry();
    assert!(
        eventually(Duration::from_secs(10), || {
            hq.hq().status().borrow().phase == HqPhase::Paired
                && seen_phases.lock().unwrap().contains(&HqPhase::Paired)
        })
        .await,
        "must auto-recover to Paired once keyring answers"
    );
    observer.abort();

    let phases = seen_phases.lock().unwrap().clone();
    assert!(
        phases.contains(&HqPhase::KeyringClosed),
        "observed KeyringClosed: {phases:?}"
    );
    assert!(
        phases.contains(&HqPhase::Paired),
        "observed Paired: {phases:?}"
    );
    assert!(
        !phases.contains(&HqPhase::NotPaired),
        "must never flash NotPaired while keyring is closed: {phases:?}"
    );
    assert!(
        !phases.contains(&HqPhase::NoServer),
        "must never flash NoServer while keyring is closed: {phases:?}"
    );
    assert_eq!(
        prompts.load(Ordering::SeqCst),
        1,
        "only the first startup check may prompt; retries stay quiet"
    );
    assert!(marker.exists(), "nothing deleted while keyring was closed");
    hq.shutdown().await;
}

/// Story 0.6: `DaemonHq`'s `subject_reader` caches the bound OIDC principal in
/// memory (avoiding repeated keyring reads on every tick) and preserves the
/// in-memory `SignedIn` principal if the keyring locks or crashes mid-run.
#[test]
fn principal_cache_avoids_polling_and_preserves_signed_in_on_mid_run_lock() {
    use crate::daemon_hq::AccountPrincipalState;

    struct ToggleSecrets {
        value: Mutex<Option<String>>,
        locked: std::sync::atomic::AtomicBool,
        reads: AtomicUsize,
    }

    impl Secrets for ToggleSecrets {
        fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.locked.load(Ordering::SeqCst) {
                return Err(SecretError("keyring locked".to_owned()));
            }
            Ok(self.value.lock().unwrap().clone())
        }
        fn set(&self, _: &str, value: &str) -> Result<(), SecretError> {
            *self.value.lock().unwrap() = Some(value.to_owned());
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), SecretError> {
            *self.value.lock().unwrap() = None;
            Ok(())
        }
    }

    let dir = private_dir();
    let account_toml = dir.path().join("account.toml");
    let desc = keeper_core::org_account::descriptor::parse_json(
        &json!({
            "version": 1,
            "id": "acme",
            "name": "Acme",
            "auth": {"issuer": "https://id.example.org", "client_id": "keeper"},
            "config": {"url": "https://git.example.org/org/config.git"},
        })
        .to_string(),
    )
    .unwrap();
    keeper_core::org_account::descriptor::store(&account_toml, &desc).unwrap();

    let session = json!({
        "binding": {
            "issuer": "https://id.example.org",
            "client_id": "keeper",
            "token_endpoint": null,
            "repo_url": null,
        },
        "iss": "https://id.example.org",
        "sub": "sub-42",
        "refresh_token": "r-1",
        "access_token": "a-1",
        "access_expires_ms": 1,
        "id_token": "i-1",
        "login": "ana",
        "display_name": "Ana",
        "email": null,
        "roles": [],
        "sign_in": "s-1",
    });
    let secrets = Arc::new(ToggleSecrets {
        value: Mutex::new(Some(session.to_string())),
        locked: std::sync::atomic::AtomicBool::new(false),
        reads: AtomicUsize::new(0),
    });

    let hq = DaemonHq::open_with(
        dir.path(),
        Arc::clone(&secrets) as Arc<dyn Secrets>,
        account_toml,
    );
    let reader = hq.subject_reader();
    let expected = AccountPrincipalState::SignedIn(crate::state::preview_subject_hash(
        "https://id.example.org",
        "sub-42",
    ));

    for _ in 0..50 {
        assert_eq!(reader(), Ok(expected.clone()));
    }
    assert_eq!(
        secrets.reads.load(Ordering::SeqCst),
        1,
        "50 steady-state subject reads must hit the secret store only once"
    );

    // Mid-run keyring lock + invalidation: keeps the signed-in principal in
    // memory instead of failing or logging out.
    secrets.locked.store(true, Ordering::SeqCst);
    crate::state::bump_preview_consent_generation();
    assert_eq!(reader(), Ok(expected));
    assert_eq!(secrets.reads.load(Ordering::SeqCst), 2);

    // Keyring unlocks and session is genuinely removed: real sign-out is noticed.
    secrets.locked.store(false, Ordering::SeqCst);
    *secrets.value.lock().unwrap() = None;
    crate::state::bump_preview_consent_generation();
    assert_eq!(reader(), Ok(AccountPrincipalState::SignedOut));
}

/// Story 0.6: if the keyring locks in the narrow window between preflight
/// answering `Ready` and `Hq::start()` reading the pairing, `DaemonHq::start()`
/// publishes `KeyringClosed`, loops back into quiet `retried()`, and opens
/// `Paired` once the keyring answers again instead of exiting the start task.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn re_lock_between_preflight_and_start_loops_back_to_retry_and_recovers() {
    use keeper_hq_client::vm::HqPhase;

    let _warnings = capture();
    // Read 0 (preflight): Ready; Read 1 (Hq::start()): Keychain error (re-locked);
    // Read 2 (retried()): Ready; Read 3 (Hq::start()): Paired.
    let secrets = Scripted::new(vec![paired(), silent(), paired()]);
    let (_dir, hq) = daemon_hq(Arc::clone(&secrets) as Arc<dyn Secrets>);
    hq.start(|| {});
    assert!(
        eventually(Duration::from_secs(10), || {
            hq.hq().status().borrow().phase == HqPhase::Paired
        })
        .await,
        "must loop back into quiet retry after narrow re-lock and recover to Paired"
    );
    assert!(
        secrets.reads() >= 4,
        "expected preflight + failed start + retry + recovered start, got {}",
        secrets.reads()
    );
    assert_eq!(
        secrets.prompts(),
        1,
        "only the initial preflight may prompt; recovery retries stay quiet"
    );
    hq.shutdown().await;
}

/// Story 0.6: a keyring change signal wakes `DaemonHq::retried()` immediately
/// out of a long backoff (30s) so `KeyringClosed` recovers to `Paired` without
/// waiting for the timer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keyring_change_signal_wakes_daemon_hq_immediately_out_of_long_backoff() {
    use keeper_hq_client::vm::HqPhase;

    let _warnings = capture();
    let unlocked = Arc::new(std::sync::atomic::AtomicBool::new(false));

    struct ToggleStore(Arc<std::sync::atomic::AtomicBool>);
    impl Secrets for ToggleStore {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            if !key.starts_with("agents-server/") {
                return Ok(None);
            }
            if self.0.load(Ordering::SeqCst) {
                paired()
            } else {
                silent()
            }
        }
        fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), SecretError> {
            Ok(())
        }
    }

    let dir = private_dir();
    let server = keeper_ports::server::ServerUrl::parse("http://127.0.0.1:9")
        .unwrap()
        .unwrap();
    keeper_core::registry::set_agents_server_url(dir.path(), Some(&server)).unwrap();
    let hq = DaemonHq::open_with(
        dir.path(),
        Arc::new(ToggleStore(Arc::clone(&unlocked))) as Arc<dyn Secrets>,
        dir.path().join("account.toml"),
    )
    .with_retry(Duration::from_secs(30), Duration::from_secs(60));

    hq.start(|| {});
    assert!(
        eventually(Duration::from_secs(5), || {
            hq.hq().status().borrow().phase == HqPhase::KeyringClosed
        })
        .await,
        "must enter KeyringClosed"
    );
    // Let `retried()` enter its 30s sleep, then unlock and fire signal wake.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let began = std::time::Instant::now();
    unlocked.store(true, Ordering::SeqCst);
    #[cfg(target_os = "linux")]
    crate::linux_secrets::note_keyring_changed();
    hq.wake_retry_on_signal();

    assert!(
        eventually(Duration::from_secs(5), || {
            hq.hq().status().borrow().phase == HqPhase::Paired
        })
        .await,
        "signal wake must recover immediately out of 30s backoff"
    );
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "must wake immediately, elapsed {:?}",
        began.elapsed()
    );
    hq.shutdown().await;
}
