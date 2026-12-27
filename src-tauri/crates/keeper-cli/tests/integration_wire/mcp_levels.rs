//! `graph.level` through the MCP door: the real `keeper-cli mcp` over a real
//! `keeper-cli serve` that holds two domains and lists one. An agent reads
//! one collection at the three levels, and nothing of the other domain is in
//! any answer.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;

use keeper_ports::RowOp;
use serde_json::{json, Value};

use super::mcp_common;
use mcp_common::*;

const ROOT: u32 = 1;
const WIKI: u32 = 2;
const TOPIC: u32 = 3;
const FIRST: u32 = 10;
/// More members than one concise page holds.
const PAGES: u32 = 14;
const NOTE: &str = "Ask the harbour master first.";
const TEXT: &str = "# Tides\n\nHigh water is at six.";

fn row(table: &str, values: Value) -> RowOp {
    let Value::Object(values) = values else {
        panic!("a row is an object");
    };
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

fn about(row: RowOp, text: String) -> RowOp {
    let RowOp::Upsert {
        table,
        mut values,
        base_version,
    } = row
    else {
        panic!("an upsert");
    };
    values.insert("description".to_owned(), Value::String(text));
    RowOp::Upsert {
        table,
        values,
        base_version,
    }
}

fn content(domain: &str, n: u32, text: &str) -> RowOp {
    row(
        "kg_contents",
        json!({
            "graph": domain, "author_actor": "server", "author_client": "server",
            "id": node_id(n), "owner_node_id": node_id(TOPIC), "revision": "1",
            "body": json!({"inline_text": text}).to_string(), "generated_by": null,
            "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

/// One shape for both domains, each saying its own name in every text; the
/// unlisted one's nodes are numbered apart.
fn rows(domain: &str) -> Vec<RowOp> {
    let summary = json!({"okf:summary": {"$ref": {
        "entity_type": "content", "id": node_id(500), "revision": "1"}}});
    let file = json!({"$locator": {
        "kind": "internal", "management": "managed",
        "locator": format!("files:{domain}/{}", node_id(700)),
        "selector": null, "version": null, "format": null}});
    let topic = node_row(
        domain,
        TOPIC,
        "Collection",
        &format!("{domain} topic"),
        summary,
    );
    let mut rows = vec![
        node_row(
            domain,
            ROOT,
            "Collection",
            domain,
            json!({"okf:profile_version": 2}),
        ),
        node_row(domain, WIKI, "Collection", "Wiki", json!({})),
        about(topic, format!("What {domain} is.")),
        content(domain, 500, &format!("An overview of {domain}.")),
        content(domain, 501, NOTE),
        contains_row(domain, 900, ROOT, WIKI),
        contains_row(domain, 901, WIKI, TOPIC),
        row(
            "files_entries",
            json!({
                "id": node_id(700), "domain": domain, "drive_key": format!("{domain}/{domain}"),
                "parent_id": node_id(700), "name": "tides.md", "name_fold": "tides.md",
                "kind": "file", "content_id": keeper_testkit::blob_id(TEXT.as_bytes()),
                "size": TEXT.len(), "media_type": "text/markdown", "mtime_ms": 1,
                "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "a1", "author_client": "c1",
            }),
        ),
    ];
    for n in FIRST..FIRST + PAGES {
        let properties = if n == FIRST { file.clone() } else { json!({}) };
        let page = node_row(
            domain,
            n,
            "Resource",
            &format!("{domain} page {n}"),
            properties,
        );
        rows.push(about(page, format!("Page {n} of {domain}.")));
        rows.push(contains_row(domain, 1_000 + n, TOPIC, n));
    }
    if domain == UNLISTED {
        // A node only the other domain has.
        rows.push(node_row(
            domain,
            400,
            "Resource",
            "quayside only",
            json!({}),
        ));
    }
    rows
}

struct Agent {
    serve: Serve,
    door: McpDoor,
}

impl Agent {
    async fn raw(&self, domain: &str, mut input: Value, cursor: Option<&str>) -> (bool, String) {
        input["target"] = json!({"server": self.serve.url, "domain": domain});
        let mut call = json!({"operation": "graph.level", "arguments": input});
        if let Some(cursor) = cursor {
            call["cursor"] = json!(cursor);
        }
        let result = self.door.call("call_operation", call).await;
        let told = text(&result);
        assert!(!told.contains(UNLISTED), "{told}");
        (is_error(&result), told)
    }

    /// Every page of the answer.
    async fn pages(&self, input: Value) -> Vec<Value> {
        let (mut pages, mut cursor) = (Vec::new(), None::<String>);
        loop {
            let (refused, told) = self.raw(LISTED, input.clone(), cursor.as_deref()).await;
            assert!(!refused, "{told}");
            let answer: Value = serde_json::from_str(&told).unwrap();
            cursor = answer["next_cursor"].as_str().map(str::to_owned);
            pages.push(answer["result"].clone());
            if cursor.is_none() {
                return pages;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_reads_one_collection_at_the_three_levels() {
    let serve = Serve::listed(rows);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let mut agent = Agent { serve, door };

    let found = agent
        .door
        .call("search_operations", json!({"query": "level overview"}))
        .await;
    assert!(text(&found).contains("\"graph.level\""), "{}", text(&found));

    // While `tides.md` (bound to `FIRST`) is unread, `FIRST` is left out of
    // listings and refused directly as private.
    for (level, said) in [
        (0, "What harbor is."),
        (1, "An overview of harbor."),
        (2, NOTE),
    ] {
        let pages = agent
            .pages(json!({"node": node_id(TOPIC), "level": level}))
            .await;
        assert_eq!(pages.len(), 2, "ten members, then three");
        assert_eq!(pages[0]["level"], level);
        assert_eq!(pages[0]["state"], "current");
        assert_eq!(pages[0]["text"], said);
        assert_eq!(pages[1]["text"], Value::Null, "the text is told once");
        let members: Vec<&str> = pages
            .iter()
            .flat_map(|page| page["members"].as_array().unwrap())
            .map(|member| member["text"].as_str().unwrap())
            .collect();
        let expected: Vec<String> = (FIRST + 1..FIRST + PAGES)
            .map(|n| format!("Page {n} of harbor."))
            .collect();
        assert_eq!(members, expected);
    }

    // The root is told by its modules.
    let root = agent.pages(json!({"level": 1})).await;
    assert_eq!(root[0]["state"], "members");
    assert_eq!(root[0]["members"][0]["title"], "Wiki");

    // Asking directly for a node whose taggable file has not been read yet is
    // refused as private; once the file is in the local cache and judged open,
    // both direct reads and collection listings include it.
    agent.serve.go_offline();
    let page = json!({"node": node_id(FIRST), "level": 2});
    let (refused, told) = agent.raw(LISTED, page, None).await;
    assert!(refused && told.contains("private"), "{told}");
    let id = keeper_testkit::blob_id(TEXT.as_bytes());
    let cache = agent.serve.path().join("harbor.files/cache/sha256");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join(id.strip_prefix("sha256:").unwrap()), TEXT).unwrap();
    for level in [1, 2] {
        let input = json!({"node": node_id(FIRST), "level": level});
        let read = agent.pages(input).await;
        assert_eq!(read[0]["state"], "current", "{}", read[0]);
        assert_eq!(read[0]["text"], TEXT);
    }
    let pages = agent
        .pages(json!({"node": node_id(TOPIC), "level": 0}))
        .await;
    let members: Vec<&str> = pages
        .iter()
        .flat_map(|page| page["members"].as_array().unwrap())
        .map(|member| member["text"].as_str().unwrap())
        .collect();
    let expected: Vec<String> = (FIRST..FIRST + PAGES)
        .map(|n| format!("Page {n} of harbor."))
        .collect();
    assert_eq!(members, expected);

    // A node of the other domain, and that domain itself, are unknown ones.
    let unknown = agent
        .raw(LISTED, json!({"node": node_id(999), "level": 0}), None)
        .await;
    assert!(unknown.0 && unknown.1.contains("NOT_FOUND"), "{unknown:?}");
    let theirs = json!({"node": node_id(400), "level": 0});
    assert_eq!(agent.raw(LISTED, theirs.clone(), None).await, unknown);
    assert_eq!(agent.raw(UNLISTED, theirs, None).await, unknown);

    agent.door.close().await;
}

const ACTIVITY: u32 = 5;
const SETTINGS: u32 = 6;

/// [`rows`] with a module `activity` and one `settings`, each with a sentence
/// somebody stored on it.
fn live_rows(domain: &str) -> Vec<RowOp> {
    let mut all = rows(domain);
    for (n, module) in [(ACTIVITY, "activity"), (SETTINGS, "settings")] {
        let properties = json!({"keeper:module": module});
        let node = node_row(domain, n, "Collection", module, properties);
        all.push(about(node, "A stored sentence.".to_owned()));
        all.push(contains_row(domain, 910 + n, ROOT, n));
    }
    all
}

/// E02-REQ-14 as an agent meets it: the server comes into reach between two readings
/// of activity, the texts differ, and nothing was written for either.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_reads_activity_and_settings_as_they_are_now() {
    let serve = Serve::listed(live_rows);
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let agent = Agent { serve, door };
    let place = agent.serve.path().display().to_string();

    let replica = agent.serve.path().join(format!("{LISTED}.sqlite"));
    let graph = || {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let db = rusqlite::Connection::open_with_flags(&replica, flags).unwrap();
        let sql = "SELECT (SELECT count(*) FROM kg_events), \
                   (SELECT group_concat(id || revision) FROM kg_nodes), \
                   (SELECT count(*) FROM kg_contents)";
        db.query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
    };
    let read = async |agent: &Agent, node: u32, level: u32| {
        let pages = agent
            .pages(json!({"node": node_id(node), "level": level}))
            .await;
        let answer = &pages[0];
        assert_eq!(answer["state"], "current", "{answer}");
        assert_eq!(answer["generated"], false);
        let text = answer["text"].as_str().unwrap().to_owned();
        assert!(!text.contains("stored"), "{text}");
        assert!(!text.contains(&place), "{text}");
        text
    };
    let before: (i64, String, i64) = graph();

    // Settings first: its three levels, whose the value is among them.
    let sentence = read(&agent, SETTINGS, 0).await;
    let says = "What is set for this drive: search, only temp left out; connections, none.";
    assert_eq!(sentence, says);
    let overview = read(&agent, SETTINGS, 1).await;
    assert!(overview.contains("by keeper's own rule"), "{overview}");
    let whole = read(&agent, SETTINGS, 2).await;
    assert!(whole.contains("temp: never searched"), "{whole}");

    // No replica's socket is taken yet, so the link is not up.
    let up = ["sync, in step", "sync, connected", "sync, sending"];
    let is_up = |said: &str| up.iter().any(|word| said.contains(word));
    let mut first = Vec::new();
    for level in 0..3 {
        first.push(read(&agent, ACTIVITY, level).await);
    }
    assert!(!is_up(&first[0]), "{}", first[0]);
    agent.serve.go_online();
    let began = std::time::Instant::now();
    loop {
        let said = read(&agent, ACTIVITY, 0).await;
        if is_up(&said) {
            break;
        }
        assert!(began.elapsed().as_secs() < 90, "never up: {said}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    for (level, first) in (0..3).zip(&first) {
        let second = read(&agent, ACTIVITY, level).await;
        assert_ne!(&second, first, "level {level}");
    }

    // Both stand among the root's members with the same words.
    let root = agent.pages(json!({"level": 1})).await;
    let members = root[0]["members"].as_array().unwrap();
    let text_of = |n: u32| {
        let mut members = members.iter();
        let member = members.find(|member| member["id"] == node_id(n)).unwrap();
        member["text"].as_str().unwrap().to_owned()
    };
    assert_eq!(text_of(SETTINGS), says);
    assert!(is_up(&text_of(ACTIVITY)), "{}", text_of(ACTIVITY));

    assert_eq!(graph(), before, "a reading writes nothing");
    agent.door.close().await;
}
