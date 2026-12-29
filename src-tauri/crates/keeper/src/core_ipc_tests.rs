//! `core_ipc`'s tests: the inner functions over a real runtime (and, on macOS
//! and Linux, a real A2UI store), the watch registry, the frames and the
//! `core.call` line.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_runtime::{AppInfo, LocalDispatcher, Runtime};
use keeper_runtime_api::{ErrorCode, Module, OpError};
use serde_json::json;

use super::{
    admit, admit_main, call, describe, forward, hosted, is_core_window, is_main_window, named,
    open, CoreError, CoreFrame, Watches,
};

fn info() -> AppInfo {
    keeper_daemon::info("test".to_owned(), Vec::new(), Vec::new())
}

/// The start's composition on a phone: `app` and `files`.
fn embedded() -> LocalDispatcher {
    let modules: Vec<Arc<dyn Module>> = vec![
        keeper_runtime::app_module(),
        Arc::new(keeper_files::module::FilesModule::new(Vec::new())),
    ];
    Runtime::build(info(), modules)
        .expect("the composition starts")
        .1
}

/// `CoreError`'s serde form is what the webview's `isCoreError` and
/// `invoke` gate on (`A2uiCallError`'s shape).
#[test]
fn a_core_error_serializes_as_the_webview_reads_it() {
    let error = CoreError::from(&OpError::new(
        ErrorCode::NotFound,
        "a2ui_unknown_surface",
        "x",
    ));
    assert_eq!(
        serde_json::to_value(error).expect("serialize"),
        json!({"code": "NOT_FOUND", "reason": "a2ui_unknown_surface", "message": "x", "retryable": false})
    );
}

/// E01-REQ-05: the frames mirror `keeper.wire.v1`'s `event` and `end`.
#[test]
fn frames_mirror_the_wire_envelope() {
    assert_eq!(
        serde_json::to_value(CoreFrame::Event {
            seq: 1,
            output: json!({"a": 1})
        })
        .expect("serialize"),
        json!({"type": "event", "seq": 1, "output": {"a": 1}})
    );
    assert_eq!(
        serde_json::to_value(CoreFrame::End { error: None }).expect("serialize"),
        json!({"type": "end"})
    );
    let failed = CoreFrame::End {
        error: Some(CoreError::from(&OpError::new(
            ErrorCode::ResourceExhausted,
            "fell_behind",
            "x",
        ))),
    };
    assert_eq!(
        serde_json::to_value(failed).expect("serialize")["error"]["reason"],
        "fell_behind"
    );
}

/// E01-REQ-04: `app.version` answers through the call as it answers.
#[tokio::test]
async fn a_call_answers_as_the_operation_does() {
    let local = embedded();
    let answer = call(&local, "app.version", json!({}))
        .await
        .expect("app.version");
    assert_eq!(answer["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(answer["build"], "test");
    assert!(answer["snapshot_digest"].is_string());
    assert!(answer["module_digests"].is_object());
}

/// E01-REQ-04: an id the live catalogue does not list is refused with
/// keeper's sentence, and nothing reaches the dispatcher.
#[tokio::test]
async fn an_unknown_operation_is_refused_and_not_dispatched() {
    let local = embedded();
    let before = local.dispatches();
    for operation in ["nope.nothing", "", "app", "APP.version"] {
        let refused = call(&local, operation, json!({}))
            .await
            .expect_err("unknown");
        assert_eq!(
            refused,
            CoreError {
                code: "NOT_FOUND".to_owned(),
                reason: "unknown_operation".to_owned(),
                message: "no such operation, domain or entity".to_owned(),
                retryable: false,
            },
            "{operation}"
        );
    }
    let watched = open(&local, "nope.nothing", json!({})).err();
    assert_eq!(
        watched.map(|e| e.reason),
        Some("unknown_operation".to_owned())
    );
    assert_eq!(local.dispatches(), before);
}

/// E01-REQ-05: a watch of an operation that is not a stream is refused
/// `INVALID_ARGUMENT`, and nothing is dispatched.
#[tokio::test]
async fn a_watch_of_a_call_is_refused() {
    let local = embedded();
    let before = local.dispatches();
    let refused = open(&local, "app.version", json!({}))
        .err()
        .expect("refused");
    assert_eq!(refused.code, "INVALID_ARGUMENT");
    assert_eq!(local.dispatches(), before);
}

/// E01-REQ-06: the description is the live runtime's: its version, the
/// per-module SHA-256 digests of `catalogue/modules/*.json`, their folded
/// digest, and every listed operation.
#[tokio::test]
async fn describe_lists_the_live_catalogue() {
    use sha2::Digest as _;
    let local = embedded();
    let described = describe(&local).await.expect("described");
    assert_eq!(described.app_version, env!("CARGO_PKG_VERSION"));
    let modules_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../catalogue/modules");
    let mut expected_digests = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(&modules_dir).expect("catalogue/modules") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let module = path
                .file_stem()
                .and_then(|s| s.to_str())
                .expect("utf8 module name")
                .to_owned();
            let bytes = std::fs::read(&path).expect("module snapshot");
            expected_digests.insert(module, format!("{:x}", sha2::Sha256::digest(&bytes)));
        }
    }
    assert_eq!(described.module_digests, expected_digests);
    assert_eq!(
        described.catalogue_digest,
        keeper_daemon::fold_module_digests(&expected_digests)
    );
    let ids: Vec<&str> = described
        .operations
        .iter()
        .map(|op| op.id.as_str())
        .collect();
    let listed: Vec<&str> = local
        .runtime()
        .catalogue()
        .into_iter()
        .map(|spec| spec.id)
        .collect();
    assert_eq!(ids, listed);
    let version = described
        .operations
        .iter()
        .find(|op| op.id == "app.version")
        .expect("app.version is listed");
    assert_eq!(version.kind, "query");
    assert_eq!(version.effect, "read");
    assert!(version.output_schema["properties"]["snapshot_digest"].is_object());
    assert!(version.output_schema["properties"]["module_digests"].is_object());
    let wire = serde_json::to_value(&described).expect("serialize");
    assert!(
        wire["appVersion"].is_string()
            && wire["catalogueDigest"].is_string()
            && wire["moduleDigests"].is_object()
    );
    assert!(wire["operations"][0]["inputSchema"].is_object());
}

