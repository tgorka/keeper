//! keeper's window as `keeperd`'s client, end to end (story E02 S3;
//! decision (a): the ticket's "Linux e2e" rows): the real `keeperd`, the
//! real `keeper` launcher and shell, in a temporary home, drawing on the
//! session's display.
//!
//! Runs only with `KEEPER_SHELL_E2E=1` and a `keeper` built beside
//! `keeperd` (`cargo build -p keeper -p keeperd`), because it maps a window
//! on the host; the Linux shell CI job selects the required tests under Xvfb. Linux
//! only: it reads `/proc` and `systemctl`; macOS's leg (a `keeper.app`
//! bundle, a LaunchAgent) is `scripts/check-macos.sh`'s and the HITL run's.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/stores.rs"]
mod stores;

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, Door};
use serde_json::json;

#[path = "shell_e2e/close.rs"]
mod close;
#[path = "shell_e2e/stop.rs"]
mod stop;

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

/// Required by the Linux shell job, separate from the headless test job.
fn required_keeper() -> PathBuf {
    keeper().expect("build keeper and keeperd, then set KEEPER_SHELL_E2E=1 (see docs/linux.md)")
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
        std::fs::write(this.secrets(), "{}").unwrap();
        this
    }

    /// The test secret store every process of this home reads
    /// (`KEEPER_TEST_SECRETS`), never the host's keyring.
    fn secrets(&self) -> PathBuf {
        self.home.path().join("secrets.json")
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
        // Nothing of the caller's keeper reaches the run: every `KEEPER_*`
        // goes, and this home's own are set below.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("KEEPER_") {
                command.env_remove(key);
            }
        }
        command
            .env("KEEPER_TEST_SECRETS", self.secrets())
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
    /// Nobody reads what it says while this holds.
    deaf: Arc<Mutex<()>>,
}

impl Running {
    fn spawn(mut command: Command) -> Self {
        let mut child = command.spawn().expect("it starts");
        let stderr = child.stderr.take().unwrap();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&lines);
        let deaf = Arc::new(Mutex::new(()));
        let hears = Arc::clone(&deaf);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { return };
                drop(hears.lock());
                kept.lock().unwrap().push(line);
            }
        });
        Self { child, lines, deaf }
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

/// Open a fresh app with its own core and exercise the socket as a client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run under Xvfb with KEEPER_SHELL_E2E=1 (docs/linux.md)"]
async fn store_manifest_covers_the_embedded_app() {
    let keeper = required_keeper();
    let home = Home::new();
    home.settings(&[("wire.enabled", "1")]);
    let mut command = home.command(&keeper);
    command.env_remove("KEEPER_TEST_DUMPABLE");
    let app = Running::spawn(command);
    let data = home.data();
    assert!(
        until(Duration::from_secs(60), || {
            [
                "wire/wire.sock",
                "hq/local/local.sqlite",
                "archive.db",
                "a2ui/a2ui.db",
            ]
            .iter()
            .all(|name| data.join(name).exists())
        }),
        "stores did not open: {:?}",
        app.lines()
    );
    let client = Client::connect(&data, "store-manifest").await.unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "focused"})
    );
    client.close().await;
    stores::check(&data);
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

