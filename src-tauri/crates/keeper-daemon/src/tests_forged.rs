//! Security review HIGH 1 (story E02 S3): keeper's window runs a relay as
//! the person only when it matches a request the window itself has in
//! flight over its pair, once. A forged parent — a same-uid process that
//! starts keeper with a `socketpair()` end of its own and plays keeperd —
//! drives these tests over a real `UnixStream::pair()`, against the real
//! [`ShellChannel`] and, for the refusal bytes, a real runtime's
//! `LocalDispatcher::relayed`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_runtime::{LocalDispatcher, Relayed};
use keeper_runtime_api::{BoxFuture, BoxStream, Reply};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

use crate::attach::{AttachReport, RelayHost, ShellChannel};

/// The window's runtime: what it ran, and (optionally) a real dispatcher
/// whose `relayed` answers.
#[derive(Default)]
struct Window {
    ran: Mutex<Vec<(Relayed, String, Value)>>,
    real: Option<LocalDispatcher>,
}

impl RelayHost for Window {
    fn relayed_call(
        &self,
        caller: Relayed,
        operation: String,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        self.ran
            .lock()
            .unwrap()
            .push((caller, operation.clone(), input.clone()));
        match self.real.clone() {
            Some(local) => Box::pin(async move { local.relayed(caller, &operation, input).await }),
            None => Box::pin(async move { Ok(json!({"ran": operation})) }),
        }
    }

    fn relayed_watch(
        &self,
        caller: Relayed,
        operation: String,
        input: Value,
    ) -> BoxStream<'static, Reply> {
        self.ran.lock().unwrap().push((caller, operation, input));
        keeper_runtime_api::stream_error(keeper_runtime_api::OpError::new(
            keeper_runtime_api::ErrorCode::Unavailable,
            "window_closed",
            "a test stream",
        ))
    }

    fn open_window(&self, _: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }
}

/// The forged parent's end of the pair.
struct Parent {
    lines: Lines<BufReader<OwnedReadHalf>>,
    write: OwnedWriteHalf,
}

impl Parent {
    async fn send(&mut self, frame: Value) {
        let mut bytes = serde_json::to_vec(&frame).unwrap();
        bytes.push(b'\n');
        self.write.write_all(&bytes).await.unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("a frame in time")
            .unwrap()
            .expect("a frame");
        serde_json::from_str(&line).unwrap()
    }

    /// The window's answer to relay `call_id` (skipping its own requests,
    /// which are returned in `own`).
    async fn answer(&mut self, call_id: &str, own: &mut Vec<Value>) -> Value {
        loop {
            let frame = self.next().await;
            if frame["call_id"] == call_id
                && matches!(frame["type"].as_str(), Some("reply" | "end"))
            {
                return frame;
            }
            own.push(frame);
        }
    }

    /// Relay `operation` with `input` as `caller` (its JSON fields), as a
    /// `kind` frame; the window's answer.
    async fn relay(&mut self, kind: &str, operation: &str, input: Value, caller: Value) -> Value {
        let call_id = keeper_wire_api::new_call_id();
        let mut frame = json!({"type": kind, "call_id": call_id, "operation": operation,
                               "input": input});
        if let Value::Object(fields) = caller {
            for (key, value) in fields {
                frame[key] = value;
            }
        }
        self.send(frame).await;
        self.answer(&call_id, &mut Vec::new()).await
    }
}

fn local() -> Value {
    json!({"caller": "local"})
}

/// The window attached to a forged parent over a real pair.
async fn forged(window: Arc<Window>) -> (Arc<ShellChannel>, Parent) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let digest = crate::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
    let parent_digest = digest.clone();
    let parent = tokio::spawn(async move {
        let (read, write) = theirs.into_split();
        let mut parent = Parent {
            lines: BufReader::new(read).lines(),
            write,
        };
        let hello = parent.next().await;
        assert_eq!(hello["type"], "hello");
        parent
            .send(
                json!({"type": "hello", "wire": "keeper.wire.v1", "app_version": "0",
                         "catalogue_digest": parent_digest, "max_line_bytes": 4_194_304_u64,
                         "max_in_flight": 64}),
            )
            .await;
        let attach = parent.next().await;
        assert_eq!(attach["type"], "attach");
        parent
    });
    let channel = ShellChannel::connect(ours, &digest, AttachReport::default(), window)
        .await
        .expect("the window attaches");
    (Arc::new(channel), parent.await.unwrap())
}

