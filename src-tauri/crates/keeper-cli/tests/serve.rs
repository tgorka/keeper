//! 123.3-AC4, AC6, AC7, AC13 and 123.4-AC13 (serve): process tests for
//! `keeper-cli serve --state <dir>`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(target_os = "linux")]

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead as _, BufReader};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use keeper_runtime_api::Effect;
use keeper_wire_api::client::Client;
use keeper_wire_api::{Code, Describe, Door};
use serde_json::{json, Value};

mod reaped;
use reaped::Reaped;

const URL: &str = "http://127.0.0.1:9/";
const WAIT_SERVING_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

fn serve_cmd(state: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_keeper-cli"));
    cmd.args(["--json", "serve", "--state"])
        .arg(state)
        .args([
            "--url",
            URL,
            "--database",
            "d1",
            "--actor",
            "a1",
            "--client",
            "c1",
        ])
        .env("KEEPER_GRAPH_TOKEN", "t");
    cmd
}

fn spawn_serve(state: &Path) -> Reaped {
    Reaped(
        serve_cmd(state)
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn keeper-cli serve"),
    )
}

fn read_first_line(child: &mut Child, timeout: Duration) -> String {
    let stdout = child.stdout.take().expect("child stdout piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let res = reader.read_line(&mut line).map(|_| line);
        let _ = tx.send(res);
    });
    rx.recv_timeout(timeout)
        .expect("timed out waiting for stdout line from keeper-cli serve")
        .expect("read stdout line")
}

fn wait_serving(child: &mut Child) -> String {
    let line = read_first_line(child, WAIT_SERVING_TIMEOUT);
    let value: Value = serde_json::from_str(line.trim())
        .unwrap_or_else(|e| panic!("invalid json line {line:?}: {e}"));
    assert_eq!(
        value["ok"],
        Value::Bool(true),
        "expected serving ok=true, got: {value}"
    );
    value["serving"]
        .as_str()
        .expect("serving socket path string")
        .to_owned()
}

fn wait_exit(child: &mut Child, timeout: Duration) -> ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait child") {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for child pid {} to exit",
            child.id()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn send_signal(pid: u32, sig: &str) {
    let status = Command::new("kill")
        .args([sig, &pid.to_string()])
        .status()
        .expect("invoke kill");
    assert!(status.success(), "kill {sig} {pid} failed: {status}");
}

fn stop(child: &mut Child) -> ExitStatus {
    send_signal(child.id(), "-TERM");
    wait_exit(child, WAIT_EXIT_TIMEOUT)
}

fn run_to_exit(state: &Path, timeout: Duration) -> (ExitStatus, String) {
    let mut child = spawn_serve(state);
    let line = read_first_line(&mut child, timeout);
    let status = wait_exit(&mut child, timeout);
    (status, line)
}

fn fresh_state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    dir
}

fn sorted_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn process_socket_inodes(pid: u32) -> HashSet<String> {
    let fd_dir = format!("/proc/{pid}/fd");
    let mut inodes = HashSet::new();
    for entry in fs::read_dir(&fd_dir).unwrap_or_else(|e| panic!("read {fd_dir}: {e}")) {
        let Ok(entry) = entry else { continue };
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let Some(target_str) = target.to_str() else {
            continue;
        };
        if let Some(inode) = target_str
            .strip_prefix("socket:[")
            .and_then(|s| s.strip_suffix(']'))
        {
            inodes.insert(inode.to_owned());
        }
    }
    inodes
}

fn read_proc_net(path: &str) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => panic!("read {path}: {err}"),
    }
}

#[test]
fn ac4_one_listener_100_rounds() {
    for round in 0..100 {
        let dir = fresh_state_dir();
        let mut c1 = spawn_serve(dir.path());
        let mut c2 = spawn_serve(dir.path());

        let out1 = c1.stdout.take().expect("c1 stdout");
        let out2 = c2.stdout.take().expect("c2 stdout");
        let (tx, rx) = mpsc::channel();
        for (idx, stdout) in [(0usize, out1), (1usize, out2)] {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let res = reader.read_line(&mut line).map(|_| line);
                let _ = tx.send((idx, res));
            });
        }
        drop(tx);

        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        let mut lines = [None, None];
        for _ in 0..2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let (idx, res) = rx
                .recv_timeout(remaining)
                .unwrap_or_else(|e| panic!("round {round}: timed out reading stdout: {e}"));
            lines[idx] = Some(res.expect("read line"));
        }

        let v0: Value = serde_json::from_str(lines[0].as_deref().unwrap().trim()).unwrap();
        let v1: Value = serde_json::from_str(lines[1].as_deref().unwrap().trim()).unwrap();

        let (winner, winner_val, loser, loser_val) = match (v0["ok"].as_bool(), v1["ok"].as_bool())
        {
            (Some(true), Some(false)) => (&mut c1, v0, &mut c2, v1),
            (Some(false), Some(true)) => (&mut c2, v1, &mut c1, v0),
            _ => panic!("round {round}: expected one winner and one loser, got v0={v0}, v1={v1}"),
        };

        assert_eq!(
            loser_val["error"], "data_dir_locked",
            "round {round}: unexpected loser error: {loser_val}"
        );
        let loser_status = wait_exit(loser, WAIT_SERVING_TIMEOUT);
        assert_eq!(
            loser_status.code(),
            Some(3),
            "round {round}: loser exit status: {loser_status}"
        );

        let serving_path = winner_val["serving"].as_str().expect("serving path");
        let winner_status = stop(winner);
        assert_eq!(
            winner_status.code(),
            Some(0),
            "round {round}: winner exit status: {winner_status}"
        );
        assert!(
            !Path::new(serving_path).exists(),
            "round {round}: socket path still exists after SIGTERM: {serving_path}"
        );
    }
}

#[tokio::test]
async fn ac4_stale_socket_100_rounds() {
    let dir = fresh_state_dir();
    let mut server = spawn_serve(dir.path());
    let mut sock_path = wait_serving(&mut server);

    for round in 0..100 {
        send_signal(server.id(), "-KILL");
        let _ = wait_exit(&mut server, WAIT_EXIT_TIMEOUT);
        assert!(
            Path::new(&sock_path).exists(),
            "round {round}: socket file should remain after SIGKILL: {sock_path}"
        );

        server = spawn_serve(dir.path());
        sock_path = wait_serving(&mut server);

        let client = Client::connect(dir.path(), "test")
            .await
            .unwrap_or_else(|e| panic!("round {round}: connect failed: {e:?}"));
        let version = client
            .call("app.version", json!({}), Default::default())
            .await
            .unwrap_or_else(|e| panic!("round {round}: app.version failed: {e:?}"));
        assert!(
            version.is_object(),
            "round {round}: expected object from app.version, got {version}"
        );
        drop(client);
    }

    let status = stop(&mut server);
    assert_eq!(status.code(), Some(0), "final SIGTERM status: {status}");
}

#[test]
fn ac4_wire_path_occupied() {
    let dir = fresh_state_dir();
    let wire_dir = dir.path().join("wire");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&wire_dir)
        .expect("create wire dir");
    fs::set_permissions(&wire_dir, fs::Permissions::from_mode(0o700)).expect("chmod wire 0700");
    let sock = wire_dir.join("wire.sock");
    fs::write(&sock, b"keep").expect("write occupied file");

    let (status, line) = run_to_exit(dir.path(), WAIT_SERVING_TIMEOUT);
    assert_eq!(
        status.code(),
        Some(3),
        "expected exit 3, got {status}; line={line}"
    );
    let value: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(value["ok"], Value::Bool(false));
    assert_eq!(value["error"], "wire_path_occupied");
    assert_eq!(fs::read(&sock).expect("read occupied file"), b"keep");
}

#[test]
fn ac4_held_lock_touches_nothing() {
    let dir = fresh_state_dir();
    fs::write(
        dir.path().join(".keeper-cli"),
        "keeper-cli state directory\n",
    )
    .expect("write marker");
    let lock_path = dir.path().join("keeper.lock");
    fs::write(&lock_path, "").expect("create lock file");
    fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600)).expect("chmod lock 0600");

    // Held exclusively (`flock(2)`, as the CLI's lock is) by this process until
    // dropped; the descriptor is close-on-exec, so the CLI never inherits it.
    let holder = fs::File::options()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open lock file");
    holder.try_lock().expect("flock did not acquire lock");

    let (status, line) = run_to_exit(dir.path(), WAIT_SERVING_TIMEOUT);

    drop(holder);

    assert_eq!(
        status.code(),
        Some(3),
        "expected exit 3, got {status}; line={line}"
    );
    let value: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(value["ok"], Value::Bool(false));
    assert_eq!(value["error"], "data_dir_locked");
    assert!(
        !dir.path().join("wire").exists(),
        "wire/ must not exist when lock is held"
    );
}

