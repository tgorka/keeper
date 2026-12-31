//! Story E05 S2 (D-1, D-3; E05-REQ-06, E05-REQ-09, OKR-2): the `window`
//! module over a real pair. A real `Headless` over a real `Hq` holding
//! `tgdrive` (a real replica file naming an agent), the shell's
//! [`ShellChannel`] over a real `UnixStream::pair()`: the Agents window's
//! commands and streams answer from keeperd's `Hq`, no wire door reaches
//! them, subscriptions end when idle and at detach, and the agents server's
//! settings are written to `wire/state.db` (never `keeper.db`) and followed
//! at once.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, ErrorCode, Reply};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, Describe, Detail, Door};
use serde_json::{json, Value};
use tokio::net::UnixStream;

use crate::attach::{AttachReport, RelayHost, ShellChannel};
use crate::headless::Headless;
use crate::tests_replicas::{directory_synced, keeperd_holding_seeded};
use crate::window::Bounds;

/// keeper's window: it hosts nothing keeperd relays in these tests.
struct Window(Box<dyn Fn() -> crate::shell::WindowFacts + Send + Sync>);

impl RelayHost for Window {
    fn close_facts(&self) -> crate::shell::WindowFacts {
        (self.0)()
    }

    fn relayed_call(&self, _: Relayed, _: String, _: Value) -> BoxFuture<'static, Reply> {
        Box::pin(async { Err(crate::shell::window_closed()) })
    }
    fn relayed_watch(&self, _: Relayed, _: String, _: Value) -> BoxStream<'static, Reply> {
        keeper_runtime_api::stream_error(crate::shell::window_closed())
    }
    fn open_window(&self, _: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }
}

/// `tgdrive`'s directory synced, naming the agent `nixie` beside `ana`.
fn with_an_agent(path: &Path) {
    directory_synced(path);
    let conn = rusqlite::Connection::open(path).expect("the replica");
    conn.execute(
        "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
         author_client, _syncular_version) \
         VALUES ('nixie', 'agent', 'Nixie', 'tgdrive', 1, 'nixie', 'dev9', 1)",
        [],
    )
    .expect("the agent");
}

/// keeperd holding `tgdrive` (wire on, listed), and the window attached.
async fn attached(report: AttachReport) -> (tempfile::TempDir, Headless, String, ShellChannel) {
    let (dir, headless, server) = keeperd_holding_seeded(&[], with_an_agent).await;
    let channel = attach(&headless, report).await;
    (dir, headless, server, channel)
}

/// The window attached to `headless` over a real pair.
pub(crate) async fn attach(headless: &Headless, report: AttachReport) -> ShellChannel {
    attach_window(headless, report, Window(Box::new(Default::default))).await
}

async fn attach_window(headless: &Headless, report: AttachReport, window: Window) -> ShellChannel {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let digest = crate::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
    let (keeperd, channel) = tokio::join!(
        headless.attach_shell(theirs),
        ShellChannel::connect(ours, &digest, report, Arc::new(window))
    );
    keeperd.expect("keeperd attached the window");
    channel.expect("the window attached")
}

pub(crate) fn report() -> AttachReport {
    AttachReport {
        modules: vec!["notes".to_owned()],
        ..AttachReport::default()
    }
}

/// `window.call command args` over the pair: the output, or the refusal.
pub(crate) async fn call(
    channel: &ShellChannel,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let answer = channel
        .call("window.call", json!({"command": command, "args": args}))
        .await
        .unwrap_or_else(|error| panic!("window.call {command}: {error:?}"));
    match answer.get("error") {
        Some(error) if !error.is_null() => Err(error.clone()),
        _ => Ok(answer["output"].clone()),
    }
}

async fn subscribe(channel: &ShellChannel, stream: &str, args: Value) -> String {
    let answer = channel
        .call("window.subscribe", json!({"stream": stream, "args": args}))
        .await
        .expect("window.subscribe");
    assert!(answer.get("error").is_none(), "{answer}");
    answer["subscription"].as_str().expect("an id").to_owned()
}

async fn next(channel: &ShellChannel, subscription: &str, after: u64) -> Reply {
    channel
        .call(
            "window.next",
            json!({"subscription": subscription, "after": after}),
        )
        .await
}

fn door(door: Door) -> CallOptions {
    CallOptions {
        door: Some(door),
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

/// E05-REQ-06: the Agents window over the pair answers from keeperd's `Hq`:
/// the agents to start a session with, a new session, and the sessions
/// stream's first batch (a `reset` holding it). An unknown command or
/// stream is `NOT_FOUND`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agents_window_answers_over_the_pair() {
    let (_dir, headless, _server, channel) = attached(report()).await;
    let choices = call(&channel, "agents_choices", json!({}))
        .await
        .expect("choices");
    let nixie = choices
        .as_array()
        .expect("a list")
        .iter()
        .find(|choice| choice["agentActor"] == "nixie")
        .unwrap_or_else(|| panic!("nixie offered: {choices}"));
    assert!(nixie["databases"]
        .as_array()
        .is_some_and(|d| d.iter().any(|d| d == "tgdrive")));

    let refused = call(
        &channel,
        "agent_session_new",
        json!({"database": "tgdrive", "agent_actor": "nixie", "body": "  ", "pick": null}),
    )
    .await
    .expect_err("an empty message");
    assert_eq!(
        refused["detail"], "Write something first.",
        "the agents server's sentence"
    );

    let made = call(
        &channel,
        "agent_session_new",
        json!({"database": "tgdrive", "agent_actor": "nixie", "body": "hello", "pick": null}),
    )
    .await
    .expect("a session");
    let session_id = made["sessionId"].as_str().expect("its id").to_owned();

    let subscription = subscribe(&channel, "agents_sessions", json!({})).await;
    assert_eq!(subscription.len(), 32, "128 bits, in hex");
    let batch = next(&channel, &subscription, 0)
        .await
        .expect("the first batch");
    let first = &batch["items"][0];
    assert_eq!(first["seq"], 1);
    let op = &first["output"]["ops"][0];
    assert_eq!(op["op"], "reset", "{batch}");
    assert!(
        op["rows"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row["sessionId"] == session_id.as_str())),
        "{batch}"
    );
    channel
        .call("window.unsubscribe", json!({"subscription": subscription}))
        .await
        .expect("unsubscribed");
    let gone = next(&channel, &subscription, 1).await.unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);

    let unknown = channel
        .call("window.call", json!({"command": "nope", "args": {}}))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert_eq!(unknown.reason, "unknown_operation");
    let unknown = channel
        .call("window.subscribe", json!({"stream": "nope", "args": {}}))
        .await
        .unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
    let bad = channel
        .call(
            "window.call",
            json!({"command": "agents_choices", "args": {"extra": 1}}),
        )
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidArgument);
    let missing = next(&channel, "00000000000000000000000000000000", 0)
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    drop(channel);
    drop(headless.stop().await);
}

/// E05-REQ-06: no wire door reaches `window.*`: on `wire.sock`, Cli and
/// Mcp, each answers the bytes of an unknown id, and `describe` lists none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_wire_door_reaches_the_window_module() {
    let (dir, headless, _server, channel) = attached(report()).await;
    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("connects");
    let unknown = wire
        .call("window.nope", json!({}), door(Door::Cli))
        .await
        .unwrap_err();
    for d in [Door::Cli, Door::Mcp] {
        for op in [
            "window.call",
            "window.subscribe",
            "window.next",
            "window.unsubscribe",
        ] {
            let refused = wire
                .call(
                    op,
                    json!({"command": "agents_choices", "args": {}}),
                    door(d),
                )
                .await
                .unwrap_err();
            assert_eq!(refused, unknown, "{op} over {d:?}");
            assert_eq!(refused.code, Code::NotFound);
        }
        let described = wire
            .describe(Describe {
                door: Some(d),
                detail: Some(Detail::Concise),
                ..Describe::default()
            })
            .await
            .expect("describe");
        let window_ops: Vec<&str> = described
            .operations
            .iter()
            .filter(|e| e.id.starts_with("window."))
            .map(|e| e.id.as_str())
            .collect();
        // CV/AD-7: `window.show` is the one wire-reachable window operation (present);
        // `window.call`, `window.subscribe`, `window.next`, `window.unsubscribe` stay local-only.
        assert_eq!(window_ops, vec!["window.show"], "{d:?}");
    }
    // The pair lists them: the person's.
    let described = channel.describe(Detail::Concise).await.expect("describe");
    assert!(described
        .iter()
        .any(|e| e.id == "window.call" && e.effect == "decide"));
    assert!(described
        .iter()
        .any(|e| e.id == "window.next" && e.effect == "secret"));
    drop(channel);
    drop(headless.stop().await);
}

/// E05-REQ-06: a subscription nobody polls ends after the idle bound, and
/// every subscription ends when the window's pair detaches.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_and_detached_subscriptions_end() {
    let (_dir, headless, _server, channel) = attached(report()).await;
    let subscriptions = Arc::clone(headless.subscriptions());
    subscriptions.set_bounds(Bounds {
        wait: Duration::from_millis(200),
        idle: Duration::from_millis(300),
        queue: 256,
    });
    // The approvals waiting: sent once, then again only when they move.
    let status = subscribe(&channel, "agent_approvals", json!({})).await;
    let first = next(&channel, &status, 0).await.expect("the approvals");
    assert_eq!(first["items"][0]["seq"], 1);
    assert_eq!(first["items"][0]["output"], json!([]), "{first}");
    // Nothing new: the long poll answers no item within its bound.
    let quiet = next(&channel, &status, 1).await.expect("a quiet poll");
    assert_eq!(quiet["items"], json!([]));
    assert!(
        eventually(Duration::from_secs(5), || subscriptions.live() == 0).await,
        "the idle subscription ended"
    );
    assert_eq!(
        next(&channel, &status, 1).await.unwrap_err().code,
        ErrorCode::NotFound
    );

    subscriptions.set_bounds(Bounds::default());
    subscribe(&channel, "hq_status", json!({})).await;
    subscribe(&channel, "agent_approvals", json!({})).await;
    assert_eq!(subscriptions.live(), 2);
    drop(channel);
    assert!(
        eventually(Duration::from_secs(5), || subscriptions.live() == 0).await,
        "the window detached: its subscriptions ended"
    );
    drop(headless.stop().await);
}

/// The value `wire/state.db` holds for `key`.
fn stored(headless: &Headless, key: &str) -> Option<String> {
    headless
        .store()
        .agent_settings()
        .into_iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v)
}

/// `keeper.db`'s bytes and time.
fn keeper_db(dir: &Path) -> (Vec<u8>, std::time::SystemTime) {
    let path = dir.join("keeper.db");
    (
        std::fs::read(&path).unwrap(),
        std::fs::metadata(&path).unwrap().modified().unwrap(),
    )
}

