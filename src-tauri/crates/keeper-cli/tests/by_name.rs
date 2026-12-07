//! Story 123.8 through a real socket, `keeper-cli` as the thin client of the
//! test composition (the adapter over a real `Hq` and a stand-in vault):
//!
//! - AC8: the `sessions` and `notes` verbs, which keeper-cli does not link,
//!   are offered and answer 123.8-AC2 to AC6 over the socket;
//! - AC4: `sessions follow --follow` prints two later messages, one JSON
//!   line each, in order, none of another session; SIGINT returns the open
//!   stream count to 0 within a second; unlisting ends it `NOT_FOUND`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(target_os = "linux")]

mod adapter;
mod reaped;

use std::io::{BufRead as _, BufReader, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adapter::listen;
use adapter::support::{
    days_ago, message, session, world, DirVaults, TestHost, NEURADRIVE, TGDRIVE,
};
use reaped::Reaped;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");

fn state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
    std::fs::write(
        dir.path().join(".keeper-cli"),
        "keeper-cli state directory\n",
    )
    .expect("marker");
    dir
}

/// Run `keeper-cli --json <args> --state <state>` to its end, off the
/// runtime: (code, the last JSON line of stdout).
async fn cli(state: &Path, args: &[&str]) -> (Option<i32>, Value, String) {
    let mut cmd = Command::new(BIN);
    cmd.arg("--json")
        .args(args)
        .arg("--state")
        .arg(state)
        .env_remove("KEEPER_GRAPH_TOKEN");
    let out = tokio::task::spawn_blocking(move || cmd.output().expect("runs"))
        .await
        .expect("join");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let last = stdout.lines().last().unwrap_or_default();
    let doc = serde_json::from_str(last).unwrap_or(Value::Null);
    (out.status.code(), doc, stdout)
}

