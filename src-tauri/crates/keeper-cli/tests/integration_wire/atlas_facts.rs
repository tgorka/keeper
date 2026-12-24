//! Companion E04 S2: what `show_atlas` says of a link. Process tests: the
//! official SDK's client drives `keeper-cli mcp` over a real `keeper-cli
//! serve` with a seeded replica, or over a real `keeper-wire` server whose
//! dispatcher records every call. The expected stones are
//! `src/mcp/atlas/facts/vectors.json`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keeper_link_api::node_link;
use keeper_ports::RowOp;
use keeper_runtime_api::{Door as RtDoor, ErrorCode, OpError, Reply};
use serde_json::{json, Value};

use super::mcp_common;
use mcp_common::*;

const VECTORS: &str = include_str!("../../src/mcp/atlas/facts/vectors.json");
/// The most bytes an answer has (`atlas/mod.rs`, `ANSWER_BYTES`).
const ANSWER_BYTES: usize = 7_000;

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(now.as_millis()).unwrap()
}

/// The card `show_atlas` answers for `links`, in the contract's size.
async fn card(door: &McpDoor, links: &[String]) -> Value {
    let before = now_ms();
    let result = door.call("show_atlas", json!({"links": links})).await;
    assert!(!is_error(&result), "{}", text(&result));
    let card = structured(&result);
    assert!(compact(&card).len() <= ANSWER_BYTES);
    assert_eq!(serde_json::from_str::<Value>(&text(&result)).unwrap(), card);
    let read = card["as_of_ms"].as_u64().unwrap();
    assert!((before..=now_ms()).contains(&read), "dated when it is read");
    card
}

fn link(n: u32) -> String {
    node_link(LISTED, &node_id(n))
}

// ------------------------------------------------------------ a real replica

/// `op`, a node's row, with `column` set to `value`.
fn with(op: RowOp, column: &str, value: Value) -> RowOp {
    let RowOp::Upsert {
        table,
        mut values,
        base_version,
    } = op
    else {
        panic!("a node's row");
    };
    values.insert(column.to_owned(), value);
    RowOp::Upsert {
        table,
        values,
        base_version,
    }
}

/// Node 1 is the root, 2 a collection of 3 collections and 27 notes whose own
/// view would list nothing, 3 a dated note in 4, 5 an empty collection, 6 and
/// 7 have titles no card repeats as they are, 8 was deleted, 9 merged away, and
/// no collection holds 10.
fn rows(domain: &str) -> Vec<RowOp> {
    let view = json!({"okf:extra": {"keeper": {"view": {"mode": "title", "rows": 1}}}});
    let hostile = "<b>Tide</b>\r\n\u{202E}selbat\u{202C} \"now\" \u{2028}& \u{7}then";
    let node = |n, kind, title: &str, properties| node_row(domain, n, kind, title, properties);
    let mut rows = vec![
        node(1, "Collection", "Harbor", json!({"okf:profile_version": 2})),
        node(2, "Collection", "Boats", view),
        node(
            3,
            "Resource",
            "Tide tables",
            json!({"okf:extra": {"date": "2026-12-21"}}),
        ),
        node(4, "Collection", "Charts", json!({})),
        node(5, "Collection", "Empty shelf", json!({})),
        node(
            6,
            "Resource",
            hostile,
            json!({"okf:extra": {"date": "\u{202E}\n"}}),
        ),
        node(7, "Resource", &"🌊".repeat(4_000), json!({})),
        with(
            node(8, "Resource", "Sunk", json!({})),
            "lifecycle",
            json!("deleted"),
        ),
        with(
            node(9, "Resource", "Renamed", json!({})),
            "merged_into_id",
            json!(node_id(3)),
        ),
        node(10, "Resource", "Adrift", json!({})),
    ];
    let held = [(1, 2), (1, 4), (1, 5), (4, 3), (4, 6), (4, 7), (4, 8)];
    for (edge, (from, to)) in (1_000..).zip(held) {
        rows.push(contains_row(domain, edge, from, to));
    }
    for n in 0..30 {
        let kind = if n < 3 { "Collection" } else { "Resource" };
        // A low priority hides a member from the map, never from a card.
        let low = json!({"keeper:priority": 90});
        let title = format!("Boat {:02}", n + 1);
        rows.push(node(100 + n, kind, &title, low));
        rows.push(contains_row(domain, 2_000 + n, 2, 100 + n));
    }
    rows
}

