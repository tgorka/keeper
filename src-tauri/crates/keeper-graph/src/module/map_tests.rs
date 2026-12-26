//! D-116: what a phone's and a tablet's map answers, what it does not have, and what it costs at
//! the size of the largest drive.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_core::Stream;
use keeper_ports::{Replica, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::Effect;
use serde_json::{json, Value};
use tempfile::tempdir;

use super::*;
use crate::river_tests::{id, open, Seed, DB, SERVER};

fn over(state: &std::path::Path, replica: &Arc<SyncularReplica>) -> LocalDispatcher {
    let map = GraphMap::new(
        state.to_path_buf(),
        vec![DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
            source: Ok(Source {
                database: DB.to_owned(),
                replica: Arc::clone(replica) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
    );
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, dispatcher) =
        keeper_runtime::Runtime::build(info, vec![Arc::new(map)]).expect("starts");
    dispatcher
}

fn asked(more: Value) -> Value {
    let mut input = json!({"target": {"server": SERVER, "domain": DB}});
    for (key, value) in more.as_object().expect("an object") {
        input[key] = value.clone();
    }
    input
}

/// The map declares reads alone, and every operation it does not declare is unknown.
#[tokio::test(flavor = "current_thread")]
async fn the_map_reads_and_has_no_way_to_change_the_graph() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let map = GraphMap::new(dir.path().to_path_buf(), Vec::new());
    let declared = map.manifest().operations;
    assert_eq!(declared.len(), MAP_READS.len());
    assert!(declared.iter().all(|spec| spec.effect == Effect::Read));

    let mut s = Seed::new();
    s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
    s.member(1, 2, "Collection", "Harbour", json!({}), Some("a"));
    s.member(2, 3, "Resource", "Tide table", json!({}), Some("a"));
    replica.mutate(s.ops).expect("committed");
    let d = over(dir.path(), &replica);

    let frame = d
        .call("graph.river", asked(json!({})))
        .await
        .expect("a frame");
    assert!(frame.to_string().contains("Harbour"), "{frame}");
    let node = asked(json!({"node": id(3)}));
    let node = d.call("graph.view_node", node).await.expect("a node");
    assert!(node.to_string().contains("Tide table"), "{node}");
    for (op, more) in [
        ("graph.find", json!({"text": "tide"})),
        ("graph.search", json!({"text": "tide"})),
    ] {
        let found = d.call(op, asked(more)).await.expect("an answer");
        assert!(found.to_string().contains("Tide table"), "{op}: {found}");
    }

    for spec in api::OPERATIONS {
        if MAP_READS.contains(&spec.id) {
            continue;
        }
        let refused = d.call(spec.id, json!({})).await.expect_err("not here");
        assert_eq!(refused.reason, "unknown_operation", "{}", spec.id);
    }
    let rules = asked(json!({"node": id(2)}));
    d.call("graph.rules", rules).await.expect("the rules");
    // Nothing was opened beside the replica: no queue, no projection.
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .expect("dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.retain(|name| !name.starts_with("graph.")); // The replica's own.
    assert_eq!(names, Vec::<String>::new());
}

/// An edit an earlier life of the device left waiting shows as waiting, as the Inspector of a computer
/// has it, and it goes on waiting there, byte for byte.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_left_waiting_is_read_and_stays() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let mut s = Seed::new();
    s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
    s.member(1, 2, "Resource", "Tide table", json!({}), Some("a"));
    replica.mutate(s.ops).expect("committed");
    let edit = api::GraphEditVm::SetProperty {
        node_id: id(2),
        key: "okf:status".to_owned(),
        value: api::GraphValueInput::Text("reviewed".to_owned()),
    };
    let before = crate::river_tests::dispatcher(dir.path(), &replica);
    let kept = before
        .call("graph.edit", asked(json!({"edit": edit})))
        .await
        .expect("an answer");
    assert_eq!(kept["kept"], true, "{kept}");
    drop(before);
    let file = crate::ui::queue_file(dir.path(), DB);
    let was = std::fs::read(&file).expect("its bytes");
    let d = over(dir.path(), &replica);
    for _ in 0..2 {
        let node = d
            .call("graph.view_node", asked(json!({"node": id(2)})))
            .await
            .expect("a node");
        let properties = node["properties"].as_array().expect("properties");
        let status = properties
            .iter()
            .find(|property| property["key"] == "okf:status")
            .expect("the status");
        assert_eq!(status["pending"], "setting", "{node}");
    }
    assert_eq!(std::fs::read(&file).expect("its bytes"), was);
}

/// The memory this process holds, in MB (Linux; 0 elsewhere).
fn held_mb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            let line = text
                .lines()
                .find(|line| line.starts_with(field))?
                .to_owned();
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(0, |kb| kb / 1024)
}

/// Seeds a drive of `nodes` nodes as the largest one is shaped: a tree of folders, one folder with
/// thousands of files, properties as a synced file's node has them, tags and links.
fn seed(replica: &SyncularReplica, nodes: u32) {
    let folders = nodes / 12;
    let mut s = Seed::new();
    s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
    for i in 2..=nodes {
        let holder = if i > folders && i % 40 == 0 {
            2
        } else {
            1 + (i * 7) % (i - 1).min(folders)
        };
        let kind = if i <= folders {
            "Collection"
        } else {
            "Resource"
        };
        s.member(holder, i, kind, &format!("Entry {i} of the harbour"), json!({
            "okf:type": (["note", "journal", "recording"][i as usize % 3]), "okf:status": "draft",
            "okf:source": {"entry_id": format!("01JFENTRY{i:017}"), "path": format!("folder/{holder}/entry-{i}.md")},
            "okf:extra": {"date": format!("2026-{:02}-{:02}", 1 + i % 12, 1 + i % 28), "author": format!("Author {}", i % 40)},
        }), Some("a"));
        if s.ops.len() >= 20_000 {
            replica
                .mutate(std::mem::take(&mut s.ops))
                .expect("committed");
        }
    }
    s.tag(
        9_000_000,
        "recording",
        &(folders + 1..folders + 343).collect::<Vec<_>>(),
    );
    for i in 0..nodes / 10 {
        let file = |n: u32| folders + 1 + n % (nodes - folders);
        s.edge(
            "okf:links_to",
            file(i * 13 + 1),
            file(i * 31 + 7),
            json!({}),
        );
    }
    replica.mutate(s.ops).expect("committed");
}

/// What each read of the map takes over the largest drive and beyond, in time and memory. Each case is
/// a process of its own, so that one's memory is not another's. Run by hand:
/// `MAP_DIR=/tmp/map cargo nextest run --release -p keeper-graph --features module --run-ignored only --no-capture size_of`.
async fn measure(what: &str, input: Value, nodes: u32) {
    // The drive is made once for all the cases when a folder for it is named.
    let made = tempdir().expect("dir");
    let dir = std::env::var("MAP_DIR").map_or_else(|_| made.path().to_path_buf(), Into::into);
    if !dir.join("graph.sqlite").exists() {
        std::fs::create_dir_all(&dir).expect("a folder");
        seed(&open(&dir), nodes);
        // What was written here waits to be sent, and the replica holds all of that in memory. A drive
        // that came from the server has nothing waiting: with it left, the figures are of the seeding.
        let db = rusqlite::Connection::open(dir.join("graph.sqlite")).expect("the file");
        db.execute("DELETE FROM _syncular_outbox", [])
            .expect("emptied");
    }
    // Opened anew, as an app that starts: nothing of the seeding counts.
    let replica = open(&dir);
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let d = over(&dir, &replica);
    let whole = crate::river_tests::dispatcher(&dir, &replica);
    d.call("graph.river", asked(json!({})))
        .await
        .expect("a frame");
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let before = held_mb("VmRSS");
    let begun = Instant::now();
    if what == "graph.watch" {
        let ticks: std::pin::Pin<Box<dyn Stream<Item = _> + Send>> = crate::watch::watch(source);
        let first = begun.elapsed();
        report(what, nodes, before, first, &[]);
        drop(ticks);
        return;
    }
    let d = if MAP_READS.contains(&what) {
        &d
    } else {
        &whole
    };
    d.call(what, asked(input.clone())).await.expect("an answer");
    let first = begun.elapsed();
    let mut times = Vec::new();
    for _ in 0..10 {
        let begun = Instant::now();
        d.call(what, asked(input.clone())).await.expect("an answer");
        times.push(begun.elapsed());
    }
    times.sort_unstable();
    report(what, nodes, before, first, &times);
}

fn report(what: &str, nodes: u32, before: u64, first: Duration, times: &[Duration]) {
    println!(
        "SIZE {what} nodes={nodes} first={first:?} median={:?} worst={:?} mb_before={before} mb_peak={} mb_after={}",
        times.get(times.len() / 2),
        times.last(),
        held_mb("VmHWM"),
        held_mb("VmRSS"),
    );
}

macro_rules! sizes {
    ($($name:ident: $op:literal, $input:tt;)*) => {$(
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        #[ignore = "a release build and a drive of 300 000 nodes"]
        async fn $name() {
            let nodes = std::env::var("MAP_NODES").ok().and_then(|n| n.parse().ok()).unwrap_or(300_000);
            measure($op, json!($input), nodes).await;
        }
    )*};
}

sizes! {
    size_of_river: "graph.river", {};
    size_of_river_in_a_wide_folder: "graph.river", {"focus": "01JF0000000000000000000002"};
    size_of_view_node: "graph.view_node", {"node": "01JF0000000000000000200000"};
    size_of_find: "graph.find", {"text": "entry 777"};
    size_of_find_members: "graph.find", {"collection": "01JF0000000000000000000002"};
    size_of_search: "graph.search", {"text": "harbour 4242"};
    size_of_watch: "graph.watch", {};
    size_of_vocabulary: "graph.vocabulary", {};
    size_of_cypher: "graph.cypher", {"query": "MATCH (f:Folder)-[:contains]->(n:File) RETURN f, n LIMIT 20"};
}
