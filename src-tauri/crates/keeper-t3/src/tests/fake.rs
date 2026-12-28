//! What the provider's tests stand on: a scripted T3 on loopback (HTTP and
//! the socket on one port, std threads) that replays the recorded fixtures,
//! a fake command line that records its argv and prints fixture JSON, and a
//! scratch home. No test meets a real T3, the person's home or `~/.t3`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use keeper_ports::companion::BoxFuture;
use keeper_testkit::companion::{FakeClock, MemorySecrets};
use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

use crate::peer::{FarEnd, Sockets};
use crate::{Config, Environment, T3Server, Timing};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A recorded exchange, by name.
pub(crate) fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).expect("a fixture");
    serde_json::from_str(&text).expect("a fixture's JSON")
}

/// A recorded HTTP exchange's response body.
pub(crate) fn body(name: &str) -> Value {
    fixture(name)["response"]["body"].clone()
}

/// The fixtures' environment id.
pub(crate) const ENVIRONMENT: &str = "20000000-0000-4000-8000-000000000002";
/// The token every scripted session uses unless a test names another.
pub(crate) const TOKEN: &str = "fake-token-keeper";
/// keeper's session id as the fake command line issues it.
pub(crate) const SESSION: &str = "20000000-0000-4000-8000-000000000043";

/// One HTTP request (or upgrade) the server received.
#[derive(Clone, Debug)]
pub(crate) struct Req {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }
}

/// One HTTP response.
#[derive(Clone, Debug)]
pub(crate) struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn json(status: u16, body: &Value) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
        }
    }

    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// A recorded exchange's response.
    pub fn recorded(name: &str) -> Self {
        let response = &fixture(name)["response"];
        let status = u16::try_from(response["status"].as_u64().expect("a status")).expect("u16");
        match &response["body"] {
            Value::String(text) if text.is_empty() => Self::empty(status),
            body => Self::json(status, body),
        }
    }

    pub fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("location".into(), location.to_owned())],
            body: Vec::new(),
        }
    }
}

type HttpFn = dyn Fn(&Req) -> Resp + Send + Sync;
type GateFn = dyn Fn(&Req) -> Option<Resp> + Send + Sync;
type WsFn = dyn Fn(&mut Ws) + Send + Sync;
type RawFn = dyn Fn(&mut TcpStream, &Req) + Send + Sync;

/// What a server and its restarts share: the script and the record.
pub(crate) struct Shared {
    http: Mutex<Arc<HttpFn>>,
    gate: Mutex<Arc<GateFn>>,
    ws: Mutex<Arc<WsFn>>,
    raw: Mutex<Option<Arc<RawFn>>>,
    requests: Mutex<Vec<Req>>,
    received: Mutex<Vec<Value>>,
    streams: Mutex<Vec<TcpStream>>,
}

/// A scripted T3 on a loopback port, `127.0.0.1` unless told otherwise.
pub(crate) struct FakeT3 {
    pub port: u16,
    ip: IpAddr,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl FakeT3 {
    /// Answering as the fixtures recorded.
    pub fn start() -> Self {
        Self::start_on(Ipv4Addr::LOCALHOST.into())
    }

    pub fn start_on(ip: IpAddr) -> Self {
        let shared = Arc::new(Shared {
            http: Mutex::new(Arc::new(replay_http_of(None))),
            gate: Mutex::new(Arc::new(|_: &Req| None)),
            ws: Mutex::new(Arc::new(replay_ws)),
            raw: Mutex::default(),
            requests: Mutex::default(),
            received: Mutex::default(),
            streams: Mutex::default(),
        });
        let mut server = Self {
            port: 0,
            ip,
            shared,
            stop: Arc::new(AtomicBool::new(false)),
            accept: None,
        };
        server.listen();
        server
    }

    fn listen(&mut self) {
        let listener = TcpListener::bind((self.ip, 0)).expect("a loopback port");
        listener.set_nonblocking(true).expect("non-blocking");
        self.port = listener.local_addr().expect("an address").port();
        self.stop = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&self.stop);
        let shared = Arc::clone(&self.shared);
        self.accept = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).expect("blocking");
                        if let Ok(clone) = stream.try_clone() {
                            lock(&shared.streams).push(clone);
                        }
                        let shared = Arc::clone(&shared);
                        // What a real T3 would log is no log of keeper's.
                        let quiet = tracing::subscriber::NoSubscriber::new();
                        std::thread::spawn(move || {
                            tracing::subscriber::with_default(quiet, || serve(stream, &shared));
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }));
    }

    /// Gone at once, as a killed server: its connections drop (1006) and
    /// nothing listens on its port.
    pub fn kill(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        for stream in lock(&self.shared.streams).drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// Killed, then started again on a new port with the same script.
    pub fn restart(&mut self) {
        self.kill();
        self.listen();
    }

    pub fn on_http(&self, f: impl Fn(&Req) -> Resp + Send + Sync + 'static) {
        *lock(&self.shared.http) = Arc::new(f);
    }

    pub fn on_upgrade(&self, f: impl Fn(&Req) -> Option<Resp> + Send + Sync + 'static) {
        *lock(&self.shared.gate) = Arc::new(f);
    }

    pub fn on_ws(&self, f: impl Fn(&mut Ws) + Send + Sync + 'static) {
        *lock(&self.shared.ws) = Arc::new(f);
    }

    /// From now on `f` answers an upgrade byte by byte, its request read.
    pub fn on_raw_upgrade(&self, f: impl Fn(&mut TcpStream, &Req) + Send + Sync + 'static) {
        *lock(&self.shared.raw) = Some(Arc::new(f));
    }

    /// Every request and upgrade received, in order.
    pub fn requests(&self) -> Vec<Req> {
        lock(&self.shared.requests).clone()
    }

    /// Every socket frame received, Acks included.
    pub fn received(&self) -> Vec<Value> {
        lock(&self.shared.received).clone()
    }

    /// The `Request` frames received with tag `tag`.
    pub fn requested(&self, tag: &str) -> Vec<Value> {
        self.received()
            .into_iter()
            .filter(|frame| frame["_tag"] == "Request" && frame["tag"] == tag)
            .collect()
    }
}

