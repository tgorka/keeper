//! `keeperd` as a real process (story E02 S2; Decision (h): the "Linux e2e
//! script" rows run here, driving the real `keeperd`, `keeper-cli` and
//! `keeper-cli mcp`): the lock taken first, `embedded` refused, the launcher
//! while the wire is off, the catalogue with no window while it is on, the
//! ready and stores lines, the stop on SIGTERM, and a second start that
//! reads no `keeper.db`. Story E02 S3: `a2ui/a2ui.db` is keeperd's, an
//! agent draws with no window and starts none, and `open_window` with no
//! `keeper` to start answers `window_unstarted`. These tests never start a
//! real window: each `keeperd` is told (a debug build's `KEEPER_SHELL_BIN`)
//! that its `keeper` is missing; `tests/shell_e2e.rs` starts the real one.
//! Story E03 S1 adds the service manager's side on Linux: `--service`
//! serves in embedded mode, `READY=1` reaches a `$NOTIFY_SOCKET` (a path or
//! an `@abstract` name) only once `wire.sock` exists, a held lock exits 3
//! with nothing sent, and SIGTERM sends `STOPPING=1`.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/stores.rs"]
mod stores;

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_wire_api::client::Client;
use keeper_wire_api::{Code, DataLock};
use serde_json::{json, Value};

const WINDOW_CLOSED: &str = "keeper's window is not open";
const WIRE_OFF: &str = "keeper's wire is off: switch it on in keeper's Settings";

/// The keeper-cli binary: `KEEPER_CLI_BIN`, else the one built in the
/// profile directory this test binary lies under (as the shell's tests find
/// it, `keeper/src/wire.rs`).
fn keeper_cli() -> PathBuf {
    if let Some(bin) = std::env::var_os("KEEPER_CLI_BIN") {
        return PathBuf::from(bin);
    }
    let exe = std::env::current_exe().expect("the test binary");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("keeper-cli"))
        .find(|bin| bin.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no keeper-cli above {}; build keeper-cli first: cargo build -p keeper-cli",
                exe.display()
            )
        })
}

/// A home whose data directory is the app's, where `dirs::data_dir()` puts
/// it for keeper-cli: `<home>/Library/Application Support/dev.tgorka.keeper`
/// on macOS, `$XDG_DATA_HOME/dev.tgorka.keeper` (`XDG_DATA_HOME` = the home)
/// elsewhere. The home lies under `/tmp`, so the socket's path fits macOS's
/// 104-byte `sun_path`.
struct Home {
    home: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::Builder::new()
            .prefix("kd")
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

    fn store_log(&self) -> PathBuf {
        self.home.path().join("stores.log")
    }

