//! `keeper-web-host` as a real process (story E04 S1; E04-REQ-03 …
//! E04-REQ-06): the origin refused before anything is dialled, the
//! browser's length-prefixed messages carried to a real `keeperd` as the Web
//! door and back, the `wire.web` switch, the frames the host answers itself,
//! a long reply in parts, and no keeper at all.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_wire_api::browser::{origin, PART_LIMIT};
use keeper_wire_api::{line, Reply, ServerFrame, ServerHello, MAX_LINE_BYTES, WIRE_V1};
use serde_json::{json, Value};

const WEB_OFF: &str = "keeper's browser door is off: switch it on in keeper's Settings";
const WIRE_OFF: &str = "keeper's wire is off: switch it on in keeper's Settings";
const NOT_RUNNING: &str = "keeper is not running, or its wire is off";
const WAIT: Duration = Duration::from_secs(20);

/// The keeperd binary: `KEEPERD_BIN`, else the one built in the profile
/// directory this test binary lies under (as keeperd's tests find
/// keeper-cli).
fn keeperd_bin() -> PathBuf {
    if let Some(bin) = std::env::var_os("KEEPERD_BIN") {
        return PathBuf::from(bin);
    }
    let exe = std::env::current_exe().expect("the test binary");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("keeperd"))
        .find(|bin| bin.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no keeperd above {}; build keeperd first: cargo build -p keeperd",
                exe.display()
            )
        })
}

/// A home whose data directory is the app's, where `dirs::data_dir()` puts
/// it: `<home>/Library/Application Support/dev.tgorka.keeper` on macOS,
/// `$XDG_DATA_HOME/dev.tgorka.keeper` (`XDG_DATA_HOME` = the home)
/// elsewhere. Under `/tmp`, so the socket's path fits `sun_path`.
struct Home {
    home: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::Builder::new()
            .prefix("kw")
            .tempdir_in("/tmp")
            .expect("home");
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let this = Self { home };
        std::fs::create_dir_all(this.data()).unwrap();
        std::fs::set_permissions(this.data(), std::fs::Permissions::from_mode(0o700)).unwrap();
        this
    }

    fn data(&self) -> PathBuf {
        let base = if cfg!(target_os = "macos") {
            self.home.path().join("Library").join("Application Support")
        } else {
            self.home.path().to_path_buf()
        };
        base.join("dev.tgorka.keeper")
    }

    fn socket(&self) -> PathBuf {
        keeper_wire_api::socket_path(&self.data())
    }

    /// `wire/` (0700), as keeper's server makes it, for a test's listener.
    fn wire_dir(&self) {
        keeper_wire_api::place::prepare_wire_dir(&self.data()).unwrap();
    }

    /// The app's `keeper.db` holding `values` in its settings table.
    fn keeper_db(&self, values: &[(&str, &str)]) {
        let conn = rusqlite::Connection::open(self.data().join("keeper.db")).unwrap();
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();
        for (key, value) in values {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)",
                [key, value],
            )
            .unwrap();
        }
    }

    /// Set `key` in keeperd's `wire/state.db`, which it reads at every call.
    fn state(&self, key: &str, value: &str) {
        let conn = rusqlite::Connection::open(self.data().join("wire").join("state.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )
        .unwrap();
    }
}

/// A running `keeperd` and what it wrote on stderr.
struct Keeperd {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Keeperd {
    fn start(home: &Home) -> Self {
        let mut child = Command::new(keeperd_bin())
            .arg("--data-dir")
            .arg(home.data())
            .env("RUST_LOG", "info")
            // Its settings are read below this home, never the person's.
            .env("HOME", home.home.path())
            .env("XDG_CONFIG_HOME", home.home.path().join("config"))
            .env_remove("KEEPER_WIRE_DEBUG_ON")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("keeperd starts");
        let stderr = child.stderr.take().expect("stderr");
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&lines);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { return };
                kept.lock().unwrap().push(line);
            }
        });
        let keeperd = Self { child, lines };
        assert!(
            until(WAIT, || keeperd.said("daemon.ready")),
            "keeperd is not ready: {:?}",
            keeperd.lines()
        );
        keeperd
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn said(&self, text: &str) -> bool {
        self.lines().iter().any(|line| line.contains(text))
    }
}