/// Companion E04 S4, E04-REQ-05: the app that hosts keeper's core itself
/// answers `open_window` on its socket with its own window. It follows a link
/// that navigates and no other: the one that would talk to keeper, sent first,
/// never reaches the deep-link handler.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_embedded_app_answers_open_window_with_its_own() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("wire.enabled", "1")]);
    let mut command = home.command(&keeper);
    command.env("RUST_LOG", "info,keeper_lib=debug");
    let app = Running::spawn(command);
    let socket = home.data().join("wire/wire.sock");
    assert!(
        until(Duration::from_secs(60), || socket.exists()),
        "no socket: {:?}",
        app.lines()
    );
    let client = Client::connect(&home.data(), "shell-e2e").await.unwrap();
    for link in ["keeper://voice/talk", "keeper://view/journey"] {
        assert_eq!(
            client.open_window(Some(link.to_owned())).await.unwrap(),
            json!({"window": "focused"}),
            "{link}"
        );
    }
    client.close().await;
    assert!(
        until(Duration::from_secs(20), || app
            .said("received a keeper:// resource or view link")),
        "the link was not followed: {:?}",
        app.lines()
    );
    assert!(
        !app.said("received keeper://voice URL"),
        "{:?}",
        app.lines()
    );
    // Once for each frame, the link's own arrival included.
    std::thread::sleep(Duration::from_secs(1));
    let shown = app.lines();
    let shown = shown
        .iter()
        .filter(|l| l.contains("main window shown and focused"));
    assert_eq!(shown.count(), 2, "{:?}", app.lines());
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

// ---------------------------------------------------------------------------
// epic-daemon-pure-client S5: the window is a pure client of keeperd.
// ---------------------------------------------------------------------------

/// The tabs [`the_window_answers_every_tab_as_embedded_mode`] reads.
const TABS: [&str; 7] = [
    "notes", "capture", "files", "graph", "agents", "jobs", "settings",
];

/// The expectations the static gate and this e2e share
/// (`scripts/check-pure-client.toml`): its `[e2e]` table, tab → the story that
/// makes that tab answer as embedded mode does.
fn expected_failures() -> std::collections::BTreeMap<String, String> {
    let toml = include_str!("../../../../scripts/check-pure-client.toml");
    let mut table = std::collections::BTreeMap::new();
    let mut inside = false;
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[e2e]";
            continue;
        }
        if !inside || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').expect("a `tab = \"story\"` line");
        assert!(
            TABS.contains(&key.trim()) || key.trim() == "log",
            "[e2e] names no tab this test reads: {key}"
        );
        table.insert(
            key.trim().to_owned(),
            value.trim().trim_matches('"').to_owned(),
        );
    }
    table
}

/// The page script a debug window evaluates (`KEEPER_TEST_WEBVIEW_SCRIPT`):
/// `config` as `E2E`, the helpers, then `body`.
fn page_script(home: &Home, name: &str, body: &str, config: &serde_json::Value) -> PathBuf {
    let path = home.home.path().join(format!("{name}.js"));
    std::fs::write(
        &path,
        format!(
            "const E2E = {config};\n{}\n{body}",
            include_str!("shell_e2e/page.js")
        ),
    )
    .unwrap();
    path
}

/// What the page said (`frontend_error_report`, source `e2e.probe`), oldest
/// first: the report's text, which the log line carries after its source and
/// before its `stack=` field.
fn page_said(lines: &[String]) -> Vec<String> {
    const SOURCE: &str = "source=e2e.probe ";
    lines
        .iter()
        .filter_map(|line| {
            let rest = &line[line.find(SOURCE)? + SOURCE.len()..];
            Some(
                rest.split(" stack=")
                    .next()
                    .unwrap_or(rest)
                    .trim()
                    .to_owned(),
            )
        })
        .collect()
}

/// `tab=<name> sha=<digest> json=<excerpt>` lines as tab → (digest, excerpt).
fn tab_answers(said: &[String]) -> std::collections::BTreeMap<String, (String, String)> {
    let mut tabs = std::collections::BTreeMap::new();
    for line in said {
        let Some(rest) = line.strip_prefix("tab=") else {
            continue;
        };
        let (tab, rest) = rest.split_once(" sha=").unwrap();
        let (sha, json) = rest.split_once(" json=").unwrap_or((rest, ""));
        tabs.insert(tab.to_owned(), (sha.to_owned(), json.to_owned()));
    }
    tabs
}