/// E01-REQ-09: the module map, as the manifest names it (story E05 S1:
/// `notes` alone is the window's).
#[test]
fn hosted_names_the_shell_hosted_modules() {
    for shell in ["notes.read", "notes.list"] {
        assert_eq!(hosted(shell), "shell", "{shell}");
    }
    for daemon in [
        "sessions.follow",
        "agents.list",
        "hq.status",
        "app.version",
        "a2ui.state_watch",
        "graph.river",
        "files.list",
        "nope",
    ] {
        assert_eq!(hosted(daemon), "daemon", "{daemon}");
    }
}

/// E01-REQ-05: each item is an event frame counting from 1; the stream's
/// end is one end frame, after which nothing is sent.
#[tokio::test]
async fn forward_sends_events_then_the_end() {
    let items: Vec<keeper_runtime_api::Reply> = vec![Ok(json!(1)), Ok(json!(2))];
    let stream: keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply> =
        Box::pin(Items(items.into_iter()));
    let mut sent = Vec::new();
    forward(stream, |frame| {
        sent.push(serde_json::to_value(frame).expect("serialize"));
        true
    })
    .await;
    assert_eq!(
        sent,
        [
            json!({"type": "event", "seq": 1, "output": 1}),
            json!({"type": "event", "seq": 2, "output": 2}),
            json!({"type": "end"}),
        ]
    );
}

/// E01-REQ-05: a stream that ends with an error sends one end frame
/// carrying it, and the forwarder stops there.
#[tokio::test]
async fn a_failed_stream_ends_with_its_error() {
    let items: Vec<keeper_runtime_api::Reply> = vec![
        Ok(json!(1)),
        Err(OpError::new(
            ErrorCode::ResourceExhausted,
            "fell_behind",
            "x",
        )),
        Ok(json!(2)),
    ];
    let mut sent = Vec::new();
    forward(Box::pin(Items(items.into_iter())), |frame| {
        sent.push(frame);
        true
    })
    .await;
    assert_eq!(sent.len(), 2);
    match &sent[1] {
        CoreFrame::End { error: Some(error) } => {
            assert_eq!(error.code, "RESOURCE_EXHAUSTED");
            assert_eq!(error.reason, "fell_behind");
        }
        other => panic!("not an end with an error: {other:?}"),
    }
}

/// A send that fails (the webview went away) stops the forwarder.
#[tokio::test]
async fn a_failed_send_stops_the_forwarder() {
    let items: Vec<keeper_runtime_api::Reply> = vec![Ok(json!(1)), Ok(json!(2))];
    let mut sends = 0;
    forward(Box::pin(Items(items.into_iter())), |_| {
        sends += 1;
        false
    })
    .await;
    assert_eq!(sends, 1);
}

/// A stream over a list of items.
struct Items(std::vec::IntoIter<keeper_runtime_api::Reply>);

impl futures_core::Stream for Items {
    type Item = keeper_runtime_api::Reply;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(self.0.next())
    }
}

/// A watch task that never ends by itself, and a probe telling whether it
/// was aborted.
fn pending() -> (tokio::task::JoinHandle<()>, tokio::task::AbortHandle) {
    let task = tokio::spawn(std::future::pending::<()>());
    let abort = task.abort_handle();
    (task, abort)
}

async fn ended(task: tokio::task::JoinHandle<()>) -> bool {
    tokio::time::timeout(Duration::from_millis(100), task)
        .await
        .is_ok_and(|done| done.is_err_and(|e| e.is_cancelled()))
}

/// E01-REQ-05: `core_cancel` aborts the watch's task within 100 ms; an
/// unknown id is a no-op, and so is another webview's cancel of it
/// (Review (Neon, c2199e03) MED 2).
#[tokio::test]
async fn cancel_ends_the_watch() {
    let watches = Watches::new();
    let (task, abort) = pending();
    watches.enter("main", "doc-1");
    let id = watches.start("main", "doc-1", |_| abort).expect("started");
    watches.cancel(id + 100, "main");
    assert_eq!(watches.running(), 1);
    watches.cancel(id, "voice");
    assert_eq!(watches.running(), 1, "another webview cancels nothing");
    watches.cancel(id, "main");
    assert!(ended(task).await, "aborted within 100 ms");
    assert_eq!(watches.running(), 0);
    watches.cancel(id, "main");
}

/// Review (Neon, c2199e03) MED 3: a destroyed webview's watches end with it
/// and its pages are forgotten, so a `core_watch` of it that entered before
/// and starts after spawns nothing; another webview's watch runs on.
#[tokio::test]
async fn a_closed_webview_ends_its_watches_and_starts_none_later() {
    let watches = Watches::new();
    let (main, main_abort) = pending();
    let (other, other_abort) = pending();
    watches.enter("main", "doc-1");
    watches
        .start("main", "doc-1", |_| main_abort)
        .expect("started");
    watches.enter("view-1", "doc-9");
    watches
        .start("view-1", "doc-9", |_| other_abort)
        .expect("started");
    // A second watch of the page entered and is still waiting when it closes.
    watches.enter("main", "doc-1");
    watches.close("main");
    assert!(ended(main).await, "its watch ends with the window");
    assert!(!watches.is_current("main", "doc-1"));
    assert_eq!(
        watches.start("main", "doc-1", |_| unreachable!()),
        None,
        "no zombie after the window is gone"
    );
    assert!(!other.is_finished());
    assert_eq!(watches.running(), 1);
    other.abort();
}

/// A page replaced while its `core_watch` waited is no longer current, so
/// that call opens no stream (Review (Neon, c2199e03) LOW 4).
#[test]
fn a_page_replaced_while_waiting_is_not_current() {
    let watches = Watches::new();
    watches.enter("main", "doc-old");
    assert!(watches.is_current("main", "doc-old"));
    watches.enter("main", "doc-new");
    assert!(!watches.is_current("main", "doc-old"));
    assert!(watches.is_current("main", "doc-new"));
    assert!(!watches.is_current("print-1", "doc-new"), "another webview");
}