impl Drop for Keeperd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until(within: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    done()
}

/// `keeper-web-host` as the browser runs it: framed messages on its stdin
/// and stdout.
struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: mpsc::Receiver<Vec<u8>>,
}

impl Host {
    fn spawn(home: &Home, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_keeper-web-host"))
            .args(args)
            .env_clear()
            .env("HOME", home.home.path())
            .env("XDG_DATA_HOME", home.home.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("RUST_LOG", "info")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("keeper-web-host starts");
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().expect("stdout");
        let (tx, messages) = mpsc::channel();
        std::thread::spawn(move || loop {
            let mut header = [0_u8; 4];
            if stdout.read_exact(&mut header).is_err() {
                return;
            }
            let mut body = vec![0_u8; u32::from_ne_bytes(header) as usize];
            if stdout.read_exact(&mut body).is_err() || tx.send(body).is_err() {
                return;
            }
        });
        Self {
            child,
            stdin,
            messages,
        }
    }

    /// Started by the browser for keeper's extension.
    fn browser(home: &Home) -> Self {
        Self::spawn(home, &[&origin()])
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn send(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).unwrap();
        let mut framed = u32::try_from(body.len()).unwrap().to_ne_bytes().to_vec();
        framed.extend_from_slice(&body);
        self.send_raw(&framed);
    }

    fn raw_message(&self) -> Vec<u8> {
        self.messages
            .recv_timeout(WAIT)
            .expect("a message from the host")
    }

    fn message(&self) -> Value {
        serde_json::from_slice(&self.raw_message()).expect("JSON")
    }

    /// Whether the host wrote nothing more within `within`.
    fn silent(&self, within: Duration) -> bool {
        self.messages.recv_timeout(within).is_err()
    }

    /// One call, and the terminal frame with its id.
    fn call(&mut self, operation: &str) -> Value {
        let call_id = keeper_wire_api::new_call_id();
        self.send(
            &json!({"type": "call", "call_id": call_id, "operation": operation,
            "input": {}}),
        );
        self.terminal(&call_id)
    }

    fn terminal(&self, call_id: &str) -> Value {
        loop {
            let message = self.message();
            if message["call_id"] == call_id
                && matches!(message["type"].as_str(), Some("reply" | "end"))
            {
                return message;
            }
        }
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    fn exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status;
            }
            assert!(Instant::now() < deadline, "keeper-web-host did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// E04-REQ-03: another extension's origin, a near miss, or no argument at
/// all: exit 2, nothing on stdout, and the listener at `wire.sock` saw no
/// connection.
#[test]
fn another_origin_exits_2_and_dials_nothing() {
    let home = Home::new();
    home.wire_dir();
    let spy = UnixListener::bind(home.socket()).unwrap();
    spy.set_nonblocking(true).unwrap();
    let pinned = origin();
    let near = pinned.trim_end_matches('/').to_owned();
    for args in [
        vec!["chrome-extension://other/"],
        vec![near.as_str()],
        vec!["--origin", pinned.as_str()],
        vec![],
    ] {
        let mut host = Host::spawn(&home, &args);
        let status = host.exit();
        assert_eq!(status.code(), Some(2), "{args:?}");
        assert!(host.silent(Duration::from_millis(100)), "{args:?}");
        match spy.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            other => panic!("the host dialled for {args:?}: {other:?}"),
        }
    }
}

/// No keeper: one framed `close` `UNAVAILABLE` `not_running`, exit 1.
#[test]
fn no_keeper_is_one_close_and_exit_1() {
    let home = Home::new();
    let mut host = Host::browser(&home);
    let close = host.message();
    assert_eq!(close["type"], "close", "{close}");
    assert_eq!(close["error"]["code"], "UNAVAILABLE", "{close}");
    assert_eq!(close["error"]["reason"], "not_running", "{close}");
    assert_eq!(close["error"]["message"], NOT_RUNNING, "{close}");
    assert_eq!(host.exit().code(), Some(1));
    assert!(host.silent(Duration::from_millis(100)));
}

/// E04-REQ-04, E04-REQ-06: against a real `keeperd` with the wire on: its
/// `hello` comes through; with `wire.web` absent every call, stream and
/// `describe` is `REFUSED` `web_off`; switched on, `app.version` answers
/// keeper's version and keeperd's line says `door=Web`; the frame types
/// the host answers itself never reach keeper; stdin's end is exit 0.
#[test]
fn the_web_door_through_keeperd() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let keeperd = Keeperd::start(&home);
    let mut host = Host::browser(&home);
    let hello = host.message();
    assert_eq!(hello["type"], "hello", "{hello}");
    assert_eq!(hello["wire"], WIRE_V1, "{hello}");

    let refused = host.call("app.version");
    assert_eq!(refused["error"]["code"], "REFUSED", "{refused}");
    assert_eq!(refused["error"]["reason"], "web_off", "{refused}");
    assert_eq!(refused["error"]["message"], WEB_OFF, "{refused}");
    for (kind, operation) in [("watch", "app.health"), ("describe", "")] {
        let call_id = keeper_wire_api::new_call_id();
        let mut frame = json!({"type": kind, "call_id": call_id, "input": {}});
        if !operation.is_empty() {
            frame["operation"] = json!(operation);
        }
        host.send(&frame);
        let answer = host.terminal(&call_id);
        assert_eq!(answer["error"]["reason"], "web_off", "{kind}: {answer}");
    }
    // A frame that says another door is the Web door all the same.
    let call_id = keeper_wire_api::new_call_id();
    host.send(
        &json!({"type": "call", "call_id": call_id, "operation": "app.version",
        "input": {}, "door": "cli"}),
    );
    assert_eq!(host.terminal(&call_id)["error"]["reason"], "web_off");

    home.state("wire.web", "on");
    let version = host.call("app.version");
    assert!(version.get("error").is_none(), "{version}");
    assert_eq!(
        version["output"]["version"],
        env!("CARGO_PKG_VERSION"),
        "{version}"
    );
    assert!(
        until(WAIT, || keeperd.lines().iter().any(|line| line
            .contains("app.version")
            && line.contains("door=Web"))),
        "{:?}",
        keeperd.lines()
    );

    for kind in ["hello", "open_window", "telnet"] {
        let call_id = keeper_wire_api::new_call_id();
        host.send(&json!({"type": kind, "call_id": call_id, "wire": [WIRE_V1]}));
        let answer = host.terminal(&call_id);
        assert_eq!(
            answer["error"]["code"], "INVALID_ARGUMENT",
            "{kind}: {answer}"
        );
        assert_eq!(answer["error"]["field"], "/type", "{kind}: {answer}");
    }
    // The connection is still keeper's.
    assert!(host.call("app.version").get("output").is_some());

    home.state("wire.web", "off");
    assert_eq!(host.call("app.version")["error"]["reason"], "web_off");

    host.close_stdin();
    assert_eq!(host.exit().code(), Some(0));
}

/// E04-REQ-06: keeperd with the wire off answers the Web door as every
/// door: `REFUSED` `wire_off`.
#[test]
fn the_wire_off_is_wire_off_on_the_web_door() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon"), ("wire.web", "on")]);
    let _keeperd = Keeperd::start(&home);
    let mut host = Host::browser(&home);
    let hello = host.message();
    assert_eq!(hello["state"], "launcher", "{hello}");
    let answer = host.call("app.version");
    assert_eq!(answer["error"]["reason"], "wire_off", "{answer}");
    assert_eq!(answer["error"]["message"], WIRE_OFF, "{answer}");
}