/// The server a setup link names, beside keeperd: stored and followed only where none
/// is by now, and never one a link may not name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offered_server_never_takes_the_place_of_one() {
    let (_dir, headless, server, channel) = attached(report()).await;
    let offer = |url: &'static str| call(&channel, "hq_server_offer", json!({"url": url}));
    let stored_now = || stored(&headless, "agents.server_url");
    assert_eq!(offer("https://other.example.org").await, Ok(json!(false)));
    assert_eq!(stored_now().as_deref(), Some(server.as_str()));

    call(&channel, "hq_server_set", json!({"url": ""}))
        .await
        .expect("cleared");
    assert_eq!(offer("http://192.168.1.5:8790").await, Ok(json!(false)));
    assert_eq!(stored_now(), None);
    let named = "http://127.0.0.1:8";
    assert_eq!(offer(named).await, Ok(json!(true)));
    assert_eq!(stored_now().as_deref(), Some(named));
    assert_eq!(offer("https://other.example.org").await, Ok(json!(false)));
    assert_eq!(stored_now().as_deref(), Some(named));
}

/// D-3: each setting the window changes is written to `wire/state.db` and
/// read by keeper-core at once — the agents server follows its address, its
/// view preference and the device's name — and keeperd never writes
/// `keeper.db`. A refused address is the grammar's sentence, storing nothing;
/// a default that is no agent's id is keeper-core's sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_settings_live_in_state_db_and_the_hq_follows() {
    let (dir, headless, server, channel) = attached(report()).await;
    let before = keeper_db(dir.path());
    assert_eq!(
        stored(&headless, "agents.server_url").as_deref(),
        Some(server.as_str())
    );

    let refused = call(&channel, "hq_server_set", json!({"url": "ftp://nope"}))
        .await
        .expect_err("refused");
    assert!(
        !refused["detail"].as_str().unwrap_or_default().is_empty(),
        "{refused}"
    );
    assert_eq!(
        stored(&headless, "agents.server_url").as_deref(),
        Some(server.as_str())
    );

    let moved = "http://127.0.0.1:8";
    let status = call(&channel, "hq_server_set", json!({"url": moved}))
        .await
        .expect("set");
    let named = keeper_ports::server::ServerUrl::parse(moved)
        .unwrap()
        .unwrap();
    assert_eq!(status["server"], named.as_str(), "{status}");
    assert_eq!(
        stored(&headless, "agents.server_url").as_deref(),
        Some(named.as_str())
    );
    assert_eq!(
        keeper_core::registry::get_agents_server_url(dir.path())
            .unwrap()
            .as_deref(),
        Some(named.as_str()),
        "keeper-core reads it at once"
    );

    let prefs = call(
        &channel,
        "agent_view_prefs_set",
        json!({"patch": {"viewMode": "thinking"}}),
    )
    .await
    .expect("prefs");
    assert_eq!(prefs["viewMode"], "thinking", "{prefs}");
    assert_eq!(
        stored(&headless, "agents.view_mode").as_deref(),
        Some("thinking")
    );

    let not_an_agent = call(&channel, "agents_default_set", json!({"agent": "@nixie:x"}))
        .await
        .expect_err("not an agent's id");
    assert!(
        not_an_agent["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("is not an agent's name"),
        "{not_an_agent}"
    );
    let default = call(&channel, "agents_default_set", json!({"agent": "nixie"}))
        .await
        .expect("set");
    assert_eq!(default["defaultAgent"], "nixie", "{default}");
    assert!(
        default["fileSet"].is_null(),
        "keeperd's own value is no file: {default}"
    );
    call(&channel, "agents_default_chooser_dismiss", json!({}))
        .await
        .expect("dismissed");
    assert_eq!(
        stored(&headless, "ui.default_agent_chooser_dismissed").as_deref(),
        Some(keeper_hq_client::default_agent::KEEPER_VERSION)
    );
    let read = call(&channel, "agents_default_get", json!({}))
        .await
        .expect("read");
    assert_eq!(read["chooser"], false);

    call(&channel, "device_renamed", json!({"name": "desk"}))
        .await
        .expect("renamed");
    assert_eq!(stored(&headless, "device.name").as_deref(), Some("desk"));
    assert_eq!(
        keeper_core::device_name::read(dir.path(), "test")
            .unwrap()
            .name,
        "desk",
        "keeper-core reads the new name"
    );
    assert_eq!(
        keeper_db(dir.path()),
        before,
        "keeperd never writes keeper.db"
    );
    drop(channel);
    drop(headless.stop().await);
}

/// The security review (D-3): keeperd's `wire/state.db` holds the agents
/// server's settings in daemon mode. A window attaching with no `keeper.db`
/// (it reports nothing) to a configured keeperd changes nothing; and after a
/// change the window made through keeperd whose own `keeper.db` copy failed,
/// a later attach reporting the old address, and its address frame, leave
/// keeperd's value standing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attach_never_changes_keeperds_agents_settings() {
    let (dir, headless, server, channel) = attached(report()).await;
    let configured = headless.store().agent_settings();
    assert_eq!(
        stored(&headless, "agents.server_url").as_deref(),
        Some(server.as_str())
    );
    // The window's report named no address and no agents settings.
    channel.call("wire.settings", json!({})).await.unwrap();
    assert_eq!(headless.store().agent_settings(), configured);

    let moved = "https://moved.example";
    call(&channel, "hq_server_set", json!({"url": moved}))
        .await
        .expect("the address set");
    let after_set = headless.store().agent_settings();
    drop(channel);
    assert!(eventually(Duration::from_secs(5), || !headless.link().attached()).await);

    let behind = AttachReport {
        server_url: Some(server.clone()),
        ..report()
    };
    let channel = attach(&headless, behind).await;
    channel.server_url(Some(server.clone()));
    channel.call("wire.settings", json!({})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(headless.store().agent_settings(), after_set);
    assert_eq!(
        stored(&headless, "agents.server_url").as_deref(),
        Some(moved)
    );
    assert_eq!(
        keeper_core::registry::get_agents_server_url(dir.path())
            .unwrap()
            .as_deref(),
        Some(moved),
        "keeper-core reads keeperd's value"
    );
    drop(channel);
    drop(headless.stop().await);
}

/// E05-REQ-09: `app.domains` names keeperd's held domain over the pair, and
/// over `wire.sock` while it is listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_domains_names_the_held_domain() {
    let (dir, headless, server, channel) = attached(report()).await;
    let pair = channel
        .call("app.domains", json!({}))
        .await
        .expect("domains");
    assert_eq!(
        pair["domains"],
        json!([{"server": server, "domain": "tgdrive"}]),
        "{pair}"
    );
    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("connects");
    let listed = wire
        .call("app.domains", json!({}), door(Door::Cli))
        .await
        .expect("domains");
    assert_eq!(
        listed["domains"],
        json!([{"server": server, "domain": "tgdrive"}])
    );
    drop(channel);
    drop(headless.stop().await);
}

/// OKR-2: with no window attached, keeperd's drivers run over its held
/// domain: write-back follows `tgdrive`. Then, a window attached, Settings'
/// proposal statuses answer from keeperd's replicas.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_drives_are_driven_with_no_window_and_proposals_read_over_the_pair() {
    let (_dir, headless, server) = keeperd_holding_seeded(&[], with_an_agent).await;
    assert!(!headless.link().attached(), "no window");
    assert!(
        eventually(Duration::from_secs(10), || headless
            .drives()
            .followed()
            .contains(&"tgdrive".to_owned()))
        .await,
        "write-back follows tgdrive with no window"
    );
    assert!(!headless.link().attached(), "still no window");

    let channel = attach(&headless, report()).await;
    let record = json!({"proposal_id": "01JF0000000000000000000009", "revision": "r1",
                        "digest": "d", "server": server, "domain": "tgdrive", "at_ms": 1,
                        "expires_at_ms": null, "door": "mcp", "bytes": 10, "gated": false});
    let listed = call(&channel, "proposal_statuses", json!({"records": [record]}))
        .await
        .expect("the statuses");
    assert!(listed.is_object(), "{listed}");
    // The texts a model proposed are read there too, and decided nowhere there.
    let folders = call(&channel, "proposed_text_folders", json!({}))
        .await
        .expect("the folders");
    assert_eq!(folders["folders"], json!([]), "{folders}");
    let of = json!({"server": server, "domain": "elsewhere", "folder": "01JF"});
    let refused = call(&channel, "proposed_texts", of).await;
    assert!(refused.is_err(), "a drive keeperd does not hold");
    assert!(!crate::window::calls::COMMANDS
        .iter()
        .any(|command| command.contains("texts_decide") || command.contains("text_undo")));
    drop(channel);
    drop(headless.stop().await);
}

/// E05-REQ-05: `describe` marks `sessions`, `agents` and `hq` keeperd's own
/// (no `hosted`) and `notes` the window's (`hosted: shell`), over
/// `wire.sock` through a Cli door and over the pair.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn describe_marks_the_moved_modules_here_and_notes_shell() {
    let (dir, headless, _server, channel) = attached(report()).await;
    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("connects");
    let over_wire = wire
        .describe(Describe {
            door: Some(Door::Cli),
            detail: Some(Detail::Concise),
            ..Describe::default()
        })
        .await
        .expect("describe")
        .operations;
    let over_pair = channel.describe(Detail::Concise).await.expect("describe");
    for (how, entries) in [("wire.sock", over_wire), ("the pair", over_pair)] {
        let hosted = |module: &str| -> Vec<Option<String>> {
            entries
                .iter()
                .filter(|e| e.id.split_once('.').is_some_and(|(m, _)| m == module))
                .map(|e| e.hosted.clone())
                .collect()
        };
        for module in ["sessions", "agents", "hq"] {
            let marks = hosted(module);
            assert!(!marks.is_empty(), "{module} listed over {how}");
            assert!(
                marks.iter().all(Option::is_none),
                "{module} is keeperd's over {how}: {marks:?}"
            );
        }
        let notes = hosted("notes");
        assert!(!notes.is_empty(), "notes listed over {how}");
        assert!(
            notes.iter().all(|mark| mark.as_deref() == Some("shell")),
            "notes is the window's over {how}: {notes:?}"
        );
    }
    drop(channel);
    drop(headless.stop().await);
}

/// The security review: keeperd's stop asks a running upload to stop before
/// its next file and waits for it before the agents server closes its
/// replicas and the lock is handed back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_waits_for_an_upload_to_stop() {
    let (_dir, headless, _server) = keeperd_holding_seeded(&[], with_an_agent).await;
    let host = Arc::clone(headless.window_host());
    let files = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ended = Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
    let (job_files, job_ended) = (Arc::clone(&files), Arc::clone(&ended));
    crate::window::streams::start_upload(
        headless.subscriptions(),
        host.uploads(),
        "run-stop",
        move |ticket, _progress| {
            for _ in 0..1000 {
                if ticket.cancelled() {
                    break;
                }
                job_files.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
            }
            *job_ended.lock().unwrap() = Some(std::time::Instant::now());
            Ok(serde_json::Value::Null)
        },
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    // One more, registered with its task not yet run when the stop comes.
    let late = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let late_files = Arc::clone(&late);
    crate::window::streams::start_upload(
        headless.subscriptions(),
        host.uploads(),
        "run-late",
        move |ticket, _| {
            if !ticket.cancelled() {
                late_files.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(serde_json::Value::Null)
        },
    )
    .unwrap();
    drop(headless.stop().await);
    let returned = std::time::Instant::now();
    let after = files.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        host.uploads().running(),
        0,
        "the runs ended before the stop returned"
    );
    let ended_at = ended.lock().unwrap().expect("the job saw the stop");
    assert!(ended_at <= returned);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(files.load(std::sync::atomic::Ordering::SeqCst), after);
    assert!(after < 1000, "stopped early");
    assert!(
        host.uploads().register("after-stop").is_none(),
        "refused once stopping"
    );
}

