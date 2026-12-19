//! `keeperd`'s listener (KD/AD-17, KD/AD-12; story E02 S2): the launcher
//! alone while the wire is off, the catalogue while it is on, `open_window`
//! in either mode, a connection closed when the mode changes, and the drain
//! that ends streams, finishes calls in flight and refuses new frames.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{data_dir, eventually, id, limits, Fixture, FixtureDispatch, Raw};
use keeper_runtime_api::Reply;
use keeper_wire::{follow_switch_daemon, Dispatch, Hooks, Launcher, Server, SWITCH_POLL};
use keeper_wire_api::DataLock;
use serde_json::{json, Value};
use tokio::sync::watch;

const WIRE_OFF: &str = "keeper's wire is off: switch it on in keeper's Settings";
const STOPPING: &str = "keeper is stopping";

/// A launcher that records the links it was asked to open.
#[derive(Default)]
struct TestLauncher {
    opened: Mutex<Vec<Option<String>>>,
}

impl Launcher for TestLauncher {
    fn app_version(&self) -> String {
        "0.0.0-launcher".into()
    }
    fn open_window(
        &self,
        link: Option<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Reply> + Send>> {
        self.opened.lock().unwrap().push(link.clone());
        Box::pin(async move { Ok(json!({"window": "focused", "link": link})) })
    }
}

struct Daemon {
    dir: tempfile::TempDir,
    server: Option<Server>,
    launcher: Arc<TestLauncher>,
    fixture: Arc<Fixture>,
    _lock: Arc<DataLock>,
}

impl Daemon {
    fn start(limits: keeper_wire::Limits) -> Self {
        let dir = data_dir();
        let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").unwrap());
        let launcher = Arc::new(TestLauncher::default());
        let server = Server::start_daemon(
            Arc::clone(&lock),
            Arc::clone(&launcher) as Arc<dyn Launcher>,
            limits,
            Hooks::default(),
        )
        .unwrap();
        Self {
            dir,
            server: Some(server),
            launcher,
            fixture: Fixture::new(4),
            _lock: lock,
        }
    }

    fn server(&self) -> &Server {
        self.server.as_ref().unwrap()
    }

    fn catalogue(&self) -> Arc<dyn Dispatch> {
        Arc::new(FixtureDispatch(Arc::clone(&self.fixture)))
    }

    fn socket(&self) -> std::path::PathBuf {
        keeper_wire_api::socket_path(self.dir.path())
    }

    async fn connect(&self) -> (Raw, Value) {
        let mut raw = Raw::connect(&self.socket()).await;
        let hello = raw.hello().await;
        (raw, hello)
    }
}

async fn ask(raw: &mut Raw, frame: Value) -> Value {
    let call_id = frame["call_id"].as_str().unwrap().to_owned();
    raw.send(&frame).await;
    raw.terminal(&call_id, &mut Vec::new()).await
}

async fn refused_frames(raw: &mut Raw) -> Vec<Value> {
    let mut frames = Vec::new();
    for frame in [
        json!({"type": "call", "call_id": id(), "operation": "fx.echo", "input": {}}),
        json!({"type": "call", "call_id": id(), "operation": "fx.nope", "door": "mcp"}),
        json!({"type": "watch", "call_id": id(), "operation": "fx.stream", "input": {}}),
        json!({"type": "describe", "call_id": id()}),
    ] {
        let mut answer = ask(raw, frame).await;
        answer.as_object_mut().unwrap().remove("call_id");
        frames.push(answer);
    }
    frames
}

/// E02-REQ-25: while the wire is off, `hello` says `launcher` and names no
/// catalogue; every call, watch and describe is `REFUSED` `wire_off`, over
/// the socket and in memory alike, and nothing is dispatched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_launcher_refuses_every_call_wire_off() {
    let daemon = Daemon::start(limits());
    let (mut raw, hello) = daemon.connect().await;
    assert_eq!(hello["state"], "launcher", "{hello}");
    assert_eq!(hello["catalogue_digest"], "", "{hello}");
    assert_eq!(hello["app_version"], "0.0.0-launcher", "{hello}");

