//! `keeper-cli graph cypher` (E05-REQ-18) run as a process over a state
//! whose replica a sync seeded, with no server reachable: the table for a
//! person and as JSON, and a mistake in the query.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::{Path, PathBuf};
use std::process::Command;

use keeper_ports::{Replica, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

/// Nothing listens here: the link never comes up.
const URL: &str = "http://127.0.0.1:9";
const DB: &str = "tgdrive";

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

fn upsert(table: &str, more: &Value) -> RowOp {
    let mut values = json!({
        "graph": DB, "author_actor": "server", "author_client": "server", "lifecycle": "active",
        "revision": "1", "created_event_id": "e", "updated_event_id": "e",
    });
    for (key, value) in more.as_object().expect("an object") {
        values[key] = value.clone();
    }
    let Value::Object(values) = values else {
        panic!("an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

fn node(n: u32, kind: &str, title: &str, properties: &Value) -> RowOp {
    upsert(
        "kg_nodes",
        &json!({"id": id(n), "kind": kind, "title": title, "description": null,
                "description_source_id": null, "properties": properties.to_string(),
                "merged_into_id": null, "lifecycle_revision": "1"}),
    )
}

fn edge(n: u32, relation: &str, from: u32, to: u32) -> RowOp {
    upsert(
        "kg_edges",
        &json!({"id": id(n), "from_id": id(from), "to_id": id(to), "type": relation,
                "properties": "{}"}),
    )
}

/// The state directory `keeper-cli graph --state` opens: `Harbour` with
/// `Notes` (three documents, two of them linked) and an empty folder.
fn seeded_state(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("keeper-cli-cypher-{}-{name}", std::process::id()));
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
    let plain = json!({});
    replica
        .mutate(vec![
            node(
                1,
                "Collection",
                "Harbour",
                &json!({"okf:profile_version": 2}),
            ),
            node(2, "Collection", "Notes", &plain),
            node(3, "Collection", "Empty", &plain),
            node(4, "Resource", "Pływy", &json!({"okf:status": "draft"})),
            node(5, "Resource", "Pilot station", &plain),
            node(6, "Resource", "Jetty", &plain),
            edge(11, "contains", 1, 2),
            edge(12, "contains", 1, 3),
            edge(13, "contains", 2, 4),
            edge(14, "contains", 2, 5),
            edge(15, "contains", 2, 6),
            edge(16, "okf:links_to", 4, 5),
        ])
        .expect("seeded");
    replica.close();
    assert!(replica.join(), "the seeding replica let go of its file");
    state
}

/// `keeper-cli [--json] graph … cypher <arguments>`: what it prints.
fn cypher(state: &Path, json: bool, arguments: &[&str]) -> (String, Option<i32>) {
    let mut command = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")));
    if json {
        command.arg("--json");
    }
    let out = command
        .args(["graph", "--state"])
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
            "cypher",
        ])
        .args(arguments)
        .env("KEEPER_GRAPH_TOKEN", "t")
        .output()
        .expect("keeper-cli runs");
    let stdout = String::from_utf8(out.stdout).expect("UTF-8");
    assert!(
        !stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (stdout.trim_end().to_owned(), out.status.code())
}

/// E05-REQ-18: the same table for a person and as JSON, offline.
#[test]
fn cypher_prints_its_table_from_the_replica_with_no_server() {
    let state = seeded_state("table");
    let query = "MATCH (f:Folder) OPTIONAL MATCH (f)-[:contains]->(n:File) \
                 RETURN f.title AS folder, count(n) AS files ORDER BY files DESC, folder";
    let (printed, code) = cypher(&state, false, &[query]);
    assert_eq!(code, Some(0), "{printed}");
    assert_eq!(
        printed,
        "folder   files\n-------  -----\nNotes    3\nEmpty    0\nHarbour  0\n3 rows."
    );
    let (answer, code) = cypher(&state, true, &[query]);
    assert_eq!(code, Some(0), "{answer}");
    let answer: Value = serde_json::from_str(&answer).expect("one JSON document");
    assert_eq!(answer["columns"], json!(["folder", "files"]));
    let values: Vec<Vec<&Value>> = (answer["rows"].as_array().expect("rows").iter())
        .map(|row| {
            row.as_array()
                .expect("cells")
                .iter()
                .map(|c| &c["value"])
                .collect()
        })
        .collect();
    assert_eq!(
        json!(values),
        json!([["Notes", 3], ["Empty", 0], ["Harbour", 0]])
    );

    // A node comes with its place, and `--params` and `--limit` are read.
    let (answer, _) = cypher(
        &state,
        true,
        &[
            "MATCH (n:File) WHERE n.title <> $but RETURN n ORDER BY n.title",
            "--params",
            r#"{"but": "Jetty"}"#,
            "--limit",
            "1",
        ],
    );
    let answer: Value = serde_json::from_str(&answer).expect("one JSON document");
    let placed = &answer["rows"][0][0]["nodes"][0];
    assert_eq!(placed["node"]["title"], "Pilot station", "{answer}");
    assert_eq!(placed["collection"]["title"], "Notes");
    assert_eq!(placed["incoming"], 1);
    assert_eq!(answer["truncated"], true);
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}

/// E05-REQ-11 on the command line: where the query is wrong and what to
/// write there; `--check` says the same without running it.
#[test]
fn cypher_says_where_a_query_is_wrong() {
    let state = seeded_state("mistake");
    for arguments in [
        &["MATCH (n) RETURN n.titel AS t"][..],
        &["MATCH (n) RETURN n.titel AS t", "--check"][..],
    ] {
        let (printed, _) = cypher(&state, false, arguments);
        assert_eq!(
            printed,
            "No property of a node is called `titel` here; did you mean `title`? (characters 19 to 24)\nWrite title there."
        );
    }
    let (printed, _) = cypher(&state, false, &["MATCH (n) RETURN n", "--check"]);
    assert_eq!(printed, "The query can run.");
    let (printed, _) = cypher(&state, false, &["CREATE (n:Folder)"]);
    assert_eq!(
        printed,
        "A query here only reads the graph: `CREATE` would change something. (characters 0 to 6)"
    );
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}