/// Titles, paths, dates, counts and members are the replica's, plain and cut,
/// one stone for each different link in the agent's order.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_says_what_the_replica_holds() {
    let serve = Serve::listed(rows);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    for case in vectors["cards"].as_array().unwrap() {
        let links: Vec<String> = serde_json::from_value(case["links"].clone()).unwrap();
        let card = card(&door, &links).await;
        assert_eq!(
            serde_json::to_string_pretty(&card["stones"]).unwrap(),
            serde_json::to_string_pretty(&case["stones"]).unwrap(),
            "{}",
            case["name"]
        );
    }
    door.close().await;
}

/// The drive 1 with its main collection 2 of the same title. In 2: 3 holds a
/// collection of its own title, 4, with the note 5; and 6 repeats the drive's
/// title once more, with the note 7. 8 is beside the main collection, and
/// holds one of its own title, 9, with the note 10. No collection of the drive
/// holds 11, which holds one of its own title, 12, with the note 13.
fn repeated_titles(domain: &str) -> Vec<RowOp> {
    let nodes = [
        (1, "Collection", "Example"),
        (2, "Collection", "Example"),
        (3, "Collection", "Session records"),
        (4, "Collection", "Session records"),
        (5, "Resource", "First session"),
        (6, "Collection", "Example"),
        (7, "Resource", "Second session"),
        (8, "Collection", "Boats"),
        (9, "Collection", "Boats"),
        (10, "Resource", "Tide tables"),
        (11, "Collection", "Loose"),
        (12, "Collection", "Loose"),
        (13, "Resource", "Adrift"),
    ];
    let held = [
        (1, 2),
        (2, 3),
        (3, 4),
        (4, 5),
        (2, 6),
        (6, 7),
        (1, 8),
        (8, 9),
        (9, 10),
        (11, 12),
        (12, 13),
    ];
    let nodes = nodes.into_iter().map(|(n, kind, title)| {
        let root = json!({"okf:profile_version": 2});
        let properties = if n == 1 { root } else { json!({}) };
        node_row(domain, n, kind, title, properties)
    });
    let held = (1_000..).zip(held);
    nodes
        .chain(held.map(|(edge, (from, to))| contains_row(domain, edge, from, to)))
        .collect()
}

/// The path of each of `nodes`, read on one card.
async fn paths(door: &McpDoor, nodes: &[u32]) -> Vec<Value> {
    let links: Vec<String> = nodes.iter().map(|n| link(*n)).collect();
    let card = card(door, &links).await;
    let stones = card["stones"].as_array().unwrap();
    stones.iter().map(|stone| stone["path"].clone()).collect()
}

/// BUG-01 (bug 4.6): a drive and its main collection of one title are one step.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_names_a_drive_and_its_main_collection_once() {
    let serve = Serve::listed(repeated_titles);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    assert_eq!(
        paths(&door, &[2, 3, 4]).await,
        [
            json!(["Example"]),
            json!(["Example"]),
            json!(["Example", "Session records"]),
        ]
    );
    door.close().await;
}

/// BUG-02 (bug 4.6): two collections of one title further down are two steps,
/// also when the title is the drive's.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_keeps_a_title_repeated_further_down() {
    let serve = Serve::listed(repeated_titles);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    assert_eq!(
        paths(&door, &[5, 7, 10]).await,
        [
            json!(["Example", "Session records", "Session records"]),
            json!(["Example", "Example"]),
            json!(["Example", "Boats", "Boats"]),
        ]
    );
    door.close().await;
}

/// The accepted exception to BUG-02 (bug 4.6): a frame does not say that its
/// path starts at no drive's root, so two loose collections are one step too.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_names_two_loose_collections_of_one_title_once_which_is_accepted() {
    let serve = Serve::listed(repeated_titles);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    assert_eq!(paths(&door, &[13]).await, [json!(["Loose"])]);
    door.close().await;
}