/// 123.4 (MA/AD-5) on a `serve` with neither `--domain` nor `--writes`:
/// `decide` and `secret` operations answer exactly as an unknown id; a read
/// of an opened but unlisted domain is the same `NOT_FOUND`; every write is
/// refused with the `refuse` mode's sentence; `describe` lists every read and
/// write, each write `refused`, and no `decide` or `secret`.
#[tokio::test]
async fn ac6_serve_follows_the_wire_rule() {
    let dir = fresh_state_dir();
    // `d1` and, for `link.resolve`'s rows (whose grammar takes domain names
    // only, story D1.3), `drive1`: both opened, neither listed.
    let mut server = Reaped(
        serve_cmd(dir.path())
            .args(["--database", "drive1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn keeper-cli serve"),
    );
    let _sock = wait_serving(&mut server);

    let client = Client::connect(dir.path(), "test")
        .await
        .expect("connect to serve");

    let unknown_err = client
        .call("nope.nothing", json!({}), Default::default())
        .await
        .expect_err("nope.nothing must fail");
    assert_eq!(unknown_err.code, Code::NotFound);

    let target = json!({"target": {"server": URL, "domain": "d1"}});
    let mut reachable = vec![
        "app.capabilities".to_owned(),
        "app.domains".to_owned(),
        "app.health".to_owned(),
        "app.home".to_owned(),
        "app.modules".to_owned(),
        "app.version".to_owned(),
        // Story D1.3 (KD/AD-8): the `link` module's one read.
        keeper_link_api::RESOLVE.to_owned(),
    ];
    // 123.7-AC4: the accounts, jobs and files modules' operations follow the
    // same rule as the graph's: an unlisted domain is the bytes of an unknown
    // id, and a write is refused under `--writes refuse`.
    for spec in keeper_graph_api::OPERATIONS
        .iter()
        .chain(keeper_accounts_api::catalogue::OPERATIONS)
        .chain(keeper_jobs_api::catalogue::OPERATIONS)
        .chain(keeper_files_api::catalogue::OPERATIONS)
    {
        // A stream is followed, never called: its one item is the answer
        // (journey story 1.2's `graph.watch`).
        let answer = if spec.kind == keeper_runtime_api::Kind::Stream {
            let mut watching = client
                .watch(spec.id, target.clone(), Default::default())
                .await;
            tokio::time::timeout(Duration::from_secs(10), watching.next())
                .await
                .expect("the stream answers")
                .expect("one item")
        } else {
            client
                .call(spec.id, target.clone(), Default::default())
                .await
        };
        match spec.effect {
            // None of these modules declares a `present` operation (only
            // `a2ui` may, and `serve` composes no `a2ui` module): the arm
            // keeps the match whole.
            Effect::Present | Effect::Decide | Effect::Secret => {
                let err = answer.expect_err("present, decide and secret do not exist");
                assert_eq!(err, unknown_err, "{} differs from an unknown id", spec.id);
            }
            Effect::Read => {
                reachable.push(spec.id.to_owned());
                let err = answer.expect_err("an unlisted domain is not found");
                assert_eq!(err, unknown_err, "{} on an unlisted domain", spec.id);
            }
            Effect::Write => {
                reachable.push(spec.id.to_owned());
                let err = answer.expect_err("writes are refused");
                assert_eq!(err.code, Code::Refused, "{}: {err:?}", spec.id);
                assert_eq!(err.message, "this device's wire does not accept changes");
            }
        }
    }
    // E02-REQ-05: `serve` composes no `a2ui` module, so an `a2ui.*` present
    // id is the bytes of an unknown id, through either door.
    for door in [Door::Cli, Door::Mcp] {
        let options = keeper_wire_api::client::CallOptions {
            door: Some(door),
            ..Default::default()
        };
        let present = client
            .call(
                "a2ui.state_patch",
                json!({"surface_id": "orders", "patches": [{"path": "/state/x", "value": 1}]}),
                options,
            )
            .await
            .expect_err("serve lists no a2ui module");
        assert_eq!(present, unknown_err, "{door:?}");
    }
    // Journey E01-REQ-13: the river journey's reads of an opened but unlisted
    // domain, through the MCP door too, are the bytes of an unknown id —
    // with or without a node named.
    for door in [Door::Cli, Door::Mcp] {
        let options = keeper_wire_api::client::CallOptions {
            door: Some(door),
            ..Default::default()
        };
        for (id, input) in [
            ("graph.river", target.clone()),
            (
                "graph.river",
                json!({"target": {"server": URL, "domain": "d1"}, "focus": "01JF0000000000000000000001"}),
            ),
            (
                "graph.view_node",
                json!({"target": {"server": URL, "domain": "d1"}, "node": "01JF0000000000000000000001"}),
            ),
            // Journey story 1.2: the search, with or without a collection.
            (
                "graph.find",
                json!({"target": {"server": URL, "domain": "d1"}, "text": "harbor"}),
            ),
            (
                "graph.find",
                json!({"target": {"server": URL, "domain": "d1"}, "collection": "01JF0000000000000000000001"}),
            ),
        ] {
            let err = client
                .call(id, input, options.clone())
                .await
                .expect_err("an unlisted domain is not found");
            assert_eq!(err, unknown_err, "{id} over {door:?}");
        }
        // And the freshness stream: its one item is the same bytes.
        let mut watching = client
            .watch("graph.watch", target.clone(), options.clone())
            .await;
        let first = tokio::time::timeout(Duration::from_secs(10), watching.next())
            .await
            .expect("the stream answers")
            .expect("one item");
        assert_eq!(
            first.expect_err("an unlisted domain is not found"),
            unknown_err,
            "graph.watch over {door:?}"
        );
    }
    // Story D1.3, E01-REQ-12 (KD/AD-8): `link.resolve` of an opened but
    // unlisted domain (`drive1`) and of an unknown one — as a link and as a
    // view's focus — is the bytes of an unknown id through both doors; an app
    // link answers its kind.
    for door in [Door::Cli, Door::Mcp] {
        let options = keeper_wire_api::client::CallOptions {
            door: Some(door),
            ..Default::default()
        };
        for link in [
            keeper_link_api::node_link("drive1", "01JF0000000000000000000001"),
            keeper_link_api::path_link("drive1", "notes/journal"),
            keeper_link_api::node_link("elsewhere", "01JF0000000000000000000001"),
            keeper_link_api::view_link(
                "journey",
                Some(&keeper_link_api::node_link(
                    "drive1",
                    "01JF0000000000000000000001",
                )),
            ),
            keeper_link_api::view_link(
                "journey",
                Some(&keeper_link_api::node_link(
                    "elsewhere",
                    "01JF0000000000000000000001",
                )),
            ),
        ] {
            let err = client
                .call(
                    keeper_link_api::RESOLVE,
                    json!({"link": link}),
                    options.clone(),
                )
                .await
                .expect_err("an unlisted or unknown domain is not found");
            assert_eq!(err, unknown_err, "{link} over {door:?}");
        }
        let app = client
            .call(
                keeper_link_api::RESOLVE,
                json!({"link": "keeper://voice/talk"}),
                options.clone(),
            )
            .await
            .expect("an app link");
        assert_eq!(app, json!({"kind": "app_link"}), "{door:?}");
    }
    reachable.sort();

    let described = client
        .describe(Describe::default())
        .await
        .expect("describe");
    let mut described_ids: Vec<String> =
        described.operations.iter().map(|o| o.id.clone()).collect();
    described_ids.sort();
    assert_eq!(described_ids, reachable);
    for entry in &described.operations {
        let expected = (entry.effect == "write").then(|| "refused".to_owned());
        assert_eq!(entry.write_as, expected, "{}", entry.id);
    }

    let domains = client
        .call("app.domains", json!({}), Default::default())
        .await
        .expect("app.domains");
    assert_eq!(domains, json!({"domains": []}));

    let health = client
        .call("app.health", json!({}), Default::default())
        .await
        .expect("app.health");
    assert!(
        health.get("sentence").is_none_or(Value::is_null),
        "app.health must not expose a sentence, got: {health}"
    );

    drop(client);
    let status = stop(&mut server);
    assert_eq!(status.code(), Some(0), "SIGTERM status: {status}");
}

/// Run `serve` with `extra` arguments to its exit: (status, first line).
/// D-52, Companion E05 S5: `keeper-cli serve` hosts no messages module. A draft and
/// the operations about drafts are unknown ids through either door it has, nobody
/// names them, and no draft is kept in its state.
#[tokio::test]
async fn a_serve_takes_no_draft_of_a_message() {
    let dir = fresh_state_dir();
    let mut child = spawn_serve(dir.path());
    let _ = wait_serving(&mut child);
    let client = Client::connect(dir.path(), "drafts-test").await;
    let client = client.expect("connects");
    let through = |door| keeper_wire_api::client::CallOptions {
        door: Some(door),
        ..Default::default()
    };
    for door in [Door::Cli, Door::Mcp] {
        let unknown = client
            .call("messages.nope", json!({}), through(door))
            .await
            .expect_err("no such operation");
        assert_eq!(unknown.code, Code::NotFound);
        for (id, input) in [
            (
                "messages.draft",
                json!({"room": "matrix:roomid/a:example.org", "text": "hi"}),
            ),
            ("messages.drafts", json!({})),
            ("messages.next", json!({"revision": 0})),
            (
                "messages.settle",
                json!({"draft": "d1", "step": "discarded"}),
            ),
        ] {
            let refused = client.call(id, input, through(door)).await;
            assert_eq!(refused, Err(unknown.clone()), "{id} {door:?}");
        }
        let described = client
            .describe(Describe {
                door: Some(door),
                ..Describe::default()
            })
            .await
            .expect("describe");
        let named = described.operations.iter();
        assert!(!named
            .map(|entry| &entry.id)
            .any(|id| id.starts_with("messages.")));
    }
    assert!(!dir.path().join("wire/state.db").exists());
    assert!(stop(&mut child).success());
}

fn run_with(state: &Path, extra: &[&str]) -> (ExitStatus, Value) {
    let mut cmd = serve_cmd(state);
    cmd.args(extra).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = Reaped(cmd.spawn().expect("spawn keeper-cli serve"));
    let line = read_first_line(&mut child, WAIT_SERVING_TIMEOUT);
    let status = wait_exit(&mut child, WAIT_EXIT_TIMEOUT);
    (status, serde_json::from_str(&line).expect("one JSON line"))
}

/// 123.4-AC13 (CR-7): `--writes propose` exits `2` with its sentence, and
/// nothing is served.
#[test]
fn ac13_writes_propose_exits_2() {
    let dir = fresh_state_dir();
    let (status, line) = run_with(dir.path(), &["--writes", "propose"]);
    assert_eq!(status.code(), Some(2), "{line}");
    assert_eq!(line["detail"], "proposals made here could not be decided");
    assert!(!keeper_wire_api::socket_path(dir.path()).exists());
}

#[test]
fn node_context_rejects_other_write_modes_before_claiming_state() {
    for mode in ["apply", "propose"] {
        let dir = fresh_state_dir();
        let (status, line) = run_with(dir.path(), &["--node-context", "--writes", mode]);
        assert_eq!(status.code(), Some(2), "{line}");
        assert_eq!(line["ok"], false);
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }
}

/// 123.4-AC13 (DR-5, MA/OQ-3): a `--domain` that may not be listed exits
/// `3` with its sentence: one whose directory never reached this state, and
/// one not opened here at all.
#[test]
fn ac13_a_domain_that_may_not_be_listed_exits_3() {
    for (domain, sentence) in [
        (
            "d1",
            "d1 cannot be served: this domain's directory has not reached this device yet",
        ),
        (
            "elsewhere",
            "elsewhere cannot be served: it is not opened here",
        ),
    ] {
        let dir = fresh_state_dir();
        let (status, line) = run_with(dir.path(), &["--domain", domain]);
        assert_eq!(status.code(), Some(3), "{line}");
        assert_eq!(line["detail"], sentence);
        assert!(!keeper_wire_api::socket_path(dir.path()).exists());
    }
}

#[test]
fn ac7_no_network_listener() {
    let dir = fresh_state_dir();
    let mut server = spawn_serve(dir.path());
    let serving = wait_serving(&mut server);
    let pid = server.id();

    let inodes = process_socket_inodes(pid);
    assert!(
        !inodes.is_empty(),
        "expected at least one socket fd for serve pid {pid}"
    );

    for tcp_path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Some(content) = read_proc_net(tcp_path) else {
            continue;
        };
        for line in content.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() <= 9 {
                continue;
            }
            if inodes.contains(cols[9]) {
                assert_ne!(
                    cols[3], "0A",
                    "serve pid {pid} has a TCP LISTEN socket in {tcp_path}: {line}"
                );
            }
        }
    }

    for udp_path in ["/proc/net/udp", "/proc/net/udp6"] {
        let Some(content) = read_proc_net(udp_path) else {
            continue;
        };
        for line in content.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() <= 9 {
                continue;
            }
            assert!(
                !inodes.contains(cols[9]),
                "serve pid {pid} has a UDP socket in {udp_path}: {line}"
            );
        }
    }

    let unix_content = fs::read_to_string("/proc/net/unix").expect("read /proc/net/unix");
    let mut listening_paths = Vec::new();
    for line in unix_content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 7 {
            continue;
        }
        let flags = cols[3];
        let inode = cols[6];
        if !inodes.contains(inode) {
            continue;
        }
        let path = if cols.len() >= 8 {
            cols[7..].join(" ")
        } else {
            String::new()
        };
        assert!(
            !path.starts_with('@'),
            "serve pid {pid} has an abstract unix socket: {line}"
        );
        if flags == "00010000" {
            listening_paths.push(path);
        }
    }

    let expected_sock = dir.path().join("wire").join("wire.sock");
    let expected_sock_str = expected_sock.to_string_lossy().into_owned();
    assert_eq!(serving, expected_sock_str);
    assert_eq!(
        listening_paths,
        vec![expected_sock_str],
        "expected exactly one listening unix socket for serve pid {pid}"
    );

    let status = stop(&mut server);
    assert_eq!(status.code(), Some(0), "SIGTERM status: {status}");
}

