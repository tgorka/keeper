//! 123.3-AC2 (other owner) and 123.3-AC3 (root client x1000, second user) with real users through sudo; env-gated.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::common;

use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use common::{data_dir, id, limits, serve, Counts, Fixture, FixtureDispatch};
use keeper_wire::{Hooks, ServeError, Server};
use keeper_wire_api::place::{effective_uid, socket_path};
use keeper_wire_api::DataLock;
use serde_json::json;

const PREFIX: &str = "SUDO-PEER ";
const HELPER_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(5);

fn gate() -> Option<String> {
    let enabled = std::env::var("KEEPER_WIRE_SUDO_TESTS").ok().as_deref() == Some("1");
    let second_user = std::env::var("KEEPER_WIRE_SECOND_USER")
        .ok()
        .filter(|u| !u.is_empty());
    let Some(user) = second_user.filter(|_| enabled) else {
        eprintln!(
            "skipped: set KEEPER_WIRE_SUDO_TESTS=1 and KEEPER_WIRE_SECOND_USER \
             (passwordless sudo, not root)"
        );
        return None;
    };
    assert_ne!(effective_uid(), 0, "run as a non-root user with sudo");
    let status = Command::new("sudo")
        .args(["-n", "true"])
        .status()
        .expect("failed to run `sudo -n true`");
    assert!(
        status.success(),
        "passwordless sudo (`sudo -n true`) failed: {status}"
    );
    Some(user)
}

fn start_in(dir: &Path) -> Result<(Arc<DataLock>, Server), ServeError> {
    let lock = Arc::new(DataLock::acquire(dir, "sudo_peer test").unwrap());
    let fixture = Fixture::new(1);
    let server = Server::start(
        Arc::clone(&lock),
        Arc::new(FixtureDispatch(fixture)),
        limits(),
        Hooks::default(),
    )?;
    Ok((lock, server))
}

fn env_arg(key: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(key);
    arg.push("=");
    arg.push(path.as_os_str());
    arg
}

