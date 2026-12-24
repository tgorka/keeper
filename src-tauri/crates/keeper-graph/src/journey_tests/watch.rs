//! `graph.watch` stream, offline replica and signature bound tests.

use std::future::poll_fn;
use std::sync::Arc;
use std::time::Duration;

use keeper_graph_api::{GraphFindVm, GraphWatchEventVm};
use keeper_ports::{LinkState, Replica, RowOp, Source};
use keeper_runtime::Runtime;
use serde_json::json;
use tempfile::tempdir;

use super::*;

/// E01-REQ-10: no opening event; one commit updating two nodes is one tick
/// naming both at the next revision; a commit touching no graph row is
/// none; the stream ends when the replica closes.
#[tokio::test(flavor = "current_thread")]
async fn a_commit_is_one_tick_naming_the_nodes_it_changed() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    let before = w.replica.state().rows;
    w.replica
        .mutate(vec![
            node_at(
                HARBOR,
                "Resource",
                "Harbor walk",
                json!({"okf:status": "reviewed"}),
                "2",
            ),
            node_at(WINTER, "Resource", "Winter light", json!({}), "2"),
        ])
        .expect("a commit");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    let mut changed = ids(&[HARBOR, WINTER]);
    changed.sort();
    assert_eq!(
        event,
        GraphWatchEventVm {
            domain: DB.to_owned(),
            revision: (before + 1).to_string(),
            changed,
            more: false,
        }
    );
    // A commit of no graph row, then one of a tag: only the tag's node.
    w.replica
        .mutate(vec![upsert(
            "settings_values",
            json!({"id": "s1", "owner_actor": "ana", "device": "dev1", "key": "k",
                   "value": "v", "value_blob": null, "revision": 1,
                   "updated_by_client": "dev1", "updated_at_ms": 1,
                   "author_actor": "ana", "author_client": "dev1"}),
        )])
        .expect("a commit of no graph row");
    w.replica
        .mutate(vec![upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": id(TAG + 50), "node_id": id(JETTY), "tag_id": id(TAG),
                   "created_event_id": "e", "author_actor": "server", "author_client": "server"}),
        )])
        .expect("a tag");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    assert_eq!(
        event.changed,
        ids(&[JETTY]),
        "the settings commit is no tick"
    );
    assert_eq!(event.revision, w.replica.state().rows.to_string());
    // An edge names both its ends.
    w.replica
        .mutate(vec![edge(90_100, "okf:links_to", PILOT, LIGHTS, json!({}))])
        .expect("an edge");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    let mut ends = ids(&[PILOT, LIGHTS]);
    ends.sort();
    assert_eq!(event.changed, ends);
    w.replica.close();
    assert!(w.replica.join());
    assert!(next(&mut stream).await.is_none(), "the stream ends");
}

// ── E01-REQ-11 ─────────────────────────────────────────────────────────

/// E01-REQ-11, INV-18: with no link at all, find and watch answer from the
/// replica, and neither asks the server anything.
#[tokio::test(flavor = "current_thread")]
async fn find_and_watch_never_ask_the_server() {
    let dir = tempdir().expect("dir");
    let inner = open(dir.path());
    seeded(&inner);
    let recording = Arc::new(Recording::new(Arc::clone(&inner), LinkState::Offline));
    let (_, d) = Runtime::build(
        info(),
        vec![Arc::new(module(
            dir.path(),
            Arc::clone(&recording) as Arc<dyn Replica>,
        ))],
    )
    .expect("starts");
    let page: GraphFindVm = serde_json::from_value(
        d.call(
            "graph.find",
            json!({"target": target(), "text": "harbor", "tags": ["harbor"]}),
        )
        .await
        .expect("a page"),
    )
    .expect("shape");
    assert_eq!(hits(&page), ids(&[HARBOR, LIGHTS]));
    let mut stream = d.watch("graph.watch", json!({"target": target()}));
    inner
        .mutate(vec![node_at(
            LIGHTS,
            "Resource",
            "Harbor lights",
            json!({}),
            "2",
        )])
        .expect("a commit");
    let tick = next(&mut stream).await.expect("a tick").expect("ok");
    assert_eq!(tick["changed"], json!([id(LIGHTS)]));
    assert_eq!(recording.remote(), 0, "no remote call");
}

// ── E01-REQ-13 ─────────────────────────────────────────────────────────

/// E01-REQ-13: an unknown collection, and find or watch on a domain not
/// bound here, are the wire's unknown-domain bytes; for watch, the stream's
/// one item.
#[tokio::test(flavor = "current_thread")]
async fn unknown_is_unknown_for_find_and_watch() {
    let w = world();
    for collection in [id(999), id(HARBOR)] {
        let answer = w.find(json!({"collection": collection})).await;
        assert_eq!(answer.expect_err("unknown"), unknown(), "{collection}");
    }
    let elsewhere = json!({"server": SERVER, "domain": "other"});
    let answer =
        w.d.call("graph.find", json!({"target": elsewhere, "text": "x"}))
            .await;
    assert_eq!(answer.expect_err("unbound"), unknown());
    let mut stream = w.d.watch("graph.watch", json!({"target": elsewhere}));
    assert_eq!(
        next(&mut stream)
            .await
            .expect("one item")
            .expect_err("unbound"),
        unknown()
    );
    assert!(next(&mut stream).await.is_none(), "and nothing else");
}

