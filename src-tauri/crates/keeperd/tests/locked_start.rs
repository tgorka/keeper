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
        let daemon = Self::spawn(home, extra_args, notify);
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
        let ok = Command::new("kill")
            .arg("-TERM")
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
/// contract on the wire and via `keeper-cli`, opens zero stores, and leaves
/// pre-existing files bit-identical after SIGTERM.
async fn assert_closed_daemon(
    home: &Home,
    extra_args: &[&str],
    expected_state: &str,
    expected_exit: i32,
    expected_retryable: bool,
) {
    let latch_dir = keeper_paths::protection::latch_folder(&home.data()).unwrap();
    let before = file_digests(&[&home.data(), &latch_dir]);

    #[cfg(target_os = "linux")]
    let notify = NotifyListener::bind(home.root.path());
    #[cfg(target_os = "linux")]
    let notify_path = Some(notify.path.as_path());
    #[cfg(not(target_os = "linux"))]
    let notify_path: Option<&Path> = None;

    let mut daemon = Keeperd::wait_ready(home, extra_args, notify_path);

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

    // `--help` still works cleanly even while locked/recovery.
    let (code, stdout, stderr) = home.cli_raw(&["--help"]);
    assert_eq!(code, Some(0), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("keeper-cli"), "{stdout}");

    // SIGTERM stops cleanly, sends STOPPING=1, unlinks socket, releases lock.
    let status = daemon.terminate();
    assert_eq!(status.code(), Some(0), "{:?}", daemon.lines());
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
}

/// E02-REQ-14, E02-REQ-15, E02-REQ-16, E02-REQ-17: healthy protected data
/// directory starts locked (`--service` and plain), opens zero stores, makes
/// zero network calls, and `keeper-cli` exits `5` (`locked`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protected_start_is_locked_with_zero_stores_zero_network_and_cli_exit_5() {
    let home = Home::new();
    let trap = NetworkTrap::start();
    // Point settings layer at the local TCP trap to prove zero egress.
    let keeper_cfg = home.root.path().join(".keeper");
    std::fs::create_dir_all(&keeper_cfg).unwrap();
    std::fs::write(
        keeper_cfg.join("keeper.toml"),
        format!(
            "[agents]\nserver_url = \"http://127.0.0.1:{}\"\n",
            trap.port
        ),
    )
    .unwrap();

    create_real_vault(&home.data(), false);
    plant_encrypted_core_stores(&home.data());

    assert_closed_daemon(&home, &[], STATE_LOCKED, 5, true).await;
    assert_closed_daemon(&home, &["--service"], STATE_LOCKED, 5, true).await;
    assert_eq!(
        trap.hits(),
        0,
        "locked keeperd must make zero network connections"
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
        assert_closed_daemon(&home, &["--service"], STATE_RECOVERY, 6, false).await;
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
