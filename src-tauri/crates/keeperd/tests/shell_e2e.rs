//! keeper's window as `keeperd`'s client, end to end (story E02 S3;
//! decision (a): the ticket's "Linux e2e" rows): the real `keeperd`, the
//! real `keeper` launcher and shell, in a temporary home, drawing on the
//! session's display.
//!
//! Runs only with `KEEPER_SHELL_E2E=1` and a `keeper` built beside
//! `keeperd` (`cargo build -p keeper -p keeperd`), because it maps a window
//! on the host; otherwise each test prints `skipped: …` and passes. Linux
//! only: it reads `/proc` and `systemctl`; macOS's leg (a `keeper.app`
//! bundle, a LaunchAgent) is `scripts/check-macos.sh`'s and the HITL run's.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, Door};
use serde_json::json;

/// The `keeper` beside `keeperd`, when this run should drive it.
fn keeper() -> Option<PathBuf> {
    if std::env::var("KEEPER_SHELL_E2E").as_deref() != Ok("1") {
        println!("skipped: set KEEPER_SHELL_E2E=1 to run keeper's window against keeperd");
        return None;
    }
    let keeperd = PathBuf::from(env!("CARGO_BIN_EXE_keeperd"));
    let keeper = keeperd.with_file_name("keeper");
    if !keeper.is_file() {
        println!(
            "skipped: no keeper beside {}; cargo build -p keeper -p keeperd",
            keeperd.display()
        );
        return None;
    }
    Some(keeper)
}

/// A temporary home whose data directory is the app's (`$XDG_DATA_HOME`).
struct Home {
    home: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::Builder::new()
            .prefix("kse")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let this = Self { home };
        std::fs::create_dir_all(this.data()).unwrap();
        std::fs::set_permissions(this.data(), std::fs::Permissions::from_mode(0o700)).unwrap();
        this
    }

    fn data(&self) -> PathBuf {
        self.home.path().join("dev.tgorka.keeper")
    }

    /// `daemon.mode` and the switches in the app's `keeper.db`, which the
    /// first host migrates once.
    fn settings(&self, values: &[(&str, &str)]) {
        let conn = rusqlite::Connection::open(self.data().join("keeper.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .unwrap();
        for (key, value) in values {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)",
                [key, value],
            )
            .unwrap();
        }
    }

    /// `command` with this home, the session's display kept, no session bus
    /// (so no instance of the person's own keeper is reached), and stderr
    /// piped.
    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env("HOME", self.home.path())
            .env("XDG_DATA_HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env("XDG_CACHE_HOME", self.home.path().join("cache"))
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("NO_AT_BRIDGE", "1")
            .env("RUST_LOG", "info")
            // A debug build's seam: the window stays dumpable, so this test
            // can read which stores it holds (`/proc/<pid>/fd`).
            .env("KEEPER_TEST_DUMPABLE", "1")
            .env_remove("KEEPER_SHELL_BIN")
            .env_remove("KEEPER_SHELL_FD")
            .env_remove("KEEPER_WIRE_DEBUG_ON")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }
}

/// A process and what it said on stderr.
struct Running {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Running {
    fn spawn(mut command: Command) -> Self {
        let mut child = command.spawn().expect("it starts");
        let stderr = child.stderr.take().unwrap();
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

    fn said(&self, text: &str) -> bool {
        self.lines.lock().unwrap().iter().any(|l| l.contains(text))
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Its exit code within `within`.
    fn exit(&mut self, within: Duration) -> Option<i32> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                std::thread::sleep(Duration::from_millis(100));
                return status.code();
            }
            assert!(
                Instant::now() < deadline,
                "it did not exit: {:?}",
                self.lines()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn signal(&self, signal: &str) {
        let sent = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(self.pid().to_string())
            .status()
            .unwrap();
        assert!(sent.success());
    }
}

impl Drop for Running {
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
        std::thread::sleep(Duration::from_millis(50));
    }
    done()
}

/// The processes whose parent is `pid`.
fn children(pid: u32) -> Vec<u32> {
    let mut found = Vec::new();
    for task in std::fs::read_dir(format!("/proc/{pid}/task"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let listed = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        found.extend(
            listed
                .split_whitespace()
                .filter_map(|p| p.parse::<u32>().ok()),
        );
    }
    found
}

/// What `pid` holds open: the targets of `/proc/<pid>/fd/*`.
fn open_files(pid: u32) -> Vec<String> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .map(|target| target.display().to_string())
        .collect()
}

fn holds(pid: u32, data: &Path, name: &str) -> bool {
    let path = data.join(name).display().to_string();
    open_files(pid).iter().any(|target| target == &path)
}

fn keeperd(home: &Home) -> Running {
    keeperd_with(home, true)
}

/// keeperd, its windows left dumpable by the debug seam when `seam`.
fn keeperd_with(home: &Home, seam: bool) -> Running {
    let mut command = home.command(Path::new(env!("CARGO_BIN_EXE_keeperd")));
    if !seam {
        command.env_remove("KEEPER_TEST_DUMPABLE");
    }
    command.arg("--data-dir").arg(home.data());
    let keeperd = Running::spawn(command);
    assert!(
        until(Duration::from_secs(20), || keeperd.said("daemon.ready")),
        "keeperd is not ready: {:?}",
        keeperd.lines()
    );
    keeperd
}

/// E02-REQ-13, E02-REQ-14, E02-REQ-15, E02-REQ-16, INV-1, INV-3: a launch
/// in daemon mode sends `open_window` and exits 0; keeperd starts one
/// `keeper` (its child), which attaches; a second launch starts none. The
/// daemon's stores are open in keeperd and not in the window, the window
/// holds `shell.lock` (keeperd `keeper.lock`; the debug build's
/// `KEEPER_TEST_DUMPABLE` seam lets the test read its descriptors), keeperd
/// alone holds keeper-core's agents server (no file under `hq/` in the
/// window, story E05 S1), and a
/// decide operation on `wire.sock` answers
/// `NOT_FOUND` while the window is attached. keeperd's stop ends the window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shell_attaches_and_opens_no_daemon_store() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon"), ("wire.enabled", "1")]);
    let mut daemon = keeperd(&home);