fn vaults(dir: &Path) -> Arc<DirVaults> {
    let main = dir.join("main");
    std::fs::create_dir_all(&main).expect("vault");
    std::fs::write(main.join("alpha.md"), "the lighthouse keeper\n").expect("note");
    std::fs::write(main.join("beta.md"), "x".repeat(20_000)).expect("note");
    Arc::new(DirVaults {
        vaults: vec![("main".to_owned(), main)],
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac8_the_thin_client_offers_and_answers_verbs_it_does_not_link() {
    let world = world().await;
    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, None);
    ops.push(message("m1", "s", false, at));
    ops.push(message("m2", "s", true, at + 1000));
    world.write(TGDRIVE, ops);
    world.write(NEURADRIVE, session("n", at, None));
    let notes = tempfile::tempdir().expect("tempdir");
    let host = TestHost::new(&[TGDRIVE]);
    host.tick(&["main"]);
    let dir = state_dir();
    let state = dir.path();
    let server = listen(state, &world, vaults(notes.path()), Arc::clone(&host));

    let (code, _, help) = cli(state, &["--help"]).await;
    assert_eq!(code, Some(0), "{help}");
    for module in ["sessions", "notes"] {
        assert!(
            help.lines().any(|l| l.trim_start().starts_with(module)),
            "{module} not offered: {help}"
        );
    }

    let (code, list, raw) = cli(state, &["sessions", "list", "--database", TGDRIVE]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(list["sessions"][0]["id"], "s");
    assert_eq!(list["sessions"].as_array().expect("list").len(), 1);

    let (code, read, raw) = cli(
        state,
        &[
            "sessions",
            "read",
            "--session",
            "s",
            "--database",
            TGDRIVE,
            "--limit",
            "1",
        ],
    )
    .await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(read["messages"][0]["id"], "m1");
    assert_eq!(read["next"], "m1");

    let (code, other, raw) = cli(state, &["sessions", "list", "--database", NEURADRIVE]).await;
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(other["error"], "NOT_FOUND", "{raw}");

    let (code, hits, raw) = cli(
        state,
        &["notes", "search", "--vault", "main", "--text", "lighthouse"],
    )
    .await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(hits["hits"][0]["note"], "alpha");
    assert_eq!(hits["hits"][0]["line"], 1);

    let (code, body, raw) = cli(
        state,
        &["notes", "read", "--vault", "main", "--note", "beta"],
    )
    .await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(body["bytes"], 20_000);
    assert_eq!(body["next"], "16384");

    let (code, unticked, raw) = cli(
        state,
        &["notes", "search", "--vault", "other", "--text", "x"],
    )
    .await;
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(unticked["error"], "NOT_FOUND", "{raw}");
    server.stop().await;
}

/// Socket rung B: the `agents` and `hq` modules and the new `sessions` verbs
/// are offered by the thin client and answer over the socket; a write is
/// refused while the wire refuses changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rung_b_verbs_are_offered_and_answer_over_the_socket() {
    let world = world().await;
    world.write(TGDRIVE, session("s", days_ago(1), None));
    let notes = tempfile::tempdir().expect("tempdir");
    let host = TestHost::new(&[TGDRIVE]);
    let dir = state_dir();
    let state = dir.path();
    let server = listen(state, &world, vaults(notes.path()), Arc::clone(&host));

    let (code, _, help) = cli(state, &["--help"]).await;
    assert_eq!(code, Some(0), "{help}");
    for module in ["agents", "hq"] {
        assert!(
            help.lines().any(|l| l.trim_start().starts_with(module)),
            "{module} not offered: {help}"
        );
    }
    let (code, _, help) = cli(state, &["sessions", "--help"]).await;
    assert_eq!(code, Some(0), "{help}");
    for verb in [
        "members",
        "drives",
        "approvals",
        "rename",
        "archive",
        "settings",
        "new",
    ] {
        assert!(help.contains(verb), "sessions {verb} not offered: {help}");
    }

    let (code, agents, raw) = cli(state, &["agents", "list", "--database", TGDRIVE]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(agents["agents"][0]["agent"], "nixie", "{raw}");
    let (code, status, raw) = cli(state, &["hq", "status", "--database", TGDRIVE]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(status["database"]["name"], TGDRIVE, "{raw}");
    let (code, members, raw) = cli(
        state,
        &[
            "sessions",
            "members",
            "--session",
            "s",
            "--database",
            TGDRIVE,
        ],
    )
    .await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(members["owner"], true, "{raw}");

    let (code, refused, raw) = cli(
        state,
        &[
            "sessions",
            "rename",
            "--session",
            "s",
            "--title",
            "x",
            "--database",
            TGDRIVE,
        ],
    )
    .await;
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(refused["error"], "REFUSED", "{raw}");
    server.stop().await;
}

/// Socket rungs C and D: the new `notes` verbs and the `sync` module are
/// offered by the thin client and answer over the socket; writes are refused
/// while the wire refuses changes, and unticked vaults answer `NOT_FOUND`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rung_c_and_d_verbs_are_offered_and_answer_over_the_socket() {
    let world = world().await;
    let notes = tempfile::tempdir().expect("tempdir");
    let host = TestHost::new(&[TGDRIVE]);
    host.tick(&["main"]);
    let dir = state_dir();
    let state = dir.path();
    let server = listen(state, &world, vaults(notes.path()), Arc::clone(&host));

    let (code, _, help) = cli(state, &["--help"]).await;
    assert_eq!(code, Some(0), "{help}");
    assert!(
        help.lines().any(|l| l.trim_start().starts_with("sync")),
        "sync not offered: {help}"
    );

    let (code, vaults_ans, raw) = cli(state, &["notes", "vaults"]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(vaults_ans["vaults"][0]["id"], "main", "{raw}");
    assert_eq!(
        vaults_ans["vaults"].as_array().expect("vaults").len(),
        1,
        "{raw}"
    );

    let (code, list, raw) = cli(state, &["notes", "list", "--vault", "main"]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert_eq!(list["total"], 2, "{raw}");
    assert!(
        list["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .any(|row| row["note"] == "alpha"),
        "alpha missing from list: {raw}"
    );

    let (code, tags, raw) = cli(state, &["notes", "tags", "--vault", "main"]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert!(tags["tags"].is_array(), "{raw}");

    let (code, status, raw) = cli(state, &["sync", "status"]).await;
    assert_eq!(code, Some(0), "{raw}");
    assert!(
        status["folders"].as_array().expect("folders").is_empty(),
        "{raw}"
    );

    let (code, refused, raw) = cli(
        state,
        &["notes", "trash", "--vault", "main", "--note", "alpha"],
    )
    .await;
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(refused["error"], "REFUSED", "{raw}");
    assert!(notes.path().join("main").join("alpha.md").exists());

    let (code, refused, raw) = cli(state, &["sync", "now", "--vault", "main"]).await;
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(refused["error"], "REFUSED", "{raw}");

    let (code, unticked, raw) = cli(state, &["notes", "list", "--vault", "other"]).await;
    assert_ne!(code, Some(0), "{raw}");
    assert_eq!(unticked["error"], "NOT_FOUND", "{raw}");
    server.stop().await;
}

/// Read `n` lines of `child`'s stdout, off the runtime.
async fn lines(child: &mut Reaped, n: usize) -> (Vec<Value>, std::process::ChildStdout) {
    let stdout = child.stdout.take().expect("stdout");
    tokio::task::spawn_blocking(move || {
        let mut reader = BufReader::new(stdout);
        let mut got = Vec::new();
        for _ in 0..n {
            let mut line = String::new();
            reader.read_line(&mut line).expect("a line");
            got.push(serde_json::from_str(&line).expect("one JSON line"));
        }
        (got, reader.into_inner())
    })
    .await
    .expect("join")
}

fn follow(state: &Path) -> Reaped {
    Reaped(
        Command::new(BIN)
            .args([
                "--json",
                "sessions",
                "follow",
                "--session",
                "s",
                "--follow",
                "--database",
                TGDRIVE,
            ])
            .arg("--state")
            .arg(state)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("follow"),
    )
}

async fn until_open(server: &keeper_wire::Server, n: usize) {
    let start = Instant::now();
    while server.open_streams() != n {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "streams: {}",
            server.open_streams()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ac4_follow_prints_later_messages_and_ends_on_close_or_unlisting() {
    let world = world().await;
    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, None);
    ops.extend(session("other", at, None));
    ops.push(message("before", "s", true, at));
    world.write(TGDRIVE, ops);
    let notes = tempfile::tempdir().expect("tempdir");
    let host = TestHost::new(&[TGDRIVE]);
    let dir = state_dir();
    let state = dir.path();
    let server = listen(state, &world, vaults(notes.path()), Arc::clone(&host));

    let mut child = follow(state);
    until_open(&server, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.write(TGDRIVE, vec![message("x1", "other", true, at + 1000)]);
    world.write(TGDRIVE, vec![message("f1", "s", true, at + 2000)]);
    world.write(TGDRIVE, vec![message("f2", "s", false, at + 3000)]);
    let (got, _stdout) = lines(&mut child, 2).await;
    let ids: Vec<&str> = got
        .iter()
        .map(|e| e["message"]["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, ["f1", "f2"]);

    let _ = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    let sent = Instant::now();
    while server.open_streams() != 0 {
        assert!(
            sent.elapsed() < Duration::from_secs(1),
            "the stream is still open"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let status = tokio::task::spawn_blocking(move || child.wait().expect("wait"))
        .await
        .expect("join");
    assert_eq!(status.code(), Some(0));

    // Unlisting the domain mid-stream ends it NOT_FOUND.
    let mut child = follow(state);
    until_open(&server, 1).await;
    host.list(&[]);
    let mut stdout = child.stdout.take().expect("stdout");
    let (status, out) = tokio::task::spawn_blocking(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).expect("read");
        (child.wait().expect("wait"), out)
    })
    .await
    .expect("join");
    assert_ne!(status.code(), Some(0), "{out}");
    let last: Value = serde_json::from_str(out.lines().last().expect("a line")).expect("json");
    assert_eq!(last["error"], "NOT_FOUND", "{out}");
    until_open(&server, 0).await;
    server.stop().await;
}
