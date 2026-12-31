//! Story 2.3 ("keeper starts locked and says so"): `E02-REQ-14`, `E02-REQ-15`,
//! `E02-REQ-16`, `E02-REQ-17`, `INV-2`, `INV-6`, and every row of vault format
//! §48 / §73 / §75 against the real `keeperd` and `keeper-cli` binaries.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_daemon::{LockedHeadless, LockedState};
use keeper_vault::{Dir, EntryKey, Folders, Limits, Platform, Protection, RecoveryKey};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, DataLock, Describe, Detail, Door, STATE_LOCKED, STATE_RECOVERY};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

fn platform() -> Platform {
    #[cfg(target_os = "linux")]
    {
        Platform::Linux
    }
    #[cfg(target_os = "macos")]
    {
        Platform::MacOs
    }
}

fn keeper_cli() -> PathBuf {
    if let Some(bin) = std::env::var_os("KEEPER_CLI_BIN") {
        return PathBuf::from(bin);
    }
    let exe = std::env::current_exe().expect("test binary");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("keeper-cli"))
        .find(|bin| bin.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no keeper-cli above {}; build it first: cargo build -p keeper-cli",
                exe.display()
            )
        })
}

/// Isolated temporary home under `/tmp` (fits 104-byte macOS `sun_path`).
struct Home {
    root: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::Builder::new()
            .prefix("kl")
            .tempdir_in("/tmp")
            .expect("tempdir");
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let this = Self { root };
        std::fs::create_dir_all(this.data()).unwrap();
        std::fs::set_permissions(this.data(), std::fs::Permissions::from_mode(0o700)).unwrap();
        this
    }

    fn data(&self) -> PathBuf {
        let base = if cfg!(target_os = "macos") {
            self.root.path().join("Library").join("Application Support")
        } else {
            self.root.path().to_path_buf()
        };
        base.join("dev.tgorka.keeper")
    }

    fn socket(&self) -> PathBuf {
        keeper_wire_api::socket_path(&self.data())
    }

    fn store_log(&self) -> PathBuf {
        self.root.path().join("stores.log")
    }

    fn stores_opened(&self) -> Vec<String> {
        std::fs::read_to_string(self.store_log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn cli_raw(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let out = Command::new(keeper_cli())
            .args(args)
            .env_clear()
            .env("HOME", self.root.path())
            .env("XDG_DATA_HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path().join("cfg"))
            .env("XDG_CACHE_HOME", self.root.path().join("cache"))
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .expect("keeper-cli runs");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn cli_json(&self, args: &[&str]) -> (Option<i32>, Value, String) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let (code, stdout, stderr) = self.cli_raw(&full);
        let last = stdout.lines().last().unwrap_or_default();
        let document = serde_json::from_str(last).unwrap_or(Value::Null);
        (code, document, format!("stdout={stdout}\nstderr={stderr}"))
    }
}

/// Real `keeper-vault` envelope + latch on disk. Returns `(seq1_envelope, seq1_latch)`.
fn create_real_vault(data: &Path, advance_to_seq_2: bool) -> (Vec<u8>, Vec<u8>) {
    use std::os::unix::fs::PermissionsExt as _;
    let env_dir = keeper_paths::protection::envelope_folder(data);
    let latch_dir = keeper_paths::protection::latch_folder(data).expect("latch path");
    for dir in [&env_dir, &latch_dir] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut protection = Protection::new(
        platform(),
        Folders {
            envelopes: Dir::open(&env_dir).unwrap(),
            latches: Dir::open(&latch_dir).unwrap(),
        },
    );
    let entry = EntryKey::generate().unwrap();
    let recovery = RecoveryKey::generate().unwrap();
    let mut unlocked = protection.create(&entry, &recovery, false).unwrap();
    let seq1_env = std::fs::read(env_dir.join("envelope")).unwrap();
    let seq1_latch = std::fs::read(latch_dir.join("latch")).unwrap();
    if advance_to_seq_2 {
        let limits = Limits {
            idle_s: 600,
            ..Limits::FIRST
        };
        protection
            .set_limits(&mut unlocked.vault, limits, None)
            .unwrap();
    }
    (seq1_env, seq1_latch)
}

/// Write non-SQLite-magic bytes (simulating SQLCipher encrypted files) to core stores.
fn plant_encrypted_core_stores(data: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let cipher_bytes = vec![0x5a_u8; 8192];
    std::fs::write(data.join("keeper.db"), &cipher_bytes).unwrap();
    let wire = data.join("wire");
    std::fs::create_dir_all(&wire).unwrap();
    std::fs::set_permissions(&wire, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(wire.join("state.db"), &cipher_bytes).unwrap();
}

/// SHA-256 digest of every regular file under each root (excluding runtime lock/socket).
fn file_digests(roots: &[&Path]) -> BTreeMap<PathBuf, [u8; 32]> {
    let mut out = BTreeMap::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        collect_digests(root, &mut out);
    }
    out
}

fn collect_digests(dir: &Path, out: &mut BTreeMap<PathBuf, [u8; 32]>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            collect_digests(&path, out);
        } else if meta.is_file() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "keeper.lock" {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let digest: [u8; 32] = Sha256::digest(&bytes).into();
            out.insert(path, digest);
        }
    }
}

/// Whether the log names `file` as what is wrong with the protection. On Linux it stands in a field of
/// its own; elsewhere keeperd says it in the sentence of the error alone.
fn names_file(lines: &[String], file: &str) -> bool {
    lines.iter().any(|line| {
        line.contains(&format!("file=\"{file}\""))
            || line.contains(&format!("file={file}"))
            || (!cfg!(target_os = "linux")
                && line.contains("protection check requires recovery")
                && (line.contains(&format!("the file '{file}'"))
                    || line.contains(&format!("the {file} "))))
    })
}

fn is_store_path(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with("-wal") || name.ends_with("-shm") || name.ends_with("-journal") {
        return true;
    }
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("db" | "sqlite" | "sqlite3" | "search" | "graph-queue")
    )
}

#[cfg(target_os = "linux")]
fn open_store_fds(pid: u32) -> Vec<PathBuf> {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    fds.flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter(|target| is_store_path(target))
        .collect()
}

/// Local TCP trap proving `keeperd` makes zero network connections while closed.
struct NetworkTrap {
    port: u16,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicUsize>,
}

impl NetworkTrap {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind trap");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let stop_bg = Arc::clone(&stop);
        std::thread::spawn(move || {
            while stop_bg.load(Ordering::Relaxed) == 0 {
                match listener.accept() {
                    Ok((_stream, _addr)) => {
                        hits_bg.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, hits, stop }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn reset(&self) {
        self.hits.store(0, Ordering::SeqCst);
    }
}

impl Drop for NetworkTrap {
    fn drop(&mut self) {
        self.stop.store(1, Ordering::Relaxed);
    }
}

#[cfg(target_os = "linux")]
struct NotifyListener {
    path: PathBuf,
    messages: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicUsize>,
}

#[cfg(target_os = "linux")]
impl NotifyListener {
    fn bind(dir: &Path) -> Self {
        use std::os::unix::net::UnixDatagram;
        let path = dir.join("notify.sock");
        let _ = std::fs::remove_file(&path);
        let sock = UnixDatagram::bind(&path).expect("bind notify");
        sock.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let messages = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicUsize::new(0));
        let msgs_bg = Arc::clone(&messages);
        let stop_bg = Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut buf = [0_u8; 512];
            while stop_bg.load(Ordering::Relaxed) == 0 {
                if let Ok(n) = sock.recv(&mut buf) {
                    if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                        msgs_bg.lock().unwrap().push(text.to_owned());
                    }
                }
            }
        });
        Self {
            path,
            messages,
            stop,
        }
    }