/// A keeper of the test's own on the socket: it says `hello`, keeps every
/// line it reads, and answers every call with `output`.
struct TestServer {
    seen: Arc<Mutex<Vec<Value>>>,
}

impl TestServer {
    fn start(home: &Home, output: Value) -> Self {
        home.wire_dir();
        let listener = UnixListener::bind(home.socket()).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        std::thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let hello = ServerFrame::Hello(ServerHello {
                wire: WIRE_V1.to_owned(),
                app_version: "0".to_owned(),
                catalogue_digest: String::new(),
                max_line_bytes: MAX_LINE_BYTES as u64,
                max_in_flight: 8,
                state: None,
            });
            writer.write_all(&line(&hello)).unwrap();
            for text in reader.lines() {
                let Ok(text) = text else { return };
                let frame: Value = serde_json::from_str(&text).unwrap();
                kept.lock().unwrap().push(frame.clone());
                if frame["type"] == "call" {
                    let reply = ServerFrame::Reply(Reply {
                        call_id: frame["call_id"].as_str().unwrap().to_owned(),
                        output: Some(output.clone()),
                        error: None,
                    });
                    if writer.write_all(&line(&reply)).is_err() {
                        return;
                    }
                }
            }
        });
        Self { seen }
    }

    fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

/// E04-REQ-05: a 3 MB reply comes as three or more `part` messages, each
/// within Chromium's 1 MB, numbered in order under one id; joined, they are
/// the line keeper wrote. The frame keeper read carried `"door":"web"`.
#[test]
fn a_long_reply_comes_in_parts() {
    let home = Home::new();
    let text = "keeper \"web\" ż\\".repeat(3 * 1024 * 1024 / 16);
    let server = TestServer::start(&home, json!({"text": text}));
    let mut host = Host::browser(&home);
    assert_eq!(host.message()["type"], "hello");
    let call_id = keeper_wire_api::new_call_id();
    host.send(
        &json!({"type": "call", "call_id": call_id, "operation": "fx.big",
        "input": {}}),
    );
    let mut parts = Vec::new();
    loop {
        let raw = host.raw_message();
        assert!(raw.len() <= PART_LIMIT, "{}", raw.len());
        let part: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(part["type"], "part", "{}", part["type"]);
        assert_eq!(part["index"], parts.len());
        let count = part["count"].as_u64().unwrap() as usize;
        parts.push(part);
        if parts.len() == count {
            break;
        }
    }
    assert!(parts.len() >= 3, "{}", parts.len());
    assert!(parts.iter().all(|part| part["id"] == parts[0]["id"]));
    let joined: String = parts
        .iter()
        .map(|part| part["data"].as_str().unwrap())
        .collect();
    let expected = ServerFrame::Reply(Reply {
        call_id: call_id.clone(),
        output: Some(json!({"text": text})),
        error: None,
    });
    let mut expected = line(&expected);
    expected.pop();
    assert_eq!(joined.as_bytes(), expected.as_slice());
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["door"], "web");
    assert_eq!(seen[0]["call_id"], call_id);
}