/// The security review: a pasted attachment is staged only from the file
/// the window wrote in `<data dir>/shell/attach/`, named by its ULID alone,
/// and removed once staged. A name with a separator or a parent, or a link
/// in the folder (even to a regular file), is refused: nothing is read and
/// nothing removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pasted_attachment_is_staged_only_from_the_windows_folder() {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    let (dir, headless, _server, channel) = attached(report()).await;
    let made = call(
        &channel,
        "agent_session_new",
        json!({"database": "tgdrive", "agent_actor": "nixie", "body": "hello", "pick": null}),
    )
    .await
    .expect("a session");
    let session_id = made["sessionId"].as_str().expect("its id").to_owned();
    let folder = dir.path().join(crate::window::calls::ATTACH_DIR);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let stage = |file: String| {
        json!({"database": "tgdrive", "session_id": session_id, "name": "prices.csv",
               "mime": "text/csv", "file": file})
    };

    let staged = ulid::Ulid::new().to_string();
    std::fs::write(folder.join(&staged), b"tea,3\n").unwrap();
    let handle = call(&channel, "attach_bytes_file", stage(staged.clone()))
        .await
        .expect("staged");
    assert!(handle.as_str().is_some_and(|h| !h.is_empty()), "{handle}");
    assert!(!folder.join(&staged).exists(), "removed once staged");

    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, b"not the window's").unwrap();
    for file in [
        "../../outside.txt".to_owned(),
        outside.display().to_string(),
        format!("{}/x", ulid::Ulid::new()),
        "..".to_owned(),
    ] {
        call(&channel, "attach_bytes_file", stage(file.clone()))
            .await
            .expect_err(&file);
    }
    let linked = ulid::Ulid::new().to_string();
    std::os::unix::fs::symlink(&outside, folder.join(&linked)).unwrap();
    call(&channel, "attach_bytes_file", stage(linked.clone()))
        .await
        .expect_err("a link");
    assert!(
        std::fs::symlink_metadata(folder.join(&linked)).is_ok(),
        "the link is not removed"
    );
    assert_eq!(std::fs::read(&outside).unwrap(), b"not the window's");
    drop(channel);
    drop(headless.stop().await);
}

// ── story 0.14.1 S1: the window reads keeperd's drives ──────────────────

/// `tgdrive`'s replica naming the agent `nixie`, with the drive `tg`
/// ([`crate::test_support::seed_a_drive`]).
pub(crate) fn with_a_drive(path: &Path) {
    with_an_agent(path);
    crate::test_support::seed_a_drive(path);
}

/// keeperd holding `tgdrive` with its drive `tg`, the window attached, and
/// `tg`'s folder set (through the window's relayed `files_set_folder`) at
/// `<dir>/tg`.
pub(crate) async fn attached_with_a_drive() -> (
    tempfile::TempDir,
    Headless,
    ShellChannel,
    std::path::PathBuf,
) {
    let (dir, headless, _server) = crate::tests_replicas::keeperd_holding_routed(
        with_a_drive,
        crate::test_support::Discovers::open(),
    )
    .await;
    let channel = attach(&headless, report()).await;
    assert!(
        eventually(Duration::from_secs(10), || keeperds_hq(&headless)
            .domain_link("tgdrive")
            .is_some())
        .await,
        "keeperd links tgdrive"
    );
    let folder = dir.path().join("tg");
    call(
        &channel,
        "files_set_folder",
        json!({"domain": "tgdrive", "drive": "tg", "folder": folder}),
    )
    .await
    .expect("the folder is set");
    (dir, headless, channel, folder)
}

/// keeperd's `Hq`, as its window host holds it.
fn keeperds_hq(headless: &Headless) -> Arc<keeper_hq_client::Hq> {
    headless
        .window_host()
        .hq()
        .expect("keeperd's agents server")
}

/// E05-REQ-06 (0.14.1 S1): `files_held` answers the drive keeperd holds
/// with its folder — domain, drive, id, folder, roles, reference — exactly
/// as `keeper-files` lists it from keeperd's replica (what the embedded
/// window's `held()` answers); no wire door reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_held_answers_keeperds_drives() {
    let (dir, headless, channel, folder) = attached_with_a_drive().await;
    let held = call(&channel, "files_held", json!({}))
        .await
        .expect("the held drives");
    let held: Vec<keeper_daemon_api::window::HeldDriveVm> =
        serde_json::from_value(held).expect("held drives");
    assert_eq!(held.len(), 1, "{held:?}");
    let tg = &held[0];
    assert_eq!((tg.domain.as_str(), tg.drive.as_str()), ("tgdrive", "tg"));
    assert_eq!(tg.folder, folder.canonicalize().expect("canonical"));
    assert!(
        tg.id.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX),
        "{}",
        tg.id
    );
    let embedded = crate::ports::open_files_with(&keeperds_hq(&headless), "tgdrive", false, false)
        .expect("tgdrive opens")
        .held_drives()
        .expect("listed");
    assert_eq!(embedded.len(), 1);
    assert_eq!(embedded[0].reference.to_string(), tg.reference);
    assert_eq!(embedded[0].reference.drive_id(), tg.id);
    assert_eq!(embedded[0].folder, tg.folder);
    assert_eq!(embedded[0].roles.0, tg.roles);

    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("wire.sock");
    for each in [Door::Cli, Door::Mcp] {
        let refused = wire
            .call(
                "window.call",
                json!({"command": "files_held", "args": {}}),
                door(each),
            )
            .await
            .expect_err("no door reaches it");
        assert_eq!(refused.code, Code::NotFound, "{each:?}");
    }
    drop(channel);
    drop(headless.stop().await);
}

/// graph-modules E11 S5: the window hears what keeperd's drives follow outside
/// keeper, and its changes and presses are keeperd's to answer; no wire door
/// reaches either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_window_follows_keeperds_connections() {
    let (dir, headless, channel, _) = attached_with_a_drive().await;
    let stream = subscribe(&channel, "connections", json!({})).await;
    let heard = next(&channel, &stream, 0).await.expect("the connections");
    let vm: keeper_settings::connections::ConnectionsVm =
        serde_json::from_value(heard["items"][0]["output"].clone()).expect("a view model");
    let drives: Vec<&str> = vm.drives.iter().map(|one| one.domain.as_str()).collect();
    assert_eq!(drives, ["tgdrive"]);
    assert_eq!(vm.drives[0].connections, []);
    assert!(!vm.shapes.is_empty());

    let gone = json!({"domain": "tgdrive", "name": "code"});
    let answer = call(&channel, "connection_sync_now", gone.clone()).await;
    let none = json!("This connection is not there any more.");
    assert_eq!(answer.expect("an answer"), none);
    let side = json!({
        "domain": "tgdrive", "name": "code", "entry_id": "e", "keep": "outside",
    });
    let answer = call(&channel, "connection_keep", side.clone()).await;
    assert_eq!(answer.expect("an answer"), none);
    let origin = json!({"domain": "tgdrive", "entry_id": "e", "text": null});
    let answer = call(&channel, "connection_origin", origin).await;
    assert_eq!(answer.expect("an answer"), json!(null));
    let remove = json!({"domain": "elsewhere", "change": {"kind": "remove", "name": "code"}});
    let answer = call(&channel, "connection_change", remove).await;
    let refused = answer.expect("an answer")["sentence"].clone();
    assert_eq!(refused, json!("This drive is no longer on this device."));

    // graph-modules E09 S5: how long the drive keeps old versions, beside them.
    let kept = call(&channel, "old_versions_setting", json!({"domain": null})).await;
    let kept = kept.expect("an answer");
    assert_eq!(
        (&kept[0]["domain"], &kept[0]["layer"]),
        (&json!("tgdrive"), &json!(null))
    );
    let keep = json!({"domain": "elsewhere", "was": null,
                      "keep": {"keepDays": 90, "scope": "media"}});
    let answer = call(&channel, "old_versions_keep", keep.clone()).await;
    assert_eq!(
        answer.expect("an answer"),
        json!(null),
        "no such drive here"
    );

    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("wire.sock");
    let press = json!({"command": "connection_sync_now", "args": gone});
    let choice = json!({"command": "connection_keep", "args": side});
    let change = json!({"command": "old_versions_keep", "args": keep});
    for each in [Door::Cli, Door::Mcp] {
        for one in [&press, &choice, &change] {
            let refused = wire
                .call("window.call", one.clone(), door(each))
                .await
                .expect_err("no door reaches it");
            assert_eq!(refused.code, Code::NotFound, "{each:?}");
        }
    }
    drop(channel);
    drop(headless.stop().await);
}

/// E05-REQ-06 (0.14.1 S1): the `files_held` stream hands the window the
/// list, then the list again when a drive's roles change through the
/// window.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_files_held_stream_follows_a_roles_change() {
    let (_dir, headless, channel, _folder) = attached_with_a_drive().await;
    let subscription = subscribe(&channel, "files_held", json!({})).await;
    let first = next(&channel, &subscription, 0)
        .await
        .expect("the first list");
    let items = first["items"].as_array().expect("items");
    let seq = items.last().expect("an item")["seq"].as_u64().expect("seq");
    assert_eq!(items.last().expect("an item")["output"][0]["drive"], "tg");
    assert_eq!(
        items.last().expect("an item")["output"][0]["roles"],
        json!({})
    );

    call(
        &channel,
        "files_set_roles",
        json!({"domain": "tgdrive", "drive": "tg", "roles": {"notes": "notes"}}),
    )
    .await
    .expect("the roles are set");
    let after = next(&channel, &subscription, seq)
        .await
        .expect("the next list");
    let output = &after["items"]
        .as_array()
        .expect("items")
        .last()
        .expect("an item")["output"];
    assert_eq!(output[0]["roles"], json!({"notes": "notes"}), "{after}");
    drop(channel);
    drop(headless.stop().await);
}

