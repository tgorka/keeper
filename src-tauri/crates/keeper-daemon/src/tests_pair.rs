//! The shell's socket pair (story E02 S3; E02-REQ-15, E02-REQ-16,
//! E02-REQ-17, E02-REQ-18, E02-REQ-20, E02-REQ-21, E02-REQ-31, E02-REQ-32;
//! INV-3): a real `Headless`, a real `UnixStream::pair()`, and the
//! shell-side [`ShellChannel`] with a [`RelayHost`] double standing for
//! keeper's window.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, Door, ErrorCode, Reply};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, DataLock, Detail};
use serde_json::{json, Value};
use tokio::net::UnixStream;

use crate::attach::{AttachRefusal, AttachReport, RelayHost, ShellChannel};
use crate::headless::Headless;
use crate::manifest::{Hosting, MODULES};
use crate::shell::ReportedDomain;
use crate::state::StateStore;
use crate::tests_headless::upsert;

const SERVER: &str = "https://hq.example";
const DOMAIN: &str = "work";

fn private_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    dir
}

/// `keeperd` in daemon mode under `values`.
fn start(values: &[(&str, &str)]) -> (tempfile::TempDir, Headless) {
    let dir = private_dir();
    let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").expect("the lock"));
    {
        let store = StateStore::open(&lock).expect("the store opens");
        let mut all: Vec<(&str, String)> = vec![("daemon.mode", "daemon".to_owned())];
        all.extend(values.iter().map(|(k, v)| (*k, (*v).to_owned())));
        store.set_many(&all).expect("seeded");
    }
    let headless = Headless::start_with(
        lock,
        "test-build".into(),
        keeper_wire::Limits::default(),
        None,
    )
    .expect("keeperd starts");
    (dir, headless)
}

/// What the window ran for `keeperd`: the caller and operation of each
/// relay.
#[derive(Default)]
struct Window {
    ran: Mutex<Vec<(Relayed, String)>>,
    opened: Mutex<Vec<Option<String>>>,
}

fn who(caller: Relayed) -> &'static str {
    match caller {
        Relayed::Local => "local",
        Relayed::Wire(Door::Cli) => "cli",
        Relayed::Wire(Door::Mcp) => "mcp",
        Relayed::Wire(Door::Web) => "web",
    }
}

impl RelayHost for Window {
    fn relayed_call(
        &self,
        caller: Relayed,
        operation: String,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        self.ran.lock().unwrap().push((caller, operation.clone()));
        Box::pin(
            async move { Ok(json!({"ran": operation, "caller": who(caller), "input": input})) },
        )
    }

    fn relayed_watch(
        &self,
        caller: Relayed,
        operation: String,
        _input: Value,
    ) -> BoxStream<'static, Reply> {
        self.ran.lock().unwrap().push((caller, operation.clone()));
        keeper_runtime_api::stream_error(keeper_runtime_api::OpError::new(
            ErrorCode::Unavailable,
            "window_closed",
            "no stream here",
        ))
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
        self.opened.lock().unwrap().push(link);
        Box::pin(async { Ok(()) })
    }
}

fn shell_modules() -> Vec<String> {
    MODULES
        .iter()
        .filter(|(_, hosting)| *hosting == Hosting::Shell)
        .map(|(id, _)| (*id).to_owned())
        .collect()
}

fn report(server_url: Option<&str>) -> AttachReport {
    AttachReport {
        modules: shell_modules(),
        domains: vec![ReportedDomain {
            server: SERVER.to_owned(),
            domain: DOMAIN.to_owned(),
            actor: Some("ana".to_owned()),
            eligible: None,
        }],
        vaults: vec!["main".to_owned()],
        server_url: server_url.map(str::to_owned),
        ..AttachReport::default()
    }
}

fn digest() -> String {
    crate::info(String::new(), Vec::new(), Vec::new()).snapshot_digest
}