    fn stores_opened(&self) -> Vec<String> {
        std::fs::read_to_string(self.store_log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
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

    /// `keeper-cli --json <args>` against this home's data directory.
    fn cli(&self, args: &[&str]) -> (Option<i32>, Value, String) {
        let out = Command::new(keeper_cli())
            .arg("--json")
            .args(args)
            .env_clear()
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .expect("keeper-cli runs");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let last = stdout.lines().last().unwrap_or_default();
        let document = serde_json::from_str(last).unwrap_or(Value::Null);
        (out.status.code(), document, stdout)
    }
}

/// A running `keeperd` and what it wrote on stderr.
struct Keeperd {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Keeperd {
    fn spawn(home: &Home) -> Self {
        Self::spawn_full(home, &[], None, &[])
    }

    /// Spawned with `args` after `--data-dir`, and `notify` as its
    /// `$NOTIFY_SOCKET` (none otherwise, whatever the test runner has).
    #[cfg(target_os = "linux")]
    fn spawn_with(home: &Home, args: &[&str], notify: Option<&str>) -> Self {
        Self::spawn_full(home, args, notify, &[])
    }

    /// [`Self::spawn`] with `vars` set too.
    fn spawn_vars(home: &Home, vars: &[(&str, &Path)]) -> Self {
        Self::spawn_full(home, &[], None, vars)
    }

    fn spawn_full(
        home: &Home,
        args: &[&str],
        notify: Option<&str>,
        vars: &[(&str, &Path)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_keeperd"));
        command.env_remove("KEEPER_TEST_SECRETS");
        for (name, value) in vars {
            command.env(name, value);
        }
        command
            .arg("--data-dir")
            .arg(home.data())
            .args(args)
            .env("RUST_LOG", "info")
            // keeper-core's settings layers are read under this home, never
            // the person's (story E05 S1).
            .env("HOME", home.home.path())
            .env("KEEPER_DAEMON_STORE_LOG", home.store_log())
            .env("KEEPER_SHELL_BIN", home.home.path().join("no-keeper-here"))
            .env_remove("KEEPER_WIRE_DEBUG_ON")
            .env_remove("NOTIFY_SOCKET");
        if let Some(notify) = notify {
            command.env("NOTIFY_SOCKET", notify);
        }
        let mut child = command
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
        Self { child, lines }
    }

    /// Spawned, and ready (`daemon.ready` logged).
    fn start(home: &Home) -> Self {
        Self::ready(Self::spawn(home))
    }

    fn ready(keeperd: Self) -> Self {
        assert!(
            until(Duration::from_secs(20), || keeperd.said("daemon.ready")),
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

    /// The first line with `text`. It may still be on its way: `daemon.stores` is logged just after
    /// the `daemon.ready` a test waits for.
    fn line(&self, text: &str) -> String {
        until(Duration::from_secs(5), || self.said(text));
        self.lines()
            .into_iter()
            .find(|line| line.contains(text))
            .unwrap_or_else(|| panic!("no line with {text}: {:?}", self.lines()))
    }

    /// Its exit, within `within`.
    fn exit(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                // Let the stderr reader drain.
                std::thread::sleep(Duration::from_millis(100));
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "keeperd did not exit: {:?}",
                self.lines()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn terminate(&mut self) -> ExitStatus {
        let killed = Command::new("kill")
            .arg("-TERM")
            .arg(self.child.id().to_string())
            .status()
            .expect("kill runs");
        assert!(killed.success());
        self.exit(Duration::from_secs(20))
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

/// `keeper-cli mcp` on stdio, newline-delimited JSON-RPC (as
/// `keeper/src/wire.rs`' test drives it).
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next: u64,
}

impl Mcp {
    fn spawn(home: &Path) -> Self {
        let mut child = Command::new(keeper_cli())
            .arg("mcp")
            .env_clear()
            .env("HOME", home)
            .env("XDG_DATA_HOME", home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("keeper-cli mcp starts");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            next: 1,
        }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write");
        self.stdin.flush().expect("flush");
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no answer to {method}"));
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message["id"] == json!(id) {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// E02-REQ-03, E02-REQ-04: another process holds `keeper.lock`: exit 3,
/// the holder named, no store opened, no `wire/state.db`.
#[test]
fn a_held_lock_exits_3_naming_the_holder_and_opens_nothing() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon")]);
    let held = DataLock::acquire(&home.data(), "keeper, pid 4242").expect("the test holds it");
    let mut keeperd = Keeperd::spawn(&home);
    let status = keeperd.exit(Duration::from_secs(20));
    assert_eq!(status.code(), Some(3), "{:?}", keeperd.lines());
    assert!(keeperd.said("keeper, pid 4242"), "{:?}", keeperd.lines());
    assert!(
        home.stores_opened().is_empty(),
        "{:?}",
        home.stores_opened()
    );
    assert!(!home.data().join("wire").join("state.db").exists());
    drop(held);
}

/// E02-REQ-05: `daemon.mode` left `embedded`: exit 3 with the sentence,
/// and nothing created — no `wire/`, no `state.db`, no `keeper.db` — the
/// lock free again.
#[test]
fn embedded_mode_exits_3() {
    let home = Home::new();
    let mut keeperd = Keeperd::spawn(&home);
    let status = keeperd.exit(Duration::from_secs(20));
    assert_eq!(status.code(), Some(3), "{:?}", keeperd.lines());
    assert!(
        keeperd.said("daemon mode is off for this data directory"),
        "{:?}",
        keeperd.lines()
    );
    assert!(!home.data().join("wire").exists(), "no wire/ is created");
    assert!(
        !home.data().join("keeper.db").exists(),
        "no keeper.db is created"
    );
    DataLock::acquire(&home.data(), "after").expect("the lock is free");
}

/// E02-REQ-05, E02-REQ-25, E02-REQ-10: daemon mode with the wire off: the
/// socket (0600) answers `hello` as the launcher, `keeper-cli app health`
/// exits 3 `wire_off`, and `open_window` is the launcher's own answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wire_off_serves_the_launcher_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon")]);
    let keeperd = Keeperd::start(&home);
    let ready = keeperd.line("daemon.ready");
    assert!(
        ready.contains("listener=\"daemon\"") || ready.contains("listener=daemon"),
        "{ready}"
    );
    assert!(ready.contains("launcher"), "{ready}");
    assert!(ready.contains("wire.sock"), "{ready}");
    // E02-REQ-24 (OKR-4): the A2UI store is keeperd's too.
    let stores = keeperd.line("daemon.stores");
    assert!(
        stores.contains("wire/state.db,private.db,wire/proposals.jsonl,a2ui/a2ui.db"),
        "{stores}"
    );
    let mode = std::fs::metadata(home.socket())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    let client = Client::connect(&home.data(), "keeperd-test").await.unwrap();
    assert_eq!(client.server_hello().state.as_deref(), Some("launcher"));
    assert_eq!(client.server_hello().catalogue_digest, "");
    let answered = client.open_window(None).await.unwrap_err();
    assert_eq!(answered.code, Code::Unavailable);
    assert_eq!(answered.reason.as_deref(), Some("window_unstarted"));

    // The thin client's own run: blocking, beside keeperd's process.
    let (code, document, raw) = home.cli(&["app", "health"]);
    assert_eq!(code, Some(3), "{raw}");
    assert_eq!(document["error"], "REFUSED", "{raw}");
    assert_eq!(document["detail"], WIRE_OFF, "{raw}");
}

/// E02-REQ-23, E02-REQ-26, E02-REQ-06, E02-REQ-07: the wire on and no
/// window: `keeper-cli app health` and `app version` answer, MCP's
/// `call_operation app.health` answers, and `keeper-cli notes list` exits 1
/// with "keeper's window is not open"; `sessions list` is keeperd's own
/// since story E05 S1 (here no domain is held: not found).
#[test]
fn the_wire_on_answers_with_no_window() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let keeperd = Keeperd::start(&home);
    assert!(keeperd.line("daemon.ready").contains("catalogue"));

    let (code, health, raw) = home.cli(&["app", "health"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(health["state"], "serving", "{raw}");
    let (code, version, raw) = home.cli(&["app", "version"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(version["version"], env!("CARGO_PKG_VERSION"), "{raw}");
    let (code, closed, raw) = home.cli(&["notes", "list", "--vault", "main"]);
    assert_eq!(code, Some(1), "{raw}");
    assert_eq!(closed["error"], "UNAVAILABLE", "{raw}");
    assert_eq!(closed["detail"], WINDOW_CLOSED, "{raw}");
    let (_, unheld, raw) = home.cli(&["sessions", "list", "--database", "work"]);
    assert_eq!(unheld["error"], "NOT_FOUND", "{raw}");

    let mut mcp = Mcp::spawn(home.home.path());
    mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
               "clientInfo": {"name": "keeperd-test", "version": "0"}}),
    );
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let answer = mcp.request(
        "tools/call",
        json!({"name": "call_operation",
               "arguments": {"operation": "app.health", "arguments": {}, "detail": "full"}}),
    );
    assert_ne!(answer["isError"], json!(true), "{answer}");
    assert_eq!(
        answer["structuredContent"]["result"]["state"], "serving",
        "{answer}"
    );
}

/// E02-REQ-11: SIGTERM with a client connected: exit 0, the socket gone,
/// the lock free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigterm_stops_cleanly_with_a_client_connected() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let mut keeperd = Keeperd::start(&home);
    let client = Client::connect(&home.data(), "keeperd-test").await.unwrap();
    assert!(client.server_hello().state.is_none());
    let status = tokio::task::spawn_blocking(move || {
        let status = keeperd.terminate();
        (status, keeperd)
    })
    .await
    .unwrap();
    let (status, keeperd) = status;
    assert_eq!(status.code(), Some(0), "{:?}", keeperd.lines());
    assert!(keeperd.said("keeperd stopped"), "{:?}", keeperd.lines());
    assert!(!home.socket().exists(), "the socket is unlinked");
    DataLock::acquire(&home.data(), "after").expect("the lock is free");
    assert!(
        until(Duration::from_secs(5), || client.is_closed()),
        "the client's connection ended"
    );
}

/// A thread that nobody knows of and that never ends does not hold keeperd: it exits well
/// within its stop's bound, and the next one finds the lock free.
#[test]
fn a_thread_that_never_ends_does_not_hold_the_exit() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon")]);
    let stall = [("KEEPER_TEST_STALL", Path::new("job"))];
    let mut keeperd = Keeperd::ready(Keeperd::spawn_vars(&home, &stall));
    let began = Instant::now();
    assert_eq!(keeperd.terminate().code(), Some(0));
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "{:?}",
        began.elapsed()
    );
    DataLock::acquire(&home.data(), "the next keeperd").expect("the lock is free");
}

/// E02-REQ-29: the first start reads `keeper.db` for the agents server's
/// keys (story E05 S1, D-3), for `daemon.mode`, then once more for the copy;
/// a second start opens `wire/state.db` and reads `keeper.db` only for the
/// agents server's keys, read-only: the migration is never read again.
#[test]
fn a_second_start_migrates_nothing_again() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let mut first = Keeperd::start(&home);
    assert_eq!(first.terminate().code(), Some(0));
    // A replica that opens asks `wire/state.db` what it may hold, read-only and at a moment
    // of its own, before the end of the start or after it: only the first opening is counted.
    let mut opened = home.stores_opened();
    let mut is_state_open = false;
    opened.retain(|name| name != "wire/state.db" || !std::mem::replace(&mut is_state_open, true));
    assert_eq!(
        opened,
        [
            "keeper.db",
            "wire/state.db",
            "keeper.db",
            "keeper.db",
            "a2ui/a2ui.db"
        ],
        "the mode, then the session state and the agents server's keys, each copied once"
    );
    std::fs::remove_file(home.store_log()).unwrap();
    let mut second = Keeperd::start(&home);
    assert!(second.line("daemon.ready").contains("catalogue"));
    assert_eq!(second.terminate().code(), Some(0));
    let opened = home.stores_opened();
    assert!(opened.contains(&"wire/state.db".to_owned()), "{opened:?}");
    // Story E05 S2 (D-3): the agents server's keys live in `wire/state.db`
    // too, so a later start never opens `keeper.db`.
    assert!(
        !opened.contains(&"keeper.db".to_owned()),
        "state.db alone: {opened:?}"
    );
}

/// The service manager's end of `$NOTIFY_SOCKET` (Linux): a datagram
/// socket at a path under the home, or at an abstract name.
#[cfg(target_os = "linux")]
struct Notify {
    socket: std::os::unix::net::UnixDatagram,
    /// What `$NOTIFY_SOCKET` says.
    address: String,
}

#[cfg(target_os = "linux")]
impl Notify {
    fn at_path(home: &Home) -> Self {
        let path = home.home.path().join("notify.sock");
        let socket = std::os::unix::net::UnixDatagram::bind(&path).expect("notify socket");
        Self {
            socket,
            address: path.to_string_lossy().into_owned(),
        }
    }

    fn abstract_name() -> Self {
        use std::os::linux::net::SocketAddrExt as _;
        let name = format!(
            "keeperd-test-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos() ^ u128::from(rand_bits())
        );
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let socket = std::os::unix::net::UnixDatagram::bind_addr(&address).expect("abstract");
        Self {
            socket,
            address: format!("@{name}"),
        }
    }

    /// The next datagram within `within`, or `None`.
    fn next(&self, within: Duration) -> Option<String> {
        self.socket.set_read_timeout(Some(within)).unwrap();
        let mut buffer = [0_u8; 4096];
        match self.socket.recv(&mut buffer) {
            Ok(read) => Some(String::from_utf8_lossy(&buffer[..read]).into_owned()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(error) => panic!("notify socket: {error}"),
        }
    }
}

/// A few bits that differ between runs of one test binary, for a name no
/// other run holds.
#[cfg(target_os = "linux")]
fn rand_bits() -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(u64::from(std::process::id()));
    hasher.finish()
}

/// E03-REQ-03, E03-REQ-02: `--service` on a fresh data directory (no
/// `daemon.mode`, so `embedded`) serves the launcher; `READY=1` reaches a
/// notify socket at a path only once `wire.sock` exists; SIGTERM sends
/// `STOPPING=1` and exits 0. `daemon.mode` is not written.
#[cfg(target_os = "linux")]
#[test]
fn the_service_says_ready_at_a_path_after_the_socket_and_stopping_on_sigterm() {
    let home = Home::new();
    let notify = Notify::at_path(&home);
    let mut keeperd = Keeperd::spawn_with(&home, &["--service"], Some(&notify.address));
    let ready = notify
        .next(Duration::from_secs(20))
        .unwrap_or_else(|| panic!("no READY=1: {:?}", keeperd.lines()));
    assert!(home.socket().exists(), "READY=1 came before wire.sock");
    assert_eq!(ready, "READY=1\nSTATUS=launcher");
    // The datagram can arrive before the stderr reader has stored the line.
    assert!(
        until(Duration::from_secs(10), || keeperd.said("daemon.ready")),
        "{:?}",
        keeperd.lines()
    );
    let state = rusqlite::Connection::open(home.data().join("wire").join("state.db")).unwrap();
    let mode: Option<String> = state
        .query_row(
            "SELECT value FROM settings WHERE key = 'daemon.mode'",
            [],
            |row| row.get(0),
        )
        .ok();
    assert_eq!(mode, None, "daemon.mode is not written");
    drop(state);

    assert_eq!(keeperd.terminate().code(), Some(0), "{:?}", keeperd.lines());
    assert_eq!(
        notify.next(Duration::from_secs(5)).as_deref(),
        Some("STOPPING=1")
    );
}

/// E03-REQ-03, E03-REQ-02: systemd's own form, an `@abstract` name; with
/// the wire on, the status says `catalogue` and `keeper-cli app health`
/// answers with no window.
#[cfg(target_os = "linux")]
#[test]
fn the_service_says_ready_at_an_abstract_name() {
    let home = Home::new();
    home.keeper_db(&[("wire.enabled", "1")]);
    let notify = Notify::abstract_name();
    let mut keeperd = Keeperd::spawn_with(&home, &["--service"], Some(&notify.address));
    let ready = notify
        .next(Duration::from_secs(20))
        .unwrap_or_else(|| panic!("no READY=1: {:?}", keeperd.lines()));
    assert!(home.socket().exists(), "READY=1 came before wire.sock");
    assert_eq!(ready, "READY=1\nSTATUS=catalogue");
    let (code, health, raw) = home.cli(&["app", "health"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(health["state"], "serving", "{raw}");
    assert_eq!(keeperd.terminate().code(), Some(0), "{:?}", keeperd.lines());
}

/// E03-REQ-03: the lock comes first: held elsewhere, `keeperd --service`
/// exits 3 and the service manager hears nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_held_lock_exits_3_before_any_ready() {
    let home = Home::new();
    let notify = Notify::at_path(&home);
    let held = DataLock::acquire(&home.data(), "keeper, pid 4242").expect("the test holds it");
    let mut keeperd = Keeperd::spawn_with(&home, &["--service"], Some(&notify.address));
    let status = keeperd.exit(Duration::from_secs(20));
    assert_eq!(status.code(), Some(3), "{:?}", keeperd.lines());
    assert!(
        until(Duration::from_secs(10), || keeperd.said("data_dir_locked")),
        "{:?}",
        keeperd.lines()
    );
    assert_eq!(notify.next(Duration::from_millis(300)), None);
    drop(held);
}

/// E03-REQ-03: a notify socket nobody listens on is logged and keeperd
/// keeps serving.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_notify_is_logged_and_keeperd_serves() {
    let home = Home::new();
    let gone = home.home.path().join("nobody.sock");
    let mut keeperd = Keeperd::spawn_with(&home, &["--service"], Some(&gone.to_string_lossy()));
    assert!(
        until(Duration::from_secs(20), || keeperd
            .said("could not tell the service manager")),
        "{:?}",
        keeperd.lines()
    );
    assert!(home.socket().exists());
    assert_eq!(keeperd.terminate().code(), Some(0), "{:?}", keeperd.lines());
}

/// The processes whose parent is `pid` (Linux: `/proc/<pid>/task/*/children`).
#[cfg(target_os = "linux")]
fn children(pid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return found;
    };
    for task in tasks.flatten() {
        let listed = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        found.extend(
            listed
                .split_whitespace()
                .filter_map(|p| p.parse::<u32>().ok()),
        );
    }
    found
}

/// The first accepted C3 vector's upsert (`syncular/a2ui.vectors.json`),
/// under `surface_id`.
fn upsert(surface_id: &str) -> Value {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../../syncular/a2ui.vectors.json")).unwrap();
    let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
    input["surface_id"] = Value::from(surface_id);
    input
}

/// E02-REQ-17, E02-REQ-24: with the wire and surfaces on and no window, an
/// MCP `a2ui.surface_upsert` is stored in keeperd's own `a2ui.db` (the
/// agent reads it back), and no window is started: keeperd has no child.
#[test]
fn present_with_no_window_is_stored_and_starts_nothing() {
    let home = Home::new();
    home.keeper_db(&[
        ("daemon.mode", "daemon"),
        ("wire.enabled", "1"),
        ("wire.surfaces", "on"),
    ]);
    let keeperd = Keeperd::start(&home);
    let mut mcp = Mcp::spawn(home.home.path());
    mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": {},
               "clientInfo": {"name": "keeperd-test", "version": "0"}}),
    );
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let drawn = mcp.request(
        "tools/call",
        json!({"name": "call_operation",
               "arguments": {"operation": "a2ui.surface_upsert",
                             "arguments": upsert("no_window_1"), "detail": "full"}}),
    );
    assert_ne!(drawn["isError"], json!(true), "{drawn}");
    let token = drawn["structuredContent"]["result"]["owner_token"]
        .as_str()
        .unwrap_or_else(|| panic!("an owner token: {drawn}"))
        .to_owned();
    let read = mcp.request(
        "tools/call",
        json!({"name": "call_operation",
               "arguments": {"operation": "a2ui.state_snapshot",
                             "arguments": {"surface_id": "no_window_1", "owner_token": token},
                             "detail": "full"}}),
    );
    assert_ne!(read["isError"], json!(true), "{read}");
    assert!(home.data().join("a2ui").join("a2ui.db").is_file());
    assert!(
        !keeperd.said("started keeper's window"),
        "{:?}",
        keeperd.lines()
    );
    #[cfg(target_os = "linux")]
    assert!(
        children(keeperd.child.id()).is_empty(),
        "keeperd started a process: {:?}",
        children(keeperd.child.id())
    );
}

/// D-125: a store of agents' panels this keeper cannot open, one of a newer keeper (as after
/// the way back to an older version) or a damaged file, stops neither the start nor
/// anything else. An agent is told that it is not available, and the file stays as it is.
#[test]
fn a_store_of_panels_that_does_not_open_stops_nothing_else() {
    // Damaged behind its first bytes, and from the first one on, as where its first page never
    // reached the disk. Beside a plain `keeper.db` neither is taken for an encrypted one.
    let behind = [
        b"SQLite format 3\0".to_vec(),
        b"and nothing of a database after that".repeat(60),
    ];
    for damaged in [None, Some(behind.concat()), Some(vec![0; 8192])] {
        let home = Home::new();
        home.keeper_db(&[
            ("daemon.mode", "daemon"),
            ("wire.enabled", "1"),
            ("wire.surfaces", "on"),
        ]);
        let folder = home.data().join("a2ui");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("a2ui.db");
        if let Some(damaged) = &damaged {
            std::fs::write(&file, damaged).unwrap();
        } else {
            let conn = rusqlite::Connection::open(&file).unwrap();
            conn.execute_batch("CREATE TABLE of_later(x); INSERT INTO of_later VALUES (7);")
                .unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let keeperd = Keeperd::start(&home);
        assert!(keeperd.said("the surfaces store did not open"));
        let (code, health, said) = home.cli(&["app", "health"]);
        assert_eq!(code, Some(0), "{health} {said}");

        let mut mcp = Mcp::spawn(home.home.path());
        mcp.request(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "keeperd-test", "version": "0"}}),
        );
        mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        let refused = mcp.request(
            "tools/call",
            json!({"name": "call_operation",
                   "arguments": {"operation": "a2ui.surface_upsert",
                                 "arguments": upsert("no_store_1"), "detail": "full"}}),
        );
        assert_eq!(refused["isError"], json!(true), "{refused}");
        let told = refused["content"][0]["text"].as_str().unwrap_or_default();
        assert!(told.starts_with("UNAVAILABLE"), "{refused}");
        drop(mcp);
        drop(keeperd);

