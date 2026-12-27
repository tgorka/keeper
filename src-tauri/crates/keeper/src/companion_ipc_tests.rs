//! The companion's doors in keeper's own windows, through the dispatch a page
//! meets and not the predicate it asks (E01-REQ-02): `core_call`'s whole
//! answer to a page of each window class, for every operation of the
//! companion's catalogue, in process and over a real `keeperd`'s pair, beside
//! a companion server whose window address holds a sentinel. A dispatch that
//! stopped asking the gate would answer it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use keeper_companion_api::{CONNECT, DETACHED_ATLAS, DISCONNECT, NATIVE_ONLY, OPERATIONS};
use keeper_daemon::attach::{AttachReport, RelayHost, ShellChannel};
use keeper_daemon::test_support::{core_beside, keeperd_beside};
use keeper_ports::companion::{CompanionError, ProjectRecord, Refusal, ThreadRecord};
use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, ErrorCode, OpError, Reply};
use keeper_testkit::companion::{Command, FakeCompanionServer, Script, WINDOW_CODE};
use serde_json::{json, Value};

use super::linked::{loopback, place, sign_in};
use super::SignIn;
use crate::companion_window::data;
use crate::companion_window::Host;
use crate::core_ipc::{from_webview, CoreError};
use crate::window_gate::admits;

/// Every window class keeper builds, the companion's own among them, and one
/// it does not.
const LABELS: [&str; 7] = [
    "main",
    "journey-0123456789abcdef",
    "voice",
    "print-a1",
    "quick-capture",
    crate::companion_window::LABEL,
    "nobody",
];

/// A companion server keeper is connected to.
fn server() -> FakeCompanionServer {
    FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Demo".to_owned(),
            workspace_root: None,
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![ThreadRecord {
            id: "t1".to_owned(),
            project_id: "p1".to_owned(),
            ..ThreadRecord::default()
        }],
        ..Script::connected()
    })
}

fn private_dir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    dir
}

/// An input `operation` takes, so that a call which passes the gate runs.
fn input(operation: &str) -> Value {
    match operation {
        "companion.threads" => json!({"shelf": "active"}),
        "companion.next" => json!({"revision": 0, "shelf": "active"}),
        "companion.organize" => json!({"threadId": "t1", "change": "pin"}),
        "companion.keep" => json!({"scope": "all", "drive": null, "readersSeen": []}),
        "companion.save" => json!({"threadId": "t1"}),
        "companion.transcript" => json!({"threadId": "t1"}),
        "companion.send" => json!({"threadId": "t1", "text": "hello", "commandId": "cmd-1"}),
        "companion.stop" => json!({"threadId": "t1", "commandId": "cmd-stop-1"}),
        "companion.speech_status" => json!({}),
        "companion.transcribe" => json!({"audioPcm16B64": "AAAA"}),
        "companion.workflows" => json!({}),
        "companion.workflow_answer" => {
            json!({"runId": "wf-1", "name": "q1", "choice": "Approve", "answerId": "ans-1"})
        }
        "companion.workflow_cancel" => json!({"runId": "wf-1"}),
        "companion.workflow_start" => {
            json!({"workflow": "triage", "idempotencyKey": "k-1", "inputJson": "{}"})
        }
        "companion.neighbours" => json!({"environmentId": "env-fake", "threadId": "t1"}),
        "companion.about_node" => json!({
            "server": "https://hq.example",
            "domain": "work",
            "nodeId": "01JF0000000000000000000001",
        }),
        "companion.window_sign_in" => json!({"confirmed": true}),
        _ => json!({}),
    }
}

/// keeper's window process, over a data directory of the test's own. What
/// ends the companion window is `companion_window`'s tests'.
#[derive(Clone)]
struct Process {
    data_dir: Arc<tempfile::TempDir>,
    /// Whether what the window kept elsewhere can be removed.
    stays: Arc<AtomicBool>,
}

impl Process {
    fn new() -> Self {
        Self {
            data_dir: Arc::new(private_dir()),
            stays: Arc::default(),
        }
    }

    /// The window signs in and keeps what it does.
    fn sign_in(&self) {
        let store = data::make(self.data_dir.path()).expect("web data");
        let web_data = store.at(self.data_dir.path());
        std::fs::write(web_data.join("cookies"), "signed in").expect("written");
    }

    /// Whether no window's web data is left.
    fn forgotten(&self) -> bool {
        data::old(self.data_dir.path(), None)
            .expect("read")
            .is_empty()
    }
}