/// E04-REQ-09: whatever the cause, the same bytes but for the link, and no
/// link where the agent's string is no node's.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_keeper_cannot_show_never_says_why() {
    let serve = Serve::listed(rows);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let unlisted = node_link(UNLISTED, &node_id(3));
    let cases = [
        ("unknown", link(77), true),
        ("deleted", link(8), true),
        ("merged away", link(9), true),
        ("held and not listed", unlisted.clone(), true),
        ("of no domain here", node_link("nowhere", &node_id(3)), true),
        ("malformed", "keeper://d/harbor/node/%zz".to_owned(), false),
        ("empty", String::new(), false),
        ("words", "Boats\u{202E}, please".to_owned(), false),
        ("a path", "keeper://d/harbor/path/tide.md".to_owned(), false),
        (
            "a view",
            keeper_link_api::view_link("journey", Some(&link(3))),
            false,
        ),
        ("too long", node_link(LISTED, &"a".repeat(400)), false),
    ];
    for (what, asked, echoed) in &cases {
        let card = card(&door, std::slice::from_ref(asked)).await;
        let link = if *echoed { asked.as_str() } else { "" };
        assert_eq!(
            compact(&card["stones"]),
            format!(r#"[{{"link":"{link}","state":"unavailable"}}]"#),
            "{what}"
        );
    }
    // Beside a stone that is shown too.
    let mixed = card(&door, &[unlisted, link(3), link(77)]).await;
    let states: Vec<&str> = mixed["stones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stone| stone["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["unavailable", "shown", "unavailable"]);
    door.close().await;
}

/// Put a row into its table, past the replica's own writer.
fn insert(replica: &rusqlite::Connection, op: RowOp) {
    let RowOp::Upsert { table, values, .. } = op else {
        panic!("a row to put");
    };
    let names: Vec<&str> = values.keys().map(String::as_str).collect();
    let marks = vec!["?"; names.len()].join(", ");
    let sql = format!(
        "INSERT INTO {table} ({}, _syncular_version) VALUES ({marks}, 1)",
        names.join(", ")
    );
    let values = values.values().map(|value| value.as_str());
    replica
        .prepare_cached(&sql)
        .unwrap()
        .execute(rusqlite::params_from_iter(values))
        .unwrap();
}