        if let Some(damaged) = damaged {
            assert_eq!(std::fs::read(&file).unwrap(), damaged);
        } else {
            let conn = rusqlite::Connection::open(&file).unwrap();
            let held: i64 = conn
                .query_row("SELECT x FROM of_later", [], |r| r.get(0))
                .unwrap();
            assert_eq!(held, 7);
        }
        let beside = std::fs::read_dir(&folder).unwrap().flatten();
        let names: Vec<_> = beside.map(|entry| entry.file_name()).collect();
        assert!(
            names
                .iter()
                .all(|name| !name.to_string_lossy().contains(".db.v")),
            "{names:?}"
        );
    }
}

/// E02-REQ-14: `open_window` with no window attached and no `keeper` beside
/// keeperd to start: `UNAVAILABLE` `window_unstarted`, and nothing runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_window_with_no_keeper_to_start_is_unstarted() {
    let home = Home::new();
    home.keeper_db(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let keeperd = Keeperd::start(&home);
    let client = Client::connect(&home.data(), "keeperd-test").await.unwrap();
    let refused = client
        .open_window(Some("keeper://view/journey".into()))
        .await
        .unwrap_err();
    assert_eq!(refused.code, Code::Unavailable);
    assert_eq!(refused.reason.as_deref(), Some("window_unstarted"));
    // The starter's spawn failed (Linux and macOS). The reply can reach this
    // test before keeperd's stderr line reaches its reader thread.
    assert!(
        until(Duration::from_secs(5), || keeperd
            .said("keeper's window could not be started")),
        "{:?}",
        keeperd.lines()
    );
    #[cfg(target_os = "linux")]
    assert!(children(keeperd.child.id()).is_empty());
}