    let mut launcher = Running::spawn(home.command(&keeper));
    assert_eq!(
        launcher.exit(Duration::from_secs(30)),
        Some(0),
        "{:?}",
        launcher.lines()
    );
    assert!(
        until(Duration::from_secs(60), || daemon.said("a shell attached")),
        "no shell attached: {:?}",
        daemon.lines()
    );
    let shells = children(daemon.pid());
    assert_eq!(shells.len(), 1, "{shells:?}");
    let shell = shells[0];

    let mut second = Running::spawn(home.command(&keeper));
    assert_eq!(second.exit(Duration::from_secs(30)), Some(0));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        children(daemon.pid()),
        vec![shell],
        "a second launch starts none"
    );

    let data = home.data();
    for store in ["wire/state.db", "a2ui/a2ui.db", "keeper.lock"] {
        assert!(holds(daemon.pid(), &data, store), "keeperd holds {store}");
    }
    assert!(
        !holds(daemon.pid(), &data, "keeper.db"),
        "keeperd never opens keeper.db"
    );
    // The window's side (left dumpable by the debug seam): `shell.lock`
    // open, and none of the data lock or the daemon's stores.
    let window = open_files(shell);
    assert!(!window.is_empty(), "the window's descriptors are readable");
    assert!(holds(shell, &data, "shell.lock"), "{window:?}");
    for store in ["keeper.lock", "a2ui/a2ui.db", "wire/state.db"] {
        assert!(
            !holds(shell, &data, store),
            "the window holds {store}: {window:?}"
        );
    }
    // Story E05 S1 (D-1, E05-REQ-04, INV-1): keeperd holds keeper-core's
    // agents server — here, unpaired, its local replica — and the window
    // holds no file under `hq/`.
    assert!(
        until(Duration::from_secs(20), || holds(
            daemon.pid(),
            &data,
            "hq/local/local.sqlite"
        )),
        "keeperd holds the agents server's replica: {:?}",
        open_files(daemon.pid())
    );
    let hq = data.join("hq").display().to_string();
    let window = open_files(shell);
    assert!(
        window.iter().all(|target| !target.starts_with(&hq)),
        "the window holds a file under hq/: {window:?}"
    );
    let shell_lock = keeper_wire_api::DataLock::acquire_shell(&data, "shell-e2e").unwrap_err();
    assert!(
        shell_lock
            .to_string()
            .contains(&format!("keeper (the shell), pid {shell}")),
        "{shell_lock}"
    );
    let core_lock = keeper_wire_api::DataLock::acquire(&data, "shell-e2e").unwrap_err();
    assert!(
        core_lock
            .to_string()
            .contains(&format!("keeperd, pid {}", daemon.pid())),
        "{core_lock}"
    );