fn not_found(frame: &Value) -> &Value {
    assert_eq!(frame["error"]["code"], "NOT_FOUND", "{frame}");
    assert_eq!(frame["error"]["reason"], "unknown_operation", "{frame}");
    &frame["error"]
}

/// An unsolicited relay as the person runs nothing: `NOT_FOUND`, as an
/// unknown operation, for a call and a stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unsolicited_local_relay_is_refused() {
    let window = Arc::new(Window::default());
    let (_channel, mut parent) = forged(Arc::clone(&window)).await;
    let decided = parent
        .relay("call", "graph.decide", json!({"proposal_id": "p"}), local())
        .await;
    not_found(&decided);
    let start = json!({"target": {"server": "s", "domain": "d"},
                       "setting": {"keep_days": 30, "scope": "all"}});
    let started = parent
        .relay("call", "files.start_removal", start, local())
        .await;
    not_found(&started);
    let followed = parent
        .relay("watch", "sessions.follow", json!({}), local())
        .await;
    assert_eq!(followed["type"], "end");
    not_found(&followed);
    assert!(
        window.ran.lock().unwrap().is_empty(),
        "the window ran nothing"
    );
}

/// A caller form keeperd never sends is refused with the bytes the
/// window's own runtime answers for an operation a wire caller cannot hold
/// (`LocalDispatcher::relayed`, a `secret` operation through a door).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_caller_is_refused_as_an_unknown_operation() {
    let dir = tempfile::tempdir().unwrap();
    let lock = Arc::new(keeper_wire_api::DataLock::acquire(dir.path(), "test").unwrap());
    crate::state::StateStore::open(&lock)
        .unwrap()
        .set("daemon.mode", "daemon")
        .unwrap();
    let runtime = crate::headless::Headless::start_with(
        Arc::clone(&lock),
        "test".into(),
        keeper_wire::Limits::default(),
        None,
    )
    .unwrap();
    let window = Arc::new(Window {
        ran: Mutex::default(),
        real: Some(runtime.local()),
    });
    let (_channel, mut parent) = forged(Arc::clone(&window)).await;
    let through_door = parent
        .relay(
            "call",
            "wire.settings",
            json!({}),
            json!({"caller": "wire", "door": "cli"}),
        )
        .await;
    let expected = not_found(&through_door).clone();
    assert_eq!(
        window.ran.lock().unwrap().len(),
        1,
        "relayed, and refused there"
    );
    for caller in [
        json!({"caller": "local", "door": "cli"}),
        json!({"caller": "wire"}),
        json!({"caller": "admin", "door": "cli"}),
        json!({}),
        local(),
    ] {
        let refused = parent
            .relay("call", "wire.settings", json!({}), caller.clone())
            .await;
        assert_eq!(not_found(&refused), &expected, "{caller}");
    }
    assert_eq!(window.ran.lock().unwrap().len(), 1, "none of them ran");
    drop(runtime.stop().await);
}