/// What the window logged that says it refused or could not answer: the
/// daemon-mode refusal sentence, or `unsupported`, outside the page's own
/// report lines and voice's own availability (voice stays in the window, and
/// says `Unsupported` where the platform has no engine, in either mode).
fn refusals(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| !line.contains("e2e.probe") && !line.contains("keeper_lib::voice_ipc"))
        .filter(|line| {
            line.contains("Not available while keeper runs as a background service")
                || line.to_ascii_lowercase().contains("unsupported")
        })
        .cloned()
        .collect()
}

/// The window keeperd started (its one child), once it attached.
fn attached_window(daemon: &Running, attaches: usize) -> u32 {
    assert!(
        until(Duration::from_secs(90), || daemon
            .lines()
            .iter()
            .filter(|l| l.contains("a shell attached"))
            .count()
            >= attaches),
        "no shell attached: {:?}",
        daemon.lines()
    );
    let shells = children(daemon.pid());
    assert_eq!(shells.len(), 1, "{shells:?}");
    shells[0]
}

/// The agents server a real-server run pairs with (`KEEPER_SHELL_E2E_HQ_*`;
/// never electra, never a deployed agents container): its URL, a pairing
/// code the operator's token starts for the actor, and the domain and drive
/// whose folder and roles the embedded window sets.
struct Server {
    url: String,
    code: String,
    domain: String,
    drive: String,
}

/// Whether `url` names a throwaway agents server the operator's token may be
/// sent to: plain http(s), no credentials, query or fragment, and a host on
/// this machine or delectra (the sandbox one may break). Anything else —
/// electra, a deployed agents container, an address — is refused before a
/// request is made.
fn throwaway(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|error| format!("{url}: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("{url}: not http(s)"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{url}: carries credentials"));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!("{url}: carries a query or fragment"));
    }
    let allowed = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(host)) => {
            let host = host.to_ascii_lowercase();
            // `delectra` or `delectra.<one label>` (the sandbox host's local
            // name), never a domain that only starts with it.
            host == "localhost"
                || host == "delectra"
                || host
                    .strip_prefix("delectra.")
                    .is_some_and(|rest| !rest.is_empty() && !rest.contains('.'))
        }
        None => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "{url}: not a throwaway host (localhost, 127.0.0.1, ::1, delectra)"
        ))
    }
}

/// The real-server run sends the operator's token only to a throwaway host.
#[test]
fn a_real_server_run_refuses_any_host_but_a_throwaway_one() {
    for url in [
        "http://127.0.0.1:8787",
        "http://localhost:8787/",
        "http://[::1]:8787",
        "https://delectra:8443",
        "http://delectra.lan:8787",
    ] {
        assert_eq!(throwaway(url), Ok(()), "{url}");
    }
    for url in [
        "http://electra:8787",
        "https://electra.lan",
        "http://hq.electra.lan",
        "http://df-hqr-agents-1:8787",
        "http://foo.df-hqr-agents-1",
        "http://delectra.evil.example",
        "http://delectra@electra:8787",
        "http://user:pw@127.0.0.1:8787",
        "http://127.0.0.1:8787/?next=http://electra",
        "http://127.0.0.1:8787/#electra",
        "http://10.0.0.5:8787",
        "http://192.168.1.10",
        "file:///etc/passwd",
        "not a url",
    ] {
        assert!(throwaway(url).is_err(), "{url}");
    }
}

