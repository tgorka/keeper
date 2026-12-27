//! Story 2.5 ("The owner opens keeper with the key from 1Password or paper"):
//! `E02-REQ-23`, `E02-REQ-24`, `E02-REQ-25`, `E02-REQ-26`, `INV-2`, `INV-3`,
//! `INV-6`, `INV-7`, `AD-12`, `AD-13`, `AD-17`.
//!
//! Two test tiers against the real binaries on a private `dbus-daemon`:
//! - **Headless real-binary tests** (always run): exercise real `keeperd`, real
//!   `keeperd --keep-key`, real `keeper-cli`, real SQLCipher databases
//!   (`keeper-keyed` `Core::MustBeThere`), real `WindowKeysBundle` pipe framing,
//!   real `UnlockHost` `SCM_RIGHTS` control socket, atomic rollback on store
//!   damage, Screen 07 probe-only retry, `starts_locked = true` default,
//!   `keeperd` restart preserving `K`, `keeper-key` death relocking `keeperd`,
//!   `PR_SET_DUMPABLE = 0` / `RLIMIT_CORE = 0`, and `Never`-mode hygiene.
//! - **Real-window WebKitGTK tests** (run when `KEEPER_SHELL_E2E=1` and
//!   `keeper` is built beside `keeperd` with `--features tauri/custom-protocol`,
//!   under Xvfb): drive the real `keeper` binary in `unlock_mode` and
//!   `Mode::Shell` with `P` (1Password) and `R` (paper recovery), verifying
//!   zero network hits, 0 bytes changed on wrong/misspelt keys, zero persistent
//!   WebKitGTK storage (`incognito(true)`), zero store FDs in `unlock_mode`,
//!   zero secret leakage in disk or logs, `Mode::Shell` opening encrypted DBs,
//!   `starts_locked = true` locking IPC (`window_locked`), and non-dumpable
//!   hardening on both `unlock_mode` and `Mode::Shell`.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::os::fd::{FromRawFd as _, OwnedFd};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream as StdStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_key::{recv_ctrl, send_ctrl, CtrlToUnlock, Handing, UnlockToCtrl, WindowKeysBundle};
use keeper_vault::{Dir, EntryKey, Folders, PersonKey, Platform, Protection, RecoveryKey};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, STATE_LOCKED};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tokio::net::UnixStream;
use zbus::fdo;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

const SOON: Duration = Duration::from_secs(20);
const WINDOW_SOON: Duration = Duration::from_secs(45);

const ENV_INIT_DIR: &str = "KEEPER_UNLOCK_E2E_INIT_DIR";
const ENV_INIT_DB_KEY: &str = "KEEPER_UNLOCK_E2E_DB_KEY";
const ENV_INIT_SERVER_URL: &str = "KEEPER_UNLOCK_E2E_SERVER_URL";

const ENV_PEER_MODE: &str = "KEEPER_UNLOCK_E2E_PEER_MODE";
const ENV_PEER_LOG: &str = "KEEPER_UNLOCK_E2E_PEER_LOG";
const ENV_PEER_DATA: &str = "KEEPER_UNLOCK_E2E_PEER_DATA";
const ENV_PEER_SECRET: &str = "KEEPER_UNLOCK_E2E_PEER_SECRET";
const ENV_PEER_HOLD_FILE: &str = "KEEPER_UNLOCK_E2E_PEER_HOLD";

fn keeper_cli() -> PathBuf {
    if let Some(bin) = std::env::var_os("KEEPER_CLI_BIN") {
        return PathBuf::from(bin);
    }
    let keeperd = PathBuf::from(env!("CARGO_BIN_EXE_keeperd"));
    let sibling = keeperd.with_file_name("keeper-cli");
    if sibling.is_file() {
        return sibling;
    }
    let exe = std::env::current_exe().expect("test binary");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("keeper-cli"))
        .find(|bin| bin.is_file())
        .unwrap_or_else(|| panic!("build keeper-cli first: cargo build -p keeper-cli"))
}

fn real_keeper() -> Option<PathBuf> {
    if std::env::var("KEEPER_SHELL_E2E").as_deref() != Ok("1") {
        return None;
    }
    let keeperd = PathBuf::from(env!("CARGO_BIN_EXE_keeperd"));
    let keeper = keeperd.with_file_name("keeper");
    assert!(
        keeper.is_file(),
        "KEEPER_SHELL_E2E=1 requires the real `keeper` binary beside `keeperd` at {}",
        keeper.display()
    );
    Some(keeper)
}

/// Child helper #1: creates real SQLCipher-encrypted `keeper.db` and `wire/state.db`
/// using the exact `keeper-keyed` `Core::FirstStart` hook.
#[test]
fn init_encrypted_stores_child() {
    let Ok(data_dir) = std::env::var(ENV_INIT_DIR) else {
        return;
    };
    let data = PathBuf::from(data_dir);
    let raw_key = std::env::var(ENV_INIT_DB_KEY).expect("db key");
    let server_url = std::env::var(ENV_INIT_SERVER_URL).ok();

    let untold = keeper_keyed::begin().expect("begin");
    let device = keeper_keyed::Device::new(&data, keeper_daemon::state::CORE);
    let keyed = untold.locked(&device).expect("locked");
    let key = keeper_keyed::Key::raw(raw_key.into()).expect("key");
    keyed
        .unlock(key, keeper_keyed::Core::FirstStart)
        .expect("first start");

    let wire_dir = data.join("wire");
    std::fs::create_dir_all(&wire_dir).unwrap();
    std::fs::set_permissions(&wire_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let conn = rusqlite::Connection::open(data.join("keeper.db")).expect("keeper.db");
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES ('daemon.mode', 'daemon')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES ('wire.enabled', '1')",
        [],
    )
    .unwrap();
    if let Some(url) = server_url {
        conn.execute(
            "INSERT OR REPLACE INTO settings(key, value) VALUES ('agents.server_url', ?1)",
            [url],
        )
        .unwrap();
    }
    drop(conn);

    let state = rusqlite::Connection::open(wire_dir.join("state.db")).expect("state.db");
    state
        .execute_batch("CREATE TABLE IF NOT EXISTS probe(id INTEGER PRIMARY KEY);")
        .unwrap();
    drop(state);
}