/// The agents server a paired fixture names: nothing listens there, so
/// `tgdrive` is held and never linked.
const PAIRED_SERVER: &str = "http://127.0.0.1:9";

/// A data directory paired with [`PAIRED_SERVER`] as `ana` (story E05 S1):
/// `keeper.db` naming the server (and `values`), `tgdrive`'s replica on
/// disk with its directory synced, its kind kept as personal, and the
/// credential in a test secret store (a debug build's
/// `KEEPER_TEST_SECRETS`). Answers the replica's path and the secrets file.
fn paired(home: &Home, values: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    use keeper_ports::Replica as _;
    let server = keeper_ports::server::ServerUrl::parse(PAIRED_SERVER)
        .unwrap()
        .unwrap();
    let listed = json!([{"server": server.as_str(), "domain": "tgdrive"}]).to_string();
    let mut all = vec![
        ("daemon.mode", "daemon"),
        ("wire.enabled", "1"),
        ("agents.server_url", server.as_str()),
        ("wire.domains", listed.as_str()),
    ];
    all.extend_from_slice(values);
    home.keeper_db(&all);
    let replica = keeper_hq_client::databases::replica(&home.data(), &server, "tgdrive", "ana");
    std::fs::create_dir_all(replica.parent().unwrap()).unwrap();
    let opened = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
        database: "tgdrive".to_owned(),
        path: replica.clone(),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .unwrap();
    opened
        .subscribe(keeper_ports::Unit::of(keeper_ports::MARKED_BY, "tgdrive"))
        .unwrap();
    opened.close();
    opened.join();
    let conn = rusqlite::Connection::open(&replica).unwrap();
    conn.execute(
        "UPDATE _syncular_units SET status = 'active', cursor = NULL, bootstrap_state = NULL \
         WHERE json_extract(scopes, '$.kg_graph') = 'tgdrive'",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM _syncular_meta WHERE key = 'keeperArrears'", [])
        .unwrap();
    conn.execute(
        "INSERT INTO _syncular_units(id, scopes, status, cursor) \
         VALUES ('dir-tgdrive', '{\"dir\":\"tgdrive\"}', 'active', NULL)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
         author_client, _syncular_version) \
         VALUES ('ana', 'person', 'Ana', 'tgdrive', 1, 'ana', 'dev1', 1)",
        [],
    )
    .unwrap();
    drop(conn);
    let kept = keeper_hq_client::databases::domains_file(&home.data(), &server);
    std::fs::write(
        &kept,
        json!({"state": "current", "readAtMs": 1, "left": [],
               "domains": [{"name": "tgdrive", "displayName": "tgdrive", "kind": "personal",
                            "members": null}]})
        .to_string(),
    )
    .unwrap();
    let secrets = home.home.path().join("secrets.json");
    std::fs::write(
        &secrets,
        json!({
            format!("agents-server/{}", server.as_str()):
                json!({"token": "keeper-test", "actorId": "ana", "clientId": "dev1",
                       "name": "x"}).to_string()
        })
        .to_string(),
    )
    .unwrap();
    (replica, secrets)
}