impl crate::companion_window::IntoHost for Process {
    type Host = Self;
    fn to_host(&self) -> Self {
        self.clone()
    }
}

impl Host for Process {
    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.data_dir.path().to_owned())
    }
    fn program(&self) -> std::io::Result<PathBuf> {
        Err(std::io::Error::other("no window here"))
    }
    fn browse(&self, _: &url::Url) {}
    async fn ask(&self) -> bool {
        false
    }
    async fn sign_in(&self, _: bool) -> Result<SignIn, OpError> {
        Err(OpError::new(ErrorCode::Unavailable, "no_sign_in", "none"))
    }
    async fn forget_store(&self, _: [u8; 16]) -> Result<(), String> {
        if self.stays.load(Ordering::SeqCst) {
            return Err("in use".to_owned());
        }
        Ok(())
    }
}

/// What `core_call` does for the page of window `label` of `process`.
async fn page(process: &Process, label: &str, operation: &str) -> Result<Value, CoreError> {
    let tried = |done| super::tried(process, operation, done);
    from_webview(label, operation, input(operation), tried).await
}

/// Every operation from every window class: exactly those the contract gives
/// it run, a refused one asks the companion server nothing, and no answer
/// holds the window's code. Only keeper's own window's connect and disconnect
/// forget the companion window.
async fn walk(process: &Process, server: &FakeCompanionServer) {
    for id in [
        keeper_companion_api::NEIGHBOURS,
        keeper_companion_api::ABOUT_NODE,
    ] {
        assert!(
            OPERATIONS.iter().any(|spec| spec.id == id),
            "{id} is in the catalogue"
        );
        assert!(
            !DETACHED_ATLAS.contains(&id),
            "{id} is never admitted to detached Atlas"
        );
        assert!(
            !NATIVE_ONLY.contains(&id),
            "{id} is reachable from keeper's main window"
        );
    }
    for label in LABELS {
        for spec in OPERATIONS {
            let admitted = match label {
                "main" => !NATIVE_ONLY.contains(&spec.id),
                _ if label.starts_with("journey-") => DETACHED_ATLAS.contains(&spec.id),
                _ => false,
            };
            let asked = server.calls().len();
            process.sign_in();
            let answer = page(process, label, spec.id).await;
            assert_eq!(
                process.forgotten(),
                label == "main" && [CONNECT, DISCONNECT].contains(&spec.id),
                "{label} {}",
                spec.id
            );
            let said = format!("{answer:?}");
            assert!(!said.contains(WINDOW_CODE), "{label} {}: {said}", spec.id);
            let refused = answer
                .as_ref()
                .is_err_and(|error| error.reason == "core_window_refused");
            assert_eq!(!refused, admitted, "{label} {}: {said}", spec.id);
            if refused {
                assert_eq!(server.calls().len(), asked, "{label} {}", spec.id);
            }
        }
    }
    assert!(
        !server.commands().contains(&Command::WindowCode),
        "no page had a code issued"
    );
}

/// keeper's own native code is answered what no page is. The sentinel is what
/// the operation really says, so the walk would have seen it; and going
/// somewhere issues no code.
async fn native_is_answered(server: &FakeCompanionServer) {
    server.script(|script| *script = Script::connected());
    let before = server.commands();
    for (thread, prompt, ends) in [
        (None, None, "/"),
        (None, Some(""), "/"),
        (Some("t1"), None, "/thread/t1"),
        (Some("t1"), Some("write"), "/thread/t1?prompt=write"),
        (None, Some("write"), "/new?prompt=write"),
    ] {
        let place = place(
            thread.map(str::to_owned),
            None,
            prompt.map(str::to_owned),
            None,
            None,
        )
        .await
        .expect("a place");
        assert!(place.url.ends_with(ends), "{}", place.url);
        assert!(place.fresh, "no window was signed in yet");
    }
    assert_eq!(server.commands(), before, "no code, no command");
    let linked_place = place(
        Some("t1".to_owned()),
        Some("env-peer".to_owned()),
        Some("draft".to_owned()),
        None,
        None,
    )
    .await
    .expect("linked place");
    assert!(
        linked_place
            .url
            .ends_with("/linked/env-fake/env-peer/t1?connect=true&prompt=draft"),
        "{}",
        linked_place.url
    );
    let linked_wf = place(
        None,
        Some("env-peer".to_owned()),
        None,
        Some("wf-99".to_owned()),
        Some("q-1".to_owned()),
    )
    .await
    .expect("linked workflow place");
    assert!(
        linked_wf
            .url
            .ends_with("/workflows?env=env-peer&run=wf-99&view=queue"),
        "{}",
        linked_wf.url
    );
    let invalid = place(
        Some(" ".to_owned()),
        None,
        Some("write".to_owned()),
        None,
        None,
    )
    .await
    .expect_err("blank threadId");
    assert_eq!(invalid.code, "INVALID_ARGUMENT");

    let SignIn::At(code) = sign_in(false).await.expect("the first time") else {
        panic!("the first sign-in is expected");
    };
    assert!(code.url.contains(WINDOW_CODE));
    assert_eq!(sign_in(false).await.ok(), Some(SignIn::AskFirst));
    assert!(matches!(sign_in(true).await, Ok(SignIn::At(_))));
    assert!(
        !place(None, None, None, None, None)
            .await
            .expect("a place")
            .fresh
    );
    assert_eq!(loopback().await.as_deref(), Some("http://127.0.0.1:1"));

    server.script(|script| script.facts = Err(CompanionError::NotRunning));
    let down = place(None, None, None, None, None)
        .await
        .expect_err("not running");
    assert_eq!(down.reason, "not_running", "said, and no empty window");
    assert_eq!(loopback().await, None);
}