/// Review (Neon, 01712b30) MED: an operation that reads a binding waits for
/// the first one even when the start's list already holds it (`app.domains`
/// answers an empty list there); the A2UI store's operations and the
/// binary's own facts never wait; once the wait settles nothing does.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn an_operation_reading_a_binding_waits_for_the_first_one() {
    let core = Arc::new(
        keeper_daemon::Core::start(keeper_daemon::Start {
            build: "test".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: None,
            state: None,
            companion: None,
        })
        .expect("the start's list"),
    );
    assert!(
        super::spec(&core.local(), "app.domains").is_some(),
        "present at the start"
    );
    let waiting = tokio::spawn({
        let core = Arc::clone(&core);
        async move {
            super::wait_for_binding(&core, "app.domains", Duration::from_secs(10)).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "app.domains waits for the binding");
    // Review (Neon, d7028d4b) MED: the capabilities list names the bound
    // modules' operations, so it waits too.
    assert!(
        tokio::time::timeout(
            Duration::from_millis(200),
            super::wait_for_binding(&core, "app.capabilities", Duration::from_secs(10)),
        )
        .await
        .is_err(),
        "app.capabilities waits for the binding"
    );
    for free in ["a2ui.state_get", "a2ui.state_watch", "app.version"] {
        tokio::time::timeout(
            Duration::from_millis(100),
            super::wait_for_binding(&core, free, Duration::from_secs(10)),
        )
        .await
        .unwrap_or_else(|_| panic!("{free} does not wait"));
    }
    core.no_binding();
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the settled wait ends")
        .expect("no panic");
    tokio::time::timeout(
        Duration::from_millis(100),
        super::wait_for_binding(&core, "graph.river", Duration::from_secs(10)),
    )
    .await
    .expect("after the wait settled, nothing waits");
}

/// E02-REQ-03: in embedded mode, every `companion.*` operation other than
/// `companion.keep` is binding-free and succeeds in < 50 ms while `Core` is
/// still unbound (simulating a 10 s `DaemonHq` startup stall), whereas
/// `companion.keep` waits for `Core::bound`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn companion_operations_other_than_keep_do_not_wait_for_binding() {
    use std::sync::OnceLock;
    use std::time::Instant;

    use keeper_daemon::state::StateStore;
    use keeper_daemon::{HostState, StateSlot};
    use keeper_ports::companion::ThreadRecord;
    use keeper_testkit::companion::{FakeCompanionServer, Script};
    use keeper_wire_api::DataLock;

    for free in [
        "companion.status",
        "companion.threads",
        "companion.next",
        "companion.window",
        "companion.window_sign_in",
        "companion.organize",
        "companion.connect",
        "companion.disconnect",
        "companion.other_machines",
        "companion.save",
        "companion.settings",
        "companion.transcript",
        "companion.workflows",
        "companion.neighbours",
        "companion.about_node",
    ] {
        assert!(super::binding_free(free), "{free} should be binding-free");
    }
    assert!(
        !super::binding_free("companion.keep"),
        "companion.keep must wait for bound drives"
    );

    let dir = tempfile::tempdir().expect("dir");
    let lock = DataLock::acquire(dir.path(), "embedded companion test").expect("lock");
    let store = Arc::new(StateStore::open(&lock).expect("store"));
    store
        .set(keeper_daemon::state::COMPANION_ENABLED, "1")
        .expect("enabled");
    let slot = StateSlot {
        store: Box::leak(Box::new(OnceLock::new())),
        host: HostState::Embedded,
    };
    assert!(slot.store.set(store).is_ok());

    let server = FakeCompanionServer::new(Script {
        threads: vec![ThreadRecord {
            id: "t-embed-1".to_owned(),
            project_id: "p1".to_owned(),
            title: "Embedded chat".to_owned(),
            ..ThreadRecord::default()
        }],
        ..Script::connected()
    });
    let core = Arc::new(
        keeper_daemon::Core::start(keeper_daemon::Start {
            build: "test".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: None,
            state: Some(slot),
            companion: Some(Arc::new(server.clone())),
        })
        .expect("core starts"),
    );
    let (quit, watching) = tokio::sync::watch::channel(false);
    let following = tokio::spawn(Arc::clone(&core).follow_companion(watching));
    // Wait until the follower loads the snapshot while `core` is still unbound.
    tokio::time::timeout(Duration::from_secs(5), server.called("snapshot", 1))
        .await
        .expect("follower fetched snapshot before binding");
    // Give `index::run` a moment to install the snapshot into `Listing`.
    let mut ready = false;
    for _ in 0..100 {
        if call(
            &core.local(),
            "companion.threads",
            json!({"shelf": "active"}),
        )
        .await
        .is_ok()
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(ready, "companion.threads became ready while unbound");

    let wait = Duration::from_secs(10);

    // `companion.status`, `companion.threads`, and `companion.window` all pass
    // `wait_for_binding` and succeed in < 50 ms while `core` is unbound.
    for (op, input) in [
        ("companion.status", json!({})),
        ("companion.threads", json!({"shelf": "active"})),
        ("companion.window", json!({"threadId": "t-embed-1"})),
    ] {
        let started = Instant::now();
        super::wait_for_binding(&core, op, wait).await;
        let answer = call(&core.local(), op, input)
            .await
            .unwrap_or_else(|e| panic!("{op} failed: {e:?}"));
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "{op} waited {:?}: {answer}",
            started.elapsed()
        );
    }

    // `companion.keep` waits on `core.bound`.
    let keep_wait = tokio::spawn({
        let core = Arc::clone(&core);
        async move {
            super::wait_for_binding(&core, "companion.keep", wait).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !keep_wait.is_finished(),
        "companion.keep must wait for Core::bound"
    );

    core.no_binding();
    tokio::time::timeout(Duration::from_secs(2), keep_wait)
        .await
        .expect("companion.keep unblocked after binding")
        .expect("no panic");

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("follower stopped")
        .expect("no panic");
}

/// E02-REQ-03 (review fix): in embedded mode, `core_ipc::ready` waits for
/// `wire::STATE` (`wire/state.db`) to open before dispatching `companion.*` so
/// early calls do not falsely read `StateSwitch::on() == false` (`Off`), while
/// still NOT waiting on `Core::bound` (except for `companion.keep`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_companion_waits_for_state_store_without_waiting_for_binding() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Instant;

    use keeper_daemon::state::StateStore;
    use keeper_daemon::HostState;
    use keeper_testkit::companion::{FakeCompanionServer, Script};
    use keeper_wire_api::DataLock;

    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    // Pre-seed `wire/state.db` on disk with `companion.enabled = 1`, then drop
    // the temporary lock so `wire::open_state` opens it asynchronously later.
    {
        let seed_lock = DataLock::acquire(dir.path(), "seed state test").expect("seed lock");
        let seed_store = StateStore::open(&seed_lock).expect("seed store");
        seed_store
            .set(keeper_daemon::state::COMPANION_ENABLED, "1")
            .expect("companion enabled");
    }

    let server = FakeCompanionServer::new(Script::connected());
    let core = Arc::new(
        keeper_daemon::Core::start(keeper_daemon::Start {
            build: "test".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: None,
            state: Some(crate::wire::state_slot(HostState::Embedded)),
            companion: Some(Arc::new(server)),
        })
        .expect("core starts"),
    );
    assert!(
        !core.state_ready(),
        "wire::STATE starts empty before open_state runs"
    );
    crate::shell_registry::serve_for_test(Arc::clone(&core));

    // Spawn early `companion.status` and `companion.window` before `open_state`.
    let status_ready = tokio::spawn(super::ready("companion.status"));
    let window_ready = tokio::spawn(super::ready("companion.window"));

    // Unrelated binding-free op (`app.version`) does not wait for `wire::STATE`.
    tokio::time::timeout(Duration::from_millis(100), super::ready("app.version"))
        .await
        .expect("app.version does not wait for state store")
        .expect("embedded transport");

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !status_ready.is_finished(),
        "companion.status must wait for wire::STATE to open instead of returning Off"
    );
    assert!(
        !window_ready.is_finished(),
        "companion.window must wait for wire::STATE to open instead of returning Off"
    );

    // Now open `wire/state.db` while `core` remains UNBOUND (simulating a
    // stalled `DaemonHq` startup).
    let lock = Arc::new(DataLock::acquire(dir.path(), "open state test").expect("lock"));
    crate::wire::open_state(lock).await;
    assert!(core.state_ready(), "wire::STATE is now open");

    let settled = Instant::now();
    let super::Transport::Embedded(status_local) =
        tokio::time::timeout(Duration::from_millis(200), status_ready)
            .await
            .expect("companion.status ready immediately after open_state")
            .expect("no panic")
            .expect("embedded transport")
    else {
        panic!("expected embedded transport");
    };
    let super::Transport::Embedded(window_local) =
        tokio::time::timeout(Duration::from_millis(200), window_ready)
            .await
            .expect("companion.window ready immediately after open_state")
            .expect("no panic")
            .expect("embedded transport")
    else {
        panic!("expected embedded transport");
    };
    let status = call(&status_local, "companion.status", json!({}))
        .await
        .expect("companion.status succeeded");
    assert_eq!(status["enabled"], true, "{status}");
    assert_eq!(status["connected"], true, "{status}");
    let window = call(&window_local, "companion.window", json!({}))
        .await
        .expect("companion.window succeeded");
    assert!(window["url"].is_string(), "{window}");
    assert!(
        settled.elapsed() < Duration::from_millis(50),
        "embedded companion calls after open_state took {:?}",
        settled.elapsed()
    );

    // `companion.keep` STILL waits on `Core::bound` even after `wire::STATE` is open.
    let keep_ready = tokio::spawn(super::ready("companion.keep"));
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !keep_ready.is_finished(),
        "companion.keep must still wait for Core::bound"
    );
    core.no_binding();
    tokio::time::timeout(Duration::from_secs(2), keep_ready)
        .await
        .expect("companion.keep ready once binding settles")
        .expect("no panic")
        .expect("embedded transport");
}

