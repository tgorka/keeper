//! The invariants: INV-4, no token anywhere but the store and the wire;
//! INV-2, nothing of T3's read while the switch is off.

use std::io::Write;
use std::sync::{Arc, Mutex};

use keeper_ports::companion::{CompanionServer, Organize, WatchEvent, WindowTarget};
use serde_json::json;

use super::fake::{self, body, fixture, lock, Resp, Scene};
use super::next;

/// A log sink shared with the test.
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        lock(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// INV-4: through a whole scripted session with a sentinel token, the token
/// is in no log line, no `Debug` of a result or an error, and no argv — and
/// it did reach the server (the positive control).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_token_appears_nowhere_but_the_wire() {
    const SENTINEL: &str = "sentinel-token-5ab1e7";
    let sink = Sink::default();
    let writer = sink.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber in this process");

    let scene = Scene::new();
    scene.issues(
        SENTINEL,
        fake::SESSION,
        &["orchestration:read", "orchestration:operate"],
    );
    scene.cli_says(
        "pairing",
        &fixture("cli-pairing-create")["stdout"].to_string(),
        0,
    );
    let mut sessions = fixture("cli-session-list")["stdout"].clone();
    sessions
        .as_array_mut()
        .expect("a list")
        .push(json!({ "sessionId": "w1", "client": { "label": "keeper window" } }));
    scene.cli_says("list", &sessions.to_string(), 0);
    let provider = scene.provider();
    let mut printed = Vec::new();
    printed.push(format!("{:?}", provider.issue().await));
    printed.push(format!("{:?}", provider.probe().await));
    printed.push(format!("{:?}", provider.check().await));
    printed.push(format!("{:?}", provider.snapshot().await));
    printed.push(format!("{:?}", provider.archived().await));
    printed.push(format!("{:?}", provider.older_settled(None, 2).await));
    let thread = body("http-transcript")["threadId"]
        .as_str()
        .expect("an id")
        .to_owned();
    printed.push(format!("{:?}", provider.transcript(&thread, None).await));
    printed.push(format!(
        "{:?}",
        provider.organize(&thread, Organize::Pin).await
    ));
    printed.push(format!(
        "{:?}",
        provider
            .window_place(WindowTarget::Thread {
                id: thread.clone(),
                prompt: None,
            })
            .await
    ));
    printed.push(format!("{:?}", provider.window_code().await));
    printed.push(format!("{:?}", provider.window_session().await));
    printed.push(format!("{:?}", provider.window_revoke().await));
    let mut watch = provider.watch(0);
    let event = next(&mut watch).await;
    assert_eq!(event, Some(WatchEvent::Live { sequence: 0 }));
    printed.push(format!("{event:?}"));
    drop(watch);
    // The errors too: a refused read, and a refused upgrade.
    scene.server.on_http(|req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        _ => Resp::recorded("http-403-insufficient-scope"),
    });
    printed.push(format!("{:?}", provider.snapshot().await));
    scene
        .server
        .on_upgrade(|_| Some(Resp::recorded("ws-401-missing-token")));
    printed.push(format!("{:?}", provider.archived().await));
    scene.cli_says("revoke", "", 1);
    printed.push(format!("{:?}", provider.revoke().await));

    for text in &printed {
        assert!(!text.contains(SENTINEL), "{text}");
    }
    let log = String::from_utf8_lossy(&lock(&sink.0)).into_owned();
    assert!(!log.is_empty(), "the provider and its crates logged");
    let leaks: Vec<&str> = log.lines().filter(|line| line.contains(SENTINEL)).collect();
    assert!(leaks.is_empty(), "the log holds the token: {leaks:#?}");
    for argv in scene.argv() {
        assert!(argv.iter().all(|arg| !arg.contains(SENTINEL)), "{argv:?}");
    }
    let bearer = format!("Bearer {SENTINEL}");
    let carried = scene
        .server
        .requests()
        .iter()
        .filter(|req| req.header("authorization") == Some(bearer.as_str()))
        .count();
    assert!(carried >= 5, "the token reached the server {carried} times");
}