    fn messages(&self) -> Vec<String> {
        self.messages.lock().unwrap().clone()
    }
}

#[cfg(target_os = "linux")]
impl Drop for NotifyListener {
    fn drop(&mut self) {
        self.stop.store(1, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.path);
    }
}

struct Keeperd {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Keeperd {
    fn spawn(home: &Home, extra_args: &[&str], notify: Option<&Path>) -> Self {
        Self::spawn_vars(home, extra_args, notify, &[])
    }

    fn spawn_vars(
        home: &Home,
        extra_args: &[&str],
        notify: Option<&Path>,
        extra_env: &[(&str, &Path)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_keeperd"));
        command
            .arg("--data-dir")
            .arg(home.data())
            .args(extra_args)
            .env_clear()
            .env("RUST_LOG", "info")
            .env("HOME", home.root.path())
            .env("XDG_DATA_HOME", home.root.path())
            .env("XDG_CONFIG_HOME", home.root.path().join("cfg"))
            .env("XDG_CACHE_HOME", home.root.path().join("cache"))
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("KEEPER_DAEMON_STORE_LOG", home.store_log())
            .env("KEEPER_SHELL_BIN", home.root.path().join("no-keeper-here"));
        if let Some(sock) = notify {
            command.env("NOTIFY_SOCKET", sock);
        }
        for (name, val) in extra_env {
            command.env(name, val);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("keeperd spawns");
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

    fn wait_ready(home: &Home, extra_args: &[&str], notify: Option<&Path>) -> Self {
        Self::wait_ready_vars(home, extra_args, notify, &[])
    }

    fn wait_ready_vars(
        home: &Home,
        extra_args: &[&str],
        notify: Option<&Path>,
        extra_env: &[(&str, &Path)],
    ) -> Self {
        let daemon = Self::spawn_vars(home, extra_args, notify, extra_env);
        assert!(
            until(Duration::from_secs(15), || daemon.said("daemon.ready")),
            "keeperd not ready: {:?}",
            daemon.lines()
        );
        daemon
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn said(&self, needle: &str) -> bool {
        self.lines().iter().any(|l| l.contains(needle))
    }

    fn exit(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                std::thread::sleep(Duration::from_millis(80));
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
        self.signal("-TERM")
    }

    fn interrupt(&mut self) -> ExitStatus {
        self.signal("-INT")
    }

    fn signal(&mut self, sig: &str) -> ExitStatus {
        let ok = Command::new("kill")
            .arg(sig)
            .arg(self.child.id().to_string())
            .status()
            .expect("kill")
            .success();
        assert!(ok);
        self.exit(Duration::from_secs(15))
    }
}

impl Drop for Keeperd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until(within: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    pred()
}

/// Assert a running closed `keeperd` answers the exact locked or recovery
/// contract on the wire (`describe`, `call`, `watch`, `open_window`) and via
/// `keeper-cli`, opens zero stores, and leaves pre-existing files bit-identical
/// after signal stop. Returns the daemon stderr log lines for diagnostic assertions.
async fn assert_closed_daemon(
    home: &Home,
    extra_args: &[&str],
    expected_state: &str,
    expected_exit: i32,
    expected_retryable: bool,
) -> Vec<String> {
    assert_closed_daemon_full(
        home,
        extra_args,
        &[],
        expected_state,
        expected_exit,
        expected_retryable,
        false,
    )
    .await
}

async fn assert_closed_daemon_full(
    home: &Home,
    extra_args: &[&str],
    extra_env: &[(&str, &Path)],
    expected_state: &str,
    expected_exit: i32,
    expected_retryable: bool,
    use_sigint: bool,
) -> Vec<String> {
    let latch_dir = keeper_paths::protection::latch_folder(&home.data()).unwrap();
    let before = file_digests(&[&home.data(), &latch_dir]);

    #[cfg(target_os = "linux")]
    let notify = NotifyListener::bind(home.root.path());
    #[cfg(target_os = "linux")]
    let notify_path = Some(notify.path.as_path());
    #[cfg(not(target_os = "linux"))]
    let notify_path: Option<&Path> = None;

    let mut daemon = Keeperd::wait_ready_vars(home, extra_args, notify_path, extra_env);

    // Zero stores opened, zero store fds open.
    assert!(
        home.stores_opened().is_empty(),
        "stores opened while {expected_state}: {:?}",
        home.stores_opened()
    );
    #[cfg(target_os = "linux")]
    {
        let open_dbs = open_store_fds(daemon.child.id());
        assert!(
            open_dbs.is_empty(),
            "keeperd holds store fds while {expected_state}: {open_dbs:?}"
        );
        assert!(
            until(Duration::from_secs(5), || notify.messages().iter().any(
                |m| { m == &format!("READY=1\nSTATUS={expected_state}") }
            )),
            "expected READY=1 STATUS={expected_state}, got {:?}",
            notify.messages()
        );
    }

    // Socket permissions and wire handshake.
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(home.socket())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let client = Client::connect(&home.data(), "locked-start-test")
        .await
        .unwrap();
    assert_eq!(
        client.server_hello().state.as_deref(),
        Some(expected_state),
        "{:?}",
        client.server_hello()
    );
    assert_eq!(client.server_hello().catalogue_digest, "");

    // `describe`, `call`, `watch`, and `open_window` all answer cleanly.
    let err = client
        .describe(Describe {
            detail: Some(Detail::Full),
            door: Some(Door::Cli),
            ..Describe::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, Code::Unavailable);
    assert_eq!(err.reason.as_deref(), Some(expected_state));
    assert_eq!(err.retryable, expected_retryable);

    for op in [
        "app.version",
        "app.health",
        "app.safe_to_close",
        "graph.search",
    ] {
        let err = client
            .call(
                op,
                json!({}),
                CallOptions {
                    door: Some(Door::Cli),
                    ..CallOptions::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, Code::Unavailable, "{op}");
        assert_eq!(err.reason.as_deref(), Some(expected_state), "{op}");
        assert_eq!(err.retryable, expected_retryable, "{op}");
    }

    // M3: real `watch` stream is refused cleanly with the exact state/reason.
    let mut watching = client
        .watch(
            "a2ui.state_watch",
            json!({}),
            CallOptions {
                door: Some(Door::Cli),
                ..CallOptions::default()
            },
        )
        .await;
    let watch_err = watching
        .next()
        .await
        .expect("watch ends with refusal")
        .unwrap_err();
    assert_eq!(watch_err.code, Code::Unavailable);
    assert_eq!(watch_err.reason.as_deref(), Some(expected_state));
    assert_eq!(watch_err.retryable, expected_retryable);
    assert!(watching.next().await.is_none());

    let err = client
        .open_window(Some("keeper://view/journey".into()))
        .await
        .unwrap_err();
    assert_eq!(err.code, Code::Unavailable);
    assert_eq!(err.reason.as_deref(), Some(expected_state));
    assert_ne!(err.field.as_deref(), Some("/type"));

    drop(client);

    // `keeper-cli` JSON & human modes return exact exit code and reason.
    let (code, doc, raw) = home.cli_json(&["app", "version"]);
    assert_eq!(code, Some(expected_exit), "{raw}");
    assert_eq!(doc["ok"], json!(false), "{raw}");
    assert_eq!(doc["error"], json!("UNAVAILABLE"), "{raw}");
    assert_eq!(doc["reason"], json!(expected_state), "{raw}");
    assert_eq!(doc["retryable"], json!(expected_retryable), "{raw}");

    let (code, stdout, stderr) = home.cli_raw(&["app", "version"]);
    assert_eq!(
        code,
        Some(expected_exit),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("UNAVAILABLE"),
        "human output should report UNAVAILABLE: {stdout}"
    );

    // Story 2.9: a closed keeper has nothing open that closing it would cut.
    let (code, doc, raw) = home.cli_json(&["app", "safe-to-close"]);
    assert_eq!(code, Some(expected_exit), "{raw}");
    assert_eq!(doc["status"], json!(expected_state), "{raw}");
    assert_eq!(doc["reason"], json!(expected_state), "{raw}");

    // `--help` still works cleanly even while locked/recovery.
    let (code, stdout, stderr) = home.cli_raw(&["--help"]);
    assert_eq!(code, Some(0), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("keeper-cli"), "{stdout}");

    // SIGTERM or SIGINT stops cleanly, sends STOPPING=1, unlinks socket, releases lock.
    let status = if use_sigint {
        daemon.interrupt()
    } else {
        daemon.terminate()
    };
    let lines = daemon.lines();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    #[cfg(target_os = "linux")]
    assert!(
        until(Duration::from_secs(5), || notify
            .messages()
            .iter()
            .any(|m| m == "STOPPING=1")),
        "expected STOPPING=1, got {:?}",
        notify.messages()
    );
    assert!(!home.socket().exists(), "wire.sock must be unlinked");
    DataLock::acquire(&home.data(), "after-locked-stop").expect("keeper.lock released");

    // Pre-existing files bit-identical; no new store files created.
    let after = file_digests(&[&home.data(), &latch_dir]);
    for (path, digest) in &before {
        assert_eq!(
            after.get(path),
            Some(digest),
            "pre-existing file changed while {expected_state}: {}",
            path.display()
        );
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            assert!(
                !is_store_path(path),
                "store file created while {expected_state}: {}",
                path.display()
            );
        }
    }
    lines
}

/// Build a real paired fixture pointing at `server_url` so an unprotected
/// `keeperd` connects to the local TCP trap (positive control for I6).
fn plant_paired_fixture(home: &Home, server_url: &str) -> PathBuf {
    use keeper_ports::Replica as _;
    let server = keeper_ports::server::ServerUrl::parse(server_url)
        .unwrap()
        .unwrap();
    let keeper_cfg = home.root.path().join(".keeper");
    std::fs::create_dir_all(&keeper_cfg).unwrap();
    std::fs::write(
        keeper_cfg.join("keeper.toml"),
        format!("[settings]\n\"agents.server_url\" = \"{server_url}\"\n"),
    )
    .unwrap();
    let listed = json!([{"server": server.as_str(), "domain": "tgdrive"}]).to_string();
    let conn = rusqlite::Connection::open(home.data().join("keeper.db")).unwrap();
    conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .unwrap();
    for (k, v) in [
        ("daemon.mode", "daemon"),
        ("wire.enabled", "1"),
        ("agents.server_url", server.as_str()),
        ("wire.domains", listed.as_str()),
    ] {
        conn.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES (?1, ?2)",
            [k, v],
        )
        .unwrap();
    }
    drop(conn);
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
    opened.close();
    opened.join();
    let kept = keeper_hq_client::databases::domains_file(&home.data(), &server);
    std::fs::write(
        &kept,
        json!({"state": "current", "readAtMs": 1, "left": [],
               "domains": [{"name": "tgdrive", "displayName": "tgdrive", "kind": "personal",
                            "members": null}]})
        .to_string(),
    )
    .unwrap();
    let secrets = home.root.path().join("secrets.json");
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
    secrets
}

/// E02-REQ-14..17, I6, M3: real `[settings]` config + positive control proving
/// the unprotected fixture genuinely connects to the local TCP trap, whereas
/// locked (both SIGTERM and SIGINT) and recovery starts open zero stores and
/// make zero network connections.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protected_start_is_locked_with_zero_stores_zero_network_and_cli_exit_5() {
    let home = Home::new();
    let trap = NetworkTrap::start();
    let server_url = format!("http://127.0.0.1:{}", trap.port);
    let secrets = plant_paired_fixture(&home, &server_url);

    // 1. Positive control (unprotected): prove this exact fixture dials the trap.
    {
        let mut plain = Keeperd::wait_ready_vars(
            &home,
            &["--service"],
            None,
            &[("KEEPER_TEST_SECRETS", secrets.as_path())],
        );
        assert!(
            until(Duration::from_secs(10), || trap.hits() > 0),
            "unprotected control fixture must hit the local TCP trap: {:?}",
            plain.lines()
        );
        assert_eq!(plain.terminate().code(), Some(0));
    }

    // 2. Locked (plain + --service, SIGTERM + SIGINT): zero stores, zero network.
    let _ = std::fs::remove_file(home.store_log());
    trap.reset();
    create_real_vault(&home.data(), false);
    plant_encrypted_core_stores(&home.data());

    assert_closed_daemon_full(
        &home,
        &[],
        &[("KEEPER_TEST_SECRETS", secrets.as_path())],
        STATE_LOCKED,
        5,
        true,
        false,
    )
    .await;
    assert_closed_daemon_full(
        &home,
        &["--service"],
        &[("KEEPER_TEST_SECRETS", secrets.as_path())],
        STATE_LOCKED,
        5,
        true,
        true,
    )
    .await;
    assert_eq!(
        trap.hits(),
        0,
        "locked keeperd must make zero network connections"
    );

    // 3. Recovery (corrupt envelope): zero stores, zero network, diagnostic names envelope (M2).
    trap.reset();
    let env_file = keeper_paths::protection::envelope_folder(&home.data()).join("envelope");
    std::fs::write(&env_file, b"KENV\x01truncated").unwrap();
    let lines = assert_closed_daemon_full(
        &home,
        &["--service"],
        &[("KEEPER_TEST_SECRETS", secrets.as_path())],
        STATE_RECOVERY,
        6,
        false,
        false,
    )
    .await;
    assert_eq!(
        trap.hits(),
        0,
        "recovery keeperd must make zero network connections"
    );
    assert!(
        names_file(&lines, "envelope"),
        "recovery diagnostics should name envelope (M2): {lines:?}"
    );
}

/// Vault format §48 row 4 & §75: envelope present, latch absent -> `Locked`
/// (exit `5`), never `Never` and never writes a latch before unlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn envelope_without_latch_starts_locked_per_paragraph_48() {
    let home = Home::new();
    create_real_vault(&home.data(), false);
    plant_encrypted_core_stores(&home.data());
    let latch_dir = keeper_paths::protection::latch_folder(&home.data()).unwrap();
    std::fs::remove_dir_all(&latch_dir).unwrap();

    assert_closed_daemon(&home, &["--service"], STATE_LOCKED, 5, true).await;
    assert!(
        !latch_dir.exists(),
        "locked start must not create a missing latch directory"
    );
}

/// Vault format §48 row 6: `envelope.seq > latch.seq` (crash between writing
/// envelope and advancing latch) -> `Locked` (exit `5`), zero writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn envelope_ahead_of_latch_starts_locked_per_paragraph_48() {
    let home = Home::new();
    let (_seq1_env, seq1_latch) = create_real_vault(&home.data(), true);
    plant_encrypted_core_stores(&home.data());
    let latch_file = keeper_paths::protection::latch_folder(&home.data())
        .unwrap()
        .join("latch");
    // Keep envelope at seq 2, roll latch back to seq 1 of the same root.
    std::fs::write(&latch_file, &seq1_latch).unwrap();

    assert_closed_daemon(&home, &["--service"], STATE_LOCKED, 5, true).await;
}

/// Vault format §48 row 3 & INV-6: envelope absent, latch present -> `Recovery`
/// (exit `6`), never silently plain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_envelope_with_latch_starts_in_recovery() {
    let home = Home::new();
    create_real_vault(&home.data(), false);
    plant_encrypted_core_stores(&home.data());
    std::fs::remove_dir_all(keeper_paths::protection::envelope_folder(&home.data())).unwrap();

    assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
}

/// Vault format §48 row 2 & INV-6: neither envelope nor latch present, but
/// core database is encrypted -> `Recovery` (exit `6`), never plain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_envelope_and_latch_with_encrypted_db_starts_in_recovery() {
    let home = Home::new();
    plant_encrypted_core_stores(&home.data());

    assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
}

/// Vault format §48 row 5 & INV-6: `envelope.seq < latch.seq` (envelope rolled
/// back behind latch) -> `Recovery` (exit `6`), zero bytes changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn envelope_older_than_latch_starts_in_recovery() {
    let home = Home::new();
    let (seq1_env, _seq1_latch) = create_real_vault(&home.data(), true);
    plant_encrypted_core_stores(&home.data());
    let env_file = keeper_paths::protection::envelope_folder(&home.data()).join("envelope");
    // Keep latch at seq 2, roll envelope back to seq 1.
    std::fs::write(&env_file, &seq1_env).unwrap();

    assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
}

/// Vault format §73 & §75 & INV-6: corrupt latch, unknown-version latch, and
/// foreign-installation latch each start in `Recovery` (exit `6`), untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_unknown_version_or_foreign_latch_starts_in_recovery() {
    // 1. Corrupt / truncated v1 latch (FormatError::Malformed).
    {
        let home = Home::new();
        create_real_vault(&home.data(), false);
        plant_encrypted_core_stores(&home.data());
        let latch_file = keeper_paths::protection::latch_folder(&home.data())
            .unwrap()
            .join("latch");
        std::fs::write(&latch_file, b"KLAT\x01truncated").unwrap();
        let lines = assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
        assert!(
            names_file(&lines, "latch"),
            "corrupt latch diagnostics should name latch (M2): {lines:?}"
        );
    }

    // 2. Unknown format version in latch (§73).
    {
        let home = Home::new();
        create_real_vault(&home.data(), false);
        plant_encrypted_core_stores(&home.data());
        let latch_file = keeper_paths::protection::latch_folder(&home.data())
            .unwrap()
            .join("latch");
        let mut bytes = std::fs::read(&latch_file).unwrap();
        bytes[4] = 99;
        std::fs::write(&latch_file, &bytes).unwrap();
        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
    }

    // 3. Latch from a different installation/root.
    {
        let foreign = Home::new();
        let (_f_env, foreign_latch) = create_real_vault(&foreign.data(), false);

        let home = Home::new();
        create_real_vault(&home.data(), false);
        plant_encrypted_core_stores(&home.data());
        let latch_file = keeper_paths::protection::latch_folder(&home.data())
            .unwrap()
            .join("latch");
        std::fs::write(&latch_file, &foreign_latch).unwrap();
        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
    }
}