/// Review (Neon, c2199e03) MED 3: a watch with no page named is refused.
#[test]
fn a_watch_names_its_page() {
    let refused = named("").expect_err("empty");
    assert_eq!(refused.code, "INVALID_ARGUMENT");
    assert!(named("doc-1").is_ok());
}

/// Review (Neon, c2199e03) MED 2: only keeper's app window reaches the
/// Core API as the person; print, voice and quick-capture windows are
/// refused before anything is dispatched.
#[test]
fn only_the_app_window_reaches_the_core_api() {
    assert!(admit("main").is_ok());
    for label in [
        "print-0a1b",
        "voice",
        "quick-capture",
        "quick-capture-2",
        "",
        "Main",
    ] {
        let refused = admit(label).expect_err(label);
        assert_eq!(refused.code, "REFUSED", "{label}");
        assert_eq!(refused.reason, "core_window_refused", "{label}");
        assert!(!refused.retryable);
    }
}

/// Journey E02 S4: a node's own window reaches the Core API as the person,
/// by its label's predicate; a label that only looks like one does not, and
/// only `main` passes the main-only check (`link_listen`, the registry
/// follower).
#[test]
fn a_journey_window_reaches_the_core_api_but_is_not_main() {
    let journey =
        crate::journey_window::journey_label(&keeper_link_api::node_link("tgdrive", "n-journal"));
    assert!(admit(&journey).is_ok());
    assert!(is_core_window(&journey));
    assert!(!is_main_window(&journey));
    let refused = admit_main(&journey).expect_err("main only");
    assert_eq!(refused.code, "REFUSED");
    assert_eq!(refused.reason, "core_window_refused");
    assert!(admit_main("main").is_ok());
    for label in [
        "journey-",
        "journey-XYZ",
        "journey-0123456789ABCDEF",
        "print-journey-0123456789abcdef",
        "quick-capture-0123456789abcdef",
        "voice",
    ] {
        assert_eq!(
            admit(label).expect_err(label).reason,
            "core_window_refused",
            "{label}"
        );
        assert!(admit_main(label).is_err(), "{label}");
    }
}