fn server() -> Option<Server> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let url = var("KEEPER_SHELL_E2E_HQ_URL")?;
    if let Err(refusal) = throwaway(&url) {
        panic!("KEEPER_SHELL_E2E_HQ_URL: {refusal}");
    }
    let token = var("KEEPER_SHELL_E2E_HQ_OPERATOR_TOKEN").expect("the operator's token");
    let actor = var("KEEPER_SHELL_E2E_HQ_ACTOR").expect("the person's actor id");
    let domain = var("KEEPER_SHELL_E2E_HQ_DOMAIN").expect("the domain");
    let drive = var("KEEPER_SHELL_E2E_HQ_DRIVE").expect("the domain's drive");
    // The token never reaches argv: curl reads its header from stdin.
    let mut curl = Command::new("curl")
        .args([
            "-sSf",
            "-X",
            "POST",
            "-H",
            "@-",
            "-H",
            "content-type: application/json",
        ])
        .arg("--data")
        .arg(json!({ "actorId": actor }).to_string())
        .arg(format!("{url}/pair/start"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("curl");
    {
        use std::io::Write as _;
        let mut stdin = curl.stdin.take().unwrap();
        writeln!(stdin, "authorization: Bearer {token}").unwrap();
    }
    let out = curl.wait_with_output().unwrap();
    assert!(out.status.success(), "POST /pair/start");
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let code = answer["code"].as_str().expect("a pairing code").to_owned();
    Some(Server {
        url,
        code,
        domain,
        drive,
    })
}

/// Story S5 (E05-REQ-06, E05-REQ-08, INV-1, INV-4): on one data directory,
/// keeper's window answers every tab — Notes, capture, Files, Sessions,
/// Graph/River, Agents, Jobs, Settings — in daemon mode as it does embedded;
/// in daemon mode it holds no file under `hq/` and no `.jobs` queue, and logs
/// no refusal. With `KEEPER_SHELL_E2E_HQ_*` the embedded window first pairs
/// with that server and gives the domain's drive a folder holding a note and
/// a session zone (the domain's job, graph nodes and agent chat are the
/// server's, seeded there); without it the run is unpaired, and every tab
/// must answer the same.
///
/// A tab `[e2e]` lists (`scripts/check-pure-client.toml`) is expected to
/// differ until its story lands; on a paired run a listed tab that answers
/// the same fails the test, so its story deletes the line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_answers_every_tab_as_embedded_mode() {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    let server = server();
    let mut config = json!({});
    if let Some(server) = &server {
        let folder = home.home.path().join("drive");
        std::fs::create_dir_all(folder.join("notes")).unwrap();
        std::fs::create_dir_all(folder.join("sessions/2026-12-20-e2e")).unwrap();
        std::fs::write(
            folder.join("notes/pure-client.md"),
            "# The window is a pure client\n\nseeded by shell_e2e.rs\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("sessions/2026-12-20-e2e/SESSION.md"),
            "# e2e session\n",
        )
        .unwrap();
        home.settings(&[("agents.server_url", server.url.as_str())]);
        config = json!({
            "server": server.url,
            "pair": server.code,
            "domain": server.domain,
            "seed": {
                "domain": server.domain,
                "drive": server.drive,
                "folder": folder.display().to_string(),
                "roles": {"notes": "notes", "sessions": "sessions"},
            },
            "settleMs": 15000,
        });
    }

    // Embedded: the reference answers (and, paired, the seeding).
    let script = page_script(
        &home,
        "tabs-embedded",
        include_str!("shell_e2e/tabs.js"),
        &config,
    );
    let mut command = home.command(&keeper);
    command.env("KEEPER_TEST_WEBVIEW_SCRIPT", &script);
    let mut app = Running::spawn(command);
    assert!(
        until(Duration::from_secs(240), || page_said(&app.lines())
            .iter()
            .any(|l| l == "tabs done")),
        "the embedded page did not answer: {:?}",
        app.lines()
    );
    let embedded_said = page_said(&app.lines());
    let embedded = tab_answers(&embedded_said);
    if server.is_some() {
        for line in embedded_said
            .iter()
            .filter(|l| l.starts_with("pair ") || l.starts_with("seed "))
        {
            assert!(!line.contains("refused"), "embedded seeding: {line}");
        }
    }
    app.signal("TERM");
    let _ = app.exit(Duration::from_secs(30));

    // Daemon mode on the same data directory: the mode is keeper-daemon's
    // state once the embedded app made it (`wire/state.db`), and the app's
    // `keeper.db` keeps the same answer.
    for store in ["keeper.db", "wire/state.db"] {
        let path = home.data().join(store);
        if !path.exists() {
            continue;
        }
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('daemon.mode', 'daemon') \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
    }
    let config = json!({
        "server": server.as_ref().map(|s| s.url.clone()),
        "domain": server.as_ref().map(|s| s.domain.clone()),
        "settleMs": if server.is_some() { 15000 } else { 0 },
    });
    let script = page_script(
        &home,
        "tabs-daemon",
        include_str!("shell_e2e/tabs.js"),
        &config,
    );
    let mut command = home.command(Path::new(env!("CARGO_BIN_EXE_keeperd")));
    command
        .env("KEEPER_TEST_WEBVIEW_SCRIPT", &script)
        .arg("--data-dir")
        .arg(home.data());
    let mut daemon = Running::spawn(command);
    assert!(
        until(Duration::from_secs(30), || daemon.said("daemon.ready")),
        "keeperd is not ready: {:?}",
        daemon.lines()
    );
    let mut launcher = Running::spawn(home.command(&keeper));
    assert_eq!(launcher.exit(Duration::from_secs(30)), Some(0));
    let window = attached_window(&daemon, 1);
    assert!(
        until(Duration::from_secs(240), || page_said(&daemon.lines())
            .iter()
            .any(|l| l == "tabs done")),
        "the daemon-mode page did not answer: {:?}",
        daemon.lines()
    );
    let daemon_said = page_said(&daemon.lines());
    let shell = tab_answers(&daemon_said);

    let mut failures = Vec::new();
    let mut owed = Vec::new();

    // INV-1: no replica of keeperd's, and no graph queue, in the window.
    let hq = home.data().join("hq").display().to_string();
    let held = open_files(window);
    assert!(!held.is_empty(), "the window's descriptors are readable");
    for target in &held {
        if target.starts_with(&hq) || target.contains("/.jobs") || target.ends_with(".jobs") {
            failures.push(format!("the window holds {target}"));
        }
    }
    // INV-4: keeperd's stores stay keeperd's; the window has its pair.
    for store in ["keeper.lock", "a2ui/a2ui.db", "wire/state.db"] {
        if holds(window, &home.data(), store) {
            failures.push(format!("the window holds {store}"));
        }
    }

    // Every tab, as embedded mode answered it.
    let expected = expected_failures();
    for tab in TABS {
        let (Some(here), Some(there)) = (embedded.get(tab), shell.get(tab)) else {
            failures.push(format!(
                "{tab}: no answer (embedded {embedded:?}, daemon {shell:?})"
            ));
            continue;
        };
        let same = here.0 == there.0;
        match (same, expected.get(tab)) {
            (true, Some(story)) if server.is_some() => failures.push(format!(
                "{tab} answers as embedded mode: delete `{tab} = \"{story}\"` from [e2e]"
            )),
            (true, _) => {}
            (false, Some(story)) => owed.push(format!(
                "{tab} (until {story}): embedded {} / daemon {}",
                here.1, there.1
            )),
            (false, None) => failures.push(format!(
                "{tab} differs: embedded {} / daemon {}",
                here.1, there.1
            )),
        }
    }

    // Nothing refused: the window's log (keeperd's stderr carries it).
    let refused = refusals(&daemon.lines());
    match (refused.is_empty(), expected.get("log")) {
        (true, Some(story)) if server.is_some() => failures.push(format!(
            "the window logs no refusal: delete `log = \"{story}\"` from [e2e]"
        )),
        (false, Some(story)) => owed.push(format!("log (until {story}): {refused:?}")),
        (false, None) => failures.push(format!("the window logged refusals: {refused:?}")),
        _ => {}
    }

    for line in &owed {
        println!("expected to fail: {line}");
    }
    daemon.signal("TERM");
    assert_eq!(daemon.exit(Duration::from_secs(30)), Some(0));
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The asteria report (follow-ups 2026-12-20): in daemon mode, first-run
/// "Skip setup" did not leave the wizard. Skip setup lands on the shell in
/// daemon mode; ticked, "don't open setup when keeper starts" is stored and a
/// restarted window opens on the shell. Unticked, nothing is stored, and a
/// new window process opens on the wizard again — as embedded mode's does,
/// but a daemon-mode window is a new process more often (each time keeperd's
/// pair closes, and on close with no tray icon on Linux).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_setup_lands_on_the_shell_after_a_window_restart() {
    skip_setup_then_restart(true).await;
}