/// Include a real paired replica, a query and the socket while it is live,
/// then check again after the stores have closed.
#[test]
fn store_manifest_covers_a_paired_daemon() {
    let home = Home::new();
    let (_, secrets) = paired(&home, &[]);
    let mut daemon = Keeperd::ready(Keeperd::spawn_vars(
        &home,
        &[("KEEPER_TEST_SECRETS", secrets.as_path())],
    ));
    holds_tgdrive(&daemon);
    let (code, _, raw) = home.cli(&["app", "health"]);
    assert_eq!(code, Some(0), "{raw}");
    stores::check(&home.data());
    assert!(daemon.terminate().success());
    stores::check(&home.data());
}

#[test]
fn store_manifest_rejects_unknown_siblings() {
    for (path, dir) in [
        ("extra", true),
        ("hq/servers/one/drive/new.db", false),
        ("wire/new.db-wal", false),
        ("unsaved-files/unrelated.bak", false),
        ("unfinished-recordings/session.bak", false),
        ("hq/servers/one/drive/person.files/other", true),
    ] {
        assert!(!stores::named(path, dir), "{path}");
    }
    for path in [
        "accounts/one/sdk/store",
        "hq/servers/one/drive/person.files/live-drafts/draft-1.json",
        "hq/servers/one/drive/person.files/live-drafts/draft.copy",
        "hq/servers/one/drive/person.files/live-drafts/draft.words",
        "unsaved-files/unknown-01AB.json",
        "unsaved-files/0123456789abcdef-01AB.json",
        "unsaved-files/01AB.tmp",
        "unsaved-files/0123456789abcdef-01AB.json.01CD.unread",
        "unsaved-files/last-here",
        "unsaved-files/kept.lock",
        "unfinished-recordings/session.json",
        "unfinished-recordings/session.tmp",
        "unfinished-recordings/session.lock",
        "hq/servers/one/drive/person.sqlite-wal",
        "hq/servers/one/drive/person.files/files.sqlite-shm",
        "wire/state.db-journal",
    ] {
        assert!(stores::named(path, false), "{path}");
    }
}

