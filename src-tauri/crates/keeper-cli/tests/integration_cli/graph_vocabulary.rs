//! `graph.vocabulary` from the command line (story 5.2 of the river's
//! search, E05-REQ-18): `keeper-cli --json graph … vocabulary` run as a
//! process over a state whose replica a sync seeded, with no server
//! reachable. The answer is the replica's own, through the real dispatcher:
//! the names a query can use, as it writes them, most used first.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::{Path, PathBuf};
use std::process::Command;

use keeper_ports::{Replica, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

/// Nothing listens here: the link never comes up.
const URL: &str = "http://127.0.0.1:9";
const DB: &str = "tgdrive";

const ROOT: u32 = 1;
const WALK: u32 = 2;
const LIGHTS: u32 = 3;
const TAG: u32 = 50;

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

/// `values` as a row of `table` the server wrote.
fn row(table: &str, values: Value) -> RowOp {
    let Value::Object(mut values) = values else {
        panic!("an object");
    };
    for (column, value) in [
        ("graph", DB),
        ("author_actor", "server"),
        ("author_client", "server"),
        ("created_event_id", "e"),
    ] {
        values.insert(column.to_owned(), json!(value));
    }
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

fn node(n: u32, kind: &str, title: &str, properties: Value) -> RowOp {
    row(
        "kg_nodes",
        json!({
            "id": id(n), "kind": kind, "title": title, "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "updated_event_id": "e",
        }),
    )
}

fn edge(n: u32, relation: &str, from: u32, to: u32, properties: Value) -> RowOp {
    row(
        "kg_edges",
        json!({
            "id": id(n), "from_id": id(from), "to_id": id(to), "type": relation,
            "properties": properties.to_string(), "lifecycle": "active", "revision": "1",
            "updated_event_id": "e",
        }),
    )
}

/// The state directory `keeper-cli graph --state` opens: a folder, two
/// documents in it, a link and a tag. Its name is short: keeper's socket is
/// under it, and its path holds 104 bytes on a Mac, whose temporary folder has
/// half of them.
fn seeded_state() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kc-vocab-{}", std::process::id()));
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
    replica
        .mutate(vec![
            node(
                ROOT,
                "Collection",
                "tgdrive",
                json!({"okf:profile_version": 2}),
            ),
            node(
                WALK,
                "Resource",
                "Harbor walk",
                json!({"okf:status": "draft", "keeper:priority": 10,
                       "okf:extra": {"date": "2026-12-18"}}),
            ),
            node(
                LIGHTS,
                "Resource",
                "Harbor lights",
                json!({"okf:status": "draft"}),
            ),
            edge(10, "contains", ROOT, WALK, json!({"order_key": "a0"})),
            edge(11, "contains", ROOT, LIGHTS, json!({})),
            edge(12, "okf:links_to", LIGHTS, WALK, json!({})),
            row(
                "kg_tags",
                json!({"id": id(TAG), "text": "sea", "label": null, "revision": "1",
                       "updated_event_id": "e"}),
            ),
            row(
                "kg_node_tags",
                json!({"id": id(TAG + 1), "node_id": id(WALK), "tag_id": id(TAG)}),
            ),
        ])
        .expect("seeded");
    replica.close();
    assert!(replica.join(), "the seeding replica let go of its file");
    state
}

/// `keeper-cli --json graph … vocabulary` over `state`: its answer and exit
/// code.
fn vocabulary(state: &Path) -> (Value, Option<i32>) {
    let out = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
        .args(["--json", "graph", "--state"])
        .arg(state)
        .args(["--url", URL, "--database", DB])
        .args(["--actor", "ana", "--client", "dev1", "vocabulary"])
        .env("KEEPER_GRAPH_TOKEN", "t")
        .output()
        .expect("keeper-cli runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let answer = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("{e}: {stdout}\n{}", String::from_utf8_lossy(&out.stderr)));
    (answer, out.status.code())
}

/// E05-REQ-18: every list of the seeded graph, offline, from the process.
#[test]
fn vocabulary_prints_the_replicas_names_with_no_server() {
    let state = seeded_state();
    let (answer, code) = vocabulary(&state);
    assert_eq!(code, Some(0), "{answer}");
    assert_eq!(
        (&answer["ok"], &answer["domain"]),
        (&json!(true), &json!(DB))
    );
    assert_eq!(
        answer["kinds"],
        json!([
            {"name": "Resource", "label": "file", "count": 2},
            {"name": "Collection", "label": "folder", "count": 1},
            {"name": "Tag", "label": "tag", "count": 1},
        ])
    );
    assert_eq!(
        answer["relations"],
        json!([
            {"name": "contains", "label": "contains", "count": 2},
            {"name": "HAS_TAG", "label": "has tag", "count": 1},
            {"name": "links_to", "label": "links to", "count": 1},
        ])
    );
    assert_eq!(
        answer["joins"],
        json!([
            {"relation": "contains", "from": "Collection", "to": "Resource", "count": 2},
            {"relation": "HAS_TAG", "from": "Resource", "to": "Tag", "count": 1},
            {"relation": "links_to", "from": "Resource", "to": "Resource", "count": 1},
        ])
    );
    let all = ["Resource", "Collection"];
    let expected = [
        ("title", "text", 3, json!([all, []]), json!([])),
        ("name", "text", 3, json!([all, []]), json!([])),
        ("path", "text", 3, json!([all, []]), json!([])),
        (
            "priority",
            "text",
            3,
            json!([all, []]),
            json!(["'normal'", "'high'"]),
        ),
        ("id", "text", 3, json!([all, []]), json!([])),
        (
            "kind",
            "text",
            3,
            json!([all, []]),
            json!(["'Resource'", "'Collection'"]),
        ),
        (
            "status",
            "text",
            2,
            json!([["Resource"], []]),
            json!(["'draft'"]),
        ),
        ("date", "date", 1, json!([["Resource"], []]), json!([])),
        ("tags", "list", 1, json!([["Resource"], []]), json!([])),
        ("text", "text", 1, json!([["Tag"], []]), json!(["'sea'"])),
        // Beside the band, which keeps the short name.
        (
            "`keeper:priority`",
            "number",
            1,
            json!([["Resource"], []]),
            json!(["10"]),
        ),
        (
            "extra",
            "map",
            1,
            json!([["Resource"], []]),
            json!(["{date: '2026-12-18'}"]),
        ),
        (
            "profile_version",
            "number",
            1,
            json!([["Collection"], []]),
            json!(["2"]),
        ),
        (
            "order_key",
            "text",
            1,
            json!([[], ["contains"]]),
            json!(["'a0'"]),
        ),
    ]
    .map(|(key, value, count, owners, samples)| {
        json!({
            "key": key, "label": key.trim_matches('`').trim_start_matches("keeper:").replace('_', " "),
            "value": value, "count": count,
            "kinds": owners[0], "relations": owners[1], "samples": samples,
        })
    });
    assert_eq!(answer["properties"], json!(expected));
    assert_eq!(answer["tags"], json!([{"text": "sea", "count": 1}]));
    let functions = answer["functions"].as_array().map(Vec::len);
    assert!(functions.is_some_and(|n| n > 0), "{answer}");
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}
