//! 123.6 (MA/AD-8): process tests for `keeper-cli mcp`. The official Rust
//! SDK's client (`rmcp`) drives the program as a child process over its
//! pipes; every JSON-RPC line both ways is tapped into a transcript, and the
//! listener behind it is a real `keeper-cli serve`, the app's test
//! composition (`debug app-start`), or a `keeper-wire` server over a fixture
//! dispatcher. No test calls the program's functions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use keeper_runtime_api::{Door as RtDoor, ErrorCode, Kind, OpError, Reply};
use keeper_wire::{Dispatch, Hooks, Limits, Server, Stream};
use keeper_wire_api::{DataLock, Detail, OperationEntry, OperationPage};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
    ProtocolVersion,
};
use rmcp::service::RunningService;
use rmcp::{ClientLifecycleMode, ClientServiceExt as _, RoleClient};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, Command};

mod reaped;
use reaped::Reaped;
mod adapter;

const URL: &str = "http://127.0.0.1:9/";
const BINDING_URL: &str = "https://MiXeD.example.test/";
const PAIRED_URL: &str = "https://mixed.example.test";
const NOT_RUNNING: &str = "keeper is not running with its wire on";
const SERVE_SENTENCE: &str =
    "keeper-cli serve makes no proposals: they are made where keeper itself listens.";

// ---------------------------------------------------------------- transcript

/// The lines so far, and the unfinished line each way.
type Lines = (Vec<(char, String)>, Vec<u8>, Vec<u8>);

/// Every line both ways, in the order the client saw them: `>` to the
/// program, `<` from it.
#[derive(Clone, Default)]
struct Transcript(Arc<Mutex<Lines>>);

impl Transcript {
    fn record(&self, out: bool, bytes: &[u8]) {
        Self::push(&mut self.0.lock().unwrap(), out, bytes);
    }

    fn push(guard: &mut Lines, out: bool, bytes: &[u8]) {
        let (lines, sent, received) = guard;
        let (buf, dir) = if out { (sent, '>') } else { (received, '<') };
        buf.extend_from_slice(bytes);
        while let Some(end) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=end).collect();
            let text = String::from_utf8(line[..line.len() - 1].to_vec()).unwrap();
            lines.push((dir, text));
        }
    }

    fn lines(&self) -> Vec<(char, String)> {
        self.0.lock().unwrap().0.clone()
    }

    /// The program's raw answer to the request with `method`, the last one.
    fn answer_to(&self, method: &str) -> String {
        let lines = self.lines();
        let id = lines
            .iter()
            .rev()
            .filter(|(d, _)| *d == '>')
            .map(|(_, l)| serde_json::from_str::<Value>(l).unwrap())
            .find(|v| v["method"] == method)
            .unwrap_or_else(|| panic!("no {method} request"))["id"]
            .clone();
        lines
            .iter()
            .filter(|(d, _)| *d == '<')
            .find(|(_, l)| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["id"] == id && v.get("method").is_none()
            })
            .map(|(_, l)| l.clone())
            .unwrap_or_else(|| panic!("no answer to {method}"))
    }

    /// The lines with request ids numbered in order of appearance and the
    /// versions of the two implementations replaced.
    fn normalised(&self) -> String {
        let mut ids: Vec<Value> = Vec::new();
        let mut out = String::new();
        for (dir, line) in self.lines() {
            let mut value: Value = serde_json::from_str(&line).unwrap();
            if let Some(id) = value.get("id").cloned() {
                let n = ids.iter().position(|x| *x == id).unwrap_or_else(|| {
                    ids.push(id);
                    ids.len() - 1
                });
                value["id"] = json!(n);
            }
            scrub_versions(&mut value);
            out.push(dir);
            out.push(' ');
            out.push_str(&serde_json::to_string(&value).unwrap());
            out.push('\n');
        }
        out
    }
}

fn scrub_versions(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, member) in map.iter_mut() {
                if matches!(key.as_str(), "serverInfo" | "clientInfo")
                    || key.ends_with("/serverInfo")
                    || key.ends_with("/clientInfo")
                {
                    if let Some(v) = member.get_mut("version") {
                        *v = json!("<version>");
                    }
                }
                scrub_versions(member);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_versions),
        _ => {}
    }
}

struct TapRead<R> {
    inner: R,
    log: Transcript,
}

impl<R: AsyncRead + Unpin> AsyncRead for TapRead<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = poll {
            let bytes = buf.filled()[before..].to_vec();
            self.log.record(false, &bytes);
        }
        poll
    }
}

struct TapWrite<W> {
    inner: W,
    log: Transcript,
}

impl<W: AsyncWrite + Unpin> AsyncWrite for TapWrite<W> {
    /// The lines written are recorded under the lock the write ran under,
    /// so an answer read back can never be recorded before its request.
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let log = self.log.clone();
        let mut guard = log.0.lock().unwrap();
        let poll = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = poll {
            Transcript::push(&mut guard, true, &buf[..n]);
        }
        poll
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

// ------------------------------------------------------------------ the door

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Discover,
    Initialize,
}

struct McpDoor {
    service: RunningService<RoleClient, ClientConfig>,
    log: Transcript,
    child: Child,
}

fn door_command(state: &Path, strace: Option<&Path>) -> Command {
    let exe = env!("CARGO_BIN_EXE_keeper-cli");
    let mut cmd = match strace {
        Some(log) => {
            let mut cmd = Command::new("strace");
            cmd.args(["-f", "-e", "trace=openat", "-o"])
                .arg(log)
                .arg(exe);
            cmd
        }
        None => Command::new(exe),
    };
    cmd.args(["mcp", "--state"]).arg(state);
    cmd.env_remove("KEEPER_GRAPH_TOKEN");
    cmd
}

impl McpDoor {
    async fn start(state: &Path, mode: Mode) -> Self {
        Self::start_with(door_command(state, None), mode).await
    }

    async fn start_with(mut cmd: Command, mode: Mode) -> Self {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn keeper-cli mcp");
        let log = Transcript::default();
        let transport = (
            TapRead {
                inner: child.stdout.take().unwrap(),
                log: log.clone(),
            },
            TapWrite {
                inner: child.stdin.take().unwrap(),
                log: log.clone(),
            },
        );
        let config = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("keeper-cli-mcp-test", "0"),
        );
        let (config, lifecycle) = match mode {
            Mode::Discover => (
                config,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                },
            ),
            Mode::Initialize => (
                config.with_protocol_version(ProtocolVersion::V_2025_11_25),
                ClientLifecycleMode::Initialize,
            ),
        };
        let service = config
            .serve_with_lifecycle(transport, lifecycle)
            .await
            .expect("handshake");
        Self {
            service,
            log,
            child,
        }
    }

    fn protocol(&self) -> String {
        self.service
            .peer_info()
            .map(|i| i.protocol_version.as_str().to_owned())
            .unwrap_or_default()
    }

    async fn tools(&self) -> Value {
        self.service.list_tools(None).await.expect("tools/list");
        serde_json::from_str(&self.log.answer_to("tools/list")).unwrap()
    }

    async fn call(&self, tool: &str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else {
            panic!("arguments are an object")
        };
        self.service
            .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(args))
            .await
            .unwrap_or_else(|e| panic!("tools/call {tool}: {e}"))
    }

    /// The program's own raw answer line to the last `tools/call`.
    fn last_call_line(&self) -> String {
        self.log.answer_to("tools/call")
    }

    async fn close(mut self) -> std::process::ExitStatus {
        let _ = self.service.cancel().await;
        tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .expect("the program exits once its stdin closes")
            .expect("wait")
    }
}

fn text(result: &CallToolResult) -> String {
    let value = serde_json::to_value(&result.content).unwrap();
    value[0]["text"].as_str().unwrap_or_default().to_owned()
}

fn is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

fn structured(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("structuredContent")
}

fn tokens(text: &str) -> usize {
    tiktoken_rs::o200k_base()
        .expect("o200k_base")
        .encode_with_special_tokens(text)
        .len()
}

fn compact(value: &Value) -> String {
    serde_json::to_string(value).unwrap()
}

fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

// ------------------------------------------------------------- the listeners

/// `keeper-cli serve` on a fresh state; killed and reaped on drop, a
/// failed start included.
struct Serve {
    _child: Reaped,
    state: tempfile::TempDir,
}

impl Serve {
    fn start(writes: &str) -> Self {
        let state = private_dir();
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_keeper-cli"))
            .args(["--json", "serve", "--state"])
            .arg(state.path())
            .args([
                "--url",
                URL,
                "--database",
                "d1",
                "--actor",
                "a1",
                "--client",
                "c1",
            ])
            .args(["--writes", writes])
            .env("KEEPER_GRAPH_TOKEN", "t")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn serve");
        let mut child = Reaped(child);
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("\"serving\""), "serve did not start: {line}");
        Self {
            _child: child,
            state,
        }
    }

    fn path(&self) -> &Path {
        self.state.path()
    }
}

/// The app's runtime in its test composition (SR-14), its wire on; killed
/// and reaped on drop, a failed start included.
struct AppStart {
    _child: Reaped,
    data: tempfile::TempDir,
}

impl AppStart {
    fn start(writes: &str) -> Self {
        let data = private_dir();
        let conn = rusqlite::Connection::open(data.path().join("keeper.db")).unwrap();
        conn.execute(
            "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )
        .unwrap();
        for (key, value) in [
            ("wire.enabled", "1"),
            ("wire.writes", writes),
            ("wire.domains", r#"[{"server":"local","domain":"a"}]"#),
        ] {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)",
                [key, value],
            )
            .unwrap();
        }
        drop(conn);
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_keeper-cli"))
            .args(["--json", "debug", "app-start", "--data"])
            .arg(data.path())
            .args(["--database", "a", "--for-ms", "60000"])
            .env_remove("KEEPER_WIRE_DEBUG_ON")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn app-start");
        let child = Reaped(child);
        let socket = data.path().join("wire/wire.sock");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !socket.exists() {
            assert!(Instant::now() < deadline, "the app's socket never appeared");
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            _child: child,
            data,
        }
    }
}