/// The shell attached to `headless` over a real pair: both ends' answers.
async fn attach_with(
    headless: &Headless,
    own_digest: &str,
    report: AttachReport,
    window: Arc<Window>,
) -> (
    Result<(), crate::shell::AttachError>,
    Result<ShellChannel, AttachRefusal>,
) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    tokio::join!(
        headless.attach_shell(theirs),
        ShellChannel::connect(ours, own_digest, report, window)
    )
}

async fn attach(headless: &Headless, window: Arc<Window>) -> ShellChannel {
    let (attached, channel) = attach_with(headless, &digest(), report(None), window).await;
    attached.expect("keeperd attached the shell");
    channel.expect("the shell attached")
}

async fn client(dir: &Path) -> Client {
    Client::connect(dir, "keeperd-pair-test")
        .await
        .expect("connects")
}

fn door(door: Door) -> CallOptions {
    CallOptions {
        door: Some(match door {
            Door::Cli => keeper_wire_api::Door::Cli,
            Door::Mcp => keeper_wire_api::Door::Mcp,
            Door::Web => keeper_wire_api::Door::Web,
        }),
        ..CallOptions::default()
    }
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

/// E02-REQ-15, E02-REQ-21, INV-3: a `decide` operation sent on the pair
/// runs as the person (its proxied handler reaches the window as `local`,
/// and keeperd's own `wire.settings_set` changes the switch); the same
/// operations on `wire.sock`, Cli and Mcp, answer the bytes of an unknown id
/// and run nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decide_on_the_pair_is_local_and_not_found_on_the_wire() {
    let (dir, headless) = start(&[("wire.enabled", "1")]);
    let window = Arc::new(Window::default());
    let channel = attach(&headless, Arc::clone(&window)).await;

    // Story E05 S1: `graph` is keeperd's own. A decision over the pair runs
    // as the person on keeperd's graph module, bound here to no domain: its
    // own handler decodes the input and refuses it (no field it needs),
    // which an unknown operation never does; the window is never asked.
    let decided = channel.call("graph.decide", json!({})).await.unwrap_err();
    assert_eq!(decided.code, ErrorCode::InvalidArgument, "{decided:?}");
    assert_ne!(decided.reason, "unknown_operation");
    assert!(
        window.ran.lock().unwrap().is_empty(),
        "the window ran nothing"
    );
    let set = channel
        .call("wire.settings_set", json!({"writes": "propose"}))
        .await
        .expect("a switch over the pair");
    assert_eq!(set["writes"], "propose");

    let ran_before = window.ran.lock().unwrap().len();
    let handler_calls = headless.runtime().wire_handler_calls();
    let wire = client(dir.path()).await;
    let unknown = wire
        .call("graph.nope", json!({}), door(Door::Cli))
        .await
        .unwrap_err();
    for d in [Door::Cli, Door::Mcp] {
        for op in [
            "graph.decide",
            "wire.settings_set",
            "wire.settings",
            "wire.proposals",
            "wire.proposal_decide",
            "a2ui.action_emit",
            "a2ui.state_check",
            "a2ui.surface_restore",
            "a2ui.state_keep",
            "a2ui.kept_list",
            "a2ui.kept_remove",
            "a2ui.typed_keep",
            "a2ui.typed_get",
            "a2ui.save_ask_clear",
        ] {
            let refused = wire.call(op, json!({}), door(d)).await.unwrap_err();
            assert_eq!(refused, unknown, "{op} over {d:?}");
            assert_eq!(refused.code, Code::NotFound);
        }
    }
    assert_eq!(
        window.ran.lock().unwrap().len(),
        ran_before,
        "the window ran nothing"
    );
    assert_eq!(headless.runtime().wire_handler_calls(), handler_calls);
    assert_eq!(
        headless.store().get("wire.writes").unwrap().as_deref(),
        Some("propose")
    );
    assert!(window
        .ran
        .lock()
        .unwrap()
        .iter()
        .all(|(caller, _)| *caller == Relayed::Local));
    drop(channel);
    drop(headless.stop().await);
}