/// E01-REQ-05: a watch from a new document of a webview aborts that
/// webview's watches from older documents, never its own document's nor
/// another webview's.
#[tokio::test]
async fn a_reloaded_document_ends_its_webviews_older_watches() {
    let watches = Watches::new();
    let (old, old_abort) = pending();
    let (same, same_abort) = pending();
    let (other, other_abort) = pending();
    watches.enter("main", "doc-1");
    watches.start("main", "doc-1", |_| old_abort);
    watches.enter("capture", "doc-9");
    watches.start("capture", "doc-9", |_| other_abort);
    watches.enter("main", "doc-2");
    assert!(ended(old).await, "the old document's watch ends");
    let first = watches.start("main", "doc-2", |_| same_abort);
    let (again, again_abort) = pending();
    watches.enter("main", "doc-2");
    let second = watches
        .start("main", "doc-2", |_| again_abort)
        .expect("started");
    assert_ne!(first, Some(second));
    assert!(!same.is_finished());
    assert!(!again.is_finished());
    assert!(!other.is_finished());
    assert_eq!(watches.running(), 3);
    watches.finished(second);
    assert_eq!(watches.running(), 2);
    for task in [same, again, other] {
        task.abort();
    }
}

/// E01-REQ-05: an old document's watch whose start arrives after the new
/// document's (both woke from the same wait) is refused and spawns nothing;
/// the new page's watch keeps running.
#[tokio::test]
async fn a_superseded_documents_late_start_is_refused() {
    let watches = Watches::new();
    // Both pages entered `core_watch`, old first, before either started.
    watches.enter("main", "doc-old");
    watches.enter("main", "doc-new");
    let (new, new_abort) = pending();
    watches
        .start("main", "doc-new", |_| new_abort)
        .expect("the new page's watch starts");
    let mut spawned = false;
    let late = watches.start("main", "doc-old", |_| {
        spawned = true;
        tokio::spawn(async {}).abort_handle()
    });
    assert_eq!(late, None, "the old page's late start is refused");
    assert!(!spawned, "nothing is spawned for it");
    // An old document met again later is still superseded.
    watches.enter("main", "doc-old");
    assert_eq!(watches.start("main", "doc-old", |_| unreachable!()), None);
    tokio::task::yield_now().await;
    assert!(!new.is_finished(), "the new page's watch keeps running");
    assert_eq!(watches.running(), 1);
    assert_eq!(super::superseded().code, "CANCELLED");
    new.abort();
}