impl Drop for FakeT3 {
    fn drop(&mut self) {
        self.kill();
    }
}

fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
}

fn serve(mut stream: TcpStream, shared: &Arc<Shared>) {
    // Peek until the head is in, so a socket's upgrade is read by tungstenite.
    let mut buffer = vec![0u8; 16 * 1024];
    let started = Instant::now();
    let length = loop {
        let Ok(n) = stream.peek(&mut buffer) else {
            return;
        };
        if n == 0 {
            return;
        }
        if let Some(end) = head_end(&buffer[..n]) {
            break end;
        }
        if started.elapsed() > Duration::from_secs(5) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let head = String::from_utf8_lossy(&buffer[..length]).into_owned();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let mut req = Req {
        method,
        target,
        headers,
        body: Vec::new(),
    };
    let upgrade = req
        .header("upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if upgrade {
        lock(&shared.requests).push(req.clone());
        let raw = lock(&shared.raw).clone();
        if let Some(raw) = raw {
            let _ = stream.read_exact(&mut buffer[..length]);
            raw(&mut stream, &req);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        let gate = Arc::clone(&lock(&shared.gate));
        if let Some(refusal) = gate(&req) {
            let _ = stream.read_exact(&mut buffer[..length]);
            respond(&mut stream, &refusal);
            return;
        }
        let Ok(socket) = tungstenite::accept(stream) else {
            return;
        };
        let handler = Arc::clone(&lock(&shared.ws));
        let mut ws = Ws {
            socket,
            shared: Arc::clone(shared),
        };
        handler(&mut ws);
        // Gone as a socket whose server went: the record's clone keeps no
        // connection open.
        let _ = ws.socket.get_ref().shutdown(Shutdown::Both);
        return;
    }
    let _ = stream.read_exact(&mut buffer[..length]);
    if let Some(content_length) = req
        .header("content-length")
        .and_then(|value| value.parse::<usize>().ok())
    {
        if content_length > 0 {
            let mut body = vec![0u8; content_length];
            if stream.read_exact(&mut body).is_err() {
                return;
            }
            req.body = body;
        }
    }
    lock(&shared.requests).push(req.clone());
    let handler = Arc::clone(&lock(&shared.http));
    respond(&mut stream, &handler(&req));
}

fn respond(stream: &mut TcpStream, resp: &Resp) {
    let mut out = format!(
        "HTTP/1.1 {} Scripted\r\ncontent-length: {}\r\nconnection: close\r\n",
        resp.status,
        resp.body.len()
    );
    for (key, value) in &resp.headers {
        out.push_str(&format!("{key}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&resp.body);
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
}

/// The scripted server's side of one socket.
pub(crate) struct Ws {
    socket: WebSocket<TcpStream>,
    shared: Arc<Shared>,
}

impl Ws {
    /// The next text frame, recorded; `None` once the connection is gone.
    pub fn recv(&mut self) -> Option<Value> {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap_or(Value::Null);
                    lock(&self.shared.received).push(frame.clone());
                    return Some(frame);
                }
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    /// The next `Request` frame, Acks and Pings passed by.
    pub fn request(&mut self) -> Option<Value> {
        loop {
            let frame = self.recv()?;
            if frame["_tag"] == "Request" {
                return Some(frame);
            }
        }
    }

    pub fn send(&mut self, frame: &Value) -> bool {
        self.socket.send(Message::text(frame.to_string())).is_ok()
    }

    pub fn exit(&mut self, id: &Value, value: &Value) -> bool {
        self.send(&json!({
            "_tag": "Exit", "requestId": id, "exit": { "_tag": "Success", "value": value }
        }))
    }

    pub fn chunk(&mut self, id: &Value, values: Value) -> bool {
        self.send(&json!({ "_tag": "Chunk", "requestId": id, "values": values }))
    }

    /// A clean close with `code`.
    pub fn close(&mut self, code: u16) {
        use tungstenite::protocol::frame::coding::CloseCode;
        use tungstenite::protocol::CloseFrame;
        let _ = self.socket.close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: "".into(),
        }));
        let _ = self.socket.flush();
        // Read until the client answers or goes.
        while self.socket.read().is_ok() {}
    }

    /// Keep the connection open, reading, until the client goes.
    pub fn hold(&mut self) {
        while self.recv().is_some() {}
    }
}

/// The recorded value a `Request` with `tag` answers, or `None`.
pub(crate) fn recorded_answer(frame: &Value) -> Option<Value> {
    let tag = frame["tag"].as_str()?;
    let answer_of = |exchange: &Value| {
        exchange
            .as_array()?
            .iter()
            .find(|entry| entry["dir"] == "recv" && entry["frame"]["_tag"] == "Exit")
            .map(|entry| entry["frame"]["exit"].clone())
    };
    match tag {
        "orchestration.getArchivedShellSnapshot" => answer_of(&fixture("ws-archived-shell")),
        "orchestration.getOlderSettledThreads" => {
            let older = fixture("ws-older-settled");
            let page = if frame["payload"]["limit"] == 0 {
                "countsOnly"
            } else if frame["payload"]["before"]["threadId"].is_string() {
                "nextPage"
            } else {
                "firstPage"
            };
            answer_of(&older[page])
        }
        "orchestration.dispatchCommand" => {
            Some(json!({ "_tag": "Success", "value": { "sequence": 283 } }))
        }
        _ => None,
    }
}

/// The scripted socket: recorded answers to calls; a shell subscription
/// answers the recorded empty snapshot and `synchronized`, then holds.
pub(crate) fn replay_ws(ws: &mut Ws) {
    while let Some(frame) = ws.request() {
        let id = frame["id"].clone();
        if frame["tag"] == "orchestration.subscribeShell" {
            ws.chunk(&id, json!([{ "kind": "synchronized" }]));
            continue;
        }
        let exit = recorded_answer(&frame).unwrap_or_else(|| {
            json!({ "_tag": "Failure", "cause": [{ "_tag": "Die", "defect": "Unknown request tag" }] })
        });
        if !ws.send(&json!({ "_tag": "Exit", "requestId": id, "exit": exit })) {
            return;
        }
    }
}

/// The scripted HTTP routes. `session_ends` replaces the session's end in
/// `/api/auth/session`'s answer.
pub(crate) fn replay_http_of(session_ends: Option<String>) -> impl Fn(&Req) -> Resp + Send + Sync {
    move |req: &Req| {
        if req.path() == "/.well-known/t3/environment" {
            return Resp::recorded("environment");
        }
        if req.header("x-t3-orchestration-protocol") != Some("2") {
            return Resp::empty(400);
        }
        // A credential of any value is taken; a test that needs one refused
        // scripts its own answer.
        let authorized = req
            .header("authorization")
            .is_some_and(|value| value.starts_with("Bearer "));
        if !authorized {
            return Resp::recorded("http-401-missing-token");
        }
        let path = req.path();
        if path == "/api/auth/session" {
            let mut session = body("auth-session");
            if let Some(ends) = &session_ends {
                session["expiresAt"] = json!(ends);
            }
            return Resp::json(200, &session);
        }
        if path == "/api/orchestration/shell" {
            return Resp::recorded("http-shell");
        }
        let transcript = format!(
            "/api/orchestration/threads/{}/transcript",
            body("http-transcript")["threadId"]
                .as_str()
                .unwrap_or_default()
        );
        if path == transcript {
            return Resp::recorded("http-transcript");
        }
        if path.starts_with("/api/orchestration/threads/") {
            return Resp::recorded("http-transcript-404");
        }
        Resp::empty(404)
    }
}

/// Whose sockets a test says they are.
pub(crate) struct Owners {
    pub listeners: Result<Vec<u32>, ()>,
    /// Who takes each connection, in the order they are made; the last one
    /// takes every further one.
    far_ends: Mutex<Vec<Result<FarEnd, ()>>>,
    /// The connections asked about.
    asked: Mutex<Vec<SocketAddr>>,
}

impl Owners {
    /// Listeners of `listeners`, and connections taken by the person.
    pub fn listening(listeners: Result<Vec<u32>, ()>) -> Self {
        Self::taking(listeners, vec![Ok(FarEnd::Held(me()))])
    }

    pub fn taking(listeners: Result<Vec<u32>, ()>, far_ends: Vec<Result<FarEnd, ()>>) -> Self {
        Self {
            listeners,
            far_ends: Mutex::new(far_ends),
            asked: Mutex::default(),
        }
    }
}

impl Sockets for Owners {
    fn listeners(&self, _to: SocketAddr) -> BoxFuture<'_, Result<Vec<u32>, ()>> {
        let listeners = self.listeners.clone();
        Box::pin(async move { listeners })
    }

    fn far_end(&self, ours: SocketAddr, _theirs: SocketAddr) -> BoxFuture<'_, Result<FarEnd, ()>> {
        let mut asked = lock(&self.asked);
        let mut far_ends = lock(&self.far_ends);
        // A connection asked about again is the same one.
        if !asked.is_empty() && !asked.contains(&ours) && far_ends.len() > 1 {
            let _ = far_ends.remove(0);
        }
        asked.push(ours);
        let answer = far_ends.first().copied().unwrap_or(Err(()));
        Box::pin(async move { answer })
    }
}