/// E05-REQ-06 (0.14.1 S1): every read the window relays answers what the
/// embedded window's own call answers on the same replica — "in this
/// drive", the Files pane's marks, a file's durability, the chat's file
/// names, a job target, a fetch's refusal — and a batch over the bound is
/// refused before anything is read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_relayed_reads_answer_as_the_replica_does() {
    let (_dir, headless, channel, folder) = attached_with_a_drive().await;
    std::fs::write(folder.join("b.md"), b"here only").expect("a file only here");
    let hq = keeperds_hq(&headless);
    let cached = crate::ports::open_files_with(&hq, "tgdrive", false, false).expect("cached");
    let opened = crate::ports::open_files(&hq, "tgdrive").expect("opened");
    let at = |path: &str| json!({"domain": "tgdrive", "drive": "tg", "path": path});

    for path in ["notes/a.md", "notes", "b.md", "nope.md"] {
        let relayed = call(&channel, "files_in_drive", at(path))
            .await
            .expect("in drive");
        let embedded = cached.in_drive("tg", path).expect("asked");
        assert_eq!(relayed, json!(embedded), "{path}");
    }
    assert_eq!(
        call(&channel, "files_in_drive", at("notes/a.md")).await,
        Ok(json!(true))
    );

    let entries = [("notes", true), ("notes/a.md", false), ("b.md", false)];
    let marks = call(
        &channel,
        "files_entry_marks",
        json!({"domain": "tgdrive", "drive": "tg", "entries": entries}),
    )
    .await
    .expect("marks");
    let embedded: Vec<_> = entries
        .iter()
        .map(|(path, dir)| opened.entry_status("tg", path, *dir))
        .collect();
    assert_eq!(marks, json!(embedded));
    assert_eq!(marks, json!(["synced", "virtual", "waiting"]));

    for path in ["notes/a.md", "b.md"] {
        let relayed = call(&channel, "files_durability", at(path))
            .await
            .expect("durability");
        let embedded = cached.path_durability("tg", path).expect("asked");
        assert_eq!(relayed, json!(embedded), "{path}");
    }
    assert_eq!(
        call(&channel, "files_durability", at("b.md")).await,
        Ok(json!("local"))
    );

    let names = call(
        &channel,
        "files_inline_names",
        json!({"domain": "tgdrive", "drive": "tg", "query": "a.m"}),
    )
    .await
    .expect("names");
    let embedded = crate::window::drives::inline_names(&cached, "tg", "a.m").expect("found");
    assert_eq!(names, json!(embedded));
    assert_eq!(names["paths"], json!(["notes/a.md"]));

    assert_eq!(
        call(&channel, "files_fetch_target", at("nope")).await,
        Ok(json!(opened.fetch_job_target("tg", "nope").expect("asked")))
    );
    let refused = call(
        &channel,
        "files_fetch",
        json!({"domain": "tgdrive", "drive": "tg", "paths": ["notes/a.md"]}),
    )
    .await
    .expect_err("nothing serves the bytes");
    let embedded = opened
        .fetch_for_job("tg", &["notes/a.md".to_owned()])
        .expect_err("nothing serves the bytes");
    assert_eq!(refused["detail"], json!(embedded.to_string()));

    let over: Vec<String> = (0..=crate::window::drives::BATCH_MAX)
        .map(|n| format!("f{n}"))
        .collect();
    let refused = channel
        .call(
            "window.call",
            json!({"command": "files_fetch",
                   "args": {"domain": "tgdrive", "drive": "tg", "paths": over}}),
        )
        .await
        .expect_err("over the bound");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);

    let gone = call(
        &channel,
        "files_cached_file",
        json!({"domain": "tgdrive", "entry_id": "no-such-entry"}),
    )
    .await
    .expect_err("no such entry");
    assert_eq!(gone["reason"], "not_found", "{gone}");
    let uncached = call(
        &channel,
        "files_cached_file",
        json!({"domain": "tgdrive", "entry_id": "file1"}),
    )
    .await
    .expect_err("its body is not cached here");
    assert_eq!(uncached["reason"], "unreadable", "{uncached}");
    let elsewhere = call(
        &channel,
        "files_in_drive",
        json!({"domain": "nope", "drive": "tg", "path": "a.md"}),
    )
    .await
    .expect_err("no such domain here");
    assert_eq!(elsewhere["detail"], "This device holds no copy of nope.");
    assert_eq!(elsewhere["retryable"], true);
    let blob = call(
        &channel,
        "hq_blob",
        json!({"database": "tgdrive", "blob_id": "no-such-blob"}),
    )
    .await
    .expect_err("no attachment names it");
    assert_eq!(blob["reason"], "hq", "{blob}");
    drop(channel);
    drop(headless.stop().await);
}

/// 0.14.1 S1: a staged attachment is read back whole, owner-only; a name
/// that is no staged name, or a link in its place, is refused.
#[test]
fn a_staged_blob_reads_back_and_a_link_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::window::drives::{read_staged_blob, stage_blob, staged_name, BLOB_DIR};
    let dir = tempfile::tempdir().expect("dir");
    let name = staged_name("blob:tgdrive/b1");
    stage_blob(dir.path(), &name, b"bytes").expect("staged");
    let mode = std::fs::metadata(dir.path().join(BLOB_DIR).join(&name))
        .expect("staged")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(read_staged_blob(dir.path(), &name).expect("read"), b"bytes");
    assert!(
        !dir.path().join(BLOB_DIR).join(&name).exists(),
        "the window's read removes the staged copy"
    );
    let over = usize::try_from(keeper_hq_client::attachments::ATTACHMENT_MAX_BYTES + 1).unwrap();
    let big = staged_name("big");
    assert!(stage_blob(dir.path(), &big, &vec![0u8; over]).is_err());
    assert_eq!(
        std::fs::read_dir(dir.path().join(BLOB_DIR))
            .unwrap()
            .count(),
        0,
        "nothing staged over the bound"
    );
    assert!(read_staged_blob(dir.path(), "../keeper.db").is_err());
    let secret = dir.path().join("secret");
    std::fs::write(&secret, b"no").expect("written");
    let link = staged_name("link");
    std::os::unix::fs::symlink(&secret, dir.path().join(BLOB_DIR).join(&link)).expect("link");
    assert!(read_staged_blob(dir.path(), &link).is_err());
}

/// Story 0.14.1 S1 (F1): a Core API call keeper's window relays for a
/// domain this device does not hold answers over the pair what the
/// embedded runtime answers — its code, its kind (`not_held`,
/// `unknown_domain`) and its sentence — never the generic "no such
/// operation, domain or entity".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_domain_not_held_keeps_its_kind_over_the_pair() {
    let (_dir, headless, server, channel) = attached(report()).await;
    let nope = json!({"target": {"server": server, "domain": "nope"}});
    for operation in ["files.drives", "graph.status"] {
        let embedded = headless
            .local()
            .call(operation, nope.clone())
            .await
            .expect_err("no such domain here");
        let relayed = channel
            .call(operation, nope.clone())
            .await
            .expect_err("no such domain here");
        assert_eq!(relayed.code, embedded.code, "{operation}");
        assert_eq!(relayed.reason, embedded.reason, "{operation}");
        assert_eq!(relayed.detail, embedded.detail, "{operation}");
        assert_ne!(
            relayed.reason, "unknown_operation",
            "{operation}: {relayed:?}"
        );
    }
    drop(channel);
    drop(headless.stop().await);
}

// ── epic makidrive-home, story 1.3: keeper's home over the pair ─────────

/// The `home` a poll answers after `after`, with its sequence number.
async fn next_home(channel: &ShellChannel, subscription: &str, after: u64) -> (u64, Value) {
    let answer = next(channel, subscription, after).await.expect("a poll");
    let item = answer["items"]
        .as_array()
        .and_then(|items| items.last())
        .unwrap_or_else(|| panic!("a home: {answer}"));
    (item["seq"].as_u64().expect("seq"), item["output"].clone())
}

/// E01-REQ-05, E01-REQ-06: `home` answers from keeperd's replicas at once; a
/// written `drive/card.toml` row reaches the subscriber with no restart, and
/// a change of another row sends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_home_stream_follows_a_card_and_nothing_else() {
    let (_dir, headless, _server) = crate::tests_replicas::keeperd_holding_routed(
        with_an_agent,
        crate::test_support::Discovers::open(),
    )
    .await;
    let channel = attach(&headless, report()).await;
    let hq = keeperds_hq(&headless);
    assert!(
        eventually(Duration::from_secs(10), || hq
            .domain_link("tgdrive")
            .is_some())
        .await,
        "keeperd links tgdrive"
    );
    let subscription = subscribe(&channel, "home", json!({})).await;
    let (seq, first) = next_home(&channel, &subscription, 0).await;
    assert_eq!(first["drives"][0]["domain"], "tgdrive", "{first}");
    assert_eq!(first["drives"][0]["kind"], "personal", "{first}");
    assert_eq!(first["drives"][0]["purpose"], Value::Null, "{first}");

    let write = |key: &str, text: &str| {
        let Value::Object(values) = json!({
            "key": key, "dir": "", "value": json!(text).to_string(), "value_blob": null,
            "revision": 1, "issuer": "admin", "updated_at_ms": 1,
            "author_actor": "admin", "author_client": "admin",
        }) else {
            unreachable!("an object literal")
        };
        hq.replica("tgdrive")
            .expect("held")
            .mutate(vec![keeper_ports::RowOp::Upsert {
                table: "config_values".to_owned(),
                values,
                base_version: None,
            }])
            .expect("written");
    };
    write(
        "drive/card.toml",
        "version = 1\npurpose = \"Where it starts.\"\n",
    );
    let (seq, changed) = next_home(&channel, &subscription, seq).await;
    assert_eq!(
        changed["drives"][0]["purpose"], "Where it starts.",
        "{changed}"
    );

    headless.subscriptions().set_bounds(Bounds {
        wait: Duration::from_secs(1),
        ..Bounds::default()
    });
    let mut changes = hq.changes();
    changes.borrow_and_update();
    write("template/keeper.toml", "version = 1\n");
    tokio::time::timeout(Duration::from_secs(5), changes.changed())
        .await
        .expect("the change ticks")
        .expect("open");
    let quiet = next(&channel, &subscription, seq)
        .await
        .expect("a quiet poll");
    assert_eq!(quiet["items"], json!([]), "{quiet}");
    assert!(quiet["end"].is_null(), "still open: {quiet}");
    drop(channel);
    drop(headless.stop().await);
}

/// `app.home` over the pair and over `wire.sock` is keeperd's own home, less
/// every name: the held domain is not in it, nor, with no organisation, is a
/// document of it that cannot be used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_home_is_keeperd_s_home_and_names_no_domain() {
    use keeper_core::org_account::layout::DeviceClass;

    let (dir, headless, _server, channel) = attached(report()).await;
    let hq = keeperds_hq(&headless);
    let Value::Object(values) = json!({
        "key": "drive/card.toml", "dir": "", "value": json!("tgdrive is no card").to_string(),
        "value_blob": null, "revision": 1, "issuer": "admin", "updated_at_ms": 1,
        "author_actor": "admin", "author_client": "admin",
    }) else {
        unreachable!("an object literal")
    };
    hq.replica("tgdrive")
        .expect("held")
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "config_values".to_owned(),
            values,
            base_version: None,
        }])
        .expect("written");
    let home = hq.home(DeviceClass::Desktop).expect("open");
    assert_eq!(home.drives[0].domain, "tgdrive", "{home:?}");
    assert_eq!(home.faults.len(), 1, "{home:?}");

    let pair = channel.call("app.home", json!({})).await.expect("the home");
    assert_eq!(pair, json!(home.answer()));
    assert_eq!(pair["unused_documents"], 0, "{pair}");
    assert!(!pair.to_string().contains("tgdrive"), "{pair}");
    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("connects");
    for through in [Door::Cli, Door::Mcp] {
        let answer = wire.call("app.home", json!({}), door(through)).await;
        assert_eq!(answer.expect("the home"), pair, "{through:?}");
    }
    drop(channel);
    drop(headless.stop().await);
}

