//! The river journey's frame from the command line (journey story 1.1,
//! E01-REQ-11, E01-REQ-12): `keeper-cli --json graph … river --focus <2026>`
//! run as a process over a state whose replica a sync seeded, with no server
//! reachable — and, where the kernel lets an unprivileged user make one, in a
//! network namespace with no route at all (`unshare -rn`). The frame is the
//! replica's: the path from the domain's root, four rows of 32 entries. Its
//! search too (journey story 1.2): `graph … find --text harbor` prints the
//! harbour entries grouped by collection with their paths. And a topic
//! (graph-modules 8.1): what carries its tag is its row, and a tag finds it.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::{Path, PathBuf};
use std::process::Command;

use keeper_ports::{Replica, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Map, Value};

/// Nothing listens here: the link never comes up.
const URL: &str = "http://127.0.0.1:9";
const DB: &str = "tgdrive";

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

fn upsert(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

fn node(n: u32, kind: &str, title: &str, properties: Value) -> RowOp {
    upsert(
        "kg_nodes",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server",
            "id": id(n), "kind": kind, "title": title, "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

fn contains(n: u32, from: u32, to: u32) -> RowOp {
    upsert(
        "kg_edges",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server",
            "id": id(n), "from_id": id(from), "to_id": id(to), "type": "contains",
            "properties": "{}", "lifecycle": "active", "revision": "1",
            "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

const ROOT: u32 = 1;
const NOTES: u32 = 2;
const JOURNAL: u32 = 3;
const Y2026: u32 = 4;
const WALK: u32 = 300;
const LIGHTS: u32 = 301;

/// The state directory `keeper-cli graph --state` opens, its `tgdrive`
/// replica holding the brief's path and 32 dated entries in 2026.
fn seeded_state(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("keeper-cli-river-{}-{name}", std::process::id()));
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
    let mut ops = vec![
        node(
            ROOT,
            "Collection",
            "tgdrive",
            json!({"okf:profile_version": 2}),
        ),
        node(NOTES, "Collection", "Notes", json!({})),
        node(JOURNAL, "Collection", "Journal", json!({})),
        node(
            Y2026,
            "Collection",
            "2026",
            json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 4, "sort": "date"}}}}),
        ),
        contains(10, ROOT, NOTES),
        contains(11, NOTES, JOURNAL),
        contains(12, JOURNAL, Y2026),
        node(WALK, "Resource", "Harbor walk", json!({})),
        node(LIGHTS, "Resource", "Harbor lights", json!({})),
        contains(13, JOURNAL, WALK),
        contains(14, NOTES, LIGHTS),
    ];
    for i in 0..32u32 {
        let date = entry_date(i);
        ops.push(node(
            100 + i,
            "Resource",
            &format!("Entry {i:02}"),
            json!({"okf:extra": {"date": date}}),
        ));
        ops.push(contains(200 + i, Y2026, 100 + i));
    }
    replica.mutate(ops).expect("seeded");
    replica.close();
    assert!(replica.join(), "the seeding replica let go of its file");
    state
}

fn river(state: &Path, focus: &str, wrap: Option<&[&str]>) -> (Value, Option<i32>) {
    run(state, &["river", "--focus", focus], wrap)
}