/// Whether process `pid` holds `path` open (Linux: `/proc/<pid>/fd`).
#[cfg(target_os = "linux")]
fn holds_open(pid: u32, path: &Path) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    let wanted = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    fds.flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .any(|target| target == wanted || target == path)
}

/// E05-REQ-01, E05-REQ-02, E05-REQ-03, E05-REQ-08: a paired data directory
/// in daemon mode, no window: keeperd's own `Hq` opens `tgdrive`'s replica
/// (its descriptor table holds it), `daemon.stores` lists it and its queue,
/// `keeper-cli graph status` answers from keeperd, and `keeper.db` is read,
/// never written.
#[test]
fn keeperd_holds_the_replicas_and_answers_with_no_window() {
    let home = Home::new();
    let (replica, secrets) = paired(&home, &[]);
    // Read only by the Linux descriptor checks below.
    #[cfg(not(target_os = "linux"))]
    let _ = &replica;
    let keeper_db = home.data().join("keeper.db");
    let before = (
        std::fs::read(&keeper_db).unwrap(),
        std::fs::metadata(&keeper_db).unwrap().modified().unwrap(),
    );
    let keeperd = Keeperd::ready(Keeperd::spawn_vars(
        &home,
        &[("KEEPER_TEST_SECRETS", secrets.as_path())],
    ));
    assert!(
        until(Duration::from_secs(20), || keeperd.lines().iter().any(
            |line| line.contains("daemon.stores") && line.contains("tgdrive")
        )),
        "{:?}",
        keeperd.lines()
    );
    let stores = keeperd
        .lines()
        .into_iter()
        .rfind(|line| line.contains("daemon.stores") && line.contains("tgdrive"))
        .unwrap();
    assert!(stores.contains("tgdrive/ana.sqlite"), "{stores}");
    assert!(stores.contains("tgdrive/ana.jobs"), "{stores}");
    assert!(stores.contains("a2ui/a2ui.db"), "{stores}");
    #[cfg(target_os = "linux")]
    assert!(
        holds_open(keeperd.child.id(), &replica),
        "keeperd holds {} open",
        replica.display()
    );

    let target = json!({"target": {"server": PAIRED_SERVER, "domain": "tgdrive"}}).to_string();
    let (code, status, raw) = home.cli(&["graph", "status", "--input", &target]);
    assert_eq!(code, Some(0), "{raw}");
    assert!(status.is_object(), "{raw}");
    assert_ne!(status["detail"], WINDOW_CLOSED, "{raw}");
    let (code, closed, raw) = home.cli(&["notes", "list", "--vault", "main"]);
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(closed["detail"], WINDOW_CLOSED, "{raw}");
    // The agents module reads the default agent through keeper-core's
    // settings: copied from keeper.db once into `wire/state.db` (story E05
    // S2), never opened again.
    let (_, agents, raw) = home.cli(&["agents", "list", "--input", &target]);
    assert_ne!(agents["detail"], WINDOW_CLOSED, "{raw}");

    let after = (
        std::fs::read(&keeper_db).unwrap(),
        std::fs::metadata(&keeper_db).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after, "keeper.db is never written");
    assert!(
        !keeperd.said("the secret store did not answer"),
        "{:?}",
        keeperd.lines()
    );
}