/// INV-3: with no agents server in keeperd, `home` answers the built-in
/// default and stays open, where every other stream is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_agents_server_the_home_is_the_default() {
    let dir = crate::tests_replicas::private_dir();
    let lock =
        Arc::new(keeper_wire_api::DataLock::acquire(dir.path(), "keeperd test").expect("the lock"));
    crate::state::StateStore::open(&lock)
        .expect("the store")
        .set("daemon.mode", "daemon")
        .expect("seeded");
    let headless = Headless::start_with(lock, "test".into(), keeper_wire::Limits::default(), None)
        .expect("keeperd starts");
    let channel = attach(&headless, report()).await;
    headless.subscriptions().set_bounds(Bounds {
        wait: Duration::from_millis(300),
        ..Bounds::default()
    });
    let subscription = subscribe(&channel, "home", json!({})).await;
    let (seq, home) = next_home(&channel, &subscription, 0).await;
    assert_eq!(home, json!(keeper_hq_client::home::built_in()));
    assert_eq!(home["drives"], json!([]));
    assert_eq!(
        channel.call("app.home", json!({})).await.expect("the home"),
        json!(keeper_hq_client::home::built_in().answer())
    );
    let quiet = next(&channel, &subscription, seq)
        .await
        .expect("a quiet poll");
    assert_eq!(quiet["items"], json!([]), "{quiet}");
    assert!(quiet["end"].is_null(), "still open: {quiet}");
    drop(channel);
    drop(headless.stop().await);
}

// ── epic makidrive-home, story 4.3: a settings file saved in the window ──

/// [`with_an_agent`], and the drive of [`crate::test_support::seed_a_settings_file`].
fn with_a_settings_file(path: &Path) {
    with_an_agent(path);
    crate::test_support::seed_a_settings_file(path);
}

/// E04-REQ-13: in daemon mode the window's Save of a settings file, named by
/// its entry or by its path, goes to keeperd's replica, or waits beside it.
/// Save alone: `files.put` of that very file, by the person over the pair or
/// through the socket's command-line and MCP doors, publishes nothing, and no
/// door knows an operation that does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_windows_save_publishes_a_settings_file() {
    const CARD: &str = "version = 1\n";
    let (dir, headless, server) = crate::tests_replicas::keeperd_holding_routed(
        with_a_settings_file,
        crate::test_support::Discovers::open(),
    )
    .await;
    let channel = attach(&headless, report()).await;
    let hq = keeperds_hq(&headless);
    assert!(
        eventually(Duration::from_secs(10), || hq
            .domain_link("tgdrive")
            .is_some())
        .await,
        "keeperd links tgdrive"
    );
    let server_url = keeper_ports::server::ServerUrl::parse(&server)
        .unwrap()
        .unwrap();
    let waiting =
        keeper_hq_client::databases::settings_waiting(dir.path(), &server_url, "tgdrive", "ana");
    let documents = || {
        let replica = hq.replica("tgdrive").expect("held");
        let rows = replica
            .query("SELECT key FROM config_values", &[])
            .expect("reads");
        let kept = std::fs::read_dir(&waiting).map_or(0, |files| files.count());
        (rows.len(), kept)
    };

    let put = json!({
        "target": {"server": server, "domain": "tgdrive"}, "entry": "card1",
        "content": "dmVyc2lvbiA9IDEK",
    });
    let wire = Client::connect(dir.path(), "keeperd-window-test")
        .await
        .expect("connects");
    let person = channel.call("files.put", put.clone()).await;
    let cli = wire.call("files.put", put.clone(), door(Door::Cli)).await;
    let mcp = wire.call("files.put", put, door(Door::Mcp)).await;
    assert_eq!(documents(), (0, 0), "{person:?} {cli:?} {mcp:?}");
    let args = json!({"domain": "tgdrive", "file": {"entry": "card1"}, "text": CARD});
    for d in [Door::Cli, Door::Mcp] {
        for op in ["window.call", "settings_publish", "settings.publish"] {
            let input = json!({"command": "settings_publish", "args": args});
            let refused = wire.call(op, input, door(d)).await.unwrap_err();
            assert_eq!(refused.code, Code::NotFound, "{op} over {d:?}");
        }
    }
    assert_eq!(documents(), (0, 0));

    let asked = call(&channel, "settings_publication", args.clone()).await;
    assert_eq!(
        asked.expect("answers")["sentence"],
        "Not published yet. Save to publish it."
    );
    assert_eq!(documents(), (0, 0), "asking publishes nothing");

    let named = json!({
        "domain": "tgdrive", "file": {"path": "settings/tgdrive-card.toml"}, "text": CARD,
    });
    for args in [args, named] {
        let said = call(&channel, "settings_publish", args).await;
        assert_eq!(
            said.expect("answers"),
            json!({
                "state": "waiting",
                "sentence": "Waiting. It is published when this device is online.",
                "again": false,
            })
        );
        assert_eq!(documents(), (0, 1), "the server does not answer: it waits");
    }
    let other = json!({"domain": "tgdrive", "file": {"entry": "file1"}, "text": CARD});
    let said = call(&channel, "settings_publish", other).await;
    assert_eq!(said, Ok(Value::Null), "no settings file");
    drop(channel);
    drop(headless.stop().await);
}

/// Replicas of one in-memory server's domain, connected once they are linked.
struct Connected(keeper_testkit::hub::Hub);

impl keeper_ports::Opener for Connected {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        use keeper_ports::Replica as _;
        let replica = self.0.replica("dev1");
        replica.subscribe(keeper_ports::Unit::of("dir", &spec.database))?;
        replica.sync_now();
        replica.set_online(spec.link.is_some());
        Ok(replica)
    }
    fn remove(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

/// E04-REQ-13 in daemon mode, to its end: the window's Save writes the row
/// through keeperd's replica, as the person, and the window is told so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_windows_save_is_published_through_keeperd() {
    const CARD: &str = "version = 1\r\npurpose = \"Where it starts.\"\n";
    let dir = crate::tests_replicas::private_dir();
    let hub = keeper_testkit::hub::Hub::new();
    let hq = crate::test_support::holding_tgdrive_opened(
        dir.path(),
        |_| (),
        crate::test_support::Discovers::open(),
        Arc::new(Connected(hub.clone())),
    )
    .await;
    let headless = crate::test_support::keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
    let channel = attach(&headless, report()).await;
    assert!(
        eventually(Duration::from_secs(10), || hq
            .domain_link("tgdrive")
            .is_some())
        .await,
        "keeperd links tgdrive"
    );
    let args = json!({
        "domain": "tgdrive", "file": {"path": "settings/tgdrive-card.toml"}, "text": CARD,
    });
    let published = json!({"state": "published", "sentence": "Published.", "again": false});
    let said = call(&channel, "settings_publish", args.clone()).await;
    assert_eq!(said.expect("answers"), published);
    let rows = hub.rows("config_values");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["key"], "drive/card.toml");
    assert_eq!(rows[0]["value"], json!(json!(CARD).to_string()));
    assert_eq!(rows[0]["issuer"], "ana");
    let asked = call(&channel, "settings_publication", args).await;
    assert_eq!(asked.expect("answers"), published);
    drop(channel);
    drop(headless.stop().await);
}

/// E13-REQ-04 in daemon mode: the window's two calls about what arrives reach keeperd
/// with the arguments the window sends. This keeperd holds no record of the person's
/// devices, and says that instead of an answer nobody could trust.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_arrives_is_asked_of_keeperd() {
    let (_dir, headless, channel, _folder) = attached_with_a_drive().await;
    let ask = crate::window::arrivals::ArrivalsAsk {
        device: "01JDESK0000000000000000000".to_owned(),
        recordings: true,
        folders: vec![("files-a".to_owned(), "media/recordings/one".to_owned())],
    };
    let ask = serde_json::to_value(ask).expect("json");
    let say = json!({"device": "01JDESK", "drive": "files-a", "transcribes": true});
    for (command, args) in [("arrivals_read", ask), ("arrivals_say", say)] {
        let refused = call(&channel, command, args)
            .await
            .expect_err("no record of this device");
        assert!(
            refused["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("which of your devices transcribes"),
            "{command}: {refused}"
        );
    }
    drop(channel);
    drop(headless.stop().await);
}

/// The switch on a device without a record among the person's, over the window's own two
/// calls: the drives with a folder here are listed without their records, one that is
/// turned on waits for them, and a drive that is not theirs is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switch_of_a_device_without_a_record_is_keeperds() {
    let (_dir, headless, channel, _folder) = attached_with_a_drive().await;
    let listed = || async {
        let answer = call(&channel, "arrivals_unbound", json!({})).await;
        answer.map(|answer| (answer[0].clone(), answer[1][0].clone()))
    };
    let mut first = listed().await;
    for _ in 0..100 {
        if first.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        first = listed().await;
    }
    let (waits, drive) = first.expect("listed once keeperd has looked");
    assert_eq!((waits, &drive["name"]), (Value::Null, &json!("tg")));
    assert_eq!(drive["place"], Value::Null);

    let ask = |drive: Value, on: bool| {
        let args = json!({"drive": drive, "transcribes": on, "machine": "a".repeat(64)});
        call(&channel, "arrivals_ask", args)
    };
    let refused = ask(json!("files-of-somebody-else"), true).await;
    let refused = refused.expect_err("not one of theirs");
    assert!(refused["detail"]
        .to_string()
        .contains("not one of your own"));
    ask(drive["id"].clone(), true).await.expect("turned on");
    let place = listed().await.expect("listed").1["place"].clone();
    assert_eq!(place, json!({"asked": {"over": false}}));
    ask(drive["id"].clone(), false).await.expect("turned off");
    assert_eq!(listed().await.expect("listed").1["place"], Value::Null);
    drop(channel);
    drop(headless.stop().await);
}

/// P1-REQ-01 in daemon mode: CLI and MCP cannot call `home_choose`; the
/// window's `window.call` reaches `keeperd` and answers from `Hq::home_choose`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn home_choose_reaches_keeperd_from_window_alone() {
    let dir = crate::tests_replicas::private_dir();
    let hub = keeper_testkit::hub::Hub::new();
    let hq = crate::test_support::holding_tgdrive_opened(
        dir.path(),
        |_| (),
        crate::test_support::Discovers::open(),
        Arc::new(Connected(hub.clone())),
    )
    .await;
    let headless = crate::test_support::keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
    let channel = attach(&headless, report()).await;
    let wire = Client::connect(dir.path(), "keeperd-home-choose-test")
        .await
        .expect("connects");

    let args = json!({
        "choice": {
            "kind": "feature",
            "feature": "notes",
            "scope": "all",
            "stage": "off",
        }
    });
    for d in [Door::Cli, Door::Mcp] {
        for op in ["window.call", "home_choose", "home.choose"] {
            let input = json!({"command": "home_choose", "args": args});
            let refused = wire.call(op, input, door(d)).await.unwrap_err();
            assert_eq!(refused.code, Code::NotFound, "{op} over {d:?}");
        }
    }

    assert!(
        eventually(Duration::from_secs(10), || hq
            .domain_link("tgdrive")
            .is_some())
        .await,
        "keeperd links tgdrive"
    );
    let answered = call(&channel, "home_choose", args)
        .await
        .expect("window.call home_choose answers");
    assert_eq!(answered["accepted"], json!(false));
    assert!(answered["sentence"]
        .as_str()
        .unwrap_or_default()
        .contains("No organisation"));
    drop(channel);
    drop(headless.stop().await);
}