/// A `tracing` writer into a shared buffer.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// E01-REQ-09: one `core_call` under a `core=debug` subscriber writes
/// exactly one `core.call` record with its channel, where its module is
/// hosted, the operation and the elapsed µs; a refused call writes one too,
/// with its outcome. No input value reaches the log.
#[tokio::test]
async fn one_call_logs_one_core_call_line() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::new("core=debug"))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let local = embedded();
    call(&local, "app.version", json!({}))
        .await
        .expect("answered");
    let text = String::from_utf8(captured.0.lock().expect("buffer").clone()).expect("utf-8");
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("core.call")).collect();
    assert_eq!(lines.len(), 1, "{text}");
    for field in [
        "channel=\"embedded\"",
        "hosted=\"daemon\"",
        "operation=\"app.version\"",
        "elapsed_us=",
        "outcome=\"ok\"",
    ] {
        assert!(lines[0].contains(field), "{field}: {}", lines[0]);
    }
    captured.0.lock().expect("buffer").clear();
    call(&local, "nope.nothing", json!({"secret": "PLAINTEXT_INPUT"}))
        .await
        .expect_err("unknown");
    let text = String::from_utf8(captured.0.lock().expect("buffer").clone()).expect("utf-8");
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("core.call")).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("outcome=\"NOT_FOUND\""), "{}", lines[0]);
    assert!(!text.contains("PLAINTEXT_INPUT"), "{text}");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod a2ui {
    //! The A2UI behaviour the retired `a2ui_call` / `a2ui_subscribe` held,
    //! through the generic commands' inner functions.

    use std::sync::Arc;
    use std::time::Duration;

    use keeper_a2ui::{A2uiModule, Caller, Store, SystemClock};
    use keeper_a2ui_api::op::ActionPollInput;
    use keeper_a2ui_api::{A2uiBatchVm, CHROME_SOURCE, DISMISSED_EVENT};
    use keeper_runtime::{LocalDispatcher, Runtime};
    use keeper_runtime_api::{opening_count, Module};
    use serde_json::{json, Value};

    use super::super::{call, forward, open, CoreFrame, A2UI_MODULE};
    use super::info;

    /// The start's desktop composition: `app`, `files` and `a2ui` over a
    /// real store in `dir`.
    fn composed(dir: &std::path::Path) -> (Arc<Store>, LocalDispatcher) {
        let store = Arc::new(Store::open_local(dir, Arc::new(SystemClock)).expect("store"));
        let modules: Vec<Arc<dyn Module>> = vec![
            keeper_runtime::app_module(),
            Arc::new(keeper_files::module::FilesModule::new(Vec::new())),
            Arc::new(A2uiModule::new(Arc::clone(&store))),
        ];
        let (_, local) = Runtime::build(info(), modules).expect("the composition starts");
        (store, local)
    }

    fn upsert(surface_id: &str) -> Value {
        json!({
            "surface_id": surface_id,
            "catalog_id": "keeper:a2ui/v1",
            "title": "Triage",
            "components": [
                {"id": "root", "component": "Column", "children": ["heading"]},
                {"id": "heading", "component": "Text", "text": {"@path": "/state/title"}}
            ],
            "state": {"title": "first"}
        })
    }

    /// The readiness wait names the a2ui module's id.
    #[test]
    fn the_readiness_wait_names_the_a2ui_module() {
        assert_eq!(A2UI_MODULE, keeper_a2ui_api::catalogue::MODULE);
    }

    /// The unknown-operation sentence is the wire's, byte for byte.
    #[test]
    fn the_unknown_sentence_is_keepers_wire_sentence() {
        assert_eq!(
            super::super::UNKNOWN_SENTENCE,
            keeper_wire_api::sentence(keeper_wire_api::Code::NotFound, "")
        );
    }

    /// E01-REQ-04: a stream called answers the dispatcher's own
    /// `INVALID_ARGUMENT`.
    #[tokio::test]
    async fn a_stream_called_is_the_dispatchers_invalid_argument() {
        let dir = tempfile::tempdir().expect("dir");
        let (_, local) = composed(dir.path());
        let refused = call(&local, "a2ui.state_watch", json!({}))
            .await
            .expect_err("a stream");
        assert_eq!(refused.code, "INVALID_ARGUMENT");
    }

    /// E01-REQ-08: the person draws and reads through the call, with no
    /// switch and no token; a refusal keeps the store's code and reason.
    #[tokio::test]
    async fn the_person_draws_and_reads_through_the_call() {
        let dir = tempfile::tempdir().expect("dir");
        let (_, local) = composed(dir.path());
        let created = call(&local, "a2ui.surface_upsert", upsert("triage_1"))
            .await
            .expect("the person draws");
        assert_eq!(created["surface_id"], "triage_1");
        let read = call(
            &local,
            "a2ui.state_get",
            json!({"surface_id": "triage_1", "path": "/state/title"}),
        )
        .await
        .expect("the person reads");
        assert_eq!(read["value"], "first");
        let gone = call(&local, "a2ui.state_get", json!({"surface_id": "nobody_1"}))
            .await
            .expect_err("unknown surface");
        assert_eq!(gone.code, "NOT_FOUND");
        assert!(gone.reason.starts_with("a2ui_"), "{}", gone.reason);
    }

    /// E01-REQ-05, E01-REQ-18: three live surfaces open with three full
    /// batches as events 1–3, the boundary with their count as event 4, then
    /// a patch's delta as a live event.
    #[tokio::test]
    async fn the_watch_sends_the_opening_the_boundary_then_live_changes() {
        let dir = tempfile::tempdir().expect("dir");
        let (_, local) = composed(dir.path());
        for id in ["triage_1", "orders_1", "billing_1"] {
            call(&local, "a2ui.surface_upsert", upsert(id))
                .await
                .expect("drawn");
        }
        let stream = open(&local, "a2ui.state_watch", json!({})).expect("a stream");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CoreFrame>();
        let forwarder = tokio::spawn(forward(stream, move |frame| tx.send(frame).is_ok()));
        let mut frames = Vec::new();
        for _ in 0..4 {
            frames.push(
                tokio::time::timeout(Duration::from_secs(5), rx.recv())
                    .await
                    .expect("in time")
                    .expect("a frame"),
            );
        }
        let mut ids = Vec::new();
        for (n, frame) in frames.iter().enumerate() {
            let CoreFrame::Event { seq, output } = frame else {
                panic!("an event: {frame:?}");
            };
            assert_eq!(*seq, n as u64 + 1);
            if n < 3 {
                let batch: A2uiBatchVm =
                    serde_json::from_value(output.clone()).expect("an A2uiBatchVm");
                ids.push(batch.surface_id);
            } else {
                assert_eq!(opening_count(output), Some(3));
            }
        }
        ids.sort();
        assert_eq!(ids, ["billing_1", "orders_1", "triage_1"]);
        call(
            &local,
            "a2ui.state_patch",
            json!({"surface_id": "triage_1", "patches": [{"path": "/state/title", "value": "second"}]}),
        )
        .await
        .expect("patched");
        let Some(CoreFrame::Event { seq: 5, output }) = rx.recv().await else {
            panic!("the patch's event");
        };
        let patched: A2uiBatchVm = serde_json::from_value(output).expect("an A2uiBatchVm");
        assert_eq!(patched.surface_id, "triage_1");
        drop(rx);
        call(
            &local,
            "a2ui.state_patch",
            json!({"surface_id": "triage_1", "patches": [{"path": "/state/title", "value": "third"}]}),
        )
        .await
        .expect("patched again");
        tokio::time::timeout(Duration::from_secs(5), forwarder)
            .await
            .expect("the forwarder ends when a send fails")
            .expect("no panic");
    }

    /// E01-REQ-18: no surface: the boundary is the first event.
    #[tokio::test]
    async fn an_empty_store_opens_with_the_boundary_first() {
        let dir = tempfile::tempdir().expect("dir");
        let (_, local) = composed(dir.path());
        let stream = open(&local, "a2ui.state_watch", json!({})).expect("a stream");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CoreFrame>();
        tokio::spawn(forward(stream, move |frame| tx.send(frame).is_ok()));
        let Some(CoreFrame::Event { seq: 1, output }) = rx.recv().await else {
            panic!("the boundary");
        };
        assert_eq!(opening_count(&output), Some(0));
    }

    /// E01-REQ-08: Dismiss is the person's dismissal: the call answers, the
    /// surface is gone for the person, and the token holder polls one
    /// `surface_dismissed` action from keeper's chrome.
    #[tokio::test]
    async fn dismiss_through_the_call_is_a_dismissal_the_agent_polls() {
        let dir = tempfile::tempdir().expect("dir");
        let (store, local) = composed(dir.path());
        let created = call(&local, "a2ui.surface_upsert", upsert("triage_1"))
            .await
            .expect("drawn");
        let token = created["owner_token"]
            .as_str()
            .expect("a create answers its token")
            .to_owned();
        let dismissed = call(
            &local,
            "a2ui.surface_delete",
            json!({"surface_id": "triage_1"}),
        )
        .await
        .expect("dismissed");
        assert_eq!(dismissed["surface_id"], "triage_1");
        let again = call(&local, "a2ui.state_get", json!({"surface_id": "triage_1"}))
            .await
            .expect_err("gone");
        assert_eq!(again.code, "NOT_FOUND");
        let input: ActionPollInput =
            serde_json::from_value(json!({"surface_id": "triage_1", "owner_token": token}))
                .expect("poll input");
        let polled = store
            .action_poll(Caller::Agent, input)
            .expect("the token holder polls");
        assert_eq!(polled.actions.len(), 1);
        assert_eq!(polled.actions[0].event, DISMISSED_EVENT);
        assert_eq!(polled.actions[0].source_component_id, CHROME_SOURCE);
    }

    /// E01-REQ-08 (E03-REQ-02, on E04 story 1's opening): the live runtime
    /// is built before the store opens and answers `UNAVAILABLE` until then;
    /// an `a2ui.*` operation waits for the opening (as the webview's boot
    /// watch does) and then reaches the process's one store, as
    /// `a2ui_store::get()` reads it. Linux: on macOS only the lock's holder
    /// lists the module, and a test process holds no lock.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_a2ui_operation_waits_for_and_serves_the_one_store() {
        crate::shell_registry::start().expect("the registry composes");
        let early = crate::shell_registry::local().expect("its dispatcher");
        let refused = call(
            &early,
            "a2ui.state_get",
            json!({"surface_id": "s1_surface"}),
        )
        .await
        .expect_err("not open yet");
        assert_eq!(refused.code, "UNAVAILABLE");
        assert_eq!(refused.reason, keeper_a2ui::NOT_OPEN_REASON);
        assert!(refused.retryable);

        let waiting = tokio::spawn(super::super::ready("a2ui.surface_upsert"));
        let app = tokio::spawn(super::super::ready("app.version"));
        let not_waiting = tokio::time::timeout(Duration::from_secs(5), app)
            .await
            .expect("app.version waits for no store")
            .expect("no panic");
        assert!(not_waiting.is_ok());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !waiting.is_finished(),
            "an a2ui operation waits for the opening"
        );
        let dir = tempfile::tempdir().expect("dir");
        crate::a2ui_store::open(dir.path().to_path_buf()).await;
        let super::super::Transport::Embedded(local) =
            tokio::time::timeout(Duration::from_secs(5), waiting)
                .await
                .expect("the opening ends the wait")
                .expect("no panic")
                .expect("the live runtime")
        else {
            panic!("the embedded runtime");
        };
        call(&local, "a2ui.surface_upsert", upsert("s1_surface"))
            .await
            .expect("drawn through the live runtime");
        let input: keeper_a2ui_api::op::StateGetInput =
            serde_json::from_value(json!({"surface_id": "s1_surface"})).expect("input");
        let read = crate::a2ui_store::get()
            .expect("the store opened")
            .state_get(Caller::Person, input)
            .expect("the one store holds it");
        assert_eq!(read.surface_id, "s1_surface");
        assert!(dir.path().join("a2ui").join("a2ui.db").exists());
    }
}