/// Vault format §73 & INV-6: corrupt envelope or unknown-version envelope
/// starts in `Recovery` (exit `6`), untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_or_unknown_version_envelope_starts_in_recovery() {
    // 1. Corrupt / truncated v1 envelope (FormatError::Malformed).
    {
        let home = Home::new();
        create_real_vault(&home.data(), false);
        plant_encrypted_core_stores(&home.data());
        let env_file = keeper_paths::protection::envelope_folder(&home.data()).join("envelope");
        std::fs::write(&env_file, b"KENV\x01truncated").unwrap();
        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
    }

    // 2. Unknown format version in envelope (§73).
    {
        let home = Home::new();
        create_real_vault(&home.data(), false);
        plant_encrypted_core_stores(&home.data());
        let env_file = keeper_paths::protection::envelope_folder(&home.data()).join("envelope");
        let mut bytes = std::fs::read(&env_file).unwrap();
        bytes[4] = 99;
        std::fs::write(&env_file, &bytes).unwrap();
        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
    }
}

/// INV-6 / Q4: `<data_dir>` deleted while sibling `<data_dir>.latch` survives:
/// neither `keeperd` nor `keeper-cli` creates `<data_dir>` or `.keeper-cli`.
#[test]
fn missing_data_dir_with_surviving_latch_refuses_without_creating_anything() {
    let home = Home::new();
    create_real_vault(&home.data(), false);
    std::fs::remove_dir_all(home.data()).unwrap();
    assert!(!home.data().exists());

    // `keeperd` refuses without recreating `<data_dir>`.
    let mut daemon = Keeperd::spawn(&home, &["--service"], None);
    let status = daemon.exit(Duration::from_secs(15));
    assert!(!status.success(), "keeperd must refuse missing data dir");
    assert!(
        !home.data().exists(),
        "keeperd must not create missing data dir when latch survives"
    );

    // `keeper-cli` against default app dir exits 6 without creating `<data_dir>`.
    let (code, doc, raw) = home.cli_json(&["app", "version"]);
    assert_eq!(code, Some(6), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert!(
        !home.data().exists(),
        "keeper-cli must not create missing default data dir"
    );

    // `keeper-cli --state <missing>` exits 6 without creating `<missing>`.
    let custom_state = home.root.path().join("custom-state");
    std::fs::create_dir_all(&custom_state).unwrap();
    create_real_vault(&custom_state, false);
    std::fs::remove_dir_all(&custom_state).unwrap();
    let custom_str = custom_state.to_str().unwrap();

    let (code, doc, raw) = home.cli_json(&["--state", custom_str, "app", "version"]);
    assert_eq!(code, Some(6), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert!(
        !custom_state.exists(),
        "keeper-cli must not create missing --state dir"
    );
}

/// E02-REQ-17: without a running `keeperd`, `keeper-cli` refuses protected
/// directories (default dir, `--state`, `serve`, and `accounts domains`) with
/// exit `5` (`locked`) or `6` (`recovery`), creating no `.keeper-cli`.
#[test]
fn cli_without_daemon_refuses_protected_dirs_with_5_and_6() {
    // 1. Default app dir (locked -> 5, recovery -> 6).
    let home = Home::new();
    create_real_vault(&home.data(), false);
    let (code, doc, raw) = home.cli_json(&["app", "version"]);
    assert_eq!(code, Some(5), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_LOCKED), "{raw}");
    assert_eq!(doc["retryable"], json!(true), "{raw}");

    std::fs::remove_dir_all(keeper_paths::protection::envelope_folder(&home.data())).unwrap();
    let (code, doc, raw) = home.cli_json(&["app", "version"]);
    assert_eq!(code, Some(6), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert_eq!(doc["retryable"], json!(false), "{raw}");

    // 2. Explicit `--state` (locked -> 5, recovery -> 6), including `serve` and `accounts domains`.
    let state = home.root.path().join("cli-state");
    std::fs::create_dir_all(&state).unwrap();
    create_real_vault(&state, false);
    let state_str = state.to_str().unwrap();

    let (code, doc, raw) = home.cli_json(&["--state", state_str, "app", "version"]);
    assert_eq!(code, Some(5), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_LOCKED), "{raw}");
    assert!(!state.join(".keeper-cli").exists());

    let (code, doc, raw) = home.cli_json(&[
        "serve",
        "--state",
        state_str,
        "--url",
        "https://hq.example.org",
        "--database",
        "own",
        "--actor",
        "ana",
        "--client",
        "dev1",
    ]);
    assert_eq!(code, Some(5), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_LOCKED), "{raw}");
    assert!(!state.join(".keeper-cli").exists());

    let (code, doc, raw) = home.cli_json(&[
        "accounts",
        "domains",
        "--data-dir",
        state_str,
        "--url",
        "https://hq.example.org",
    ]);
    assert_eq!(code, Some(5), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_LOCKED), "{raw}");

    std::fs::remove_dir_all(keeper_paths::protection::envelope_folder(&state)).unwrap();
    let (code, doc, raw) = home.cli_json(&["--state", state_str, "app", "version"]);
    assert_eq!(code, Some(6), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert!(!state.join(".keeper-cli").exists());
}