/// A fixture dispatcher behind a real `keeper-wire` server.
#[derive(Default)]
struct Fixture {
    /// 100 more operations in the catalogue (B6).
    extra: AtomicBool,
    /// The capabilities changed after the program started (AC2).
    changed: AtomicBool,
    // Change launcher evidence while a specified wire response is pending.
    change_binding: Mutex<Option<(&'static str, PathBuf)>>,
    decision: Mutex<Option<Value>>,
    graph_reply: Mutex<Option<Value>>,
    evidence_reply: Mutex<Option<Value>>,
    /// The doors calls came through.
    doors: Mutex<Vec<RtDoor>>,
    barrier: Option<tokio::sync::Barrier>,
    /// The `limit` of every `graph.history` call, as asked.
    asked: Mutex<Vec<Option<u64>>>,
}

const ROWS: usize = 120;
const BODY_CHARS: usize = 30_000;

fn body() -> String {
    // Multi-byte characters, so a page must cut on a character boundary.
    "keeper ż🙂 ".repeat(BODY_CHARS / 10)
}

/// The fixture's retained history: more events than `graph.history`'s
/// default page of 100, each about a kilobyte.
const EVENTS: u64 = 120;

/// One page of the fixture's history, as `graph.history` pages: every
/// event in `(after, scanned_through]`, at most `limit`; a full page ends
/// at its last event, a short one at the head.
fn history(after: u64, limit: u64) -> Value {
    let last = after.saturating_add(limit).min(EVENTS);
    let events: Vec<Value> = (after + 1..=last)
        .map(|seq| {
            json!({
                "event": {"graph_seq": seq.to_string(), "id": format!("e{seq}")},
                "ops": [{"note": "history ".repeat(120)}],
            })
        })
        .collect();
    let scanned = if events.len() as u64 == limit {
        last
    } else {
        after.max(EVENTS)
    };
    json!({"ok": true, "page": {"events": events, "scanned_through": scanned.to_string()}})
}

const FX_OPS: &[(&str, Kind, &str, &str)] = &[
    ("graph.context_map", Kind::Query, "read", "bound map"),
    ("graph.context_query", Kind::Query, "read", "bound query"),
    ("graph.context_check", Kind::Query, "read", "bound check"),
    (
        "graph.context_future",
        Kind::Query,
        "read",
        "future bound read",
    ),
    (
        "app.capabilities",
        Kind::Query,
        "read",
        "what this keeper can do",
    ),
    (
        "app.domains",
        Kind::Query,
        "read",
        "the domains a wire caller may reach",
    ),
    (
        "graph.apply",
        Kind::Command,
        "write",
        "send a change to the graph",
    ),
    (
        "graph.history",
        Kind::Query,
        "read",
        "one page of retained history",
    ),
    ("fx.body", Kind::Query, "read", "one long body"),
    ("fx.rows", Kind::Query, "read", "a list of 120 rows"),
    ("fx.stream", Kind::Stream, "read", "a stream of rows"),
    ("fx.wait", Kind::Query, "read", "answers once 16 calls wait"),
];

struct FixtureDispatch(Arc<Fixture>);

impl FixtureDispatch {
    fn ops(&self) -> Vec<(String, Kind, &'static str, String)> {
        let mut ops: Vec<_> = FX_OPS
            .iter()
            .filter(|(id, ..)| !(self.0.changed.load(Ordering::SeqCst) && *id == "graph.history"))
            .map(|(id, k, e, s)| ((*id).to_owned(), *k, *e, (*s).to_owned()))
            .collect();
        if self.0.extra.load(Ordering::SeqCst) {
            for n in 0..100 {
                ops.push((
                    format!("fx.extra{n:03}"),
                    Kind::Query,
                    "read",
                    format!("an added fixture operation, number {n}"),
                ));
            }
        }
        ops.sort_by(|a, b| a.0.cmp(&b.0));
        ops
    }
}

impl Dispatch for FixtureDispatch {
    fn app_version(&self) -> String {
        "0.0.0-fixture".into()
    }
    fn catalogue_digest(&self) -> String {
        "fixture-digest".into()
    }
    fn kind(&self, _door: RtDoor, operation: &str) -> Option<Kind> {
        if matches!(
            operation,
            "files.context_read"
                | "files.context_check"
                | "files.context_evidence"
                | "files.context_release"
        ) {
            return Some(Kind::Query);
        }
        self.ops()
            .into_iter()
            .find(|(id, ..)| id == operation)
            .map(|(_, k, ..)| k)
    }
    fn call(
        &self,
        door: RtDoor,
        _call_id: &str,
        operation: &str,
        input: Value,
    ) -> Pin<Box<dyn std::future::Future<Output = Reply> + Send>> {
        self.0.doors.lock().unwrap().push(door);
        let fx = Arc::clone(&self.0);
        let available: Vec<Value> = self
            .ops()
            .iter()
            .map(|(id, ..)| json!({"id": id, "available": true}))
            .collect();
        let operation = operation.to_owned();
        Box::pin(async move {
            if let Some((stage, path)) = fx.change_binding.lock().unwrap().as_ref() {
                if *stage == operation {
                    fs::write(
                        path,
                        json!({"server":BINDING_URL,"domain":"private","execution_id":"other"})
                            .to_string(),
                    )
                    .unwrap();
                }
            }
            match operation.as_str() {
                "graph.context_map"
                    if input == bound_context(json!({}))
                        || input == bound_context(root_args())
                        || input
                            == bound_context(
                                json!({"revision":REVISION,"continuation":"next"}),
                            ) =>
                {
                    Ok(fx
                        .graph_reply
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(map_answer))
                }
                "graph.context_query"
                    if input == bound_context(query_args())
                        || input == bound_context(incoming_args()) =>
                {
                    Ok(fx
                        .graph_reply
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(query_answer))
                }
                "files.context_evidence"
                    if input
                        == bound_context(json!({
                            "request":{"action":"assemble","query":"Harbor","budget":4096,"limit":5}
                        })) =>
                {
                    Ok(fx
                        .evidence_reply
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(evidence_answer))
                }
                "files.context_check" | "graph.context_check" | "files.context_release" => {
                    let expected = if operation == "files.context_check" {
                        json!({
                            "target":{"server":PAIRED_URL,"domain":"private"},"execution_id":"bound",
                            "entry_id":"source","revision":"7","content_id":context_answer()["citation"]["content_id"]
                        })
                    } else if operation == "files.context_release" {
                        bound_context(json!({"revision":"d".repeat(64)}))
                    } else {
                        bound_context(json!({"revision":REVISION}))
                    };
                    if input != expected {
                        return Err(OpError::new(ErrorCode::Refused, "wrong_binding", ""));
                    }
                    let decision = fx
                        .decision
                        .lock()
                        .unwrap()
                        .clone()
                        .unwrap_or_else(|| json!({"allowed":true}));
                    if decision.is_null() {
                        return Err(OpError::new(
                            ErrorCode::Unavailable,
                            "offline",
                            "internal detail",
                        ));
                    }
                    Ok(decision)
                }
                "files.context_read"
                    if input
                        == json!({"target":{"server":PAIRED_URL,"domain":"private"},"execution_id":"bound","entry_id":"source"}) =>
                {
                    Ok(context_answer())
                }
                "app.capabilities" => Ok(json!({"platform": "linux", "operations": available})),
                "app.domains" => Ok(json!({"domains": [{"server": "local", "domain": "a"}]})),
                "graph.history" => match input.pointer("/target/domain").and_then(Value::as_str) {
                    Some("a") => {
                        let after = input["after"].as_str().map_or(0, |a| a.parse().unwrap());
                        let limit = input["limit"].as_u64();
                        fx.asked.lock().unwrap().push(limit);
                        Ok(history(after, limit.unwrap_or(100)))
                    }
                    _ => Err(OpError::new(ErrorCode::NotFound, "unknown_domain", "")),
                },
                "graph.apply" => Err(OpError::new(ErrorCode::Refused, "serve_no_proposals", "")),
                "fx.rows" => Ok(json!({
                    "rows": (0..ROWS).map(|n| json!({"n": n, "title": format!("row {n}")})).collect::<Vec<_>>(),
                })),
                "fx.body" => Ok(json!({"title": "a long body", "text": body()})),
                "fx.wait" => {
                    if let Some(barrier) = &fx.barrier {
                        barrier.wait().await;
                    }
                    Ok(json!({"echo": input}))
                }
                _ => Err(OpError::new(ErrorCode::NotFound, "unknown_operation", "")),
            }
        })
    }
    fn watch(&self, _door: RtDoor, _operation: &str, _input: Value) -> Stream {
        Box::pin(futures_once())
    }
    fn describe(&self, _door: RtDoor, detail: Detail) -> Vec<OperationEntry> {
        let full = detail == Detail::Full;
        self.ops()
            .into_iter()
            .map(|(id, kind, effect, summary)| OperationEntry {
                write_as: (effect == "write").then(|| "refused".to_owned()),
                page: (id == "graph.history").then(|| OperationPage {
                    cursor: "/after".to_owned(),
                    limit: "/limit".to_owned(),
                    next: "/page/scanned_through".to_owned(),
                }),
                input_schema: full.then(|| json!({"type": "object"})),
                output_schema: full.then(|| json!({"type": "object"})),
                id,
                kind: kind.as_str().to_owned(),
                effect: effect.to_owned(),
                summary,
                hosted: None,
            })
            .collect()
    }
}

fn futures_once() -> impl futures_core::Stream<Item = Reply> + Send {
    struct Empty;
    impl futures_core::Stream for Empty {
        type Item = Reply;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Reply>> {
            Poll::Ready(None)
        }
    }
    Empty
}

struct FixtureListener {
    server: Option<Server>,
    fixture: Arc<Fixture>,
    dir: tempfile::TempDir,
}

impl FixtureListener {
    fn start(fixture: Fixture) -> Self {
        let dir = private_dir();
        let fixture = Arc::new(fixture);
        let mut this = Self {
            server: None,
            fixture,
            dir,
        };
        this.restart();
        this
    }

    fn restart(&mut self) {
        let lock = Arc::new(DataLock::acquire(self.dir.path(), "mcp fixture").expect("lock"));
        let dispatch: Arc<dyn Dispatch> = Arc::new(FixtureDispatch(Arc::clone(&self.fixture)));
        self.server = Some(
            Server::start(lock, dispatch, Limits::default(), Hooks::default()).expect("serve"),
        );
    }

    async fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }
}

/// A directory whose `wire/wire.sock` forwards every connection to
/// `target`, counting the connections it accepted.
fn counting_proxy(target: PathBuf) -> (tempfile::TempDir, Arc<AtomicUsize>) {
    let dir = private_dir();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("wire"))
        .unwrap();
    let listener = tokio::net::UnixListener::bind(dir.path().join("wire/wire.sock")).unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            let target = target.clone();
            tokio::spawn(async move {
                let mut outbound = tokio::net::UnixStream::connect(target).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
            });
        }
    });
    (dir, accepted)
}