#[test]
fn ac13_state_marker() {
    // (a1) directory with keeper.db and no marker
    {
        let dir = fresh_state_dir();
        fs::write(dir.path().join("keeper.db"), b"").expect("create keeper.db");
        let before = sorted_entries(dir.path());

        let (status, line) = run_to_exit(dir.path(), WAIT_SERVING_TIMEOUT);
        assert_eq!(
            status.code(),
            Some(3),
            "expected exit 3 for keeper.db dir, got {status}; line={line}"
        );
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["ok"], Value::Bool(false));
        assert_eq!(value["error"], "state_not_ours");
        let detail = value["detail"].as_str().expect("detail string");
        assert!(
            detail.contains("This directory was not written by keeper-cli"),
            "unexpected detail: {detail}"
        );
        assert_eq!(sorted_entries(dir.path()), before);
    }

    // (a2) directory with hq/ and no marker
    {
        let dir = fresh_state_dir();
        fs::create_dir(dir.path().join("hq")).expect("create hq/");
        let before = sorted_entries(dir.path());

        let (status, line) = run_to_exit(dir.path(), WAIT_SERVING_TIMEOUT);
        assert_eq!(
            status.code(),
            Some(3),
            "expected exit 3 for hq/ dir, got {status}; line={line}"
        );
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["ok"], Value::Bool(false));
        assert_eq!(value["error"], "state_not_ours");
        let detail = value["detail"].as_str().expect("detail string");
        assert!(
            detail.contains("This directory was not written by keeper-cli"),
            "unexpected detail: {detail}"
        );
        assert_eq!(sorted_entries(dir.path()), before);
    }

    // (b) 113.5-style state directory without marker -> serves and writes .keeper-cli
    {
        let dir = fresh_state_dir();
        fs::write(dir.path().join("other.graph-queue"), b"").expect("create other.graph-queue");
        assert!(!dir.path().join(".keeper-cli").exists());

        let mut server = spawn_serve(dir.path());
        let _serving = wait_serving(&mut server);
        assert!(
            dir.path().join(".keeper-cli").exists(),
            ".keeper-cli marker must exist after serve claims 113.5 state dir"
        );

        let status = stop(&mut server);
        assert_eq!(status.code(), Some(0), "SIGTERM status: {status}");
    }
}

mod fresh_state_standin {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::io::{Read as _, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use keeper_graph::wire_host::Ineligible;
    use keeper_ports::server::ServerUrl;
    use keeper_ports::Unit;
    use keeper_wire_api::client::Client;
    use keeper_wire_api::Code;
    use serde_json::{json, Value};
    use ssp2::decode::WIRE_VERSION;
    use ssp2::model::{Change, Frame, LiveStatus, Message, MsgKind, Op, SubStatus};
    use ssp2::primitives::{RawJson, Writer};
    use ssp2::registration::{registration_digest, unit_id};
    use ssp2::segment::{
        encode_row, encode_rows_segment, Column, ColumnType, ColumnValue, RowsSegment, SegmentRow,
    };
    use ssp2::{decode_message, encode_message};

    use super::{
        fresh_state_dir, read_first_line, stop, wait_exit, wait_serving, Reaped, WAIT_EXIT_TIMEOUT,
        WAIT_SERVING_TIMEOUT,
    };

    const STANDIN_TOKEN: &str = "standin-serve-token";
    const ECHO_DIGEST: [u8; 32] = [7; 32];

    #[derive(Clone)]
    struct DomainSpec {
        kind: String,
        actors: Vec<String>,
        commit_seq: i64,
        live_commits: Vec<(i64, &'static str, Change)>,
        config: Vec<(String, String)>,
        unit_scopes: HashMap<String, Vec<(String, String)>>,
        seen_units: BTreeSet<Vec<(String, String)>>,
        seen_digests: Vec<[u8; 32]>,
        sync_requests: usize,
    }

    impl DomainSpec {
        fn new(kind: &str, actors: &[&str]) -> Self {
            Self {
                kind: kind.to_owned(),
                actors: actors.iter().map(|id| (*id).to_owned()).collect(),
                commit_seq: 1,
                live_commits: Vec::new(),
                config: Vec::new(),
                unit_scopes: HashMap::new(),
                seen_units: BTreeSet::new(),
                seen_digests: Vec::new(),
                sync_requests: 0,
            }
        }
    }

    struct Shared {
        domains: BTreeMap<String, DomainSpec>,
        discovery_requests: usize,
        operations: Vec<Value>,
        replies: std::collections::VecDeque<Value>,
    }

    struct StandInServer {
        addr: SocketAddr,
        shared: Arc<Mutex<Shared>>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl StandInServer {
        fn start(domains: &[(&str, &str, &[&str])]) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind stand-in server");
            let addr = listener.local_addr().expect("stand-in local addr");
            let mut map = BTreeMap::new();
            for &(name, kind, actors) in domains {
                map.insert(name.to_owned(), DomainSpec::new(kind, actors));
            }
            let shared = Arc::new(Mutex::new(Shared {
                domains: map,
                discovery_requests: 0,
                operations: Vec::new(),
                replies: Default::default(),
            }));
            let stop = Arc::new(AtomicBool::new(false));

            let shared_t = Arc::clone(&shared);
            let stop_t = Arc::clone(&stop);
            let thread = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop_t.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = stream else {
                        break;
                    };
                    let shared = Arc::clone(&shared_t);
                    std::thread::spawn(move || handle_connection(stream, &shared));
                }
            });

            Self {
                addr,
                shared,
                stop,
                thread: Some(thread),
            }
        }

        fn url(&self) -> String {
            format!("http://{}/", self.addr)
        }

        fn discovery_requests(&self) -> usize {
            self.shared.lock().unwrap().discovery_requests
        }

        fn sync_requests(&self, db: &str) -> usize {
            self.shared
                .lock()
                .unwrap()
                .domains
                .get(db)
                .map_or(0, |d| d.sync_requests)
        }

        fn seen_units(&self, db: &str) -> BTreeSet<Vec<(String, String)>> {
            self.shared
                .lock()
                .unwrap()
                .domains
                .get(db)
                .map(|d| d.seen_units.clone())
                .unwrap_or_default()
        }

        fn seen_digests(&self, db: &str) -> Vec<[u8; 32]> {
            self.shared
                .lock()
                .unwrap()
                .domains
                .get(db)
                .map(|d| d.seen_digests.clone())
                .unwrap_or_default()
        }

        fn add_person(&self, db: &str, actor_id: &str) {
            let mut guard = self.shared.lock().unwrap();
            let domain = guard.domains.get_mut(db).expect("known domain");
            domain.commit_seq += 1;
            let seq = domain.commit_seq;
            domain.actors.push(actor_id.to_owned());
            domain
                .live_commits
                .push((seq, "actors", encode_actor_change(db, actor_id, seq)));
        }