/// [`skip_setup_lands_on_the_shell_after_a_window_restart`], the box left
/// unticked: the restarted window opens on the wizard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_setup_unticked_opens_the_wizard_after_a_window_restart() {
    skip_setup_then_restart(false).await;
}

async fn skip_setup_then_restart(tick: bool) {
    let Some(keeper) = keeper() else { return };
    let home = Home::new();
    home.settings(&[("daemon.mode", "daemon")]);
    let script = page_script(
        &home,
        "skip",
        include_str!("shell_e2e/skip.js"),
        &json!({"skip": true, "tick": tick}),
    );
    let mut command = home.command(Path::new(env!("CARGO_BIN_EXE_keeperd")));
    command
        .env("KEEPER_TEST_WEBVIEW_SCRIPT", &script)
        .arg("--data-dir")
        .arg(home.data());
    let mut daemon = Running::spawn(command);
    assert!(
        until(Duration::from_secs(30), || daemon.said("daemon.ready")),
        "keeperd is not ready: {:?}",
        daemon.lines()
    );
    let mut launcher = Running::spawn(home.command(&keeper));
    assert_eq!(launcher.exit(Duration::from_secs(30)), Some(0));
    let window = attached_window(&daemon, 1);
    assert!(
        until(Duration::from_secs(120), || page_said(&daemon.lines())
            .iter()
            .any(|l| l.starts_with("skip stored="))),
        "the page did not skip: {:?}",
        page_said(&daemon.lines())
    );
    let said = page_said(&daemon.lines());
    println!("first window: {said:#?}");
    assert!(
        said.iter().any(|l| l.starts_with("screen=wizard phase=")),
        "a first run opens on the wizard: {said:?}"
    );
    assert!(
        said.iter()
            .any(|l| l.starts_with("screen=shell phase=after-2000")),
        "Skip setup lands on the shell: {said:?}"
    );
    assert!(
        said.iter().any(|l| l == &format!("skip stored={tick}")),
        "{said:?}"
    );

    // The window restarts: keeperd starts a new one on the next launch.
    let before = said.len();
    Command::new("kill")
        .arg(window.to_string())
        .status()
        .unwrap();
    assert!(until(Duration::from_secs(30), || children(daemon.pid())
        .is_empty()
        || !children(daemon.pid()).contains(&window)));
    let mut launcher = Running::spawn(home.command(&keeper));
    assert_eq!(launcher.exit(Duration::from_secs(30)), Some(0));
    let _ = attached_window(&daemon, 2);
    assert!(
        until(Duration::from_secs(120), || page_said(&daemon.lines())
            .len()
            > before),
        "the restarted window's page said nothing: {:?}",
        daemon.lines()
    );
    let again: Vec<String> = page_said(&daemon.lines()).split_off(before);
    println!("restarted window: {again:#?}");
    let reopened = if tick {
        "screen=shell phase=load"
    } else {
        "screen=wizard phase=load"
    };
    assert!(
        again.iter().any(|l| l.starts_with(reopened)),
        "after a restart the window opens with {reopened}: {again:?}"
    );
    daemon.signal("TERM");
    assert_eq!(daemon.exit(Duration::from_secs(30)), Some(0));
}