/// A listener that shares no envelope version: it answers every `hello`
/// with `close`, serving `keeper.wire.v2` only (H9).
fn other_version() -> tempfile::TempDir {
    let dir = private_dir();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("wire"))
        .unwrap();
    let listener = tokio::net::UnixListener::bind(dir.path().join("wire/wire.sock")).unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
                let close = json!({"type": "close", "wire": ["keeper.wire.v2"], "error": {
                    "code": "INVALID_ARGUMENT", "message": "no envelope version in common",
                    "retryable": false, "field": "/wire"}});
                let _ = write.write_all(format!("{close}\n").as_bytes()).await;
            });
        }
    });
    dir
}

// -------------------------------------------------------------- the checks

const FIXED: [&str; 3] = ["search_operations", "describe_operation", "call_operation"];

fn names(list: &Value) -> Vec<String> {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

fn tool<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("no tool {name}"))
}

/// AC4: a result validates against its tool's `outputSchema` (JSON Schema
/// 2020-12), and its text is the same value as compact JSON (W7 (b)'s rule
/// as decided: the data goes in the text block; B5's 200-byte line applies
/// only where the structured shape holds, which no observed client gave).
fn check_shape(list: &Value, tool_name: &str, result: &CallToolResult) {
    let meta = serde_json::to_value(&result.meta).unwrap();
    assert_eq!(meta["trust"], "untrusted", "{tool_name}: meta.trust");
    if is_error(result) {
        assert!(
            result.structured_content.is_none(),
            "{tool_name}: an error is text"
        );
        return;
    }
    let value = structured(result);
    let schema = tool(list, tool_name)["outputSchema"].clone();
    let validator = jsonschema::draft202012::new(&schema).expect("outputSchema compiles");
    assert!(
        validator.is_valid(&value),
        "{tool_name}: {value} does not validate against {schema}"
    );
    assert_eq!(
        text(result),
        compact(&value),
        "{tool_name}: the text is the data"
    );
    assert_eq!(result.content.len(), 1, "{tool_name}: one text block");
    assert!(
        !serde_json::to_string(&result.content)
            .unwrap()
            .contains("resource_link"),
        "{tool_name}: no resource_link without a file"
    );
}

fn print_figure(what: &str, bytes: usize, text: &str) {
    println!("{what}: {bytes} bytes, {} o200k_base tokens", tokens(text));
}

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/mcp")
        .join(name)
}

fn check_golden(name: &str, transcript: &str) {
    let path = golden_path(name);
    if std::env::var_os("KEEPER_WRITE_MCP_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, transcript).unwrap();
        return;
    }
    let golden = fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{}: rerun with KEEPER_WRITE_MCP_GOLDEN=1", path.display()));
    assert_eq!(
        transcript, golden,
        "{name} differs from its golden transcript"
    );
}

/// Every tool the program offers, each called once with fixed arguments.
async fn call_every_tool(door: &McpDoor, list: &Value) {
    for name in names(list) {
        let args = match name.as_str() {
            "search_operations" => json!({"query": "graph history"}),
            "describe_operation" => json!({"operation": "graph.history"}),
            "call_operation" => json!({"operation": "app.domains", "arguments": {}}),
            "graph_history" => json!({"target": {"server": URL, "domain": "d1"}}),
            _ => json!({}),
        };
        let result = door.call(&name, args).await;
        check_shape(list, &name, &result);
    }
}

// ------------------------------------------------------------------ AC1, AC2

async fn transcript_run(mode: Mode, listener: Option<&Path>) -> (String, String) {
    let empty = private_dir();
    let state = listener.unwrap_or(empty.path());
    let door = McpDoor::start(state, mode).await;
    let expected = match mode {
        Mode::Discover => "2026-07-28",
        Mode::Initialize => "2025-11-25",
    };
    assert_eq!(door.protocol(), expected);
    let list = door.tools().await;
    call_every_tool(&door, &list).await;
    let tools_line = door.log.answer_to("tools/list");
    let normalised = door.log.normalised();
    door.close().await;
    (normalised, tools_line)
}

/// AC1: the official SDK's client in both lifecycle modes, against no
/// listener and against `keeper-cli serve`; every line both ways matches
/// its golden transcript. AC2: two runs give byte-identical `tools/list`.
#[tokio::test(flavor = "multi_thread")]
async fn ac1_ac2_golden_transcripts() {
    let serve = Serve::start("refuse");
    for (mode, tag) in [
        (Mode::Discover, "discover"),
        (Mode::Initialize, "initialize"),
    ] {
        let (fixed, _) = transcript_run(mode, None).await;
        check_golden(&format!("{tag}-fixed.jsonl"), &fixed);
        let (pinned, first) = transcript_run(mode, Some(serve.path())).await;
        check_golden(&format!("{tag}-pinned.jsonl"), &pinned);
        let (_, second) = transcript_run(mode, Some(serve.path())).await;
        assert_eq!(
            first, second,
            "{tag}: tools/list is not byte-identical across runs"
        );
    }
}

/// AC2: a listener whose capabilities change while the program runs does
/// not change the program's `tools/list`.
#[tokio::test(flavor = "multi_thread")]
async fn ac2_a_changing_listener_does_not_change_the_list() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let before = door.tools().await;
    assert!(names(&before).contains(&"graph_history".to_owned()));
    fx.fixture.changed.store(true, Ordering::SeqCst);
    fx.fixture.extra.store(true, Ordering::SeqCst);
    let after = door.tools().await;
    assert_eq!(compact(&before["result"]), compact(&after["result"]));
    // The change is real: a program started now decides another surface.
    let fresh = McpDoor::start(fx.path(), Mode::Discover).await;
    assert!(!names(&fresh.tools().await).contains(&"graph_history".to_owned()));
    fresh.close().await;
    door.close().await;
}

// ----------------------------------------------------------------------- AC3

/// B1: the `tools` array of each surface, the fixed three together, each
/// pinned tool and each description.
#[tokio::test(flavor = "multi_thread")]
async fn b1_the_tools_array() {
    let serve = Serve::start("refuse");
    let empty = private_dir();
    for (surface, state) in [("fixed", empty.path()), ("pinned", serve.path())] {
        let door = McpDoor::start(state, Mode::Discover).await;
        let list = door.tools().await;
        let tools = compact(&list["result"]["tools"]);
        print_figure(&format!("B1 tools array, {surface}"), tools.len(), &tools);
        assert!(
            tools.len() <= 8_192,
            "B1: {surface} tools array {} > 8192",
            tools.len()
        );
        let fixed: Vec<&Value> = FIXED.iter().map(|n| tool(&list, n)).collect();
        let fixed_bytes = compact(&json!(fixed));
        print_figure("B1 fixed three", fixed_bytes.len(), &fixed_bytes);
        assert!(
            fixed_bytes.len() <= 3_600,
            "B1: fixed three {} > 3600",
            fixed_bytes.len()
        );
        for t in list["result"]["tools"].as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            let description = t["description"].as_str().unwrap();
            let chars = description.chars().count();
            assert!(
                chars <= 600,
                "B1: {name}'s description {chars} > 600 characters"
            );
            if !FIXED.contains(&name) {
                let bytes = compact(t);
                print_figure(&format!("B1 pinned {name}"), bytes.len(), &bytes);
                assert!(
                    bytes.len() <= 1_400,
                    "B1: pinned {name} {} > 1400",
                    bytes.len()
                );
            }
        }
        if surface == "pinned" {
            assert_eq!(names(&list)[3..], ["graph_history", "app_domains"]);
        }
        door.close().await;
    }
}

/// What B2 to B4 count: W7 (b) put the data in the text block, so the
/// text alone, as the program wrote it.
fn counted(line: &str) -> String {
    let value: Value = serde_json::from_str(line).unwrap();
    value["result"]["content"][0]["text"]
        .as_str()
        .expect("a text block")
        .to_owned()
}

/// B2: a default `search_operations` page of 10 matches.
#[tokio::test(flavor = "multi_thread")]
async fn b2_a_search_page() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "graph"}))
            .await,
    );
    assert_eq!(page["operations"].as_array().unwrap().len(), 10);
    let text = counted(&door.last_call_line());
    print_figure("B2 search page", text.len(), &text);
    assert!(text.len() <= 2_400, "B2: {} > 2400", text.len());
    door.close().await;
}

/// 123.7-AC5 (accounts): `search_operations` finds the accounts module's
/// operation, a read, through the same door whose tool list did not grow.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_accounts_module() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "accounts domains"}))
            .await,
    );
    let found: Vec<(&str, &str)> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| (op["id"].as_str().unwrap(), op["effect"].as_str().unwrap()))
        .collect();
    assert!(found.contains(&("accounts.domains", "read")), "{found:?}");
    door.close().await;
}

/// 123.7-AC5 (jobs): `search_operations` finds the jobs module's four
/// operations with their effects, through the same door whose tool list did
/// not grow.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_jobs_module() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "jobs"}))
            .await,
    );
    let found: Vec<(&str, &str)> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| (op["id"].as_str().unwrap(), op["effect"].as_str().unwrap()))
        .collect();
    for expected in [
        ("jobs.ls", "read"),
        ("jobs.show", "read"),
        ("jobs.submit", "write"),
        ("jobs.cancel", "write"),
    ] {
        assert!(found.contains(&expected), "{expected:?} not in {found:?}");
    }
    door.close().await;
}

/// 123.8-AC4: through the app's test composition (the adapter over a real
/// `Hq`), `search_operations` finds the sessions module's reads and its
/// write, and never the stream `sessions.follow`.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_sessions_module_but_not_its_stream() {
    let world = adapter::support::world().await;
    let state = private_dir();
    let host = adapter::support::TestHost::new(&[adapter::support::TGDRIVE]);
    let vaults = Arc::new(adapter::support::DirVaults { vaults: Vec::new() });
    let server = adapter::listen(state.path(), &world, vaults, host);
    let door = McpDoor::start(state.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "sessions"}))
            .await,
    );
    let found: Vec<&str> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["id"].as_str().unwrap())
        .collect();
    for expected in ["sessions.list", "sessions.read", "sessions.send"] {
        assert!(found.contains(&expected), "{expected} not in {found:?}");
    }
    assert!(!found.contains(&"sessions.follow"), "{found:?}");
    door.close().await;
    server.stop().await;
}