/// E02-REQ-16: a Cli call to a shell-hosted operation reaches the window as
/// `wire` / `cli`, verbatim; `describe` over the pair marks it `hosted:
/// shell`, and lists the Local-only operations a wire door never sees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cli_call_is_relayed_to_the_window_as_wire_cli() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let window = Arc::new(Window::default());
    let channel = attach(&headless, Arc::clone(&window)).await;
    let wire = client(dir.path()).await;
    let input = json!({"vault": "main", "limit": 2});
    let relayed = wire
        .call("notes.list", input.clone(), door(Door::Cli))
        .await
        .expect("relayed");
    assert_eq!(relayed["caller"], "cli");
    assert_eq!(relayed["input"], input);
    assert_eq!(
        window.ran.lock().unwrap().last().cloned(),
        Some((Relayed::Wire(Door::Cli), "notes.list".to_owned()))
    );

    let described = channel.describe(Detail::Concise).await.expect("describe");
    let entry = |id: &str| {
        described
            .iter()
            .find(|e| e.id == id)
            .unwrap_or_else(|| panic!("{id} listed"))
            .clone()
    };
    assert_eq!(entry("notes.list").hosted.as_deref(), Some("shell"));
    assert_eq!(
        entry("sessions.list").hosted,
        None,
        "keeperd's own (E05 S1)"
    );
    assert_eq!(entry("a2ui.state_watch").hosted, None);
    assert_eq!(entry("wire.settings_set").effect, "decide");
    assert_eq!(entry("app.version").hosted, None);
    drop(channel);
    drop(headless.stop().await);
}

/// E02-REQ-18: a shell of another catalogue refuses before it sends
/// `attach`: keeperd attaches nothing, and the pair is closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_digest_mismatch_refuses_before_attach() {
    let (_dir, headless) = start(&[]);
    let window = Arc::new(Window::default());
    let (attached, channel) =
        attach_with(&headless, "another-catalogue", report(Some(SERVER)), window).await;
    let Err(AttachRefusal::Digest { ours, theirs }) = channel else {
        panic!("a digest refusal");
    };
    assert_eq!(ours, "another-catalogue");
    assert_eq!(theirs, digest());
    assert!(attached.is_err(), "keeperd attached no shell");
    assert!(!headless.link().attached());
    assert_eq!(
        headless.store().server_url(),
        None,
        "no report was read, so no mirror was written"
    );
    drop(headless.stop().await);
}

/// E02-REQ-17: with no window, an agent's `present` is stored in keeperd's
/// `a2ui.db` and starts nothing (no starter is even asked); once the window
/// attaches, its `a2ui.state_watch` over the pair opens with that surface.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_surface_drawn_with_no_window_is_read_once_one_attaches() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.surfaces", "on")]);
    let wire = client(dir.path()).await;
    let drawn = wire
        .call("a2ui.surface_upsert", upsert("no_window"), door(Door::Mcp))
        .await
        .expect("stored with no window");
    assert!(drawn["owner_token"].is_string(), "{drawn}");
    assert!(dir.path().join("a2ui").join("a2ui.db").is_file());
    assert!(!headless.link().attached());

    let channel = attach(&headless, Arc::new(Window::default())).await;
    let mut watch = channel.watch("a2ui.state_watch", json!({}));
    let first = tokio::time::timeout(
        Duration::from_secs(5),
        std::future::poll_fn(|cx| watch.as_mut().poll_next(cx)),
    )
    .await
    .expect("the opening batch")
    .expect("an item")
    .expect("a batch");
    assert_eq!(first["surfaceId"], "no_window", "{first}");
    drop(watch);

    // `wire.surfaces` off: the agent is refused.
    headless.store().set("wire.surfaces", "off").unwrap();
    let refused = wire
        .call(
            "a2ui.surface_upsert",
            upsert("refused_one"),
            door(Door::Mcp),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::Refused);
    assert_eq!(refused.reason.as_deref(), Some("surfaces_refused"));
    drop(channel);
    drop(headless.stop().await);
}

