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

use super::reaped;
use super::standin;
use reaped::Reaped;

const URL: &str = "http://127.0.0.1:9/";
const WAIT_SERVING_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

fn serve_cmd(state: &Path) -> Command {
    let mut cmd = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")));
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
        "app.safe_to_close".to_owned(),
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
            // The levels, of the root and of a node.
            (
                "graph.level",
                json!({"target": {"server": URL, "domain": "d1"}, "level": 1}),
            ),
            (
                "graph.level",
                json!({"target": {"server": URL, "domain": "d1"}, "level": 0, "node": "01JF0000000000000000000001"}),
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
/// D-53, Companion E05 S5: `keeper-cli serve` hosts no messages module. A draft and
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

/// graph-modules E06 S6 (E06-REQ-19, *Not for programs*): through the socket nobody
/// exports a collection. The operation is an unknown one by either door, whatever
/// is asked of it, nobody names it, and the folder stays as it was.
#[tokio::test]
async fn a_serve_exports_no_collection() {
    let dir = fresh_state_dir();
    let mut child = spawn_serve(dir.path());
    let _ = wait_serving(&mut child);
    let client = Client::connect(dir.path(), "export-test").await;
    let client = client.expect("connects");
    let out = tempfile::tempdir().expect("a folder");
    for door in [Door::Cli, Door::Mcp] {
        let through = || keeper_wire_api::client::CallOptions {
            door: Some(door),
            ..Default::default()
        };
        let input = |folder: &str| {
            json!({"target": {"server": "local", "domain": "a"},
                "collection": "01JE0000000000000000000001", "folder": folder})
        };
        let unknown = client.call("graph.nope", json!({}), through()).await;
        let unknown = unknown.expect_err("no such operation");
        assert_eq!(unknown.code, Code::NotFound);
        let folder = out.path().display().to_string();
        for input in [
            input(&folder),
            input("/none"),
            json!({}),
            json!({"run": "x"}),
        ] {
            let refused = client.call("graph.export", input, through()).await;
            assert_eq!(refused, Err(unknown.clone()), "{door:?}");
        }
        let described = client
            .describe(Describe {
                door: Some(door),
                ..Describe::default()
            })
            .await
            .expect("describe");
        let mut named = described.operations.iter();
        assert!(!named.any(|entry| entry.id == "graph.export"));
    }
    assert_eq!(std::fs::read_dir(out.path()).expect("list").count(), 0);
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
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use keeper_graph::wire_host::Ineligible;
    use keeper_ports::server::ServerUrl;
    use keeper_ports::Unit;
    use keeper_wire_api::client::Client;
    use keeper_wire_api::Code;
    use serde_json::{json, Value};
    use ssp2::registration::registration_digest;

    use super::standin::{tagged, StandInServer, STANDIN_TOKEN};
    use super::{
        fresh_state_dir, read_first_line, stop, wait_exit, wait_serving, Reaped, WAIT_EXIT_TIMEOUT,
        WAIT_SERVING_TIMEOUT,
    };

    fn unit_pairs(unit: &Unit) -> Vec<(String, String)> {
        unit.scopes
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn serve_against(state: &Path, url: &str, databases: &[&str], domains: &[&str]) -> Command {
        let mut cmd = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")));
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

    fn resource_snapshot(root: &str, revision: &str) -> Value {
        use keeper_notes::chunk::{chunk_body, embedding_text};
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
        let mut child = crate::own_home::alone(tokio::process::Command::new(env!(
            "CARGO_BIN_EXE_keeper-cli"
        )))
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

    /// D-52: `--group-domain` serves a two-person group's domain for reading,
    /// beside the person's own, under `--writes apply` too; every other
    /// domain opened here stays an unknown id.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_domain_is_served_for_reading_beside_the_persons_own() {
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("team", "group", &["a1", "a2"]),
            ("crew", "group", &["a1", "a2"]),
        ]);
        let url = standin.url();
        let dir = fresh_state_dir();
        let mut cmd = serve_against(dir.path(), &url, &["mine", "team", "crew"], &["mine"]);
        cmd.args(["--group-domain", "team", "--writes", "apply"]);
        let mut server = Reaped(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn keeper-cli serve"),
        );
        let line = read_first_line(&mut server, WAIT_SERVING_TIMEOUT);
        let value: Value = serde_json::from_str(line.trim()).expect("one JSON line");
        assert_eq!(value["ok"], Value::Bool(true), "line={line}");
        let client = Client::connect(dir.path(), "test").await.expect("connect");
        let ask = |operation: &'static str, input: Value| {
            let client = &client;
            async move { client.call(operation, input, Default::default()).await }
        };

        // The group's directory is not waited for at the start.
        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        loop {
            let offered = ask("app.domains", json!({})).await.expect("app.domains");
            let names: Vec<&str> = offered["domains"]
                .as_array()
                .expect("domains")
                .iter()
                .filter_map(|d| d["domain"].as_str())
                .collect();
            if names == ["mine", "team"] {
                break;
            }
            assert_eq!(names, ["mine"], "nothing else is ever offered");
            assert!(Instant::now() < deadline, "the group's domain never came");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let on = |domain: &str| json!({"target": {"server": &url, "domain": domain}});
        let read = ask("accounts.domains", on("team")).await.expect("a read");
        assert_eq!(read["domains"][0]["kind"], "group");
        let unknown = ask("nope.nothing", json!({})).await.expect_err("unknown");
        assert_eq!(ask("accounts.domains", on("crew")).await, Err(unknown));

        let mut submit = on("team");
        submit["kind"] = json!("okf.describe");
        submit["input"] = json!({});
        let refused = ask("jobs.submit", submit).await.expect_err("a write");
        assert_eq!(refused.code, Code::Refused, "{refused:?}");
        assert_eq!(
            refused.message,
            keeper_wire_api::sentence(Code::Refused, "group_read_only")
        );
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));
    }

    /// D-52: a `--group-domain` that may not be read now is named on stderr
    /// and never served, and the person's own domain is served all the same;
    /// one not opened here is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_domain_that_is_none_leaves_the_persons_own_served() {
        let standin =
            StandInServer::start(&[("mine", "personal", &["a1"]), ("own", "personal", &["a1"])]);
        let url = standin.url();
        let dir = fresh_state_dir();
        let mut cmd = serve_against(dir.path(), &url, &["mine", "own"], &["mine"]);
        cmd.args(["--group-domain", "own"]);
        let mut server = Reaped(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn keeper-cli serve"),
        );
        let line = read_first_line(&mut server, WAIT_SERVING_TIMEOUT);
        assert!(line.contains("\"ok\":true"), "line={line}");
        let client = Client::connect(dir.path(), "test").await.expect("connect");
        let offered = client
            .call("app.domains", json!({}), Default::default())
            .await
            .expect("app.domains");
        assert_eq!(
            offered["domains"],
            json!([{"server": &url, "domain": "mine"}])
        );
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));

        let dir = fresh_state_dir();
        let mut cmd = serve_against(dir.path(), &url, &["mine"], &["mine"]);
        cmd.args(["--group-domain", "team"]);
        let mut server = Reaped(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn keeper-cli serve"),
        );
        let line = read_first_line(&mut server, WAIT_SERVING_TIMEOUT);
        assert!(line.contains("not_listable"), "line={line}");
        assert_eq!(wait_exit(&mut server, WAIT_EXIT_TIMEOUT).code(), Some(3));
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
        let shown = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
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
            serde_json::to_value(keeper_hq_client::home::built_in().answer()).unwrap()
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
        let dir = fresh_state_dir();
        seed_files(dir.path(), "mine", &[(name, text)]);
        let content = keeper_testkit::blob_id(text.as_bytes());
        let cache = dir.path().join("mine.files/cache/sha256");
        std::fs::create_dir_all(&cache).expect("the cache");
        let hex = content.strip_prefix("sha256:").expect("a digest");
        std::fs::write(cache.join(hex), text).expect("cached");
        dir
    }

    /// Makes `state`'s replica of `domain`, which holds the drive `tg` with
    /// `files`, each with its text and none with a node, and no byte of them.
    /// The first has the id `file1`.
    fn seed_files(state: &Path, domain: &str, files: &[(&str, &str)]) {
        use keeper_ports::{Replica as _, ReplicaSpec, RowOp};
        let replica = keeper_replica::SyncularReplica::open(ReplicaSpec {
            database: domain.to_owned(),
            path: state.join(format!("{domain}.sqlite")),
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
        let entry = |id: &str, name: &str, text: Option<&str>| {
            let content = text.map(|text| keeper_testkit::blob_id(text.as_bytes()));
            let Value::Object(values) = json!({
                "id": id, "domain": domain, "drive_key": format!("{domain}/tg"),
                "parent_id": "root1", "name": name, "name_fold": name,
                "kind": if text.is_some() { "file" } else { "dir" },
                "content_id": content, "size": text.map(str::len), "media_type": null,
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
        let mut rows = vec![entry("root1", "tg", None)];
        for (at, (name, text)) in (1..).zip(files) {
            rows.push(entry(&format!("file{at}"), name, Some(text)));
        }
        replica.mutate(rows).expect("seeded");
        replica.close();
        assert!(replica.join());
    }

    /// `keeper-cli --json graph search <words>` run in-process on `state`.
    fn search_once(state: &Path, url: &str, words: &str) -> Value {
        graph_once(state, url, &["search", words])
    }

    /// `keeper-cli --json graph <verb>` run in-process on `state`.
    fn graph_once(state: &Path, url: &str, verb: &[&str]) -> Value {
        let out = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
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

    /// D-48, E05-REQ-19: `serve` has a note that is only on the server fetched for
    /// its index, also a group's that it only lists for reading, and
    /// `graph.search` finds it by its text. A source file stays where it is. A
    /// verb run once fetches nothing.
    #[tokio::test]
    async fn serve_finds_the_notes_that_are_only_on_the_server_by_their_text() {
        let note = "The keeper of the light rows out at dusk.";
        let code = "fn lamp() { /* the keeper of the light */ }";
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("team", "group", &["a1", "a2"]),
        ]);
        let url = standin.url();
        let kept = keeper_testkit::store::StandIn::start("team");
        kept.seed(note.as_bytes());
        kept.seed(code.as_bytes());
        standin.keep_files("team", &kept);
        let dir = fresh_state_dir();
        seed_files(dir.path(), "team", &[("dusk.md", note), ("lamp.rs", code)]);
        let asked = || {
            let grants = kept.bodies().into_iter();
            let grants = grants.filter(|(path, _)| path.ends_with("/files/download-grant"));
            let entries = grants.map(|(_, body)| {
                let body: Value = serde_json::from_slice(&body).expect("a question");
                body["entry_id"].as_str().expect("an entry").to_owned()
            });
            entries.collect::<Vec<_>>()
        };
        let phrase = "\"rows out at dusk\"";
        let serve = || {
            let mut cmd = serve_against(dir.path(), &url, &["mine", "team"], &["mine"]);
            cmd.args(["--group-domain", "team", "--writes", "refuse"]);
            let cmd = cmd.stdout(Stdio::piped()).stderr(Stdio::null());
            Reaped(cmd.spawn().expect("spawn keeper-cli serve"))
        };

        let mut server = serve();
        wait_serving(&mut server);
        let client = Client::connect(dir.path(), "test").await.expect("connects");
        let input = json!({"target": {"server": &url, "domain": "team"}, "text": phrase});
        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        loop {
            // The group's directory is not waited for at the start.
            let answer = client.call("graph.search", input.clone(), Default::default());
            let answer = answer.await.unwrap_or_default();
            if answer["hits"][0]["file"]["name"] == "dusk.md" {
                break;
            }
            assert!(Instant::now() < deadline, "not found: {answer}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(asked(), ["file1"], "the note alone, and once");
        let content = keeper_testkit::blob_id(note.as_bytes());
        let hex = content.strip_prefix("sha256:").expect("a digest");
        let cached = dir.path().join("team.files/cache/sha256").join(hex);
        assert_eq!(std::fs::read(&cached).expect("cached"), note.as_bytes());
        drop(client);
        assert_eq!(stop(&mut server).code(), Some(0));

        // Its bytes are gone again: a verb run once does not bring them back.
        std::fs::remove_file(&cached).expect("removed");
        let out = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
            .args(["--json", "graph", "--state"])
            .arg(dir.path())
            .args(["--url", &url, "--database", "team", "--actor", "a1"])
            .args(["--client", "c1", "search", phrase])
            .env("KEEPER_GRAPH_TOKEN", STANDIN_TOKEN)
            .output()
            .expect("keeper-cli runs");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(asked(), ["file1"]);
        assert!(!cached.exists());
    }

    /// `domain`'s drive `tg` on the server, with one file `name` that holds `text`.
    fn drive_of(standin: &StandInServer, domain: &str, name: &str, text: &str) {
        let put = |table: &str, mut row: Value| {
            row["author_actor"] = json!("a1");
            row["author_client"] = json!("c1");
            standin.put_row(domain, table, row.as_object().expect("a row"));
        };
        let drives = json!([{"name": "tg", "root_id": "root1"}]);
        put(
            "files_head",
            json!({"id": domain, "domain": domain, "seq": "1", "event_id": "e1",
                   "digest": "d", "drives": drives}),
        );
        let content = keeper_testkit::blob_id(text.as_bytes());
        for (id, name, kind, content, size) in [
            ("root1", "tg", "dir", None, None),
            ("file1", name, "file", Some(content), Some(text.len())),
        ] {
            let entry = json!({
                "id": id, "domain": domain, "drive_key": format!("{domain}/tg"),
                "parent_id": "root1", "name": name, "name_fold": name, "kind": kind,
                "content_id": content, "size": size,
                "media_type": size.map(|_| "text/markdown"), "mtime_ms": 1,
                "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
            });
            put("files_entries", entry);
        }
    }

    /// D-98: an agent in another container than the node reads the text of a file of
    /// its person's own drive over the socket, through either door, and with the
    /// word on whose it is; a group's is refused with the reason. `keeper-cli files
    /// text` answers the same as the socket's client and in its own process.
    #[tokio::test]
    async fn a_node_hands_out_a_file_s_text_from_the_person_s_own_drive_alone() {
        use keeper_wire_api::{client::CallOptions, Door};

        let note = "The keeper of the light rows out at dusk.";
        let standin = StandInServer::start(&[
            ("mine", "personal", &["a1"]),
            ("team", "group", &["a1", "a2"]),
        ]);
        let url = standin.url();
        standin.take_sockets();
        // As its launcher names it, and as a node keeps its server.
        let server = url.trim_end_matches('/');
        let dir = fresh_state_dir();
        let _stores = ["mine", "team"].map(|domain| {
            let kept = keeper_testkit::store::StandIn::start(domain);
            kept.seed(note.as_bytes());
            standin.keep_files(domain, &kept);
            drive_of(&standin, domain, "dusk.md", note);
            kept
        });
        let mut cmd = serve_against(dir.path(), &url, &["mine", "team"], &["mine"]);
        cmd.args([
            "--group-domain",
            "team",
            "--node-context",
            "--writes",
            "refuse",
        ]);
        let cmd = cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut node = Reaped(cmd.spawn().expect("spawn keeper-cli serve"));
        wait_serving(&mut node);
        let client = Client::connect(dir.path(), "test").await.expect("connects");
        let ask = |domain: &str, door: Door| {
            let target = json!({"server": server, "domain": domain});
            let input = json!({"target": target, "entry": "file1", "chars": 10});
            let options = CallOptions {
                door: Some(door),
                ..CallOptions::default()
            };
            client.call("files.text", input, options)
        };
        // Neither a drive's rows, its map nor a group's directory is waited for at the
        // start, and while one is on its way nobody can say whose a text is.
        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        for domain in ["mine", "team"] {
            while match ask(domain, Door::Cli).await {
                Ok(page) => page["outside_content"] == true,
                Err(error) => error.code == Code::NotFound,
            } {
                assert!(Instant::now() < deadline, "{domain} never came");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        for door in [Door::Mcp, Door::Cli] {
            let page = ask("mine", door).await.expect("a page");
            assert_eq!(page["text"], "The keeper", "{page}");
            assert_eq!(
                (&page["path"], &page["next"]),
                (&json!("dusk.md"), &json!("1:10"))
            );
            assert_eq!(page["outside_content"], false, "{page}");
            let refused = ask("team", door).await.expect_err("a group's");
            assert_eq!(refused.code, Code::Refused, "{refused:?}");
            let why = keeper_wire_api::sentence(Code::Refused, "not_your_own");
            assert_eq!(refused.message, why);
        }

        // Its verb, as this node's client and, with no listener, in its own process.
        let verb = |domain: &str, more: &[&str]| {
            let mut cmd = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")));
            cmd.args(["files", "--state"]).arg(dir.path());
            cmd.args(["--database", domain]).args(more);
            cmd.args(["text", "--entry", "file1"]);
            let out = cmd.env("KEEPER_FILES_TOKEN", STANDIN_TOKEN).output();
            String::from_utf8(out.expect("keeper-cli runs").stdout).expect("UTF-8")
        };
        let read = |said: String| serde_json::from_str::<Value>(&said).expect("one JSON line");
        let page = read(verb("mine", &["--json"]));
        assert!(page.to_string().contains(note), "{page}");
        drop(client);
        assert_eq!(stop(&mut node).code(), Some(0));

        let alone = [
            "--url",
            &url,
            "--actor",
            "a1",
            "--client",
            "c1",
            "--wait-ms",
            "300",
        ];
        let page = read(verb("mine", &[&alone[..], &["--json"]].concat()));
        assert_eq!(
            (&page["ok"], &page["text"]),
            (&json!(true), &json!(note)),
            "{page}"
        );
        assert_eq!(verb("mine", &alone), format!("{note}\n"));
        let refused = read(verb("team", &[&alone[..], &["--json"]].concat()));
        assert_eq!(refused["code"], "not_your_own", "{refused}");
    }

    /// Seed `domain`'s drive `main` with folders and files `(id, parent_id, name, author, text)`
    /// (`text: None` = folder, `Some(body)` = file).
    fn seed_drive(
        standin: &StandInServer,
        domain: &str,
        store: &keeper_testkit::store::StandIn,
        entries: &[(&str, &str, &str, &str, Option<&str>)],
    ) {
        let put = |table: &str, author: &str, mut row: Value| {
            row["author_actor"] = json!(author);
            row["author_client"] = json!("c1");
            standin.put_row(domain, table, row.as_object().expect("a row"));
        };
        let drives = json!([{"name": "main", "root_id": "root1"}]);
        put(
            "files_head",
            "a1",
            json!({"id": domain, "domain": domain, "seq": "1", "event_id": "e1",
                   "digest": "d", "drives": drives}),
        );
        put(
            "files_entries",
            "a1",
            json!({
                "id": "root1", "domain": domain, "drive_key": format!("{domain}/main"),
                "parent_id": "root1", "name": "main", "name_fold": "main", "kind": "dir",
                "content_id": null, "size": null, "media_type": null, "mtime_ms": 1,
                "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
            }),
        );
        for (id, parent_id, name, author, text) in entries {
            let (kind, content, size, media_type) = match text {
                Some(body) => {
                    store.seed(body.as_bytes());
                    (
                        "file",
                        Some(keeper_testkit::blob_id(body.as_bytes())),
                        Some(body.len()),
                        Some("text/markdown"),
                    )
                }
                None => ("dir", None, None, None),
            };
            put(
                "files_entries",
                author,
                json!({
                    "id": id, "domain": domain, "drive_key": format!("{domain}/main"),
                    "parent_id": parent_id, "name": name, "name_fold": name.to_ascii_lowercase(),
                    "kind": kind, "content_id": content, "size": size,
                    "media_type": media_type, "mtime_ms": 1,
                    "mode": "normal", "revision": "1", "lifecycle": "live",
                    "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
                }),
            );
        }
    }

    /// D-103: `--group-inbox-text` validates exact domain names, refuses the
    /// general domain at start (by contract name, `--home`, or discovered kind),
    /// and warns cleanly without crashing when naming a domain not held here.
    #[tokio::test(flavor = "multi_thread")]
    async fn group_inbox_text_flag_validation_warnings_and_general_refusal() {
        let standin =
            StandInServer::start(&[("alpha", "personal", &["a1"]), ("org", "general", &["a1"])]);
        let url = standin.url();

        // Invalid domain names and contract general domain fail config validation (exit 2).
        for bad in [
            "*",
            "",
            "Alpha",
            "ab",
            "beta/inbox",
            keeper_accounts_api::grant::GENERAL_DOMAIN,
        ] {
            let dir = fresh_state_dir();
            let mut cmd = serve_against(dir.path(), &url, &["alpha"], &["alpha"]);
            cmd.args(["--group-inbox-text", bad]);
            let mut child = Reaped(
                cmd.stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn serve"),
            );
            let line = read_first_line(&mut child, WAIT_SERVING_TIMEOUT);
            assert!(line.contains("invalid_group_inbox_text"), "{bad:?}: {line}");
            assert_eq!(
                wait_exit(&mut child, WAIT_EXIT_TIMEOUT).code(),
                Some(2),
                "{bad:?}"
            );
            assert!(!dir.path().join("wire/wire.sock").exists());
        }

        // `--home` domain passed to `--group-inbox-text` is refused at config check (exit 2).
        {
            let dir = fresh_state_dir();
            let mut cmd = serve_against(dir.path(), &url, &["alpha", "org"], &["alpha"]);
            cmd.args(["--home", "org", "--group-inbox-text", "org"]);
            let mut child = Reaped(
                cmd.stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn serve"),
            );
            let line = read_first_line(&mut child, WAIT_SERVING_TIMEOUT);
            assert!(line.contains("invalid_group_inbox_text"), "{line}");
            assert_eq!(wait_exit(&mut child, WAIT_EXIT_TIMEOUT).code(), Some(2));
            assert!(!dir.path().join("wire/wire.sock").exists());
        }

        // A discovered general domain (even without `--home` and under another name)
        // is refused before serving (exit 3).
        {
            let dir = fresh_state_dir();
            let mut cmd = serve_against(dir.path(), &url, &["alpha", "org"], &["alpha"]);
            cmd.args(["--group-inbox-text", "org"]);
            let mut child = Reaped(
                cmd.stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn serve"),
            );
            let line = read_first_line(&mut child, WAIT_SERVING_TIMEOUT);
            assert!(line.contains("group_inbox_text_refused"), "{line}");
            assert_eq!(wait_exit(&mut child, WAIT_EXIT_TIMEOUT).code(), Some(3));
            assert!(!dir.path().join("wire/wire.sock").exists());
        }

        // Naming a domain the node does not hold prints a clear warning and serves normally.
        {
            let dir = fresh_state_dir();
            let mut cmd = serve_against(dir.path(), &url, &["alpha"], &["alpha"]);
            cmd.args(["--group-inbox-text", "ghost"]);
            let mut child = Reaped(
                cmd.stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn serve"),
            );
            wait_serving(&mut child);
            let client = Client::connect(dir.path(), "test").await.expect("connects");
            let domains = client
                .call("app.domains", json!({}), Default::default())
                .await
                .expect("app.domains");
            assert_eq!(domains["domains"][0]["domain"], "alpha");
            drop(client);
            assert_eq!(stop(&mut child).code(), Some(0));
            let mut stderr = String::new();
            std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
            assert!(
                stderr.contains("warning:") && stderr.contains("ghost"),
                "expected clear warning naming ghost on stderr, got: {stderr:?}"
            );
        }
    }

    /// D-103 end-to-end through real `keeper-cli serve` and real `keeper-cli mcp`:
    /// off = refused; on = inbox files in the named group domain (`beta`) answer with
    /// `outside_content: true` (for another member's and one's own files, under `inbox/`
    /// and `00-inbox/`, by entry id and path); non-inbox and look-alike folders in `beta`
    /// and inbox files in another group domain (`gamma`) stay refused `not_your_own`;
    /// personal domain (`alpha`) is unchanged; MCP cannot pass an extra field to widen it.
    #[tokio::test(flavor = "multi_thread")]
    async fn group_inbox_text_on_serve_and_mcp_answers_only_named_group_inbox() {
        use crate::mcp_common::{is_error, structured, text as mcp_text, McpDoor, Mode};
        use keeper_files_api::catalogue::READ_AS_OUTSIDE;
        use keeper_wire_api::{client::CallOptions, Door};

        let standin = StandInServer::start(&[
            ("alpha", "personal", &["a1"]),
            ("beta", "group", &["a1", "a2"]),
            ("gamma", "group", &["a1", "a2"]),
        ]);
        let url = standin.url();
        standin.take_sockets();
        let server = url.as_str();

        let store_alpha = keeper_testkit::store::StandIn::start("alpha");
        let store_beta = keeper_testkit::store::StandIn::start("beta");
        let store_gamma = keeper_testkit::store::StandIn::start("gamma");
        standin.keep_files("alpha", &store_alpha);
        standin.keep_files("beta", &store_beta);
        standin.keep_files("gamma", &store_gamma);

        seed_drive(
            &standin,
            "alpha",
            &store_alpha,
            &[
                ("a_wiki", "root1", "wiki", "a1", None),
                ("a_own", "a_wiki", "own.md", "a1", Some("Alpha own note.")),
            ],
        );
        seed_drive(
            &standin,
            "beta",
            &store_beta,
            &[
                ("b_inbox", "root1", "inbox", "a1", None),
                (
                    "b_other",
                    "b_inbox",
                    "from-other.md",
                    "a2",
                    Some("Beta inbox from a2."),
                ),
                (
                    "b_mine",
                    "b_inbox",
                    "from-me.md",
                    "a1",
                    Some("Beta inbox from a1."),
                ),
                ("b_legacy_dir", "root1", "00-inbox", "a1", None),
                (
                    "b_legacy",
                    "b_legacy_dir",
                    "legacy.md",
                    "a2",
                    Some("Beta 00-inbox item."),
                ),
                ("b_wiki", "root1", "wiki", "a1", None),
                (
                    "b_wiki_doc",
                    "b_wiki",
                    "doc.md",
                    "a1",
                    Some("Beta wiki doc."),
                ),
                ("b_old_dir", "root1", "inbox-old", "a1", None),
                (
                    "b_old",
                    "b_old_dir",
                    "trap.md",
                    "a2",
                    Some("Lookalike dash."),
                ),
                ("b_sub", "root1", "sub", "a1", None),
                ("b_sub_inbox", "b_sub", "inbox", "a1", None),
                (
                    "b_nested",
                    "b_sub_inbox",
                    "trap.md",
                    "a2",
                    Some("Lookalike nested."),
                ),
            ],
        );
        seed_drive(
            &standin,
            "gamma",
            &store_gamma,
            &[
                ("g_inbox", "root1", "inbox", "a1", None),
                (
                    "g_item",
                    "g_inbox",
                    "item.md",
                    "a2",
                    Some("Gamma inbox item."),
                ),
            ],
        );

        let not_your_own_msg = keeper_wire_api::sentence(Code::Refused, "not_your_own");

        // 1) Off: without `--group-inbox-text`, `beta`'s inbox file is refused `not_your_own`.
        {
            let dir = fresh_state_dir();
            let mut cmd = serve_against(dir.path(), &url, &["alpha", "beta"], &["alpha"]);
            cmd.args(["--group-domain", "beta", "--writes", "refuse"]);
            let mut node = Reaped(
                cmd.stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn serve"),
            );
            wait_serving(&mut node);
            let client = Client::connect(dir.path(), "test").await.expect("connects");
            let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
            let err = loop {
                let target = json!({"server": server, "domain": "beta"});
                match client
                    .call(
                        "files.text",
                        json!({"target": target, "entry": "b_other"}),
                        Default::default(),
                    )
                    .await
                {
                    Err(e) if e.code == Code::NotFound => {
                        assert!(Instant::now() < deadline, "beta never synced");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(e) => break e,
                    Ok(v) => panic!("expected refusal when flag is off, got {v}"),
                }
            };
            assert_eq!(err.code, Code::Refused);
            assert_eq!(err.message, not_your_own_msg);
            drop(client);
            assert_eq!(stop(&mut node).code(), Some(0));
        }

        // 2) On for `beta` alone (not `gamma`): test wire + real `keeper-cli mcp`.
        let dir = fresh_state_dir();
        let mut cmd = serve_against(dir.path(), &url, &["alpha", "beta", "gamma"], &["alpha"]);
        cmd.args([
            "--group-domain",
            "beta",
            "--group-domain",
            "gamma",
            "--group-inbox-text",
            "beta",
            "--writes",
            "refuse",
        ]);
        let mut node = Reaped(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn serve"),
        );
        wait_serving(&mut node);
        let client = Client::connect(dir.path(), "test").await.expect("connects");
        let ask = |domain: &str, mut body: Value, door: Door| {
            body["target"] = json!({"server": server, "domain": domain});
            let options = CallOptions {
                door: Some(door),
                ..CallOptions::default()
            };
            client.call("files.text", body, options)
        };

        // Wait until all three domains' directories and file entries are synced.
        let deadline = Instant::now() + WAIT_SERVING_TIMEOUT;
        loop {
            let alpha_ok = matches!(
                ask("alpha", json!({"entry": "a_own"}), Door::Cli).await,
                Ok(v) if v["outside_content"] == false
            );
            let beta_ok = matches!(
                ask("beta", json!({"entry": "b_other"}), Door::Cli).await,
                Ok(v) if v["state"] == "text"
            );
            let gamma_ok = matches!(
                ask("gamma", json!({"entry": "g_item"}), Door::Cli).await,
                Err(e) if e.code == Code::Refused
            );
            if alpha_ok && beta_ok && gamma_ok {
                break;
            }
            assert!(Instant::now() < deadline, "domains never synced");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Allowed inbox files in `beta` (other member, own, 00-inbox; entry & path; Cli & Mcp).
        for door in [Door::Cli, Door::Mcp] {
            for (body, expected) in [
                (json!({"entry": "b_other"}), "Beta inbox from a2."),
                (
                    json!({"drive": "main", "path": "inbox/from-other.md"}),
                    "Beta inbox from a2.",
                ),
                (json!({"entry": "b_mine"}), "Beta inbox from a1."),
                (json!({"entry": "b_legacy"}), "Beta 00-inbox item."),
                (
                    json!({"drive": "main", "path": "00-inbox/legacy.md"}),
                    "Beta 00-inbox item.",
                ),
            ] {
                let page = ask("beta", body.clone(), door)
                    .await
                    .unwrap_or_else(|e| panic!("{door:?} {body}: {e:?}"));
                assert_eq!(page["text"], expected, "{body}");
                assert_eq!(page["outside_content"], true, "{body}");
                assert_eq!(page["read_as"], READ_AS_OUTSIDE, "{body}");
            }

            // Outside inbox and look-alike folders in `beta` stay refused `not_your_own`.
            for body in [
                json!({"entry": "b_wiki_doc"}),
                json!({"drive": "main", "path": "wiki/doc.md"}),
                json!({"entry": "b_old"}),
                json!({"drive": "main", "path": "inbox-old/trap.md"}),
                json!({"entry": "b_nested"}),
                json!({"drive": "main", "path": "sub/inbox/trap.md"}),
            ] {
                let err = ask("beta", body.clone(), door)
                    .await
                    .expect_err("non-inbox refused");
                assert_eq!(err.code, Code::Refused, "{body}");
                assert_eq!(err.message, not_your_own_msg, "{body}");
            }

            // Another group domain (`gamma`) not named in `--group-inbox-text` stays refused.
            let err = ask("gamma", json!({"entry": "g_item"}), door)
                .await
                .expect_err("unnamed group refused");
            assert_eq!(err.code, Code::Refused);
            assert_eq!(err.message, not_your_own_msg);

            // Personal domain (`alpha`) is unchanged.
            let own = ask("alpha", json!({"entry": "a_own"}), door)
                .await
                .expect("alpha own");
            assert_eq!(own["text"], "Alpha own note.");
            assert_eq!(own["outside_content"], false);
        }

        // Through real `keeper-cli mcp --state <dir>` over stdio.
        let door = McpDoor::start(dir.path(), Mode::Discover).await;
        let allowed = door
            .call(
                "call_operation",
                json!({
                    "operation": "files.text",
                    "arguments": {
                        "target": {"server": server, "domain": "beta"},
                        "entry": "b_other"
                    }
                }),
            )
            .await;
        assert!(!is_error(&allowed), "{}", mcp_text(&allowed));
        let body = structured(&allowed);
        assert_eq!(body["result"]["text"], "Beta inbox from a2.", "{body}");
        assert_eq!(body["result"]["outside_content"], true, "{body}");
        assert_eq!(body["result"]["read_as"], READ_AS_OUTSIDE, "{body}");

        let refused_wiki = door
            .call(
                "call_operation",
                json!({
                    "operation": "files.text",
                    "arguments": {
                        "target": {"server": server, "domain": "beta"},
                        "entry": "b_wiki_doc"
                    }
                }),
            )
            .await;
        assert!(is_error(&refused_wiki), "{}", mcp_text(&refused_wiki));
        assert!(
            mcp_text(&refused_wiki).contains("REFUSED"),
            "{}",
            mcp_text(&refused_wiki)
        );

        let refused_gamma = door
            .call(
                "call_operation",
                json!({
                    "operation": "files.text",
                    "arguments": {
                        "target": {"server": server, "domain": "gamma"},
                        "entry": "g_item"
                    }
                }),
            )
            .await;
        assert!(is_error(&refused_gamma), "{}", mcp_text(&refused_gamma));
        assert!(
            mcp_text(&refused_gamma).contains("REFUSED"),
            "{}",
            mcp_text(&refused_gamma)
        );

        // MCP caller cannot pass an extra field to enable/widen group inbox text.
        let forged = door
            .call(
                "call_operation",
                json!({
                    "operation": "files.text",
                    "arguments": {
                        "target": {"server": server, "domain": "gamma"},
                        "entry": "g_item",
                        "group_inbox_text": true
                    }
                }),
            )
            .await;
        assert!(is_error(&forged), "{}", mcp_text(&forged));

        door.close().await;
        drop(client);
        assert_eq!(stop(&mut node).code(), Some(0));
    }
}

/// D-118: an absent `--state DIR` whose sibling `DIR.latch` still stands must
/// be detected by `places()` and refused before `state::claim` recreates `DIR`.
#[test]
fn missing_state_with_surviving_latch_is_refused_and_not_recreated() {
    let root = tempfile::tempdir().expect("tempdir");
    let state = root.path().join("gone");
    let latch = root.path().join("gone.latch");
    fs::create_dir(&latch).expect("create latch folder");
    fs::write(latch.join("latch"), b"").expect("write latch");

    for use_eq in [false, true] {
        let mut cmd = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")));
        cmd.args(["--json", "serve"]);
        if use_eq {
            cmd.arg(format!("--state={}", state.display()));
        } else {
            cmd.arg("--state").arg(&state);
        }
        cmd.args([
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

        let mut child = Reaped(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn keeper-cli serve"),
        );
        let status = wait_exit(&mut child, WAIT_EXIT_TIMEOUT);
        assert!(
            !status.success(),
            "expected refusal for missing state with latch (use_eq={use_eq}); status={status}"
        );
        assert!(
            !state.exists(),
            "missing state dir must not be recreated when sibling latch exists (use_eq={use_eq})"
        );
    }
}
