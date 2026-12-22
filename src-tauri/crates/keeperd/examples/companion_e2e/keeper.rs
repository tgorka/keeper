//! The real `keeperd` as systemd starts it, keeper's window beside it, and
//! the two programs that reach it over its socket.
//!
//! The window is a stand-in that draws nothing: `keeperd` starts it as it
//! starts keeper ([`crate::window`]), with one end of its own socket pair, and
//! what this run asks goes through the window's own `ShellChannel`.

use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Door, WireError};
use serde_json::{json, Value};

use crate::world::{private, within, World};

/// `PATH` as a systemd user manager gives it where nobody set another: T3's
/// command line is not there.
const SYSTEMD_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/bin";

/// keeperd's log at its most talkative about what must hold no credential.
const TALKATIVE: &str = "info,keeper_companion=trace,keeper_t3=trace,keeper_daemon=debug,\
                         keeper_wire=debug,hyper=trace,hyper_util=trace";

/// The time an ISO 8601 text names.
pub fn time(text: &str) -> Option<SystemTime> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(SystemTime::from)
}

/// Ask `child` to stop, as a service manager does.
pub fn terminate(child: &Child) {
    let asked = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    assert!(asked.is_ok_and(|status| status.success()), "kill runs");
}

/// How many TCP connections to `port` the process `pid` holds.
pub fn connections(pid: u32, port: u16) -> usize {
    let sockets: Vec<String> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter_map(|to| {
            let to = to.to_string_lossy().into_owned();
            Some(to.strip_prefix("socket:[")?.strip_suffix(']')?.to_owned())
        })
        .collect();
    let end = format!(":{port:04X}");
    let rows = |table: &str| std::fs::read_to_string(table).unwrap_or_default();
    [rows("/proc/net/tcp"), rows("/proc/net/tcp6")]
        .iter()
        .flat_map(|table| table.lines().skip(1))
        .filter(|row| {
            let field = |at| row.split_whitespace().nth(at).unwrap_or_default();
            field(2).ends_with(&end) && sockets.iter().any(|inode| inode == field(9))
        })
        .count()
}

/// Every TCP connection to `port` there is or was a moment ago, by its two
/// ends: one that was closed is listed for a minute.
pub fn connections_seen(port: u16) -> BTreeSet<String> {
    let end = format!(":{port:04X}");
    let rows = |table: &str| std::fs::read_to_string(table).unwrap_or_default();
    [rows("/proc/net/tcp"), rows("/proc/net/tcp6")]
        .iter()
        .flat_map(|table| table.lines().skip(1))
        .filter_map(|row| {
            let mut ends = row.split_whitespace().skip(1);
            let (one, other) = (ends.next()?, ends.next()?);
            let listens = other.ends_with(":0000");
            let its = one.ends_with(&end) || other.ends_with(&end);
            (its && !listens).then(|| format!("{one} {other}"))
        })
        .collect()
}

/// Why a call of the window's was not answered, as keeper's window reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused {
    pub code: String,
    pub reason: String,
    pub message: String,
}

pub struct Keeper<'a> {
    world: &'a World,
    child: Option<Child>,
    runs: u32,
    /// `KEEPER_COMPANION_CLI` in the service's environment.
    names_the_cli: bool,
    runtime: tokio::runtime::Runtime,
}

impl<'a> Keeper<'a> {
    pub fn new(world: &'a World) -> Self {
        Self {
            world,
            child: None,
            runs: 0,
            names_the_cli: false,
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("a runtime"),
        }
    }

    /// Name T3's command line in the service's environment from its next
    /// start on.
    pub fn name_the_cli(&mut self) {
        self.names_the_cli = true;
    }

    fn window_socket(&self) -> PathBuf {
        self.world.home.join("window.sock")
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().map_or(0, Child::id)
    }