/// 123.7-AC5 (files): `search_operations` finds the files module's
/// operations with their effects, through the same door whose tool list did
/// not grow.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_files_module() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "files", "limit": 20}))
            .await,
    );
    let found: Vec<(&str, &str)> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| (op["id"].as_str().unwrap(), op["effect"].as_str().unwrap()))
        .collect();
    for id in [
        "files.context_read",
        "files.context_check",
        "files.context_evidence",
        "files.context_release",
    ] {
        assert!(!found.iter().any(|(found, _)| *found == id));
        for tool in ["describe_operation", "call_operation"] {
            let result = door.call(tool, json!({"operation":id})).await;
            assert!(is_error(&result));
            assert!(text(&result).contains("NOT_FOUND"));
        }
    }
    for detail in ["full", "concise"] {
        let mut args = json!({"operation":"app.capabilities","detail":detail,"arguments":{}});
        let mut saw_public = false;
        loop {
            let result = door.call("call_operation", args.clone()).await;
            assert!(!is_error(&result));
            assert!(!door.last_call_line().contains("files.context_"));
            saw_public |= text(&result).contains("files.get");
            let Some(cursor) = structured(&result)["next_cursor"]
                .as_str()
                .map(str::to_owned)
            else {
                break;
            };
            args["cursor"] = json!(cursor);
        }
        assert!(saw_public);
    }
    for expected in [
        ("files.drives", "read"),
        ("files.ls", "read"),
        ("files.get", "read"),
        ("files.put", "write"),
        ("files.move", "write"),
        ("files.delete", "write"),
    ] {
        assert!(found.contains(&expected), "{expected:?} not in {found:?}");
    }
    door.close().await;
}

/// B3's ceiling for every operation but those below.
const B3: usize = 6_000;

/// B3's ceiling for an operation whose input carries graph's change schema
/// (owner's ruling, 2026-12-01: 7 168 for these, 6 000 for the rest): that
/// schema alone is over [`B3`].
const B3_CHANGE: usize = 7_168;

/// The operations whose input carries graph's change schema.
const CHANGE_CARRYING: &[&str] = &["graph.apply", "graph.enqueue", "graph.propose"];

/// B3: `describe_operation` of every operation in the catalogue.
#[tokio::test(flavor = "multi_thread")]
async fn b3_describe_every_operation() {
    let app = AppStart::start("apply");
    let door = McpDoor::start(app.data.path(), Mode::Discover).await;
    let mut ids = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"query": "", "limit": 20});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = structured(&door.call("search_operations", args).await);
        for op in page["operations"].as_array().unwrap() {
            ids.push(op["id"].as_str().unwrap().to_owned());
        }
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert!(ids.len() >= 20, "the whole catalogue: {ids:?}");
    for id in &ids {
        door.call("describe_operation", json!({"operation": id}))
            .await;
        let bytes = counted(&door.last_call_line());
        print_figure(&format!("B3 describe {id}"), bytes.len(), &bytes);
        if CHANGE_CARRYING.contains(&id.as_str()) {
            assert!(
                bytes.len() > B3,
                "B3: {id} now fits {B3}; drop it from CHANGE_CARRYING"
            );
            assert!(
                bytes.len() <= B3_CHANGE,
                "B3: {id} {} > {B3_CHANGE}",
                bytes.len()
            );
        } else {
            assert!(bytes.len() <= B3, "B3: {id} {} > {B3}", bytes.len());
        }
    }
    door.close().await;
}

/// B4: a default (`concise`) result of every read in the fixture, the text
/// alone carrying the data; `full` with a cursor beyond.
#[tokio::test(flavor = "multi_thread")]
async fn b4_call_results() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    for op in [
        "app.capabilities",
        "app.domains",
        "graph.history",
        "fx.rows",
        "fx.body",
    ] {
        let args =
            json!({"operation": op, "arguments": {"target": {"server": "local", "domain": "a"}}});
        let result = door.call("call_operation", args).await;
        assert!(!is_error(&result), "{op}: {}", text(&result));
        let text = text(&result);
        print_figure(&format!("B4 concise {op}"), text.len(), &text);
        assert!(
            text.len() <= 8_000,
            "B4: concise {op} {} > 8000",
            text.len()
        );
    }
    let result = door
        .call(
            "call_operation",
            json!({"operation": "fx.body", "arguments": {}, "detail": "full"}),
        )
        .await;
    let text = text(&result);
    print_figure("B4 full fx.body", text.len(), &text);
    assert!(text.len() <= 40_000, "B4: full {} > 40000", text.len());
    assert!(
        structured(&result)["next_cursor"].is_string(),
        "B4: a cursor beyond"
    );
    door.close().await;
}

/// B5: the text line of every result follows the rule decided (see
/// `check_shape`); where the structured shape held it would be a line of
/// at most 200 bytes, which W7 (b) gave no client to rely on.
#[tokio::test(flavor = "multi_thread")]
async fn b5_the_text_rule() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    for (name, args) in [
        ("search_operations", json!({"query": "fx"})),
        ("describe_operation", json!({"operation": "fx.rows"})),
        (
            "call_operation",
            json!({"operation": "fx.rows", "arguments": {}}),
        ),
        (
            "graph_history",
            json!({"target": {"server": "local", "domain": "a"}}),
        ),
        ("app_domains", json!({})),
    ] {
        let result = door.call(name, args).await;
        assert!(!is_error(&result), "{name}: {}", text(&result));
        check_shape(&list, name, &result);
        let line = text(&result);
        print_figure(&format!("B5 text {name}"), line.len(), &line);
    }
    door.close().await;
}

/// B6: 100 more operations in the catalogue change `tools/list` by 0 bytes.
#[tokio::test(flavor = "multi_thread")]
async fn b6_the_list_does_not_grow() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let _ = door.tools().await;
    let before = door.log.answer_to("tools/list");
    door.close().await;
    fx.fixture.extra.store(true, Ordering::SeqCst);
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let _ = door.tools().await;
    let after = door.log.answer_to("tools/list");
    let all = structured(
        &door
            .call("search_operations", json!({"query": "extra", "limit": 20}))
            .await,
    );
    assert_eq!(
        all["operations"].as_array().unwrap().len(),
        20,
        "the added operations exist"
    );
    door.close().await;
    let delta = after.len().abs_diff(before.len());
    println!(
        "B6 tools/list bytes: {} then {}, delta {delta}",
        before.len(),
        after.len()
    );
    assert_eq!(after, before, "B6: tools/list changed with the catalogue");
}

// ----------------------------------------------------------------------- AC4

/// AC4: 120 rows paged by the cursor, none lost or repeated; an unknown
/// cursor, or one of another call, is a tool error; an oversized body is
/// paged, cut on characters, and carries no `resource_link`.
#[tokio::test(flavor = "multi_thread")]
async fn ac4_paging_by_cursor() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({"operation": "fx.rows", "arguments": {}});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let result = door.call("call_operation", args).await;
        check_shape(&list, "call_operation", &result);
        let page = structured(&result);
        let rows = page["result"]["rows"].as_array().unwrap();
        assert!(rows.len() <= 10, "concise keeps at most ten items");
        seen.extend(rows.iter().map(|r| r["n"].as_u64().unwrap()));
        pages += 1;
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(pages, 12);
    assert_eq!(
        seen,
        (0..ROWS as u64).collect::<Vec<_>>(),
        "no row lost or repeated"
    );

    let first = structured(
        &door
            .call(
                "call_operation",
                json!({"operation": "fx.rows", "arguments": {}}),
            )
            .await,
    );
    let theirs = first["next_cursor"].as_str().unwrap();
    for (args, why) in [
        (
            json!({"operation": "fx.rows", "arguments": {}, "cursor": "bm90LWEtY3Vyc29y"}),
            "unknown",
        ),
        (
            json!({"operation": "fx.rows", "arguments": {}, "cursor": "%%%"}),
            "not base64",
        ),
        (
            json!({"operation": "fx.rows", "arguments": {"x": 1}, "cursor": theirs}),
            "another call",
        ),
        (
            json!({"operation": "fx.body", "arguments": {}, "cursor": theirs}),
            "another operation",
        ),
    ] {
        let result = door.call("call_operation", args).await;
        assert!(is_error(&result), "{why}: a tool error");
        assert!(
            text(&result).starts_with("INVALID_ARGUMENT: cursor"),
            "{why}: {}",
            text(&result)
        );
    }

    let mut collected = String::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({"operation": "fx.body", "arguments": {}});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let result = door.call("call_operation", args).await;
        check_shape(&list, "call_operation", &result);
        let page = structured(&result);
        assert_eq!(page["result"]["title"], "a long body");
        collected.push_str(page["result"]["text"].as_str().unwrap());
        pages += 1;
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert!(
        pages > 1,
        "the body exceeds the default ceiling and is paged"
    );
    assert_eq!(collected, body(), "the pages give the body back whole");
    door.close().await;
}