pub(crate) fn mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("a mode");
}

/// This process's user id.
pub(crate) fn me() -> u32 {
    rustix::process::getuid().as_raw()
}

/// The fake command line: it records each argv (one line, arguments parted
/// by `\x1f`) and prints `<name>.out`, exiting with `<name>.exit`. While
/// `<name>.hold` is there it stands still, a minute at the most.
const CLI: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
for arg in "$@"; do printf '%s\037' "$arg" >> "$dir/argv.log"; done
env > "$dir/env.log"
printf '%s' "$0" > "$dir/self.log"
pwd > "$dir/cwd.log"
printf '\n' >> "$dir/argv.log"
case "$1 $2 $3" in
  "auth session issue") name=issue ;;
  "auth session revoke") name=revoke ;;
  "auth session list") name=list ;;
  "auth pairing create") name=pairing ;;
  *) name=other ;;
esac
[ -f "$dir/$name.sleep" ] && sleep "$(cat "$dir/$name.sleep")"
left=1200
while [ -f "$dir/$name.hold" ] && [ "$left" -gt 0 ]; do sleep 0.05; left=$((left - 1)); done
[ -f "$dir/$name.out" ] && cat "$dir/$name.out"
code=0
[ -f "$dir/$name.exit" ] && code="$(cat "$dir/$name.exit")"
exit "$code"
"#;