/// Home 4.4 in daemon mode (E04-REQ-15, E04-REQ-18): `settings/keeper.toml` on
/// the person's personal drive applies in `keeperd` over `wire/state.db`'s
/// chosen value, streams over `drive_settings` to the attached window, updates
/// when changed, and restores the chosen value when removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn drive_settings_streams_through_keeperd_and_beats_chosen_daemon_settings() {
    use keeper_accounts_api::Role;
    use keeper_core::config::{self, DriveLayers, LayerTier};
    use keeper_testkit::blob_id;
    use keeper_testkit::files::{FilesReplica, FilesServer};

    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            config::install_drive_layers(None);
            config::install_stored_settings(std::collections::BTreeMap::new());
        }
    }
    let _cleanup = Cleanup;

    struct AlphaOpener {
        server: Arc<FilesServer>,
        replicas: std::sync::Mutex<Vec<Arc<FilesReplica>>>,
    }
    impl keeper_ports::Opener for AlphaOpener {
        fn open(
            &self,
            spec: keeper_ports::ReplicaSpec,
        ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
            use keeper_ports::Replica as _;
            let server = if spec.database == "alpha" {
                Arc::clone(&self.server)
            } else {
                FilesServer::new(&spec.database)
            };
            let replica = FilesReplica::new(server, "ana", "dev1", Role::Owner);
            for unit in keeper_files::units(&spec.database, "ana", "dev1") {
                replica.subscribe(unit)?;
            }
            replica.set_online(spec.link.is_some());
            replica.sync_now();
            if spec.database == "alpha" {
                self.replicas
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(Arc::clone(&replica));
            }
            Ok(replica)
        }
        fn remove(&self, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
    }

    let dir = crate::tests_replicas::private_dir();
    let files_server = FilesServer::new("alpha");
    let root_id = files_server.create_drive("ana", "alpha");
    let settings_dir = files_server.mkdir("ana", &root_id, "settings");
    let opener = Arc::new(AlphaOpener {
        server: Arc::clone(&files_server),
        replicas: std::sync::Mutex::new(Vec::new()),
    });

    let hq = crate::test_support::holding_opened(
        (crate::test_support::TEST_SERVER, "keeper-test"),
        dir.path(),
        "alpha",
        |_| (),
        crate::test_support::Discovers::of("alpha"),
        Arc::clone(&opener) as Arc<dyn keeper_ports::Opener>,
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    assert!(
        eventually(Duration::from_secs(10), || hq
            .domain_link("alpha")
            .is_some())
        .await,
        "keeperd links alpha"
    );

    let headless = crate::test_support::keeperd_over(
        dir.path(),
        Arc::clone(&hq),
        &[("agents.view_mode", "normal")],
    )
    .await;
    let channel = attach(&headless, report()).await;
    let subscription = subscribe(&channel, "drive_settings", json!({})).await;
    let (mut seq, _initial) = next_home(&channel, &subscription, 0).await;

    let write_body = |text: &str| {
        let content_id = blob_id(text.as_bytes());
        files_server.add_object(&content_id);
        let files = crate::ports::open_files_here(&hq, "alpha").expect("open files");
        let path = files.cache().path(&content_id).expect("cache path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text.as_bytes()).expect("write cache");
        content_id
    };
    let sync_alpha = || {
        use keeper_ports::Replica as _;
        for r in opener
            .replicas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            r.sync_now();
        }
    };

    // keeperd subscribes to a drive's entries only once it knows the drive, and
    // the test's replica, unlike a real one, pulls nothing for that by itself.
    assert!(
        eventually(Duration::from_secs(10), || {
            sync_alpha();
            crate::ports::open_files_here(&hq, "alpha")
                .is_ok_and(|files| matches!(files.entry(&settings_dir), Ok(Some(_))))
        })
        .await,
        "the drive's folders are here"
    );

    // 1. Add settings/keeper.toml setting `agents.view_mode = "thinking"`.
    let text1 = "[settings]\n\"agents.view_mode\" = \"thinking\"\n";
    let cid1 = write_body(text1);
    let file_id = files_server.create_file(
        "ana",
        &settings_dir,
        "keeper.toml",
        &cid1,
        text1.len() as u64,
    );
    sync_alpha();

    let (next_seq, payload) = next_home(&channel, &subscription, seq).await;
    seq = next_seq;
    let layers: Option<DriveLayers> = serde_json::from_value(payload).expect("DriveLayers");
    let layers = layers.expect("drive layers present");
    assert_eq!(
        layers
            .overrides
            .get("agents.view_mode")
            .map(|o| (o.value.as_str(), o.source.tier)),
        Some(("thinking", LayerTier::DriveShared))
    );
    assert_eq!(
        config::setting_override("agents.view_mode").map(|o| o.value),
        Some("thinking".to_owned()),
        "drive layer must beat wire/state.db chosen setting inside keeperd"
    );

    // 2. Delete settings/keeper.toml -> drive_settings streams null and chosen value returns.
    files_server.delete_entry("ana", &file_id);
    sync_alpha();
    let (_next_seq, cleared) = next_home(&channel, &subscription, seq).await;
    let cleared: Option<DriveLayers> = serde_json::from_value(cleared).expect("DriveLayers");
    assert_eq!(cleared, None);
    assert_eq!(
        config::setting_override("agents.view_mode").map(|o| o.value),
        Some("normal".to_owned()),
        "chosen value in wire/state.db must return once file is deleted"
    );

    drop(channel);
    drop(headless.stop().await);
}

/// Soon after its start keeper knows of the sound device, and has tried to look at the
/// folders of a domain that no server links here: from then on as if it had.
async fn has_looked(headless: &Headless) -> bool {
    eventually(Duration::from_secs(5), || {
        let drives = headless.drives();
        crate::device_source::here().is_some() && drives.pretend_once_a_look_failed("tgdrive")
    })
    .await
}

/// The folders of a domain whose server answered are looked at, and nothing waits in them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn safe_to_close_knows_the_folders_of_a_linked_domain() {
    use crate::test_support::{seed_a_drive, Discovers};
    let (dir, headless, _) =
        crate::tests_replicas::keeperd_holding_routed(seed_a_drive, Discovers::open()).await;
    let drives = Arc::clone(headless.drives());
    let looked = || drives.unsent("tgdrive", &std::collections::BTreeSet::new()) == Some(0);
    assert!(eventually(Duration::from_secs(10), looked).await);
    let wire = Client::connect(dir.path(), "close-test").await.unwrap();
    let answer = wire
        .call("app.safe_to_close", json!({}), door(Door::Cli))
        .await
        .unwrap();
    assert_eq!(answer["waits"][0]["folders"], 0, "{answer}");
    wire.close().await;
    drop(headless.stop().await);
}