/// The `graph_seq` of every event of a `graph.history` answer.
fn seqs(answer: &Value) -> Vec<u64> {
    answer["page"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"]["graph_seq"].as_str().unwrap().parse().unwrap())
        .collect()
}

/// AC4 (T1) on the real dispatcher: what the door asks before every call,
/// `describe` of one operation at `concise` through `door: mcp`, says how
/// each graph read pages, in `keeper-cli serve` and in the app's
/// composition alike; an operation that does not page says nothing. Without
/// it the door falls back to slicing one default page of the answer.
#[tokio::test(flavor = "multi_thread")]
async fn ac4_the_dispatcher_says_how_an_operation_pages() {
    use keeper_wire_api::client::Client;
    use keeper_wire_api::{Describe, Door as WireDoor};

    let serve = Serve::start("refuse");
    let app = AppStart::start("refuse");
    let page = |next: &str| OperationPage {
        cursor: "/after".to_owned(),
        limit: "/limit".to_owned(),
        next: next.to_owned(),
    };
    for (listener, data) in [("serve", serve.path()), ("app", app.data.path())] {
        let client = Client::connect(data, "ac4").await.expect("dial");
        for (id, expected) in [
            ("graph.history", Some(page("/page/scanned_through"))),
            ("graph.outline", Some(page("/page/after"))),
            ("app.domains", None),
        ] {
            let described = client
                .describe(Describe {
                    operation: Some(id.to_owned()),
                    detail: Some(Detail::Concise),
                    door: Some(WireDoor::Mcp),
                    ..Describe::default()
                })
                .await
                .expect("describe");
            let entry = described
                .operations
                .into_iter()
                .find(|entry| entry.id == id)
                .unwrap_or_else(|| panic!("{listener}: {id} is not described"));
            assert_eq!(entry.page, expected, "{listener}: {id}'s page");
        }
    }
}

/// AC4 (T1): an operation that pages itself is paged by its own cursor,
/// through its pinned tool and through `call_operation`. `concise` asks it
/// for at most ten items, a page over the bytes is asked again with fewer,
/// and all 120 events come back once each, past the operation's default
/// page of 100.
#[tokio::test(flavor = "multi_thread")]
async fn ac4_an_operation_that_pages_itself() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    let target = json!({"server": "local", "domain": "a"});
    let every: Vec<u64> = (1..=EVENTS).collect();

    // The pinned tool answers the operation's own page; its
    // `scanned_through` is the next page's `after`.
    let mut seen = Vec::new();
    let mut after: Option<Value> = None;
    for pages in 1.. {
        assert!(pages <= 60, "graph_history never ends");
        let mut args = json!({"target": target});
        if let Some(after) = &after {
            args["after"] = after.clone();
        }
        let result = door.call("graph_history", args).await;
        assert!(!is_error(&result), "{}", text(&result));
        check_shape(&list, "graph_history", &result);
        let bytes = text(&result).len();
        assert!(bytes <= 8_000, "graph_history: {bytes} > 8000");
        let page = structured(&result);
        let got = seqs(&page);
        assert!(got.len() <= 10, "graph_history: {} events > 10", got.len());
        if got.is_empty() {
            break;
        }
        seen.extend(got);
        after = Some(page["page"]["scanned_through"].clone());
    }
    assert_eq!(seen, every, "graph_history: no event lost or repeated");

    for (detail, items, ceiling) in [("concise", 10, 8_000), ("full", usize::MAX, 40_000)] {
        if detail == "full" {
            let asked = std::mem::take(&mut *fx.fixture.asked.lock().unwrap());
            assert!(
                asked.iter().all(|limit| limit.is_some_and(|l| l <= 10)),
                "concise asks the operation for at most ten: {asked:?}"
            );
        }
        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        for pages in 1.. {
            assert!(pages <= 60, "{detail}: the cursor never ends");
            let mut args = json!({
                "operation": "graph.history",
                "arguments": {"target": target},
                "detail": detail,
            });
            if let Some(c) = &cursor {
                args["cursor"] = json!(c);
            }
            let result = door.call("call_operation", args).await;
            assert!(!is_error(&result), "{detail}: {}", text(&result));
            check_shape(&list, "call_operation", &result);
            let bytes = text(&result).len();
            assert!(bytes <= ceiling, "{detail}: {bytes} > {ceiling}");
            let page = structured(&result);
            let got = seqs(&page["result"]);
            assert!(got.len() <= items, "{detail}: {} events", got.len());
            seen.extend(got);
            match page["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(seen, every, "{detail}: no event lost or repeated");
    }
    door.close().await;
}

// ----------------------------------------------------------------------- AC5

fn search_lines(page: &Value) -> Vec<Value> {
    page["operations"].as_array().unwrap().clone()
}

async fn whole_catalogue(door: &McpDoor) -> Vec<Value> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"query": "", "limit": 20});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = structured(&door.call("search_operations", args).await);
        all.extend(search_lines(&page));
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    all
}

/// AC5 on the app's test composition with the device's mode `apply`: the
/// door's write becomes a proposal (`write_as`, the door's cap, m3), a
/// write with no proposal form answers `REFUSED`, and no `decide` or
/// `secret` operation is ever listed.
#[tokio::test(flavor = "multi_thread")]
async fn ac5_app_composition_caps_the_door_at_propose() {
    let app = AppStart::start("apply");
    let door = McpDoor::start(app.data.path(), Mode::Discover).await;
    let apply = structured(
        &door
            .call("describe_operation", json!({"operation": "graph.apply"}))
            .await,
    );
    assert_eq!(
        apply["write_as"], "proposal",
        "graph.apply becomes a proposal: {apply}"
    );
    let catalogue = whole_catalogue(&door).await;
    for line in &catalogue {
        assert!(
            line["effect"] == "read" || line["effect"] == "write",
            "never listed: {line}"
        );
        assert_ne!(line["write_as"], "change", "the door never applies: {line}");
    }
    for id in [
        "graph.decide",
        "graph.discard",
        "graph.acknowledge",
        "graph.reverse",
    ] {
        assert!(catalogue.iter().all(|l| l["id"] != id), "{id} is listed");
        let described = door
            .call("describe_operation", json!({"operation": id}))
            .await;
        assert!(is_error(&described) && text(&described).starts_with("NOT_FOUND"));
    }
    let sync = door
        .call(
            "call_operation",
            json!({"operation": "graph.sync", "arguments": {"target": {"server": "local", "domain": "a"}}}),
        )
        .await;
    assert!(is_error(&sync));
    assert_eq!(
        text(&sync),
        "REFUSED: this change cannot be made as a proposal"
    );
    door.close().await;
}

/// AC5 on `keeper-cli serve --writes apply`: `describe_operation` of a
/// write says it is refused there; a domain the listener does not list
/// answers `NOT_FOUND` exactly as a name that is no domain.
#[tokio::test(flavor = "multi_thread")]
async fn ac5_serve_refuses_the_door_every_write() {
    let serve = Serve::start("apply");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let apply = structured(
        &door
            .call("describe_operation", json!({"operation": "graph.apply"}))
            .await,
    );
    assert_eq!(apply["write_as"], "refused");
    for line in whole_catalogue(&door).await {
        if line["effect"] == "write" {
            assert_eq!(line["write_as"], "refused", "{line}");
        }
        assert!(
            line["effect"] == "read" || line["effect"] == "write",
            "{line}"
        );
    }
    let history = |domain: &str| json!({"operation": "graph.history", "arguments": {"target": {"server": URL, "domain": domain}}});
    let unlisted = door.call("call_operation", history("d1")).await;
    let no_domain = door.call("call_operation", history("nosuchdomain")).await;
    assert!(is_error(&unlisted));
    assert!(text(&unlisted).starts_with("NOT_FOUND: "));
    assert_eq!(text(&unlisted), text(&no_domain));
    door.close().await;
}

/// AC5: the program passes a listener's refusal on as a tool error with its
/// sentence, answers a listed domain, sends every call with `door: mcp`,
/// and offers no stream: `search_operations` omits it and a call of it is
/// `NOT_FOUND`, the answer an unknown id gets.
#[tokio::test(flavor = "multi_thread")]
async fn ac5_the_door_relays_and_offers_no_stream() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let refused = door
        .call(
            "call_operation",
            json!({"operation": "graph.apply", "arguments": {}}),
        )
        .await;
    assert!(is_error(&refused));
    assert_eq!(text(&refused), format!("REFUSED: {SERVE_SENTENCE}"));
    let listed = door
        .call(
            "call_operation",
            json!({"operation": "graph.history", "arguments": {"target": {"server": "local", "domain": "a"}}}),
        )
        .await;
    assert!(!is_error(&listed), "{}", text(&listed));
    let found = structured(&door.call("search_operations", json!({"query": "fx"})).await);
    assert!(search_lines(&found).iter().all(|l| l["id"] != "fx.stream"));
    let stream = door
        .call(
            "call_operation",
            json!({"operation": "fx.stream", "arguments": {}}),
        )
        .await;
    let unknown = door
        .call(
            "call_operation",
            json!({"operation": "fx.nothing", "arguments": {}}),
        )
        .await;
    assert!(is_error(&stream));
    assert_eq!(text(&stream), text(&unknown));
    let described = door
        .call("describe_operation", json!({"operation": "fx.stream"}))
        .await;
    assert_eq!(text(&described), text(&unknown));
    let doors = fx.fixture.doors.lock().unwrap().clone();
    assert!(!doors.is_empty());
    assert!(
        doors.iter().all(|d| *d == RtDoor::Mcp),
        "every call with door mcp: {doors:?}"
    );
    door.close().await;
}

// ----------------------------------------------------------------------- AC6