/// A scripted T3, its scratch home, a fake command line, a secret store
/// and a clock.
pub(crate) struct Scene {
    pub dir: tempfile::TempDir,
    pub home: PathBuf,
    pub bin: PathBuf,
    pub secrets: Arc<MemorySecrets>,
    pub clock: FakeClock,
    pub server: FakeT3,
}

/// Milliseconds of an ISO time.
pub(crate) fn at(iso: &str) -> u64 {
    crate::decode::ms(Some(iso)).expect("a time")
}

/// The scripted clock's start: an hour after the fixtures were recorded.
pub(crate) const NOW: &str = "2026-12-22T11:00:00.000Z";

/// A scratch directory in folders nobody else may write, as the person's
/// home is: `/tmp` is everybody's.
fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("this test binary");
    let folder = exe.parent().expect("its folder").canonicalize();
    tempfile::Builder::new()
        .prefix("keeper-t3-")
        .tempdir_in(folder.expect("its folder"))
        .expect("a scratch directory")
}

impl Scene {
    pub fn new() -> Self {
        let dir = scratch();
        let home = dir.path().join("home");
        let bin = dir.path().join("cli");
        std::fs::create_dir_all(home.join("userdata")).expect("a home");
        std::fs::create_dir_all(&bin).expect("a cli directory");
        let script = bin.join("t3");
        std::fs::write(&script, CLI).expect("the fake cli");
        // Whatever this process's umask is.
        for path in [&home, &home.join("userdata"), &bin, &script] {
            mode(path, 0o755);
        }
        let scene = Self {
            dir,
            home,
            bin,
            secrets: Arc::new(MemorySecrets::default()),
            clock: FakeClock::at(at(NOW)),
            server: FakeT3::start(),
        };
        scene.write_runtime(&scene.runtime_of(scene.server.port));
        scene.issues(
            TOKEN,
            SESSION,
            &["orchestration:read", "orchestration:operate"],
        );
        scene
    }