/// Child helper #2: stands in for `keeper` in headless `unlock_e2e` tests,
/// exercising the exact `KEEPER_UNLOCK_CTRL_FD` / `KEEPER_UNLOCK_KEY_FD` /
/// `KEEPER_SHELL_FD` / `KEEPER_SHELL_KEY_FD` wire protocols.
#[test]
fn fake_shell_peer_child() {
    let Ok(mode) = std::env::var(ENV_PEER_MODE) else {
        return;
    };
    let log_path = PathBuf::from(std::env::var(ENV_PEER_LOG).expect("log path"));
    let append = |line: &str| {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .unwrap();
        writeln!(f, "{line}").unwrap();
        f.flush().unwrap();
    };

    // Case A: spawned as Mode::Shell (`KEEPER_SHELL_FD`).
    if let Ok(shell_fd_str) = std::env::var("KEEPER_SHELL_FD") {
        let _shell_fd: i32 = shell_fd_str.parse().unwrap();
        match std::env::var("KEEPER_SHELL_KEY_FD") {
            Ok(key_fd_str) => {
                let raw: i32 = key_fd_str.parse().unwrap();
                // SAFETY: `keeperd` inherited this pipe read-end FD across `exec`
                // exclusively for this child and documented it via `KEEPER_SHELL_KEY_FD`;
                // taking ownership once transfers sole responsibility to close it.
                #[allow(unsafe_code)]
                let fd = unsafe { OwnedFd::from_raw_fd(raw) };
                let mut file = std::fs::File::from(fd);
                match WindowKeysBundle::read_from(&mut file) {
                    Ok(bundle) => {
                        append(&format!("shell starts_locked={}", bundle.starts_locked()));
                    }
                    Err(err) => {
                        append(&format!("shell bundle_err={err}"));
                        std::process::exit(2);
                    }
                }
            }
            Err(_) => {
                append("shell no_key_fd");
            }
        }
        return;
    }

    // Case B: spawned as unlock_mode (`KEEPER_UNLOCK_CTRL_FD`).
    let ctrl_raw: i32 = std::env::var("KEEPER_UNLOCK_CTRL_FD")
        .expect("ctrl fd")
        .parse()
        .unwrap();
    // SAFETY: `keeperd` inherited this Unix control socket FD across `exec`
    // exclusively for this child and documented it via `KEEPER_UNLOCK_CTRL_FD`;
    // taking ownership once transfers sole responsibility to close it.
    #[allow(unsafe_code)]
    let ctrl_fd = unsafe { OwnedFd::from_raw_fd(ctrl_raw) };
    let key_fd = std::env::var("KEEPER_UNLOCK_KEY_FD").ok().map(|s| {
        let raw: i32 = s.parse().unwrap();
        // SAFETY: `keeperd` inherited this lent `keeper-key` socket FD across
        // `exec` exclusively for this child and documented it via
        // `KEEPER_UNLOCK_KEY_FD`; taking ownership once transfers sole
        // responsibility to close it.
        #[allow(unsafe_code)]
        unsafe {
            OwnedFd::from_raw_fd(raw)
        }
    });

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let std_ctrl = StdStream::from(ctrl_fd);
        std_ctrl.set_nonblocking(true).unwrap();
        let ctrl = UnixStream::from_std(std_ctrl).unwrap();
        let Some((CtrlToUnlock::State { diag, has_key_line }, _)) =
            recv_ctrl::<CtrlToUnlock>(&ctrl).await.unwrap()
        else {
            append("unlock unexpected_eof");
            return;
        };
        append(&format!("unlock init diag={diag:?} has_key={has_key_line}"));

        let mut active_key_fd = key_fd;
        if mode == "retry_then_unlock" {
            // 1. First retry while service is still down.
            send_ctrl(&ctrl, &UnlockToCtrl::RetryService, None)
                .await
                .unwrap();
            let Some((CtrlToUnlock::State { diag, has_key_line }, fd)) =
                recv_ctrl::<CtrlToUnlock>(&ctrl).await.unwrap()
            else {
                append("unlock retry1_eof");
                return;
            };
            append(&format!(
                "unlock retry1 diag={diag:?} has_key={has_key_line} fd={}",
                fd.is_some()
            ));

            // Wait for parent test to start keeper-key and remove hold file.
            let hold = PathBuf::from(std::env::var(ENV_PEER_HOLD_FILE).unwrap());
            let deadline = Instant::now() + SOON;
            while hold.exists() && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }

            // 2. Second retry after keeper-key is up -> receives fresh SCM_RIGHTS fd.
            send_ctrl(&ctrl, &UnlockToCtrl::RetryService, None)
                .await
                .unwrap();
            let Some((CtrlToUnlock::State { diag, has_key_line }, fd)) =
                recv_ctrl::<CtrlToUnlock>(&ctrl).await.unwrap()
            else {
                append("unlock retry2_eof");
                return;
            };
            append(&format!(
                "unlock retry2 diag={diag:?} has_key={has_key_line} fd={}",
                fd.is_some()
            ));
            active_key_fd = fd;
        }

        let Some(kfd) = active_key_fd else {
            append("unlock no_key_fd");
            return;
        };
        let data_dir = PathBuf::from(std::env::var(ENV_PEER_DATA).unwrap());
        let secret = std::env::var(ENV_PEER_SECRET).unwrap();
        let env_dir = keeper_paths::protection::envelope_folder(&data_dir);
        let latch_dir = keeper_paths::protection::latch_folder(&data_dir).unwrap();
        let prot = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&env_dir).unwrap(),
                latches: Dir::open(&latch_dir).unwrap(),
            },
        );
        let entry = EntryKey::read(&secret).unwrap();
        let root = prot
            .unwrap_read_only(&PersonKey::Entry(&entry))
            .expect("unwrap_read_only");
        let build = option_env!("KEEPER_BUILD_SHA").unwrap_or("dev");
        let mut handing = Handing::over(StdStream::from(kfd), build)
            .await
            .expect("handing over");
        handing.give(root).await.expect("handing give");
        send_ctrl(&ctrl, &UnlockToCtrl::KeyAccepted { attempt_id: 1 }, None)
            .await
            .expect("send KeyAccepted");
        append("unlock gave_root");

        match tokio::time::timeout(SOON, recv_ctrl::<CtrlToUnlock>(&ctrl)).await {
            Ok(Ok(Some((CtrlToUnlock::Opened, _)))) => append("unlock reply=Opened"),
            Ok(Ok(Some((CtrlToUnlock::Failed { diag }, _)))) => {
                append(&format!("unlock reply=Failed({diag:?})"))
            }
            Ok(Ok(Some((other, _)))) => append(&format!("unlock reply={other:?}")),
            Ok(Ok(None)) => append("unlock reply=Eof"),
            Ok(Err(err)) => append(&format!("unlock reply=Err({err})")),
            Err(_) => append("unlock reply=Timeout"),
        }
    });
}

// ---------------------------------------------------------------------------
// Private D-Bus (org.freedesktop.systemd1 + org.freedesktop.login1)
// ---------------------------------------------------------------------------

struct Bus(Child, String);

impl Bus {
    fn new() -> Self {
        let mut bus = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon is on PATH");
        let mut address = String::new();
        let out = bus.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut address).unwrap();
        assert!(!address.trim().is_empty(), "dbus-daemon ended");
        Self(bus, address.trim().to_owned())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Says {
    keeperd: u32,
    holder: u32,
    starts: PathBuf,
}

type Said = Arc<Mutex<Says>>;

struct Systemd;
struct Unit {
    said: Said,
    holder: bool,
}
struct Logind;
struct User;
struct Session;

fn obj_path(text: &str) -> OwnedObjectPath {
    ObjectPath::try_from(text).unwrap().into()
}

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl Systemd {
    fn get_unit(&self, name: &str) -> fdo::Result<OwnedObjectPath> {
        match name {
            "keeperd.service" => Ok(obj_path("/unit/keeperd")),
            "keeper-key.service" => Ok(obj_path("/unit/holder")),
            _ => Err(fdo::Error::Failed("no such unit".into())),
        }
    }
}

type Exec = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);

#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl Unit {
    #[zbus(property, name = "MainPID")]
    fn main_pid(&self) -> u32 {
        let said = self.said.lock().unwrap();
        if self.holder {
            said.holder
        } else {
            said.keeperd
        }
    }

    #[zbus(property)]
    fn exec_start(&self) -> Vec<Exec> {
        let program = self.said.lock().unwrap().starts.display().to_string();
        let arguments = vec![program.clone(), "--keep-key".into()];
        vec![(program, arguments, false, 0, 0, 0, 0, 0, 0, 0)]
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    fn get_user(&self, _uid: u32) -> fdo::Result<OwnedObjectPath> {
        Ok(obj_path("/user"))
    }
}

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl User {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        ("1".to_owned(), obj_path("/session/1"))
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property)]
    fn state(&self) -> fdo::Result<String> {
        Ok("active".to_owned())
    }
}

struct MockSystem {
    bus: Bus,
    said: Said,
    _conn: zbus::Connection,
}

impl MockSystem {
    async fn start() -> Self {
        let bus = Bus::new();
        let said = Arc::new(Mutex::new(Says {
            keeperd: 0,
            holder: 0,
            starts: PathBuf::from(env!("CARGO_BIN_EXE_keeperd")),
        }));
        let unit = |holder| Unit {
            said: Arc::clone(&said),
            holder,
        };
        let conn = zbus::connection::Builder::address(bus.1.as_str())
            .and_then(|on| on.name("org.freedesktop.systemd1"))
            .and_then(|on| on.name("org.freedesktop.login1"))
            .and_then(|on| on.serve_at("/org/freedesktop/systemd1", Systemd))
            .and_then(|on| on.serve_at("/unit/keeperd", unit(false)))
            .and_then(|on| on.serve_at("/unit/holder", unit(true)))
            .and_then(|on| on.serve_at("/org/freedesktop/login1", Logind))
            .and_then(|on| on.serve_at("/user", User))
            .and_then(|on| on.serve_at("/session/1", Session))
            .unwrap()
            .build()
            .await
            .unwrap();
        Self {
            bus,
            said,
            _conn: conn,
        }
    }

    fn address(&self) -> &str {
        &self.bus.1
    }
}

// ---------------------------------------------------------------------------
// Fixture home, process runner, network trap, and disk/proc hygiene helpers
// ---------------------------------------------------------------------------

