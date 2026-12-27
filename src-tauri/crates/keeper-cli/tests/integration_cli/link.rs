//! `keeper-cli link resolve` (story D1.3, E01-REQ-14; KD/AD-8): the
//! generated verb of the `link` module, run as a process in-process on a
//! state whose replica a sync seeded, with no server reachable. A node link
//! of the opened domain prints its target with the bound pair's server and
//! exits 0; a refused link prints `invalid_link` and exits non-zero.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::{Path, PathBuf};
use std::process::Command;

use keeper_ports::{Replica, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

/// Nothing listens here: the link never comes up.
const URL: &str = "http://127.0.0.1:9";
const DB: &str = "tgdrive";
const NODE: &str = "01JF0000000000000000000001";

/// A state directory with `tgdrive`'s replica holding one node.
fn seeded_state(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("keeper-cli-link-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).expect("state");
    let replica = SyncularReplica::open(ReplicaSpec {
        database: DB.to_owned(),
        path: state.join(format!("{DB}.sqlite")),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    let Value::Object(values) = json!({
        "graph": DB, "author_actor": "server", "author_client": "server",
        "id": NODE, "kind": "Resource", "title": "Harbor walk", "description": null,
        "description_source_id": null, "properties": "{}",
        "lifecycle": "active", "merged_into_id": null, "revision": "1",
        "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
    }) else {
        panic!("an object");
    };
    replica
        .mutate(vec![RowOp::Upsert {
            table: "kg_nodes".to_owned(),
            values,
            base_version: None,
        }])
        .expect("seeded");
    replica.close();
    assert!(replica.join(), "the seeding replica let go of its file");
    state
}

/// One `keeper-cli --json link resolve <link>` over `state`, `DB` opened:
/// its answer and exit code.
fn resolve(state: &Path, link: &str) -> (Value, Option<i32>) {
    let out = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
        .args(["--json", "link", "resolve", link, "--state"])
        .arg(state)
        .args([
            "--url",
            URL,
            "--database",
            DB,
            "--actor",
            "ana",
            "--client",
            "dev1",
        ])
        .env("KEEPER_GRAPH_TOKEN", "t")
        .output()
        .expect("keeper-cli runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let answer: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("{e}: {stdout}\n{}", String::from_utf8_lossy(&out.stderr)));
    (answer, out.status.code())
}

/// E01-REQ-14: a node link of the opened domain prints `{kind, domain, node,
/// server}` and exits 0; a view focused on it carries the same server.
#[test]
fn link_resolve_prints_the_target_of_an_opened_domain() {
    let state = seeded_state("node");
    let link = keeper_link_api::node_link(DB, NODE);
    let (answer, code) = resolve(&state, &link);
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(
        answer,
        json!({"kind": "node", "server": URL, "domain": DB, "node": NODE})
    );
    let (view, code) = resolve(&state, &keeper_link_api::view_link("journey", Some(&link)));
    assert_eq!(code, Some(0), "{view}");
    assert_eq!(
        view,
        json!({"kind": "view", "view": "journey",
               "focus": {"kind": "node", "server": URL, "domain": DB, "node": NODE}})
    );
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}

/// E01-REQ-14: a path link of the opened domain prints its decoded path
/// with the server; a path with a parent segment is refused.
#[test]
fn link_resolve_prints_a_path_target() {
    let state = seeded_state("path");
    let (answer, code) = resolve(
        &state,
        &keeper_link_api::path_link(DB, "notes/journal/2026/harbor walk.md"),
    );
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(
        answer,
        json!({"kind": "path", "server": URL, "domain": DB,
               "path": "notes/journal/2026/harbor walk.md"})
    );
    let (refused, code) = resolve(&state, "keeper://d/tgdrive/path/notes/%2E%2E/secrets");
    assert_eq!(refused["error"], "invalid_link", "{refused}");
    assert_ne!(code, Some(0));
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}

/// E01-REQ-10, E01-REQ-12: a refused link prints `invalid_link`, an unknown
/// domain `unknown_domain`, and neither exits 0.
#[test]
fn link_resolve_refuses_an_invalid_link_and_an_unknown_domain() {
    let state = seeded_state("refused");
    let (invalid, code) = resolve(&state, "keeper://d/tgdrive/path/notes/../secrets");
    assert_eq!(invalid["ok"], false, "{invalid}");
    assert_eq!(invalid["error"], "invalid_link", "{invalid}");
    assert!(
        !invalid.to_string().contains("secrets"),
        "the answer never repeats the link: {invalid}"
    );
    assert_ne!(code, Some(0));
    let (unknown, code) = resolve(&state, &keeper_link_api::node_link("elsewhere", NODE));
    assert_eq!(
        unknown,
        json!({"ok": false, "error": "unknown_domain", "detail": "unknown_domain"})
    );
    assert_ne!(code, Some(0));
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}