/// Story 2.5 seam: `LockedHeadless::start_with_open_window` lets Story 2.5
/// handle `open_window` (e.g. launching the unlock window) while keeping every
/// operation closed with `"locked"`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locked_headless_open_window_seam_for_story_2_5() {
    let home = Home::new();
    let lock = Arc::new(DataLock::acquire(&home.data(), "seam-test").unwrap());
    let seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_cb = Arc::clone(&seen);

    let headless = LockedHeadless::start_with_open_window(
        lock,
        LockedState::Locked,
        Some(Arc::new(move |link: Option<String>| {
            let seen_cb = Arc::clone(&seen_cb);
            Box::pin(async move {
                seen_cb.lock().unwrap().push(link);
                Ok(json!({"window": "started"}))
            })
        })),
    )
    .unwrap();

    let client = Client::connect(&home.data(), "seam-client").await.unwrap();
    assert_eq!(client.server_hello().state.as_deref(), Some(STATE_LOCKED));

    let opened = client
        .open_window(Some("keeper://view/unlock".into()))
        .await
        .unwrap();
    assert_eq!(opened, json!({"window": "started"}));
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Some("keeper://view/unlock".to_owned())]
    );

    let err = client
        .call("app.version", json!({}), CallOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.code, Code::Unavailable);
    assert_eq!(err.reason.as_deref(), Some(STATE_LOCKED));

    drop(client);
    let stopped = headless.stop_reporting().await;
    assert!(!stopped.lock_kept);
}

/// INV-2: without protection (no envelope, no latch, plain database), `keeperd`
/// starts unchanged (`STATUS=launcher`) and creates no protection files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unprotected_start_is_unchanged_inv_2() {
    let home = Home::new();
    let conn = rusqlite::Connection::open(home.data().join("keeper.db")).unwrap();
    conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
        .unwrap();
    conn.execute(
        "INSERT INTO settings(key, value) VALUES ('daemon.mode', 'daemon')",
        [],
    )
    .unwrap();
    drop(conn);

    #[cfg(target_os = "linux")]
    let notify = NotifyListener::bind(home.root.path());
    #[cfg(target_os = "linux")]
    let notify_path = Some(notify.path.as_path());
    #[cfg(not(target_os = "linux"))]
    let notify_path: Option<&Path> = None;

    let mut daemon = Keeperd::wait_ready(&home, &[], notify_path);
    #[cfg(target_os = "linux")]
    assert!(
        until(Duration::from_secs(5), || notify
            .messages()
            .iter()
            .any(|m| m == "READY=1\nSTATUS=launcher")),
        "expected READY=1 STATUS=launcher, got {:?}",
        notify.messages()
    );

    let client = Client::connect(&home.data(), "plain-test").await.unwrap();
    assert_eq!(client.server_hello().state.as_deref(), Some("launcher"));
    drop(client);

    let status = daemon.terminate();
    assert_eq!(status.code(), Some(0), "{:?}", daemon.lines());
    assert!(!keeper_paths::protection::envelope_folder(&home.data()).exists());
    assert!(!keeper_paths::protection::latch_folder(&home.data())
        .unwrap()
        .exists());
}

/// A sudden stop may leave a store whose first page never reached the disk. Beside a plain `keeper.db`
/// it is damaged and not encrypted: `keeperd` starts as ever, and leaves the file as it is. The store
/// of the panels is opened at every start and has a test of its own (`keeperd.rs`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_store_beside_a_plain_core_stops_no_start() {
    let stores = [
        "archive.db",
        "sync.db",
        "hq/servers/s/d/ana.sqlite",
        "hq/servers/s/d/ana.search",
    ];
    for store in stores {
        let home = Home::new();
        let conn = rusqlite::Connection::open(home.data().join("keeper.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings(key, value) VALUES ('daemon.mode', 'daemon');",
        )
        .unwrap();
        drop(conn);
        let damaged = home.data().join(store);
        std::fs::create_dir_all(damaged.parent().unwrap()).unwrap();
        std::fs::write(&damaged, [0_u8; 8192]).unwrap();

        let mut daemon = Keeperd::wait_ready(&home, &[], None);
        let client = Client::connect(&home.data(), "plain-test").await.unwrap();
        let state = client.server_hello().state.clone();
        assert_eq!(state.as_deref(), Some("launcher"), "beside {store}");
        drop(client);
        let status = daemon.terminate();
        assert_eq!(status.code(), Some(0), "{store}: {:?}", daemon.lines());
        assert_eq!(std::fs::read(&damaged).unwrap(), [0_u8; 8192], "{store}");
    }
}