/// What the person and T3 call things is theirs: no title, project, folder or
/// message, and no sentence T3 refuses with, is in a log line at any level,
/// the socket library's own among them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_t3_calls_things_is_in_no_log() {
    const THEIRS: &str = "SENTINEL";
    let sink = Sink::default();
    let writer = sink.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber in this process");
    tracing::trace!("the log is listened to");

    let row = || {
        let mut row = body("http-shell")["threads"][0].clone();
        row["title"] = json!(format!("{THEIRS} title"));
        row["lastError"] = json!(format!("{THEIRS} error"));
        row
    };
    let project = || {
        json!({ "id": "p1", "title": format!("{THEIRS} project"),
                "workspaceRoot": format!("/home/ana/{THEIRS}") })
    };
    let listed =
        move || json!({ "snapshotSequence": 7, "projects": [project()], "threads": [row()] });
    let scene = Scene::new();
    scene.server.on_http(move |req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        "/api/auth/session" => Resp::recorded("auth-session"),
        "/api/orchestration/shell" => Resp::json(200, &listed()),
        _ => {
            let mut said = body("http-transcript");
            said["threadId"] = json!("mcp:launch:1");
            said["title"] = json!(THEIRS);
            said["items"][0]["item"]["text"] = json!(THEIRS);
            Resp::json(200, &said)
        }
    });
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            let id = frame["id"].clone();
            match frame["tag"].as_str() {
                Some("orchestration.getArchivedShellSnapshot") => {
                    ws.exit(&id, &listed());
                }
                Some("orchestration.subscribeShell") => {
                    let moved = json!({ "kind": "thread.updated", "sequence": 8,
                                        "location": "active", "thread": row() });
                    ws.chunk(&id, json!([moved, { "kind": "synchronized" }]));
                }
                _ => {
                    let why = format!("{THEIRS} is running");
                    let cause = json!([{ "_tag": "Fail", "error": { "message": why } }]);
                    ws.send(&json!({ "_tag": "Exit", "requestId": id,
                                     "exit": { "_tag": "Failure", "cause": cause } }));
                }
            }
        }
    });
    let provider = scene.provider();
    provider.issue().await.expect("connected");
    let snapshot = provider.snapshot().await.expect("a list");
    assert!(snapshot.threads[0].title.contains(THEIRS));
    let archived = provider.archived().await.expect("the archive");
    assert!(archived.projects[0].title.contains(THEIRS));
    let said = provider.transcript("mcp:launch:1", None).await;
    assert!(said.expect("a transcript").messages[0].text == THEIRS);
    let refused = provider.organize("mcp:launch:1", Organize::Settle).await;
    assert!(refused.expect_err("refused").to_string().contains(THEIRS));
    let mut watch = provider.watch(7);
    assert!(matches!(
        next(&mut watch).await,
        Some(WatchEvent::Changed { .. })
    ));
    drop(watch);

    let log = String::from_utf8_lossy(&lock(&sink.0)).into_owned();
    assert!(log.contains("the log is listened to"));
    let leaks: Vec<&str> = log.lines().filter(|line| line.contains(THEIRS)).collect();
    assert!(leaks.is_empty(), "the log holds what is theirs: {leaks:#?}");
}

/// INV-2: the real provider in the module with the switch off opens no file
/// of its home, nor its command line; switched on, `status` opens the
/// runtime file (the positive control).
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_switch_off_opens_nothing_of_the_home() {
    use std::mem::MaybeUninit;

    use keeper_companion::{connect, status, Companion, Lent};
    use keeper_ports::companion::{Redacted, Redactor};
    use keeper_testkit::companion::{FakeSwitch, FixedDrives, MemoryHistory};
    use rustix::fs::inotify;

    struct Plain;
    impl Redactor for Plain {
        fn redact(&self, text: &str) -> Redacted {
            Redacted {
                text: text.to_owned(),
                count: 0,
            }
        }
    }

    let scene = Scene::new();
    let watcher = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)
        .expect("inotify");
    let watched = inotify::WatchFlags::OPEN | inotify::WatchFlags::ACCESS;
    for dir in [
        scene.home.clone(),
        scene.home.join("userdata"),
        scene.bin.clone(),
    ] {
        inotify::add_watch(&watcher, &dir, watched).expect("watched");
    }
    let opened = || {
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&watcher, &mut buffer);
        let mut names = Vec::new();
        while let Ok(event) = reader.next() {
            if event.events().contains(inotify::ReadFlags::OPEN) {
                let name = event
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                names.push(name);
            }
        }
        names
    };

    let switch = FakeSwitch::new(false);
    let companion = Companion::new(Lent {
        server: crate::server(scene.config(scene.environment())),
        switch: Arc::new(switch.clone()),
        redactor: Arc::new(Plain),
        clock: Arc::new(scene.clock.clone()),
        history: Arc::new(MemoryHistory::default()),
        drives: Arc::new(FixedDrives::default()),
    });
    let off = status::status(&companion).await;
    assert!(!off.enabled);
    assert!(connect::connect(&companion).await.is_err());
    assert!(connect::disconnect(&companion).await.is_err());
    assert_eq!(opened(), Vec::<String>::new());
    assert!(scene.server.requests().is_empty());
    assert!(scene.argv().is_empty());

    switch.turn(true);
    let on = status::status(&companion).await;
    assert!(on.found, "{on:?}");
    assert!(opened().iter().any(|name| name == "server-runtime.json"));
}