/// AC6 (m4): `strace` of the program during every tool call shows no open
/// under the state or the data directory, and its environment holds no
/// token, even when it was started with one.
#[tokio::test(flavor = "multi_thread")]
async fn ac6_holds_no_credential() {
    let serve = Serve::start("refuse");
    let has_strace = std::process::Command::new("strace")
        .arg("-V")
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if has_strace {
        let log = private_dir();
        let trace = log.path().join("openat.log");
        let door =
            McpDoor::start_with(door_command(serve.path(), Some(&trace)), Mode::Discover).await;
        let list = door.tools().await;
        call_every_tool(&door, &list).await;
        door.call(
            "call_operation",
            json!({"operation": "app.version", "arguments": {}}),
        )
        .await;
        door.close().await;
        let opened = fs::read_to_string(&trace).unwrap();
        assert!(opened.contains("openat("), "strace recorded the program");
        let state = serve.path().display().to_string();
        let home = std::env::var("HOME").unwrap_or_default();
        let app = format!("{home}/.local/share/dev.tgorka.keeper");
        for line in opened.lines() {
            assert!(!line.contains(&state), "opened under the state: {line}");
            assert!(
                !line.contains(&app),
                "opened under the data directory: {line}"
            );
        }
    } else {
        println!("AC6: strace is not installed; the open check did not run");
    }

    let mut cmd = door_command(serve.path(), None);
    cmd.env("KEEPER_GRAPH_TOKEN", "t-secret")
        .env("OTHER_API_KEY", "k-secret")
        // Names no list of credential words would match.
        .env("DATABASE_URL", "postgres://u:db-secret@h/db")
        .env("GH_PAT", "pat-value")
        .env("KEEPER_HQ_KEY", "hq-secret")
        // A locale-shaped name: SSH's stock `AcceptEnv LANG LC_*` forwards it.
        .env("LC_GH_TOKEN", "lc-secret")
        // A real locale category, which the program keeps.
        .env("LC_TIME", "C");
    let door = McpDoor::start_with(cmd, Mode::Discover).await;
    let _ = door.tools().await;
    let pid = door.child.id().unwrap();
    let environ = environment_of(pid);
    for secret in [
        "t-secret",
        "k-secret",
        "db-secret",
        "pat-value",
        "hq-secret",
        "lc-secret",
    ] {
        assert!(
            !environ.contains(secret),
            "{secret} reached the program's environment"
        );
    }
    let kept = [
        "HOME",
        "XDG_DATA_HOME",
        "PATH",
        "TMPDIR",
        "TZ",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LC_COLLATE",
        "LC_MESSAGES",
        "LC_MONETARY",
        "LC_NUMERIC",
        "LC_TIME",
    ];
    // Only `/proc` separates entries unambiguously; `ps -wwE` joins them with
    // spaces, so on macOS the substring checks around this one carry AC6.
    #[cfg(target_os = "linux")]
    for entry in environ.split('\0').filter(|e| !e.is_empty()) {
        let name = entry.split('=').next().unwrap();
        assert!(
            kept.contains(&name),
            "{name} is outside the environment the program keeps"
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = kept;
    assert!(environ.contains("LC_TIME=C"), "a locale category stays");
    assert!(environ.contains("PATH="), "what the program keeps stays");
    door.close().await;
}

/// The program's environment as the OS reports it. Linux: `/proc/<pid>/environ`,
/// NUL-separated. macOS has no `/proc`; `ps -wwE` prints the command line and
/// then the environment, which the caller's `LC_TIME=C` check proves was read.
#[cfg(target_os = "linux")]
fn environment_of(pid: u32) -> String {
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
    String::from_utf8_lossy(&environ).into_owned()
}

#[cfg(not(target_os = "linux"))]
fn environment_of(pid: u32) -> String {
    let out = std::process::Command::new("ps")
        .args(["-wwE", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    assert!(out.status.success(), "ps read the program");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// ----------------------------------------------------------------------- AC7

/// AC7: with no listener at start, the three fixed tools with the short
/// `ttlMs`; each call is the tool error; the program stays up until its
/// stdin closes.
#[tokio::test(flavor = "multi_thread")]
async fn ac7_keeper_not_running() {
    let empty = private_dir();
    for mode in [Mode::Discover, Mode::Initialize] {
        let mut door = McpDoor::start(empty.path(), mode).await;
        let list = door.tools().await;
        assert_eq!(names(&list), FIXED);
        if mode == Mode::Discover {
            assert_eq!(list["result"]["ttlMs"], 60_000);
            assert_eq!(list["result"]["cacheScope"], "private");
        }
        for (name, args) in [
            ("search_operations", json!({"query": "graph"})),
            ("describe_operation", json!({"operation": "graph.history"})),
            (
                "call_operation",
                json!({"operation": "app.domains", "arguments": {}}),
            ),
        ] {
            let result = door.call(name, args).await;
            assert!(is_error(&result), "{name}");
            assert_eq!(text(&result), format!("UNAVAILABLE: {NOT_RUNNING}"));
            check_shape(&list, name, &result);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            door.child.try_wait().unwrap().is_none(),
            "the program stays up"
        );
        let status = door.close().await;
        assert!(status.success(), "{status}");
    }
}

/// AC7 through 123.5's command line: `keeper-cli mcp` with no `--state` and
/// nothing listening in the app's data directory is the MCP door itself (a
/// hand-written command), never a module dialled and answered "not running".
#[tokio::test(flavor = "multi_thread")]
async fn ac7_keeper_not_running_without_a_state_is_still_the_door() {
    let home = private_dir();
    let exe = env!("CARGO_BIN_EXE_keeper-cli");
    let mut cmd = Command::new(exe);
    cmd.arg("mcp")
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env_remove("KEEPER_GRAPH_TOKEN");
    let door = McpDoor::start_with(cmd, Mode::Initialize).await;
    let list = door.tools().await;
    assert_eq!(names(&list), FIXED);
    let result = door
        .call(
            "call_operation",
            json!({"operation": "app.domains", "arguments": {}}),
        )
        .await;
    assert_eq!(text(&result), format!("UNAVAILABLE: {NOT_RUNNING}"));
    let status = door.close().await;
    assert!(status.success(), "{status}");
}

/// AC7: against a listener, `tools/list` carries one hour; a listener
/// restarted mid-run: the call in between is the tool error, the next is
/// answered, `tools/list` unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn ac7_a_listener_restarted_mid_run() {
    let mut fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let before = door.tools().await;
    assert_eq!(before["result"]["ttlMs"], 3_600_000);
    let call = json!({"operation": "app.domains", "arguments": {}});
    assert!(!is_error(&door.call("call_operation", call.clone()).await));
    fx.stop().await;
    let between = door.call("call_operation", call.clone()).await;
    assert!(is_error(&between));
    assert_eq!(text(&between), format!("UNAVAILABLE: {NOT_RUNNING}"));
    fx.restart();
    let after = door.call("call_operation", call).await;
    assert!(!is_error(&after), "{}", text(&after));
    let list = door.tools().await;
    assert_eq!(compact(&before["result"]), compact(&list["result"]));
    door.close().await;
}

/// AC7 (H9): a listener of no shared envelope version: each call is a tool
/// error naming both versions.
#[tokio::test(flavor = "multi_thread")]
async fn ac7_no_shared_envelope_version() {
    let other = other_version();
    let door = McpDoor::start(other.path(), Mode::Discover).await;
    assert_eq!(names(&door.tools().await), FIXED);
    let result = door
        .call(
            "call_operation",
            json!({"operation": "app.domains", "arguments": {}}),
        )
        .await;
    assert!(is_error(&result));
    let line = text(&result);
    assert!(
        line.contains("keeper.wire.v2") && line.contains("keeper.wire.v1"),
        "{line}"
    );
    door.close().await;
}

// ----------------------------------------------------------------------- AC8

/// AC8: each tool's annotations are the Dev Notes table's; `call_operation`
/// is not read-only; no tool is marked safer than it is.
#[tokio::test(flavor = "multi_thread")]
async fn ac8_annotations() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let list = door.tools().await;
    let reads = json!({"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false});
    assert_eq!(tool(&list, "search_operations")["annotations"], reads);
    assert_eq!(tool(&list, "describe_operation")["annotations"], reads);
    assert_eq!(
        tool(&list, "call_operation")["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": false})
    );
    for name in ["graph_history", "app_domains"] {
        assert_eq!(
            tool(&list, name)["annotations"],
            json!({"readOnlyHint": true}),
            "{name}"
        );
    }
    door.close().await;
}

// ----------------------------------------------------------------------- AC9

/// AC9 (H4 at the door's scale): 16 `tools/call` with distinct arguments
/// through one program, held by a 16-party barrier in the listener, each
/// answered with its own result over exactly one accepted connection.
#[tokio::test(flavor = "multi_thread")]
async fn ac9_sixteen_calls_one_connection() {
    let fx = FixtureListener::start(Fixture {
        barrier: Some(tokio::sync::Barrier::new(16)),
        ..Fixture::default()
    });
    let (proxy, accepted) = counting_proxy(fx.path().join("wire/wire.sock"));
    let door = Arc::new(McpDoor::start(proxy.path(), Mode::Discover).await);
    let calls = (0..16).map(|n| {
        let door = Arc::clone(&door);
        tokio::spawn(async move {
            let result = door
                .call(
                    "call_operation",
                    json!({"operation": "fx.wait", "arguments": {"n": n}}),
                )
                .await;
            (n, result)
        })
    });
    let answers = tokio::time::timeout(Duration::from_secs(20), futures_join(calls.collect()))
        .await
        .expect("the 16 calls were carried at once");
    for (n, result) in answers {
        assert!(!is_error(&result), "{n}: {}", text(&result));
        assert_eq!(structured(&result)["result"]["echo"], json!({"n": n}));
    }
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "one connection");
    Arc::try_unwrap(door)
        .ok()
        .expect("the only door")
        .close()
        .await;
}

async fn futures_join<T>(handles: Vec<tokio::task::JoinHandle<T>>) -> Vec<T> {
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        out.push(handle.await.unwrap());
    }
    out
}

fn context_answer() -> Value {
    use sha2::{Digest as _, Sha256};
    let excerpt = "źródło";
    json!({"excerpt":excerpt,"citation":{"domain":"private","entry_id":"source",
        "revision":"7","content_id":format!("sha256:{:x}",Sha256::digest(excerpt.as_bytes())),
        "byte_start":0,"byte_end":excerpt.len()}})
}

fn write_binding(path: &Path) {
    fs::write(
        path,
        json!({"server":BINDING_URL,"domain":"private","execution_id":"bound"}).to_string(),
    )
    .unwrap();
}

async fn scoped_door(listener: &FixtureListener, path: &Path, mode: Mode) -> McpDoor {
    write_binding(path);
    let mut cmd = door_command(listener.path(), None);
    cmd.arg("--context-binding").arg(path);
    McpDoor::start_with(cmd, mode).await
}

async fn refused_source(door: &McpDoor) {
    let result = door
        .call("context_read", json!({"entry_id":"source"}))
        .await;
    assert!(is_error(&result));
    assert_eq!(text(&result), "Context unavailable");
    assert!(result.structured_content.is_none());
    let line = door.last_call_line();
    for hidden in ["źródło", "bound", "sha256:", "internal detail"] {
        assert!(!line.contains(hidden));
    }
}

#[tokio::test]
async fn context_release_requires_a_fresh_exact_positive_check() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    let door = scoped_door(&listener, &path, Mode::Discover).await;
    // A prior success must never substitute for a fresh decision.
    assert_eq!(
        structured(
            &door
                .call("context_read", json!({"entry_id":"source"}))
                .await
        ),
        context_answer()
    );
    for decision in [
        json!({"allowed":false}),
        json!({}),
        json!({"allowed":1}),
        json!([true]),
        json!({"allowed":true,"extra":1}),
        Value::Null,
    ] {
        listener.fixture.doors.lock().unwrap().clear();
        *listener.fixture.decision.lock().unwrap() = Some(decision);
        refused_source(&door).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), 2);
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_binding_loss_latches_before_read_after_read_and_at_handoff() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    for (stage, calls) in [
        ("missing", 0),
        ("replaced", 0),
        ("files.context_read", 1),
        ("files.context_check", 2),
    ] {
        listener.fixture.doors.lock().unwrap().clear();
        let door = scoped_door(&listener, &path, Mode::Discover).await;
        match stage {
            "missing" => fs::remove_file(&path).unwrap(),
            "replaced" => {
                let new = path.with_extension("new");
                write_binding(&new);
                fs::rename(new, &path).unwrap();
            }
            _ => *listener.fixture.change_binding.lock().unwrap() = Some((stage, path.clone())),
        }
        refused_source(&door).await;
        *listener.fixture.change_binding.lock().unwrap() = None;
        write_binding(&path);
        refused_source(&door).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), calls);
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn context_binding_normalizes_the_server_and_never_forwards_overrides() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    for mode in [Mode::Discover, Mode::Initialize] {
        listener.fixture.doors.lock().unwrap().clear();
        let door = scoped_door(&listener, &path, mode).await;
        let list = door.tools().await;
        assert_eq!(names(&list), ["context_read"]);
        assert_eq!(
            tool(&list, "context_read")["inputSchema"]["additionalProperties"],
            false
        );
        for (name, args) in [
            ("search_operations", json!({})),
            ("describe_operation", json!({"operation":"files.get"})),
            (
                "call_operation",
                json!({"operation":"files.get","arguments":{}}),
            ),
            ("context_read", json!({})),
            ("context_map", json!({})),
            ("context_query", query_args()),
            ("context_read", json!({"entry_id":7})),
            (
                "context_read",
                json!({"entry_id":"source","execution_id":"override"}),
            ),
            ("context_read", json!({"entry_id":"source","target":{}})),
            ("context_read", json!({"entry_id":"missing"})),
        ] {
            let result = door.call(name, args).await;
            assert!(is_error(&result));
            assert_eq!(text(&result), "Context unavailable");
            assert!(result.structured_content.is_none());
        }
        let result = door
            .call("context_read", json!({"entry_id":"source"}))
            .await;
        assert_eq!(structured(&result), context_answer());
        assert_eq!(
            serde_json::from_str::<Value>(&text(&result)).unwrap(),
            context_answer()
        );
        assert_eq!(
            *listener.fixture.doors.lock().unwrap(),
            [RtDoor::Mcp, RtDoor::Mcp, RtDoor::Mcp]
        );
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn malformed_context_binding_exits_without_serving() {
    let state = private_dir();
    let path = state.path().join("binding.json");
    for value in [
        json!({}),
        json!([URL, "private", "run"]),
        json!({"server":URL,"domain":"../other","execution_id":"x"}),
        json!({"server":URL,"domain":"private","execution_id":""}),
        json!({"server":"bad","domain":"private","execution_id":"x"}),
        json!({"server":" https://example.test/","domain":"private","execution_id":"x"}),
        json!({"server":URL,"domain":"private","execution_id":"x","entry_id":"override"}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":null}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":"all"}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":{"graph":null}}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":{"evidence":null}}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":"file"}),
    ] {
        fs::write(&path, value.to_string()).unwrap();
        let output = door_command(state.path(), None)
            .arg("--context-binding")
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

const REVISION: &str = "aea421cd-dac9-4612-8411-e4f268aa79c1";
const ROOT: &str = "01J00000000000000000000001";
const CHILD: &str = "01J00000000000000000000002";

fn root_args() -> Value {
    json!({"root":ROOT,"depth":2,"revision":REVISION,"limit":2})
}

fn query_args() -> Value {
    json!({"template":"related","root":ROOT,"revision":REVISION,"relation":"contains",
        "direction":"out","kind":"Concept","tag":"blue","limit":1})
}

fn incoming_args() -> Value {
    json!({"template":"related","root":ROOT,"revision":REVISION,"relation":"contains",
        "direction":"in"})
}

fn bound_context(mut args: Value) -> Value {
    args["target"] = json!({"server":PAIRED_URL,"domain":"private"});
    args["execution_id"] = json!("bound");
    args
}

fn map_answer() -> Value {
    json!({"domain":"private","revision":REVISION,"scope":"authorized",
        "coverage":"complete","continuation":null,
        "matched_nodes":1,"nodes":[{"id":ROOT,"kind":"Collection","title":"Example","description":null,
            "revision":"1","tags":[]}],"edges":[],"vocabulary":[]})
}

fn query_answer() -> Value {
    json!({"domain":"private","revision":REVISION,"scope":"authorized",
        "coverage":"complete","continuation":null,
        "rows":[{"edge_id":"01J00000000000000000000003","from_id":ROOT,"to_id":CHILD,
            "relation":"contains","direction":"out","edge_revision":"1",
            "node_id":CHILD,"node_revision":"2"}]})
}

fn write_graph_binding(path: &Path) {
    fs::write(
        path,
        json!({"server":BINDING_URL,"domain":"private","execution_id":"bound",
        "surface":"graph"})
        .to_string(),
    )
    .unwrap();
}

async fn graph_door(listener: &FixtureListener, path: &Path, mode: Mode) -> McpDoor {
    write_graph_binding(path);
    let mut cmd = door_command(listener.path(), None);
    cmd.arg("--context-binding").arg(path);
    McpDoor::start_with(cmd, mode).await
}

async fn refused_graph(door: &McpDoor, name: &str, args: Value) {
    let result = door.call(name, args).await;
    assert!(is_error(&result));
    assert_eq!(text(&result), "Context unavailable");
    assert!(result.structured_content.is_none());
    let line = door.last_call_line();
    for hidden in [
        "execution_id",
        "bound",
        "internal detail",
        ROOT,
        CHILD,
        REVISION,
        "Example",
    ] {
        assert!(!line.contains(hidden), "{line}");
    }
}

#[tokio::test]
async fn context_graph_tools_are_exclusive_and_only_forward_bound_requests() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    for mode in [Mode::Discover, Mode::Initialize] {
        listener.fixture.doors.lock().unwrap().clear();
        let door = graph_door(&listener, &path, mode).await;
        let list = door.tools().await;
        assert_eq!(names(&list), ["context_map", "context_query"]);
        assert!(!compact(&list).contains("execution_id"));
        for (name, args) in [
            ("context_read", json!({"entry_id":"source"})),
            ("context_check", json!({"revision":REVISION})),
            ("search_operations", json!({})),
            (
                "describe_operation",
                json!({"operation":"graph.context_map"}),
            ),
            (
                "call_operation",
                json!({"operation":"graph.query","arguments":{}}),
            ),
            ("graph_history", json!({})),
        ] {
            refused_graph(&door, name, args).await;
        }
        for (name, valid) in [("context_map", json!({})), ("context_query", query_args())] {
            let schema = &tool(&list, name)["inputSchema"];
            assert_eq!(schema["additionalProperties"], false);
            assert!(schema["properties"].get("target").is_none());
            let validator = jsonschema::draft202012::new(schema).unwrap();
            assert!(validator.is_valid(&valid));
            for (key, value) in [
                ("target", json!({"server":PAIRED_URL,"domain":"private"})),
                ("execution_id", json!("bound")),
                ("cypher", json!("ignored")),
                ("limit", json!(33)),
                ("limit", json!(0)),
                ("limit", Value::Null),
                ("root", json!(7)),
                ("root", json!("bad")),
                ("revision", json!("bad")),
                ("continuation", json!({})),
            ] {
                let mut args = valid.clone();
                args[key] = value;
                assert!(!validator.is_valid(&args), "{args}");
                refused_graph(&door, name, args).await;
            }
        }
        for args in [
            json!({"root":ROOT}),
            json!({"depth":1}),
            json!({"continuation":"token"}),
            json!({"root":ROOT,"depth":0,"revision":REVISION}),
            json!({"root":ROOT,"depth":3,"revision":REVISION}),
        ] {
            refused_graph(&door, "context_map", args).await;
        }
        refused_graph(&door, "context_query", json!({})).await;
        for (key, value) in [
            ("template", "raw"),
            ("direction", "both"),
            ("relation", " "),
        ] {
            let mut args = query_args();
            args[key] = json!(value);
            refused_graph(&door, "context_query", args).await;
        }
        assert!(listener.fixture.doors.lock().unwrap().is_empty());
        for (name, args, expected) in [
            ("context_map", json!({}), map_answer()),
            ("context_map", root_args(), map_answer()),
            ("context_query", query_args(), query_answer()),
        ] {
            let result = door.call(name, args).await;
            assert_eq!(structured(&result), expected);
            check_shape(&list, name, &result);
            assert!(!door.last_call_line().contains("execution_id"));
        }
        assert_eq!(*listener.fixture.doors.lock().unwrap(), [RtDoor::Mcp; 6]);
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn context_graph_withholds_mismatched_results_and_rechecks_each_page() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    let door = graph_door(&listener, &path, Mode::Discover).await;
    let mut partial = map_answer();
    partial["coverage"] = json!("partial");
    partial["continuation"] = json!("next");
    *listener.fixture.graph_reply.lock().unwrap() = Some(partial.clone());
    assert_eq!(
        structured(&door.call("context_map", json!({})).await),
        partial
    );
    *listener.fixture.graph_reply.lock().unwrap() = None;
    *listener.fixture.decision.lock().unwrap() = Some(json!({"allowed":false}));
    refused_graph(
        &door,
        "context_map",
        json!({"revision":REVISION,"continuation":"next"}),
    )
    .await;
    assert_eq!(listener.fixture.doors.lock().unwrap().len(), 4);
    for (name, args, answer) in [
        ("context_map", root_args(), map_answer()),
        ("context_query", query_args(), query_answer()),
    ] {
        for (key, value) in [
            ("domain", "other"),
            ("scope", "all"),
            ("coverage", "partial"),
            ("execution_id", "bound"),
            ("revision", "aea421cd-dac9-4612-8411-e4f268aa79c2"),
        ] {
            let mut bad = answer.clone();
            bad[key] = json!(value);
            *listener.fixture.graph_reply.lock().unwrap() = Some(bad);
            listener.fixture.doors.lock().unwrap().clear();
            refused_graph(&door, name, args.clone()).await;
            assert_eq!(listener.fixture.doors.lock().unwrap().len(), 1);
        }
        *listener.fixture.graph_reply.lock().unwrap() = None;
        *listener.fixture.decision.lock().unwrap() = None;
        assert_eq!(structured(&door.call(name, args.clone()).await), answer);
        for decision in [
            json!({"allowed":false}),
            json!([true]),
            json!({"allowed":true,"extra":1}),
            Value::Null,
        ] {
            *listener.fixture.decision.lock().unwrap() = Some(decision);
            listener.fixture.doors.lock().unwrap().clear();
            refused_graph(&door, name, args.clone()).await;
            assert_eq!(listener.fixture.doors.lock().unwrap().len(), 2);
        }
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_graph_rejects_inconsistent_counts_and_endpoints_before_handoff() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    let door = graph_door(&listener, &path, Mode::Discover).await;

    for (args, matched, count) in [
        (json!({}), 65, 1),
        (json!({}), 0, 1),
        (root_args(), 3, 3),
        (json!({}), 17, 17),
    ] {
        let mut bad = map_answer();
        bad["matched_nodes"] = json!(matched);
        bad["nodes"] = Value::Array(vec![bad["nodes"][0].clone(); count]);
        *listener.fixture.graph_reply.lock().unwrap() = Some(bad);
        listener.fixture.doors.lock().unwrap().clear();
        refused_graph(&door, "context_map", args).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), 1);
    }

    let mut incoming = query_answer();
    incoming["rows"][0]["direction"] = json!("in");
    incoming["rows"][0]["from_id"] = json!(CHILD);
    incoming["rows"][0]["to_id"] = json!(ROOT);
    for (args, answer, limit, wrong_direction, root, neighbour) in [
        (query_args(), query_answer(), 1, "in", "from_id", "to_id"),
        (incoming_args(), incoming, 16, "out", "to_id", "from_id"),
    ] {
        *listener.fixture.graph_reply.lock().unwrap() = Some(answer.clone());
        assert_eq!(
            structured(&door.call("context_query", args.clone()).await),
            answer
        );
        for (field, value) in [
            ("direction", "both"),
            ("direction", wrong_direction),
            (root, CHILD),
            (neighbour, ROOT),
            ("node_id", ROOT),
        ] {
            let mut bad = answer.clone();
            // Only the last row disagrees with the request.
            bad["rows"] = Value::Array(vec![answer["rows"][0].clone(); limit]);
            bad["rows"][limit - 1][field] = json!(value);
            *listener.fixture.graph_reply.lock().unwrap() = Some(bad);
            listener.fixture.doors.lock().unwrap().clear();
            refused_graph(&door, "context_query", args.clone()).await;
            assert_eq!(listener.fixture.doors.lock().unwrap().len(), 1);
        }
        let mut oversized = answer.clone();
        oversized["rows"] = Value::Array(vec![answer["rows"][0].clone(); limit + 1]);
        *listener.fixture.graph_reply.lock().unwrap() = Some(oversized);
        listener.fixture.doors.lock().unwrap().clear();
        refused_graph(&door, "context_query", args).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), 1);
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_graph_binding_loss_latches_before_and_after_each_call() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    for (stage, calls) in [
        ("surface", 0),
        ("graph.context_map", 1),
        ("graph.context_check", 2),
    ] {
        listener.fixture.doors.lock().unwrap().clear();
        let door = graph_door(&listener, &path, Mode::Discover).await;
        if stage == "surface" {
            write_binding(&path);
        } else {
            *listener.fixture.change_binding.lock().unwrap() = Some((stage, path.clone()));
        }
        refused_graph(&door, "context_map", json!({})).await;
        *listener.fixture.change_binding.lock().unwrap() = None;
        write_graph_binding(&path);
        refused_graph(&door, "context_query", query_args()).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), calls);
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn general_mcp_hides_graph_context_even_if_the_listener_advertises_it() {
    let mut listener = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(listener.path(), Mode::Discover).await;
    let catalogue = whole_catalogue(&door).await;
    assert!(catalogue.iter().any(|op| op["id"] == "graph.history"));
    assert!(!json!(catalogue).to_string().contains("graph.context_"));
    listener.fixture.doors.lock().unwrap().clear();
    for id in [
        "graph.context_map",
        "graph.context_query",
        "graph.context_check",
        "graph.context_future",
    ] {
        for name in ["describe_operation", "call_operation"] {
            let result = door
                .call(name, json!({"operation":id,"arguments":{}}))
                .await;
            assert!(is_error(&result));
            assert!(text(&result).starts_with("NOT_FOUND: "));
        }
    }
    assert!(listener.fixture.doors.lock().unwrap().is_empty());
    for detail in ["full", "concise"] {
        let result = door
            .call(
                "call_operation",
                json!({"operation":"app.capabilities","detail":detail,"arguments":{}}),
            )
            .await;
        assert!(text(&result).contains("graph.history"));
        assert!(!door.last_call_line().contains("graph.context_"));
    }
    door.close().await;
    listener.stop().await;
}