/// Settings' page disconnects: both sessions are given back, and what the
/// window kept is gone whatever the server could be told, the page answered
/// what went wrong.
async fn disconnecting_forgets_the_window(process: &Process, server: &FakeCompanionServer) {
    let refused = || CompanionError::Refused(Refusal::new("No such session"));
    for (fails, reason) in [
        (vec![], None),
        (
            vec![("window_revoke", refused())],
            Some("companion_refused"),
        ),
        (
            vec![("revoke", CompanionError::Unreachable)],
            Some("not_running"),
        ),
        (
            vec![
                ("window_revoke", refused()),
                ("revoke", CompanionError::Unreachable),
            ],
            Some("not_running"),
        ),
    ] {
        server.script(|script| *script = Script::connected());
        for (method, error) in fails {
            server.fail_next(method, error);
        }
        process.sign_in();
        // Which requests the person was told of, in digests: gone as well.
        let told = process.data_dir.path().join("companion/told");
        std::fs::write(&told, "0".repeat(32)).expect("written");
        let answer = page(process, "main", DISCONNECT).await;
        match (&answer, reason) {
            (Ok(status), None) => assert_eq!(status["connected"], false, "{status}"),
            (Err(error), Some(reason)) => assert_eq!(error.reason, reason),
            _ => panic!("{reason:?}: {answer:?}"),
        }
        assert!(process.forgotten(), "{reason:?}");
        assert!(!told.exists(), "{reason:?}");
        if reason.is_none() {
            // Whatever is left on this device: a keeper started later is told
            // that its window is a first one.
            assert!(
                place(None, None, None, None, None)
                    .await
                    .expect("a place")
                    .fresh
            );
        }
        let commands = server.commands();
        assert_eq!(
            commands[commands.len() - 2..],
            [Command::WindowRevoke, Command::Revoke],
            "{reason:?}"
        );
    }

    // What the window kept could not go: the page is told, though the server
    // was; and told what the server said when that failed too.
    for (fails, reason) in [(false, "window_data_left"), (true, "not_running")] {
        server.script(|script| *script = Script::connected());
        if fails {
            server.fail_next("revoke", CompanionError::Unreachable);
        }
        process.stays.store(true, Ordering::SeqCst);
        process.sign_in();
        let answer = page(process, "main", DISCONNECT).await;
        assert_eq!(answer.expect_err("left").reason, reason);
        assert!(!process.forgotten());
        process.stays.store(false, Ordering::SeqCst);
    }
}

async fn every_proof(server: &FakeCompanionServer) {
    let process = Process::new();
    walk(&process, server).await;
    native_is_answered(server).await;
    disconnecting_forgets_the_window(&process, server).await;
}

/// The core in this process.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_process_no_page_is_answered_the_windows_address() {
    let dir = private_dir();
    let server = server();
    let core = core_beside(dir.path(), Arc::new(server.clone()));
    crate::shell_registry::serve_for_test(Arc::new(core));
    every_proof(&server).await;
}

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

