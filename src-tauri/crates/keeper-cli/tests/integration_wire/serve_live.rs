#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use keeper_graph::wire_host::Ineligible;
use keeper_wire_api::client::Client;
use serde_json::{json, Value};

use super::reaped;
use reaped::Reaped;

const WAIT_LIVE_TIMEOUT: Duration = Duration::from_secs(60);
const WAIT_EXIT_TIMEOUT: Duration = Duration::from_secs(10);

fn required_env(name: &str) -> String {
    let value = std::env::var(name)
        .unwrap_or_else(|_| panic!("missing required environment variable {name}"));
    assert!(
        !value.is_empty(),
        "required environment variable {name} is empty"
    );
    value
}

fn fresh_state_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    dir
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

fn spawn_serve(
    state: &Path,
    url: &str,
    token: &str,
    databases: &[&str],
    actor: &str,
    client: &str,
    domains: &[&str],
) -> Reaped {
    let mut cmd = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")));
    cmd.args(["--json", "serve", "--state"])
        .arg(state)
        .args(["--url", url, "--actor", actor, "--client", client])
        .env("KEEPER_GRAPH_TOKEN", token);
    for db in databases {
        cmd.args(["--database", db]);
    }
    for domain in domains {
        cmd.args(["--domain", domain]);
    }
    Reaped(
        cmd.stdout(Stdio::piped())
            .spawn()
            .expect("spawn keeper-cli serve"),
    )
}

#[test]
#[ignore = "needs a real keeper-hq: KEEPER_HQ_LIVE_*"]
fn live_fresh_state_serves_the_personal_domain() {
    let url = required_env("KEEPER_HQ_LIVE_URL");
    let token = required_env("KEEPER_HQ_LIVE_TOKEN_1");
    let db = required_env("KEEPER_HQ_LIVE_DATABASE");
    let actor = required_env("KEEPER_HQ_LIVE_ACTOR");
    let client_id = required_env("KEEPER_HQ_LIVE_CLIENT");

    let dir = fresh_state_dir();
    let mut child = spawn_serve(
        dir.path(),
        &url,
        &token,
        &[db.as_str()],
        &actor,
        &client_id,
        &[db.as_str()],
    );

    let line = read_first_line(&mut child, WAIT_LIVE_TIMEOUT);
    let value: Value = serde_json::from_str(line.trim())
        .unwrap_or_else(|e| panic!("invalid json line {line:?}: {e}"));
    assert_eq!(
        value["ok"],
        Value::Bool(true),
        "expected serving ok=true, got line: {line}"
    );
    assert!(
        value["serving"].is_string(),
        "expected serving socket path string, got line: {line}"
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    rt.block_on(async {
        let client = Client::connect(dir.path(), "live")
            .await
            .expect("connect to keeper-cli serve socket");

        let offered = client
            .call("app.domains", json!({}), Default::default())
            .await
            .expect("app.domains");
        let names: Vec<String> = offered["domains"]
            .as_array()
            .expect("app.domains array")
            .iter()
            .map(|d| d["domain"].as_str().expect("domain name string").to_owned())
            .collect();
        assert_eq!(names, vec![db.clone()]);

        let accounts = client
            .call(
                "accounts.domains",
                json!({"target": {"server": &url, "domain": &db}}),
                Default::default(),
            )
            .await
            .expect("accounts.domains");
        assert_eq!(accounts["domains"][0]["kind"], "personal");
    });

    send_signal(child.id(), "-TERM");
    let status = wait_exit(&mut child, WAIT_EXIT_TIMEOUT);
    assert_eq!(
        status.code(),
        Some(0),
        "expected SIGTERM exit 0, got {status}"
    );
    println!("F1232_LIVE live_fresh_state_serves_the_personal_domain ok");
}

#[test]
#[ignore = "needs a real keeper-hq: KEEPER_HQ_LIVE_*"]
fn live_a_group_domain_is_not_served() {
    let Some(group_db) = std::env::var("KEEPER_HQ_LIVE_GROUP_DATABASE")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        println!(
            "F1232_LIVE live_a_group_domain_is_not_served skipped (KEEPER_HQ_LIVE_GROUP_DATABASE unset)"
        );
        return;
    };

    let url = required_env("KEEPER_HQ_LIVE_URL");
    let token = required_env("KEEPER_HQ_LIVE_TOKEN_1");
    let db = required_env("KEEPER_HQ_LIVE_DATABASE");
    let actor = required_env("KEEPER_HQ_LIVE_ACTOR");
    let client_id = required_env("KEEPER_HQ_LIVE_CLIENT");

    let dir = fresh_state_dir();
    let mut child = spawn_serve(
        dir.path(),
        &url,
        &token,
        &[db.as_str(), group_db.as_str()],
        &actor,
        &client_id,
        &[group_db.as_str()],
    );

    let line = read_first_line(&mut child, WAIT_LIVE_TIMEOUT);
    let status = wait_exit(&mut child, WAIT_LIVE_TIMEOUT);
    assert_eq!(
        status.code(),
        Some(3),
        "expected exit 3 for group domain, got {status}; line={line}"
    );
    let value: Value = serde_json::from_str(line.trim())
        .unwrap_or_else(|e| panic!("invalid json line {line:?}: {e}"));
    assert_eq!(value["ok"], Value::Bool(false), "line={line}");
    assert_eq!(value["error"], "not_listable", "line={line}");
    let detail = value["detail"].as_str().expect("detail string");
    // The group's directory reached this fresh state (not `never_synced`)
    // and names another person: the replica's half refuses it before the
    // kind is read; either half alone would refuse a group (123.7).
    assert_eq!(
        detail,
        format!(
            "{group_db} cannot be served: {}",
            Ineligible::OtherPerson.sentence()
        ),
        "line={line}"
    );
    println!("F1232_LIVE live_a_group_domain_is_not_served ok");
}
