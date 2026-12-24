//! `keeperd`'s listener (KD/AD-17, KD/AD-12; story E02 S2): the launcher
//! alone while the wire is off, the catalogue while it is on, `open_window`
//! in either mode, a connection closed when the mode changes, and the drain
//! that ends streams, finishes calls in flight and refuses new frames.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::common;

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
struct TestLauncher {
    opened: Mutex<Vec<Option<String>>>,
    /// What the setting says, whatever the listener's mode is by then.
    switch: Mutex<Option<u64>>,
}

impl Default for TestLauncher {
    fn default() -> Self {
        Self {
            opened: Mutex::default(),
            switch: Mutex::new(Some(0)),
        }
    }
}

impl Launcher for TestLauncher {
    fn app_version(&self) -> String {
        "0.0.0-launcher".into()
    }
    fn switch(&self) -> Option<u64> {
        *self.switch.lock().unwrap()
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
        Self::start_with(limits, Hooks::default())
    }

    fn start_with(limits: keeper_wire::Limits, hooks: Hooks) -> Self {
        let dir = data_dir();
        let lock = Arc::new(DataLock::acquire(dir.path(), "keeperd test").unwrap());
        let launcher = Arc::new(TestLauncher::default());
        let server = Server::start_daemon(
            Arc::clone(&lock),
            Arc::clone(&launcher) as Arc<dyn Launcher>,
            None,
            limits,
            hooks,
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

/// Companion E04 S4: an `open_window` that a connection of the catalogue has
/// already sent when the switch goes off opens nothing, though its connection
/// is still being ended: the reader meets the frame in the very read that saw
/// the switch move. Off and on again is a move too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_sent_before_the_switch_moved_opens_nothing_after_it() {
    for (back_on, reason) in [(false, "switched_off"), (true, "switched_on")] {
        let switch = Arc::new(std::sync::OnceLock::<keeper_wire::Switch>::new());
        let moved = Arc::clone(&switch);
        let again: Arc<dyn Dispatch> = Arc::new(FixtureDispatch(Fixture::new(1)));
        let daemon = Daemon::start_with(
            limits(),
            Hooks {
                // On the reader, between the frame before and `open_window`.
                before_attach: Some(Arc::new(move || {
                    let switch = moved.get().expect("the listener's switch");
                    switch.serve_launcher();
                    if back_on {
                        switch.serve_catalogue(Arc::clone(&again));
                    }
                })),
                ..Hooks::default()
            },
        );
        assert!(switch.set(daemon.server().switch()).is_ok());
        daemon.server().serve_catalogue(daemon.catalogue());
        let (mut raw, _) = daemon.connect().await;
        let (stream, open) = (id(), id());
        let both = format!(
            "{}\n{}\n",
            json!({"type": "watch", "call_id": stream, "operation": "fx.stream_held", "input": {}}),
            json!({"type": "open_window", "call_id": open, "link": "keeper://view/journey"}),
        );
        raw.send_bytes(both.as_bytes()).await;
        let mut frames = Vec::new();
        let refused = raw.terminal(&open, &mut frames).await;
        assert_eq!(refused["error"]["code"], "UNAVAILABLE", "{refused}");
        assert_eq!(refused["error"]["reason"], reason, "{refused}");
        assert_eq!(*daemon.launcher.opened.lock().unwrap(), []);
    }
}

/// Companion E04 S4: the listener's mode follows the setting a little later, so
/// an opening asks the setting itself. Off, or off and on again, since this
/// connection of the catalogue began: nothing opens and the connection ends,
/// while the mode still says what it did. A connection that began since opens,
/// and one of the launcher alone has no switch to ask.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_opening_asks_the_setting_and_not_the_mode_that_follows_it() {
    let daemon = Daemon::start(keeper_wire::Limits {
        window_opens: 9,
        ..limits()
    });
    let open = || json!({"type": "open_window", "call_id": id()});
    let set = |now| *daemon.launcher.switch.lock().unwrap() = now;
    let opened = || std::mem::take(&mut *daemon.launcher.opened.lock().unwrap()).len();
    set(None);
    let (mut launcher, _) = daemon.connect().await;
    let answer = ask(&mut launcher, open()).await;
    assert_eq!(answer["output"]["window"], "focused", "{answer}");
    assert_eq!(opened(), 1);
    daemon.server().serve_catalogue(daemon.catalogue());
    for (now, reason) in [(None, "switched_off"), (Some(7), "switched_on")] {
        set(Some(3));
        let (mut raw, _) = daemon.connect().await;
        assert_eq!(ask(&mut raw, open()).await["output"]["window"], "focused");
        assert_eq!(opened(), 1);
        set(now);
        let refused = ask(&mut raw, open()).await;
        assert_eq!(refused["error"]["code"], "UNAVAILABLE", "{refused}");
        assert_eq!(refused["error"]["reason"], reason, "{refused}");
        let close = raw.until_closed().await.pop().expect("a close frame");
        assert_eq!(close["type"], "close", "{close}");
        assert_eq!(close["error"]["reason"], reason, "{close}");
        assert_eq!(opened(), 0);
        assert!(daemon.server().switch().serves_catalogue());
    }
    let (mut since, _) = daemon.connect().await;
    assert_eq!(ask(&mut since, open()).await["output"]["window"], "focused");
}

/// Companion E04 S4: one program brings keeper's window forward three times
/// at once and then once a second, over however many connections; the refusal
/// says so, may be asked again, and opens nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_program_cannot_keep_bringing_the_window_forward() {
    let daemon = Daemon::start(limits());
    let open = || json!({"type": "open_window", "call_id": id()});
    for _ in 0..3 {
        let (mut raw, _) = daemon.connect().await;
        let answer = ask(&mut raw, open()).await;
        assert_eq!(answer["output"]["window"], "focused", "{answer}");
    }
    let (mut raw, _) = daemon.connect().await;
    let refused = ask(&mut raw, open()).await;
    assert_eq!(refused["error"]["code"], "RESOURCE_EXHAUSTED", "{refused}");
    assert_eq!(refused["error"]["reason"], "window_opens", "{refused}");
    assert_eq!(refused["error"]["retryable"], true, "{refused}");
    assert_eq!(daemon.launcher.opened.lock().unwrap().len(), 3);
    tokio::time::sleep(Duration::from_millis(1_050)).await;
    let answer = ask(&mut raw, open()).await;
    assert_eq!(answer["output"]["window"], "focused", "{answer}");
    let refused = ask(&mut raw, open()).await;
    assert_eq!(refused["error"]["code"], "RESOURCE_EXHAUSTED", "{refused}");
    assert_eq!(daemon.launcher.opened.lock().unwrap().len(), 4);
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

/// A fixture dispatcher whose `watch` of an input `{"gated": true}` stops
/// on the reader, after the drain check and before the stream is entered,
/// until the test lets it go, and then answers a stream that never yields,
/// counting its polls and its drop. Its `call` of an input `{"gated": true}`
/// stops the same way and answers a query whose runs are counted.
struct Gated {
    inner: FixtureDispatch,
    reached: std::sync::mpsc::Sender<()>,
    go: Mutex<std::sync::mpsc::Receiver<()>>,
    dropped: Arc<AtomicUsize>,
    polls: Arc<AtomicUsize>,
    executed: Arc<AtomicUsize>,
}

/// A stream that never yields; its polls and its drop are counted.
struct Pending {
    dropped: Arc<AtomicUsize>,
    polls: Arc<AtomicUsize>,
}

impl futures_core::Stream for Pending {
    type Item = Reply;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Reply>> {
        self.polls.fetch_add(1, Ordering::SeqCst);
        std::task::Poll::Pending
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl Dispatch for Gated {
    fn app_version(&self) -> String {
        self.inner.app_version()
    }
    fn catalogue_digest(&self) -> String {
        self.inner.catalogue_digest()
    }
    fn kind(
        &self,
        door: keeper_runtime_api::Door,
        operation: &str,
    ) -> Option<keeper_runtime_api::Kind> {
        self.inner.kind(door, operation)
    }
    fn call(
        &self,
        door: keeper_runtime_api::Door,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Reply> + Send>> {
        if input["gated"] == true {
            self.reached.send(()).unwrap();
            self.go.lock().unwrap().recv().unwrap();
            let executed = Arc::clone(&self.executed);
            return Box::pin(async move {
                executed.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ran": true}))
            });
        }
        self.inner.call(door, call_id, operation, input)
    }
    fn watch(
        &self,
        door: keeper_runtime_api::Door,
        operation: &str,
        input: Value,
    ) -> keeper_wire::Stream {
        if input["gated"] == true {
            self.reached.send(()).unwrap();
            self.go.lock().unwrap().recv().unwrap();
            return Box::pin(Pending {
                dropped: Arc::clone(&self.dropped),
                polls: Arc::clone(&self.polls),
            });
        }
        self.inner.watch(door, operation, input)
    }
    fn describe(
        &self,
        door: keeper_runtime_api::Door,
        detail: keeper_wire_api::Detail,
    ) -> Vec<keeper_wire_api::OperationEntry> {
        self.inner.describe(door, detail)
    }
}

struct GatedDaemon {
    daemon: Daemon,
    at_gate: Option<std::sync::mpsc::Receiver<()>>,
    go: std::sync::mpsc::Sender<()>,
    dropped: Arc<AtomicUsize>,
    polls: Arc<AtomicUsize>,
    executed: Arc<AtomicUsize>,
}

fn gated_daemon() -> GatedDaemon {
    let daemon = Daemon::start(limits());
    let (reached, at_gate) = std::sync::mpsc::channel();
    let (go, gone) = std::sync::mpsc::channel();
    let dropped = Arc::new(AtomicUsize::new(0));
    let polls = Arc::new(AtomicUsize::new(0));
    let executed = Arc::new(AtomicUsize::new(0));
    daemon.server().serve_catalogue(Arc::new(Gated {
        inner: FixtureDispatch(Arc::clone(&daemon.fixture)),
        reached,
        go: Mutex::new(gone),
        dropped: Arc::clone(&dropped),
        polls: Arc::clone(&polls),
        executed: Arc::clone(&executed),
    }));
    GatedDaemon {
        daemon,
        at_gate: Some(at_gate),
        go,
        dropped,
        polls,
        executed,
    }
}

impl GatedDaemon {
    /// Send a gated `watch` and wait until the reader stopped in it.
    async fn gated_watch(&mut self, raw: &mut Raw) -> String {
        let late = id();
        raw.watch(&late, "fx.stream_held", json!({"gated": true}))
            .await;
        self.wait_at_gate().await;
        late
    }

    /// Send a gated query (`fx.echo`) and wait until the reader stopped in it.
    async fn gated_call(&mut self, raw: &mut Raw) -> String {
        let late = id();
        raw.call(&late, "fx.echo", json!({"gated": true})).await;
        self.wait_at_gate().await;
        late
    }

    async fn wait_at_gate(&mut self) {
        let at_gate = self.at_gate.take().unwrap();
        let at_gate = tokio::task::spawn_blocking(move || {
            at_gate.recv().unwrap();
            at_gate
        })
        .await
        .unwrap();
        self.at_gate = Some(at_gate);
    }
}

/// Review MED 1 (a): a stream whose frame passed the drain check before
/// the drain began, and is entered once the drain closed the connection, is
/// never spawned there: its handler is dropped unpolled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_entered_after_the_connection_ended_is_dropped() {
    let mut gated = gated_daemon();
    let (mut raw, _) = gated.daemon.connect().await;
    let first = id();
    raw.watch(&first, "fx.stream_held", json!({})).await;
    assert_eq!(raw.frame().await.unwrap()["type"], "event");
    let _late = gated.gated_watch(&mut raw).await;
    let drain = tokio::spawn(gated.daemon.server.take().unwrap().drain());
    // The drain ended the first stream; nothing else was in flight, so the
    // connection closed.
    let frames = raw.until_closed().await;
    assert_eq!(frames[0]["error"]["reason"], "stopping", "{frames:?}");
    assert_eq!(frames.last().unwrap()["type"], "close", "{frames:?}");
    gated.go.send(()).unwrap();
    let dropped = Arc::clone(&gated.dropped);
    assert!(
        eventually(Duration::from_secs(5), || dropped.load(Ordering::SeqCst)
            == 1)
        .await,
        "the late stream's handler is dropped"
    );
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("the drain ends")
        .unwrap();
}

/// Review MED 1 (a): entered while the connection drains (a command still
/// in flight), the late stream is answered `stopping` and dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_entered_while_draining_is_refused_stopping() {
    let mut gated = gated_daemon();
    let (mut raw, _) = gated.daemon.connect().await;
    let first = id();
    raw.watch(&first, "fx.stream_held", json!({})).await;
    assert_eq!(raw.frame().await.unwrap()["type"], "event");
    let command = id();
    raw.call(&command, "fx.cmd", json!({})).await;
    let fixture = Arc::clone(&gated.daemon.fixture);
    assert!(
        eventually(Duration::from_secs(5), || {
            fixture.counts.commands_started.load(Ordering::SeqCst) == 1
        })
        .await
    );
    let late = gated.gated_watch(&mut raw).await;
    let drain = tokio::spawn(gated.daemon.server.take().unwrap().drain());
    let end = raw.terminal(&first, &mut Vec::new()).await;
    assert_eq!(end["error"]["reason"], "stopping", "{end}");
    gated.go.send(()).unwrap();
    let refused = raw.terminal(&late, &mut Vec::new()).await;
    assert_eq!(refused["type"], "end", "{refused}");
    assert_eq!(refused["error"]["reason"], "stopping", "{refused}");
    let dropped = Arc::clone(&gated.dropped);
    assert!(
        eventually(Duration::from_secs(5), || dropped.load(Ordering::SeqCst)
            == 1)
        .await,
        "the late stream's handler is dropped"
    );
    assert_eq!(
        gated.polls.load(Ordering::SeqCst),
        0,
        "the late stream was never polled"
    );
    fixture.gate.open();
    let answered = raw.terminal(&command, &mut Vec::new()).await;
    assert!(answered.get("output").is_some(), "{answered}");
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("the drain ends")
        .unwrap();
}

/// Review MED 1 (a): a query whose frame passed the drain check before the
/// drain began, and is entered while the connection drains (a command still
/// in flight), is answered `stopping` and never runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_query_entered_while_draining_is_refused_stopping() {
    let mut gated = gated_daemon();
    let (mut raw, _) = gated.daemon.connect().await;
    let first = id();
    raw.watch(&first, "fx.stream_held", json!({})).await;
    assert_eq!(raw.frame().await.unwrap()["type"], "event");
    let command = id();
    raw.call(&command, "fx.cmd", json!({})).await;
    let fixture = Arc::clone(&gated.daemon.fixture);
    assert!(
        eventually(Duration::from_secs(5), || {
            fixture.counts.commands_started.load(Ordering::SeqCst) == 1
        })
        .await
    );
    let late = gated.gated_call(&mut raw).await;
    let drain = tokio::spawn(gated.daemon.server.take().unwrap().drain());
    // The drain has begun on this connection once the held stream ended.
    let end = raw.terminal(&first, &mut Vec::new()).await;
    assert_eq!(end["error"]["reason"], "stopping", "{end}");
    gated.go.send(()).unwrap();
    let refused = raw.terminal(&late, &mut Vec::new()).await;
    assert_eq!(refused["type"], "reply", "{refused}");
    assert_eq!(refused["error"]["reason"], "stopping", "{refused}");
    fixture.gate.open();
    let answered = raw.terminal(&command, &mut Vec::new()).await;
    assert!(answered.get("output").is_some(), "{answered}");
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("the drain ends")
        .unwrap();
    assert_eq!(
        gated.executed.load(Ordering::SeqCst),
        0,
        "the late query never ran"
    );
}

/// Review MED 1 (b): a drain that decides a stream between its entry and
/// the attachment of its task aborts that task: the handler is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_decided_before_its_task_is_attached_is_aborted() {
    let (reached, at_hook) = std::sync::mpsc::channel::<()>();
    let (go, gone) = std::sync::mpsc::channel::<()>();
    let reached = Mutex::new(reached);
    let gone = Mutex::new(gone);
    let hooks = Hooks {
        // Off the worker, so the stream's task (spawned on it) still runs.
        before_attach: Some(Arc::new(move || {
            tokio::task::block_in_place(|| {
                reached.lock().unwrap().send(()).unwrap();
                gone.lock().unwrap().recv().unwrap();
            });
        })),
        ..Hooks::default()
    };
    let mut daemon = Daemon::start_with(limits(), hooks);
    daemon.server().serve_catalogue(daemon.catalogue());
    let (mut raw, _) = daemon.connect().await;
    let stream = id();
    raw.watch(&stream, "fx.stream_held", json!({})).await;
    tokio::task::spawn_blocking(move || at_hook.recv().unwrap())
        .await
        .unwrap();
    // The task runs before it is attached: its first event, then it waits.
    assert_eq!(raw.frame().await.unwrap()["type"], "event");
    let drain = tokio::spawn(daemon.server.take().unwrap().drain());
    let end = raw.terminal(&stream, &mut Vec::new()).await;
    assert_eq!(end["error"]["reason"], "stopping", "{end}");
    go.send(()).unwrap();
    let fixture = Arc::clone(&daemon.fixture);
    assert!(
        eventually(Duration::from_secs(5), || {
            fixture.counts.drops.load(Ordering::SeqCst) == 1
        })
        .await,
        "the unattached task is aborted"
    );
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("the drain ends")
        .unwrap();
}