    let client = Client::connect(&data, "shell-e2e").await.unwrap();
    for door in [Door::Cli, Door::Mcp] {
        for op in ["graph.decide", "wire.settings_set", "a2ui.action_emit"] {
            let refused = client
                .call(
                    op,
                    json!({}),
                    CallOptions {
                        door: Some(door),
                        ..CallOptions::default()
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(refused.code, Code::NotFound, "{op} over {door:?}");
        }
    }
    client.close().await;

    daemon.signal("TERM");
    assert_eq!(daemon.exit(Duration::from_secs(30)), Some(0));
    assert!(
        until(Duration::from_secs(20), || !Path::new(&format!(
            "/proc/{shell}"
        ))
        .exists()
            || std::fs::read_to_string(format!("/proc/{shell}/stat"))
                .is_ok_and(|stat| stat.contains(") Z "))),
        "the window exits with keeperd's pair"
    );
}

/// Security review MED 6: without the debug seam, the window keeperd
/// starts is not dumpable: a same-uid process cannot read its descriptors
/// (`/proc/<pid>/fd`), while keeperd's own stay readable.
#[test]
fn the_window_is_not_dumpable() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon")]);
    let mut daemon = keeperd_with(&home, false);
    let mut launcher = home.command(&keeper);
    launcher.env_remove("KEEPER_TEST_DUMPABLE");
    let mut launcher = Running::spawn(launcher);
    assert_eq!(
        launcher.exit(Duration::from_secs(30)),
        Some(0),
        "{:?}",
        launcher.lines()
    );
    assert!(
        until(Duration::from_secs(60), || daemon.said("a shell attached")),
        "no shell attached: {:?}",
        daemon.lines()
    );
    let shells = children(daemon.pid());
    assert_eq!(shells.len(), 1, "{shells:?}");
    let refused = std::fs::read_dir(format!("/proc/{}/fd", shells[0])).map(|_| ());
    assert_eq!(
        refused.map_err(|error| error.kind()),
        Err(std::io::ErrorKind::PermissionDenied),
        "the window's descriptors are unreadable"
    );
    assert!(
        holds(daemon.pid(), &home.data(), "keeper.lock"),
        "keeperd's descriptors stay readable"
    );

    // The window ends with keeperd, before the home is removed.
    daemon.signal("TERM");
    assert_eq!(daemon.exit(Duration::from_secs(30)), Some(0));
    let shell = shells[0];
    assert!(until(Duration::from_secs(20), || !Path::new(&format!(
        "/proc/{shell}"
    ))
    .exists()
        || std::fs::read_to_string(format!("/proc/{shell}/stat"))
            .is_ok_and(|stat| stat.contains(") Z "))));
}

/// E02-REQ-27: keeperd holds the lock and answers nothing (stopped): the
/// launcher never embeds; it says keeper's background service is not
/// answering, and offers a restart.
#[test]
fn a_stopped_daemon_is_not_answering() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon")]);
    let daemon = keeperd(&home);
    daemon.signal("STOP");
    let launcher = Running::spawn(home.command(&keeper));
    let said = until(Duration::from_secs(30), || {
        launcher.said("keeper's background service is not answering")
    });
    daemon.signal("CONT");
    assert!(said, "{:?}", launcher.lines());
    let holder = std::fs::read_to_string(home.data().join("keeper.lock")).unwrap();
    assert!(holder.starts_with("keeperd"), "{holder}");
}

/// E02-REQ-19: daemon mode with no keeperd (the service manager has none to
/// start) and the lock free: after five seconds the app embeds, says it
/// runs without its background service, and holds `keeper.lock` itself.
#[test]
fn no_daemon_embeds_after_five_seconds() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon")]);
    let started = Instant::now();
    let app = Running::spawn(home.command(&keeper));
    assert!(
        until(Duration::from_secs(30), || app.said("embedded_fallback")),
        "{:?}",
        app.lines()
    );
    assert!(started.elapsed() >= Duration::from_secs(5));
    let lock = home.data().join("keeper.lock");
    assert!(
        until(Duration::from_secs(30), || std::fs::read_to_string(&lock)
            .is_ok_and(|holder| holder.starts_with("keeper (the app)"))),
        "{:?}",
        std::fs::read_to_string(&lock)
    );
}

/// E05-REQ-06 (story E05 S2): keeper's window in daemon mode reaches the
/// Agents window's reads through keeperd's agents server over its pair. The
/// debug build's `KEEPER_TEST_AGENTS_PROBE` seam makes the attached window
/// run the relay of `agents_choices` and the first batch of
/// `agents_sessions` and log `agents probe: rows=<n>`; keeperd answers them
/// from its own `Hq` (here unpaired, its local replica), and the window
/// still holds no file under `hq/`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agents_window_answers_from_keeperd_over_the_pair() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon")]);
    let mut command = home.command(Path::new(env!("CARGO_BIN_EXE_keeperd")));
    command
        .env("KEEPER_TEST_AGENTS_PROBE", "1")
        .arg("--data-dir")
        .arg(home.data());
    let mut daemon = Running::spawn(command);
    assert!(
        until(Duration::from_secs(20), || daemon.said("daemon.ready")),
        "keeperd is not ready: {:?}",
        daemon.lines()
    );
    let mut launcher = Running::spawn(home.command(&keeper));
    assert_eq!(launcher.exit(Duration::from_secs(30)), Some(0));
    assert!(
        until(Duration::from_secs(60), || daemon.said("a shell attached")),
        "no shell attached: {:?}",
        daemon.lines()
    );
    assert!(
        until(Duration::from_secs(60), || daemon
            .said("agents probe: rows=")),
        "the window's probe did not answer: {:?}",
        daemon.lines()
    );
    let probe = daemon
        .lines()
        .into_iter()
        .find(|line| line.contains("agents probe: rows="))
        .unwrap();
    assert!(
        probe.contains("rows=0"),
        "an unpaired device holds none: {probe}"
    );
    let shells = children(daemon.pid());
    assert_eq!(shells.len(), 1, "{shells:?}");
    let hq = home.data().join("hq").display().to_string();
    let window = open_files(shells[0]);
    assert!(!window.is_empty(), "the window's descriptors are readable");
    assert!(
        window.iter().all(|target| !target.starts_with(&hq)),
        "the window holds a file under hq/: {window:?}"
    );
    daemon.signal("TERM");
    assert_eq!(daemon.exit(Duration::from_secs(30)), Some(0));
}