/// B1: a standalone `--state` directory holding ONLY an encrypted `wire/state.db`
/// (no envelope, no latch, no `keeper.db`, no `hq/`) enters `recovery` (exit 6),
/// leaves bytes untouched, and never writes `.keeper-cli` or `keeper.lock`.
#[test]
fn cli_standalone_state_with_only_encrypted_wire_state_db_refuses_recovery_6() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = Home::new();
    let state = home.root.path().join("only-wire-state");
    let wire = state.join("wire");
    std::fs::create_dir_all(&wire).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&wire, std::fs::Permissions::from_mode(0o700)).unwrap();
    let state_db = wire.join("state.db");
    std::fs::write(&state_db, [0x5a_u8; 8192]).unwrap();
    let before = file_digests(&[&state]);
    let state_str = state.to_str().unwrap();

    for argv in [
        vec!["--state", state_str, "app", "version"],
        vec![
            "serve",
            "--state",
            state_str,
            "--url",
            "https://hq.example.org",
            "--database",
            "own",
            "--actor",
            "ana",
            "--client",
            "dev1",
        ],
    ] {
        let (code, doc, raw) = home.cli_json(&argv);
        assert_eq!(code, Some(6), "{argv:?}: {raw}");
        assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{argv:?}: {raw}");
        assert_eq!(doc["retryable"], json!(false), "{argv:?}: {raw}");
        assert!(!state.join(".keeper-cli").exists(), "{argv:?}");
        assert!(!state.join("keeper.lock").exists(), "{argv:?}");
    }
    assert_eq!(file_digests(&[&state]), before);
}

/// B2: partial restore where envelope, latch, and `CORE` (`keeper.db`,
/// `wire/state.db`) are all missing, but a non-core encrypted store survives
/// (`a2ui/a2ui.db`, `archive.db`, Syncular replica, or `.kseal`) -> `Recovery`
/// (exit `6`), zero DB opens, zero new DB files (`wire/state.db` not created).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_restore_with_non_core_encrypted_stores_starts_in_recovery() {
    let cases: &[(&str, &[u8])] = &[
        ("a2ui/a2ui.db", &[0x5a; 8192]),
        ("archive.db", &[0x5a; 8192]),
        ("hq/servers/s/d/ana.sqlite", &[0x5a; 8192]),
        ("hq/servers/s/cache/ana.sqlite", &[0x5a; 8192]),
        ("hq/servers/s/window/ana.sqlite", &[0x5a; 8192]),
        (
            "hq/servers/s/d/drive.files/live-drafts/x.kseal",
            b"KSEA\x01draft-payload",
        ),
        (
            "hq/servers/s/d/drive.files/plans/x.kseal",
            b"KSEA\x01plan-payload",
        ),
        ("companion/told.kseal", b"KSEA\x01encrypted-payload"),
    ];
    for (rel, bytes) in cases {
        let home = Home::new();
        let target = home.data().join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, bytes).unwrap();

        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
        assert!(
            !home.data().join("wire/state.db").exists(),
            "case {rel}: wire/state.db must not be created"
        );
        assert!(
            !home.data().join("keeper.db").exists(),
            "case {rel}: keeper.db must not be created"
        );
    }
}