/// One `keeper-cli --json graph … <verb>` over `state`, optionally inside
/// `wrap` (a command prefix): its answer and exit code.
fn run(state: &Path, verb: &[&str], wrap: Option<&[&str]>) -> (Value, Option<i32>) {
    let bin = env!("CARGO_BIN_EXE_keeper-cli");
    let mut command = match wrap {
        Some(wrapper) => {
            let mut c = crate::own_home::alone(Command::new(wrapper[0]));
            c.args(&wrapper[1..]).arg(bin);
            c
        }
        None => crate::own_home::alone(Command::new(bin)),
    };
    command
        .args(["--json", "graph", "--state"])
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
        .args(verb)
        .env("KEEPER_GRAPH_TOKEN", "t");
    let out = command.output().expect("keeper-cli runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let answer: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("{e}: {stdout}\n{}", String::from_utf8_lossy(&out.stderr)));
    (answer, out.status.code())
}

/// The same state a river can read has a pending local commit. Context
/// reads open it pull-only and must not serve any of those local rows.
#[test]
fn context_map_refuses_offline_and_leaves_the_outbox_pending() {
    let state = seeded_state("context");
    let (answer, code) = run(&state, &["context-map", "--execution-id", "run"], None);
    assert_eq!(code, Some(1), "{answer}");
    assert_eq!(
        answer,
        json!({"ok":false,"error":"unavailable","detail":"Context unavailable"})
    );
    assert!(state.join(format!("{DB}.sqlite.pull-only.lock")).is_file());
    let error = SyncularReplica::open_pull_only(ReplicaSpec {
        database: DB.to_owned(),
        path: state.join(format!("{DB}.sqlite")),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .err()
    .expect("the pending commit still prevents a pull-only opening");
    assert!(error.to_string().contains("unsent commits"), "{error}");
    std::fs::remove_dir_all(state.parent().expect("test directory")).expect("cleanup");
}

fn assert_frame(answer: &Value) {
    let path: Vec<&str> = answer["path"]
        .as_array()
        .unwrap_or_else(|| panic!("a path: {answer}"))
        .iter()
        .filter_map(|n| n["title"].as_str())
        .collect();
    assert_eq!(path, ["tgdrive", "Notes", "Journal", "2026"], "{answer}");
    assert_eq!(answer["parent"], json!(id(JOURNAL)));
    let current: &Map<String, Value> = answer["stones"]
        .as_array()
        .and_then(|stones| stones.iter().find(|s| s["role"] == "current"))
        .and_then(Value::as_object)
        .expect("the current stone");
    assert_eq!(current["entries"], 32, "{answer}");
    let rows = current["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 4, "{answer}");
    // The four newest of the 32, newest first (ties by title).
    let mut seeded: Vec<(String, String)> = (0..32u32)
        .map(|i| (entry_date(i), format!("Entry {i:02}")))
        .collect();
    seeded.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let expected: Vec<&str> = seeded.iter().take(4).map(|(_, t)| t.as_str()).collect();
    let titles: Vec<&str> = rows
        .iter()
        .filter_map(|r| r["node"]["title"].as_str())
        .collect();
    assert_eq!(titles, expected, "{answer}");
}

fn titles(nodes: &Value) -> Vec<&str> {
    nodes
        .as_array()
        .map(|a| a.iter().filter_map(|n| n["title"].as_str()).collect())
        .unwrap_or_default()
}

/// `graph find --text harbor`'s page: the two harbour entries, each under
/// its collection with the path from the root.
fn assert_found(answer: &Value) {
    let groups: Vec<(Vec<&str>, Vec<&str>)> = answer["groups"]
        .as_array()
        .unwrap_or_else(|| panic!("groups: {answer}"))
        .iter()
        .map(|g| {
            let hits: Vec<&str> = g["hits"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|h| h["node"]["title"].as_str())
                        .collect()
                })
                .unwrap_or_default();
            (titles(&g["path"]), hits)
        })
        .collect();
    assert_eq!(
        groups,
        [
            (vec!["tgdrive", "Notes"], vec!["Harbor lights"]),
            (vec!["tgdrive", "Notes", "Journal"], vec!["Harbor walk"]),
        ],
        "{answer}"
    );
    assert_eq!(answer["count"], 2, "{answer}");
    assert_eq!(answer["next"], Value::Null, "{answer}");
}

fn entry_date(i: u32) -> String {
    format!("2026-{:02}-{:02}", 1 + i % 12, 1 + i % 28)
}

/// E01-REQ-11, E01-REQ-12: the frame, offline, from the process.
#[test]
fn river_prints_a_frame_from_the_replica_with_no_server() {
    let state = seeded_state("offline");
    let (answer, code) = river(&state, &id(Y2026), None);
    assert_eq!(code, Some(0), "{answer}");
    assert_frame(&answer);
    // An unknown focus is the wire's unknown domain, in its own bytes.
    let (unknown, code) = river(&state, &id(999), None);
    assert_eq!(
        unknown,
        json!({"ok": false, "error": "unknown_domain", "detail": "unknown_domain"})
    );
    assert_ne!(code, Some(0));
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}

/// Journey story 1.2, E01-REQ-11: `graph find --text harbor`, offline,
/// from the process.
#[test]
fn find_prints_the_harbour_entries_with_no_server() {
    let state = seeded_state("find");
    let (answer, code) = run(&state, &["find", "--text", "harbor"], None);
    assert_eq!(code, Some(0), "{answer}");
    assert_found(&answer);
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}

/// graph-modules 8.1: the topic `product` lists the page tagged
/// `product/benchmarks/vision` once, though it contains it too, and
/// `graph find --tag product` finds it, from the process.
#[test]
fn a_topic_lists_the_page_that_carries_its_tag() {
    const PRODUCT: u32 = 400;
    const VISION: u32 = 401;
    let state = seeded_state("topic");
    let replica = SyncularReplica::open(ReplicaSpec {
        database: DB.to_owned(),
        path: state.join(format!("{DB}.sqlite")),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    let by = json!({"graph": DB, "created_event_id": "e", "author_actor": "server",
                    "author_client": "server"});
    let with = |own: Value| {
        let (Value::Object(mut row), Value::Object(own)) = (by.clone(), own) else {
            panic!("objects");
        };
        row.extend(own);
        Value::Object(row)
    };
    replica
        .mutate(vec![
            node(
                PRODUCT,
                "Collection",
                "Product",
                json!({"keeper:tag": "product"}),
            ),
            node(VISION, "Resource", "Vision", json!({})),
            contains(410, ROOT, PRODUCT),
            contains(411, NOTES, VISION),
            contains(412, PRODUCT, VISION),
            upsert(
                "kg_tags",
                with(
                    json!({"id": id(420), "text": "product/benchmarks/vision", "label": null,
                            "revision": "1", "updated_event_id": "e"}),
                ),
            ),
            upsert(
                "kg_node_tags",
                with(json!({"id": id(421), "node_id": id(VISION), "tag_id": id(420)})),
            ),
        ])
        .expect("a topic");
    replica.close();
    assert!(replica.join(), "the seeding replica let go of its file");

    let (frame, code) = river(&state, &id(PRODUCT), None);
    assert_eq!(code, Some(0), "{frame}");
    let topic = &frame["stones"][0];
    assert_eq!(topic["node"]["title"], "Product", "{frame}");
    let rows: Vec<&str> = topic["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["node"]["title"].as_str())
        .collect();
    assert_eq!(rows, ["Vision"], "{frame}");
    assert_eq!(topic["entries"], 1, "{frame}");
    let (found, code) = run(&state, &["find", "--tag", "product"], None);
    assert_eq!(code, Some(0), "{found}");
    assert_eq!(found["count"], 1, "{found}");
    assert_eq!(found["groups"][0]["hits"][0]["node"]["title"], "Vision");
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}

/// E01-REQ-11: in a network namespace without a route (`unshare -rn`),
/// where this kernel lets an unprivileged user make one: the same frame.
#[test]
fn river_answers_the_same_with_no_network_at_all() {
    let unshare: &[&str] = &["unshare", "-rn"];
    let allowed = Command::new(unshare[0])
        .args(&unshare[1..])
        .arg("true")
        .status()
        .is_ok_and(|s| s.success());
    if !allowed {
        eprintln!("unshare -rn is not allowed here: the namespace run is skipped");
        return;
    }
    let state = seeded_state("unshared");
    let (outside, _) = river(&state, &id(Y2026), None);
    let (inside, code) = river(&state, &id(Y2026), Some(unshare));
    assert_eq!(code, Some(0), "{inside}");
    assert_frame(&inside);
    assert_eq!(inside["path"], outside["path"]);
    assert_eq!(inside["stones"], outside["stones"]);
    // The inspector's read too.
    let node = id(100);
    let (inspected, code) = run(&state, &["view-node", &node], Some(unshare));
    assert_eq!(code, Some(0), "{inspected}");
    assert_eq!(inspected["node"]["title"], "Entry 00", "{inspected}");
    assert_eq!(inspected["parent"]["title"], "2026", "{inspected}");
    // The search too (journey story 1.2).
    let (found, code) = run(&state, &["find", "--text", "harbor"], Some(unshare));
    assert_eq!(code, Some(0), "{found}");
    assert_found(&found);
    let _ = std::fs::remove_dir_all(state.parent().expect("dir"));
}