    /// Start `keeperd --service` and wait until its socket is there.
    pub fn up(&mut self) {
        self.runs += 1;
        let log = self.world.logs.join(format!("keeperd-{}.log", self.runs));
        let runtime = self.world.home.join("runtime");
        let _ = std::fs::create_dir(&runtime);
        private(&runtime);
        let driver = std::env::current_exe().expect("this program");
        // keeperd hands its end of the pair at a number of its own; the
        // window's program takes it as its standard input.
        let window = self.world.home.join("keeper-window");
        std::fs::write(
            &window,
            format!(
                "#!/usr/bin/env -S {} -e\nexec {} --window <&\"$KEEPER_SHELL_FD\"\n",
                self.world.bin.join("bash").display(),
                driver.display()
            ),
        )
        .expect("the window's start");
        make_program(&window);
        // At trace the socket's library writes down every message whole, a
        // conversation's title with what the person put in it: from the third
        // start on, once no planted key was found in the logs before it.
        let socket = if self.runs > 2 { "trace" } else { "debug" };
        let mut command = self
            .world
            .command(&self.world.bin.join("keeperd"), SYSTEMD_PATH);
        command
            .arg("--service")
            .env("XDG_RUNTIME_DIR", runtime)
            .env("KEEPER_COMPANION_HOME", &self.world.t3_home)
            // A debug build's seams: the secret store in a file, and the
            // program it starts as keeper's window.
            .env("KEEPER_TEST_SECRETS", &self.world.secrets)
            .env("KEEPER_SHELL_BIN", &window)
            .env(crate::window::SOCKET, self.window_socket())
            .env("RUST_LOG", format!("{TALKATIVE},tungstenite={socket}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).expect("keeperd's log"));
        if self.names_the_cli {
            command.env("KEEPER_COMPANION_CLI", &self.world.t3);
        }
        self.child = Some(command.spawn().expect("keeperd starts"));
        let ready = || {
            let said = std::fs::read_to_string(&log).unwrap_or_default();
            said.contains("daemon.ready").then_some(())
        };
        assert!(
            within(Duration::from_secs(30), ready).is_some(),
            "keeperd is not ready: {}",
            log.display()
        );
    }

    /// Stop it as the service manager does.
    pub fn down(&mut self) -> ExitStatus {
        let mut child = self.child.take().expect("it runs");
        terminate(&child);
        let ended = within(Duration::from_secs(45), || {
            child.try_wait().expect("waited")
        });
        ended.expect("keeperd stops").0
    }

    /// Have keeperd start keeper's window, as `keeper` does when it is
    /// opened, and wait until it is attached.
    pub fn open_window(&self) {
        let _ = std::fs::remove_file(self.window_socket());
        self.runtime.block_on(async {
            let client = Client::connect(&self.world.data, "keeper-e2e")
                .await
                .expect("keeperd's socket answers");
            client.open_window(None).await.expect("the window opens");
        });
        let there = || UnixStream::connect(self.window_socket()).ok();
        assert!(
            within(Duration::from_secs(20), there).is_some(),
            "the window attaches"
        );
    }

    /// `operation` as keeper's window asks it: over the pair, as the person.
    pub fn call(&self, operation: &str, input: &Value) -> Result<Value, Refused> {
        let mut stream = UnixStream::connect(self.window_socket()).expect("the window is there");
        let asked = json!({"operation": operation, "input": input});
        writeln!(stream, "{asked}").expect("asked");
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).expect("told");
        let answer: Value = serde_json::from_str(&line)
            .unwrap_or_else(|_| panic!("the window was gone before {operation} was answered"));
        let text = |field: &str| {
            answer["error"][field]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        if answer.get("error").is_some() {
            return Err(Refused {
                code: text("code"),
                reason: text("reason"),
                message: text("message"),
            });
        }
        Ok(answer["output"].clone())
    }

    /// [`Keeper::call`], answered.
    #[track_caller]
    pub fn get(&self, operation: &str, input: &Value) -> Value {
        match self.call(operation, input) {
            Ok(answer) => answer,
            Err(refused) => panic!("{operation}: {refused:?}"),
        }
    }

    /// One of the window's own commands on keeperd's drives.
    #[track_caller]
    pub fn window(&self, command: &str, args: &Value) -> Value {
        let answer = self.get("window.call", &json!({"command": command, "args": args}));
        assert!(answer.get("error").is_none(), "{command}: {answer}");
        answer["output"].clone()
    }

    pub fn status(&self) -> Value {
        self.get("companion.status", &json!({}))
    }

    pub fn switch(&self, on: bool) {
        self.get("wire.settings_set", &json!({"companion": on}));
    }

    /// The first page of `shelf`.
    pub fn page(&self, shelf: &str) -> Result<Value, Refused> {
        self.call("companion.threads", &json!({"shelf": shelf, "limit": 200}))
    }

    /// Follow `shelf` as the window does — its page, then each next one the
    /// index's revision brings — until `seen` finds what it looks for: that,
    /// and when.
    pub fn follow<T>(
        &self,
        shelf: &str,
        most: Duration,
        mut seen: impl FnMut(&Value) -> Option<T>,
    ) -> Option<(T, Instant)> {
        let from = Instant::now();
        let mut page = self.page(shelf);
        loop {
            let revision = match &page {
                Ok(page) => {
                    if let Some(found) = seen(page) {
                        return Some((found, Instant::now()));
                    }
                    page["revision"].clone()
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(20));
                    Value::Null
                }
            };
            if from.elapsed() > most {
                return None;
            }
            page = if revision.is_null() {
                self.page(shelf)
            } else {
                self.call(
                    "companion.next",
                    &json!({"revision": revision, "shelf": shelf, "limit": 200}),
                )
            };
        }
    }

    /// `keeper-cli <args>`: its exit code and everything it printed.
    pub fn cli(&self, args: &[&str]) -> (Option<i32>, String) {
        let output = self
            .world
            .command(&self.world.bin.join("keeper-cli"), SYSTEMD_PATH)
            .arg("--json")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("keeper-cli runs");
        let said = [output.stdout, output.stderr].concat();
        (
            output.status.code(),
            String::from_utf8_lossy(&said).into_owned(),
        )
    }

    /// `operation` over keeperd's socket, through `door`: what a client that
    /// says it comes by that door is answered.
    pub fn knock(&self, door: Door, operation: &str) -> Result<Value, WireError> {
        self.runtime.block_on(async {
            let client = Client::connect(&self.world.data, "keeper-e2e")
                .await
                .expect("keeperd's socket answers");
            let options = CallOptions {
                door: Some(door),
                ..CallOptions::default()
            };
            client.call(operation, json!({}), options).await
        })
    }

    pub fn mcp(&self) -> Mcp {
        Mcp::start(self.world)
    }
}

impl Drop for Keeper<'_> {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn make_program(file: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).expect("a program");
}