    /// The runtime file a running server on `port` writes.
    pub fn runtime_of(&self, port: u16) -> Value {
        let mut runtime = fixture("server-runtime");
        runtime["pid"] = json!(std::process::id());
        runtime["port"] = json!(port);
        runtime["origin"] = json!(format!("http://127.0.0.1:{port}"));
        runtime
    }

    pub fn write_runtime(&self, runtime: &Value) {
        let file = self.home.join(crate::discover::RUNTIME_FILE);
        std::fs::write(&file, runtime.to_string()).expect("the runtime file");
        mode(&file, 0o644);
    }

    /// The fake command line answers `name` (issue, revoke, list, pairing)
    /// with `out` and `exit`.
    pub fn cli_says(&self, name: &str, out: &str, exit: i32) {
        std::fs::write(self.bin.join(format!("{name}.out")), out).expect("cli output");
        std::fs::write(self.bin.join(format!("{name}.exit")), exit.to_string()).expect("cli exit");
    }

    /// `auth session issue` prints a session with `token`, `session` and
    /// `scopes`, ending 30 days after the recording.
    pub fn issues(&self, token: &str, session: &str, scopes: &[&str]) {
        self.issues_until(token, session, scopes, "2027-01-21T10:56:33.602Z");
    }

    pub fn issues_until(&self, token: &str, session: &str, scopes: &[&str], ends: &str) {
        let mut issued = fixture("cli-session-issue")["stdout"].clone();
        issued["token"] = json!(token);
        issued["sessionId"] = json!(session);
        issued["scopes"] = json!(scopes);
        issued["expiresAt"] = json!(ends);
        issued["client"]["label"] = json!("keeper");
        self.cli_says("issue", &issued.to_string(), 0);
    }

    /// Every argv the fake command line ran with.
    pub fn argv(&self) -> Vec<Vec<String>> {
        let log = std::fs::read_to_string(self.bin.join("argv.log")).unwrap_or_default();
        log.lines()
            .map(|line| {
                line.split('\u{1f}')
                    .filter(|arg| !arg.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .collect()
    }

    pub fn environment(&self) -> Environment {
        Environment {
            cli: Some(self.bin.join("t3")),
            home: Some(self.home.clone()),
            t3_home: None,
            user_home: None,
            path: None,
        }
    }

    pub fn config(&self, environment: Environment) -> Config {
        Config {
            environment,
            secrets: Arc::clone(&self.secrets) as Arc<_>,
            clock: Arc::new(self.clock.clone()),
        }
    }

    /// The provider over this scene, with test timing and this device's
    /// listeners.
    pub fn provider(&self) -> T3Server {
        self.provider_with(Some(me()), Arc::new(crate::peer::System))
    }

    pub fn provider_with(&self, uid: Option<u32>, sockets: Arc<dyn Sockets>) -> T3Server {
        T3Server::with(self.config(self.environment()), timing(), uid, sockets)
    }

    /// The record kept for the fixtures' home.
    pub fn record(&self) -> Option<Value> {
        use keeper_ports::companion::Secrets as _;
        self.secrets
            .get(&format!("companion/{ENVIRONMENT}"))
            .expect("the store")
            .map(|text| serde_json::from_str(&text).expect("a record"))
    }
}

/// Test timing: the same code, in milliseconds.
pub(crate) fn timing() -> Timing {
    Timing {
        request: Duration::from_secs(5),
        transcribe: Duration::from_secs(5),
        cli: Duration::from_secs(5),
        connect: Duration::from_secs(1),
        tick: Duration::from_millis(20),
        backoff_first: Duration::from_millis(20),
        backoff_max: Duration::from_millis(200),
        ..Timing::default()
    }
}