// ── E01-REQ-14 ─────────────────────────────────────────────────────────

/// On a multi-thread runtime the opening read runs under `block_in_place`:
/// a commit after open is still a tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watch_opened_on_a_multi_thread_runtime_ticks() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    w.replica
        .mutate(vec![node_at(
            WINTER,
            "Resource",
            "Winter light",
            json!({}),
            "2",
        )])
        .expect("a commit");
    let tick = next(&mut stream).await.expect("a tick").expect("ok");
    assert_eq!(tick["changed"], json!([id(WINTER)]));
}

/// A tick naming more than a thousand nodes names the first thousand and
/// says `more`.
#[tokio::test(flavor = "current_thread")]
async fn a_tick_past_a_thousand_nodes_says_more() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    let ops: Vec<RowOp> = (0..1001u32)
        .map(|i| node(30_000 + i, "Concept", &format!("Many {i}"), json!({})))
        .collect();
    w.replica.mutate(ops).expect("a commit");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    assert!(event.more);
    assert_eq!(event.changed.len(), 1000);
}

/// One-off measurement (journey story 1.2 review): a tick's read for a
/// commit to a table outside the graph, on a domain of 50 000 nodes and 50
/// 000 edges, before (every fingerprint) and after (the signature alone).
/// Run with `--run-ignored only`; it asserts no timing.
#[tokio::test(flavor = "current_thread")]
#[ignore = "a measurement, printed"]
async fn measure_a_tick_on_a_large_domain() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    for chunk in 0..10u32 {
        let mut ops = Vec::new();
        for i in 0..5_000u32 {
            let n = 100_000 + chunk * 5_000 + i;
            ops.push(node(n, "Concept", &format!("N {n}"), json!({})));
            ops.push(edge(n + 100_000, "okf:links_to", n, 100_000, json!({})));
        }
        replica.mutate(ops).expect("seeded");
    }
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let time = |f: &dyn Fn()| {
        let runs = 5u32;
        let started = std::time::Instant::now();
        for _ in 0..runs {
            f();
        }
        started.elapsed() / runs
    };
    let before = time(&|| {
        crate::watch::fingerprints(&source).expect("prints");
    });
    let after = time(&|| {
        crate::watch::signature(&source).expect("signature");
    });
    let (_, rows) = crate::watch::signature(&source).expect("signature");
    println!("graph rows {rows}: full fingerprint read {before:?}, signature {after:?}");
}

/// The signature is integers: one commit that removes a tag membership and
/// adds another on the same node (the count unchanged) moves it.
#[tokio::test(flavor = "current_thread")]
async fn a_swapped_tag_membership_moves_the_signature() {
    let w = world();
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let (before, rows) = crate::watch::signature(&source).expect("signature");
    assert!(!before.contains('.'), "integer sums: {before}");
    w.replica
        .mutate(vec![
            RowOp::Delete {
                table: "kg_node_tags".into(),
                row_id: id(TAG + 1),
                base_version: None,
            },
            upsert(
                "kg_node_tags",
                json!({"graph": DB, "id": id(TAG + 60), "node_id": id(HARBOR),
                       "tag_id": id(TAG), "created_event_id": "e",
                       "author_actor": "server", "author_client": "server"}),
            ),
        ])
        .expect("a swap");
    let (after, rows_after) = crate::watch::signature(&source).expect("signature");
    assert_eq!(rows, rows_after, "the same count");
    assert_ne!(before, after);
}

/// Past the bound of rows fingerprinted, a graph commit ticks with no node
/// named and `more`; a commit of no graph row emits nothing.
#[tokio::test(flavor = "current_thread")]
async fn past_the_bound_a_tick_names_nothing_and_says_more() {
    let w = world();
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let mut stream = crate::watch::watch_with(source, 5);
    w.replica
        .mutate(vec![upsert(
            "settings_values",
            json!({"id": "s2", "owner_actor": "ana", "device": "dev1", "key": "k",
                   "value": "v", "value_blob": null, "revision": 1,
                   "updated_by_client": "dev1", "updated_at_ms": 1,
                   "author_actor": "ana", "author_client": "dev1"}),
        )])
        .expect("a commit of no graph row");
    let quiet = tokio::time::timeout(
        Duration::from_millis(500),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await;
    assert!(quiet.is_err(), "no tick: {quiet:?}");
    w.replica
        .mutate(vec![node_at(
            WINTER,
            "Resource",
            "Winter light",
            json!({}),
            "2",
        )])
        .expect("a graph commit");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    assert_eq!(
        (event.changed, event.more),
        (Vec::<String>::new(), true),
        "past the bound"
    );
}