/// The story's measure: twelve links in a domain of 10,000 nodes, within two
/// seconds.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "local measurement only"]
async fn twelve_links_of_ten_thousand_nodes_are_quick() {
    let serve = Serve::listed(rows);
    // Straight into the tables a read asks: seeded as the others are, they
    // would be 20,000 changes `serve` sends before it starts.
    let mut replica =
        rusqlite::Connection::open(serve.path().join(format!("{LISTED}.sqlite"))).unwrap();
    replica.busy_timeout(Duration::from_secs(10)).unwrap();
    let bulk = replica.transaction().unwrap();
    for n in 10_001..=20_000 {
        let kind = if n <= 10_100 {
            "Collection"
        } else {
            "Resource"
        };
        let holder = if n <= 10_100 { 1 } else { 10_001 + n % 100 };
        let title = format!("Stone {n}");
        insert(&bulk, node_row(LISTED, n, kind, &title, json!({})));
        insert(&bulk, contains_row(LISTED, 100_000 + n, holder, n));
    }
    bulk.commit().unwrap();
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let links: Vec<String> = (0..12).map(|n| link(10_050 + n * 800)).collect();
    for round in 0..3 {
        let started = Instant::now();
        let card = card(&door, &links).await;
        let took = started.elapsed();
        println!("round {round}: {took:?}");
        assert_eq!(compact(&card).matches(r#""state":"shown""#).count(), 12);
        assert!(took < Duration::from_secs(2), "{took:?}");
    }
    door.close().await;
}

// ----------------------------------------------------- a recorded dispatcher

const SERVER: &str = "http://127.0.0.1:9/";

/// What `link.resolve` answers for a node link.
fn target(input: &Value) -> Value {
    let link = keeper_link_api::parse(input["link"].as_str().unwrap()).unwrap();
    let mut target = serde_json::to_value(keeper_link_api::LinkTargetVm::of(&link)).unwrap();
    target["server"] = json!(SERVER);
    target
}

fn vm(id: &str, kind: &str, title: &str) -> Value {
    json!({"id": id, "kind": kind, "title": title, "link": node_link(LISTED, id),
        "priority": "normal", "priority_number": null, "importance": null, "module": null,
        "date": null})
}

/// A stone of a frame: `node` with the members `rows`.
fn framed(node: Value, entries: usize, rows: &[Value]) -> Value {
    let rows: Vec<Value> = rows
        .iter()
        .map(|row| json!({"node": row, "incoming": 0, "selected": false}))
        .collect();
    json!({"node": node, "role": "current", "bank": null,
        "view": {"mode": "names", "rows": 8, "sort": "title", "stored": false},
        "collections": 0, "entries": entries, "rows": rows, "hidden_nodes": 0,
        "below_priority": 0, "hidden_edges": 0, "unfolded": false})
}

/// A frame of `graph.river` that stands in the root, with its member `own`
/// selected.
fn frame(own: Value) -> Value {
    let root = vm("root", "Collection", "Harbor");
    let stones = [framed(root.clone(), 1, std::slice::from_ref(&own))];
    json!({"ok": true, "domain": LISTED, "revision": "1", "layout": "journey", "budget": 1,
        "page": 0, "min_priority": "low", "path": [root],
        "focus": "root", "parent": null, "selected": own, "stones": stones, "banks": [],
        "edges": [], "hidden_nodes": 0, "hidden_edges": 0, "below_priority": 0})
}

/// Both reads' answers for any node: a note called after its id.
fn found(operation: &str, input: &Value) -> Reply {
    match operation {
        "link.resolve" => Ok(target(input)),
        "graph.river" => {
            let id = input["focus"].as_str().unwrap();
            Ok(frame(vm(id, "Resource", &format!("Note {id}"))))
        }
        other => panic!("{other} is no read of a card"),
    }
}

/// A keeper whose two reads answer as `answers` says; every other operation
/// is the fixture's own, which the door asks for when it starts.
fn listener(answers: impl Fn(&str, &Value) -> Answer + Send + Sync + 'static) -> FixtureListener {
    FixtureListener::start(Fixture {
        answers: Some(Box::new(move |operation, input| {
            ["link.resolve", "graph.river"]
                .contains(&operation)
                .then(|| answers(operation, input))
        })),
        ..Fixture::default()
    })
}

/// INV-1: the two reads of each different node link, as the MCP door, and
/// nothing else. A string that is no node link is never sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_reads_with_two_operations_as_the_mcp_door() {
    let fx = listener(|operation, input| now(found(operation, input)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    // What the door asked to know its tools is not the card's.
    fx.fixture.take_doors();
    let asked = [link(1), "look here".to_owned(), link(2), link(1)];
    let several = card(&door, &asked).await;
    assert_eq!(several["stones"].as_array().unwrap().len(), 3);
    let calls = std::mem::take(&mut *fx.fixture.calls.lock().unwrap());
    assert!(calls.iter().all(|call| call.door == RtDoor::Mcp));
    for n in [1, 2] {
        let id = node_id(n);
        let of = |operation: &str, key: &str, value: &str| {
            calls
                .iter()
                .filter(|call| call.operation == operation && call.input[key] == value)
                .count()
        };
        assert_eq!(of("link.resolve", "link", &link(n)), 1);
        assert_eq!(of("graph.river", "focus", &id), 1);
        assert_eq!(of("graph.river", "selected", &id), 1);
    }
    assert_eq!(calls.len(), 4);
    let pair = json!({"server": SERVER, "domain": LISTED});
    let mut rivers = calls.iter().filter(|call| call.operation == "graph.river");
    assert!(rivers.all(|call| call.input["target"] == pair && call.input["budget"] == 1));
    door.close().await;
}

/// The names of a collection's members are asked for only where the card
/// lists them: when it has one stone.
#[tokio::test(flavor = "multi_thread")]
async fn member_names_are_asked_for_one_stone_alone() {
    let fx = listener(|operation, input| now(found(operation, input)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let asked = |links: Vec<String>| {
        let (door, fx) = (&door, &fx);
        async move {
            fx.fixture.take_doors();
            card(door, &links).await;
            let calls = std::mem::take(&mut *fx.fixture.calls.lock().unwrap());
            let rivers = calls.into_iter().filter(|c| c.operation == "graph.river");
            rivers
                .map(|call| {
                    (
                        call.input["mode"].clone(),
                        call.input["rows_per_stone"].clone(),
                    )
                })
                .collect::<Vec<_>>()
        }
    };
    let names = (json!("names"), json!(8));
    let title = (json!("title"), json!(1));
    assert_eq!(asked(vec![link(1)]).await, std::slice::from_ref(&names));
    assert_eq!(asked(vec![link(1), link(1)]).await, [names]);
    assert_eq!(
        asked(vec![link(1), link(2)]).await,
        [title.clone(), title.clone()]
    );
    assert_eq!(asked(vec![link(1), "no link".to_owned()]).await, [title]);
    door.close().await;
}

/// Two spellings of one node's link are one stone, at the first one's place
/// and as the agent wrote it there.
#[tokio::test(flavor = "multi_thread")]
async fn two_spellings_of_a_link_are_one_stone() {
    let fx = listener(|operation, input| now(found(operation, input)));
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let shouted = link(1).replacen("keeper://d/", "KEEPER://D/", 1);
    let escaped = link(2).replacen("01JH", "%30%31JH", 1);
    // As long as a link may be, and past it: that one is no card's link.
    let every = |id: &str| -> String { id.bytes().map(|b| format!("%{b:02X}")).collect() };
    let long = node_link(LISTED, &"a".repeat(200));
    let too_long = long.replace(&"a".repeat(200), &every(&"a".repeat(200)));
    let asked = [
        shouted.clone(),
        link(2),
        link(1),
        escaped,
        long.clone(),
        too_long,
        link(1),
    ];
    let several = card(&door, &asked).await;
    let links: Vec<&str> = several["stones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stone| stone["link"].as_str().unwrap())
        .collect();
    assert_eq!(links, [shouted.as_str(), &link(2), &long, ""]);
    // So one collection spelt twice is alone on its card.
    fx.fixture.take_doors();
    let alone = card(&door, &[link(1), shouted]).await;
    assert_eq!(alone["stones"].as_array().unwrap().len(), 1);
    assert_eq!(alone["stones"][0]["link"], json!(link(1)));
    assert_eq!(fx.fixture.take_doors().len(), 2, "read once");
    door.close().await;
}

/// An answer that does not hold the node itself is no stone.
#[tokio::test(flavor = "multi_thread")]
async fn a_frame_without_the_node_shows_nothing() {
    let ids = [node_id(1), node_id(2), node_id(3), node_id(4)];
    let own = ids.clone();
    let fx = listener(move |operation, input| {
        let mut reply = found(operation, input).unwrap();
        if operation == "link.resolve" {
            if input["link"] == link(2) {
                reply = json!({"kind": "app_link"});
            }
        } else if input["focus"] == own[0] {
            reply = frame(vm("another", "Resource", "Another note"));
        } else if input["focus"] == own[2] {
            // The node as the last step alone, as a collection may come.
            reply["selected"] = Value::Null;
            let step = vm(&own[2], "Collection", "Charts");
            reply["path"].as_array_mut().unwrap().push(step);
        }
        now(Ok(reply))
    });
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let asked: Vec<String> = ids.iter().map(|id| node_link(LISTED, id)).collect();
    let card = card(&door, &asked).await;
    let none = |n: usize| json!({"state": "unavailable", "link": asked[n]});
    let shown = |n: usize, kind: &str, title: &str| {
        json!({"state": "shown", "link": asked[n], "kind": kind, "title": title,
            "path": ["Harbor"]})
    };
    assert_eq!(
        card["stones"],
        json!([
            none(0),
            none(1),
            shown(2, "Collection", "Charts"),
            shown(3, "Resource", &format!("Note {}", ids[3])),
        ])
    );
    door.close().await;
}

/// A frame says `ok`, always `true` in the contract: one that does not is no
/// answer about the node.
#[tokio::test(flavor = "multi_thread")]
async fn a_frame_that_is_not_ok_is_no_card() {
    let fx = listener(|operation, input| {
        let mut reply = found(operation, input).unwrap();
        if operation == "graph.river" {
            reply["ok"] = json!(false);
        }
        now(Ok(reply))
    });
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let result = door.call("show_atlas", json!({"links": [link(1)]})).await;
    assert!(is_error(&result));
    assert!(text(&result).starts_with("INTERNAL: "), "{}", text(&result));
    assert_eq!(result.structured_content, None);
    door.close().await;
}

/// A member whose link is longer than a card's is counted, not listed, and
/// does not cost the person the card.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_a_card_cannot_link_is_one_of_the_more() {
    let fx = listener(|operation, input| {
        let mut reply = found(operation, input).unwrap();
        if operation == "graph.river" {
            let own = vm(&node_id(1), "Collection", "Charts");
            let long = vm(&"a".repeat(400), "Resource", "Far");
            let near = vm(&node_id(2), "Resource", "Near");
            reply["stones"] = json!([framed(own.clone(), 2, &[long, near])]);
            reply["path"].as_array_mut().unwrap().push(own.clone());
            reply["selected"] = own;
        }
        now(Ok(reply))
    });
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let card = card(&door, &[link(1)]).await;
    let near = json!({"link": link(2), "kind": "Resource", "title": "Near"});
    assert_eq!(card["stones"][0]["members"], json!([near]));
    assert_eq!(card["stones"][0]["more"], 1);
    door.close().await;
}

/// E04-REQ-09: an error about the link is a stone; any other is keeper not
/// answering, and the whole call's.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_is_the_links_or_the_whole_calls() {
    for (code, said) in [
        (ErrorCode::NotFound, None),
        (ErrorCode::InvalidArgument, None),
        (ErrorCode::Refused, Some("REFUSED: ")),
        (ErrorCode::Unavailable, Some("UNAVAILABLE: ")),
        (ErrorCode::DeadlineExceeded, Some("DEADLINE_EXCEEDED: ")),
        (ErrorCode::ResourceExhausted, Some("RESOURCE_EXHAUSTED: ")),
        (ErrorCode::Internal, Some("INTERNAL: ")),
    ] {
        for failing in ["link.resolve", "graph.river"] {
            let fx = listener(move |operation, input| {
                let about = input["link"] == link(2) || input["focus"] == node_id(2);
                now(if operation == failing && about {
                    Err(OpError::new(code, "a_kind", "a detail"))
                } else {
                    found(operation, input)
                })
            });
            let door = McpDoor::start(fx.path(), Mode::Discover).await;
            let links = json!({"links": [link(1), link(2), link(3)]});
            let result = door.call("show_atlas", links).await;
            match said {
                None => assert_eq!(
                    structured(&result)["stones"][1],
                    json!({"state": "unavailable", "link": link(2)}),
                    "{failing} {code:?}"
                ),
                Some(said) => {
                    assert!(is_error(&result), "{failing} {code:?}");
                    assert!(text(&result).starts_with(said), "{}", text(&result));
                    assert_eq!(result.structured_content, None);
                }
            }
            door.close().await;
        }
    }
}

/// keeper stops with one link read and the next one asked: one tool error,
/// and no stone of the first.
#[tokio::test(flavor = "multi_thread")]
async fn keeper_stopped_between_two_links_is_one_error() {
    let waits = Arc::new(tokio::sync::Notify::new());
    let asked = Arc::clone(&waits);
    let mut fx = listener(move |operation, input| {
        if operation == "graph.river" && input["focus"] == node_id(2) {
            asked.notify_one();
            return Box::pin(std::future::pending());
        }
        now(found(operation, input))
    });
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let call = door.call("show_atlas", json!({"links": [link(1), link(2)]}));
    let (result, ()) = tokio::join!(call, async {
        waits.notified().await;
        fx.stop().await;
    });
    assert!(is_error(&result));
    assert!(
        text(&result).starts_with("UNAVAILABLE: "),
        "{}",
        text(&result)
    );
    assert_eq!(result.structured_content, None);
    // And with nothing listening at all, whatever the links are.
    let result = door
        .call("show_atlas", json!({"links": ["no link", link(1)]}))
        .await;
    assert_eq!(
        text(&result),
        "UNAVAILABLE: keeper is not running with its wire on"
    );
    assert_eq!(result.structured_content, None);
    door.close().await;
}

/// Counts itself while it is held.
struct Running(Arc<AtomicUsize>);

impl Running {
    fn one(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A call has ten seconds in all, however many links it has and wherever
/// keeper is stuck: the answer is the door's own sentence, no stone, and the
/// reads still in flight are cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_waits_for_keeper_ten_seconds_and_no_longer() {
    const DEADLINE: Duration = Duration::from_secs(10);
    let late = |links: Vec<String>, door: McpDoor| async move {
        let started = Instant::now();
        let call = door.call("show_atlas", json!({"links": links}));
        let result = tokio::time::timeout(DEADLINE * 2, call)
            .await
            .expect("the call ends");
        let took = started.elapsed();
        assert!(is_error(&result));
        assert_eq!(text(&result), "DEADLINE_EXCEEDED: the deadline passed");
        assert_eq!(result.structured_content, None);
        assert!(
            (DEADLINE..DEADLINE + Duration::from_secs(3)).contains(&took),
            "{took:?}"
        );
        door
    };
    // A listener that answers, and slower for each link than a call can wait
    // for all of them: every read is within its own time.
    let running = Arc::<AtomicUsize>::default();
    let held = Arc::clone(&running);
    let slow = listener(move |operation, input| {
        let reply = found(operation, input);
        let read = Running::one(&held);
        Box::pin(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            drop(read);
            reply
        })
    });
    let slow_door = McpDoor::start(slow.path(), Mode::Discover).await;
    // A listener that takes the connection and says nothing, not even `hello`.
    let mut silent = listener(|operation, input| now(found(operation, input)));
    let silent_door = McpDoor::start(silent.path(), Mode::Discover).await;
    let listening = silent.fall_silent().await;

    let (slow_door, silent_door) = tokio::join!(
        late((1..=12).map(link).collect(), slow_door),
        late(vec![link(1)], silent_door),
    );
    let gone = async {
        while running.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_millis(500), gone)
        .await
        .expect("the reads in flight were cancelled");
    slow_door.close().await;
    silent_door.close().await;
    drop(listening);
}

/// The connection's places are shared with the agent's other calls: four
/// links at once and no more, and the order is the agent's all the same.
#[tokio::test(flavor = "multi_thread")]
async fn four_links_are_read_at_once_and_stay_in_order() {
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let (now_running, seen) = (Arc::clone(&running), Arc::clone(&most));
    let fx = listener(move |operation, input| {
        let reply = found(operation, input);
        let running = Arc::clone(&now_running);
        seen.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        // The later a link, the sooner its answer.
        let id = input["focus"].as_str().unwrap_or_default();
        let late = (1..=12).find(|n| id == node_id(*n)).map_or(1, |n| 13 - n);
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(u64::from(late) * 15)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            reply
        })
    });
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let links: Vec<String> = (1..=12).map(link).collect();
    let card = card(&door, &links).await;
    let answered: Vec<&str> = card["stones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stone| stone["link"].as_str().unwrap())
        .collect();
    assert_eq!(answered, links);
    assert_eq!(most.load(Ordering::SeqCst), 4);
    door.close().await;
}

/// E04-REQ-02: twelve of the longest links, each with the longest texts, are
/// twelve stones in one answer, and every one keeps a title.
#[tokio::test(flavor = "multi_thread")]
async fn the_longest_card_keeps_every_stone() {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let fx = listener(|operation, input| {
        let mut reply = found(operation, input).unwrap();
        if operation == "graph.river" {
            let id = input["focus"].as_str().unwrap().to_owned();
            let mut own = vm(&id, &"🚤".repeat(60), &"🌊".repeat(500));
            own["date"] = json!("🕰".repeat(60));
            reply["selected"] = own;
            let step = vm("step", "Collection", &"⚓".repeat(90));
            reply["path"] = json!(vec![step; 20]);
        }
        now(Ok(reply))
    });
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let room = 400 - node_link(LISTED, "").len();
    for n in 10..22 {
        let id = format!("{n}{}", "a".repeat(room - 2));
        asked.lock().unwrap().push(node_link(LISTED, &id));
    }
    let links = asked.lock().unwrap().clone();
    assert!(links.iter().all(|link| link.len() == 400));
    let card = card(&door, &links).await;
    let stones = card["stones"].as_array().unwrap();
    assert_eq!(stones.len(), 12);
    for (stone, link) in stones.iter().zip(&links) {
        assert_eq!(stone["link"], json!(link));
        assert_eq!(stone["path"], json!([]));
        assert!(stone["title"].as_str().unwrap().starts_with('🌊'));
        assert_eq!(stone["kind"], "");
        assert_eq!(stone.get("date"), None);
    }
    door.close().await;
}