/// D2.3 merge (journey E02 S4 security gate): in daemon mode the call
/// travels over `keeperd`'s pair, and the per-window rule reads the effect
/// from `keeperd`'s catalogue there — a real `Headless`, a real socket
/// pair, the shell's `ShellChannel`. A journey window reads the river and
/// edits a node; it is refused every `decide` (`graph.decide`,
/// `a2ui.action_emit`), `secret` (`wire.settings`), `present`
/// (`a2ui.surface_upsert`), every other write, and an operation `keeperd`
/// does not list (fail closed).
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod daemon_mode {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use keeper_daemon::attach::{AttachReport, RelayHost, ShellChannel};
    use keeper_daemon::manifest::{Hosting, MODULES};
    use keeper_daemon::state::StateStore;
    use keeper_daemon::Headless;
    use keeper_runtime::Relayed;
    use keeper_runtime_api::{BoxFuture, BoxStream, Effect, ErrorCode, OpError, Reply};
    use keeper_wire_api::DataLock;
    use serde_json::Value;

    use super::super::{listed_effect, Transport};
    use crate::window_gate::admit_effect;

    /// keeper's window, for `keeperd`'s relays: nothing runs here.
    struct NoWindow;

    impl RelayHost for NoWindow {
        fn relayed_call(&self, _: Relayed, _: String, _: Value) -> BoxFuture<'static, Reply> {
            Box::pin(async { Err(OpError::new(ErrorCode::Unavailable, "no_window", "none")) })
        }
        fn relayed_watch(&self, _: Relayed, _: String, _: Value) -> BoxStream<'static, Reply> {
            keeper_runtime_api::stream_error(OpError::new(ErrorCode::Unavailable, "no", "none"))
        }
        fn open_window(&self, _: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_journey_window_in_daemon_mode_reads_and_edits_and_decides_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("dir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock = Arc::new(DataLock::acquire(dir.path(), "core_ipc test").expect("the lock"));
        StateStore::open(&lock)
            .expect("the store")
            .set_many(&[("daemon.mode", "daemon".to_owned())])
            .expect("daemon mode");
        let headless =
            Headless::start_with(lock, "test-build".into(), Default::default(), None).unwrap();
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let report = AttachReport {
            modules: MODULES
                .iter()
                .filter(|(_, hosting)| *hosting == Hosting::Shell)
                .map(|(id, _)| (*id).to_owned())
                .collect(),
            domains: Vec::new(),
            vaults: Vec::new(),
            vault_default_templates: Default::default(),
            server_url: None,
        };
        let digest = keeper_daemon::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
        let window: Arc<dyn RelayHost> = Arc::new(NoWindow);
        let (attached, channel) = tokio::join!(
            headless.attach_shell(theirs),
            ShellChannel::connect(ours, &digest, report, window)
        );
        attached.expect("keeperd attached the shell");
        let transport = Transport::Pair(Arc::new(channel.expect("the shell attached")));

        let journey =
            crate::journey_window::journey_label(&keeper_link_api::node_link("work", "n"));
        let gate = |id: &'static str, effect: Option<Effect>| admit_effect(&journey, id, effect);
        let mut seen = Vec::new();
        for (id, admitted) in [
            ("graph.river", true),
            ("graph.view_node", true),
            ("app.domains", true),
            ("link.resolve", true),
            ("graph.edit", true),
            ("graph.decide", false),
            ("graph.acknowledge", false),
            ("files.decide", false),
            ("wire.settings", false),
            ("wire.proposals", false),
            // Story E05 S2: keeperd's `window` module, the window's own
            // reach to the agents server, is never a journey window's.
            ("window.call", false),
            ("window.subscribe", false),
            ("window.next", false),
            ("window.unsubscribe", false),
            // A decide of the agent surfaces' module, and a real `present`.
            ("a2ui.action_emit", false),
            ("a2ui.surface_upsert", false),
            ("a2ui.save_ask", false),
            // Saved and kept states of a panel are the main window's alone.
            ("a2ui.state_check", false),
            ("a2ui.surface_restore", false),
            ("a2ui.state_keep", false),
            ("a2ui.kept_list", false),
            ("a2ui.kept_remove", false),
            ("a2ui.typed_keep", false),
            ("a2ui.typed_get", false),
            ("a2ui.save_ask_clear", false),
            ("graph.annotate", false),
            // The person's own work on the drive's files there, and where a
            // file is; none of the files module's other reads or writes.
            ("files.ls", true),
            ("files.put", true),
            ("files.delete", true),
            ("files.versions", true),
            ("files.compare", true),
            ("files.restore", true),
            ("files.copy", true),
            ("graph.edit_version", true),
            // Which revision that file is, for a save made over it; never with a
            // path to write a copy to (`admit_input`).
            ("files.get", true),
            ("files.live_join", true),
            ("files.live_edit", true),
            ("files.history", false),
            ("files.propose", false),
            ("graph.no_such_operation", false),
            // CO/AD-4 (story companion E01 S1): the detached Atlas reaches
            // the companion by name, keeperd's catalogue listing it; the
            // window's address is no webview's.
            ("companion.status", true),
            ("companion.threads", true),
            ("companion.next", true),
            ("companion.organize", true),
            ("companion.save", true),
            ("companion.transcript", true),
            ("companion.send", true),
            ("companion.stop", true),
            ("companion.speech_status", true),
            ("companion.transcribe", true),
            ("companion.workflows", true),
            ("companion.workflow_answer", true),
            ("companion.workflow_cancel", true),
            ("companion.workflow_start", true),
            ("companion.connect", false),
            ("companion.disconnect", false),
            ("companion.keep", false),
            ("companion.settings", false),
            ("companion.other_machines", false),
            ("companion.neighbours", false),
            ("companion.about_node", false),
            ("companion.window", false),
            ("companion.window_sign_in", false),
            ("companion.needs", false),
        ] {
            let effect = listed_effect(&transport, id)
                .await
                .expect("keeperd's catalogue");
            seen.push((id, effect));
            match gate(id, effect) {
                Ok(()) => assert!(admitted, "{id} admitted"),
                Err(refused) => {
                    assert!(!admitted, "{id} refused");
                    assert_eq!(refused.code, "REFUSED", "{id}");
                    assert_eq!(refused.reason, "core_window_refused", "{id}");
                }
            }
            // keeper's own window dispatches all of them, as the person,
            // but the companion window's address (CO/AD-4).
            assert_eq!(
                admit_effect("main", id, effect).is_ok(),
                !keeper_companion_api::NATIVE_ONLY.contains(&id),
                "{id}"
            );
        }
        // The effects were keeperd's: the catalogue over the pair named them.
        let effect_of = |id: &str| seen.iter().find(|(i, _)| *i == id).and_then(|(_, e)| *e);
        assert_eq!(effect_of("graph.river"), Some(Effect::Read));
        assert_eq!(effect_of("graph.decide"), Some(Effect::Decide));
        assert_eq!(effect_of("wire.settings"), Some(Effect::Secret));
        assert_eq!(effect_of("window.call"), Some(Effect::Decide));
        assert_eq!(effect_of("window.next"), Some(Effect::Secret));
        assert_eq!(effect_of("graph.edit"), Some(Effect::Write));
        assert_eq!(effect_of("a2ui.action_emit"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.surface_upsert"), Some(Effect::Present));
        assert_eq!(effect_of("a2ui.save_ask"), Some(Effect::Present));
        assert_eq!(effect_of("a2ui.surface_restore"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.state_keep"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.kept_list"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.kept_remove"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.typed_keep"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.typed_get"), Some(Effect::Decide));
        assert_eq!(effect_of("a2ui.save_ask_clear"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.status"), Some(Effect::Read));
        assert_eq!(effect_of("companion.threads"), Some(Effect::Secret));
        assert_eq!(effect_of("companion.save"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.transcript"), Some(Effect::Secret));
        assert_eq!(effect_of("companion.send"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.stop"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.speech_status"), Some(Effect::Secret));
        assert_eq!(effect_of("companion.transcribe"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.workflows"), Some(Effect::Secret));
        assert_eq!(effect_of("companion.workflow_answer"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.workflow_cancel"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.workflow_start"), Some(Effect::Decide));
        assert_eq!(effect_of("companion.neighbours"), Some(Effect::Secret));
        assert_eq!(effect_of("companion.about_node"), Some(Effect::Secret));
        assert_eq!(effect_of("companion.window"), Some(Effect::Secret));
        // keeper's window refuses `companion.window` at `person_call`,
        // before it travels.
        let refused = crate::core_ipc::person_call("companion.window", serde_json::json!({}))
            .await
            .expect_err("no webview's");
        assert_eq!(refused.code, "REFUSED");
        assert_eq!(refused.reason, "core_window_refused");
        // A refusal over the pair is logged on the pair's channel, not as embedded.
        assert_eq!(super::super::channel_of(&transport), "shell");
        assert_eq!(effect_of("graph.no_such_operation"), None);
        // Over the pair itself `companion.window` is not refused by name
        // (the native opener's path): the module answers, not available.
        let answer = super::super::call_on(transport, "companion.window", serde_json::json!({}))
            .await
            .expect_err("no provider is composed");
        assert_eq!(answer.code, "UNAVAILABLE");
        assert_eq!(answer.reason, "unavailable");
        drop(headless.stop().await);
    }
}

/// A call in process is logged on the embedded channel (the pair's is
/// `daemon_mode`'s).
#[test]
fn an_embedded_transport_logs_as_embedded() {
    assert_eq!(
        super::channel_of(&super::Transport::Embedded(embedded())),
        "embedded"
    );
}
