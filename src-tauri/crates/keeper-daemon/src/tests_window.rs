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
struct Window;

impl RelayHost for Window {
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
async fn attach(headless: &Headless, report: AttachReport) -> ShellChannel {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let digest = crate::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
    let (keeperd, channel) = tokio::join!(
        headless.attach_shell(theirs),
        ShellChannel::connect(ours, &digest, report, Arc::new(Window))
    );
    keeperd.expect("keeperd attached the window");
    channel.expect("the window attached")
}

fn report() -> AttachReport {
    AttachReport {
        modules: vec!["notes".to_owned()],
        ..AttachReport::default()
    }
}

/// `window.call command args` over the pair: the output, or the refusal.
async fn call(channel: &ShellChannel, command: &str, args: Value) -> Result<Value, Value> {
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
        assert!(
            described
                .operations
                .iter()
                .all(|e| !e.id.starts_with("window.")),
            "{d:?}"
        );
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
        Some(keeper_core::hq::default_agent::KEEPER_VERSION)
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