fn sudo_chown(owner: &str, path: &Path) {
    let output = Command::new("sudo")
        .args(["-n", "chown", owner])
        .arg(path)
        .output()
        .expect("failed to run `sudo -n chown`");
    assert!(
        output.status.success(),
        "sudo chown {owner} {} failed: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn uid_of(user: &str) -> u32 {
    let output = Command::new("id")
        .args(["-u", user])
        .output()
        .expect("failed to run `id -u`");
    assert!(
        output.status.success(),
        "id -u {user} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u32>()
        .expect("non-numeric uid from `id -u`")
}

struct RestoreOwnerGuard {
    dir: PathBuf,
    uid: u32,
}

impl RestoreOwnerGuard {
    fn new(dir: &Path, uid: u32) -> Self {
        Self {
            dir: dir.to_path_buf(),
            uid,
        }
    }
}

impl Drop for RestoreOwnerGuard {
    fn drop(&mut self) {
        let owner = self.uid.to_string();
        let _ = Command::new("sudo")
            .args(["-n", "chown", "-R", &owner])
            .arg(&self.dir)
            .status();
    }
}

struct Helper {
    _exe_dir: tempfile::TempDir,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    stderr: Arc<Mutex<String>>,
}

impl Helper {
    fn spawn(user: &str, mode: &str, socket: &Path, data_dir: &Path) -> Self {
        let exe_dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(exe_dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let exe_copy = exe_dir.path().join("sudo_peer_helper");
        let current = std::env::current_exe().unwrap();
        std::fs::copy(&current, &exe_copy).unwrap();
        std::fs::set_permissions(&exe_copy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut child = Command::new("sudo")
            .args(["-n", "-u", user, "env"])
            .arg(format!("KEEPER_WIRE_SUDO_HELPER={mode}"))
            .arg(env_arg("KEEPER_WIRE_SUDO_SOCKET", socket))
            .arg(env_arg("KEEPER_WIRE_SUDO_DATA", data_dir))
            .arg(&exe_copy)
            .args([
                "--exact",
                "sudo_peer::sudo_peer_helper_entry",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("failed to spawn sudo helper as {user}: {e}"));

        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr_pipe = child.stderr.take().unwrap();

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                // libtest prints `test sudo_peer_helper_entry ... ` with no newline before the
                // helper's first line, so the prefix may sit mid-line.
                if let Some(rest) = line.find(PREFIX).map(|at| &line[at + PREFIX.len()..]) {
                    if tx.send(rest.to_owned()).is_err() {
                        break;
                    }
                }
            }
        });

        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&stderr);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr_pipe);
            let mut buf = String::new();
            while reader.read_line(&mut buf).unwrap_or(0) > 0 {
                if let Ok(mut guard) = stderr_sink.lock() {
                    guard.push_str(&buf);
                }
                buf.clear();
            }
        });

        Self {
            _exe_dir: exe_dir,
            child,
            stdin: Some(stdin),
            lines: rx,
            stderr,
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("helper stdin closed");
        if let Err(e) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
            panic!(
                "failed sending `{line}` to sudo helper: {e}; stderr:\n{}",
                self.stderr_text()
            );
        }
    }

    fn next(&mut self) -> String {
        match self.lines.recv_timeout(HELPER_TIMEOUT) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!(
                    "timed out after {}s waiting for SUDO-PEER line; stderr:\n{}",
                    HELPER_TIMEOUT.as_secs(),
                    self.stderr_text()
                );
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = self.child.wait().ok();
                panic!(
                    "sudo helper exited ({status:?}) before sending SUDO-PEER line; stderr:\n{}",
                    self.stderr_text()
                );
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn sudo_peer_helper_entry() {
    let Ok(mode) = std::env::var("KEEPER_WIRE_SUDO_HELPER") else {
        return;
    };
    let socket = PathBuf::from(std::env::var_os("KEEPER_WIRE_SUDO_SOCKET").unwrap());
    let data = PathBuf::from(std::env::var_os("KEEPER_WIRE_SUDO_DATA").unwrap());

    let hello = "{\"type\":\"hello\",\"wire\":[\"keeper.wire.v1\"],\"client\":\"sudo/1\"}\n";
    let call = "{\"type\":\"call\",\"call_id\":\"00000000-0000-4000-8000-000000000001\",\
                \"operation\":\"fx.echo\",\"input\":{}}\n";

    match mode.as_str() {
        "loop" => {
            let mut payload = Vec::with_capacity(hello.len() + call.len());
            payload.extend_from_slice(hello.as_bytes());
            payload.extend_from_slice(call.as_bytes());
            let stdin = std::io::stdin();
            for line in BufReader::new(stdin.lock()).lines() {
                let Ok(line) = line else {
                    break;
                };
                match line.trim() {
                    "quit" => break,
                    "go" => {}
                    _ => continue,
                }
                match UnixStream::connect(&socket) {
                    Err(e) => println!("{PREFIX}err {:?}", e.kind()),
                    Ok(mut stream) => {
                        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                        match stream.write_all(&payload) {
                            Ok(()) => {}
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
                                ) => {}
                            Err(e) => {
                                println!("{PREFIX}err {:?}", e.kind());
                                continue;
                            }
                        }
                        let mut buf = Vec::new();
                        match stream.read_to_end(&mut buf) {
                            Ok(n) => println!("{PREFIX}ok {n}"),
                            Err(e) if e.kind() == ErrorKind::ConnectionReset && buf.is_empty() => {
                                println!("{PREFIX}reset");
                            }
                            Err(_) if !buf.is_empty() => println!("{PREFIX}ok {}", buf.len()),
                            Err(e) => println!("{PREFIX}err {:?}", e.kind()),
                        }
                    }
                }
            }
        }
        "dial" => {
            match std::fs::symlink_metadata(&data) {
                Ok(_) => println!("{PREFIX}data ok"),
                Err(e) => println!("{PREFIX}data err {:?}", e.kind()),
            }
            match UnixStream::connect(&socket) {
                Err(e) => println!(
                    "{PREFIX}connect err {:?} {}",
                    e.kind(),
                    e.raw_os_error().unwrap_or(-1)
                ),
                Ok(mut stream) => {
                    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    let _ = stream.write_all(hello.as_bytes());
                    let mut buf = Vec::new();
                    let _ = stream.read_to_end(&mut buf);
                    println!("{PREFIX}connect ok {}", buf.len());
                }
            }
        }
        other => panic!("unknown KEEPER_WIRE_SUDO_HELPER mode: {other}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn root_client_is_dropped_unread_and_unwritten_interleaved_1000_times() {
    let Some(_) = gate() else {
        return;
    };

    let served = serve(limits(), Hooks::default());
    let mut helper = Helper::spawn("root", "loop", &served.socket(), served.dir.path());

    for i in 0..1000usize {
        helper.send("go");
        let resp = helper.next();
        assert!(
            resp == "ok 0" || resp == "reset",
            "iter {i}: expected `ok 0` or `reset`, got `{resp}`"
        );

        let mut ok = served.raw().await;
        let ok_id = id();
        ok.call(&ok_id, "fx.echo", json!({"i": i})).await;
        let reply = ok.terminal(&ok_id, &mut Vec::new()).await;
        assert_eq!(reply["type"], "reply");
        assert_eq!(reply["output"], json!({"i": i}));
    }

    helper.send("quit");
    assert_eq!(Counts::get(&served.fixture.counts.calls), 1000);

    let mut final_raw = served.raw().await;
    let final_id = id();
    final_raw
        .call(&final_id, "fx.echo", json!({"final": true}))
        .await;
    let reply = final_raw.terminal(&final_id, &mut Vec::new()).await;
    assert_eq!(reply["type"], "reply");
    assert_eq!(reply["output"], json!({"final": true}));
    assert_eq!(Counts::get(&served.fixture.counts.calls), 1001);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_user_cannot_connect() {
    let Some(second_user) = gate() else {
        return;
    };

    let served = serve(limits(), Hooks::default());
    std::fs::set_permissions(served.dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Helper::spawn(&second_user, "dial", &served.socket(), served.dir.path());
    assert_eq!(helper.next(), "data ok");
    let connect_line = helper.next();
    assert!(
        connect_line.starts_with("connect err PermissionDenied"),
        "expected `connect err PermissionDenied...`, got `{connect_line}`"
    );

    let wire_meta = std::fs::metadata(served.dir.path().join("wire")).unwrap();
    assert_eq!(wire_meta.mode() & 0o777, 0o700);
    let sock_meta = std::fs::metadata(served.socket()).unwrap();
    assert_eq!(sock_meta.mode() & 0o777, 0o600);

    assert_eq!(Counts::get(&served.fixture.counts.calls), 0);

    let mut ok = served.raw().await;
    let ok_id = id();
    ok.call(&ok_id, "fx.echo", json!({"owner": true})).await;
    let reply = ok.terminal(&ok_id, &mut Vec::new()).await;
    assert_eq!(reply["type"], "reply");
    assert_eq!(reply["output"], json!({"owner": true}));
    assert_eq!(Counts::get(&served.fixture.counts.calls), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_dir_of_another_owner_is_refused_and_left() {
    let Some(second_user) = gate() else {
        return;
    };
    let me = effective_uid();

    for owner in [second_user.as_str(), "root"] {
        let dir = data_dir();
        let restore = RestoreOwnerGuard::new(dir.path(), me);

        let wire_dir = dir.path().join("wire");
        std::fs::create_dir(&wire_dir).unwrap();
        std::fs::set_permissions(&wire_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        sudo_chown(owner, &wire_dir);

        let err = start_in(dir.path())
            .err()
            .expect("wire dir of another owner must be refused");
        assert_eq!(err.code(), "wire_dir_unsafe", "{err}");

        let wire_meta = std::fs::symlink_metadata(&wire_dir).unwrap();
        assert_eq!(wire_meta.uid(), uid_of(owner));

        // Restore ownership before statting inside the 0700 wire/ dir so lstat
        // observes NotFound rather than PermissionDenied.
        drop(restore);
        let sock_err = std::fs::symlink_metadata(socket_path(dir.path()))
            .expect_err("wire.sock must not exist");
        assert_eq!(sock_err.kind(), ErrorKind::NotFound);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn data_dir_of_another_owner_is_refused() {
    let Some(second_user) = gate() else {
        return;
    };
    let me = effective_uid();

    let dir = tempfile::tempdir().unwrap();
    let _restore = RestoreOwnerGuard::new(dir.path(), me);
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    sudo_chown(&second_user, dir.path());

    let err = DataLock::acquire(dir.path(), "sudo test")
        .expect_err("data dir of another owner must be refused");
    assert_eq!(err.code(), "data_dir_unsafe", "{err}");

    let lock_err = std::fs::symlink_metadata(dir.path().join("keeper.lock"))
        .expect_err("keeper.lock must not exist");
    assert_eq!(lock_err.kind(), ErrorKind::NotFound);
}