/// Story E05 S2 (D-3, the security review): keeperd's `wire/state.db` holds
/// the agents server's address in daemon mode. A window reporting none at its
/// attach (its `keeper.db` absent or empty), another one, or sending a change
/// of its own copy later (a `keep_here` that failed) never changes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_windows_copy_of_the_address_never_changes_keeperds() {
    let (_dir, headless) = start(&[]);
    let store = Arc::clone(headless.store());
    store
        .set_agent_setting("agents.server_url", Some("https://kept.example"))
        .unwrap();
    for reported in [None, Some("https://behind.example")] {
        let (attached, channel) = attach_with(
            &headless,
            &digest(),
            report(reported),
            Arc::new(Window::default()),
        )
        .await;
        attached.unwrap();
        let channel = channel.unwrap();
        channel.server_url(Some("https://y.example".to_owned()));
        channel.server_url(None);
        // A frame the pair carried after the ones above: they were read.
        channel.call("wire.settings", json!({})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(store.server_url().as_deref(), Some("https://kept.example"));
        drop(channel);
        assert!(eventually(Duration::from_secs(5), || !headless.link().attached()).await);
    }
    drop(headless.stop().await);
}

/// E02-REQ-32: in daemon mode a sync target set keeps the panels local
/// (keeperd composes the store with no sync link), and `wire.settings`
/// says so and names keeperd as the host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_target_stays_local_in_daemon_mode() {
    let (_dir, headless) = start(&[(
        "a2ui.sync_target",
        r#"{"server": "https://hq.example", "domain": "work"}"#,
    )]);
    let channel = attach(&headless, Arc::new(Window::default())).await;
    let settings = channel.call("wire.settings", json!({})).await.unwrap();
    assert_eq!(settings["panels_local"], true, "{settings}");
    assert_eq!(settings["host"], "daemon");
    drop(channel);
    drop(headless.stop().await);
}

/// E02-REQ-16: Settings over the pair: a switch, a reach list and a
/// proposal list round-trip through keeperd's `state.db` and ledger; a bad
/// input names its field.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_over_the_pair_round_trip_the_state_store() {
    let (_dir, headless) = start(&[]);
    let channel = attach(&headless, Arc::new(Window::default())).await;
    let set = channel
        .call(
            "wire.settings_set",
            json!({"enabled": true, "domains": [{"server": SERVER, "domain": DOMAIN}],
                   "surfaces": true}),
        )
        .await
        .expect("set");
    assert_eq!(set["enabled"], true);
    assert_eq!(set["panels_local"], false);
    assert_eq!(
        headless.store().get("wire.enabled").unwrap().as_deref(),
        Some("1")
    );
    assert_eq!(
        headless.store().get("wire.surfaces").unwrap().as_deref(),
        Some("on")
    );
    let read = channel.call("wire.settings", json!({})).await.unwrap();
    assert_eq!(read, set);
    // The groups' list (D-52) is its own key: neither list writes the other.
    assert_eq!(set["group_domains"], json!([]));
    let groups = json!([{"server": SERVER, "domain": "team"}]);
    let grouped = channel
        .call("wire.settings_set", json!({"group_domains": groups}))
        .await
        .expect("set the groups");
    assert_eq!(grouped["group_domains"], groups);
    assert_eq!(grouped["domains"], set["domains"]);
    let policy = headless.store().policy();
    assert_eq!((policy.domains.len(), policy.group_domains.len()), (1, 1));
    let padded = channel
        .call(
            "wire.settings_set",
            json!({"group_domains": [{"server": SERVER, "domain": " team"}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(padded.code, ErrorCode::InvalidArgument);
    let bad = channel
        .call("wire.settings_set", json!({"writes": "sometimes"}))
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidArgument);
    let ledger = channel.call("wire.proposals", json!({})).await.unwrap();
    assert_eq!(ledger["entries"], json!([]));
    let missing = channel
        .call(
            "wire.proposal_decide",
            json!({"proposal_id": "p", "revision": "r", "digest": "d", "approve": true}),
        )
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    drop(channel);
    drop(headless.stop().await);
}

/// The launcher frame reaches the attached window, which shows itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_window_reaches_the_attached_window() {
    let (dir, headless) = start(&[]);
    let window = Arc::new(Window::default());
    let channel = attach(&headless, Arc::clone(&window)).await;
    let launcher = client(dir.path()).await;
    let opened = launcher
        .open_window(Some("keeper://view/journey".into()))
        .await
        .unwrap();
    assert_eq!(opened, json!({"window": "focused"}));
    assert_eq!(
        window.opened.lock().unwrap().as_slice(),
        [Some("keeper://view/journey".to_owned())]
    );
    drop(channel);
    drop(headless.stop().await);
}

/// The window's pair ends with keeperd's stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pair_ends_at_the_stop() {
    let (_dir, headless) = start(&[]);
    let channel = attach(&headless, Arc::new(Window::default())).await;
    drop(headless.stop().await);
    tokio::time::timeout(Duration::from_secs(5), channel.closed())
        .await
        .expect("the pair ends");
}

