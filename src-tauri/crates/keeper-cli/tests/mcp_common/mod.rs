//! What the process tests of `keeper-cli mcp` share (`tests/integration_wire/mcp.rs`,
//! `tests/integration_wire/atlas_facts.rs`, and `tests/integration_wire/atlas_open.rs`):
//! the official SDK's client driving the program as a child process, with every JSON-RPC line
//! both ways tapped into a transcript; a real `keeper-cli serve`; and a
//! fixture listener, a real `keeper-wire` server whose answers, missing
//! operations and window a test chooses. No test calls the program's
//! functions.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use keeper_ports::{Replica as _, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{Door as RtDoor, ErrorCode, Kind, OpError, Reply};
use keeper_wire::{Dispatch, Hooks, Launcher, Limits, Server, Stream};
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

// Shared sibling modules declared by each test root (`integration_wire` and `atlas_card_live`).
pub(crate) use super::{reaped, standin};
use reaped::Reaped;

/// The server address `keeper-cli serve` is started for; nothing listens.
pub const URL: &str = "http://127.0.0.1:9/";

// ---------------------------------------------------------------- transcript

/// The lines so far, and the unfinished line each way.
pub type Lines = (Vec<(char, String)>, Vec<u8>, Vec<u8>);

/// Every line both ways, in the order the client saw them: `>` to the
/// program, `<` from it.
#[derive(Clone, Default)]
pub struct Transcript(Arc<Mutex<Lines>>);

impl Transcript {
    pub fn record(&self, out: bool, bytes: &[u8]) {
        Self::push(&mut self.0.lock().unwrap(), out, bytes);
    }