/// B3: `keeperd --keep-key`, `keeper-cli workflows run`, and `keeper-cli rooms
/// bridge` all refuse a missing state/data directory with a surviving `.latch`
/// without recreating the directory, preserving exit `6` + `"reason": "recovery"`.
#[test]
fn keep_key_workflows_and_rooms_bridge_refuse_missing_dir_with_surviving_latch() {
    let home = Home::new();
    let missing = home.root.path().join("deleted-root");
    std::fs::create_dir_all(&missing).unwrap();
    create_real_vault(&missing, false);
    std::fs::remove_dir_all(&missing).unwrap();
    assert!(!missing.exists());

    // 1. `keeperd --keep-key` (Linux only).
    #[cfg(target_os = "linux")]
    {
        let out = Command::new(env!("CARGO_BIN_EXE_keeperd"))
            .args(["--keep-key", "--data-dir"])
            .arg(&missing)
            .env_clear()
            .env("HOME", home.root.path())
            .env("XDG_DATA_HOME", home.root.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .expect("keeperd --keep-key runs");
        assert!(
            !out.status.success(),
            "--keep-key must refuse missing dir with latch: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !missing.exists(),
            "--keep-key must not recreate missing dir"
        );
    }

    let missing_str = missing.to_str().unwrap();
    let dummy_cfg = home.root.path().join("dummy.toml");
    std::fs::write(&dummy_cfg, "version = 1\n").unwrap();
    let cfg_str = dummy_cfg.to_str().unwrap();

    // 2. `keeper-cli workflows run`
    let (code, doc, raw) = home.cli_json(&[
        "workflows",
        "run",
        "--config",
        cfg_str,
        "--state",
        missing_str,
    ]);
    assert_eq!(code, Some(6), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert!(
        !missing.exists(),
        "workflows run must not recreate missing dir"
    );

    // 3. `keeper-cli rooms bridge`
    let (code, doc, raw) = home.cli_json(&[
        "rooms",
        "bridge",
        "--config",
        cfg_str,
        "--state",
        missing_str,
    ]);
    assert_eq!(code, Some(6), "{raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert!(
        !missing.exists(),
        "rooms bridge must not recreate missing dir"
    );
}

/// I1: every CLI adapter family (`debug app-start`, `files mirror`, `connections`,
/// `transcripts`, `workflows`, `rooms bridge`, `context-review`, `mcp`, `mcp --context`)
/// preserves exit codes `5` (`locked`) and `6` (`recovery`) and `"reason"`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_cli_adapters_preserve_exit_5_and_6_and_reason() {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;

    let home = Home::new();
    let tok = home.root.path().join("tok");
    std::fs::write(&tok, "secret-token\n").unwrap();
    std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tok_str = tok.to_str().unwrap();

    let cfg = home.root.path().join("runner.toml");
    std::fs::write(&cfg, "version = 1\n").unwrap();
    let cfg_str = cfg.to_str().unwrap();

    let mirror_to = home.root.path().join("mirror-to");
    std::fs::create_dir_all(&mirror_to).unwrap();
    let mirror_list = home.root.path().join("changes.json");
    std::fs::write(&mirror_list, "[]").unwrap();
    let mirror_beside = home.root.path().join("beside");
    std::fs::create_dir_all(&mirror_beside).unwrap();

    let state = home.root.path().join("adapter-state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    create_real_vault(&state, false);
    let state_str = state.to_str().unwrap();

    for (phase, expected_exit, expected_reason) in [
        ("locked", 5_i32, STATE_LOCKED),
        ("recovery", 6_i32, STATE_RECOVERY),
    ] {
        if phase == "recovery" {
            std::fs::remove_dir_all(keeper_paths::protection::envelope_folder(&state)).unwrap();
        }

        // 1. debug app-start
        let (code, doc, raw) = home.cli_json(&[
            "debug",
            "app-start",
            "--data",
            state_str,
            "--database",
            "own",
        ]);
        assert_eq!(code, Some(expected_exit), "app-start {phase}: {raw}");
        assert_eq!(
            doc["reason"],
            json!(expected_reason),
            "app-start {phase}: {raw}"
        );

        // 2. files mirror
        let (code, doc, raw) = home.cli_json(&[
            "files",
            "--state",
            state_str,
            "--url",
            "https://hq.example.org",
            "--database",
            "own",
            "--actor",
            "ana",
            "--client",
            "dev1",
            "--token-file",
            tok_str,
            "mirror",
            "--drive",
            "own",
            "--to",
            mirror_to.to_str().unwrap(),
            "--list",
            mirror_list.to_str().unwrap(),
            "--beside",
            mirror_beside.to_str().unwrap(),
        ]);
        assert_eq!(code, Some(expected_exit), "files mirror {phase}: {raw}");
        assert_eq!(
            doc["reason"],
            json!(expected_reason),
            "files mirror {phase}: {raw}"
        );

        // 3. connections ls
        let (code, doc, raw) = home.cli_json(&[
            "connections",
            "--state",
            state_str,
            "--token-file",
            tok_str,
            "--url",
            "https://hq.example.org",
            "--database",
            "own",
            "--actor",
            "ana",
            "--client",
            "dev1",
            "ls",
        ]);
        assert_eq!(code, Some(expected_exit), "connections {phase}: {raw}");
        assert_eq!(
            doc["reason"],
            json!(expected_reason),
            "connections {phase}: {raw}"
        );

        // 4. transcripts next
        let (code, doc, raw) = home.cli_json(&[
            "transcripts",
            "--state",
            state_str,
            "--token-file",
            tok_str,
            "--url",
            "https://hq.example.org",
            "--database",
            "own",
            "--actor",
            "ana",
            "--client",
            "dev1",
            "next",
            "--folder",
            "inbox",
            "--to",
            mirror_to.to_str().unwrap(),
        ]);
        assert_eq!(code, Some(expected_exit), "transcripts {phase}: {raw}");
        assert_eq!(
            doc["reason"],
            json!(expected_reason),
            "transcripts {phase}: {raw}"
        );

        // 5. workflows run
        let (code, doc, raw) = home.cli_json(&[
            "workflows",
            "run",
            "--config",
            cfg_str,
            "--state",
            state_str,
        ]);
        assert_eq!(code, Some(expected_exit), "workflows {phase}: {raw}");
        assert_eq!(
            doc["reason"],
            json!(expected_reason),
            "workflows {phase}: {raw}"
        );

        // 6. rooms bridge
        let (code, doc, raw) =
            home.cli_json(&["rooms", "bridge", "--config", cfg_str, "--state", state_str]);
        assert_eq!(code, Some(expected_exit), "rooms bridge {phase}: {raw}");
        assert_eq!(
            doc["reason"],
            json!(expected_reason),
            "rooms bridge {phase}: {raw}"
        );

        // 7. mcp & mcp --context (never silently fall back to exit 0).
        for mcp_args in [
            vec!["mcp", "--state", state_str],
            vec!["mcp", "--context", "--state", state_str],
        ] {
            let out = Command::new(keeper_cli())
                .args(&mcp_args)
                .env_clear()
                .env("HOME", home.root.path())
                .env("XDG_DATA_HOME", home.root.path())
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .stdin(Stdio::null())
                .output()
                .expect("keeper-cli mcp runs");
            assert_eq!(
                out.status.code(),
                Some(expected_exit),
                "{mcp_args:?} {phase}: stderr={}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                out.stdout.is_empty(),
                "{mcp_args:?} must not pollute stdout stream"
            );
        }
    }

    // 8. context-review against running locked and recovery daemon (plus offline).
    create_real_vault(&home.data(), false);
    plant_encrypted_core_stores(&home.data());
    for (phase, expected_exit, expected_reason) in [
        ("locked-live", 5_i32, STATE_LOCKED),
        ("recovery-live", 6_i32, STATE_RECOVERY),
    ] {
        if phase == "recovery-live" {
            let env_file = keeper_paths::protection::envelope_folder(&home.data()).join("envelope");
            std::fs::write(&env_file, b"KENV\x01truncated").unwrap();
        }
        let mut daemon = Keeperd::wait_ready(&home, &["--service"], None);
        let mut child = Command::new(keeper_cli())
            .args(["context-review", "pending"])
            .env_clear()
            .env("HOME", home.root.path())
            .env("XDG_DATA_HOME", home.root.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("context-review spawns");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"execution_id":"exec-1"}"#)
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        assert_eq!(
            out.status.code(),
            Some(expected_exit),
            "context-review {phase}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(doc["reason"], json!(expected_reason), "{doc}");
        assert_eq!(daemon.terminate().code(), Some(0));
    }
}

/// I2: `accounts domains --data-dir` stays `vault-free` offline (exit `5` when
/// an envelope file stands by name), and reports the authoritative daemon status
/// (`6` `recovery`) when `keeperd` is listening on a corrupt or rolled-back vault.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accounts_domains_uses_authoritative_daemon_status_for_corrupt_or_rolled_back_envelope() {
    let home = Home::new();
    let (seq1_env, _seq1_latch) = create_real_vault(&home.data(), true);
    plant_encrypted_core_stores(&home.data());
    let env_file = keeper_paths::protection::envelope_folder(&home.data()).join("envelope");
    std::fs::write(&env_file, &seq1_env).unwrap(); // envelope.seq = 1 < latch.seq = 2
    let data_str = home.data().to_str().unwrap().to_owned();

    // Offline (no daemon running): vault-free CLI sees envelope filename -> exit 5.
    let (code, doc, raw) = home.cli_json(&[
        "accounts",
        "domains",
        "--data-dir",
        &data_str,
        "--url",
        "https://hq.example.org",
    ]);
    assert_eq!(code, Some(5), "offline accounts domains: {raw}");
    assert_eq!(doc["reason"], json!(STATE_LOCKED), "{raw}");

    // Online (`keeperd` running): daemon validates with `keeper-vault` -> exit 6 (`recovery`).
    let mut daemon = Keeperd::wait_ready(&home, &["--service"], None);
    let (code, doc, raw) = home.cli_json(&[
        "accounts",
        "domains",
        "--data-dir",
        &data_str,
        "--url",
        "https://hq.example.org",
    ]);
    assert_eq!(code, Some(6), "online accounts domains: {raw}");
    assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
    assert_eq!(daemon.terminate().code(), Some(0));

    // I2 / INV-2: an unprotected offline directory whose path exceeds Unix
    // `sun_path` (104/108 bytes) still succeeds for `accounts domains` instead
    // of failing with exit 3 (`path_too_long`).
    let long_dir = home
        .root
        .path()
        .join("segment-aaaaaaaaaaaaaaaaaaaa")
        .join("segment-bbbbbbbbbbbbbbbbbbbb")
        .join("segment-cccccccccccccccccccc")
        .join("segment-dddddddddddddddddddd")
        .join("segment-eeeeeeeeeeeeeeeeeeee");
    assert!(
        keeper_wire_api::socket_path(&long_dir).as_os_str().len() > 110,
        "test path must exceed Unix sun_path"
    );
    let server = keeper_ports::server::ServerUrl::parse("https://hq.example.org")
        .unwrap()
        .unwrap();
    let domains_file = keeper_hq_client::databases::domains_file(&long_dir, &server);
    std::fs::create_dir_all(domains_file.parent().unwrap()).unwrap();
    std::fs::write(
        &domains_file,
        json!({
            "state": "current",
            "readAtMs": 1,
            "left": [],
            "domains": [{"name": "own", "displayName": "own", "kind": "personal", "members": null}]
        })
        .to_string(),
    )
    .unwrap();
    let long_str = long_dir.to_str().unwrap();
    let (code, doc, raw) = home.cli_json(&[
        "accounts",
        "domains",
        "--data-dir",
        long_str,
        "--url",
        "https://hq.example.org",
    ]);
    assert_eq!(code, Some(0), "long-path offline accounts domains: {raw}");
    assert_eq!(doc["state"], json!("current"), "{raw}");
}

/// M3: edge cases — `.new`-only stays `Never`, `.previous`-only is `Recovery`,
/// unreadable (`000`) envelope/DB is `Recovery`, and missing `wire/` still
/// serves locked without creating `wire/state.db`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edge_cases_new_only_previous_only_unreadable_and_missing_wire_dir() {
    use std::os::unix::fs::PermissionsExt as _;

    // 1. `.new`-only in protection/ and .latch/ -> Never (starts plain launcher).
    {
        let home = Home::new();
        let conn = rusqlite::Connection::open(home.data().join("keeper.db")).unwrap();
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('daemon.mode', 'daemon')",
            [],
        )
        .unwrap();
        drop(conn);
        let env_dir = keeper_paths::protection::envelope_folder(&home.data());
        let latch_dir = keeper_paths::protection::latch_folder(&home.data()).unwrap();
        std::fs::create_dir_all(&env_dir).unwrap();
        std::fs::create_dir_all(&latch_dir).unwrap();
        std::fs::write(env_dir.join("envelope.new"), b"partial").unwrap();
        std::fs::write(latch_dir.join("latch.new"), b"partial").unwrap();

        let mut daemon = Keeperd::wait_ready(&home, &[], None);
        let client = Client::connect(&home.data(), "new-only-test")
            .await
            .unwrap();
        assert_eq!(client.server_hello().state.as_deref(), Some("launcher"));
        drop(client);
        assert_eq!(daemon.terminate().code(), Some(0));
    }

    // 2. `.previous`-only (envelope.previous alone, and latch.previous alone) -> Recovery.
    for (in_latch, name) in [(false, "envelope.previous"), (true, "latch.previous")] {
        let home = Home::new();
        let dir = if in_latch {
            keeper_paths::protection::latch_folder(&home.data()).unwrap()
        } else {
            keeper_paths::protection::envelope_folder(&home.data())
        };
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), b"KENV").unwrap();
        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
    }

    // 3. Unreadable (`000`) envelope or latch file -> Recovery with safe
    //    `file="envelope"` / `file="latch"` diagnostic (M2, restored on cleanup).
    for (is_latch, expected_file) in [(false, "envelope"), (true, "latch")] {
        let home = Home::new();
        create_real_vault(&home.data(), false);
        plant_encrypted_core_stores(&home.data());
        let target_file = if is_latch {
            keeper_paths::protection::latch_folder(&home.data())
                .unwrap()
                .join("latch")
        } else {
            keeper_paths::protection::envelope_folder(&home.data()).join("envelope")
        };
        std::fs::set_permissions(&target_file, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Only run when the test process cannot read 000 files (non-root).
        if std::fs::read(&target_file).is_err() {
            let mut daemon = Keeperd::wait_ready(&home, &["--service"], None);
            let client = Client::connect(&home.data(), "unreadable-test")
                .await
                .unwrap();
            assert_eq!(client.server_hello().state.as_deref(), Some(STATE_RECOVERY));
            drop(client);
            let (code, doc, raw) = home.cli_json(&["app", "version"]);
            assert_eq!(code, Some(6), "{raw}");
            assert_eq!(doc["reason"], json!(STATE_RECOVERY), "{raw}");
            let lines = daemon.lines();
            assert_eq!(daemon.terminate().code(), Some(0));
            assert!(
                names_file(&lines, expected_file),
                "unreadable {expected_file} diagnostic must name {expected_file} (M2): {lines:?}"
            );
        }
        std::fs::set_permissions(&target_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    // 4. Missing `wire/` directory on a protected data dir -> locked, binds wire.sock,
    //    creates zero databases (no wire/state.db).
    {
        let home = Home::new();
        create_real_vault(&home.data(), false);
        assert!(!home.data().join("wire").exists());
        assert_closed_daemon(&home, &["--service"], STATE_LOCKED, 5, true).await;
        assert!(!home.data().join("wire/state.db").exists());
    }
}

/// I7: under `native-kce`, `keeperd --check-context-pairing` checks protection
/// BEFORE calling `get_prompting`, refusing on a protected directory even when
/// a credential exists in `KEEPER_TEST_SECRETS`.
#[cfg(feature = "native-kce")]
#[test]
fn native_kce_check_context_pairing_refuses_when_protected() {
    let home = Home::new();
    let url = "https://hq.example.org";
    let secrets = home.root.path().join("secrets.json");
    std::fs::write(
        &secrets,
        json!({
            format!("agents-server/{url}"):
                json!({"token": "keeper-test", "actorId": "ana", "clientId": "dev1", "name": "x"})
                    .to_string()
        })
        .to_string(),
    )
    .unwrap();

    // Unprotected control: finds the credential and exits 0.
    let plain = Command::new(env!("CARGO_BIN_EXE_keeperd"))
        .args(["--check-context-pairing", url])
        .env_clear()
        .env("HOME", home.root.path())
        .env("XDG_DATA_HOME", home.root.path())
        .env("KEEPER_TEST_SECRETS", &secrets)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .output()
        .expect("keeperd runs");
    assert_eq!(plain.status.code(), Some(0), "{plain:?}");

    // Protected directory: refuses BEFORE reading credentials (exit 3, never 0).
    create_real_vault(&home.data(), false);
    let closed = Command::new(env!("CARGO_BIN_EXE_keeperd"))
        .args(["--check-context-pairing", url])
        .env_clear()
        .env("HOME", home.root.path())
        .env("XDG_DATA_HOME", home.root.path())
        .env("KEEPER_TEST_SECRETS", &secrets)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .output()
        .expect("keeperd runs");
    assert_eq!(closed.status.code(), Some(3), "{closed:?}");
}