struct Home {
    root: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("ku")
            .tempdir_in("/tmp")
            .expect("tempdir");
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let this = Self { root };
        std::fs::create_dir_all(this.data()).unwrap();
        std::fs::set_permissions(this.data(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(this.secrets(), "{}").unwrap();
        this
    }

    fn data(&self) -> PathBuf {
        self.root.path().join("dev.tgorka.keeper")
    }

    fn secrets(&self) -> PathBuf {
        self.root.path().join("secrets.json")
    }

    fn cache(&self) -> PathBuf {
        self.root.path().join("cache")
    }

    fn config(&self) -> PathBuf {
        self.root.path().join("config")
    }

    fn runtime(&self) -> PathBuf {
        self.root.path().join("run")
    }

    fn make_protected_vault(&self, server_url: Option<&str>) -> (String, String, String) {
        let env_dir = keeper_paths::protection::envelope_folder(&self.data());
        let latch_dir = keeper_paths::protection::latch_folder(&self.data()).unwrap();
        for dir in [&env_dir, &latch_dir] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut prot = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&env_dir).unwrap(),
                latches: Dir::open(&latch_dir).unwrap(),
            },
        );
        let entry = EntryKey::generate().unwrap();
        let recovery = RecoveryKey::generate().unwrap();
        let unlocked = prot.create(&entry, &recovery, false).unwrap();
        let db_key = unlocked.vault.database_key().unwrap().raw().to_string();

        // Populate real SQLCipher-encrypted core stores via isolated child process.
        let mut init = Command::new(std::env::current_exe().unwrap());
        init.args(["init_encrypted_stores_child", "--exact", "--nocapture"])
            .env(ENV_INIT_DIR, self.data())
            .env(ENV_INIT_DB_KEY, &db_key);
        if let Some(url) = server_url {
            init.env(ENV_INIT_SERVER_URL, url);
        }
        let out = init.output().expect("init child runs");
        assert!(
            out.status.success(),
            "init child failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        ((*entry.text()).clone(), (*recovery.text()).clone(), db_key)
    }

    /// Write an executable wrapper script that launches `fake_shell_peer_child`.
    fn write_fake_peer_wrapper(
        &self,
        mode: &str,
        secret: &str,
        hold_file: Option<&Path>,
    ) -> (PathBuf, PathBuf) {
        let log = self.root.path().join("peer.log");
        let _ = std::fs::remove_file(&log);
        let wrapper = self.root.path().join("fake-keeper.sh");
        let exe = std::env::current_exe().unwrap();
        let hold_export = hold_file
            .map(|p| format!("export {ENV_PEER_HOLD_FILE}='{}'\n", p.display()))
            .unwrap_or_default();
        let body = format!(
            "#!/usr/bin/env bash\n\
             set -euo pipefail\n\
             export {ENV_PEER_MODE}='{mode}'\n\
             export {ENV_PEER_LOG}='{}'\n\
             export {ENV_PEER_DATA}='{}'\n\
             export {ENV_PEER_SECRET}='{secret}'\n\
             {hold_export}\
             exec '{}' fake_shell_peer_child --exact --nocapture\n",
            log.display(),
            self.data().display(),
            exe.display()
        );
        std::fs::write(&wrapper, body).unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        (wrapper, log)
    }

    fn cli_json(&self, args: &[&str]) -> (Option<i32>, Value, String) {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let out = Command::new(keeper_cli())
            .args(&full)
            .env_clear()
            .env("HOME", self.root.path())
            .env("XDG_DATA_HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.config())
            .env("XDG_CACHE_HOME", self.cache())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .expect("keeper-cli runs");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let last = stdout.lines().last().unwrap_or_default();
        let doc = serde_json::from_str(last).unwrap_or(Value::Null);
        (
            out.status.code(),
            doc,
            format!("stdout={stdout}\nstderr={stderr}"),
        )
    }
}