/// E04-REQ-04: a body that is not a JSON object ends the conversation with
/// `close` `framing`, exit 1; nothing reaches keeper.
#[test]
fn a_message_that_is_no_object_closes() {
    let home = Home::new();
    let server = TestServer::start(&home, json!({}));
    let mut host = Host::browser(&home);
    assert_eq!(host.message()["type"], "hello");
    let body = b"[\"call\"]";
    let mut framed = u32::try_from(body.len()).unwrap().to_ne_bytes().to_vec();
    framed.extend_from_slice(body);
    host.send_raw(&framed);
    let close = host.message();
    assert_eq!(close["type"], "close", "{close}");
    assert_eq!(close["error"]["reason"], "framing", "{close}");
    assert_eq!(host.exit().code(), Some(1));
    assert!(server.seen().is_empty());
}

/// E04-REQ-04: a length over the envelope's 4 MiB line limit ends the
/// conversation with `close` `line_too_long`, exit 1, before its body is
/// read.
#[test]
fn a_message_over_the_line_limit_closes() {
    let home = Home::new();
    let server = TestServer::start(&home, json!({}));
    let mut host = Host::browser(&home);
    assert_eq!(host.message()["type"], "hello");
    let length = u32::try_from(MAX_LINE_BYTES + 1).unwrap();
    host.send_raw(&length.to_ne_bytes());
    let close = host.message();
    assert_eq!(close["type"], "close", "{close}");
    assert_eq!(close["error"]["code"], "RESOURCE_EXHAUSTED", "{close}");
    assert_eq!(close["error"]["reason"], "line_too_long", "{close}");
    assert_eq!(host.exit().code(), Some(1));
    assert!(server.seen().is_empty());
}