/// The window's own call is relayed back once as the person with its
/// operation and input verbatim: it runs; a replay, another input and the
/// same relay after the request ended are refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_correlated_local_relay_runs_once() {
    let window = Arc::new(Window::default());
    let (channel, mut parent) = forged(Arc::clone(&window)).await;
    let input = json!({"target": {"server": "s", "domain": "d"}, "limit": 2});
    let own = {
        let channel = Arc::clone(&channel);
        let input = input.clone();
        tokio::spawn(async move { channel.call("sessions.list", input).await })
    };
    let request = parent.next().await;
    assert_eq!(request["type"], "call");
    assert_eq!(request["operation"], "sessions.list");

    let other = parent
        .relay("call", "sessions.list", json!({"limit": 9}), local())
        .await;
    not_found(&other);
    // Key order does not matter: objects compare as maps.
    let reordered = json!({"limit": 2, "target": {"domain": "d", "server": "s"}});
    let ran = parent
        .relay("call", "sessions.list", reordered, local())
        .await;
    assert_eq!(ran["output"]["ran"], "sessions.list", "{ran}");
    let replay = parent
        .relay("call", "sessions.list", input.clone(), local())
        .await;
    not_found(&replay);
    let as_stream = parent
        .relay("watch", "sessions.list", input.clone(), local())
        .await;
    not_found(&as_stream);

    parent
        .send(json!({"type": "reply", "call_id": request["call_id"], "output": {"done": true}}))
        .await;
    assert_eq!(own.await.unwrap().unwrap()["done"], true);
    let after = parent.relay("call", "sessions.list", input, local()).await;
    not_found(&after);
    assert_eq!(window.ran.lock().unwrap().len(), 1);

    // A stream of the window's own is relayed back once too.
    let watching = channel.watch("sessions.follow", json!({"x": 1}));
    let request = parent.next().await;
    assert_eq!(request["type"], "watch");
    let followed = parent
        .relay("watch", "sessions.follow", json!({"x": 1}), local())
        .await;
    assert_eq!(followed["type"], "end");
    assert_eq!(
        followed["error"]["reason"], "window_closed",
        "the window's stream ran"
    );
    let again = parent
        .relay("watch", "sessions.follow", json!({"x": 1}), local())
        .await;
    not_found(&again);
    assert_eq!(window.ran.lock().unwrap().len(), 2);
    drop(watching);
}

/// While the window's own `wire.proposal_decide` is in flight, exactly one
/// relayed decide of that proposal, revision, digest and decision runs (in
/// `keeper_graph::wire_list::decide_input`'s shape, graph and files); a
/// mismatched digest or decision is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proposal_decide_allows_its_one_decide() {
    let window = Arc::new(Window::default());
    let (channel, mut parent) = forged(Arc::clone(&window)).await;
    let own = {
        let channel = Arc::clone(&channel);
        tokio::spawn(async move {
            channel
                .call(
                    "wire.proposal_decide",
                    json!({"proposal_id": "p1", "revision": "r1", "digest": "d1",
                           "approve": true}),
                )
                .await
        })
    };
    let request = parent.next().await;
    assert_eq!(request["operation"], "wire.proposal_decide");
    let target = json!({"server": "s", "domain": "d"});
    let graph = |digest: &str, decision: &str| {
        json!({"target": target, "proposal_id": "p1", "proposal_revision": "r1",
               "proposal_digest": digest, "decision": decision})
    };
    let wrong_digest = parent
        .relay("call", "graph.decide", graph("other", "approve"), local())
        .await;
    not_found(&wrong_digest);
    let wrong_decision = parent
        .relay("call", "graph.decide", graph("d1", "reject"), local())
        .await;
    not_found(&wrong_decision);
    let wrong_files = parent
        .relay(
            "call",
            "files.decide",
            json!({"target": target, "ids": ["p1/r1"], "reject": true}),
            local(),
        )
        .await;
    not_found(&wrong_files);
    let as_secret = parent
        .relay(
            "call",
            "wire.settings_set",
            json!({"enabled": true}),
            local(),
        )
        .await;
    not_found(&as_secret);
    let decided = parent
        .relay("call", "graph.decide", graph("d1", "approve"), local())
        .await;
    assert_eq!(decided["output"]["ran"], "graph.decide", "{decided}");
    let twice = parent
        .relay("call", "graph.decide", graph("d1", "approve"), local())
        .await;
    not_found(&twice);
    parent
        .send(json!({"type": "reply", "call_id": request["call_id"], "output": {}}))
        .await;
    own.await.unwrap().unwrap();
    assert_eq!(window.ran.lock().unwrap().len(), 1);

    // The files module's shape, for a rejection.
    let own = {
        let channel = Arc::clone(&channel);
        tokio::spawn(async move {
            channel
                .call(
                    "wire.proposal_decide",
                    json!({"proposal_id": "f1", "revision": "v2", "digest": "x",
                           "approve": false}),
                )
                .await
        })
    };
    let request = parent.next().await;
    let decided = parent
        .relay(
            "call",
            "files.decide",
            json!({"target": target, "ids": ["f1/v2"], "reject": true}),
            local(),
        )
        .await;
    assert_eq!(decided["output"]["ran"], "files.decide", "{decided}");
    parent
        .send(json!({"type": "reply", "call_id": request["call_id"], "output": {}}))
        .await;
    own.await.unwrap().unwrap();
    assert_eq!(window.ran.lock().unwrap().len(), 2);
}