        /// The server writes `db`'s `config_values` row of `key`.
        fn put_config(&self, db: &str, key: &str, text: &str) {
            let mut guard = self.shared.lock().unwrap();
            let domain = guard.domains.get_mut(db).expect("known domain");
            domain.commit_seq += 1;
            let seq = domain.commit_seq;
            domain.config.retain(|(held, _)| held != key);
            domain.config.push((key.to_owned(), text.to_owned()));
            domain.live_commits.push((
                seq,
                "config_values",
                encode_config_change(db, key, text, seq),
            ));
        }
    }

    impl Drop for StandInServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = TcpStream::connect(self.addr);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn actors_columns() -> Vec<Column> {
        vec![
            Column {
                name: "id".into(),
                ty: ColumnType::String,
                nullable: false,
            },
            Column {
                name: "kind".into(),
                ty: ColumnType::String,
                nullable: false,
            },
            Column {
                name: "display_name".into(),
                ty: ColumnType::String,
                nullable: false,
            },
            Column {
                name: "family".into(),
                ty: ColumnType::String,
                nullable: true,
            },
            Column {
                name: "dir".into(),
                ty: ColumnType::String,
                nullable: false,
            },
            Column {
                name: "created_at_ms".into(),
                ty: ColumnType::Integer,
                nullable: false,
            },
            Column {
                name: "author_actor".into(),
                ty: ColumnType::String,
                nullable: false,
            },
            Column {
                name: "author_client".into(),
                ty: ColumnType::String,
                nullable: false,
            },
        ]
    }

    fn person_row(db: &str, actor_id: &str) -> Vec<Option<ColumnValue>> {
        vec![
            Some(ColumnValue::String(actor_id.to_owned())),
            Some(ColumnValue::String("person".to_owned())),
            Some(ColumnValue::String(actor_id.to_owned())),
            None,
            Some(ColumnValue::String(db.to_owned())),
            Some(ColumnValue::Integer(1)),
            Some(ColumnValue::String("server".to_owned())),
            Some(ColumnValue::String("server".to_owned())),
        ]
    }

    fn encode_actors_segment(schema_version: i32, db: &str, actors: &[String]) -> Vec<u8> {
        let rows: Vec<SegmentRow> = actors
            .iter()
            .map(|actor_id| SegmentRow {
                server_version: 1,
                values: person_row(db, actor_id),
            })
            .collect();
        encode_rows_segment(&RowsSegment {
            table: "actors".to_owned(),
            schema_version,
            columns: actors_columns(),
            blocks: if rows.is_empty() {
                Vec::new()
            } else {
                vec![rows]
            },
        })
    }

    fn encode_actor_change(db: &str, actor_id: &str, row_version: i64) -> Change {
        let mut writer = Writer::new();
        encode_row(&mut writer, &actors_columns(), &person_row(db, actor_id));
        Change {
            table_index: 0,
            row_id: actor_id.to_owned(),
            op: Op::Upsert,
            row_version,
            scopes: vec![("dir".to_owned(), db.to_owned())],
            row: Some(writer.into_bytes()),
        }
    }

    fn config_columns() -> Vec<Column> {
        [
            ("key", ColumnType::String, false),
            ("dir", ColumnType::String, false),
            ("value", ColumnType::Json, true),
            ("value_blob", ColumnType::BlobRef, true),
            ("revision", ColumnType::Integer, false),
            ("issuer", ColumnType::String, false),
            ("updated_at_ms", ColumnType::Integer, false),
            ("author_actor", ColumnType::String, false),
            ("author_client", ColumnType::String, false),
        ]
        .into_iter()
        .map(|(name, ty, nullable)| Column {
            name: name.into(),
            ty,
            nullable,
        })
        .collect()
    }

    fn config_row(db: &str, key: &str, text: &str) -> Vec<Option<ColumnValue>> {
        let word = |text: &str| Some(ColumnValue::String(text.to_owned()));
        vec![
            word(key),
            word(db),
            Some(ColumnValue::Json(RawJson(json!(text).to_string()))),
            None,
            Some(ColumnValue::Integer(1)),
            word("admin"),
            Some(ColumnValue::Integer(1)),
            word("server"),
            word("server"),
        ]
    }

    fn encode_config_segment(schema_version: i32, db: &str, rows: &[(String, String)]) -> Vec<u8> {
        let rows = rows
            .iter()
            .map(|(key, text)| SegmentRow {
                server_version: 1,
                values: config_row(db, key, text),
            })
            .collect();
        encode_rows_segment(&RowsSegment {
            table: "config_values".to_owned(),
            schema_version,
            columns: config_columns(),
            blocks: vec![rows],
        })
    }

    fn encode_config_change(db: &str, key: &str, text: &str, row_version: i64) -> Change {
        let mut writer = Writer::new();
        encode_row(&mut writer, &config_columns(), &config_row(db, key, text));
        Change {
            table_index: 0,
            row_id: key.to_owned(),
            op: Op::Upsert,
            row_version,
            scopes: vec![("dir".to_owned(), db.to_owned())],
            row: Some(writer.into_bytes()),
        }
    }

    fn write_http(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    fn handle_connection(mut stream: TcpStream, shared: &Arc<Mutex<Shared>>) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        let head_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(pos + 4);
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let Some(head_end) = head_end else {
            return;
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.lines();
        let Some(request_line) = lines.next() else {
            return;
        };
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        let path = target.split('?').next().unwrap_or(target);

        let mut content_len = 0usize;
        let mut auth: Option<String> = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_len = value.trim().parse().unwrap_or(0);
                } else if name.eq_ignore_ascii_case("authorization") {
                    auth = Some(value.trim().to_owned());
                }
            }
        }

        while buf.len() < head_end + content_len {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let body = &buf[head_end..head_end + content_len];

        let expected_auth = format!("Bearer {STANDIN_TOKEN}");
        if auth.as_deref() != Some(expected_auth.as_str()) {
            write_http(
                &mut stream,
                "401 Unauthorized",
                "application/json",
                br#"{"error":"sync.auth_required"}"#,
            );
            return;
        }

        if method == "GET" && path == "/databases" {
            let payload = {
                let mut guard = shared.lock().unwrap();
                guard.discovery_requests += 1;
                let databases: Vec<Value> = guard
                    .domains
                    .iter()
                    .map(|(name, spec)| {
                        json!({
                            "name": name,
                            "mount": format!("/{name}"),
                            "kind": spec.kind,
                            "display_name": name,
                        })
                    })
                    .collect();
                serde_json::to_vec(&json!({
                    "actorId": "a1",
                    "clientId": "c1",
                    "databases": databases,
                }))
                .unwrap()
            };
            write_http(&mut stream, "200 OK", "application/json", &payload);
            return;
        }

        if method == "POST" {
            if path == "/mine/operations" {
                let mut guard = shared.lock().unwrap();
                guard.operations.push(serde_json::from_slice(body).unwrap());
                if let Some(reply) = guard.replies.pop_front() {
                    write_http(
                        &mut stream,
                        "200 OK",
                        "application/vnd.syncular.operations.v1+json",
                        &serde_json::to_vec(&tagged(&reply)).unwrap(),
                    );
                }
                return;
            }
            if let Some(db) = path.strip_prefix('/').and_then(|p| p.strip_suffix("/sync")) {
                let Ok(req) = decode_message(body) else {
                    write_http(&mut stream, "400 Bad Request", "application/json", b"{}");
                    return;
                };
                let response = {
                    let mut guard = shared.lock().unwrap();
                    let Some(domain) = guard.domains.get_mut(db) else {
                        write_http(&mut stream, "404 Not Found", "application/json", b"{}");
                        return;
                    };
                    domain.sync_requests += 1;

                    let mut schema_version = 19i32;
                    let mut pull_cursor = -1i64;
                    let mut progress_ids = Vec::new();
                    for frame in &req.frames {
                        match frame {
                            Frame::ReqHeader {
                                schema_version: v, ..
                            } => schema_version = *v,
                            Frame::PullHeader {
                                cursor,
                                registration_digest: digest,
                                ..
                            } => {
                                pull_cursor = *cursor;
                                domain.seen_digests.push(*digest);
                            }
                            Frame::Unit { scopes } => {
                                domain.seen_units.insert(scopes.clone());
                                let id = unit_id(scopes);
                                domain.unit_scopes.insert(id, scopes.clone());
                            }
                            Frame::Progress { id, .. } => {
                                progress_ids.push(id.clone());
                            }
                            _ => {}
                        }
                    }

                    let mut frames = vec![Frame::RespHeader {
                        required_schema_version: None,
                        latest_schema_version: None,
                        log_epoch: "standin-epoch".to_owned(),
                        reset_required: false,
                    }];
                    for id in progress_ids {
                        frames.push(Frame::SubStart {
                            id: id.clone(),
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: true,
                            fenced: Vec::new(),
                        });
                        if domain
                            .unit_scopes
                            .get(&id)
                            .is_some_and(|s| s.as_slice() == [("dir".to_owned(), db.to_owned())])
                        {
                            frames.push(Frame::SegmentInline {
                                payload: encode_actors_segment(schema_version, db, &domain.actors),
                            });
                            if !domain.config.is_empty() {
                                frames.push(Frame::SegmentInline {
                                    payload: encode_config_segment(
                                        schema_version,
                                        db,
                                        &domain.config,
                                    ),
                                });
                            }
                        }
                        frames.push(Frame::SubEnd {
                            next_cursor: domain.commit_seq,
                            bootstrap_state: None,
                        });
                    }
                    frames.push(Frame::LiveStart {
                        status: LiveStatus::Active,
                        reason_code: String::new(),
                    });
                    if pull_cursor >= 0 {
                        for (seq, table, change) in &domain.live_commits {
                            if *seq > pull_cursor {
                                frames.push(Frame::Commit {
                                    commit_seq: *seq,
                                    created_at_ms: 2,
                                    actor_id: "server".to_owned(),
                                    tables: vec![(*table).to_owned()],
                                    changes: vec![change.clone()],
                                });
                            }
                        }
                    }
                    frames.push(Frame::LiveEnd {
                        through_seq: domain.commit_seq,
                        echo_digest: Some(ECHO_DIGEST),
                    });
                    encode_message(&Message {
                        wire_version: WIRE_VERSION,
                        msg_kind: MsgKind::Response,
                        frames,
                    })
                };
                write_http(
                    &mut stream,
                    "200 OK",
                    "application/vnd.syncular.sync.v2",
                    &response,
                );
                return;
            }
        }

        write_http(&mut stream, "404 Not Found", "application/json", b"{}");
    }

    fn unit_pairs(unit: &Unit) -> Vec<(String, String)> {
        unit.scopes
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn serve_against(state: &Path, url: &str, databases: &[&str], domains: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_keeper-cli"));
        cmd.args(["--json", "serve", "--state"])
            .arg(state)
            .args(["--url", url, "--actor", "a1", "--client", "c1"])
            .env("KEEPER_GRAPH_TOKEN", STANDIN_TOKEN);
        for db in databases {
            cmd.args(["--database", db]);
        }
        for domain in domains {
            cmd.args(["--domain", domain]);
        }
        cmd
    }

    fn spawn_serve_against(
        state: &Path,
        url: &str,
        databases: &[&str],
        domains: &[&str],
    ) -> Reaped {
        let mut cmd = serve_against(state, url, databases, domains);
        Reaped(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn keeper-cli serve"),
        )
    }

    // The subset of Syncular's tagged operation values used by the fixture.
    fn tagged(value: &Value) -> Value {
        match value {
            Value::Null => json!({"t":"null"}),
            Value::Bool(b) => json!({"t":"boolean","v":b}),
            Value::String(s) => json!({"t":"string","v":s}),
            Value::Number(n) => json!({"t":"number","v":n}),
            Value::Array(a) => json!({"t":"array","v":a.iter().map(tagged).collect::<Vec<_>>()}),
            Value::Object(o) => json!({"t":"object","v":o.iter()
                .map(|(k,v)| json!([k,tagged(v)])).collect::<Vec<_>>()}),
        }
    }

    fn resource_snapshot(root: &str, revision: &str) -> Value {
        use keeper_core::notes::chunk::{chunk_body, embedding_text};
        use sha2::{Digest, Sha256};

        let entry = "00000000000000000000000002";
        let body = "Use blue";
        let content = format!("sha256:{:x}", Sha256::digest(body));
        let input = embedding_text("Test", &chunk_body(body)[0]);
        json!({
            "version":1,"domain":"mine","revision":revision,"partition":"mine",
            "profile":"kce-test-16-v1","query_enabled":false,"max_tokens":2048,
            "graph":{"domain":"mine","revision":"00000000-0000-4000-8000-000000000001",
                "owner_projection":true,"edges":[],"vocabulary":[],
                "nodes":[{"id":root,"kind":"Resource","title":"Test","revision":"1","description":null,"tags":[]}]},
            "files":[{"entry_id":entry,"node_id":root,
                "source":{"partition":"mine","profile":"kce-test-16-v1","excerpt":body,"citation":{
                    "domain":"mine","entry_id":entry,"revision":"1","content_id":content,
                    "byte_start":0,"byte_end":body.len()}},
                "manifest":{"version":1,"domain":"mine","partition":"mine","entry_id":entry,
                    "revision":"1","content_id":content,"title":"Test","profile":"kce-test-16-v1",
                    "can_publish":false,"bindings":[{"ordinal":1,"byte_start":0,"byte_end":body.len(),
                    "input_digest":format!("{:x}",Sha256::digest(input)),
                    "status":"missing","vector_digest":null,"vector":null}]}}]
        })
    }

    // Use the actual stdio client path, including the final release check.
    async fn propose_cited_memory(
        state: &Path,
        url: &str,
        id: &str,
        search: &str,
        reason: &str,
    ) -> Value {
        use rmcp::model::{
            CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation,
            ProtocolVersion,
        };
        use rmcp::{ClientLifecycleMode, ClientServiceExt as _};

        let binding = state.join("binding.json");
        std::fs::write(
            &binding,
            json!({
                "server":url,"domain":"mine","execution_id":"run","surface":"memory"
            })
            .to_string(),
        )
        .unwrap();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_keeper-cli"))
            .args(["mcp", "--state"])
            .arg(state)
            .arg("--context-binding")
            .arg(binding)
            .env_remove("KEEPER_GRAPH_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let transport = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let service = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("node-test", "0"),
        )
        .with_protocol_version(ProtocolVersion::V_2025_11_25)
        .serve_with_lifecycle(transport, ClientLifecycleMode::Initialize)
        .await
        .unwrap();
        let call = |tool: &'static str, args: &Value| {
            service.call_tool(
                CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
            )
        };
        let result = call("context_assemble", &json!({"query":search,"budget":4096}))
            .await
            .unwrap();
        let wire = json!(result).to_string();
        assert!(!wire.contains("query_vector") && !wire.contains("query_digest"));
        let packet = result.structured_content.expect("released evidence");
        assert_eq!(packet["budget"], 2048);
        assert!(!packet.to_string().contains("owner_projection"));
        let item = &packet["items"][0];
        assert_eq!(item["reasons"], json!([reason]));
        assert_eq!(item["excerpt"], "Use blue");
        let proposal = json!({"id":id,"kind":"preference","topic":"color","statement":"Use blue",
            "revision":packet["revision"],"citation":item["citation"],"handle":item["handle"]});
        let ack = call("memory_propose", &proposal).await.unwrap();
        assert_eq!(ack.structured_content, Some(json!({"id":id})));
        let _ = service.cancel().await;
        assert!(tokio::time::timeout(WAIT_EXIT_TIMEOUT, child.wait())
            .await
            .unwrap()
            .unwrap()
            .success());
        proposal
    }

    #[tokio::test]
    async fn node_context_only_allows_mcp_memory_proposals_and_checks_evidence_release() {
        check_node_context("blue", "lexical", resource_snapshot).await;
    }

    #[tokio::test]
    async fn node_context_uses_only_the_snapshot_for_e5_and_rechecks_before_release() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use sha2::{Digest, Sha256};
        check_node_context("sapphire", "semantic", |root, revision| {
            let mut row = resource_snapshot(root, revision);
            let profile = "kce-e5-small-384-v1";
            let mut bytes = [0_u8; 1536];
            bytes[1532..].copy_from_slice(&1_f32.to_le_bytes());
            row["profile"] = json!(profile);
            row["query_enabled"] = json!(true);
            row["query_digest"] = json!(format!("{:x}", Sha256::digest("sapphire")));
            row["query_vector"] = json!(STANDARD.encode(bytes));
            row["files"][0]["source"]["profile"] = json!(profile);
            let manifest = &mut row["files"][0]["manifest"];
            manifest["profile"] = json!(profile);
            let binding = &mut manifest["bindings"][0];
            binding["status"] = json!("ready");
            binding["vector_digest"] = json!(format!("{:x}", Sha256::digest(bytes)));
            binding["vector"] = json!(STANDARD.encode(bytes));
            row
        })
        .await;
    }

    async fn check_node_context(search: &str, reason: &str, snapshot: fn(&str, &str) -> Value) {
        use keeper_wire_api::{client::CallOptions, Describe, Door};

        let standin = StandInServer::start(&[("mine", "personal", &["a1"])]);
        let url = standin.url();
        let base = url.trim_end_matches('/');
        let dir = fresh_state_dir();
        let mut server = Reaped(
            serve_against(dir.path(), &url, &["mine"], &["mine"])
                .args(["--node-context", "--writes", "refuse"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        wait_serving(&mut server);
        let client = Client::connect(dir.path(), "test").await.unwrap();
        let target = json!({"server":base, "domain":"mine"});
        let mcp = CallOptions {
            door: Some(Door::Mcp),
            ..Default::default()
        };
        let propose = "files.memory_propose";
        for door in [Door::Mcp, Door::Cli] {
            let list = client
                .describe(Describe {
                    door: Some(door),
                    ..Default::default()
                })
                .await
                .unwrap();
            for id in ["files.context_evidence", "files.context_release", propose] {
                assert!(list.operations.iter().any(|op| op.id == id), "{id}");
            }
            for id in [
                "files.memory_review",
                "files.memory_inspect",
                "files.view_present",
                "files.view_selection",
            ] {
                assert!(!list.operations.iter().any(|op| op.id == id), "{id}");
            }
            for op in list.operations.iter().filter(|op| op.effect == "write") {
                if op.id == propose && door == Door::Mcp {
                    assert_eq!(op.write_as.as_deref(), Some("proposal"));
                    continue;
                }
                assert_eq!(op.write_as.as_deref(), Some("refused"), "{}", op.id);
                let options = CallOptions {
                    door: Some(door),
                    ..Default::default()
                };
                let err = client
                    .call(&op.id, json!({"target":target}), options)
                    .await
                    .unwrap_err();
                assert_eq!(err.code, Code::Refused, "{}", op.id);
            }
        }
        // Even a non-KCE read must leave previously queued file work alone.
        let drives = client
            .call("files.drives", json!({"target":target}), mcp.clone())
            .await
            .unwrap();
        assert_eq!(drives["flushed"], json!([]));
        assert!(drives.get("round").is_none() && drives.get("round_error").is_none());
        let root = "00000000000000000000000001";
        let revision = "a".repeat(64);
        let snapshot = snapshot(root, &revision);
        let query = |op: &str, row: Value| {
            json!({
                "revision":1,"kind":"query","operationId":op,"rows":[row],"maxCommitSeq":1
            })
        };
        let id = "00000000-0000-4000-8000-000000000001";
        standin.shared.lock().unwrap().replies.extend([
            query("context.evidence_snapshot", snapshot.clone()),
            query("context.evidence_check", json!({"allowed":false})),
            query("context.evidence_snapshot", snapshot),
            query("context.evidence_check", json!({"allowed":true})),
            query("context.evidence_check", json!({"allowed":true})),
            json!({"revision":1,"kind":"command","operationId":"context.memory_propose",
                "requestId":id,"status":"applied","results":[]}),
            json!({"revision":1,"kind":"command","operationId":"context.memory_propose",
                "requestId":id,"status":"cached","results":[]}),
        ]);
        let evidence = json!({"target":target,"execution_id":"run","request":{
            "action":"related","predicate":{"root":root,"relation":"contains","direction":"out"},"budget":4096}});
        let denied = client
            .call("files.context_evidence", evidence, mcp.clone())
            .await
            .unwrap_err();
        assert_eq!(denied.code, Code::Unavailable);

        let proposal = tokio::time::timeout(
            WAIT_SERVING_TIMEOUT,
            propose_cited_memory(dir.path(), &url, id, search, reason),
        )
        .await
        .expect("bound MCP calls");
        let input = json!({"target":target,"execution_id":"run","proposal":proposal});
        let mut hidden = input.clone();
        hidden["target"]["domain"] = json!("hidden");
        assert_eq!(
            client
                .call(propose, hidden, mcp.clone())
                .await
                .unwrap_err()
                .code,
            Code::NotFound
        );
        let mut invalid = input.clone();
        invalid["proposal"]["action"] = json!("approve");
        assert!(client.call(propose, invalid, mcp.clone()).await.is_err());
        // A new wire call with the same proposal id gets HQ's cached answer.
        // Replaying that call id must not send even the retry twice.
        let options = CallOptions {
            call_id: Some(keeper_wire_api::new_call_id()),
            ..mcp
        };
        for _ in 0..2 {
            assert_eq!(
                client
                    .call(propose, input.clone(), options.clone())
                    .await
                    .unwrap(),
                json!({"id":id})
            );
        }
        let calls = standin.shared.lock().unwrap().operations.clone();
        assert_eq!(calls.len(), 7);
        for [snapshot, check] in calls[..4].as_chunks::<2>().0 {
            assert_eq!(
                *snapshot,
                tagged(&json!({"revision":1.0,"kind":"query","clientId":"c1",
                "operationId":"context.evidence_snapshot","params":{"version":1,"execution_id":"run"}}))
            );
            assert_eq!(
                *check,
                tagged(&json!({"revision":1.0,"kind":"query","clientId":"c1",
                "operationId":"context.evidence_check","params":{"version":1,"execution_id":"run","revision":revision}}))
            );
        }
        assert_eq!(calls[4], calls[3]);
        assert_eq!(calls[6], calls[5]);
        assert_eq!(
            calls[5],
            tagged(&json!({"revision":1.0,"kind":"command","clientId":"c1",
            "operationId":"context.memory_propose","requestId":id,
            "params":{"version":1,"execution_id":"run","proposal":proposal}}))
        );
        assert_eq!(stop(&mut server).code(), Some(0));
    }

    /// A123-01 / F-123-4 (a): on a fresh state directory with `--database mine
    /// --database other --domain mine`, `serve` fetches `GET /databases`,
    /// writes the kept view, syncs `dir` and serves `mine` (`app.domains`
    /// returns only `mine`, `accounts.domains` reports `personal`), answers
    /// uniform `NOT_FOUND` for `other`, and sends zero subscriptions (`dir`,
    /// graph, jobs, or files) for `other`.
    #[tokio::test]
    async fn a123_01_fresh_state_serves_listed_domain_and_subscribes_nothing_for_unlisted() {
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("other", "personal", &["a1"]),
        ]);
        let url = standin.url();
        let dir = fresh_state_dir();
        let mut server = spawn_serve_against(dir.path(), &url, &["mine", "other"], &["mine"]);
        let _sock = wait_serving(&mut server);

        assert!(
            standin.discovery_requests() >= 1,
            "serve must fetch GET /databases on fresh state"
        );
        let parsed_url = ServerUrl::parse(&url).unwrap().unwrap();
        assert!(
            keeper_accounts::kept_view_path(dir.path(), &parsed_url).exists(),
            "serve must persist kept accounts view after GET /databases"
        );

        let client = Client::connect(dir.path(), "test")
            .await
            .expect("connect to serve");
        let unknown = client
            .call("nope.nothing", json!({}), Default::default())
            .await
            .expect_err("nope.nothing must fail");
        assert_eq!(unknown.code, Code::NotFound);

        let offered = client
            .call("app.domains", json!({}), Default::default())
            .await
            .expect("app.domains");
        let offered_names: Vec<&str> = offered["domains"]
            .as_array()
            .expect("domains array")
            .iter()
            .map(|d| d["domain"].as_str().expect("domain string"))
            .collect();
        assert_eq!(offered_names, vec!["mine"]);

        let accounts = client
            .call(
                "accounts.domains",
                json!({"target": {"server": &url, "domain": "mine"}}),
                Default::default(),
            )
            .await
            .expect("accounts.domains for mine");
        assert_eq!(accounts["domains"][0]["name"], "mine");
        assert_eq!(accounts["domains"][0]["kind"], "personal");

        for op in [
            "accounts.domains",
            "graph.read_status",
            "jobs.ls",
            "files.drives",
        ] {
            let err = client
                .call(
                    op,
                    json!({"target": {"server": &url, "domain": "other"}}),
                    Default::default(),
                )
                .await
                .expect_err("unlisted domain must be hidden");
            assert_eq!(
                err, unknown,
                "{op} on unlisted domain must answer uniform NOT_FOUND"
            );
        }

        // Wait until `mine` has synced its post-eligibility units (dir, graph,
        // jobs, files) and `other` has completed at least one sync round.
        let expected_mine_units: Vec<Vec<(String, String)>> =
            std::iter::once(Unit::of("dir", "mine"))
                .chain(keeper_graph::client::units("mine", "a1", "c1"))
                .chain(keeper_files::units("mine", "a1", "c1"))
                .map(|u| unit_pairs(&u))
                .collect();
        let expected_jobs_open = unit_pairs(&keeper_jobs::Jobs::units("mine", 0)[0]);

        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        loop {
            let mine_units = standin.seen_units("mine");
            let has_mine = expected_mine_units.iter().all(|u| mine_units.contains(u))
                && mine_units.contains(&expected_jobs_open);
            if has_mine && standin.sync_requests("other") >= 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for sync rounds: mine_units={mine_units:?}, other_reqs={}",
                standin.sync_requests("other")
            );
            std::thread::sleep(Duration::from_millis(25));
        }

        assert!(
            standin.seen_units("other").is_empty(),
            "unlisted domain `other` must send zero subscriptions, saw: {:?}",
            standin.seen_units("other")
        );
        let empty_digest = registration_digest(std::iter::empty::<&[(String, String)]>());
        for digest in standin.seen_digests("other") {
            assert_eq!(
                digest, empty_digest,
                "unlisted domain `other` must advertise only the empty registration digest"
            );
        }

        // Story D1.3 (KD/AD-8): over the real wire.sock, `link.resolve` of the
        // listed domain answers its target with the server; the bound but
        // unlisted `other` and an unknown domain answer an unknown id's bytes.
        for door in [keeper_wire_api::Door::Cli, keeper_wire_api::Door::Mcp] {
            let options = keeper_wire_api::client::CallOptions {
                door: Some(door),
                ..Default::default()
            };
            let listed = client
                .call(
                    keeper_link_api::RESOLVE,
                    json!({"link": keeper_link_api::path_link("mine", "notes/journal")}),
                    options.clone(),
                )
                .await
                .expect("a listed domain resolves");
            assert_eq!(
                listed,
                json!({"kind": "path", "server": &url, "domain": "mine", "path": "notes/journal"}),
                "{door:?}"
            );
            for domain in ["other", "elsewhere"] {
                let err = client
                    .call(
                        keeper_link_api::RESOLVE,
                        json!({"link": keeper_link_api::node_link(domain, "01JF0000000000000000000001")}),
                        options.clone(),
                    )
                    .await
                    .expect_err("out of reach");
                assert_eq!(err, unknown, "{domain} over {door:?}");
            }
        }

        drop(client);
        let status = stop(&mut server);
        assert_eq!(status.code(), Some(0), "SIGTERM status: {status}");

        // Also verify `other.sqlite` persisted zero registered units on disk.
        let conn =
            rusqlite::Connection::open(dir.path().join("other.sqlite")).expect("open other.sqlite");
        let unit_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM _syncular_units", [], |row| row.get(0))
            .expect("count _syncular_units");
        assert_eq!(
            unit_count, 0,
            "unlisted domain `other` must persist zero rows in _syncular_units"
        );
    }

    /// A123-01 (b): a two-person domain in `--domain` on a fresh state exits `3`
    /// (`not_listable`), leaves no socket, and never subscribes graph/jobs/files.
    #[test]
    fn a123_01_fresh_state_two_person_domain_exits_3_with_no_socket() {
        let standin = StandInServer::start(&[("team", "group", &["a1", "a2"])]);
        let url = standin.url();
        let dir = fresh_state_dir();
        let mut child = spawn_serve_against(dir.path(), &url, &["team"], &["team"]);
        let line = read_first_line(&mut child, WAIT_SERVING_TIMEOUT);
        let status = wait_exit(&mut child, WAIT_EXIT_TIMEOUT);

        assert_eq!(
            status.code(),
            Some(3),
            "expected exit 3 for two-person domain, got {status}; line={line}"
        );
        let value: Value = serde_json::from_str(line.trim()).expect("one JSON line");
        assert_eq!(value["ok"], Value::Bool(false), "line={line}");
        assert_eq!(value["error"], "not_listable", "line={line}");
        assert_eq!(
            value["detail"],
            format!(
                "team cannot be served: {}",
                Ineligible::OtherPerson.sentence()
            ),
            "line={line}"
        );
        assert!(
            !keeper_wire_api::socket_path(dir.path()).exists(),
            "refused serve must leave no socket"
        );
        assert_eq!(
            standin.seen_units("team"),
            BTreeSet::from([vec![("dir".to_owned(), "team".to_owned())]]),
            "refused domain must not subscribe graph, jobs, or files"
        );
    }

    /// A123-01 (c): a second person joining the served personal domain via a
    /// live directory update causes the next call on `serve` to answer uniform
    /// `NOT_FOUND` and drops the domain from `app.domains`.
    #[tokio::test]
    async fn a123_01_second_person_joining_makes_next_call_not_found() {
        let standin = StandInServer::start(&[("mine", "personal", &["a1"])]);
        let url = standin.url();
        let dir = fresh_state_dir();
        let mut server = spawn_serve_against(dir.path(), &url, &["mine"], &["mine"]);
        let _sock = wait_serving(&mut server);

        let client = Client::connect(dir.path(), "test")
            .await
            .expect("connect to serve");
        let unknown = client
            .call("nope.nothing", json!({}), Default::default())
            .await
            .expect_err("nope.nothing must fail");
        assert_eq!(unknown.code, Code::NotFound);

        let before = client
            .call(
                "accounts.domains",
                json!({"target": {"server": &url, "domain": "mine"}}),
                Default::default(),
            )
            .await
            .expect("mine is initially served");
        assert_eq!(before["domains"][0]["kind"], "personal");

        // A second person joins `mine`'s directory; the replica pulls the live
        // commit on its next heartbeat (HEARTBEAT = 5 s).
        standin.add_person("mine", "a2");

        let deadline = Instant::now() + Duration::from_secs(15);
        let refusal = loop {
            match client
                .call(
                    "accounts.domains",
                    json!({"target": {"server": &url, "domain": "mine"}}),
                    Default::default(),
                )
                .await
            {
                Err(err) => break err,
                Ok(_) => {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for second-person directory update to hide `mine`"
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };
        assert_eq!(
            refusal, unknown,
            "domain with a second person must answer uniform NOT_FOUND"
        );

        let offered = client
            .call("app.domains", json!({}), Default::default())
            .await
            .expect("app.domains");
        assert_eq!(offered, json!({"domains": []}));

        drop(client);
        let status = stop(&mut server);
        assert_eq!(status.code(), Some(0), "SIGTERM status: {status}");
    }

    /// `app.home` as `door` answers it now, or its refusal's code.
    async fn ask_home(client: &Client, door: keeper_wire_api::Door) -> Result<Value, String> {
        let options = keeper_wire_api::client::CallOptions {
            door: Some(door),
            ..Default::default()
        };
        let answer = client.call("app.home", json!({}), options).await;
        answer.map_err(|refused| {
            let refused = serde_json::to_value(&refused).expect("an error is JSON");
            refused["code"].as_str().expect("a code").to_owned()
        })
    }

    async fn home_through(client: &Client, door: keeper_wire_api::Door) -> Value {
        ask_home(client, door).await.expect("app.home")
    }

    /// [`home_through`] the command line's door, once `ready` accepts it: a
    /// live row reaches the replica at its next heartbeat (5 s).
    async fn home_once(client: &Client, ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let home = ask_home(client, keeper_wire_api::Door::Cli).await;
            match &home {
                Ok(home) if ready(home) => return home.clone(),
                Ok(_) => {}
                Err(code) => assert_eq!(code, "UNAVAILABLE"),
            }
            assert!(
                Instant::now() < deadline,
                "app.home did not follow: {home:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn feature<'a>(home: &'a Value, id: &str) -> &'a Value {
        home["features"]
            .as_array()
            .and_then(|features| features.iter().find(|feature| feature["id"] == id))
            .unwrap_or_else(|| panic!("{id} in {home}"))
    }

    /// Every operation but `app.home`, through both doors, answers `domain`
    /// with the very answer a domain nobody holds gets, and `app.domains`
    /// lists `mine` alone.
    async fn answers_as_an_unknown_one(client: &Client, url: &str, domain: &str) {
        use keeper_wire_api::{client::CallOptions, Door};

        let unknown = client
            .call("nope.nothing", json!({}), Default::default())
            .await
            .unwrap_err();
        for door in [Door::Cli, Door::Mcp] {
            let options = || CallOptions {
                door: Some(door),
                ..Default::default()
            };
            let mut asked = 0;
            for spec in keeper_graph_api::OPERATIONS
                .iter()
                .chain(keeper_accounts_api::catalogue::OPERATIONS)
                .chain(keeper_jobs_api::catalogue::OPERATIONS)
                .chain(keeper_files_api::catalogue::OPERATIONS)
            {
                let mut answers = Vec::new();
                for name in [domain, "nobodys"] {
                    let input = json!({"target": {"server": url, "domain": name}});
                    let answer = if spec.kind == keeper_runtime_api::Kind::Stream {
                        let mut stream = client.watch(spec.id, input, options()).await;
                        tokio::time::timeout(WAIT_SERVING_TIMEOUT, stream.next())
                            .await
                            .expect("the stream answers")
                            .expect("one item")
                    } else {
                        client.call(spec.id, input, options()).await
                    };
                    answers.push(answer.expect_err("out of reach"));
                }
                assert_eq!(answers[0], answers[1], "{} over {door:?}", spec.id);
                if spec.effect == keeper_runtime_api::Effect::Read {
                    assert_eq!(answers[0], unknown, "{} over {door:?}", spec.id);
                }
                asked += 1;
            }
            assert!(asked > 50, "every module's operations are asked: {asked}");
            let link = keeper_link_api::node_link(domain, "01JF0000000000000000000001");
            let resolved = client
                .call(keeper_link_api::RESOLVE, json!({"link": link}), options())
                .await;
            assert_eq!(resolved.unwrap_err(), unknown, "{door:?}");
            let listed = client
                .call("app.domains", json!({}), options())
                .await
                .unwrap();
            assert_eq!(
                listed,
                json!({"domains": [{"server": url, "domain": "mine"}]})
            );
        }
    }

    /// The home of a node over the real socket: a row of the organisation's
    /// domain changes `app.home`, which never names that domain; every other
    /// operation answers it as one nobody holds; and of the domain only its
    /// directory is followed.
    #[tokio::test]
    async fn the_home_domain_changes_app_home_and_nothing_else_reaches_it() {
        the_home_of_a_node(&[]).await;
    }

    /// The same on a node that hosts the context engine.
    #[tokio::test]
    async fn the_home_of_a_context_node_is_as_private() {
        the_home_of_a_node(&["--node-context"]).await;
    }

    async fn the_home_of_a_node(flags: &[&str]) {
        const ORG: &str = "zorgdrive";
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            (ORG, "general", &["a1", "a2"]),
        ]);
        standin.put_config(
            ORG,
            "keeper/features.toml",
            "version = 1\nlocked = [\"notes\"]\n[features]\nnotes = \"off\"\n",
        );
        // The form --node-context keeps, and so the one a caller must name.
        let url = standin.url().trim_end_matches('/').to_owned();
        let dir = fresh_state_dir();
        let mut server = Reaped(
            serve_against(dir.path(), &url, &["mine", ORG], &["mine"])
                .args(["--home", ORG])
                .args(flags)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn keeper-cli serve"),
        );
        wait_serving(&mut server);
        let client = Client::connect(dir.path(), "test").await.unwrap();

        // No answer until the directory is here; the first one has it.
        let first = home_once(&client, |_| true).await;
        assert_eq!(first["organisation"], true, "{first}");
        assert_eq!(first["channel"], "latest", "{first}");
        assert_eq!(first["unused_documents"], 0, "{first}");
        assert_eq!(
            *feature(&first, "notes"),
            json!({"id": "notes", "stage": "off", "shown": false, "locked": true,
                   "from": "organisation"})
        );
        assert_eq!(
            home_through(&client, keeper_wire_api::Door::Mcp).await,
            first
        );
        answers_as_an_unknown_one(&client, &url, ORG).await;

        standin.put_config(
            ORG,
            "keeper/channels.toml",
            "version = 1\nuse = \"nightly\"\n",
        );
        let nightly = home_once(&client, |home| home["channel"] == "nightly").await;
        assert_eq!(nightly["channel_from"], "organisation", "{nightly}");
        assert_eq!(nightly["features"], first["features"]);

        // A document that cannot be used is a number, not its sentence.
        standin.put_config(ORG, "keeper/features.toml", "zorgdrive is not TOML");
        let broken = home_once(&client, |home| home["unused_documents"] == 1).await;
        assert_eq!(feature(&broken, "notes")["from"], "default", "{broken}");
        for home in [&first, &nightly, &broken] {
            assert!(!home.to_string().contains("zorg"), "{home}");
        }
        answers_as_an_unknown_one(&client, &url, ORG).await;

        // The command line's verb over the same socket.
        let shown = Command::new(env!("CARGO_BIN_EXE_keeper-cli"))
            .args(["--json", "app", "home", "--state"])
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(shown, broken);

        assert_eq!(
            standin.seen_units(ORG),
            BTreeSet::from([unit_pairs(&Unit::of("dir", ORG))]),
            "of the home's domain only the directory is followed"
        );
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));
    }

    /// A home whose file does not open, and one whose rows never came because
    /// its server never answered, have no answer; the node's own domain is
    /// served all the same, and at once.
    #[tokio::test]
    async fn a_home_that_cannot_be_read_keeps_nothing_else_from_being_served() {
        const ORG: &str = "zorgdrive";
        let domains: [(&str, &str, &[&str]); 2] = [
            ("mine", "personal", &["a1"]),
            (ORG, "general", &["a1", "a2"]),
        ];
        let dir = fresh_state_dir();
        let start = |url: &str| {
            let started = Instant::now();
            let mut server = Reaped(
                serve_against(dir.path(), url, &["mine", ORG], &["mine"])
                    .args(["--home", ORG])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn keeper-cli serve"),
            );
            wait_serving(&mut server);
            assert!(started.elapsed() < Duration::from_secs(15), "at once");
            server
        };
        let own = |url: &str| json!({"domains": [{"server": url, "domain": "mine"}]});

        let standin = StandInServer::start(&domains);
        let url = standin.url();
        let file = dir.path().join(format!("{ORG}.sqlite"));
        std::fs::create_dir_all(dir.path()).unwrap();
        std::fs::write(&file, b"this is no database, whatever its name says").unwrap();
        let mut server = start(&url);
        let client = Client::connect(dir.path(), "test").await.unwrap();
        for door in [keeper_wire_api::Door::Cli, keeper_wire_api::Door::Mcp] {
            assert_eq!(ask_home(&client, door).await.unwrap_err(), "UNAVAILABLE");
        }
        let listed = client.call("app.domains", json!({}), Default::default());
        assert_eq!(listed.await.unwrap(), own(&url));
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));
        assert!(standin.seen_units(ORG).is_empty(), "it never opened");
    }

    /// An opened organisation's domain that is not the `--home` is not read:
    /// `app.home` answers keeper's defaults and nothing is subscribed.
    #[tokio::test]
    async fn without_a_home_domain_app_home_is_the_defaults() {
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("zorgdrive", "general", &["a1", "a2"]),
        ]);
        let features = "version = 1\n[features]\nnotes = \"off\"\n";
        standin.put_config("zorgdrive", "keeper/features.toml", features);
        standin.put_config("mine", "keeper/features.toml", features);
        let url = standin.url();
        let dir = fresh_state_dir();
        let mut server = spawn_serve_against(dir.path(), &url, &["mine", "zorgdrive"], &["mine"]);
        wait_serving(&mut server);
        let client = Client::connect(dir.path(), "test").await.unwrap();
        assert_eq!(
            home_through(&client, keeper_wire_api::Door::Mcp).await,
            serde_json::to_value(keeper_core::hq::home::built_in().answer()).unwrap()
        );
        assert!(standin.seen_units("zorgdrive").is_empty());
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));
    }

    /// `--home` is one `--database`, never a `--domain` too (exit `2`, the
    /// state untouched), and the organisation's (exit `3`, nothing served).
    #[test]
    fn a_home_that_is_not_the_organisation_s_is_refused() {
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("team", "group", &["a1", "a2"]),
        ]);
        let url = standin.url();
        for (home, code, error) in [
            ("elsewhere", 2, "invalid_home"),
            ("mine", 2, "invalid_home"),
            ("team", 3, "home_refused"),
        ] {
            let dir = fresh_state_dir();
            let mut child = Reaped(
                serve_against(dir.path(), &url, &["mine", "team"], &["mine"])
                    .args(["--home", home])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn keeper-cli serve"),
            );
            let line = read_first_line(&mut child, WAIT_SERVING_TIMEOUT);
            let status = wait_exit(&mut child, WAIT_EXIT_TIMEOUT);
            assert_eq!(status.code(), Some(code), "{home}: {line}");
            let value: Value = serde_json::from_str(line.trim()).expect("one JSON line");
            assert_eq!(value["error"], error, "{home}: {line}");
            assert!(!keeper_wire_api::socket_path(dir.path()).exists());
            if code == 2 {
                let untouched = std::fs::read_dir(dir.path()).unwrap().next().is_none();
                assert!(untouched, "{home}: the state was claimed");
            }
        }
    }

    /// A state whose replica of `mine` holds the drive `tg` with one file that
    /// has no node, its bytes in the file cache, as `files get` leaves them.
    fn state_with_a_file(name: &str, text: &str) -> tempfile::TempDir {
        use keeper_ports::{Replica as _, ReplicaSpec, RowOp};
        let dir = fresh_state_dir();
        let replica = keeper_replica::SyncularReplica::open(ReplicaSpec {
            database: "mine".to_owned(),
            path: dir.path().join("mine.sqlite"),
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
        let content = keeper_testkit::blob_id(text.as_bytes());
        let entry = |id: &str, name: &str, bytes: Option<usize>| {
            let Value::Object(values) = json!({
                "id": id, "domain": "mine", "drive_key": "mine/tg", "parent_id": "root1",
                "name": name, "name_fold": name, "kind": if bytes.is_some() { "file" } else { "dir" },
                "content_id": bytes.map(|_| content.clone()), "size": bytes, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
                "author_actor": "a1", "author_client": "c1",
            }) else {
                unreachable!()
            };
            RowOp::Upsert {
                table: "files_entries".to_owned(),
                values,
                base_version: None,
            }
        };
        replica
            .mutate(vec![
                entry("root1", "tg", None),
                entry("file1", name, Some(text.len())),
            ])
            .expect("seeded");
        replica.close();
        assert!(replica.join());
        let cache = dir.path().join("mine.files/cache/sha256");
        std::fs::create_dir_all(&cache).expect("the cache");
        let hex = content.strip_prefix("sha256:").expect("a digest");
        std::fs::write(cache.join(hex), text).expect("cached");
        dir
    }

    /// `keeper-cli --json graph search <words>` run in-process on `state`.
    fn search_once(state: &Path, url: &str, words: &str) -> Value {
        graph_once(state, url, &["search", words])
    }

    /// `keeper-cli --json graph <verb>` run in-process on `state`.
    fn graph_once(state: &Path, url: &str, verb: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_keeper-cli"))
            .args(["--json", "graph", "--state"])
            .arg(state)
            .args(["--url", url, "--database", "mine", "--actor", "a1"])
            .args(["--client", "c1"])
            .args(verb)
            .env("KEEPER_GRAPH_TOKEN", STANDIN_TOKEN)
            .output()
            .expect("keeper-cli runs");
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)))
    }

    /// JS/AD-2: while the server does not know this device `serve` answers from no
    /// index. It is there still: the sign-in may only have lapsed, and what
    /// follows is told by `Kept`'s own test.
    #[tokio::test]
    async fn a_device_the_server_removed_answers_from_no_index() {
        let text = "The pilot boards the ship two miles off the harbour.";
        let dir = state_with_a_file("pilot #1.md", text);
        let standin = StandInServer::start(&[("mine", "personal", &["a1"])]);
        let url = standin.url();
        let files = ["mine.search", "mine.search-wal", "mine.search-shm"];
        let left = || {
            let there = files.iter().filter(|file| dir.path().join(file).exists());
            there.count()
        };
        let mut server = spawn_serve_against(dir.path(), &url, &["mine"], &["mine"]);
        wait_serving(&mut server);
        assert!(left() > 0);
        assert_eq!(stop(&mut server).code(), Some(0));

        let mut removed = serve_against(dir.path(), &url, &["mine"], &["mine"]);
        removed.env("KEEPER_GRAPH_TOKEN", "of-a-removed-device");
        let removed = removed.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut server = Reaped(removed.spawn().expect("spawns"));
        wait_serving(&mut server);
        assert!(left() > 0);
        let client = Client::connect(dir.path(), "test").await.expect("connects");
        let phrase = "\"boards the ship\"";
        let input = json!({"target": {"server": &url, "domain": "mine"}, "text": phrase});
        let answer = client
            .call("graph.search", input, Default::default())
            .await
            .expect("graph.search");
        assert_eq!(answer["count"], 0, "{answer}");
        assert_eq!(answer["index"]["words"], "absent", "{answer}");
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));
    }

    /// Story 5.6 (E05-REQ-04, E05-REQ-18): `serve` keeps the search index of
    /// the domain its socket reaches, and of no other it opened, and
    /// `graph.search` finds what stands inside a file. A verb run in-process
    /// later asks that index and changes nothing of it, and makes none where
    /// there is none.
    #[tokio::test]
    async fn serve_keeps_an_index_and_a_verb_run_once_only_asks_it() {
        let text = "The pilot boards the ship two miles off the harbour.";
        let dir = state_with_a_file("pilot #1.md", text);
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("other", "personal", &["a1"]),
        ]);
        let url = standin.url();
        let index = dir.path().join("mine.search");
        let phrase = "\"boards the ship\"";
        let named = |answer: &Value| answer["hits"][0]["file"]["name"].clone();

        let answer = search_once(dir.path(), &url, phrase);
        assert_eq!(answer["index"]["words"], "absent", "{answer}");
        assert!(!index.exists(), "asked once, it makes none");

        let mut server = spawn_serve_against(dir.path(), &url, &["mine", "other"], &["mine"]);
        wait_serving(&mut server);
        let client = Client::connect(dir.path(), "test").await.expect("connects");
        let input = json!({"target": {"server": &url, "domain": "mine"}, "text": phrase});
        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        loop {
            let answer = client
                .call("graph.search", input.clone(), Default::default())
                .await
                .expect("graph.search");
            if named(&answer) == "pilot #1.md" {
                break;
            }
            assert!(Instant::now() < deadline, "not found: {answer}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!dir.path().join("other.search").exists(), "not reached");
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));

        let kept = std::fs::read(&index).expect("the index");
        let answer = search_once(dir.path(), &url, phrase);
        assert_eq!(named(&answer), "pilot #1.md", "{answer}");
        assert_eq!(answer["index"]["indexed"], 1);
        // A query that starts from a search asks it too: the file has no node.
        let query = "CALL search.words('boards') YIELD node RETURN count(node) AS n";
        let answer = graph_once(dir.path(), &url, &["cypher", query]);
        assert_eq!(answer["problem"], Value::Null, "{answer}");
        assert_eq!(answer["rows"][0][0]["value"], 0, "{answer}");
        assert_eq!(std::fs::read(&index).expect("the index"), kept);
    }
}