fn evidence_answer() -> Value {
    use keeper_files_api::evidence::Citation;
    let revision = "d".repeat(64);
    let citation = Citation {
        entry_id: ROOT.into(),
        revision: "7".into(),
        content_id: format!("sha256:{}", "c".repeat(64)),
        byte_start: 0,
        byte_end: 8,
    };
    json!({
        "domain":"private","revision":revision,"graph_revision":REVISION,
        "profile":"kce-test-16-v1","budget":4096,"complete":true,"omissions":[],
        "items":[{"handle":citation.handle(&revision).unwrap(),"title":"Harbor",
                  "citation":citation,"reasons":["lexical"],"excerpt":"unquoted"}],
        "exact":null
    })
}

async fn evidence_door(listener: &FixtureListener, path: &Path) -> McpDoor {
    fs::write(path,json!({"server":BINDING_URL,"domain":"private","execution_id":"bound","surface":"evidence"}).to_string()).unwrap();
    let mut cmd = door_command(listener.path(), None);
    cmd.arg("--context-binding").arg(path);
    McpDoor::start_with(cmd, Mode::Discover).await
}

fn evidence_args() -> Value {
    json!({"query":"Harbor","budget":4096})
}

async fn refused_evidence(door: &McpDoor, args: Value) {
    let result = door.call("context_assemble", args).await;
    assert!(is_error(&result));
    assert_eq!(text(&result), "Context unavailable");
    assert!(result.structured_content.is_none());
    let line = door.last_call_line();
    for secret in [
        "unquoted",
        "Harbor",
        "internal detail",
        ROOT,
        "sha256:",
        "execution_id",
    ] {
        assert!(!line.contains(secret));
    }
}