/// The core in a real `keeperd`, reached over the window's pair.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_the_pair_no_page_is_answered_the_windows_address() {
    let dir = private_dir();
    let server = server();
    let headless = keeperd_beside(dir.path(), Arc::new(server.clone()), &[]);
    let (ours, theirs) = tokio::net::UnixStream::pair().expect("a pair");
    let report = AttachReport {
        modules: vec!["notes".to_owned()],
        ..AttachReport::default()
    };
    let digest = keeper_daemon::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
    let (attached, channel) = tokio::join!(
        headless.attach_shell(theirs),
        ShellChannel::connect(ours, &digest, report, Arc::new(NoWindow))
    );
    attached.expect("keeperd attached the window");
    crate::shell_mode::attached_for_test(Arc::new(channel.expect("the window attached")));
    every_proof(&server).await;
    drop(headless.stop().await);
}

/// Which pages may ask for the window: keeper's own and the detached Atlas's,
/// at the command's own gate.
#[test]
fn the_opener_is_the_main_windows_and_the_atlass() {
    let admitted: Vec<&str> = LABELS
        .into_iter()
        .filter(|label| admits(label, "companion_open"))
        .collect();
    assert_eq!(admitted, LABELS[..2]);
}

/// The view inside keeper's window is the main window's alone (AA/AD-7): to
/// every other the gate refuses each of its commands, and so does the command
/// itself, with the refusal `companion_open` gives; and where no room was made
/// for it the main window is told so.
#[test]
fn the_view_inside_is_the_main_windows_alone() {
    let source = include_str!("companion_ipc.rs");
    for name in [
        "companion_inside_open",
        "companion_inside_place",
        "companion_inside_focus",
        "companion_inside_detach",
        "companion_inside_state",
    ] {
        for label in LABELS {
            assert_eq!(admits(label, name), label == "main", "{label} {name}");
        }
        let from = source.find(&format!("fn {name}(")).expect(name);
        let body = &source[from..];
        let first = body[body.find("CoreError> {\n").expect("its body")..]
            .lines()
            .nth(1)
            .expect("a line")
            .trim();
        let asks = [
            "admit_inside(webview.label())?;",
            "crate::core_ipc::admit_main(webview.label())?;",
        ];
        assert!(asks.contains(&first), "{name}: {first}");
    }
    let refused = crate::core_ipc::admit("nobody").expect_err("refused");
    for label in LABELS {
        let error = super::admit_inside(label).expect_err("no room was made");
        if label == "main" {
            assert_eq!(error.code, "UNSUPPORTED");
        } else {
            assert_eq!(error, refused, "{label}");
        }
    }
}

/// The commands' own bodies: `core_call` answers a page what the dispatch
/// above does and nothing else, and `companion_open`'s answer is a `bool` by
/// its type.
#[test]
fn the_commands_are_the_dispatch_and_a_bool() {
    let body = |source: &str, name: &str| {
        let from = source.find(&format!("pub async fn {name}(")).expect(name);
        let to = source[from..].find("\n}\n").expect("its end");
        source[from..from + to].to_owned()
    };
    let core_call = body(include_str!("core_ipc.rs"), "core_call");
    assert!(core_call.contains("|done| crate::companion_ipc::tried(app, &operation, done);"));
    assert!(core_call.ends_with("from_webview(webview.label(), &operation, input, tried).await"));
    for other in ["call_on(", "person_call(", "native_call(", "call(&"] {
        assert!(!core_call.contains(other), "{other}");
    }
    let open = body(include_str!("companion_ipc.rs"), "companion_open");
    assert!(open.contains(") -> Result<bool, CoreError> {"));
    assert!(open.contains("crate::core_ipc::admit(webview.label())?;"));
}

/// The one way past the refusal is this file's: nothing else in the shell
/// calls `native_call`, so no other command can answer what it is answered.
#[test]
fn only_the_opener_calls_what_no_page_may() {
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut callers = Vec::new();
    let mut dirs = vec![src_root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).expect("the shell's sources") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && std::fs::read_to_string(&path)
                    .expect("read")
                    .contains("native_call(")
            {
                let rel = path
                    .strip_prefix(&src_root)
                    .expect("under src")
                    .to_string_lossy()
                    .replace('\\', "/");
                callers.push(rel);
            }
        }
    }
    callers.sort();
    assert_eq!(
        callers,
        [
            // This file, the two that make it and its tests' of the predicate.
            "companion_ipc.rs",
            "companion_ipc_tests.rs",
            "core_ipc.rs",
            "window_gate/mod.rs",
            "window_gate_tests.rs",
        ]
    );
}

/// A phone, which links nothing of the companion's, says "no view" in the words
/// the contract has for it.
#[test]
fn a_phone_says_that_there_is_no_view_as_a_computer_does() {
    let computers = keeper_companion_api::CompanionInsideVm::default();
    assert_eq!(
        serde_json::to_value(computers).expect("the contract's own"),
        super::no_view()
    );
}