struct Proc {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Proc {
    fn spawn(mut cmd: Command) -> Self {
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("process spawns");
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

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn said(&self, needle: &str) -> bool {
        self.lines().iter().any(|l| l.contains(needle))
    }

    fn wait_exit(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                std::thread::sleep(Duration::from_millis(60));
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "process did not exit within {within:?}: {:?}",
                self.lines()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn terminate(&mut self) -> ExitStatus {
        let _ = Command::new("kill")
            .args(["-TERM", &self.pid().to_string()])
            .status();
        self.wait_exit(SOON)
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_holder(home: &Home, system: &MockSystem, dumpable: bool) -> Proc {
    system.said.lock().unwrap().holder = 0;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_keeperd"));
    cmd.args(["--keep-key", "--data-dir"])
        .arg(home.data())
        .env_clear()
        .env("HOME", home.root.path())
        .env("XDG_DATA_HOME", home.root.path())
        .env("XDG_CONFIG_HOME", home.config())
        .env("XDG_CACHE_HOME", home.cache())
        .env("DBUS_SESSION_BUS_ADDRESS", system.address())
        .env("DBUS_SYSTEM_BUS_ADDRESS", system.address())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("RUST_LOG", "info");
    if dumpable {
        cmd.env("KEEPER_TEST_DUMPABLE", "1");
    }
    let proc = Proc::spawn(cmd);
    system.said.lock().unwrap().holder = proc.pid();
    assert!(
        until(SOON, || {
            proc.said("the key's line is listening")
                && keeper_wire_api::place::key_socket_path(&home.data()).exists()
        }),
        "keeper-key not ready: {:?}",
        proc.lines()
    );
    proc
}

fn spawn_keeperd(
    home: &Home,
    system: Option<&MockSystem>,
    shell_bin: &Path,
    dumpable: bool,
    extra_env: &[(&str, &str)],
) -> Proc {
    if let Some(sys) = system {
        sys.said.lock().unwrap().keeperd = 0;
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_keeperd"));
    cmd.args(["--service", "--data-dir"])
        .arg(home.data())
        .env_clear()
        .env("HOME", home.root.path())
        .env("XDG_DATA_HOME", home.root.path())
        .env("XDG_CONFIG_HOME", home.config())
        .env("XDG_CACHE_HOME", home.cache())
        .env("KEEPER_TEST_SECRETS", home.secrets())
        .env("KEEPER_SHELL_BIN", shell_bin)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("NO_AT_BRIDGE", "1")
        .env("RUST_LOG", "info");
    if let Some(sys) = system {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", sys.address())
            .env("DBUS_SYSTEM_BUS_ADDRESS", sys.address());
    }
    for pass in [
        "DISPLAY",
        "XAUTHORITY",
        "GDK_BACKEND",
        "LIBGL_ALWAYS_SOFTWARE",
        "WEBKIT_DISABLE_DMABUF_RENDERER",
        "WEBKIT_DISABLE_COMPOSITING_MODE",
    ] {
        if let Some(val) = std::env::var_os(pass) {
            cmd.env(pass, val);
        }
    }
    if dumpable {
        cmd.env("KEEPER_TEST_DUMPABLE", "1");
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let proc = Proc::spawn(cmd);
    if let Some(sys) = system {
        sys.said.lock().unwrap().keeperd = proc.pid();
    }
    assert!(
        until(SOON, || proc.said("daemon.ready")),
        "keeperd not ready: {:?}",
        proc.lines()
    );
    proc
}

fn until(within: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    pred()
}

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

fn open_store_fds(pid: u32) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap_or_else(|err| panic!("failed to inspect /proc/{pid}/fd: {err}"));
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            std::fs::read_link(entry.path()).ok()
        })
        .filter(|target| is_store_path(target))
        .collect()
}

fn assert_non_dumpable_zero_core(pid: u32, label: &str) {
    // 1. `RLIMIT_CORE` soft and hard limits are both 0.
    let limits = std::fs::read_to_string(format!("/proc/{pid}/limits"))
        .unwrap_or_else(|e| panic!("read limits for {label} ({pid}): {e}"));
    let core_line = limits
        .lines()
        .find(|line| line.starts_with("Max core file size"))
        .unwrap_or_else(|| panic!("no Max core file size line for {label}: {limits}"));
    let nums: Vec<&str> = core_line["Max core file size".len()..]
        .split_whitespace()
        .collect();
    assert!(
        nums.len() >= 2 && nums[0] == "0" && nums[1] == "0",
        "{label} ({pid}) must have RLIMIT_CORE=0, got: {core_line}"
    );
    // 2. `PR_SET_DUMPABLE = 0` makes `/proc/<pid>/mem` root-owned and `/proc/<pid>/fd` EACCES.
    let mem_meta = std::fs::metadata(format!("/proc/{pid}/mem"))
        .unwrap_or_else(|e| panic!("stat /proc/{pid}/mem for {label}: {e}"));
    assert_eq!(
        mem_meta.uid(),
        0,
        "{label} ({pid}) must be non-dumpable (PR_SET_DUMPABLE=0 -> root-owned /proc/pid/mem)"
    );
    let fd_err = std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap_err();
    assert_eq!(
        fd_err.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{label} ({pid}) /proc/pid/fd must be unreadable without KEEPER_TEST_DUMPABLE"
    );
}

fn file_digests(roots: &[&Path]) -> BTreeMap<PathBuf, [u8; 32]> {
    let mut out = BTreeMap::new();
    for root in roots {
        if root.exists() {
            collect_digests(root, &mut out);
        }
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
            if matches!(name, "keeper.lock" | "key.lock") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            out.insert(path, Sha256::digest(&bytes).into());
        }
    }
}

fn find_files_containing(
    root: &Path,
    needles: &[&str],
    ignore: &[&Path],
) -> Vec<(PathBuf, String)> {
    let mut hits = Vec::new();
    walk_for_needles(root, needles, ignore, &mut hits);
    hits
}

fn walk_for_needles(
    dir: &Path,
    needles: &[&str],
    ignore: &[&Path],
    hits: &mut Vec<(PathBuf, String)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if ignore.iter().any(|skip| path == *skip) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            walk_for_needles(&path, needles, ignore, hits);
        } else if meta.is_file() {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            for needle in needles {
                if needle.is_empty() {
                    continue;
                }
                let utf8_hit = bytes
                    .windows(needle.len())
                    .any(|win| win == needle.as_bytes());
                let utf16_bytes: Vec<u8> = needle
                    .encode_utf16()
                    .flat_map(|unit| unit.to_le_bytes())
                    .collect();
                let utf16_hit = bytes
                    .windows(utf16_bytes.len())
                    .any(|win| win == utf16_bytes.as_slice());
                if utf8_hit || utf16_hit {
                    hits.push((path.clone(), (*needle).to_owned()));
                }
            }
        }
    }
}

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
                    Ok(_) => {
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

fn read_peer_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// ===========================================================================
// TIER A: Headless real-binary E2E tests (run on every Linux CI/dev box)
// ===========================================================================

/// Hard Req #1 (Atomic rollback): if `keyed.unlock(db_key, Core::MustBeThere)`
/// fails after `keeper-key` entered `State::Open`, `keeperd` sends
/// `CtrlToUnlock::Failed { StoreDamaged }` (NEVER `Opened`), calls
/// `lock_by_hand` + `settled` + `closed` on `keeper-key`, waits for confirmed
/// `State::Locked` (`keeper-key` exits 75 = `Ended::Renew`), and returns cleanly
/// to `LockedHeadless` (`state = "locked"`, `keeper-cli` exit 5).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn atomic_rollback_on_missing_core_db_sends_failed_never_opened_and_confirms_locked() {
    let home = Home::new();
    let (entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    // Corrupt/delete `keeper.db` so `Core::MustBeThere` fails after `keeper-key` opens!
    std::fs::write(
        home.data().join("keeper.db"),
        b"corrupted-not-a-sqlcipher-db",
    )
    .unwrap();

    let system = MockSystem::start().await;
    let mut holder = spawn_holder(&home, &system, true);
    let (wrapper, peer_log) = home.write_fake_peer_wrapper("unlock", &entry_p, None);
    let mut daemon = spawn_keeperd(&home, Some(&system), &wrapper, true, &[]);

    let client = Client::connect(&home.data(), "rollback-test")
        .await
        .unwrap();
    assert_eq!(client.server_hello().state.as_deref(), Some(STATE_LOCKED));
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    // Unlock peer hands `K` -> `keeperd` fails `Core::MustBeThere` -> sends `Failed(StoreDamaged)`.
    assert!(
        until(SOON, || {
            read_peer_lines(&peer_log)
                .iter()
                .any(|l| l == "unlock reply=Failed(StoreDamaged)")
        }),
        "expected Failed(StoreDamaged), got peer={:?}\ndaemon={:?}\nholder={:?}",
        read_peer_lines(&peer_log),
        daemon.lines(),
        holder.lines()
    );
    assert!(
        !read_peer_lines(&peer_log)
            .iter()
            .any(|l| l.contains("Opened") || l.starts_with("shell ")),
        "must NEVER send Opened or spawn shell on rollback: {:?}",
        read_peer_lines(&peer_log)
    );

    // `keeper-key` confirmed `State::Locked` and exited with 75 (`Ended::Renew`).
    let holder_status = holder.wait_exit(SOON);
    assert_eq!(
        holder_status.code(),
        Some(75),
        "keeper-key must exit 75 (Renew) after confirmed State::Locked: {:?}",
        holder.lines()
    );

    // `keeperd` returned cleanly to `LockedHeadless` (`state = "locked"`, CLI exit 5).
    assert!(
        until(SOON, || {
            let (code, doc, _) = home.cli_json(&["app", "version"]);
            code == Some(5) && doc["reason"] == json!(STATE_LOCKED)
        }),
        "keeperd did not return to LockedHeadless: {:?}",
        daemon.lines()
    );
    assert_eq!(daemon.terminate().code(), Some(0));
}

/// Q1 Option B (Screen 07): `open_window` while `keeper-key` is absent yields
/// `ServiceUnavailable`; `RetryService` probes `wire/key.sock` ONLY without
/// starting any service; once `keeper-key` starts, `RetryService` delivers a
/// fresh `SCM_RIGHTS` fd and completes unlock cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screen_07_service_unavailable_probes_only_and_recovers_via_scm_rights_on_retry() {
    let home = Home::new();
    let (entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    let system = MockSystem::start().await;

    // Plant a poison `systemctl` in a test bin dir ahead of PATH to prove Q1 Option B:
    // `keeperd` NEVER executes `systemctl`.
    let bin_dir = home.root.path().join("bin");
    let sentinel = home.root.path().join("systemctl-was-called");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let fake_systemctl = bin_dir.join("systemctl");
    std::fs::write(
        &fake_systemctl,
        format!(
            "#!/bin/sh\necho \"$*\" > '{}'\nexit 1\n",
            sentinel.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_systemctl, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let hold_file = home.root.path().join("wait-for-holder");
    std::fs::write(&hold_file, "wait").unwrap();
    let (wrapper, peer_log) =
        home.write_fake_peer_wrapper("retry_then_unlock", &entry_p, Some(&hold_file));

    // Start `keeperd` WITHOUT `keeper-key`!
    let mut daemon = spawn_keeperd(&home, Some(&system), &wrapper, true, &[("PATH", &path_env)]);

    let client = Client::connect(&home.data(), "screen07-test")
        .await
        .unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    // 1. Initial state is `ServiceUnavailable`, first retry stays `ServiceUnavailable`.
    assert!(
        until(SOON, || {
            let lines = read_peer_lines(&peer_log);
            lines
                .iter()
                .any(|l| l == "unlock init diag=ServiceUnavailable has_key=false")
                && lines
                    .iter()
                    .any(|l| l == "unlock retry1 diag=ServiceUnavailable has_key=false fd=false")
        }),
        "expected Screen 07 + probe-only retry1, got peer={:?}\ndaemon={:?}",
        read_peer_lines(&peer_log),
        daemon.lines()
    );
    assert!(
        !sentinel.exists(),
        "Q1 Option B violated: keeperd invoked systemctl!"
    );

    // 2. Start `keeper-key` externally and release hold -> retry2 delivers `Ready` + SCM_RIGHTS fd.
    let mut holder = spawn_holder(&home, &system, true);
    std::fs::remove_file(&hold_file).unwrap();

    assert!(
        until(SOON, || {
            let lines = read_peer_lines(&peer_log);
            lines
                .iter()
                .any(|l| l == "unlock retry2 diag=Ready has_key=true fd=true")
                && lines.iter().any(|l| l == "unlock reply=Opened")
                && lines.iter().any(|l| l == "shell starts_locked=false")
        }),
        "expected retry2 recovery + Opened + fresh_unlock shell, got peer={:?}\ndaemon={:?}\nholder={:?}",
        read_peer_lines(&peer_log),
        daemon.lines(),
        holder.lines()
    );
    assert!(
        !sentinel.exists(),
        "Q1 Option B violated: keeperd invoked systemctl!"
    );

    assert_eq!(daemon.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// Q2 Option A + `E02-REQ-26` + M4 + `keeperd` restart preserving `K` +
/// `keeper-key` death relocking `keeperd`:
/// - Direct continuation after `unlock_mode` spawns shell with `starts_locked = false`.
/// - Subsequent `open_window` while open spawns shell with `starts_locked = true` (NO sticky flag!).
/// - Restarting `keeperd` while `keeper-key` stays alive immediately opens without prompting,
///   and `open_window` spawns shell with `starts_locked = true`.
/// - Terminating `keeper-key` closes stores and returns `keeperd` to `LockedHeadless` (exit 5).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_window_defaults_starts_locked_true_and_handles_restart_and_holder_death() {
    let home = Home::new();
    let (entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    let system = MockSystem::start().await;

    let mut holder = spawn_holder(&home, &system, true);
    let (wrapper, peer_log) = home.write_fake_peer_wrapper("unlock", &entry_p, None);
    let mut daemon = spawn_keeperd(&home, Some(&system), &wrapper, true, &[]);

    // 1. Unlock via `unlock_mode` -> direct continuation gets `starts_locked = false`.
    let client = Client::connect(&home.data(), "q2-test").await.unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    assert!(
        until(SOON, || {
            let lines = read_peer_lines(&peer_log);
            lines.iter().any(|l| l == "unlock reply=Opened")
                && lines.iter().any(|l| l == "shell starts_locked=false")
        }),
        "fresh unlock did not pass starts_locked=false: peer={:?}\ndaemon={:?}",
        read_peer_lines(&peer_log),
        daemon.lines()
    );

    // Wait for `keeperd` to serve the open catalogue AND for the non-attaching
    // fake shell's `attach_pair` failure to finish and clear its 1s cooldown
    // (`COOLDOWN_FIRST`) deterministically before requesting the next window.
    assert!(
        until(SOON, || {
            let (code, doc, _) = home.cli_json(&["app", "version"]);
            code == Some(0)
                && doc["version"].is_string()
                && daemon.said("keeper's window did not attach")
        }),
        "open keeperd did not serve app.version / reap fake shell: {:?}",
        daemon.lines()
    );

    // 2. Subsequent `open_window` while open MUST get `starts_locked = true` (E02-REQ-26, Q2, M4).
    let client = Client::connect(&home.data(), "q2-test-2").await.unwrap();
    assert_eq!(client.server_hello().state, None);
    let cooldown_deadline = Instant::now() + SOON;
    let opened = loop {
        match client.open_window(None).await {
            Ok(reply) => break reply,
            Err(err)
                if err.reason.as_deref() == Some("window_cooling_down")
                    && Instant::now() < cooldown_deadline =>
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(err) => panic!("subsequent open_window failed unexpectedly: {err:?}"),
        }
    };
    assert_eq!(opened, json!({"window": "started"}));
    drop(client);
    assert!(
        until(SOON, || {
            read_peer_lines(&peer_log)
                .iter()
                .any(|l| l == "shell starts_locked=true")
        }),
        "subsequent open_window must pass starts_locked=true (E02-REQ-26): peer={:?}\ndaemon={:?}",
        read_peer_lines(&peer_log),
        daemon.lines()
    );

    // 3. SIGTERM `keeperd` -> `keeper-key` keeps `K`; restart `keeperd` -> opens immediately!
    assert_eq!(daemon.terminate().code(), Some(0));
    let _ = std::fs::remove_file(&peer_log);
    let mut daemon2 = spawn_keeperd(&home, Some(&system), &wrapper, true, &[]);

    assert!(
        until(SOON, || {
            let (code, doc, _) = home.cli_json(&["app", "version"]);
            code == Some(0) && doc["version"].is_string()
        }),
        "restarted keeperd did not reopen immediately from keeper-key: {:?}",
        daemon2.lines()
    );
    // Positive visibility check before relock: open `keeperd` MUST visibly hold
    // open store FDs (`wire/state.db`, `a2ui/a2ui.db`) in `/proc/<pid>/fd`.
    let open_fds = open_store_fds(daemon2.pid());
    assert!(
        !open_fds.is_empty(),
        "open keeperd must hold visible open store FDs in /proc/<pid>/fd before relock"
    );
    // Exercise a real `Kind::Command` through `keeper-wire`'s `spawn_command`
    // (which spawns the 120s deadline timer) before relock so we prove its
    // `Weak<Conn>` + `AbortOnDrop` never retains `Conn`/`WireDispatcher`/SQLite FDs.
    let client = Client::connect(&home.data(), "q2-test-3").await.unwrap();
    let cmd_err = client
        .call(
            "a2ui.surface_delete",
            json!({"surface_id": "relock-probe", "owner_token": "relock-probe"}),
            CallOptions::default(),
        )
        .await
        .expect_err("a2ui.surface_delete with surfaces off / unknown id returns command error");
    assert!(
        matches!(cmd_err.code, Code::Refused | Code::NotFound),
        "expected command dispatch reply from spawn_command, got {cmd_err:?}"
    );
    // `open_window` on restarted open `keeperd` MUST start locked (`starts_locked = true`).
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    client.close().await;
    assert!(
        until(SOON, || {
            read_peer_lines(&peer_log)
                .iter()
                .any(|l| l == "shell starts_locked=true")
        }),
        "open_window after keeperd restart must pass starts_locked=true: {:?}",
        read_peer_lines(&peer_log)
    );
    assert!(
        !read_peer_lines(&peer_log)
            .iter()
            .any(|l| l.starts_with("unlock ")),
        "restart with live keeper-key must not open unlock_mode"
    );

    // 4. Terminate `keeper-key` -> `keeperd` closes stores and returns to `LockedHeadless`!
    // Wait for `daemon2` itself to publish `daemon.ready ... state="locked"` (not
    // just `keeper-cli` exit 5, which also fires via standalone fallback while
    // `wire.sock` is unlinked mid-drain during `stop_reporting()`).
    assert_eq!(holder.terminate().code(), Some(0));
    assert!(
        until(SOON, || {
            daemon2
                .lines()
                .iter()
                .any(|l| l.contains("daemon.ready") && l.contains("state=\"locked\""))
        }),
        "keeperd did not return to LockedHeadless when keeper-key died: {:?}",
        daemon2.lines()
    );
    let (code, doc, _) = home.cli_json(&["app", "version"]);
    assert_eq!(code, Some(5));
    assert_eq!(doc["reason"], json!(STATE_LOCKED));
    // Bloker 4: after relocking within the same `keeperd` process, zero SQLite/store
    // file descriptors may remain open (proving no leaked `OnceLock` holds `state.db` or `a2ui.db`).
    let leftover_fds = open_store_fds(daemon2.pid());
    assert!(
        leftover_fds.is_empty(),
        "relocked keeperd must hold zero open store FDs after returning to LockedHeadless: {leftover_fds:?}"
    );
    assert_eq!(daemon2.terminate().code(), Some(0));
}

/// AD-17 / Q6 / M6: protected `keeperd` and `keeperd --keep-key` run with
/// `RLIMIT_CORE = 0` and `PR_SET_DUMPABLE = 0` when `KEEPER_TEST_DUMPABLE` is
/// absent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protected_keeperd_and_holder_are_non_dumpable_with_zero_core_limit() {
    let home = Home::new();
    let (_entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    let system = MockSystem::start().await;

    let mut holder = spawn_holder(&home, &system, false);
    let mut daemon = spawn_keeperd(
        &home,
        Some(&system),
        &home.root.path().join("no-shell"),
        false,
        &[],
    );

    assert_non_dumpable_zero_core(holder.pid(), "keeper-key");
    assert_non_dumpable_zero_core(daemon.pid(), "protected keeperd");

    assert_eq!(daemon.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// Default-off `Never` mode regression (`INV-2`): unprotected `keeperd` spawns
/// `Mode::Shell` with ZERO key pipe (`KEEPER_SHELL_KEY_FD` unset).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn never_mode_starts_shell_without_key_pipe() {
    let home = Home::new();
    let conn = rusqlite::Connection::open(home.data().join("keeper.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);\
         INSERT INTO settings VALUES ('daemon.mode', 'daemon'), ('wire.enabled', '1');",
    )
    .unwrap();
    drop(conn);

    let (wrapper, peer_log) = home.write_fake_peer_wrapper("never", "", None);
    let mut daemon = spawn_keeperd(&home, None, &wrapper, true, &[]);

    let client = Client::connect(&home.data(), "never-test").await.unwrap();
    assert_eq!(client.server_hello().state, None);
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    assert!(
        until(SOON, || {
            read_peer_lines(&peer_log)
                .iter()
                .any(|l| l == "shell no_key_fd")
        }),
        "Never mode must not pass KEEPER_SHELL_KEY_FD: peer={:?}\ndaemon={:?}",
        read_peer_lines(&peer_log),
        daemon.lines()
    );
    assert_eq!(daemon.terminate().code(), Some(0));
}

// ===========================================================================
// TIER B: Real-window WebKitGTK E2E tests (`KEEPER_SHELL_E2E=1` under Xvfb)
// ===========================================================================

fn write_script(home: &Home, name: &str, js: &str) -> PathBuf {
    let path = home.root.path().join(name);
    std::fs::write(&path, js).unwrap();
    path
}

fn find_webview_persistence(home: &Home) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let skip_runtime = home.runtime();
    for root in [
        home.data(),
        home.cache(),
        home.config(),
        home.root.path().to_path_buf(),
    ] {
        collect_webview_dirs(&root, &skip_runtime, &mut found);
    }
    found
}

fn collect_webview_dirs(dir: &Path, skip: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == skip {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.contains("webkit")
            || name.contains("localstorage")
            || name.contains("indexeddb")
            || name.contains("hsts")
            || name.contains("cookies")
        {
            out.push(path);
            continue;
        }
        if path.is_dir() {
            collect_webview_dirs(&path, skip, out);
        }
    }
}

/// Real `keeper` binary (`unlock_mode` + `Mode::Shell` under Xvfb):
/// - Works completely offline (`NetworkTrap` hits == 0 across entire unlock).
/// - Wrong `P`, bad-checksum `R` (Q4 Option A), and wrong-form `R` (row 52)
///   write 0 bytes on disk (even with missing latch -> proves M2!).
/// - `unlock_mode` holds ZERO store FDs in `/proc/<pid>/fd` and creates ZERO
///   persistent WebKitGTK storage dirs (`incognito(true)` -> proves M1!).
/// - Real `P` unlocks `keeper-key` -> `keeperd` opens SQLCipher stores ->
///   `Mode::Shell` attaches unlocked (`starts_locked = false`) and opens
///   encrypted stores BEFORE `AppState::new()` (proves M3!).
/// - Zero raw `P`, `R`, or `db_key` bytes on disk or in any stderr log (`INV-3`, `INV-7`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_unlock_window_1password_offline_wrong_keys_zero_bytes_and_hygiene() {
    let Some(keeper) = real_keeper() else { return };
    let home = Home::new();
    let trap = NetworkTrap::start();
    let trap_url = format!("http://127.0.0.1:{}", trap.port);
    let (entry_p, recovery_r, db_key) = home.make_protected_vault(Some(&trap_url));
    let wrong_p: String = (*EntryKey::generate().unwrap().text()).clone();
    let mut bad_sum_r = recovery_r.as_bytes().to_vec();
    bad_sum_r[0] = if bad_sum_r[0] == b'A' { b'B' } else { b'A' };
    let bad_sum_r = String::from_utf8(bad_sum_r).unwrap();

    // Remove the ENTIRE latch directory BEFORE wrong attempts so:
    // - M2 (`Protection::unlock` vs `unwrap_read_only`) would mutate disk if regressed,
    // - Important 4 (`vault-format §§48–49`, `LazyLatchDir`) proves missing `<data>.latch/`
    //   is tolerated read-only on refusals (0 bytes created) and restored on `take_over`.
    let latch_dir = keeper_paths::protection::latch_folder(&home.data()).unwrap();
    let latch_file = latch_dir.join("latch");
    std::fs::remove_dir_all(&latch_dir).unwrap();

    let system = MockSystem::start().await;
    let mut holder = spawn_holder(&home, &system, true);

    // Script driven inside real WebKitGTK `unlock.html`:
    // 1. Submits wrong P, bad-checksum R, wrong-form R; waits for host to snapshot disk & /proc/fd.
    // 2. Submits real P and lets unlock_mode exit 0.
    let unlock_script = write_script(
        &home,
        "unlock-drive.js",
        &format!(
            r#"
(async () => {{
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const waitFor = async (fn, ms = 15000) => {{
    const end = Date.now() + ms;
    while (Date.now() < end) {{
      const v = fn();
      if (v) return v;
      await sleep(50);
    }}
    throw new Error("timeout waiting for element");
  }};
  const setVal = (el, val) => {{
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setter.call(el, val);
    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
  }};

  // Probe WebKitGTK ephemeral isolation (`incognito(true)` -> M1): execute a
  // real `localStorage` write + readback WITHOUT swallowing errors so probe
  // execution is strictly verified; if the WebView were non-ephemeral, this
  // write would persist under the scratch data directory.
  window.localStorage.setItem("e2e_m1_ephemeral_probe", "PERSISTED_BY_NON_INCOGNITO");
  if (window.localStorage.getItem("e2e_m1_ephemeral_probe") !== "PERSISTED_BY_NON_INCOGNITO") {{
    throw new Error("localStorage ephemeral probe did not read back");
  }}

  // 1. Wrong 1Password key -> row 04 refusal.
  const input1 = await waitFor(() => document.querySelector('input[name="password"]'));
  if (input1.type !== "password") throw new Error("1Password input must be masked");
  setVal(input1, {wrong_p:?});
  await sleep(50);
  document.querySelector('button[type="submit"]').click();
  await waitFor(() => document.body.textContent.includes("Check the entry and try again."));

  // 2. Switch to recovery sheet and try bad-checksum R (Q4 Option A).
  const toRec = await waitFor(() => [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Use the recovery key")));
  toRec.click();
  const recInput = await waitFor(() => document.querySelector('input[name="recovery-key"]'));
  if (recInput.type !== "password") throw new Error("recovery key input must be masked");
  setVal(recInput, {bad_sum_r:?});
  await sleep(50);
  document.querySelector('button[type="submit"]').click();
  await waitFor(() => document.body.textContent.includes("does not match its checksum"));

  // 3. Try malformed R -> row 52 refusal.
  setVal(recInput, "NOT-A-VALID-KEY");
  await sleep(50);
  document.querySelector('button[type="submit"]').click();
  await waitFor(() => document.body.textContent.includes("Check the sheet and try again."));

  // 4. Switch back to 1Password and wait briefly so host checks /proc/fd + disk snapshot.
  const to1p = await waitFor(() => [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Use 1Password")));
  to1p.click();
  await sleep(800);

  // 5. Submit real 1Password key P!
  const input2 = await waitFor(() => document.querySelector('input[name="password"]'));
  setVal(input2, {entry_p:?});
  await sleep(50);
  document.querySelector('button[type="submit"]').click();
}})();
"#
        ),
    );
    let shell_script = write_script(
        &home,
        "shell-probe.js",
        r#"
(async () => {
  const locked = window.__KEEPER_WINDOW_LOCKED__ === true;
  const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
  if (invoke) {
    const state = await invoke("lock_state_get");
    await invoke("frontend_error_report", {
      source: "e2e.probe",
      message: "unlocked_boot locked_flag=" + locked + " state_locked=" + state.locked,
      stack: null,
    });
  }
})();
"#,
    );

    let runtime_dir = home.runtime();
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let before_digests = file_digests(&[&home.data(), &latch_dir]);
    let mut daemon = spawn_keeperd(
        &home,
        Some(&system),
        &keeper,
        true,
        &[
            ("XDG_RUNTIME_DIR", runtime_dir.to_str().unwrap()),
            ("KEEPER_TEST_UNLOCK_SCRIPT", unlock_script.to_str().unwrap()),
            ("KEEPER_TEST_WEBVIEW_SCRIPT", shell_script.to_str().unwrap()),
        ],
    );

    let client = Client::connect(&home.data(), "real-p-test").await.unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    // Wait for the 3 refusals (`EntryRefused`, `RecoveryChecksum`, `RecoveryRefused`) to finish!
    assert!(
        until(WINDOW_SOON, || {
            let lines = daemon.lines();
            lines.iter().any(|l| l.contains("EntryRefused"))
                && lines.iter().any(|l| l.contains("RecoveryChecksum"))
                && lines.iter().any(|l| l.contains("RecoveryRefused"))
        }),
        "unlock_mode did not report all 3 refusals: {:?}",
        daemon.lines()
    );

    // While unlock_mode is running right after the 3 wrong attempts:
    // 1. 0 bytes changed on disk (and missing latch directory was NOT recreated!).
    let after_wrong = file_digests(&[&home.data(), &latch_dir]);
    assert_eq!(
        after_wrong, before_digests,
        "wrong/misspelt keys mutated disk!"
    );
    assert!(
        !latch_dir.exists(),
        "missing latch directory must not be recreated on refusal"
    );
    // 2. Zero network hits during unlock!
    assert_eq!(trap.hits(), 0, "unlock flow must work 100% offline");
    // 3. Zero store FDs open in unlock_mode, AND capture its exact PID + live
    //    `0700` ephemeral scratch leaf directory under `$XDG_RUNTIME_DIR`.
    let kids = children(daemon.pid());
    assert_eq!(kids.len(), 1, "expected 1 unlock child, got {kids:?}");
    let unlock_pid = kids[0];
    let store_fds = open_store_fds(unlock_pid);
    assert!(
        store_fds.is_empty(),
        "unlock_mode must hold zero store FDs: {store_fds:?}"
    );
    let expected_prefix = format!("keeper-unlock-{unlock_pid}-");
    let live_leaves: Vec<PathBuf> = std::fs::read_dir(&runtime_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(
        live_leaves.len(),
        1,
        "expected exactly 1 live ephemeral leaf in {} while unlock_mode ({unlock_pid}) runs, got {live_leaves:?}",
        runtime_dir.display()
    );
    let scratch_leaf = live_leaves[0].clone();
    let leaf_name = scratch_leaf
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    assert!(
        leaf_name.starts_with(&expected_prefix),
        "live ephemeral leaf {leaf_name:?} did not match unlock_mode pid prefix {expected_prefix:?}"
    );
    let leaf_meta = std::fs::symlink_metadata(&scratch_leaf).unwrap();
    assert!(
        leaf_meta.is_dir() && !leaf_meta.file_type().is_symlink(),
        "live ephemeral leaf must be a non-symlink directory"
    );
    assert_eq!(
        leaf_meta.mode() & 0o7777,
        0o700,
        "live ephemeral leaf must have exact mode 0700, got {:o}",
        leaf_meta.mode() & 0o7777
    );

    // 4. Zero persistent WebKitGTK storage dirs in XDG data/cache/config, AND
    //    zero page storage (`PERSISTED_BY_NON_INCOGNITO`) written even into the
    //    ephemeral `$XDG_RUNTIME_DIR` scratch dir (`incognito(true)` -> M1!).
    let persisted = find_webview_persistence(&home);
    assert!(
        persisted.is_empty(),
        "unlock_mode created persistent webview storage in home: {persisted:?}"
    );
    let ephemeral_leaks = find_files_containing(&runtime_dir, &["PERSISTED_BY_NON_INCOGNITO"], &[]);
    assert!(
        ephemeral_leaks.is_empty(),
        "unlock_mode persisted page localStorage to disk (incognito(true) broken?): {ephemeral_leaks:?}"
    );

    // Wait for real P submission -> `Opened` -> real `Mode::Shell` attaches unlocked!
    assert!(
        until(WINDOW_SOON, || {
            let lines = daemon.lines();
            lines.iter().any(|l| l.contains("a shell attached"))
                && lines
                    .iter()
                    .any(|l| l.contains("unlocked_boot locked_flag=false state_locked=false"))
        }),
        "real Mode::Shell did not attach unlocked after P: daemon={:?}\nholder={:?}",
        daemon.lines(),
        holder.lines()
    );
    // `keeper-key` itself recreated the latch directory and restored `latch` on `take_over`!
    assert!(
        latch_file.is_file(),
        "keeper-key should recreate missing latch directory and restore latch on take_over"
    );
    // Wait until the exact `unlock_mode` PID has exited and been reaped, THEN
    // verify its ephemeral `0700` scratch leaf is completely removed!
    let unlock_proc = PathBuf::from(format!("/proc/{unlock_pid}"));
    assert!(
        until(SOON, || !unlock_proc.exists()),
        "unlock_mode child {unlock_pid} did not exit and get reaped after Opened"
    );
    assert!(
        !scratch_leaf.exists(),
        "unlock_mode left ephemeral scratch leaf {} behind after exit",
        scratch_leaf.display()
    );
    assert!(
        std::fs::read_dir(&runtime_dir).unwrap().next().is_none(),
        "unlock_mode left unexpected entries behind in {}: {:?}",
        runtime_dir.display(),
        std::fs::read_dir(&runtime_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect::<Vec<_>>()
    );

    // Zero raw P, R, or SQLCipher db_key anywhere on disk or in stderr logs (`INV-3`, `INV-7`).
    let secrets = [entry_p.as_str(), recovery_r.as_str(), db_key.as_str()];
    for line in daemon.lines().iter().chain(holder.lines().iter()) {
        for secret in secrets {
            assert!(!line.contains(secret), "SECRET LEAKED IN LOG: {line}");
        }
    }
    let disk_leaks = find_files_containing(home.root.path(), &secrets, &[&unlock_script]);
    assert!(
        disk_leaks.is_empty(),
        "SECRET LEAKED TO DISK: {disk_leaks:?}"
    );

    assert_eq!(daemon.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// Real `keeper` binary (`unlock_mode` under Xvfb): ordinary window close
/// (`WebviewWindow::close()` -> `RunEvent::Exit` -> `app.run_return`) MUST
/// clean up its `0700` ephemeral `$XDG_RUNTIME_DIR` scratch leaf before exiting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_unlock_window_ordinary_close_cleans_up_ephemeral_dir() {
    let Some(keeper) = real_keeper() else { return };
    let home = Home::new();
    let (_entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    let system = MockSystem::start().await;
    let mut holder = spawn_holder(&home, &system, true);

    let runtime_dir = home.runtime();
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let close_signal = home.root.path().join("trigger-ordinary-close");

    let mut daemon = spawn_keeperd(
        &home,
        Some(&system),
        &keeper,
        true,
        &[
            ("XDG_RUNTIME_DIR", runtime_dir.to_str().unwrap()),
            (
                "KEEPER_TEST_UNLOCK_CLOSE_ON_SIGNAL",
                close_signal.to_str().unwrap(),
            ),
        ],
    );

    let client = Client::connect(&home.data(), "real-close-test")
        .await
        .unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    assert!(
        until(WINDOW_SOON, || daemon.said("unlock.ready")),
        "unlock_mode did not become ready: {:?}",
        daemon.lines()
    );

    let kids = children(daemon.pid());
    assert_eq!(kids.len(), 1, "expected 1 unlock child, got {kids:?}");
    let unlock_pid = kids[0];
    let expected_prefix = format!("keeper-unlock-{unlock_pid}-");
    let live_leaves: Vec<PathBuf> = std::fs::read_dir(&runtime_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    assert_eq!(
        live_leaves.len(),
        1,
        "expected 1 live 0700 ephemeral leaf while unlock_mode runs, got {live_leaves:?}"
    );
    let scratch_leaf = live_leaves[0].clone();
    assert!(scratch_leaf
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .starts_with(&expected_prefix));
    let leaf_meta = std::fs::symlink_metadata(&scratch_leaf).unwrap();
    assert!(leaf_meta.is_dir() && !leaf_meta.file_type().is_symlink());
    assert_eq!(leaf_meta.mode() & 0o7777, 0o700);

    // Trigger ordinary window close (NOT `Opened` / `Close` / `handle.exit`).
    std::fs::write(&close_signal, b"close").unwrap();

    let unlock_proc = PathBuf::from(format!("/proc/{unlock_pid}"));
    assert!(
        until(WINDOW_SOON, || !unlock_proc.exists()),
        "unlock_mode ({unlock_pid}) did not exit and get reaped on ordinary close: {:?}",
        daemon.lines()
    );
    assert!(
        !scratch_leaf.exists(),
        "ordinary window close left ephemeral scratch leaf {} behind",
        scratch_leaf.display()
    );
    assert!(
        std::fs::read_dir(&runtime_dir).unwrap().next().is_none(),
        "ordinary window close left entries in {}: {:?}",
        runtime_dir.display(),
        std::fs::read_dir(&runtime_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect::<Vec<_>>()
    );

    assert_eq!(daemon.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// Real `keeper` binary (`unlock_mode` + `Mode::Shell` under Xvfb) unlocked via
/// the **paper recovery key `R`** (`E02-REQ-23`, `E02-REQ-25`) completely offline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_unlock_window_paper_recovery_key_opens_offline() {
    let Some(keeper) = real_keeper() else { return };
    let home = Home::new();
    let trap = NetworkTrap::start();
    let trap_url = format!("http://127.0.0.1:{}", trap.port);
    let (entry_p, recovery_r, db_key) = home.make_protected_vault(Some(&trap_url));
    let system = MockSystem::start().await;
    let mut holder = spawn_holder(&home, &system, true);

    let unlock_script = write_script(
        &home,
        "unlock-paper.js",
        &format!(
            r#"
(async () => {{
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const waitFor = async (fn, ms = 15000) => {{
    const end = Date.now() + ms;
    while (Date.now() < end) {{
      const v = fn();
      if (v) return v;
      await sleep(50);
    }}
    throw new Error("timeout");
  }};
  const setVal = (el, val) => {{
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setter.call(el, val);
    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
  }};

  const toRec = await waitFor(() => [...document.querySelectorAll("button")].find((b) => b.textContent.includes("Use the recovery key")));
  toRec.click();
  const recInput = await waitFor(() => document.querySelector('input[name="recovery-key"]'));
  if (recInput.type !== "password") throw new Error("recovery key input must be masked");
  setVal(recInput, {recovery_r:?});
  await sleep(50);
  document.querySelector('button[type="submit"]').click();
}})();
"#
        ),
    );
    let shell_script = write_script(
        &home,
        "shell-paper-probe.js",
        r#"
(async () => {
  const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
  if (invoke) {
    const state = await invoke("lock_state_get");
    let dbResult = "err";
    try {
      const drafts = await invoke("list_drafts");
      dbResult = Array.isArray(drafts) ? ("ok:" + drafts.length) : "not-array";
    } catch (err) {
      dbResult = "err:" + JSON.stringify(err);
    }
    await invoke("frontend_error_report", {
      source: "e2e.probe",
      message: "paper_unlocked state_locked=" + state.locked + " db=" + dbResult,
      stack: null,
    });
  }
})();
"#,
    );

    let mut daemon = spawn_keeperd(
        &home,
        Some(&system),
        &keeper,
        true,
        &[
            ("KEEPER_TEST_UNLOCK_SCRIPT", unlock_script.to_str().unwrap()),
            ("KEEPER_TEST_WEBVIEW_SCRIPT", shell_script.to_str().unwrap()),
        ],
    );

    let client = Client::connect(&home.data(), "real-r-test").await.unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    assert!(
        until(WINDOW_SOON, || {
            let lines = daemon.lines();
            lines.iter().any(|l| l.contains("a shell attached"))
                && lines
                    .iter()
                    .any(|l| l.contains("paper_unlocked state_locked=false db=ok:0"))
        }),
        "paper recovery key R did not open real Mode::Shell with unlocked SQLCipher stores: daemon={:?}\nholder={:?}",
        daemon.lines(),
        holder.lines()
    );
    // `AppState::new()` opens `archive.db` once at startup via `AccountManager::new()`;
    // resolve the EXACT `Mode::Shell` child PID from `keeperd`'s spawn log and
    // verify THAT specific process holds `archive.db` open (proves `keeper-keyed`
    // was unlocked BEFORE `AppState::new()`, catching M3).
    let shell_pid: u32 = daemon
        .lines()
        .iter()
        .rev()
        .find_map(|line| {
            if !line.contains("keeperd started keeper's window with one end of a socket pair") {
                return None;
            }
            let (_, after) = line.split_once("shell_pid=")?;
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().ok()
        })
        .unwrap_or_else(|| {
            panic!(
                "could not parse Mode::Shell shell_pid from daemon log: {:?}",
                daemon.lines()
            )
        });
    let daemon_kids = children(daemon.pid());
    assert!(
        daemon_kids.contains(&shell_pid),
        "parsed Mode::Shell pid {shell_pid} must be a live child of keeperd ({daemon_kids:?})"
    );
    let shell_store_fds = open_store_fds(shell_pid);
    assert!(
        shell_store_fds
            .iter()
            .any(|p| p.file_name().and_then(|n| n.to_str()) == Some("archive.db")),
        "Mode::Shell ({shell_pid}) must have unlocked archive.db during AppState::new() (open_store_fds={shell_store_fds:?})"
    );
    assert_eq!(trap.hits(), 0);

    let secrets = [entry_p.as_str(), recovery_r.as_str(), db_key.as_str()];
    for line in daemon.lines().iter().chain(holder.lines().iter()) {
        for secret in secrets {
            assert!(!line.contains(secret), "SECRET LEAKED IN LOG: {line}");
        }
    }
    let disk_leaks = find_files_containing(home.root.path(), &secrets, &[&unlock_script]);
    assert!(
        disk_leaks.is_empty(),
        "SECRET LEAKED TO DISK: {disk_leaks:?}"
    );

    assert_eq!(daemon.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// Real `Mode::Shell` started by an already-open `keeperd` (`E02-REQ-26`, Q3,
/// M4, M5): boots with `window.__KEEPER_WINDOW_LOCKED__ === true`, renders
/// `<LockGate />` (Screen 09, zero `<input>` elements), admits `lock_state_get`
/// and `lock_window_unlock` (honest Story 2.5 refusal), and REJECTS every other
/// IPC command (`capabilities`, `app_ping`) with `window_locked`!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_shell_started_by_open_keeperd_boots_locked_and_refuses_ipc() {
    let Some(keeper) = real_keeper() else { return };
    let home = Home::new();
    let (entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    let system = MockSystem::start().await;
    let mut holder = spawn_holder(&home, &system, true);

    // Unlock `keeper-key` cleanly via headless fake peer, then restart `keeperd` with real `keeper`.
    let (wrapper, peer_log) = home.write_fake_peer_wrapper("unlock", &entry_p, None);
    let mut daemon1 = spawn_keeperd(&home, Some(&system), &wrapper, true, &[]);
    let client = Client::connect(&home.data(), "seed-open").await.unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);
    assert!(until(SOON, || {
        read_peer_lines(&peer_log)
            .iter()
            .any(|l| l == "unlock reply=Opened")
    }));
    assert_eq!(daemon1.terminate().code(), Some(0));

    // Now start `keeperd` pointing at the REAL `keeper` binary while `keeper-key` holds `K`.
    let locked_probe_script = write_script(
        &home,
        "locked-shell-probe.js",
        r#"
(async () => {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const waitFor = async (fn, ms = 15000) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const v = fn();
      if (v) return v;
      await sleep(50);
    }
    throw new Error("timeout waiting for locked DOM");
  };
  await waitFor(() => document.querySelector("h1")?.textContent === "Window locked");
  const flag = window.__KEEPER_WINDOW_LOCKED__ === true;
  const heading = document.querySelector("h1")?.textContent || "";
  const inputs = document.querySelectorAll("input, textarea").length;
  const invoke = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke;
  const state = await invoke("lock_state_get");
  const answer = await invoke("lock_window_unlock");
  let refusedReason = "NOT_REFUSED";
  try {
    await invoke("capabilities");
  } catch (err) {
    refusedReason = (err && err.reason) || String(err);
  }
  // Also try `frontend_error_report`: MUST be refused with window_locked too (logs in window_gate)!
  let reportRefused = "NOT_REFUSED";
  try {
    await invoke("frontend_error_report", { source: "e2e", message: "blocked", stack: null });
  } catch (err) {
    reportRefused = (err && err.reason) || String(err);
  }
  if (!flag || heading !== "Window locked" || inputs !== 0 || !state.locked || answer.unlocked || refusedReason !== "window_locked" || reportRefused !== "window_locked") {
    throw new Error(JSON.stringify({ flag, heading, inputs, state, answer, refusedReason, reportRefused }));
  }
  // Emit post-validation sentinel ONLY after every DOM & IPC assertion passed.
  await invoke("e2e_locked_dom_verified").catch(() => {});
})();
"#,
    );

    let mut daemon2 = spawn_keeperd(
        &home,
        Some(&system),
        &keeper,
        true,
        &[(
            "KEEPER_TEST_WEBVIEW_SCRIPT",
            locked_probe_script.to_str().unwrap(),
        )],
    );
    assert!(
        until(SOON, || {
            let (code, doc, _) = home.cli_json(&["app", "version"]);
            code == Some(0) && doc["version"].is_string()
        }),
        "restarted open keeperd did not answer app.version: {:?}",
        daemon2.lines()
    );

    let client = Client::connect(&home.data(), "open-locked-window")
        .await
        .unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    // Wait for `window_gate::gate` refusals of `capabilities`, `frontend_error_report`,
    // AND the post-DOM-validation sentinel `e2e_locked_dom_verified`!
    assert!(
        until(WINDOW_SOON, || {
            let lines = daemon2.lines();
            lines.iter().any(|l| l.contains("a shell attached"))
                && lines.iter().any(|l| {
                    l.contains("ipc: invoke refused while window is locked")
                        && l.contains("capabilities")
                })
                && lines.iter().any(|l| {
                    l.contains("ipc: invoke refused while window is locked")
                        && l.contains("frontend_error_report")
                })
                && lines.iter().any(|l| {
                    l.contains("ipc: invoke refused while window is locked")
                        && l.contains("e2e_locked_dom_verified")
                })
        }),
        "locked Mode::Shell did not complete DOM validation and refuse gated IPC with window_locked (M4/M5!): {:?}",
        daemon2.lines()
    );

    assert_eq!(daemon2.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// AD-17 / Q6 / M6: real `keeper-key`, protected `keeperd`, `unlock_mode`, AND
/// `Mode::Shell` processes ALL enforce `PR_SET_DUMPABLE = 0` and
/// `RLIMIT_CORE = 0` when `KEEPER_TEST_DUMPABLE` is absent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_unlock_window_is_non_dumpable_without_test_seam() {
    let Some(keeper) = real_keeper() else { return };
    let home = Home::new();
    let (entry_p, _recovery_r, _db_key) = home.make_protected_vault(None);
    let system = MockSystem::start().await;

    // Wait briefly so the test inspects `unlock_mode`'s `/proc/<pid>` before
    // submitting `P` and transitioning to the real `Mode::Shell` process.
    let unlock_script = write_script(
        &home,
        "unlock-dumpable-submit.js",
        &format!(
            r#"
(async () => {{
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const waitFor = async (fn, ms = 15000) => {{
    const end = Date.now() + ms;
    while (Date.now() < end) {{
      const v = fn();
      if (v) return v;
      await sleep(50);
    }}
    throw new Error("timeout");
  }};
  const setVal = (el, val) => {{
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setter.call(el, val);
    el.dispatchEvent(new Event("input", {{ bubbles: true }}));
  }};

  const input = await waitFor(() => document.querySelector('input[name="password"]'));
  await sleep(1500);
  setVal(input, {entry_p:?});
  await sleep(50);
  document.querySelector('button[type="submit"]').click();
}})();
"#
        ),
    );

    let mut holder = spawn_holder(&home, &system, false);
    let mut daemon = spawn_keeperd(
        &home,
        Some(&system),
        &keeper,
        false,
        &[("KEEPER_TEST_UNLOCK_SCRIPT", unlock_script.to_str().unwrap())],
    );

    let client = Client::connect(&home.data(), "dumpable-test")
        .await
        .unwrap();
    assert_eq!(
        client.open_window(None).await.unwrap(),
        json!({"window": "started"})
    );
    drop(client);

    assert!(
        until(WINDOW_SOON, || daemon.said("unlock.ready")),
        "unlock_mode did not reach unlock.ready: {:?}",
        daemon.lines()
    );
    let kids = children(daemon.pid());
    assert_eq!(kids.len(), 1, "expected 1 unlock child, got {kids:?}");
    let unlock_pid = kids[0];
    assert_non_dumpable_zero_core(unlock_pid, "unlock_mode");
    assert_non_dumpable_zero_core(daemon.pid(), "protected keeperd");
    assert_non_dumpable_zero_core(holder.pid(), "keeper-key");

    // Now wait for `unlock-dumpable-submit.js` to unlock and spawn real `Mode::Shell`,
    // and assert `PR_SET_DUMPABLE = 0` + `RLIMIT_CORE = 0` on `Mode::Shell` too!
    assert!(
        until(WINDOW_SOON, || daemon.said("a shell attached")),
        "Mode::Shell did not attach during non-dumpable check: {:?}",
        daemon.lines()
    );
    let mut shell_pid = None;
    assert!(
        until(SOON, || {
            shell_pid = children(daemon.pid())
                .into_iter()
                .find(|&pid| pid != unlock_pid);
            shell_pid.is_some()
        }),
        "expected Mode::Shell child pid distinct from unlock_pid={unlock_pid}, got {:?}",
        children(daemon.pid())
    );
    assert_non_dumpable_zero_core(shell_pid.unwrap(), "Mode::Shell");

    assert_eq!(daemon.terminate().code(), Some(0));
    assert_eq!(holder.terminate().code(), Some(0));
}

/// Fail-closed check: passing an unexpected `KEEPER_SHELL_KEY_FD` to the real
/// `keeper` binary on a `Never` (unprotected) data directory exits non-zero.
#[test]
fn real_keeper_fails_closed_on_stray_key_fd_in_never_mode() {
    let Some(keeper) = real_keeper() else { return };
    let home = Home::new();

    let py = r#"
import os, socket, subprocess, sys
keeper = sys.argv[1]
s1, s2 = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
r, w = os.pipe()
os.close(w)
os.set_inheritable(s2.fileno(), True)
os.set_inheritable(r, True)
env = dict(os.environ)
env["KEEPER_SHELL_FD"] = str(s2.fileno())
env["KEEPER_SHELL_KEY_FD"] = str(r)
res = subprocess.run([keeper], env=env, pass_fds=(s2.fileno(), r))
sys.exit(res.returncode)
"#;
    let mut cmd = Command::new("python3");
    cmd.args(["-c", py])
        .arg(&keeper)
        .env_clear()
        .env("HOME", home.root.path())
        .env("XDG_DATA_HOME", home.root.path())
        .env("XDG_CONFIG_HOME", home.config())
        .env("XDG_CACHE_HOME", home.cache())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("NO_AT_BRIDGE", "1");
    for pass in [
        "DISPLAY",
        "XAUTHORITY",
        "GDK_BACKEND",
        "LIBGL_ALWAYS_SOFTWARE",
        "WEBKIT_DISABLE_DMABUF_RENDERER",
    ] {
        if let Some(val) = std::env::var_os(pass) {
            cmd.env(pass, val);
        }
    }
    let out = cmd.output().expect("keeper runs via python3 pass_fds");
    assert!(
        !out.status.success(),
        "real keeper must fail closed on stray KEEPER_SHELL_KEY_FD in Never mode! stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}