#[tokio::test]
async fn context_evidence_schema_and_wire_enforce_exclusive_intent() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    let door = evidence_door(&listener, &path).await;
    let list = door.tools().await;
    assert_eq!(
        names(&list),
        ["context_search", "context_assemble", "context_expand"]
    );
    let validator =
        jsonschema::draft202012::new(&tool(&list, "context_assemble")["inputSchema"]).unwrap();
    let predicate = json!({"root":ROOT,"relation":"contains","direction":"out"});
    for valid in [
        evidence_args(),
        json!({"predicate":predicate,"budget":4096}),
        json!({"query":"Harbor","limit":1,"budget":4096}),
    ] {
        assert!(validator.is_valid(&valid));
    }
    for invalid in [
        json!({"predicate":predicate,"query":"Harbor","budget":4096}),
        json!({"predicate":predicate,"query":"Harbor","budget":4096,"limit":5}),
        json!({"predicate":predicate,"budget":4096,"limit":5}),
        json!({"budget":4096}),
        json!({"query":"Harbor","budget":4096,"execution_id":"other"}),
        json!({"query":"Harbor","budget":4096,"query_vector":"unquoted"}),
        json!({"query":"Harbor","budget":4096,"query_digest":"a".repeat(64)}),
    ] {
        assert!(!validator.is_valid(&invalid));
        refused_evidence(&door, invalid).await;
    }
    assert!(listener.fixture.doors.lock().unwrap().is_empty());
    let result = door.call("context_assemble", evidence_args()).await;
    assert_eq!(structured(&result), evidence_answer());
    assert_eq!(listener.fixture.doors.lock().unwrap().len(), 2);
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_evidence_rejects_malformed_packets_and_failed_final_release() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    let door = evidence_door(&listener, &path).await;
    for (location, value) in [
        ("/items/0/handle", json!("a".repeat(64))),
        ("/items/0/citation/byte_end", json!(2)),
        ("/items/0/excerpt", json!("x")),
        ("/items/0/reasons", json!(["expanded"])),
        ("/budget", json!(6000)),
        ("/domain", json!("other")),
        ("/profile", json!("kce-e5-small-384-v2")),
        ("/omissions", json!(["query_encoder"])),
        ("/complete", json!(false)),
    ] {
        let mut malformed = evidence_answer();
        *malformed.pointer_mut(location).unwrap() = value;
        *listener.fixture.evidence_reply.lock().unwrap() = Some(malformed);
        listener.fixture.doors.lock().unwrap().clear();
        refused_evidence(&door, evidence_args()).await;
        assert_eq!(
            listener.fixture.doors.lock().unwrap().len(),
            1,
            "{location}"
        );
    }
    for field in ["query_vector", "query_digest"] {
        let mut malformed = evidence_answer();
        malformed["profile"] = json!("kce-e5-small-384-v1");
        malformed[field] = json!("unquoted");
        *listener.fixture.evidence_reply.lock().unwrap() = Some(malformed);
        refused_evidence(&door, evidence_args()).await;
    }
    *listener.fixture.evidence_reply.lock().unwrap() = None;
    for decision in [
        Value::Null,
        json!({"allowed":false}),
        json!({"allowed":true,"extra":"unquoted"}),
    ] {
        *listener.fixture.decision.lock().unwrap() = Some(decision);
        listener.fixture.doors.lock().unwrap().clear();
        refused_evidence(&door, evidence_args()).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), 2);
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_evidence_binding_loss_prevents_handoff_and_latches() {
    let mut listener = FixtureListener::start(Fixture::default());
    let path = listener.path().join("binding.json");
    for (stage, calls) in [
        ("missing", 0),
        ("replaced", 0),
        ("files.context_evidence", 1),
        ("files.context_release", 2),
    ] {
        listener.fixture.doors.lock().unwrap().clear();
        let door = evidence_door(&listener, &path).await;
        let original = fs::read(&path).unwrap();
        match stage {
            "missing" => fs::remove_file(&path).unwrap(),
            "replaced" => {
                let new = path.with_extension("new");
                fs::write(&new, &original).unwrap();
                fs::rename(new, &path).unwrap();
            }
            _ => *listener.fixture.change_binding.lock().unwrap() = Some((stage, path.clone())),
        }
        refused_evidence(&door, evidence_args()).await;
        *listener.fixture.change_binding.lock().unwrap() = None;
        fs::write(&path, original).unwrap();
        refused_evidence(&door, evidence_args()).await;
        assert_eq!(listener.fixture.doors.lock().unwrap().len(), calls);
        door.close().await;
    }
    listener.stop().await;
}