    let frames = refused_frames(&mut raw).await;
    for frame in &frames {
        let error = &frame["error"];
        assert_eq!(error["code"], "REFUSED", "{frame}");
        assert_eq!(error["reason"], "wire_off", "{frame}");
        assert_eq!(error["message"], WIRE_OFF, "{frame}");
    }
    assert_eq!(frames[2]["type"], "end", "a watch ends: {}", frames[2]);

    let mut duplex = Raw::duplex(daemon.server().duplex());
    let hello = duplex.hello().await;
    assert_eq!(hello["state"], "launcher");
    assert_eq!(refused_frames(&mut duplex).await, frames);
    assert_eq!(daemon.fixture.counts.calls.load(Ordering::SeqCst), 0);
}

/// KD/AD-17: `open_window` goes to the launcher whether the wire is off or
/// on, with its link; a listener with no launcher answers it as an unknown
/// frame type, as before it existed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_window_is_the_launchers_in_either_mode() {
    let daemon = Daemon::start(limits());
    let (mut raw, _) = daemon.connect().await;
    let answer = ask(
        &mut raw,
        json!({"type": "open_window", "call_id": id(), "link": "keeper://view/journey"}),
    )
    .await;
    assert_eq!(answer["type"], "reply");
    assert_eq!(answer["output"]["window"], "focused", "{answer}");

    daemon.server().serve_catalogue(daemon.catalogue());
    let (mut on, hello) = daemon.connect().await;
    assert!(hello.get("state").is_none(), "{hello}");
    assert_eq!(hello["catalogue_digest"], "fixture-digest");
    let answer = ask(&mut on, json!({"type": "open_window", "call_id": id()})).await;
    assert_eq!(answer["output"]["window"], "focused", "{answer}");
    let bad = ask(
        &mut on,
        json!({"type": "open_window", "call_id": id(), "link": 7}),
    )
    .await;
    assert_eq!(bad["error"]["field"], "/link", "{bad}");
    assert_eq!(
        *daemon.launcher.opened.lock().unwrap(),
        vec![Some("keeper://view/journey".to_owned()), None]
    );

    // A listener with no launcher: an unknown type, as before.
    let served = common::serve(limits(), Hooks::default());
    let mut app = served.raw().await;
    let answer = ask(&mut app, json!({"type": "open_window", "call_id": id()})).await;
    assert_eq!(answer["error"]["code"], "INVALID_ARGUMENT", "{answer}");
    assert_eq!(answer["error"]["field"], "/type", "{answer}");
}

/// E02-REQ-25: a connection keeps the mode it met; a switch closes it
/// (`switched_on` / `switched_off`), the next connection meets the new mode,
/// and the socket stays bound throughout.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_change_closes_the_connections_of_the_other_mode() {
    let daemon = Daemon::start(limits());
    let (mut off, _) = daemon.connect().await;
    daemon.server().serve_catalogue(daemon.catalogue());
    let closed = off.until_closed().await;
    let close = closed.last().expect("a close frame");
    assert_eq!(close["type"], "close", "{close}");
    assert_eq!(close["error"]["code"], "UNAVAILABLE");
    assert_eq!(close["error"]["reason"], "switched_on");

    let (mut on, _) = daemon.connect().await;
    let echoed = ask(
        &mut on,
        json!({"type": "call", "call_id": id(), "operation": "fx.echo", "input": {"a": 1}}),
    )
    .await;
    assert_eq!(echoed["output"], json!({"a": 1}));

    daemon.server().serve_launcher();
    let closed = on.until_closed().await;
    let close = closed.last().expect("a close frame");
    assert_eq!(close["error"]["reason"], "switched_off", "{close}");
    assert!(daemon.socket().exists(), "the socket stays bound");
    let (_, hello) = daemon.connect().await;
    assert_eq!(hello["state"], "launcher");
}