/// E05-REQ-01: the secret store does not answer (the test store's file is
/// missing): exactly one warning naming the server and `tgdrive`, no
/// replica opened, and keeperd keeps serving.
#[test]
fn a_silent_secret_store_leaves_the_domains_closed_and_keeperd_serving() {
    let home = Home::new();
    let (replica, _) = paired(&home, &[]);
    // Read only by the Linux descriptor checks below.
    #[cfg(not(target_os = "linux"))]
    let _ = &replica;
    let missing = home.home.path().join("no-secrets.json");
    let keeperd = Keeperd::ready(Keeperd::spawn_vars(
        &home,
        &[("KEEPER_TEST_SECRETS", missing.as_path())],
    ));
    assert!(
        until(Duration::from_secs(10), || keeperd
            .said("the secret store did not answer")),
        "{:?}",
        keeperd.lines()
    );
    let warnings: Vec<String> = keeperd
        .lines()
        .into_iter()
        .filter(|line| line.contains("the secret store did not answer"))
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("tgdrive"), "{warnings:?}");
    assert!(warnings[0].contains("127.0.0.1:9"), "{warnings:?}");
    let (code, health, raw) = home.cli(&["app", "health"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(health["state"], "serving", "{raw}");
    #[cfg(target_os = "linux")]
    assert!(!holds_open(keeperd.child.id(), &replica));
}

/// Wait until keeperd's `daemon.stores` names `tgdrive` (its `Hq` holds it).
fn holds_tgdrive(keeperd: &Keeperd) {
    assert!(
        until(Duration::from_secs(20), || keeperd.lines().iter().any(
            |line| line.contains("daemon.stores") && line.contains("tgdrive")
        )),
        "{:?}",
        keeperd.lines()
    );
}

/// E05-REQ-09 (story E05 S2): with no window, `keeper-cli … --database
/// tgdrive` names keeperd's held domain (`app.domains` over `wire.sock`):
/// `sessions list` and `graph status` answer from keeperd. Then D-3: a second
/// start with `keeper.db` gone reads `wire/state.db` alone, and keeperd
/// still holds `tgdrive`.
#[test]
fn keeper_cli_names_keeperds_domain_and_a_later_start_reads_state_db_only() {
    let home = Home::new();
    let (_replica, secrets) = paired(&home, &[]);
    let vars = [("KEEPER_TEST_SECRETS", secrets.as_path())];
    let mut keeperd = Keeperd::ready(Keeperd::spawn_vars(&home, &vars));
    holds_tgdrive(&keeperd);
    let (code, domains, raw) = home.cli(&["app", "domains"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(
        domains["domains"],
        json!([{"server": PAIRED_SERVER, "domain": "tgdrive"}]),
        "{raw}"
    );
    let (code, sessions, raw) = home.cli(&["sessions", "list", "--database", "tgdrive"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(sessions["sessions"], json!([]), "{raw}");
    let (code, status, raw) = home.cli(&["graph", "status", "--database", "tgdrive"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_ne!(status["detail"], WINDOW_CLOSED, "{raw}");
    let (code, _, raw) = home.cli(&["sessions", "list", "--database", "elsewhere"]);
    assert_ne!(code, Some(0), "an unheld name: {raw}");
    assert_eq!(keeperd.terminate().code(), Some(0));

    std::fs::remove_file(home.data().join("keeper.db")).unwrap();
    std::fs::remove_file(home.store_log()).unwrap();
    let mut again = Keeperd::ready(Keeperd::spawn_vars(&home, &vars));
    holds_tgdrive(&again);
    assert!(
        !home.stores_opened().contains(&"keeper.db".to_owned()),
        "{:?}",
        home.stores_opened()
    );
    assert!(!home.data().join("keeper.db").exists(), "none is created");
    let (code, sessions, raw) = home.cli(&["sessions", "list", "--database", "tgdrive"]);
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(sessions["sessions"], json!([]), "{raw}");
    assert_eq!(again.terminate().code(), Some(0));
}