fn percentile(sorted: &[Duration], p: usize) -> Duration {
    let rank = (sorted.len() * p).div_ceil(100).max(1) - 1;
    sorted[rank.min(sorted.len() - 1)]
}

/// The OKR-1 bound speaks for a person's machine, not a shared CI runner
/// building debug: gated everywhere except under `CI`, where
/// `KEEPER_OKR_GATE=1` turns it back on (as `keeper-a2ui`'s bench).
fn gated() -> bool {
    std::env::var_os("CI").is_none() || std::env::var("KEEPER_OKR_GATE").is_ok_and(|v| v == "1")
}

/// E02-REQ-20 (OKR-1): 1,000 `app.version` round trips over a real socket
/// pair through the shell-side client; p50 and p95 printed, p95 at most
/// 25 ms.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bench_pair_read_round_trip_p95_within_okr_1() {
    const CALLS: usize = 1_000;
    const P95_BOUND: Duration = Duration::from_millis(25);
    let (_dir, headless) = start(&[]);
    let channel = attach(&headless, Arc::new(Window::default())).await;
    for _ in 0..50 {
        channel.call("app.version", json!({})).await.unwrap();
    }
    let mut timings = Vec::with_capacity(CALLS);
    for _ in 0..CALLS {
        let started = Instant::now();
        let version = channel.call("app.version", json!({})).await.unwrap();
        timings.push(started.elapsed());
        assert!(version["version"].is_string());
    }
    timings.sort_unstable();
    let p50 = percentile(&timings, 50);
    let p95 = percentile(&timings, 95);
    println!(
        "pair app.version: {CALLS} round trips, p50 {:.3} ms, p95 {:.3} ms, max {:.3} ms",
        p50.as_secs_f64() * 1e3,
        p95.as_secs_f64() * 1e3,
        timings[timings.len() - 1].as_secs_f64() * 1e3,
    );
    if gated() {
        assert!(p95 <= P95_BOUND, "p95 {p95:?} over {P95_BOUND:?}");
    } else if p95 > P95_BOUND {
        println!("note: p95 {p95:?} over {P95_BOUND:?} on a shared CI runner; reported, not gated");
    }
    drop(channel);
    drop(headless.stop().await);
}