/// `follow_switch_daemon` meets each flip within a poll and never unbinds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_switch_follows_the_setting() {
    let daemon = Daemon::start(limits());
    let on = Arc::new(AtomicBool::new(false));
    let composed = Arc::new(AtomicUsize::new(0));
    let (quit, watching) = watch::channel(false);
    let follow = {
        let on = Arc::clone(&on);
        let composed = Arc::clone(&composed);
        let catalogue = daemon.catalogue();
        tokio::spawn(follow_switch_daemon(
            daemon.server().switch(),
            move || on.load(Ordering::SeqCst),
            move || {
                composed.fetch_add(1, Ordering::SeqCst);
                Ok(Arc::clone(&catalogue))
            },
            watching,
        ))
    };
    let within = SWITCH_POLL * 5;
    on.store(true, Ordering::SeqCst);
    assert!(eventually(within, || daemon.server().switch().serves_catalogue()).await);
    on.store(false, Ordering::SeqCst);
    assert!(eventually(within, || !daemon.server().switch().serves_catalogue()).await);
    on.store(true, Ordering::SeqCst);
    assert!(eventually(within, || daemon.server().switch().serves_catalogue()).await);
    assert_eq!(composed.load(Ordering::SeqCst), 2);
    assert!(daemon.socket().exists());
    quit.send_replace(true);
    follow.await.unwrap();
}

/// E02-REQ-11: the drain ends an open stream with `end` (`stopping`), lets
/// a started command finish with its own answer, refuses a new frame
/// `stopping`, then closes the connection and unlinks the socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_drain_ends_streams_and_finishes_commands() {
    let mut daemon = Daemon::start(limits());
    daemon.server().serve_catalogue(daemon.catalogue());
    let (mut raw, _) = daemon.connect().await;
    let stream = id();
    raw.watch(&stream, "fx.stream_held", json!({})).await;
    let first = raw.frame().await.unwrap();
    assert_eq!(first["type"], "event", "{first}");
    let command = id();
    raw.send(
        &json!({"type": "call", "call_id": command, "operation": "fx.cmd",
                     "input": {"slow": true}}),
    )
    .await;
    assert!(
        eventually(Duration::from_secs(5), || {
            daemon
                .fixture
                .counts
                .commands_started
                .load(Ordering::SeqCst)
                == 1
        })
        .await
    );

    let server = daemon.server.take().unwrap();
    let drain = tokio::spawn(server.drain());
    let end = raw.terminal(&stream, &mut Vec::new()).await;
    assert_eq!(end["type"], "end", "{end}");
    assert_eq!(end["error"]["code"], "UNAVAILABLE");
    assert_eq!(end["error"]["reason"], "stopping");
    assert_eq!(end["error"]["message"], STOPPING);

    let late = id();
    raw.call(&late, "fx.echo", json!({})).await;
    let refused = raw.terminal(&late, &mut Vec::new()).await;
    assert_eq!(refused["error"]["reason"], "stopping", "{refused}");
    assert!(!drain.is_finished(), "the command is still in flight");

    daemon.fixture.gate.open();
    let answered = raw.terminal(&command, &mut Vec::new()).await;
    assert_eq!(answered["output"], json!({"slow": true}), "{answered}");
    let closed = raw.until_closed().await;
    let close = closed.last().expect("a close frame");
    assert_eq!(close["error"]["reason"], "stopping", "{close}");
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("the drain ends")
        .unwrap();
    assert!(!daemon.socket().exists(), "the socket is unlinked");
}

/// E02-REQ-11: a command still running past its deadline is answered
/// `DEADLINE_EXCEEDED` (`started`) and the drain goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_drain_bounds_a_command_by_its_deadline() {
    let mut limits = limits();
    limits.command_ceiling = Duration::from_millis(500);
    let mut daemon = Daemon::start(limits);
    daemon.server().serve_catalogue(daemon.catalogue());
    let (mut raw, _) = daemon.connect().await;
    let command = id();
    raw.call(&command, "fx.cmd", json!({})).await;
    assert!(
        eventually(Duration::from_secs(5), || {
            daemon
                .fixture
                .counts
                .commands_started
                .load(Ordering::SeqCst)
                == 1
        })
        .await
    );
    let server = daemon.server.take().unwrap();
    let drain = tokio::spawn(server.drain());
    let answered = raw.terminal(&command, &mut Vec::new()).await;
    assert_eq!(answered["error"]["code"], "DEADLINE_EXCEEDED", "{answered}");
    assert_eq!(answered["error"]["reason"], "started", "{answered}");
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("the drain ends")
        .unwrap();
    assert!(!daemon.socket().exists());
    daemon.fixture.gate.open();
}