/// Before the server has answered once since the start keeper opens no file of the domain,
/// and does not know what waits in its folders.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn safe_to_close_cannot_tell_before_the_first_look_at_the_folders() {
    let (dir, headless, _) = keeperd_holding_seeded(&[], with_an_agent).await;
    let wire = Client::connect(dir.path(), "close-test").await.unwrap();
    let check = || wire.call("app.safe_to_close", json!({}), door(Door::Cli));
    let drives = Arc::clone(headless.drives());
    // Not that there are cards: that somebody looked, and could not.
    let tried = || drives.has_failed("tgdrive");
    assert!(eventually(Duration::from_secs(5), tried).await);
    let answer = check().await.unwrap();
    assert_eq!(answer["status"], "unknown", "{answer}");
    assert!(answer["waits"][0]["folders"].is_null(), "{answer}");
    assert!(has_looked(&headless).await);
    assert_eq!(check().await.unwrap()["status"], "safe");
    wire.close().await;
    drop(headless.stop().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn safe_to_close_asks_the_attached_window_and_counts_durable_work() {
    use crate::shell::WindowFacts;
    use std::fs;

    let mut replica = std::path::PathBuf::new();
    let (dir, headless, _) =
        keeperd_holding_seeded(&[("wire.domains", "[]"), ("wire.web", "on")], |path| {
            with_an_agent(path);
            replica = path.to_owned();
        })
        .await;
    let wire = Client::connect(dir.path(), "close-test").await.unwrap();
    let check = || wire.call("app.safe_to_close", json!({}), door(Door::Cli));
    assert!(has_looked(&headless).await);
    let absent = check().await.unwrap();
    assert_eq!(absent["status"], "safe", "{absent}");
    assert!(!dir.path().join("shell.lock").exists());
    assert_eq!(absent["blocks"]["recording"], false);
    assert_eq!(absent["blocks"]["unsaved_files"], 0);
    let lock = keeper_wire_api::DataLock::acquire_shell(dir.path(), "window").unwrap();
    let held = check().await.unwrap();
    assert_eq!(held["status"], "unknown");
    assert!(held["blocks"]["recording"].is_null());
    drop(lock);
    let path = dir.path().join("shell.lock");
    assert_eq!(check().await.unwrap()["status"], "safe");
    assert_eq!(fs::read_to_string(&path).unwrap(), "window\n");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(check().await.unwrap()["status"], "unknown");
    fs::remove_dir(&path).unwrap();
    for d in [Door::Cli, Door::Mcp, Door::Web] {
        let capabilities = wire
            .call("app.capabilities", json!({}), door(d))
            .await
            .unwrap();
        // Not to the CLI's door either, which reaches it: an older client there ends with 0
        // whatever it is answered.
        assert!(!capabilities["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|op| op["id"] == "app.safe_to_close"));
        let answer = wire.call("app.safe_to_close", json!({}), door(d)).await;
        match answer {
            Ok(_) => assert_eq!(d, Door::Cli),
            Err(refused) => {
                assert_ne!(d, Door::Cli);
                assert_eq!(refused.code, Code::NotFound);
            }
        }
        let catalogue = wire
            .describe(Describe {
                door: Some(d),
                detail: Some(Detail::Concise),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!catalogue
            .operations
            .iter()
            .any(|op| op.id == "app.safe_to_close"));
    }
    assert!(!headless.link().attached());

    // A device run alone is conclusive even with the window detached.
    use std::os::unix::fs::PermissionsExt as _;
    let program = dir.path().join("fetch");
    fs::write(&program, "#!/bin/sh\nsleep 2\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        dir.path().join(crate::device_source::FILE),
        json!({
            "version":1, "name":"private", "source":"private", "every_minutes":30,
            "program":program, "device":dir.path().join("test-device"), "drive":dir.path(),
            "recordings":"recordings", "page":"private.md"
        })
        .to_string(),
    )
    .unwrap();
    let source = crate::device_source::here().unwrap();
    assert_eq!(source.sync_now().await, None);
    let fetching = check().await.unwrap();
    assert_eq!(fetching["blocks"]["device_fetch"], true);
    assert_eq!(fetching["status"], "blocked");
    assert!(eventually(Duration::from_secs(10), || !source.fetching()).await);

    let facts = Arc::new(std::sync::Mutex::new(WindowFacts {
        recording: Some(false),
        transcription: Some(false),
        unsaved_drafts: Some(0),
        uploads: None,
        unsaved_files: Some(0),
    }));
    let channel = attach_window(
        &headless,
        report(),
        Window(Box::new({
            let facts = Arc::clone(&facts);
            move || *facts.lock().unwrap()
        })),
    )
    .await;
    let idle = check().await.unwrap();
    assert_eq!(
        idle,
        json!({
            "status":"safe",
            "blocks":{"recording":false,"device_fetch":false,"unsaved_files":0,
                "unsaved_drafts":0,"transcription":false,"uploads":0},
            "waits":[{"files":0,"folders":0,"graph":0,"jobs":0,"outbox":0,"live_drafts":0}]
        })
    );
    let ticket = headless
        .window_host()
        .uploads()
        .register("private")
        .unwrap();
    let upload = check().await.unwrap();
    assert_eq!(upload["blocks"]["uploads"], 1);
    assert_eq!(upload["status"], "blocked");
    drop(ticket);
    facts.lock().unwrap().transcription = Some(true);
    assert_eq!(check().await.unwrap()["status"], "blocked");
    facts.lock().unwrap().transcription = Some(false);
    facts.lock().unwrap().unsaved_drafts = Some(1);
    assert_eq!(check().await.unwrap()["status"], "blocked");
    facts.lock().unwrap().unsaved_drafts = Some(0);
    facts.lock().unwrap().recording = Some(true);
    let recording = check().await.unwrap();
    assert_eq!(recording["status"], "blocked");
    assert_eq!(recording["blocks"]["recording"], true);
    *facts.lock().unwrap() = WindowFacts {
        recording: Some(false),
        transcription: Some(false),
        unsaved_drafts: Some(0),
        uploads: None,
        unsaved_files: Some(2),
    };
    let edits = check().await.unwrap();
    assert_eq!(edits["status"], "blocked");
    assert_eq!(edits["blocks"]["unsaved_files"], 2);
    facts.lock().unwrap().unsaved_files = Some(0);

    // The real owner's outbox, with no server to take the new session.
    call(
        &channel,
        "agent_session_new",
        json!({"database":"tgdrive","agent_actor":"nixie",
        "body":"private session","pick":null}),
    )
    .await
    .unwrap();
    let outbox: u32 = rusqlite::Connection::open(&replica)
        .unwrap()
        .query_row("SELECT count(*) FROM _syncular_outbox", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(outbox > 0);

    let files = replica.with_extension("files");
    let drafts = files.join("live-drafts");
    fs::create_dir_all(&drafts).unwrap();
    fs::write(drafts.join("private.json"), "private draft").unwrap();
    fs::write(drafts.join("private.tmp"), "in progress").unwrap();
    fs::write(drafts.join("private.lock"), "").unwrap();
    fs::write(drafts.join("sealed.json.kseal"), "sealed draft").unwrap();
    // Words that were set aside wait for their drive.
    fs::write(drafts.join("sealed.copy.kseal"), "sealed words").unwrap();
    fs::write(drafts.join("aside.words"), "private words").unwrap();
    let puts = keeper_files::Layout::under(&files).queue_file;
    fs::write(
        &puts,
        json!([{"request_id":"put","drive":"private",
        "op":{"op":"create","entry_id":"entry","parent_id":"root","name":"private"},
        "content_id":"id","size":1,"mtime_ms":null,"body":null}])
        .to_string(),
    )
    .unwrap();
    let jobs = replica.with_extension("jobs");
    fs::create_dir_all(&jobs).unwrap();
    let commands: Vec<_> = ["queued", "sent", "accepted", "refused"]
        .iter()
        .map(|state| {
            json!({"request_id":state,"descriptor":"jobs.submit","job_id":"private","params":{},
            "state":state,"queued_at_ms":0})
        })
        .collect();
    fs::write(
        jobs.join(keeper_jobs::QUEUE_FILE),
        json!({"commands":commands}).to_string(),
    )
    .unwrap();

    let graph = keeper_graph::queue::beside(&replica, "ana");
    drop(
        keeper_graph::queue::GraphQueue::open(
            &graph,
            keeper_graph::queue::Binding {
                server: crate::test_support::TEST_SERVER.into(),
                domain: "tgdrive".into(),
                actor: "ana".into(),
                client: "dev1".into(),
            },
        )
        .unwrap(),
    );
    let db = rusqlite::Connection::open(&graph).unwrap();
    for state in ["suspended", "accepted"] {
        db.execute("INSERT INTO graph_intents
            (request_id,server,domain,actor,client,descriptor,version,request_digest,state,enqueued_at,updated_at)
            VALUES (?1,'private','tgdrive','ana','dev1','private',1,'private',?1,1,1)", [state]).unwrap();
    }
    drop(db);
    // What the check reads, by name and content. The replica is its owner's.
    let beside = || {
        let mut files = std::collections::BTreeMap::new();
        let mut folders = vec![replica.parent().unwrap().to_owned()];
        while let Some(folder) = folders.pop() {
            for item in fs::read_dir(folder).unwrap() {
                let path = item.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if !path.to_string_lossy().contains(".sqlite") {
                    files.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        files
    };
    let before = beside();
    let waiting = check().await.unwrap();
    assert_eq!(
        waiting,
        json!({
            "status":"blocked",
            "blocks":{"recording":false,"device_fetch":false,"unsaved_files":0,
                "unsaved_drafts":0,"transcription":false,"uploads":0},
            "waits":[{"files":1,"folders":0,"graph":1,"jobs":2,"outbox":outbox,"live_drafts":3}]
        })
    );
    let after = beside();
    let names = |files: &std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>| {
        files.keys().cloned().collect::<Vec<_>>()
    };
    assert_eq!(names(&after), names(&before), "asking makes no file");
    assert!(after == before, "asking changes no file");
    fs::write(&puts, "unreadable").unwrap();
    let partial = check().await.unwrap();
    assert_eq!(partial["status"], "blocked");
    assert!(partial["waits"][0]["files"].is_null());
    assert_eq!(partial["waits"][0]["jobs"], 2);
    facts.lock().unwrap().recording = Some(true);
    assert_eq!(check().await.unwrap()["blocks"]["recording"], true);
    drop(channel);
    assert!(eventually(Duration::from_secs(2), || !headless.link().attached()).await);
    assert_eq!(check().await.unwrap()["blocks"]["recording"], false);
    wire.close().await;
    drop(headless.stop().await);
}

/// A queue that waits, or one that cannot be read, with nothing else in the way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn safe_to_close_is_not_safe_over_a_queue_that_waits_or_cannot_be_read() {
    use keeper_files::queue::{Again, Pending};
    let mut replica = std::path::PathBuf::new();
    let (dir, headless, _) = keeperd_holding_seeded(&[], |path| {
        with_an_agent(path);
        replica = path.to_owned();
    })
    .await;
    let wire = Client::connect(dir.path(), "close-test").await.unwrap();
    let check = || wire.call("app.safe_to_close", json!({}), door(Door::Cli));
    assert!(has_looked(&headless).await);
    assert_eq!(check().await.unwrap()["status"], "safe");

    let files = replica.with_extension("files");
    std::fs::create_dir_all(&files).unwrap();
    let queue = keeper_files::Layout::under(&files).queue_file;
    // Sent, and nobody said what became of it: there is no more of it on the disk.
    let unanswered: Pending = serde_json::from_value(json!({
        "request_id":"put","drive":"private",
        "op":{"op":"create","entry_id":"entry","parent_id":"root","name":"private"},
        "content_id":"id","size":1,"mtime_ms":null,"body":null}))
    .unwrap();
    let landed = Pending {
        landed: true,
        ..unanswered.clone()
    };
    let refused = Pending {
        refused: Some("name taken".into()),
        ..unanswered.clone()
    };
    // Refused without a decision: not asked again for the next hour.
    let pauses = Pending {
        again: Some(Again {
            code: "sync.validator_error".into(),
            times: 9,
            since_ms: 0,
            at_ms: chrono::Utc::now().timestamp_millis() + 3_600_000,
            unsent: true,
        }),
        ..unanswered.clone()
    };
    for (case, puts, status, files) in [
        ("unanswered", vec![&unanswered], "blocked", 1),
        ("refused", vec![&refused], "blocked", 1),
        ("pauses", vec![&pauses], "blocked", 1),
        ("the server has it", vec![&landed], "safe", 0),
        (
            "all of them",
            vec![&landed, &pauses, &refused, &unanswered],
            "blocked",
            3,
        ),
    ] {
        std::fs::write(&queue, serde_json::to_vec(&puts).unwrap()).unwrap();
        let answer = check().await.unwrap();
        assert_eq!(answer["status"], status, "{case}");
        assert_eq!(answer["waits"][0]["files"], files, "{case}");
    }
    std::fs::write(&queue, "cut off in the mid").unwrap();
    assert_eq!(check().await.unwrap()["status"], "unknown");
    wire.close().await;
    drop(headless.stop().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn safe_to_close_keeps_an_unmounted_domain_unknown() {
    let dir = crate::tests_replicas::private_dir();
    let server = keeper_ports::server::ServerUrl::parse(crate::test_support::TEST_SERVER)
        .unwrap()
        .unwrap();
    keeper_hq_client::databases::Authorization::listed(
        vec!["tgdrive".into(), "unmounted".into()],
        &[],
    )
    .save(dir.path(), &server)
    .unwrap();
    let hq = crate::tests::desktop_tests::holding_tgdrive(dir.path()).await;
    let headless = crate::test_support::keeperd_over(dir.path(), hq, &[]).await;
    let facts = crate::shell::WindowFacts {
        recording: Some(false),
        transcription: Some(false),
        unsaved_drafts: Some(0),
        uploads: None,
        unsaved_files: Some(0),
    };
    let channel = attach_window(&headless, report(), Window(Box::new(move || facts))).await;
    let wire = Client::connect(dir.path(), "close-test").await.unwrap();
    assert!(has_looked(&headless).await);
    let answer = wire
        .call("app.safe_to_close", json!({}), door(Door::Cli))
        .await
        .unwrap();
    assert_eq!(answer["status"], "unknown", "{answer}");
    assert_eq!(
        answer["waits"],
        json!([
            {"files":0,"folders":0,"graph":0,"jobs":0,"outbox":0,"live_drafts":0},
            {"files":null,"folders":null,"graph":null,"jobs":null,"outbox":null,"live_drafts":null}
        ])
    );
    drop(channel);
    wire.close().await;
    drop(headless.stop().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn safe_to_close_bounds_a_silent_window_without_stalling_its_reader() {
    let (dir, headless, _) = keeperd_holding_seeded(&[], with_an_agent).await;
    let (started, mut reading) = tokio::sync::mpsc::unbounded_channel();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let window = Window(Box::new(move || {
        started.send(()).unwrap();
        let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(5));
        crate::shell::WindowFacts {
            recording: Some(true),
            ..Default::default()
        }
    }));
    let channel = attach_window(&headless, report(), window).await;
    let wire = Client::connect(dir.path(), "close-test").await.unwrap();
    let before = tokio::time::Instant::now();
    let query = wire.call("app.safe_to_close", json!({}), door(Door::Cli));
    let (answer, ()) = tokio::join!(query, async {
        tokio::time::timeout(Duration::from_secs(2), reading.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(
            Duration::from_millis(800),
            headless.link().open_window(None),
        )
        .await
        .unwrap()
        .unwrap();
    });
    let elapsed = before.elapsed();
    assert!(
        elapsed >= Duration::from_millis(950) && elapsed < Duration::from_secs(2),
        "{elapsed:?}"
    );
    let answer = answer.unwrap();
    assert_eq!(answer["status"], "unknown");
    assert!(answer["blocks"]["recording"].is_null());
    release.send(()).unwrap();
    drop(channel);
    wire.close().await;
    drop(headless.stop().await);
}

/// Unrelated row changes in a domain's replica must not push duplicate
/// unchanged `JobsVm` payloads over `window.next`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_stream_suppresses_duplicate_snapshots_when_unrelated_rows_change() {
    let dir = crate::tests_replicas::private_dir();
    let hq = crate::test_support::holding_linked(dir.path(), "alpha", |_| {}).await;
    let headless = crate::test_support::keeperd_over(dir.path(), Arc::clone(&hq), &[]).await;
    let channel = attach(&headless, report()).await;
    headless.subscriptions().set_bounds(Bounds {
        wait: Duration::from_millis(300),
        ..Bounds::default()
    });
    let subscription = subscribe(&channel, "jobs", json!({})).await;
    let (seq, _first) = next_home(&channel, &subscription, 0).await;

    // Mutate an unrelated table so `replica.state().rows` advances without
    // changing any job row.
    let replica = hq.replica("alpha").expect("held");
    let before_rows = replica.state().rows;
    let Value::Object(values) = json!({
        "id": "m-jobs-dedup-1",
        "session_id": "alpha.1",
        "page_key": "alpha.1/2026-10",
        "role": "person",
        "body": "unrelated message",
        "created_at_ms": 1_792_000_000_000_i64,
        "author_actor": "ana",
        "author_client": "ana.dev",
    }) else {
        unreachable!("object");
    };
    replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "messages".to_owned(),
            values,
            base_version: None,
        }])
        .expect("mutates unrelated table");
    assert!(
        eventually(Duration::from_secs(5), || replica.state().rows
            > before_rows)
        .await,
        "unrelated mutation advances replica rows"
    );

    let quiet = next(&channel, &subscription, seq)
        .await
        .expect("a quiet poll");
    assert_eq!(
        quiet["items"],
        json!([]),
        "unchanged jobs list must not re-emit on unrelated row changes: {quiet}"
    );
    drop(channel);
    drop(headless.stop().await);
    drop(dir);
}

/// Whether the list of drives names all there are here, over a client that starts with its
/// server out of reach: not while one that is here cannot open. Whoever has none here has
/// nothing to wait for. Once the server has answered, it is said when the drive is open and
/// not before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn keeperd_knows_whether_its_list_names_every_drive() {
    use std::os::unix::fs::PermissionsExt as _;

    use crate::test_support::{holding_linked, holding_tgdrive_routed, seed_a_drive, Discovers};
    use crate::window::drives::{are_all, held_drives};

    let off = |work: fn(&keeper_hq_client::Hq) -> (bool, usize), hq: &Arc<keeper_hq_client::Hq>| {
        let hq = Arc::clone(hq);
        async move {
            tokio::task::spawn_blocking(move || work(&hq))
                .await
                .expect("ran")
        }
    };
    // Asked in this order, as the window asks it.
    let look = |hq: &keeper_hq_client::Hq| (are_all(hq), held_drives(hq).len());
    for has_drive in [true, false] {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("mode");
        let earlier = holding_linked(dir.path(), "tgdrive", seed_a_drive).await;
        if has_drive {
            let (one, folder) = (Arc::clone(&earlier), dir.path().join("tg"));
            tokio::task::spawn_blocking(move || {
                let files = crate::ports::open_files_with(&one, "tgdrive", false, false);
                files
                    .expect("opens")
                    .set_folder("tg", &folder)
                    .expect("set");
            })
            .await
            .expect("ran");
        }
        earlier.shutdown().await;

        let discovers = Discovers::open();
        discovers.fall_silent();
        let routes = Arc::clone(&discovers);
        let hq = holding_tgdrive_routed(dir.path(), |_| {}, routes as _).await;
        assert_eq!(off(look, &hq).await, (!has_drive, 0), "out of reach");
        discovers.speak_again();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while hq.domain_link("tgdrive").is_none() {
            let (are_all, drives) = off(look, &hq).await;
            assert!(!has_drive || !are_all || drives == 1, "said too early");
            assert!(std::time::Instant::now() < deadline, "linked");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(off(look, &hq).await, (true, usize::from(has_drive)));
        hq.shutdown().await;
    }
}

/// Story 0.9: left-domain scan failures (an unreadable `laid-by/<hash>/live-drafts/` folder or an
/// individual inaccessible draft file) must keep the left domain visible on `files_sync_overview`
/// with `UNREADABLE_SCAN_WARNING` and preserve any readable damaged drafts, while a clean left
/// domain stays omitted.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn left_domain_scan_failures_stay_visible_on_files_sync_overview() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use keeper_files::unreadable_drafts::UNREADABLE_SCAN_WARNING;
    use keeper_hq_client::databases;
    use keeper_ports::server::ServerUrl;
    use sha2::{Digest as _, Sha256};

    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ =
                std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
        }
    }

    if rustix::process::geteuid().as_raw() == 0 {
        return;
    }

    let (dir, headless, server, channel) = attached(report()).await;
    let server_url = ServerUrl::parse(&server)
        .expect("parse server url")
        .expect("server url present");
    let laid_by_hash = |domain: &str| -> String {
        let digest = Sha256::digest(format!("{}\n{domain}", server_url.as_str()).as_bytes());
        digest[..16].iter().map(|b| format!("{b:02x}")).collect()
    };

    // 1. Left domain with an unreadable `laid-by/<hash>/live-drafts/` directory (`chmod 000`).
    let dir_domain = "departeddir";
    let dir_state = databases::files_state(dir.path(), &server_url, dir_domain, "ana");
    let blocked_laid_drafts = dir_state
        .join("laid-by")
        .join(laid_by_hash(dir_domain))
        .join("live-drafts");
    std::fs::create_dir_all(&blocked_laid_drafts).expect("mkdir blocked laid-by drafts");
    std::fs::set_permissions(&blocked_laid_drafts, std::fs::Permissions::from_mode(0o000))
        .expect("chmod 000 laid-by drafts");
    let restore_blocked_dir = RestoreMode {
        path: blocked_laid_drafts,
        mode: 0o700,
    };

    // 2. Left domain with BOTH a readable damaged draft AND an individual `chmod 000` draft
    //    inside `laid-by/<hash>/live-drafts/`.
    let mixed_domain = "departedfile";
    let mixed_state = databases::files_state(dir.path(), &server_url, mixed_domain, "ana");
    let mixed_laid_drafts = mixed_state
        .join("laid-by")
        .join(laid_by_hash(mixed_domain))
        .join("live-drafts");
    std::fs::create_dir_all(&mixed_laid_drafts).expect("mkdir mixed laid-by drafts");
    std::fs::write(
        mixed_laid_drafts.join("cut.json"),
        format!("{{\"domain\":\"{mixed_domain}\",\"text\":\"kept words"),
    )
    .expect("write readable damaged draft");
    let mixed_locked = mixed_laid_drafts.join("locked.json");
    std::fs::write(&mixed_locked, b"{\"text\":\"cannot read").expect("write locked draft");
    std::fs::set_permissions(&mixed_locked, std::fs::Permissions::from_mode(0o000))
        .expect("chmod 000 mixed locked draft");
    let restore_mixed_file = RestoreMode {
        path: mixed_locked,
        mode: 0o600,
    };

    // 3. Left domain with ONLY an individual `chmod 000` `.copy` file inside `live-drafts/`.
    let only_locked_domain = "departedlocked";
    let only_locked_state =
        databases::files_state(dir.path(), &server_url, only_locked_domain, "ana");
    let only_locked_drafts = only_locked_state.join("live-drafts");
    std::fs::create_dir_all(&only_locked_drafts).expect("mkdir only-locked drafts");
    let only_locked_copy = only_locked_drafts.join("secret.copy");
    std::fs::write(&only_locked_copy, b"unreadable copy").expect("write locked copy");
    std::fs::set_permissions(&only_locked_copy, std::fs::Permissions::from_mode(0o000))
        .expect("chmod 000 locked copy");
    let restore_only_locked = RestoreMode {
        path: only_locked_copy,
        mode: 0o600,
    };

    // 4. Clean left domain with no unreadable drafts stays omitted.
    let clean_domain = "departedclean";
    let clean_state = databases::files_state(dir.path(), &server_url, clean_domain, "ana");
    std::fs::create_dir_all(clean_state.join("live-drafts")).expect("mkdir clean drafts");

    let overview = call(&channel, "files_sync_overview", json!({}))
        .await
        .expect("files_sync_overview succeeds");
    let domains = overview["domains"].as_array().expect("domains array");

    let blocked_vm = domains
        .iter()
        .find(|d| d["domain"] == dir_domain)
        .unwrap_or_else(|| panic!("blocked left domain must be retained: {overview}"));
    assert_eq!(blocked_vm["left"], json!(true));
    assert_eq!(blocked_vm["drives"], json!([]));
    assert!(blocked_vm.get("unreadableDrafts").is_none());
    assert_eq!(blocked_vm["error"], json!(UNREADABLE_SCAN_WARNING));

    let mixed_vm = domains
        .iter()
        .find(|d| d["domain"] == mixed_domain)
        .unwrap_or_else(|| panic!("mixed left domain must be retained: {overview}"));
    assert_eq!(mixed_vm["left"], json!(true));
    assert_eq!(mixed_vm["drives"], json!([]));
    assert_eq!(mixed_vm["error"], json!(UNREADABLE_SCAN_WARNING));
    let mixed_drafts = mixed_vm["unreadableDrafts"]
        .as_array()
        .expect("readable damaged draft preserved");
    assert_eq!(mixed_drafts.len(), 1);
    assert_eq!(mixed_drafts[0]["id"], json!("laid-by/cut.json"));

    let locked_vm = domains
        .iter()
        .find(|d| d["domain"] == only_locked_domain)
        .unwrap_or_else(|| panic!("only-locked left domain must be retained: {overview}"));
    assert_eq!(locked_vm["left"], json!(true));
    assert_eq!(locked_vm["drives"], json!([]));
    assert!(locked_vm.get("unreadableDrafts").is_none());
    assert_eq!(locked_vm["error"], json!(UNREADABLE_SCAN_WARNING));

    assert!(
        !domains.iter().any(|d| d["domain"] == clean_domain),
        "clean left domain with no unreadable drafts stays omitted: {overview}"
    );

    drop(restore_only_locked);
    drop(restore_mixed_file);
    drop(restore_blocked_dir);
    drop(channel);
    drop(headless.stop().await);
}