/// Review: the hosted modules can change after the attach (a binding made
/// later adds one): a `domains` report naming `modules` replaces the list,
/// and keeperd relays the new module's calls instead of answering
/// `window_closed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_after_the_attach_registers_new_modules() {
    let (dir, headless) = start(&[("wire.enabled", "1"), ("wire.vaults", "[\"main\"]")]);
    let window = Arc::new(Window::default());
    let mut first = report(None);
    first.modules = Vec::new();
    let (attached, channel) = attach_with(&headless, &digest(), first.clone(), window).await;
    attached.unwrap();
    let channel = channel.unwrap();
    let wire = client(dir.path()).await;
    let input = json!({"vault": "main"});
    let closed = wire
        .call("notes.list", input.clone(), door(Door::Cli))
        .await
        .unwrap_err();
    assert_eq!(closed.reason.as_deref(), Some("window_closed"));

    let mut later = first;
    later.modules = shell_modules();
    channel.domains(&later);
    let link = headless.link().clone();
    assert!(eventually(Duration::from_secs(5), || link.hosts("notes")).await);
    let relayed = wire
        .call("notes.list", input, door(Door::Cli))
        .await
        .expect("relayed once registered");
    assert_eq!(relayed["caller"], "cli");
    drop(channel);
    drop(headless.stop().await);
}

/// The test process's children running `sleep` (the test starter's
/// windows).
#[cfg(target_os = "linux")]
fn sleeping_children() -> Vec<u32> {
    let mut found = Vec::new();
    for task in std::fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten()
    {
        let listed = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        for pid in listed
            .split_whitespace()
            .filter_map(|p| p.parse::<u32>().ok())
        {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            if String::from_utf8_lossy(&cmdline).contains("sleep") {
                found.push(pid);
            }
        }
    }
    found
}

/// E02-REQ-14: `open_window` with no window starts one through the starter
/// (`{"window":"started"}`); a second while it starts starts no second
/// process; once the window time passes with no attach, the start clears
/// (nothing is killed), the next `open_window` inside the failure's
/// cooldown answers `window_cooling_down` (security review MED 5), and the one
/// after it starts again.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_window_starts_one_window_and_clears_a_start_that_never_attaches() {
    let dir = private_dir();
    let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").expect("the lock"));
    StateStore::open(&lock)
        .expect("the store opens")
        .set("daemon.mode", "daemon")
        .expect("seeded");
    let starter = crate::start::ShellStarter::command("/bin/sh", &["-c", "exec sleep 30"]);
    let headless =
        Headless::start_testing(lock, Some(starter), Duration::from_millis(700)).expect("starts");
    let launcher = client(dir.path()).await;

    let started = launcher.open_window(None).await.expect("started");
    assert_eq!(started, json!({"window": "started"}));
    let again = launcher
        .open_window(Some("keeper://view/journey".into()))
        .await
        .expect("still starting");
    assert_eq!(again, json!({"window": "started"}));
    assert!(eventually(Duration::from_secs(5), || sleeping_children().len() == 1).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        sleeping_children().len(),
        1,
        "a second frame starts nothing"
    );

    // The window never attaches: past its time the start clears and cools
    // the next one down for a second.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!headless.link().attached());
    assert_eq!(sleeping_children().len(), 1, "nothing was killed");
    // A frame while the start is still clearing answers `started` and
    // starts nothing; the first after it, inside the cooldown, is refused.
    let until = Instant::now() + Duration::from_secs(3);
    let cooling = loop {
        match launcher.open_window(None).await {
            Ok(answer) if Instant::now() < until => {
                assert_eq!(answer, json!({"window": "started"}));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            answer => break answer.expect_err("inside the cooldown"),
        }
    };
    assert_eq!(cooling.reason.as_deref(), Some("window_cooling_down"));
    assert_eq!(
        cooling.message,
        "keeper's window failed to start recently; keeper tries again within a minute"
    );
    assert!(cooling.retryable, "a cooldown passes");
    assert_eq!(sleeping_children().len(), 1, "the cooldown starts nothing");
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let third = launcher.open_window(None).await.expect("starts again");
    assert_eq!(third, json!({"window": "started"}));
    assert!(eventually(Duration::from_secs(5), || sleeping_children().len() == 2).await);

    for pid in sleeping_children() {
        let _ = std::process::Command::new("kill")
            .arg(pid.to_string())
            .status();
    }
    drop(headless.stop().await);
}