    pub fn push(guard: &mut Lines, out: bool, bytes: &[u8]) {
        let (lines, sent, received) = guard;
        let (buf, dir) = if out { (sent, '>') } else { (received, '<') };
        buf.extend_from_slice(bytes);
        while let Some(end) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=end).collect();
            let text = String::from_utf8(line[..line.len() - 1].to_vec()).unwrap();
            lines.push((dir, text));
        }
    }

    pub fn lines(&self) -> Vec<(char, String)> {
        self.0.lock().unwrap().0.clone()
    }

    /// The program's raw answer to the request with `method`, the last one.
    pub fn answer_to(&self, method: &str) -> String {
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
    pub fn normalised(&self) -> String {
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

pub fn scrub_versions(value: &mut Value) {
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

pub struct TapRead<R> {
    pub inner: R,
    pub log: Transcript,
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

pub struct TapWrite<W> {
    pub inner: W,
    pub log: Transcript,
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
pub enum Mode {
    Discover,
    Initialize,
}

pub struct McpDoor {
    pub service: RunningService<RoleClient, ClientConfig>,
    pub log: Transcript,
    pub child: Child,
}

pub fn door_command(state: &Path, strace: Option<&Path>) -> Command {
    let exe = env!("CARGO_BIN_EXE_keeper-cli");
    let mut cmd = match strace {
        Some(log) => {
            let mut cmd = crate::own_home::alone(Command::new("strace"));
            cmd.args(["-f", "-e", "trace=openat", "-o"])
                .arg(log)
                .arg(exe);
            cmd
        }
        None => crate::own_home::alone(Command::new(exe)),
    };
    cmd.args(["mcp", "--state"]).arg(state);
    cmd.env_remove("KEEPER_GRAPH_TOKEN");
    // The tests may be run in a conversation of T3 themselves.
    cmd.env_remove("T3CODE_THREAD_ID");
    cmd
}

impl McpDoor {
    pub async fn start(state: &Path, mode: Mode) -> Self {
        Self::start_with(door_command(state, None), mode).await
    }

    pub async fn start_with(mut cmd: Command, mode: Mode) -> Self {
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

    pub fn protocol(&self) -> String {
        self.service
            .peer_info()
            .map(|i| i.protocol_version.as_str().to_owned())
            .unwrap_or_default()
    }

    pub async fn tools(&self) -> Value {
        self.service.list_tools(None).await.expect("tools/list");
        serde_json::from_str(&self.log.answer_to("tools/list")).unwrap()
    }

    pub async fn call(&self, tool: &str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else {
            panic!("arguments are an object")
        };
        self.service
            .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(args))
            .await
            .unwrap_or_else(|e| panic!("tools/call {tool}: {e}"))
    }

    /// The program's own raw answer line to the last `tools/call`.
    pub fn last_call_line(&self) -> String {
        self.log.answer_to("tools/call")
    }

    pub async fn close(mut self) -> std::process::ExitStatus {
        let _ = self.service.cancel().await;
        tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .expect("the program exits once its stdin closes")
            .expect("wait")
    }
}

pub fn text(result: &CallToolResult) -> String {
    let value = serde_json::to_value(&result.content).unwrap();
    value[0]["text"].as_str().unwrap_or_default().to_owned()
}

pub fn is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

pub fn structured(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("structuredContent")
}

pub fn compact(value: &Value) -> String {
    serde_json::to_string(value).unwrap()
}

pub fn private_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

/// `keeper-cli serve` on a fresh state; killed and reaped on drop, a
/// failed start included.
pub struct Serve {
    pub _child: Reaped,
    pub state: tempfile::TempDir,
    /// The server address the domains are held at, as a target names it.
    pub url: String,
    standin: Option<standin::StandInServer>,
}

/// The domain [`Serve::listed`] reaches.
pub const LISTED: &str = "harbor";
/// The domain it holds, as full as the other, and does not list.
pub const UNLISTED: &str = "quayside";

impl Serve {
    /// The domain `d1` on a fresh state, held and not listed: no call
    /// reaches a domain here, whatever its replica has.
    pub fn start(writes: &str) -> Self {
        let args = ["--database", "d1", "--writes", writes];
        Self::spawn(private_dir(), URL, &args, "t")
    }

    /// [`LISTED`] and [`UNLISTED`], each replica holding `rows` of its own
    /// name, the first alone on the reach list: a node of the one is read, and
    /// a refusal of the other is the reach's, not an empty replica's.
    pub fn listed(rows: impl Fn(&str) -> Vec<RowOp>) -> Self {
        let state = private_dir();
        for database in [LISTED, UNLISTED] {
            let replica = SyncularReplica::open(ReplicaSpec {
                database: database.to_owned(),
                path: state.path().join(format!("{database}.sqlite")),
                client_id: Some("c1".to_owned()),
                link: None,
                units: Vec::new(),
                watch_presence: None,
            })
            .expect("opens");
            replica.mutate(rows(database)).expect("seeded");
            replica.close();
            assert!(replica.join(), "the seeding replica let go of its file");
        }
        let standin = standin::StandInServer::start(&[
            (LISTED, "personal", &["a1"]),
            (UNLISTED, "personal", &["a1"]),
        ]);
        let args = [
            "--database",
            LISTED,
            "--database",
            UNLISTED,
            "--domain",
            LISTED,
        ];
        let mut serve = Self::spawn(state, &standin.url(), &args, standin::STANDIN_TOKEN);
        serve.standin = Some(standin);
        serve
    }

    fn spawn(state: tempfile::TempDir, url: &str, args: &[&str], token: &str) -> Self {
        let child =
            crate::own_home::alone(std::process::Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
                .args(["--json", "serve", "--state"])
                .arg(state.path())
                .args(["--url", url, "--actor", "a1", "--client", "c1"])
                .args(args)
                .env("KEEPER_GRAPH_TOKEN", token)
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
            url: url.to_owned(),
            standin: None,
        }
    }

    pub fn path(&self) -> &Path {
        self.state.path()
    }

    /// The server takes the replicas' sockets from now on, so a link comes up.
    pub fn go_online(&self) {
        let standin = self.standin.as_ref().expect("a stand-in server");
        standin.take_sockets();
    }

    /// The server is not reached any more: what this device holds answers.
    pub fn go_offline(&mut self) {
        self.standin = None;
    }
}

fn row(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("a row is an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

/// The node id of number `n`.
pub fn node_id(n: u32) -> String {
    format!("01JH{n:022}")
}

/// A graph node of `domain`; a root Collection has the property
/// `okf:profile_version`.
pub fn node_row(domain: &str, n: u32, kind: &str, title: &str, properties: Value) -> RowOp {
    row(
        "kg_nodes",
        json!({
            "graph": domain, "author_actor": "server", "author_client": "server",
            "id": node_id(n), "kind": kind, "title": title, "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

/// The edge numbered `n` that puts `to` into the collection `from`.
pub fn contains_row(domain: &str, n: u32, from: u32, to: u32) -> RowOp {
    row(
        "kg_edges",
        json!({
            "graph": domain, "author_actor": "server", "author_client": "server",
            "id": node_id(n), "from_id": node_id(from), "to_id": node_id(to),
            "type": "contains", "properties": "{}", "lifecycle": "active", "revision": "1",
            "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

/// Holds one `open_in_atlas` of `link` to the rule (E04-REQ-10, S4):
/// `calls` are what keeper's dispatcher got, with the answers it gave, and
/// `opened` what its window was asked. Only the two reads are allowed, as the
/// MCP door. A window is asked at most once, and only after `link.resolve` of
/// that link and `graph.river` focused on its node both answered, with the
/// node itself in the frame's `selected` or `path`; the address is the River's
/// at that node.
pub fn check_opening(
    link: &str,
    calls: &[(Called, Option<Value>)],
    opened: &[Option<String>],
) -> Result<(), String> {
    for (call, _) in calls {
        if call.door != RtDoor::Mcp {
            return Err(format!("{} came through {:?}", call.operation, call.door));
        }
        if !["link.resolve", "graph.river"].contains(&call.operation.as_str()) {
            return Err(format!("{} is no read of an opening", call.operation));
        }
    }
    let address = match opened {
        [] => return Ok(()),
        [Some(address)] => address,
        _ => return Err(format!("the window was asked {opened:?}")),
    };
    let [(resolve, Some(target)), (river, Some(frame))] = calls else {
        return Err("the window was asked without both reads' answers".to_owned());
    };
    if resolve.operation != "link.resolve" || resolve.input["link"] != link {
        return Err("the first read is not link.resolve of the card's link".to_owned());
    }
    let (Some(domain), Some(node)) = (target["domain"].as_str(), target["node"].as_str()) else {
        return Err("the link resolved to no node".to_owned());
    };
    let asked = &river.input;
    if river.operation != "graph.river"
        || asked["target"] != json!({"server": target["server"], "domain": domain})
        || asked["focus"] != node
        || asked["selected"] != node
    {
        return Err("the second read is not graph.river on that node".to_owned());
    }
    let steps = frame["path"].as_array().map_or(&[][..], Vec::as_slice);
    if frame["selected"]["id"] != node && !steps.iter().any(|step| step["id"] == node) {
        return Err("the frame does not hold the node".to_owned());
    }
    let own = keeper_link_api::node_link(domain, node);
    if *address != keeper_link_api::view_link("journey", Some(&own)) {
        return Err(format!("{address} is not the River at the node"));
    }
    Ok(())
}

/// The app's runtime in its test composition (SR-14), its wire on; killed
/// and reaped on drop, a failed start included.
pub struct AppStart {
    _child: Reaped,
    pub data: tempfile::TempDir,
}

impl AppStart {
    pub fn start(writes: &str) -> Self {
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
        let child =
            crate::own_home::alone(std::process::Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
                .args(["--json", "debug", "app-start", "--data"])
                .arg(data.path())
                .args(["--database", "a", "--for-ms", "300000"])
                .env_remove("KEEPER_WIRE_DEBUG_ON")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn app-start");
        let child = Reaped(child);
        let socket = data.path().join("wire/wire.sock");
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !socket.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the app's socket never appeared"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Self {
            _child: child,
            data,
        }
    }
}

/// An answer a test's fixture gives, when it is ready.
pub type Answer = Pin<Box<dyn std::future::Future<Output = Reply> + Send>>;

/// `reply` at once.
pub fn now(reply: Reply) -> Answer {
    Box::pin(std::future::ready(reply))
}

/// One call as the listener's dispatcher got it.
#[derive(Clone, Debug, PartialEq)]
pub struct Called {
    pub door: RtDoor,
    pub operation: String,
    pub input: Value,
}

/// A fixture dispatcher behind a real `keeper-wire` server.
#[derive(Default)]
pub struct Fixture {
    /// 100 more operations in the catalogue (B6).
    pub extra: AtomicBool,
    /// The operations this listener does not offer (AC2, E04-REQ-08).
    pub missing: Mutex<BTreeSet<&'static str>>,
    /// Operations a call reaches though the catalogue lists none of them.
    pub unlisted: &'static [&'static str],
    /// A test's own answers, asked first; `None` is the fixture's own.
    #[allow(clippy::type_complexity)]
    pub answers: Option<Box<dyn Fn(&str, &Value) -> Option<Answer> + Send + Sync>>,
    /// Who answers `open_window`; with none the listener knows no such
    /// frame, as `keeper-cli serve`'s.
    pub launcher: Option<Arc<dyn Launcher>>,
    /// Every call, in order.
    pub calls: Mutex<Vec<Called>>,
    /// The T3 conversation each call's connection said, in the same order.
    pub t3_threads: Mutex<Vec<Option<String>>>,
    pub barrier: Option<tokio::sync::Barrier>,
}

impl Fixture {
    /// The doors of the calls so far, forgetting them.
    pub fn take_doors(&self) -> Vec<RtDoor> {
        let calls = std::mem::take(&mut *self.calls.lock().unwrap());
        calls.into_iter().map(|call| call.door).collect()
    }
}

pub const ROWS: usize = 120;
pub const BODY_CHARS: usize = 30_000;

pub fn body() -> String {
    // Multi-byte characters, so a page must cut on a character boundary.
    "keeper ż🙂 ".repeat(BODY_CHARS / 10)
}

/// The fixture's retained history: more events than `graph.history`'s
/// default page of 100, each about a kilobyte.
pub const EVENTS: u64 = 120;

/// One page of the fixture's history, as `graph.history` pages: every
/// event in `(after, scanned_through]`, at most `limit`; a full page ends
/// at its last event, a short one at the head.
pub fn history(after: u64, limit: u64) -> Value {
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

pub const FX_OPS: &[(&str, Kind, &str, &str)] = &[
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
    (
        "graph.river",
        Kind::Query,
        "read",
        "one frame of the river map",
    ),
    (
        "link.resolve",
        Kind::Query,
        "read",
        "the target a keeper:// link addresses",
    ),
    ("fx.body", Kind::Query, "read", "one long body"),
    ("fx.rows", Kind::Query, "read", "a list of 120 rows"),
    ("fx.stream", Kind::Stream, "read", "a stream of rows"),
    ("fx.wait", Kind::Query, "read", "answers once 16 calls wait"),
];

pub struct FixtureDispatch(Arc<Fixture>);

impl FixtureDispatch {
    pub fn ops(&self) -> Vec<(String, Kind, &'static str, String)> {
        let mut ops: Vec<_> = FX_OPS
            .iter()
            .filter(|(id, ..)| !self.0.missing.lock().unwrap().contains(id))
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
        if self.0.unlisted.contains(&operation) {
            return Some(Kind::Query);
        }
        self.ops()
            .into_iter()
            .find(|(id, ..)| id == operation)
            .map(|(_, k, ..)| k)
    }
    fn call(&self, door: RtDoor, _call_id: &str, operation: &str, input: Value) -> Answer {
        self.0.calls.lock().unwrap().push(Called {
            door,
            operation: operation.to_owned(),
            input: input.clone(),
        });
        let own = self.0.answers.as_ref();
        if let Some(answer) = own.and_then(|own| own(operation, &input)) {
            return answer;
        }
        let fx = Arc::clone(&self.0);
        let available: Vec<Value> = self
            .ops()
            .iter()
            .map(|(id, ..)| json!({"id": id, "available": true}))
            .collect();
        let operation = operation.to_owned();
        Box::pin(async move {
            match operation.as_str() {
                "app.capabilities" => Ok(json!({"platform": "linux", "operations": available})),
                "app.domains" => Ok(json!({"domains": [{"server": "local", "domain": "a"}]})),
                "graph.history" => match input.pointer("/target/domain").and_then(Value::as_str) {
                    Some("a") => {
                        let after = input["after"].as_str().map_or(0, |a| a.parse().unwrap());
                        let limit = input["limit"].as_u64();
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
    fn call_from(
        &self,
        door: RtDoor,
        t3_thread: Option<Arc<str>>,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> Answer {
        let told = t3_thread.as_deref().map(str::to_owned);
        self.0.t3_threads.lock().unwrap().push(told);
        self.call(door, call_id, operation, input)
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

pub fn futures_once() -> impl futures_core::Stream<Item = Reply> + Send {
    struct Empty;
    impl futures_core::Stream for Empty {
        type Item = Reply;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Reply>> {
            Poll::Ready(None)
        }
    }
    Empty
}

pub struct FixtureListener {
    pub server: Option<Server>,
    pub fixture: Arc<Fixture>,
    pub dir: tempfile::TempDir,
}

impl FixtureListener {
    pub fn start(fixture: Fixture) -> Self {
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

    pub fn restart(&mut self) {
        let lock = Arc::new(DataLock::acquire(self.dir.path(), "mcp fixture").expect("lock"));
        let dispatch: Arc<dyn Dispatch> = Arc::new(FixtureDispatch(Arc::clone(&self.fixture)));
        let (limits, hooks) = (Limits::default(), Hooks::default());
        self.server = Some(
            match self.fixture.launcher.clone() {
                Some(launcher) => {
                    Server::start_daemon(lock, launcher, Some(dispatch), limits, hooks)
                }
                None => Server::start(lock, dispatch, limits, hooks),
            }
            .expect("serve"),
        );
    }

    pub async fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }

    /// Something else listens here from now on: it takes a connection and
    /// says nothing, not even `hello`. It goes with the answer.
    pub async fn fall_silent(&mut self) -> std::os::unix::net::UnixListener {
        self.stop().await;
        let socket = self.path().join("wire/wire.sock");
        let _ = fs::remove_file(&socket);
        std::os::unix::net::UnixListener::bind(&socket).expect("the silent listener")
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}