/// `keeper-cli mcp`, spoken to as an agent does.
pub struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next: u64,
}

impl Mcp {
    fn start(world: &World) -> Self {
        let mut child = world
            .command(&world.bin.join("keeper-cli"), SYSTEMD_PATH)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("keeper-cli mcp starts");
        let stdin = child.stdin.take().expect("its input");
        let stdout = child.stdout.take().expect("its output");
        let (says, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if says.send(line).is_err() {
                    return;
                }
            }
        });
        let mut mcp = Self {
            child,
            stdin,
            lines,
            next: 0,
        };
        mcp.request(
            "initialize",
            &json!({"protocolVersion": "2025-11-25", "capabilities": {},
                    "clientInfo": {"name": "keeper-e2e", "version": "0"}}),
        );
        mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        mcp
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("said");
        self.stdin.flush().expect("said");
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(20));
            let line = line.unwrap_or_else(|_| panic!("no answer to {method}"));
            let message: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    /// `operation`, through the one tool that calls any.
    pub fn call(&mut self, operation: &str) -> Value {
        self.request(
            "tools/call",
            &json!({"name": "call_operation",
                    "arguments": {"operation": operation, "arguments": {}, "detail": "full"}}),
        )
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Everything `file` holds, whatever it is.
pub fn bytes(file: &Path) -> Vec<u8> {
    let mut held = Vec::new();
    if let Ok(mut file) = std::fs::File::open(file) {
        let _ = file.read_to_end(&mut held);
    }
    held
}