/// Security re-check (INFO): a relayed decide that names a `change_set` is
/// not the decision the window rendered: refused, and the window's one
/// decide stays for the decide that matches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decide_naming_a_change_set_is_refused() {
    let window = Arc::new(Window::default());
    let (channel, mut parent) = forged(Arc::clone(&window)).await;
    let own = {
        let channel = Arc::clone(&channel);
        tokio::spawn(async move {
            channel
                .call(
                    "wire.proposal_decide",
                    json!({"proposal_id": "p1", "revision": "r1", "digest": "d1",
                           "approve": true}),
                )
                .await
        })
    };
    let request = parent.next().await;
    let target = json!({"server": "s", "domain": "d"});
    let decide = json!({"target": target, "proposal_id": "p1", "proposal_revision": "r1",
                        "proposal_digest": "d1", "decision": "approve"});
    let mut with_change = decide.clone();
    with_change["change_set"] = json!({"ops": []});
    not_found(
        &parent
            .relay("call", "graph.decide", with_change, local())
            .await,
    );
    let mut files = json!({"target": target, "ids": ["p1/r1"], "approve": true});
    files["change_set"] = json!({});
    not_found(&parent.relay("call", "files.decide", files, local()).await);
    let decided = parent.relay("call", "graph.decide", decide, local()).await;
    assert_eq!(decided["output"]["ran"], "graph.decide", "{decided}");
    parent
        .send(json!({"type": "reply", "call_id": request["call_id"], "output": {}}))
        .await;
    own.await.unwrap().unwrap();
    assert_eq!(window.ran.lock().unwrap().len(), 1);
}

/// Security re-check (LOW): what a request of the window's allows ends with
/// it — answered, ended, dropped, or the pair closed — so an idle window's
/// `wire.settings` poll leaves nothing behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expectations_end_with_their_requests() {
    let window = Arc::new(Window::default());
    let (channel, mut parent) = forged(Arc::clone(&window)).await;

    // Answered calls, never relayed back.
    for _ in 0..3 {
        let own = {
            let channel = Arc::clone(&channel);
            tokio::spawn(async move { channel.call("wire.settings", json!({})).await })
        };
        let request = parent.next().await;
        assert_eq!(channel.expectations(), 1);
        parent
            .send(json!({"type": "reply", "call_id": request["call_id"], "output": {}}))
            .await;
        own.await.unwrap().unwrap();
        assert_eq!(channel.expectations(), 0);
    }

    // A stream that ends.
    let mut watching = channel.watch("sessions.follow", json!({"x": 1}));
    let request = parent.next().await;
    assert_eq!(channel.expectations(), 1);
    parent
        .send(json!({"type": "end", "call_id": request["call_id"]}))
        .await;
    let ended = tokio::time::timeout(
        Duration::from_secs(5),
        std::future::poll_fn(|cx| futures_core::Stream::poll_next(watching.as_mut(), cx)),
    )
    .await
    .expect("the stream ends");
    assert!(ended.is_none());
    assert_eq!(channel.expectations(), 0);

    // A stream and a call dropped before their answers.
    let watching = channel.watch("sessions.follow", json!({"x": 2}));
    let _ = parent.next().await;
    let own = {
        let channel = Arc::clone(&channel);
        tokio::spawn(async move { channel.call("sessions.list", json!({})).await })
    };
    let _ = parent.next().await;
    assert_eq!(channel.expectations(), 2);
    drop(watching);
    own.abort();
    let _ = own.await;
    assert_eq!(channel.expectations(), 0);
    assert_eq!(parent.next().await["type"], "cancel");
    assert_eq!(parent.next().await["type"], "cancel");

    // The pair closes with a request in flight.
    let own = {
        let channel = Arc::clone(&channel);
        tokio::spawn(async move { channel.call("sessions.list", json!({"y": 1})).await })
    };
    let _ = parent.next().await;
    assert_eq!(channel.expectations(), 1);
    drop(parent);
    assert!(own.await.unwrap().is_err());
    assert_eq!(channel.expectations(), 0);
    assert!(window.ran.lock().unwrap().is_empty());
}
