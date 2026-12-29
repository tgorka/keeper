//! 123.6 (MA/AD-8): process tests for `keeper-cli mcp`. The official Rust
//! SDK's client (`rmcp`) drives the program as a child process over its
//! pipes; every JSON-RPC line both ways is tapped into a transcript, and the
//! listener behind it is a real `keeper-cli serve`, the app's test
//! composition (`debug app-start`), or a `keeper-wire` server over a fixture
//! dispatcher. No test calls the program's functions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_runtime_api::{Door as RtDoor, ErrorCode, OpError, Reply};
use keeper_wire_api::{Detail, OperationPage};
use rmcp::model::{CallToolResult, ReadResourceRequestParams};
use rmcp::service::ServiceError;
use serde_json::{json, Value};
use tokio::process::Command;

use super::adapter;
use super::handed;
use super::mcp_common;
use mcp_common::*;

const BINDING_URL: &str = "https://MiXeD.example.test/";
const PAIRED_URL: &str = "https://mixed.example.test";
const NOT_RUNNING: &str = "keeper is not running with its wire on";
const SERVE_SENTENCE: &str =
    "keeper-cli serve makes no proposals: they are made where keeper itself listens.";

fn tokens(text: &str) -> usize {
    tiktoken_rs::o200k_base()
        .expect("o200k_base")
        .encode_with_special_tokens(text)
        .len()
}

// ------------------------------------------------------------- the listeners

/// A directory whose `wire/wire.sock` forwards every connection to
/// `target`, counting the connections it accepted.
fn counting_proxy(target: PathBuf) -> (tempfile::TempDir, Arc<AtomicUsize>) {
    let dir = private_dir();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("wire"))
        .unwrap();
    let listener = tokio::net::UnixListener::bind(dir.path().join("wire/wire.sock")).unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            let target = target.clone();
            tokio::spawn(async move {
                let mut outbound = tokio::net::UnixStream::connect(target).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
            });
        }
    });
    (dir, accepted)
}

/// A listener that shares no envelope version: it answers every `hello`
/// with `close`, serving `keeper.wire.v2` only (H9).
fn other_version() -> tempfile::TempDir {
    let dir = private_dir();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("wire"))
        .unwrap();
    let listener = tokio::net::UnixListener::bind(dir.path().join("wire/wire.sock")).unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
                let close = json!({"type": "close", "wire": ["keeper.wire.v2"], "error": {
                    "code": "INVALID_ARGUMENT", "message": "no envelope version in common",
                    "retryable": false, "field": "/wire"}});
                let _ = write.write_all(format!("{close}\n").as_bytes()).await;
            });
        }
    });
    dir
}

// -------------------------------------------------------------- the checks

const FIXED: [&str; 3] = ["search_operations", "describe_operation", "call_operation"];

fn names(list: &Value) -> Vec<String> {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

fn tool<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("no tool {name}"))
}

/// AC4: a result validates against its tool's `outputSchema` (JSON Schema
/// 2020-12), and its text is the same value as compact JSON (W7 (b)'s rule
/// as decided: the data goes in the text block; B5's 200-byte line applies
/// only where the structured shape holds, which no observed client gave).
fn check_shape(list: &Value, tool_name: &str, result: &CallToolResult) {
    let meta = serde_json::to_value(&result.meta).unwrap();
    assert_eq!(meta["trust"], "untrusted", "{tool_name}: meta.trust");
    if is_error(result) {
        assert!(
            result.structured_content.is_none(),
            "{tool_name}: an error is text"
        );
        return;
    }
    let value = structured(result);
    let schema = tool(list, tool_name)["outputSchema"].clone();
    let validator = jsonschema::draft202012::new(&schema).expect("outputSchema compiles");
    assert!(
        validator.is_valid(&value),
        "{tool_name}: {value} does not validate against {schema}"
    );
    assert_eq!(
        text(result),
        compact(&value),
        "{tool_name}: the text is the data"
    );
    assert_eq!(result.content.len(), 1, "{tool_name}: one text block");
    assert!(
        !serde_json::to_string(&result.content)
            .unwrap()
            .contains("resource_link"),
        "{tool_name}: no resource_link without a file"
    );
}

fn print_figure(what: &str, bytes: usize, text: &str) {
    println!("{what}: {bytes} bytes, {} o200k_base tokens", tokens(text));
}

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/mcp")
        .join(name)
}

fn check_golden(name: &str, transcript: &str) {
    let path = golden_path(name);
    if std::env::var_os("KEEPER_WRITE_MCP_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, transcript).unwrap();
        return;
    }
    let golden = fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{}: rerun with KEEPER_WRITE_MCP_GOLDEN=1", path.display()));
    assert_eq!(
        transcript, golden,
        "{name} differs from its golden transcript"
    );
}

/// Every tool the program offers, each called once with fixed arguments.
async fn call_every_tool(door: &McpDoor, list: &Value) {
    for name in names(list) {
        let args = match name.as_str() {
            "search_operations" => json!({"query": "graph history"}),
            "describe_operation" => json!({"operation": "graph.history"}),
            "call_operation" => json!({"operation": "app.domains", "arguments": {}}),
            "graph_history" => json!({"target": {"server": URL, "domain": "d1"}}),
            // The atlas card's two are refused without an argument, whatever
            // keeper holds and whether or not a window can open.
            _ => json!({}),
        };
        let result = door.call(&name, args).await;
        check_shape(list, &name, &result);
    }
}

// ------------------------------------------------------------------ AC1, AC2

async fn transcript_run(mode: Mode, listener: Option<&Path>) -> (String, String) {
    let empty = private_dir();
    let state = listener.unwrap_or(empty.path());
    let door = McpDoor::start(state, mode).await;
    let expected = match mode {
        Mode::Discover => "2026-07-28",
        Mode::Initialize => "2025-11-25",
    };
    assert_eq!(door.protocol(), expected);
    let list = door.tools().await;
    call_every_tool(&door, &list).await;
    let tools_line = door.log.answer_to("tools/list");
    let normalised = door.log.normalised();
    door.close().await;
    (normalised, tools_line)
}

/// AC1: the official SDK's client in both lifecycle modes, against no
/// listener and against `keeper-cli serve`; every line both ways matches
/// its golden transcript. AC2: two runs give byte-identical `tools/list`.
#[tokio::test(flavor = "multi_thread")]
async fn ac1_ac2_golden_transcripts() {
    let serve = Serve::start("refuse");
    for (mode, tag) in [
        (Mode::Discover, "discover"),
        (Mode::Initialize, "initialize"),
    ] {
        let (fixed, _) = transcript_run(mode, None).await;
        check_golden(&format!("{tag}-fixed.jsonl"), &fixed);
        let (pinned, first) = transcript_run(mode, Some(serve.path())).await;
        check_golden(&format!("{tag}-pinned.jsonl"), &pinned);
        let (_, second) = transcript_run(mode, Some(serve.path())).await;
        assert_eq!(
            first, second,
            "{tag}: tools/list is not byte-identical across runs"
        );
    }
}

/// AC2: a listener whose capabilities change while the program runs does
/// not change the program's `tools/list`.
#[tokio::test(flavor = "multi_thread")]
async fn ac2_a_changing_listener_does_not_change_the_list() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let before = door.tools().await;
    assert!(names(&before).contains(&"graph_history".to_owned()));
    fx.fixture.missing.lock().unwrap().insert("graph.history");
    fx.fixture.extra.store(true, Ordering::SeqCst);
    let after = door.tools().await;
    assert_eq!(compact(&before["result"]), compact(&after["result"]));
    // The change is real: a program started now decides another surface.
    let fresh = McpDoor::start(fx.path(), Mode::Discover).await;
    assert!(!names(&fresh.tools().await).contains(&"graph_history".to_owned()));
    fresh.close().await;
    door.close().await;
}

// ----------------------------------------------------------------------- AC3

/// B1: the `tools` array of each surface, the fixed three together, each
/// pinned tool and each description.
#[tokio::test(flavor = "multi_thread")]
async fn b1_the_tools_array() {
    let serve = Serve::start("refuse");
    let empty = private_dir();
    for (surface, state) in [("fixed", empty.path()), ("pinned", serve.path())] {
        let door = McpDoor::start(state, Mode::Discover).await;
        let list = door.tools().await;
        let tools = compact(&list["result"]["tools"]);
        print_figure(&format!("B1 tools array, {surface}"), tools.len(), &tools);
        assert!(
            tools.len() <= 8_192,
            "B1: {surface} tools array {} > 8192",
            tools.len()
        );
        let fixed: Vec<&Value> = FIXED.iter().map(|n| tool(&list, n)).collect();
        let fixed_bytes = compact(&json!(fixed));
        print_figure("B1 fixed three", fixed_bytes.len(), &fixed_bytes);
        assert!(
            fixed_bytes.len() <= 3_600,
            "B1: fixed three {} > 3600",
            fixed_bytes.len()
        );
        for t in list["result"]["tools"].as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            let description = t["description"].as_str().unwrap();
            let chars = description.chars().count();
            assert!(
                chars <= 600,
                "B1: {name}'s description {chars} > 600 characters"
            );
            if !FIXED.contains(&name) {
                let bytes = compact(t);
                print_figure(&format!("B1 pinned {name}"), bytes.len(), &bytes);
                assert!(
                    bytes.len() <= 1_400,
                    "B1: pinned {name} {} > 1400",
                    bytes.len()
                );
            }
        }
        if surface == "pinned" {
            assert_eq!(
                names(&list)[3..],
                [
                    "graph_history",
                    "app_domains",
                    "show_atlas",
                    "open_in_atlas"
                ]
            );
        }
        door.close().await;
    }
}

/// What B2 to B4 count: W7 (b) put the data in the text block, so the
/// text alone, as the program wrote it.
fn counted(line: &str) -> String {
    let value: Value = serde_json::from_str(line).unwrap();
    value["result"]["content"][0]["text"]
        .as_str()
        .expect("a text block")
        .to_owned()
}

/// B2: a default `search_operations` page of 10 matches.
#[tokio::test(flavor = "multi_thread")]
async fn b2_a_search_page() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "graph"}))
            .await,
    );
    assert_eq!(page["operations"].as_array().unwrap().len(), 10);
    let text = counted(&door.last_call_line());
    print_figure("B2 search page", text.len(), &text);
    assert!(text.len() <= 2_400, "B2: {} > 2400", text.len());
    door.close().await;
}

/// 123.7-AC5 (accounts): `search_operations` finds the accounts module's
/// operation, a read, through the same door whose tool list did not grow.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_accounts_module() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "accounts domains"}))
            .await,
    );
    let found: Vec<(&str, &str)> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| (op["id"].as_str().unwrap(), op["effect"].as_str().unwrap()))
        .collect();
    assert!(found.contains(&("accounts.domains", "read")), "{found:?}");
    door.close().await;
}

/// 123.7-AC5 (jobs): `search_operations` finds the jobs module's four
/// operations with their effects, through the same door whose tool list did
/// not grow.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_jobs_module() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "jobs"}))
            .await,
    );
    let found: Vec<(&str, &str)> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| (op["id"].as_str().unwrap(), op["effect"].as_str().unwrap()))
        .collect();
    for expected in [
        ("jobs.ls", "read"),
        ("jobs.show", "read"),
        ("jobs.submit", "write"),
        ("jobs.cancel", "write"),
    ] {
        assert!(found.contains(&expected), "{expected:?} not in {found:?}");
    }
    door.close().await;
}

/// 123.8-AC4: through the app's test composition (the adapter over a real
/// `Hq`), `search_operations` finds the sessions module's reads and its
/// write, and never the stream `sessions.follow`.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_sessions_module_but_not_its_stream() {
    let world = adapter::support::world().await;
    let state = private_dir();
    let host = adapter::support::TestHost::new(&[adapter::support::TGDRIVE]);
    let vaults = Arc::new(adapter::support::DirVaults { vaults: Vec::new() });
    let server = adapter::listen(state.path(), &world, vaults, host);
    let door = McpDoor::start(state.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "sessions"}))
            .await,
    );
    let found: Vec<&str> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["id"].as_str().unwrap())
        .collect();
    for expected in ["sessions.list", "sessions.read", "sessions.send"] {
        assert!(found.contains(&expected), "{expected} not in {found:?}");
    }
    assert!(!found.contains(&"sessions.follow"), "{found:?}");
    door.close().await;
    server.stop().await;
}

/// 123.7-AC5 (files): `search_operations` finds the files module's
/// operations with their effects, through the same door whose tool list did
/// not grow.
#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_files_module() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let page = structured(
        &door
            .call("search_operations", json!({"query": "files", "limit": 20}))
            .await,
    );
    let found: Vec<(&str, &str)> = page["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| (op["id"].as_str().unwrap(), op["effect"].as_str().unwrap()))
        .collect();
    for id in [
        "files.context_read",
        "files.context_check",
        "files.context_evidence",
        "files.context_release",
    ] {
        assert!(!found.iter().any(|(found, _)| *found == id));
        for tool in ["describe_operation", "call_operation"] {
            let result = door.call(tool, json!({"operation":id})).await;
            assert!(is_error(&result));
            assert!(text(&result).contains("NOT_FOUND"));
        }
    }
    for detail in ["full", "concise"] {
        let mut args = json!({"operation":"app.capabilities","detail":detail,"arguments":{}});
        let mut saw_public = false;
        loop {
            let result = door.call("call_operation", args.clone()).await;
            assert!(!is_error(&result));
            assert!(!door.last_call_line().contains("files.context_"));
            saw_public |= text(&result).contains("files.get");
            let Some(cursor) = structured(&result)["next_cursor"]
                .as_str()
                .map(str::to_owned)
            else {
                break;
            };
            args["cursor"] = json!(cursor);
        }
        assert!(saw_public);
    }
    for expected in [
        ("files.drives", "read"),
        ("files.ls", "read"),
        ("files.get", "read"),
        ("files.text", "read"),
        ("files.put", "write"),
        ("files.move", "write"),
        ("files.delete", "write"),
    ] {
        assert!(found.contains(&expected), "{expected:?} not in {found:?}");
    }
    door.close().await;
}

/// B3's ceiling for every operation but those below.
const B3: usize = 6_000;

/// B3's ceiling for an operation whose input carries graph's change schema
/// (owner's ruling, 2026-12-01: 7 168 for these, 6 000 for the rest): that
/// schema alone is over [`B3`].
const B3_CHANGE: usize = 7_168;

/// The operations whose input carries graph's change schema.
const CHANGE_CARRYING: &[&str] = &["graph.apply", "graph.enqueue", "graph.propose"];

/// B3: `describe_operation` of every operation in the catalogue.
#[tokio::test(flavor = "multi_thread")]
async fn b3_describe_every_operation() {
    let app = AppStart::start("apply");
    let door = McpDoor::start(app.data.path(), Mode::Discover).await;
    let mut ids = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"query": "", "limit": 20});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = structured(&door.call("search_operations", args).await);
        for op in page["operations"].as_array().unwrap() {
            ids.push(op["id"].as_str().unwrap().to_owned());
        }
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert!(ids.len() >= 20, "the whole catalogue: {ids:?}");
    assert!(!ids.iter().any(|id| id == "app.safe_to_close"));
    for id in &ids {
        door.call("describe_operation", json!({"operation": id}))
            .await;
        let bytes = counted(&door.last_call_line());
        print_figure(&format!("B3 describe {id}"), bytes.len(), &bytes);
        if CHANGE_CARRYING.contains(&id.as_str()) {
            assert!(
                bytes.len() > B3,
                "B3: {id} now fits {B3}; drop it from CHANGE_CARRYING"
            );
            assert!(
                bytes.len() <= B3_CHANGE,
                "B3: {id} {} > {B3_CHANGE}",
                bytes.len()
            );
        } else {
            assert!(bytes.len() <= B3, "B3: {id} {} > {B3}", bytes.len());
        }
    }
    door.close().await;
}

/// B4: a default (`concise`) result of every read in the fixture, the text
/// alone carrying the data; `full` with a cursor beyond.
#[tokio::test(flavor = "multi_thread")]
async fn b4_call_results() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    for op in [
        "app.capabilities",
        "app.domains",
        "graph.history",
        "fx.rows",
        "fx.body",
    ] {
        let args =
            json!({"operation": op, "arguments": {"target": {"server": "local", "domain": "a"}}});
        let result = door.call("call_operation", args).await;
        assert!(!is_error(&result), "{op}: {}", text(&result));
        let text = text(&result);
        print_figure(&format!("B4 concise {op}"), text.len(), &text);
        assert!(
            text.len() <= 8_000,
            "B4: concise {op} {} > 8000",
            text.len()
        );
    }
    let result = door
        .call(
            "call_operation",
            json!({"operation": "fx.body", "arguments": {}, "detail": "full"}),
        )
        .await;
    let text = text(&result);
    print_figure("B4 full fx.body", text.len(), &text);
    assert!(text.len() <= 40_000, "B4: full {} > 40000", text.len());
    assert!(
        structured(&result)["next_cursor"].is_string(),
        "B4: a cursor beyond"
    );
    door.close().await;
}

/// B5: the text line of every result follows the rule decided (see
/// `check_shape`); where the structured shape held it would be a line of
/// at most 200 bytes, which W7 (b) gave no client to rely on.
#[tokio::test(flavor = "multi_thread")]
async fn b5_the_text_rule() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    for (name, args) in [
        ("search_operations", json!({"query": "fx"})),
        ("describe_operation", json!({"operation": "fx.rows"})),
        (
            "call_operation",
            json!({"operation": "fx.rows", "arguments": {}}),
        ),
        (
            "graph_history",
            json!({"target": {"server": "local", "domain": "a"}}),
        ),
        ("app_domains", json!({})),
    ] {
        let result = door.call(name, args).await;
        assert!(!is_error(&result), "{name}: {}", text(&result));
        check_shape(&list, name, &result);
        let line = text(&result);
        print_figure(&format!("B5 text {name}"), line.len(), &line);
    }
    door.close().await;
}

/// B6: 100 more operations in the catalogue change `tools/list` by 0 bytes.
#[tokio::test(flavor = "multi_thread")]
async fn b6_the_list_does_not_grow() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let _ = door.tools().await;
    let before = door.log.answer_to("tools/list");
    door.close().await;
    fx.fixture.extra.store(true, Ordering::SeqCst);
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let _ = door.tools().await;
    let after = door.log.answer_to("tools/list");
    let all = structured(
        &door
            .call("search_operations", json!({"query": "extra", "limit": 20}))
            .await,
    );
    assert_eq!(
        all["operations"].as_array().unwrap().len(),
        20,
        "the added operations exist"
    );
    door.close().await;
    let delta = after.len().abs_diff(before.len());
    println!(
        "B6 tools/list bytes: {} then {}, delta {delta}",
        before.len(),
        after.len()
    );
    assert_eq!(after, before, "B6: tools/list changed with the catalogue");
}

// ----------------------------------------------------------------------- AC4

/// AC4: 120 rows paged by the cursor, none lost or repeated; an unknown
/// cursor, or one of another call, is a tool error; an oversized body is
/// paged, cut on characters, and carries no `resource_link`.
#[tokio::test(flavor = "multi_thread")]
async fn ac4_paging_by_cursor() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({"operation": "fx.rows", "arguments": {}});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let result = door.call("call_operation", args).await;
        check_shape(&list, "call_operation", &result);
        let page = structured(&result);
        let rows = page["result"]["rows"].as_array().unwrap();
        assert!(rows.len() <= 10, "concise keeps at most ten items");
        seen.extend(rows.iter().map(|r| r["n"].as_u64().unwrap()));
        pages += 1;
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(pages, 12);
    assert_eq!(
        seen,
        (0..ROWS as u64).collect::<Vec<_>>(),
        "no row lost or repeated"
    );

    let first = structured(
        &door
            .call(
                "call_operation",
                json!({"operation": "fx.rows", "arguments": {}}),
            )
            .await,
    );
    let theirs = first["next_cursor"].as_str().unwrap();
    for (args, why) in [
        (
            json!({"operation": "fx.rows", "arguments": {}, "cursor": "bm90LWEtY3Vyc29y"}),
            "unknown",
        ),
        (
            json!({"operation": "fx.rows", "arguments": {}, "cursor": "%%%"}),
            "not base64",
        ),
        (
            json!({"operation": "fx.rows", "arguments": {"x": 1}, "cursor": theirs}),
            "another call",
        ),
        (
            json!({"operation": "fx.body", "arguments": {}, "cursor": theirs}),
            "another operation",
        ),
    ] {
        let result = door.call("call_operation", args).await;
        assert!(is_error(&result), "{why}: a tool error");
        assert!(
            text(&result).starts_with("INVALID_ARGUMENT: cursor"),
            "{why}: {}",
            text(&result)
        );
    }

    let mut collected = String::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({"operation": "fx.body", "arguments": {}});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let result = door.call("call_operation", args).await;
        check_shape(&list, "call_operation", &result);
        let page = structured(&result);
        assert_eq!(page["result"]["title"], "a long body");
        collected.push_str(page["result"]["text"].as_str().unwrap());
        pages += 1;
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert!(
        pages > 1,
        "the body exceeds the default ceiling and is paged"
    );
    assert_eq!(collected, body(), "the pages give the body back whole");
    door.close().await;
}

/// The `graph_seq` of every event of a `graph.history` answer.
fn seqs(answer: &Value) -> Vec<u64> {
    answer["page"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"]["graph_seq"].as_str().unwrap().parse().unwrap())
        .collect()
}

/// AC4 (T1) on the real dispatcher: what the door asks before every call,
/// `describe` of one operation at `concise` through `door: mcp`, says how
/// each graph read pages, in `keeper-cli serve` and in the app's
/// composition alike; an operation that does not page says nothing. Without
/// it the door falls back to slicing one default page of the answer.
#[tokio::test(flavor = "multi_thread")]
async fn ac4_the_dispatcher_says_how_an_operation_pages() {
    use keeper_wire_api::client::Client;
    use keeper_wire_api::{Describe, Door as WireDoor};

    let serve = Serve::start("refuse");
    let app = AppStart::start("refuse");
    let page = |next: &str| OperationPage {
        cursor: "/after".to_owned(),
        limit: "/limit".to_owned(),
        next: next.to_owned(),
    };
    for (listener, data) in [("serve", serve.path()), ("app", app.data.path())] {
        let client = Client::connect(data, "ac4").await.expect("dial");
        for (id, expected) in [
            ("graph.history", Some(page("/page/scanned_through"))),
            ("graph.outline", Some(page("/page/after"))),
            ("app.domains", None),
        ] {
            let described = client
                .describe(Describe {
                    operation: Some(id.to_owned()),
                    detail: Some(Detail::Concise),
                    door: Some(WireDoor::Mcp),
                    ..Describe::default()
                })
                .await
                .expect("describe");
            let entry = described
                .operations
                .into_iter()
                .find(|entry| entry.id == id)
                .unwrap_or_else(|| panic!("{listener}: {id} is not described"));
            assert_eq!(entry.page, expected, "{listener}: {id}'s page");
        }
    }
}

/// AC4 (T1): an operation that pages itself is paged by its own cursor,
/// through its pinned tool and through `call_operation`. `concise` asks it
/// for at most ten items, a page over the bytes is asked again with fewer,
/// and all 120 events come back once each, past the operation's default
/// page of 100.
#[tokio::test(flavor = "multi_thread")]
async fn ac4_an_operation_that_pages_itself() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    let target = json!({"server": "local", "domain": "a"});
    let every: Vec<u64> = (1..=EVENTS).collect();

    // The pinned tool answers the operation's own page; its
    // `scanned_through` is the next page's `after`.
    let mut seen = Vec::new();
    let mut after: Option<Value> = None;
    for pages in 1.. {
        assert!(pages <= 60, "graph_history never ends");
        let mut args = json!({"target": target});
        if let Some(after) = &after {
            args["after"] = after.clone();
        }
        let result = door.call("graph_history", args).await;
        assert!(!is_error(&result), "{}", text(&result));
        check_shape(&list, "graph_history", &result);
        let bytes = text(&result).len();
        assert!(bytes <= 8_000, "graph_history: {bytes} > 8000");
        let page = structured(&result);
        let got = seqs(&page);
        assert!(got.len() <= 10, "graph_history: {} events > 10", got.len());
        if got.is_empty() {
            break;
        }
        seen.extend(got);
        after = Some(page["page"]["scanned_through"].clone());
    }
    assert_eq!(seen, every, "graph_history: no event lost or repeated");

    for (detail, items, ceiling) in [("concise", 10, 8_000), ("full", usize::MAX, 40_000)] {
        if detail == "full" {
            let calls = std::mem::take(&mut *fx.fixture.calls.lock().unwrap());
            let asked: Vec<Option<u64>> = calls
                .iter()
                .filter(|call| call.operation == "graph.history")
                .map(|call| call.input["limit"].as_u64())
                .collect();
            assert!(
                asked.iter().all(|limit| limit.is_some_and(|l| l <= 10)),
                "concise asks the operation for at most ten: {asked:?}"
            );
        }
        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        for pages in 1.. {
            assert!(pages <= 60, "{detail}: the cursor never ends");
            let mut args = json!({
                "operation": "graph.history",
                "arguments": {"target": target},
                "detail": detail,
            });
            if let Some(c) = &cursor {
                args["cursor"] = json!(c);
            }
            let result = door.call("call_operation", args).await;
            assert!(!is_error(&result), "{detail}: {}", text(&result));
            check_shape(&list, "call_operation", &result);
            let bytes = text(&result).len();
            assert!(bytes <= ceiling, "{detail}: {bytes} > {ceiling}");
            let page = structured(&result);
            let got = seqs(&page["result"]);
            assert!(got.len() <= items, "{detail}: {} events", got.len());
            seen.extend(got);
            match page["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(seen, every, "{detail}: no event lost or repeated");
    }
    door.close().await;
}

// ----------------------------------------------------------------------- AC5

fn search_lines(page: &Value) -> Vec<Value> {
    page["operations"].as_array().unwrap().clone()
}

async fn whole_catalogue(door: &McpDoor) -> Vec<Value> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = json!({"query": "", "limit": 20});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let page = structured(&door.call("search_operations", args).await);
        all.extend(search_lines(&page));
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    all
}

/// AC5 on the app's test composition with the device's mode `apply`: the
/// door's write becomes a proposal (`write_as`, the door's cap, m3), a
/// write with no proposal form answers `REFUSED`, and no `decide` or
/// `secret` operation is ever listed.
#[tokio::test(flavor = "multi_thread")]
async fn ac5_app_composition_caps_the_door_at_propose() {
    let app = AppStart::start("apply");
    let door = McpDoor::start(app.data.path(), Mode::Discover).await;
    let apply = structured(
        &door
            .call("describe_operation", json!({"operation": "graph.apply"}))
            .await,
    );
    assert_eq!(
        apply["write_as"], "proposal",
        "graph.apply becomes a proposal: {apply}"
    );
    let catalogue = whole_catalogue(&door).await;
    for line in &catalogue {
        assert!(
            line["effect"] == "read" || line["effect"] == "write",
            "never listed: {line}"
        );
        assert_ne!(line["write_as"], "change", "the door never applies: {line}");
    }
    for id in [
        "graph.decide",
        "graph.discard",
        "graph.acknowledge",
        "graph.reverse",
        "files.start_removal",
    ] {
        assert!(catalogue.iter().all(|l| l["id"] != id), "{id} is listed");
        let described = door
            .call("describe_operation", json!({"operation": id}))
            .await;
        assert!(is_error(&described) && text(&described).starts_with("NOT_FOUND"));
        let target = json!({"server": "local", "domain": "a"});
        let called = door
            .call(
                "call_operation",
                json!({"operation": id, "arguments": {"target": target}}),
            )
            .await;
        assert!(is_error(&called) && text(&called).starts_with("NOT_FOUND"));
    }
    let sync = door
        .call(
            "call_operation",
            json!({"operation": "graph.sync", "arguments": {"target": {"server": "local", "domain": "a"}}}),
        )
        .await;
    assert!(is_error(&sync));
    assert_eq!(
        text(&sync),
        "REFUSED: this change cannot be made as a proposal"
    );
    door.close().await;
}

/// AC5 on `keeper-cli serve --writes apply`: `describe_operation` of a
/// write says it is refused there; a domain the listener does not list
/// answers `NOT_FOUND` exactly as a name that is no domain.
#[tokio::test(flavor = "multi_thread")]
async fn ac5_serve_refuses_the_door_every_write() {
    let serve = Serve::start("apply");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let apply = structured(
        &door
            .call("describe_operation", json!({"operation": "graph.apply"}))
            .await,
    );
    assert_eq!(apply["write_as"], "refused");
    for line in whole_catalogue(&door).await {
        if line["effect"] == "write" {
            assert_eq!(line["write_as"], "refused", "{line}");
        }
        assert!(
            line["effect"] == "read" || line["effect"] == "write",
            "{line}"
        );
    }
    let history = |domain: &str| json!({"operation": "graph.history", "arguments": {"target": {"server": URL, "domain": domain}}});
    let unlisted = door.call("call_operation", history("d1")).await;
    let no_domain = door.call("call_operation", history("nosuchdomain")).await;
    assert!(is_error(&unlisted));
    assert!(text(&unlisted).starts_with("NOT_FOUND: "));
    assert_eq!(text(&unlisted), text(&no_domain));
    door.close().await;
}

/// AC5: the program passes a listener's refusal on as a tool error with its
/// sentence, answers a listed domain, sends every call with `door: mcp`,
/// and offers no stream: `search_operations` omits it and a call of it is
/// `NOT_FOUND`, the answer an unknown id gets.
#[tokio::test(flavor = "multi_thread")]
async fn ac5_the_door_relays_and_offers_no_stream() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let refused = door
        .call(
            "call_operation",
            json!({"operation": "graph.apply", "arguments": {}}),
        )
        .await;
    assert!(is_error(&refused));
    assert_eq!(text(&refused), format!("REFUSED: {SERVE_SENTENCE}"));
    let listed = door
        .call(
            "call_operation",
            json!({"operation": "graph.history", "arguments": {"target": {"server": "local", "domain": "a"}}}),
        )
        .await;
    assert!(!is_error(&listed), "{}", text(&listed));
    let found = structured(&door.call("search_operations", json!({"query": "fx"})).await);
    assert!(search_lines(&found).iter().all(|l| l["id"] != "fx.stream"));
    let stream = door
        .call(
            "call_operation",
            json!({"operation": "fx.stream", "arguments": {}}),
        )
        .await;
    let unknown = door
        .call(
            "call_operation",
            json!({"operation": "fx.nothing", "arguments": {}}),
        )
        .await;
    assert!(is_error(&stream));
    assert_eq!(text(&stream), text(&unknown));
    let described = door
        .call("describe_operation", json!({"operation": "fx.stream"}))
        .await;
    assert_eq!(text(&described), text(&unknown));
    let doors = fx.fixture.take_doors();
    assert!(!doors.is_empty());
    assert!(
        doors.iter().all(|d| *d == RtDoor::Mcp),
        "every call with door mcp: {doors:?}"
    );
    door.close().await;
}

/// graph-modules E06 S6 (E06-REQ-19, *Not for programs*): over MCP the export of a
/// collection is an operation nobody has: called, described or searched for, and
/// its folder stays empty.
#[tokio::test(flavor = "multi_thread")]
async fn no_agent_exports_a_collection() {
    let serve = Serve::start("refuse");
    let out = private_dir();
    let door = McpDoor::start_with(door_command(serve.path(), None), Mode::Discover).await;
    let call = |operation: &'static str| {
        let input = json!({"target": {"server": "local", "domain": "a"},
            "collection": "01JE0000000000000000000001",
            "folder": out.path().display().to_string()});
        door.call(
            "call_operation",
            json!({"operation": operation, "arguments": input}),
        )
    };
    let (unknown, refused) = (call("graph.nope").await, call("graph.export").await);
    assert!(is_error(&refused) && text(&refused).starts_with("NOT_FOUND: "));
    assert_eq!(text(&refused), text(&unknown));
    let describe =
        |operation: &'static str| door.call("describe_operation", json!({"operation": operation}));
    let (unknown, described) = (describe("graph.nope").await, describe("graph.export").await);
    assert_eq!(text(&described), text(&unknown));
    let found = structured(
        &door
            .call("search_operations", json!({"query": "export"}))
            .await,
    );
    assert!(search_lines(&found)
        .iter()
        .all(|line| line["id"] != "graph.export"));
    assert_eq!(std::fs::read_dir(out.path()).expect("list").count(), 0);
    door.close().await;
}

// ----------------------------------------------------------------------- AC6

/// AC6 (m4): `strace` of the program during every tool call shows no open
/// under the state or the data directory, and its environment holds no
/// token, even when it was started with one.
#[tokio::test(flavor = "multi_thread")]
async fn ac6_holds_no_credential() {
    let serve = Serve::start("refuse");
    let has_strace = std::process::Command::new("strace")
        .arg("-V")
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if has_strace {
        let log = private_dir();
        let trace = log.path().join("openat.log");
        let door =
            McpDoor::start_with(door_command(serve.path(), Some(&trace)), Mode::Discover).await;
        let list = door.tools().await;
        call_every_tool(&door, &list).await;
        door.call(
            "call_operation",
            json!({"operation": "app.version", "arguments": {}}),
        )
        .await;
        door.close().await;
        let opened = fs::read_to_string(&trace).unwrap();
        assert!(opened.contains("openat("), "strace recorded the program");
        let state = serve.path().display().to_string();
        // Wherever it looks for the app's data directory.
        let app = "/dev.tgorka.keeper/";
        for line in opened.lines() {
            assert!(!line.contains(&state), "opened under the state: {line}");
            assert!(
                !line.contains(app),
                "opened under the data directory: {line}"
            );
        }
    } else {
        println!("AC6: strace is not installed; the open check did not run");
    }

    let mut cmd = door_command(serve.path(), None);
    cmd.env("KEEPER_GRAPH_TOKEN", "t-secret")
        .env("OTHER_API_KEY", "k-secret")
        // Names no list of credential words would match.
        .env("DATABASE_URL", "postgres://u:db-secret@h/db")
        .env("GH_PAT", "pat-value")
        .env("KEEPER_HQ_KEY", "hq-secret")
        // A locale-shaped name: SSH's stock `AcceptEnv LANG LC_*` forwards it.
        .env("LC_GH_TOKEN", "lc-secret")
        // A real locale category, which the program keeps.
        .env("LC_TIME", "C");
    let door = McpDoor::start_with(cmd, Mode::Discover).await;
    let _ = door.tools().await;
    let pid = door.child.id().unwrap();
    let environ = environment_of(pid);
    for secret in [
        "t-secret",
        "k-secret",
        "db-secret",
        "pat-value",
        "hq-secret",
        "lc-secret",
    ] {
        assert!(
            !environ.contains(secret),
            "{secret} reached the program's environment"
        );
    }
    let kept = [
        "HOME",
        "XDG_DATA_HOME",
        "PATH",
        "TMPDIR",
        "TZ",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LC_COLLATE",
        "LC_MESSAGES",
        "LC_MONETARY",
        "LC_NUMERIC",
        "LC_TIME",
    ];
    // Only `/proc` separates entries unambiguously; `ps -wwE` joins them with
    // spaces, so on macOS the substring checks around this one carry AC6.
    #[cfg(target_os = "linux")]
    for entry in environ.split('\0').filter(|e| !e.is_empty()) {
        let name = entry.split('=').next().unwrap();
        assert!(
            kept.contains(&name),
            "{name} is outside the environment the program keeps"
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = kept;
    assert!(environ.contains("LC_TIME=C"), "a locale category stays");
    assert!(environ.contains("PATH="), "what the program keeps stays");
    door.close().await;
}

/// The T3 conversations the calls of `tools/list` and one call more were told
/// in, by a program started with `t3_thread` and `more` in its environment; and
/// that environment as it is once the program answers.
async fn started_in_t3(t3_thread: &str, more: &[(&str, &str)]) -> (Vec<Option<String>>, String) {
    let fx = FixtureListener::start(Fixture::default());
    let mut cmd = door_command(fx.path(), None);
    // Nothing but what the program keeps, so that only `more` makes it clear.
    cmd.env_clear()
        .env("HOME", env!("CARGO_TARGET_TMPDIR"))
        .env("PATH", "/usr/bin:/bin");
    cmd.env("T3CODE_THREAD_ID", t3_thread)
        .envs(more.iter().copied());
    let door = McpDoor::start_with(cmd, Mode::Discover).await;
    let _ = door.tools().await;
    let answered = door
        .call("call_operation", json!({"operation": "app.domains"}))
        .await;
    assert!(!is_error(&answered), "{}", text(&answered));
    let environ = environment_of(door.child.id().unwrap());
    door.close().await;
    let told = std::mem::take(&mut *fx.fixture.t3_threads.lock().unwrap());
    assert!(told.len() > 1, "both were calls");
    (told, environ)
}

/// A2UI/AD-19: T3 names the conversation in the environment of the program an
/// agent starts. It is there before the program clears that, of all that is
/// T3's it alone passes, and every call's connection says it. What is no
/// conversation's id is a stranger's text: it passes nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn of_t3s_environment_the_conversation_alone_passes() {
    // As T3 nests them: a delegated conversation's holds its parent's.
    let thread = "thread:delegated-task:command%3Amcp%3A0b7c2f4e-1111-4222-8333-944455556666";
    let secrets = [
        (
            "T3CODE_RELAY_URL",
            "https://relay.example.test/relay-secret",
        ),
        ("T3CODE_THREAD_ID_2", "second-secret"),
        ("T3CODE_TOKEN", "token-secret"),
        ("ANTHROPIC_API_KEY", "model-secret"),
    ];
    for more in [&secrets[..], &[]] {
        let (told, environ) = started_in_t3(thread, more).await;
        assert!(told.iter().all(|one| one.as_deref() == Some(thread)));
        assert!(environ.contains(&format!("T3CODE_THREAD_ID={thread}")));
        assert!(!environ.contains("-secret"), "{environ}");
        #[cfg(target_os = "linux")]
        {
            let mut names: Vec<&str> = environ
                .split('\0')
                .filter_map(|entry| entry.split_once('=').map(|(name, _)| name))
                .collect();
            names.sort_unstable();
            assert_eq!(names, ["HOME", "PATH", "T3CODE_THREAD_ID"]);
        }
    }
    let too_long = "a".repeat(keeper_wire_api::T3_THREAD_MAX_BYTES + 1);
    for other in [
        "two words",
        "Bearer=abc",
        "\u{202e}abc",
        "",
        too_long.as_str(),
    ] {
        let (told, environ) = started_in_t3(other, &secrets).await;
        assert!(told.iter().all(Option::is_none), "{other:?}: {told:?}");
        assert!(!environ.contains("T3CODE_THREAD_ID"), "{environ}");
    }
}

/// The listener looks at the shape itself, for any program may say `hello`.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_of_another_shape_is_passed_over() {
    let fx = FixtureListener::start(Fixture::default());
    for (said, told) in [
        (Some("thread-1"), Some("thread-1")),
        (Some("a b"), None),
        (Some(""), None),
        (None, None),
    ] {
        let client = keeper_wire_api::client::Client::connect_from(fx.path(), "origin test", said)
            .await
            .expect("connects whatever it says");
        let options = keeper_wire_api::client::CallOptions::default();
        client
            .call("app.domains", json!({}), options)
            .await
            .expect("answered");
        client.close().await;
        let heard = std::mem::take(&mut *fx.fixture.t3_threads.lock().unwrap());
        assert_eq!(heard, [told.map(str::to_owned)], "{said:?}");
    }
}

/// The program's environment as the OS reports it. Linux: `/proc/<pid>/environ`,
/// NUL-separated. macOS has no `/proc`; `ps -wwE` prints the command line and
/// then the environment, which the caller's `LC_TIME=C` check proves was read.
#[cfg(target_os = "linux")]
fn environment_of(pid: u32) -> String {
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
    String::from_utf8_lossy(&environ).into_owned()
}

#[cfg(not(target_os = "linux"))]
fn environment_of(pid: u32) -> String {
    let out = std::process::Command::new("ps")
        .args(["-wwE", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    assert!(out.status.success(), "ps read the program");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// ----------------------------------------------------------------------- AC7

/// AC7: with no listener at start, the three fixed tools with the short
/// `ttlMs`; each call is the tool error; the program stays up until its
/// stdin closes.
#[tokio::test(flavor = "multi_thread")]
async fn ac7_keeper_not_running() {
    let empty = private_dir();
    for mode in [Mode::Discover, Mode::Initialize] {
        let mut door = McpDoor::start(empty.path(), mode).await;
        let list = door.tools().await;
        assert_eq!(names(&list), FIXED);
        if mode == Mode::Discover {
            assert_eq!(list["result"]["ttlMs"], 60_000);
            assert_eq!(list["result"]["cacheScope"], "private");
        }
        for (name, args) in [
            ("search_operations", json!({"query": "graph"})),
            ("describe_operation", json!({"operation": "graph.history"})),
            (
                "call_operation",
                json!({"operation": "app.domains", "arguments": {}}),
            ),
        ] {
            let result = door.call(name, args).await;
            assert!(is_error(&result), "{name}");
            assert_eq!(text(&result), format!("UNAVAILABLE: {NOT_RUNNING}"));
            check_shape(&list, name, &result);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            door.child.try_wait().unwrap().is_none(),
            "the program stays up"
        );
        let status = door.close().await;
        assert!(status.success(), "{status}");
    }
}

/// AC7 through 123.5's command line: `keeper-cli mcp` with no `--state` and
/// nothing listening in the app's data directory is the MCP door itself (a
/// hand-written command), never a module dialled and answered "not running".
#[tokio::test(flavor = "multi_thread")]
async fn ac7_keeper_not_running_without_a_state_is_still_the_door() {
    let home = private_dir();
    let exe = env!("CARGO_BIN_EXE_keeper-cli");
    let mut cmd = crate::own_home::alone(Command::new(exe));
    cmd.arg("mcp")
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env_remove("KEEPER_GRAPH_TOKEN");
    let door = McpDoor::start_with(cmd, Mode::Initialize).await;
    let list = door.tools().await;
    assert_eq!(names(&list), FIXED);
    let result = door
        .call(
            "call_operation",
            json!({"operation": "app.domains", "arguments": {}}),
        )
        .await;
    assert_eq!(text(&result), format!("UNAVAILABLE: {NOT_RUNNING}"));
    let status = door.close().await;
    assert!(status.success(), "{status}");
}

/// AC7: against a listener, `tools/list` carries one hour; a listener
/// restarted mid-run: the call in between is the tool error, the next is
/// answered, `tools/list` unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn ac7_a_listener_restarted_mid_run() {
    let mut fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let before = door.tools().await;
    assert_eq!(before["result"]["ttlMs"], 3_600_000);
    let call = json!({"operation": "app.domains", "arguments": {}});
    assert!(!is_error(&door.call("call_operation", call.clone()).await));
    fx.stop().await;
    let between = door.call("call_operation", call.clone()).await;
    assert!(is_error(&between));
    assert_eq!(text(&between), format!("UNAVAILABLE: {NOT_RUNNING}"));
    fx.restart();
    let after = door.call("call_operation", call).await;
    assert!(!is_error(&after), "{}", text(&after));
    let list = door.tools().await;
    assert_eq!(compact(&before["result"]), compact(&list["result"]));
    door.close().await;
}

/// AC7 (H9): a listener of no shared envelope version: each call is a tool
/// error naming both versions.
#[tokio::test(flavor = "multi_thread")]
async fn ac7_no_shared_envelope_version() {
    let other = other_version();
    let door = McpDoor::start(other.path(), Mode::Discover).await;
    assert_eq!(names(&door.tools().await), FIXED);
    let result = door
        .call(
            "call_operation",
            json!({"operation": "app.domains", "arguments": {}}),
        )
        .await;
    assert!(is_error(&result));
    let line = text(&result);
    assert!(
        line.contains("keeper.wire.v2") && line.contains("keeper.wire.v1"),
        "{line}"
    );
    door.close().await;
}

// ----------------------------------------------------------------------- AC8

/// AC8: each tool's annotations are the Dev Notes table's; `call_operation`
/// is not read-only; no tool is marked safer than it is.
#[tokio::test(flavor = "multi_thread")]
async fn ac8_annotations() {
    let serve = Serve::start("refuse");
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    let list = door.tools().await;
    let reads = json!({"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false});
    assert_eq!(tool(&list, "search_operations")["annotations"], reads);
    assert_eq!(tool(&list, "describe_operation")["annotations"], reads);
    assert_eq!(
        tool(&list, "call_operation")["annotations"],
        json!({"readOnlyHint": false, "destructiveHint": false})
    );
    for name in ["graph_history", "app_domains"] {
        assert_eq!(
            tool(&list, name)["annotations"],
            json!({"readOnlyHint": true}),
            "{name}"
        );
    }
    assert_eq!(tool(&list, "show_atlas")["annotations"], reads);
    assert_eq!(
        tool(&list, "open_in_atlas")["annotations"],
        json!({"readOnlyHint": true, "openWorldHint": false})
    );
    door.close().await;
}

// ------------------------------------------------------------ the atlas card
// Companion E04 S1 (CO/AD-14, D-51): the contract's names, page and stubs.

const PAGE_URI: &str = "ui://keeper/atlas/v1";
const PAGE_MIME: &str = "text/html;profile=mcp-app";
const CARD: [&str; 2] = ["show_atlas", "open_in_atlas"];
const NODE: &str = "keeper://d/harbor/node/01JH0000000000000000000001";

/// E04-REQ-08: the card's tools are listed against a keeper that offers both
/// operations they read with, in either lifecycle; one alone is no card, and
/// a tool that is not listed is no tool.
#[tokio::test(flavor = "multi_thread")]
async fn e04_the_card_is_listed_where_keeper_offers_both_reads() {
    for mode in [Mode::Discover, Mode::Initialize] {
        let fx = FixtureListener::start(Fixture::default());
        let door = McpDoor::start(fx.path(), mode).await;
        let list = door.tools().await;
        assert_eq!(
            names(&list)[3..],
            [
                "graph_history",
                "app_domains",
                "show_atlas",
                "open_in_atlas"
            ]
        );
        assert!(compact(&list["result"]["tools"]).len() <= 8_192);
        door.close().await;
        for missing in ["graph.river", "link.resolve"] {
            let fx = FixtureListener::start(Fixture {
                missing: Mutex::new([missing].into()),
                ..Fixture::default()
            });
            let door = McpDoor::start(fx.path(), mode).await;
            let list = door.tools().await;
            assert_eq!(names(&list)[3..], ["graph_history", "app_domains"]);
            for name in CARD {
                let refused = door
                    .service
                    .call_tool(rmcp::model::CallToolRequestParams::new(name))
                    .await;
                let Err(ServiceError::McpError(error)) = refused else {
                    panic!("{name} answered without {missing}");
                };
                assert_eq!(error.message, "unknown tool");
            }
            door.close().await;
        }
    }
}

/// E04-REQ-10: `open_in_atlas` alone is the card's, and every other tool,
/// one added later too, is the model's; `show_atlas` alone names the page.
#[tokio::test(flavor = "multi_thread")]
async fn e04_the_card_may_call_one_tool_alone() {
    let fx = FixtureListener::start(Fixture::default());
    let empty = private_dir();
    for state in [fx.path(), empty.path()] {
        let door = McpDoor::start(state, Mode::Discover).await;
        for tool in door.tools().await["result"]["tools"].as_array().unwrap() {
            let ui = match tool["name"].as_str().unwrap() {
                "open_in_atlas" => json!({"visibility": ["app"]}),
                "show_atlas" => json!({"visibility": ["model"], "resourceUri": PAGE_URI}),
                _ => json!({"visibility": ["model"]}),
            };
            assert_eq!(tool["_meta"], json!({"ui": ui}), "{}", tool["name"]);
        }
        door.close().await;
    }
}

/// E04-REQ-03: one resource, keeper's committed page with its type, with no
/// origin and no permission, served whether or not keeper listens; any other
/// address is not found, and is not repeated.
#[tokio::test(flavor = "multi_thread")]
async fn e04_the_door_serves_its_one_page_and_nothing_else() {
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/atlas-v1.html");
    let page = fs::read_to_string(page).unwrap();
    let fx = FixtureListener::start(Fixture::default());
    let empty = private_dir();
    for mode in [Mode::Discover, Mode::Initialize] {
        for state in [fx.path(), empty.path()] {
            let door = McpDoor::start(state, mode).await;
            let resources = door.service.list_all_resources().await.unwrap();
            let listed = serde_json::to_value(&resources).unwrap();
            assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
            assert_eq!(listed[0]["uri"], PAGE_URI);
            assert_eq!(listed[0]["mimeType"], PAGE_MIME);
            let templates = door.service.list_all_resource_templates().await.unwrap();
            assert!(templates.is_empty());

            door.service
                .read_resource(ReadResourceRequestParams::new(PAGE_URI))
                .await
                .unwrap();
            let read: Value = serde_json::from_str(&door.log.answer_to("resources/read")).unwrap();
            assert_eq!(
                read["result"]["contents"],
                json!([{
                    "uri": PAGE_URI,
                    "mimeType": PAGE_MIME,
                    "text": page,
                    "_meta": {"ui": {"prefersBorder": true}},
                }])
            );
            for other in [
                "ui://keeper/atlas/v2",
                "file:///etc/passwd",
                "ui://keeper/atlas/v1/",
                "UI://keeper/atlas/v1",
                "",
            ] {
                let refused = door
                    .service
                    .read_resource(ReadResourceRequestParams::new(other))
                    .await;
                let Err(ServiceError::McpError(error)) = refused else {
                    panic!("{other} was served");
                };
                assert_eq!(error.message, "resource not found", "{other}");
                // The code each revision gives a resource that is not there.
                let not_found = match mode {
                    Mode::Discover => rmcp::model::ErrorCode::INVALID_PARAMS,
                    Mode::Initialize => rmcp::model::ErrorCode::RESOURCE_NOT_FOUND,
                };
                assert_eq!(error.code, not_found, "{other}");
                assert!(error.data.is_none(), "{other}");
            }
            door.close().await;
        }
    }
}

/// The contract's arguments: 1 to 12 links and nothing else, one link and
/// nothing else; a refusal names the field and reaches no operation.
#[tokio::test(flavor = "multi_thread")]
async fn e04_the_cards_arguments_are_closed() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    fx.fixture.calls.lock().unwrap().clear();
    for (tool, args, field) in [
        ("show_atlas", json!({}), "links"),
        ("show_atlas", json!({"links": null}), "links"),
        ("show_atlas", json!({"links": NODE}), "links"),
        ("show_atlas", json!({"links": []}), "links"),
        ("show_atlas", json!({"links": [1]}), "links"),
        ("show_atlas", json!({"links": vec![NODE; 13]}), "links"),
        (
            "show_atlas",
            json!({"links": [NODE], "title": "Look"}),
            "title",
        ),
        ("open_in_atlas", json!({}), "link"),
        ("open_in_atlas", json!({"link": [NODE]}), "link"),
        (
            "open_in_atlas",
            json!({"link": NODE, "view": "notes"}),
            "view",
        ),
    ] {
        let result = door.call(tool, args.clone()).await;
        assert!(is_error(&result), "{tool} {args}");
        let said = text(&result);
        assert!(
            said.starts_with(&format!("INVALID_ARGUMENT: {field}: ")),
            "{tool} {args}: {said}"
        );
    }
    assert!(fx.fixture.calls.lock().unwrap().is_empty());
    door.close().await;
}

/// What stories 2 and 4 read a real replica with: a node of the listed domain
/// is found, one nobody has is not, though its link resolves; and a domain that
/// is held, as full, and not listed answers as one that is not there.
#[tokio::test(flavor = "multi_thread")]
async fn e04_a_listed_domain_answers_for_its_nodes_and_no_other() {
    let serve = Serve::listed(|domain| {
        let root = json!({"okf:profile_version": 2});
        vec![
            node_row(domain, 1, "Collection", domain, root),
            node_row(domain, 2, "Resource", "Tide tables", json!({})),
            contains_row(domain, 10, 1, 2),
        ]
    });
    let door = McpDoor::start(serve.path(), Mode::Discover).await;
    assert_eq!(names(&door.tools().await)[5..], CARD);
    let ask = async |operation: &str, arguments: Value| {
        let args = json!({"operation": operation, "arguments": arguments, "detail": "full"});
        door.call("call_operation", args).await
    };
    let river = |domain: &str, node: String| {
        json!({"target": {"server": serve.url, "domain": domain},
            "focus": node, "selected": node, "budget": 1})
    };
    let resolve =
        |domain: &str, n: u32| json!({"link": keeper_link_api::node_link(domain, &node_id(n))});

    let target = structured(&ask("link.resolve", resolve(LISTED, 2)).await);
    assert_eq!(target["result"]["server"], serve.url);
    assert_eq!(target["result"]["node"], node_id(2));
    let frame = structured(&ask("graph.river", river(LISTED, node_id(2))).await);
    assert_eq!(frame["result"]["selected"]["title"], "Tide tables");

    assert!(!is_error(&ask("link.resolve", resolve(LISTED, 3)).await));
    let unknown = text(&ask("graph.river", river(LISTED, node_id(3))).await);
    assert!(unknown.starts_with("NOT_FOUND: "), "{unknown}");
    for (operation, arguments) in [
        ("link.resolve", resolve(UNLISTED, 2)),
        ("graph.river", river(UNLISTED, node_id(2))),
        ("graph.river", river("nowhere", node_id(2))),
    ] {
        assert_eq!(
            text(&ask(operation, arguments).await),
            unknown,
            "{operation}"
        );
    }
    door.close().await;
}

/// The rule story 4 opens under, as the shared assertion holds a run to it:
/// each step left out, or made for another node, is caught.
#[test]
fn e04_an_opening_needs_both_reads_and_the_node_itself() {
    let node = "01JH0000000000000000000001";
    let called = |door, operation: &str, input: Value| Called {
        door,
        operation: operation.to_owned(),
        input,
    };
    let target = json!({"kind": "node", "server": URL, "domain": "harbor", "node": node});
    let resolve = (
        called(RtDoor::Mcp, "link.resolve", json!({"link": NODE})),
        Some(target),
    );
    let river = |focus: &str, frame: Option<Value>| {
        let input = json!({"target": {"server": URL, "domain": "harbor"},
            "focus": focus, "selected": focus, "budget": 1});
        (called(RtDoor::Mcp, "graph.river", input), frame)
    };
    let selected = json!({"selected": {"id": node}, "path": []});
    let stepped = json!({"selected": null, "path": [{"id": "x"}, {"id": node}]});
    let other = json!({"selected": {"id": "x"}, "path": [{"id": format!("{node}0")}]});
    let at = |link: &str| vec![Some(keeper_link_api::view_link("journey", Some(link)))];
    let good = [resolve.clone(), river(node, Some(selected.clone()))];

    assert_eq!(check_opening(NODE, &good, &at(NODE)), Ok(()));
    let path = [resolve.clone(), river(node, Some(stepped))];
    assert_eq!(check_opening(NODE, &path, &at(NODE)), Ok(()));
    assert_eq!(check_opening(NODE, &[], &[]), Ok(()));

    let door = called(RtDoor::Cli, "link.resolve", json!({"link": NODE}));
    let further = called(RtDoor::Mcp, "graph.find", json!({}));
    for (what, calls, opened) in [
        ("no read", vec![], at(NODE)),
        ("the reach alone", vec![resolve.clone()], at(NODE)),
        (
            "a frame without the node",
            vec![resolve.clone(), river(node, Some(other))],
            at(NODE),
        ),
        (
            "a frame that failed",
            vec![resolve.clone(), river(node, None)],
            at(NODE),
        ),
        (
            "a frame of another node",
            vec![resolve.clone(), river("x", Some(selected))],
            at(NODE),
        ),
        (
            "the node's bare link",
            good.to_vec(),
            vec![Some(NODE.to_owned())],
        ),
        (
            "another node",
            good.to_vec(),
            at("keeper://d/harbor/node/x"),
        ),
        ("no address", good.to_vec(), vec![None]),
        ("twice", good.to_vec(), [at(NODE), at(NODE)].concat()),
        ("another door", vec![(door, None)], vec![]),
        ("another operation", vec![(further, None)], vec![]),
    ] {
        assert!(check_opening(NODE, &calls, &opened).is_err(), "{what}");
    }
}

/// An answer keeps the contract's shape, and goes both ways a result goes:
/// structured and as text, marked untrusted. A string that is no node link
/// is not repeated.
#[tokio::test(flavor = "multi_thread")]
async fn e04_a_card_has_the_contracts_shape() {
    let fx = FixtureListener::start(Fixture::default());
    let door = McpDoor::start(fx.path(), Mode::Discover).await;
    let list = door.tools().await;
    let links = json!({"links": ["https://example.com/", "look here"]});
    let result = door.call("show_atlas", links).await;
    assert!(!is_error(&result), "{}", text(&result));
    check_shape(&list, "show_atlas", &result);
    let card = structured(&result);
    assert_eq!(card["v"], 1);
    assert!(card["as_of_ms"].as_u64().unwrap() > 1_700_000_000_000);
    let none = json!({"state": "unavailable", "link": ""});
    assert_eq!(card["stones"], json!([none, none]));
    door.close().await;
}

// ----------------------------------------------------------------------- AC9

/// AC9 (H4 at the door's scale): 16 `tools/call` with distinct arguments
/// through one program, held by a 16-party barrier in the listener, each
/// answered with its own result over exactly one accepted connection.
#[tokio::test(flavor = "multi_thread")]
async fn ac9_sixteen_calls_one_connection() {
    let fx = FixtureListener::start(Fixture {
        barrier: Some(tokio::sync::Barrier::new(16)),
        ..Fixture::default()
    });
    let (proxy, accepted) = counting_proxy(fx.path().join("wire/wire.sock"));
    let door = Arc::new(McpDoor::start(proxy.path(), Mode::Discover).await);
    let calls = (0..16).map(|n| {
        let door = Arc::clone(&door);
        tokio::spawn(async move {
            let result = door
                .call(
                    "call_operation",
                    json!({"operation": "fx.wait", "arguments": {"n": n}}),
                )
                .await;
            (n, result)
        })
    });
    let answers = tokio::time::timeout(Duration::from_secs(20), futures_join(calls.collect()))
        .await
        .expect("the 16 calls were carried at once");
    for (n, result) in answers {
        assert!(!is_error(&result), "{n}: {}", text(&result));
        assert_eq!(structured(&result)["result"]["echo"], json!({"n": n}));
    }
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "one connection");
    Arc::try_unwrap(door)
        .ok()
        .expect("the only door")
        .close()
        .await;
}

async fn futures_join<T>(handles: Vec<tokio::task::JoinHandle<T>>) -> Vec<T> {
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        out.push(handle.await.unwrap());
    }
    out
}

/// What the context doors' tests answer, over a [`FixtureListener`].
#[derive(Default)]
struct ContextReplies {
    // Change launcher evidence while a specified wire response is pending.
    change_binding: Mutex<Option<(&'static str, PathBuf)>>,
    decision: Mutex<Option<Value>>,
    graph_reply: Mutex<Option<Value>>,
    evidence_reply: Mutex<Option<Value>>,
}

struct ContextListener {
    listener: FixtureListener,
    replies: Arc<ContextReplies>,
}

impl Deref for ContextListener {
    type Target = FixtureListener;
    fn deref(&self) -> &FixtureListener {
        &self.listener
    }
}

impl DerefMut for ContextListener {
    fn deref_mut(&mut self) -> &mut FixtureListener {
        &mut self.listener
    }
}

impl ContextListener {
    fn start() -> Self {
        let replies = Arc::new(ContextReplies::default());
        let own = Arc::clone(&replies);
        let listener = FixtureListener::start(Fixture {
            unlisted: &[
                "files.context_read",
                "files.context_check",
                "files.context_evidence",
                "files.context_release",
            ],
            answers: Some(Box::new(move |operation, input| {
                own.answer(operation, input).map(now)
            })),
            ..Fixture::default()
        });
        Self { listener, replies }
    }
}

impl ContextReplies {
    fn answer(&self, operation: &str, input: &Value) -> Option<Reply> {
        if let Some((stage, path)) = self.change_binding.lock().unwrap().as_ref() {
            if *stage == operation {
                fs::write(
                    path,
                    json!({"server":BINDING_URL,"domain":"private","execution_id":"other"})
                        .to_string(),
                )
                .unwrap();
            }
        }
        Some(match operation {
            "graph.context_map"
                if *input == bound_context(json!({}))
                    || *input == bound_context(root_args())
                    || *input
                        == bound_context(json!({"revision":REVISION,"continuation":"next"})) =>
            {
                Ok(self
                    .graph_reply
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(map_answer))
            }
            "graph.context_query"
                if *input == bound_context(query_args())
                    || *input == bound_context(incoming_args()) =>
            {
                Ok(self
                    .graph_reply
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(query_answer))
            }
            "files.context_evidence"
                if *input
                    == bound_context(json!({
                        "request":{"action":"assemble","query":"Harbor","budget":4096,"limit":5}
                    })) =>
            {
                Ok(self
                    .evidence_reply
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(evidence_answer))
            }
            "files.context_check" | "graph.context_check" | "files.context_release" => {
                let expected = if operation == "files.context_check" {
                    json!({
                        "target":{"server":PAIRED_URL,"domain":"private"},"execution_id":"bound",
                        "entry_id":"source","revision":"7","content_id":context_answer()["citation"]["content_id"]
                    })
                } else if operation == "files.context_release" {
                    bound_context(json!({"revision":"d".repeat(64)}))
                } else {
                    bound_context(json!({"revision":REVISION}))
                };
                if *input != expected {
                    return Some(Err(OpError::new(ErrorCode::Refused, "wrong_binding", "")));
                }
                let decision = self
                    .decision
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| json!({"allowed":true}));
                if decision.is_null() {
                    return Some(Err(OpError::new(
                        ErrorCode::Unavailable,
                        "offline",
                        "internal detail",
                    )));
                }
                Ok(decision)
            }
            "files.context_read"
                if *input
                    == json!({"target":{"server":PAIRED_URL,"domain":"private"},"execution_id":"bound","entry_id":"source"}) =>
            {
                Ok(context_answer())
            }
            _ => return None,
        })
    }
}

fn context_answer() -> Value {
    use sha2::{Digest as _, Sha256};
    let excerpt = "źródło";
    json!({"excerpt":excerpt,"citation":{"domain":"private","entry_id":"source",
        "revision":"7","content_id":format!("sha256:{:x}",Sha256::digest(excerpt.as_bytes())),
        "byte_start":0,"byte_end":excerpt.len()}})
}

fn write_binding(path: &Path) {
    fs::write(
        path,
        json!({"server":BINDING_URL,"domain":"private","execution_id":"bound"}).to_string(),
    )
    .unwrap();
}

async fn scoped_door(listener: &FixtureListener, path: &Path, mode: Mode) -> McpDoor {
    write_binding(path);
    let mut cmd = door_command(listener.path(), None);
    cmd.arg("--context-binding").arg(path);
    McpDoor::start_with(cmd, mode).await
}

async fn refused_source(door: &McpDoor) {
    let result = door
        .call("context_read", json!({"entry_id":"source"}))
        .await;
    assert!(is_error(&result));
    assert_eq!(text(&result), "Context unavailable");
    assert!(result.structured_content.is_none());
    let line = door.last_call_line();
    for hidden in ["źródło", "bound", "sha256:", "internal detail"] {
        assert!(!line.contains(hidden));
    }
}

#[tokio::test]
async fn context_release_requires_a_fresh_exact_positive_check() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    let door = scoped_door(&listener, &path, Mode::Discover).await;
    // A prior success must never substitute for a fresh decision.
    assert_eq!(
        structured(
            &door
                .call("context_read", json!({"entry_id":"source"}))
                .await
        ),
        context_answer()
    );
    for decision in [
        json!({"allowed":false}),
        json!({}),
        json!({"allowed":1}),
        json!([true]),
        json!({"allowed":true,"extra":1}),
        Value::Null,
    ] {
        listener.fixture.calls.lock().unwrap().clear();
        *listener.replies.decision.lock().unwrap() = Some(decision);
        refused_source(&door).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), 2);
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_binding_loss_latches_before_read_after_read_and_at_handoff() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    for (stage, calls) in [
        ("missing", 0),
        ("replaced", 0),
        ("files.context_read", 1),
        ("files.context_check", 2),
    ] {
        listener.fixture.calls.lock().unwrap().clear();
        let door = scoped_door(&listener, &path, Mode::Discover).await;
        match stage {
            "missing" => fs::remove_file(&path).unwrap(),
            "replaced" => {
                let new = path.with_extension("new");
                write_binding(&new);
                fs::rename(new, &path).unwrap();
            }
            _ => *listener.replies.change_binding.lock().unwrap() = Some((stage, path.clone())),
        }
        refused_source(&door).await;
        *listener.replies.change_binding.lock().unwrap() = None;
        write_binding(&path);
        refused_source(&door).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), calls);
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn context_binding_normalizes_the_server_and_never_forwards_overrides() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    for mode in [Mode::Discover, Mode::Initialize] {
        listener.fixture.calls.lock().unwrap().clear();
        let door = scoped_door(&listener, &path, mode).await;
        let list = door.tools().await;
        assert_eq!(names(&list), ["context_read"]);
        assert_eq!(
            tool(&list, "context_read")["inputSchema"]["additionalProperties"],
            false
        );
        for (name, args) in [
            ("search_operations", json!({})),
            ("describe_operation", json!({"operation":"files.get"})),
            (
                "call_operation",
                json!({"operation":"files.get","arguments":{}}),
            ),
            ("context_read", json!({})),
            ("context_map", json!({})),
            ("context_query", query_args()),
            ("context_read", json!({"entry_id":7})),
            (
                "context_read",
                json!({"entry_id":"source","execution_id":"override"}),
            ),
            ("context_read", json!({"entry_id":"source","target":{}})),
            ("context_read", json!({"entry_id":"missing"})),
        ] {
            let result = door.call(name, args).await;
            assert!(is_error(&result));
            assert_eq!(text(&result), "Context unavailable");
            assert!(result.structured_content.is_none());
        }
        let result = door
            .call("context_read", json!({"entry_id":"source"}))
            .await;
        assert_eq!(structured(&result), context_answer());
        assert_eq!(
            serde_json::from_str::<Value>(&text(&result)).unwrap(),
            context_answer()
        );
        assert_eq!(
            listener.fixture.take_doors(),
            [RtDoor::Mcp, RtDoor::Mcp, RtDoor::Mcp]
        );
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn malformed_context_binding_exits_without_serving() {
    let state = private_dir();
    let path = state.path().join("binding.json");
    for value in [
        json!({}),
        json!([URL, "private", "run"]),
        json!({"server":URL,"domain":"../other","execution_id":"x"}),
        json!({"server":URL,"domain":"private","execution_id":""}),
        json!({"server":"bad","domain":"private","execution_id":"x"}),
        json!({"server":" https://example.test/","domain":"private","execution_id":"x"}),
        json!({"server":URL,"domain":"private","execution_id":"x","entry_id":"override"}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":null}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":"all"}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":{"graph":null}}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":{"evidence":null}}),
        json!({"server":URL,"domain":"private","execution_id":"x","surface":"file"}),
    ] {
        fs::write(&path, value.to_string()).unwrap();
        let output = door_command(state.path(), None)
            .arg("--context-binding")
            .arg(&path)
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

const REVISION: &str = "aea421cd-dac9-4612-8411-e4f268aa79c1";
const ROOT: &str = "01J00000000000000000000001";
const CHILD: &str = "01J00000000000000000000002";

fn root_args() -> Value {
    json!({"root":ROOT,"depth":2,"revision":REVISION,"limit":2})
}

fn query_args() -> Value {
    json!({"template":"related","root":ROOT,"revision":REVISION,"relation":"contains",
        "direction":"out","kind":"Concept","tag":"blue","limit":1})
}

fn incoming_args() -> Value {
    json!({"template":"related","root":ROOT,"revision":REVISION,"relation":"contains",
        "direction":"in"})
}

fn bound_context(mut args: Value) -> Value {
    args["target"] = json!({"server":PAIRED_URL,"domain":"private"});
    args["execution_id"] = json!("bound");
    args
}

fn map_answer() -> Value {
    json!({"domain":"private","revision":REVISION,"scope":"authorized",
        "coverage":"complete","continuation":null,
        "matched_nodes":1,"nodes":[{"id":ROOT,"kind":"Collection","title":"Example","description":null,
            "revision":"1","tags":[]}],"edges":[],"vocabulary":[]})
}

fn query_answer() -> Value {
    json!({"domain":"private","revision":REVISION,"scope":"authorized",
        "coverage":"complete","continuation":null,
        "rows":[{"edge_id":"01J00000000000000000000003","from_id":ROOT,"to_id":CHILD,
            "relation":"contains","direction":"out","edge_revision":"1",
            "node_id":CHILD,"node_revision":"2"}]})
}

fn write_graph_binding(path: &Path) {
    fs::write(
        path,
        json!({"server":BINDING_URL,"domain":"private","execution_id":"bound",
        "surface":"graph"})
        .to_string(),
    )
    .unwrap();
}

async fn graph_door(listener: &FixtureListener, path: &Path, mode: Mode) -> McpDoor {
    write_graph_binding(path);
    let mut cmd = door_command(listener.path(), None);
    cmd.arg("--context-binding").arg(path);
    McpDoor::start_with(cmd, mode).await
}

async fn refused_graph(door: &McpDoor, name: &str, args: Value) {
    let result = door.call(name, args).await;
    assert!(is_error(&result));
    assert_eq!(text(&result), "Context unavailable");
    assert!(result.structured_content.is_none());
    let line = door.last_call_line();
    for hidden in [
        "execution_id",
        "bound",
        "internal detail",
        ROOT,
        CHILD,
        REVISION,
        "Example",
    ] {
        assert!(!line.contains(hidden), "{line}");
    }
}

#[tokio::test]
async fn context_graph_tools_are_exclusive_and_only_forward_bound_requests() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    for mode in [Mode::Discover, Mode::Initialize] {
        listener.fixture.calls.lock().unwrap().clear();
        let door = graph_door(&listener, &path, mode).await;
        let list = door.tools().await;
        assert_eq!(names(&list), ["context_map", "context_query"]);
        assert!(!compact(&list).contains("execution_id"));
        for (name, args) in [
            ("context_read", json!({"entry_id":"source"})),
            ("context_check", json!({"revision":REVISION})),
            ("search_operations", json!({})),
            (
                "describe_operation",
                json!({"operation":"graph.context_map"}),
            ),
            (
                "call_operation",
                json!({"operation":"graph.query","arguments":{}}),
            ),
            ("graph_history", json!({})),
        ] {
            refused_graph(&door, name, args).await;
        }
        for (name, valid) in [("context_map", json!({})), ("context_query", query_args())] {
            let schema = &tool(&list, name)["inputSchema"];
            assert_eq!(schema["additionalProperties"], false);
            assert!(schema["properties"].get("target").is_none());
            let validator = jsonschema::draft202012::new(schema).unwrap();
            assert!(validator.is_valid(&valid));
            for (key, value) in [
                ("target", json!({"server":PAIRED_URL,"domain":"private"})),
                ("execution_id", json!("bound")),
                ("cypher", json!("ignored")),
                ("limit", json!(33)),
                ("limit", json!(0)),
                ("limit", Value::Null),
                ("root", json!(7)),
                ("root", json!("bad")),
                ("revision", json!("bad")),
                ("continuation", json!({})),
            ] {
                let mut args = valid.clone();
                args[key] = value;
                assert!(!validator.is_valid(&args), "{args}");
                refused_graph(&door, name, args).await;
            }
        }
        for args in [
            json!({"root":ROOT}),
            json!({"depth":1}),
            json!({"continuation":"token"}),
            json!({"root":ROOT,"depth":0,"revision":REVISION}),
            json!({"root":ROOT,"depth":3,"revision":REVISION}),
        ] {
            refused_graph(&door, "context_map", args).await;
        }
        refused_graph(&door, "context_query", json!({})).await;
        for (key, value) in [
            ("template", "raw"),
            ("direction", "both"),
            ("relation", " "),
        ] {
            let mut args = query_args();
            args[key] = json!(value);
            refused_graph(&door, "context_query", args).await;
        }
        assert!(listener.fixture.calls.lock().unwrap().is_empty());
        for (name, args, expected) in [
            ("context_map", json!({}), map_answer()),
            ("context_map", root_args(), map_answer()),
            ("context_query", query_args(), query_answer()),
        ] {
            let result = door.call(name, args).await;
            assert_eq!(structured(&result), expected);
            check_shape(&list, name, &result);
            assert!(!door.last_call_line().contains("execution_id"));
        }
        assert_eq!(listener.fixture.take_doors(), [RtDoor::Mcp; 6]);
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn context_graph_withholds_mismatched_results_and_rechecks_each_page() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    let door = graph_door(&listener, &path, Mode::Discover).await;
    let mut partial = map_answer();
    partial["coverage"] = json!("partial");
    partial["continuation"] = json!("next");
    *listener.replies.graph_reply.lock().unwrap() = Some(partial.clone());
    assert_eq!(
        structured(&door.call("context_map", json!({})).await),
        partial
    );
    *listener.replies.graph_reply.lock().unwrap() = None;
    *listener.replies.decision.lock().unwrap() = Some(json!({"allowed":false}));
    refused_graph(
        &door,
        "context_map",
        json!({"revision":REVISION,"continuation":"next"}),
    )
    .await;
    assert_eq!(listener.fixture.calls.lock().unwrap().len(), 4);
    for (name, args, answer) in [
        ("context_map", root_args(), map_answer()),
        ("context_query", query_args(), query_answer()),
    ] {
        for (key, value) in [
            ("domain", "other"),
            ("scope", "all"),
            ("coverage", "partial"),
            ("execution_id", "bound"),
            ("revision", "aea421cd-dac9-4612-8411-e4f268aa79c2"),
        ] {
            let mut bad = answer.clone();
            bad[key] = json!(value);
            *listener.replies.graph_reply.lock().unwrap() = Some(bad);
            listener.fixture.calls.lock().unwrap().clear();
            refused_graph(&door, name, args.clone()).await;
            assert_eq!(listener.fixture.calls.lock().unwrap().len(), 1);
        }
        *listener.replies.graph_reply.lock().unwrap() = None;
        *listener.replies.decision.lock().unwrap() = None;
        assert_eq!(structured(&door.call(name, args.clone()).await), answer);
        for decision in [
            json!({"allowed":false}),
            json!([true]),
            json!({"allowed":true,"extra":1}),
            Value::Null,
        ] {
            *listener.replies.decision.lock().unwrap() = Some(decision);
            listener.fixture.calls.lock().unwrap().clear();
            refused_graph(&door, name, args.clone()).await;
            assert_eq!(listener.fixture.calls.lock().unwrap().len(), 2);
        }
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_graph_rejects_inconsistent_counts_and_endpoints_before_handoff() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    let door = graph_door(&listener, &path, Mode::Discover).await;

    for (args, matched, count) in [
        (json!({}), 65, 1),
        (json!({}), 0, 1),
        (root_args(), 3, 3),
        (json!({}), 17, 17),
    ] {
        let mut bad = map_answer();
        bad["matched_nodes"] = json!(matched);
        bad["nodes"] = Value::Array(vec![bad["nodes"][0].clone(); count]);
        *listener.replies.graph_reply.lock().unwrap() = Some(bad);
        listener.fixture.calls.lock().unwrap().clear();
        refused_graph(&door, "context_map", args).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), 1);
    }

    let mut incoming = query_answer();
    incoming["rows"][0]["direction"] = json!("in");
    incoming["rows"][0]["from_id"] = json!(CHILD);
    incoming["rows"][0]["to_id"] = json!(ROOT);
    for (args, answer, limit, wrong_direction, root, neighbour) in [
        (query_args(), query_answer(), 1, "in", "from_id", "to_id"),
        (incoming_args(), incoming, 16, "out", "to_id", "from_id"),
    ] {
        *listener.replies.graph_reply.lock().unwrap() = Some(answer.clone());
        assert_eq!(
            structured(&door.call("context_query", args.clone()).await),
            answer
        );
        for (field, value) in [
            ("direction", "both"),
            ("direction", wrong_direction),
            (root, CHILD),
            (neighbour, ROOT),
            ("node_id", ROOT),
        ] {
            let mut bad = answer.clone();
            // Only the last row disagrees with the request.
            bad["rows"] = Value::Array(vec![answer["rows"][0].clone(); limit]);
            bad["rows"][limit - 1][field] = json!(value);
            *listener.replies.graph_reply.lock().unwrap() = Some(bad);
            listener.fixture.calls.lock().unwrap().clear();
            refused_graph(&door, "context_query", args.clone()).await;
            assert_eq!(listener.fixture.calls.lock().unwrap().len(), 1);
        }
        let mut oversized = answer.clone();
        oversized["rows"] = Value::Array(vec![answer["rows"][0].clone(); limit + 1]);
        *listener.replies.graph_reply.lock().unwrap() = Some(oversized);
        listener.fixture.calls.lock().unwrap().clear();
        refused_graph(&door, "context_query", args).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), 1);
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_graph_binding_loss_latches_before_and_after_each_call() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    for (stage, calls) in [
        ("surface", 0),
        ("graph.context_map", 1),
        ("graph.context_check", 2),
    ] {
        listener.fixture.calls.lock().unwrap().clear();
        let door = graph_door(&listener, &path, Mode::Discover).await;
        if stage == "surface" {
            write_binding(&path);
        } else {
            *listener.replies.change_binding.lock().unwrap() = Some((stage, path.clone()));
        }
        refused_graph(&door, "context_map", json!({})).await;
        *listener.replies.change_binding.lock().unwrap() = None;
        write_graph_binding(&path);
        refused_graph(&door, "context_query", query_args()).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), calls);
        door.close().await;
    }
    listener.stop().await;
}

#[tokio::test]
async fn general_mcp_hides_graph_context_even_if_the_listener_advertises_it() {
    let mut listener = ContextListener::start();
    let door = McpDoor::start(listener.path(), Mode::Discover).await;
    let catalogue = whole_catalogue(&door).await;
    assert!(catalogue.iter().any(|op| op["id"] == "graph.history"));
    assert!(!json!(catalogue).to_string().contains("graph.context_"));
    listener.fixture.calls.lock().unwrap().clear();
    for id in [
        "graph.context_map",
        "graph.context_query",
        "graph.context_check",
        "graph.context_future",
    ] {
        for name in ["describe_operation", "call_operation"] {
            let result = door
                .call(name, json!({"operation":id,"arguments":{}}))
                .await;
            assert!(is_error(&result));
            assert!(text(&result).starts_with("NOT_FOUND: "));
        }
    }
    assert!(listener.fixture.calls.lock().unwrap().is_empty());
    for detail in ["full", "concise"] {
        let result = door
            .call(
                "call_operation",
                json!({"operation":"app.capabilities","detail":detail,"arguments":{}}),
            )
            .await;
        assert!(text(&result).contains("graph.history"));
        assert!(!door.last_call_line().contains("graph.context_"));
    }
    door.close().await;
    listener.stop().await;
}

fn evidence_answer() -> Value {
    use keeper_files_api::evidence::Citation;
    let revision = "d".repeat(64);
    let citation = Citation {
        entry_id: ROOT.into(),
        revision: "7".into(),
        content_id: format!("sha256:{}", "c".repeat(64)),
        byte_start: 0,
        byte_end: 8,
    };
    json!({
        "domain":"private","revision":revision,"graph_revision":REVISION,
        "profile":"kce-test-16-v1","budget":4096,"complete":true,"omissions":[],
        "items":[{"handle":citation.handle(&revision).unwrap(),"title":"Harbor",
                  "citation":citation,"reasons":["lexical"],"excerpt":"unquoted"}],
        "exact":null
    })
}

async fn evidence_door(listener: &FixtureListener, path: &Path) -> McpDoor {
    fs::write(path,json!({"server":BINDING_URL,"domain":"private","execution_id":"bound","surface":"evidence"}).to_string()).unwrap();
    let mut cmd = door_command(listener.path(), None);
    cmd.arg("--context-binding").arg(path);
    McpDoor::start_with(cmd, Mode::Discover).await
}

fn evidence_args() -> Value {
    json!({"query":"Harbor","budget":4096})
}

async fn refused_evidence(door: &McpDoor, args: Value) {
    let result = door.call("context_assemble", args).await;
    assert!(is_error(&result));
    assert_eq!(text(&result), "Context unavailable");
    assert!(result.structured_content.is_none());
    let line = door.last_call_line();
    for secret in [
        "unquoted",
        "Harbor",
        "internal detail",
        ROOT,
        "sha256:",
        "execution_id",
    ] {
        assert!(!line.contains(secret));
    }
}

#[tokio::test]
async fn context_evidence_schema_and_wire_enforce_exclusive_intent() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    let door = evidence_door(&listener, &path).await;
    let list = door.tools().await;
    assert_eq!(
        names(&list),
        ["context_search", "context_assemble", "context_expand"]
    );
    let validator =
        jsonschema::draft202012::new(&tool(&list, "context_assemble")["inputSchema"]).unwrap();
    let predicate = json!({"root":ROOT,"relation":"contains","direction":"out"});
    for valid in [
        evidence_args(),
        json!({"predicate":predicate,"budget":4096}),
        json!({"query":"Harbor","limit":1,"budget":4096}),
    ] {
        assert!(validator.is_valid(&valid));
    }
    for invalid in [
        json!({"predicate":predicate,"query":"Harbor","budget":4096}),
        json!({"predicate":predicate,"query":"Harbor","budget":4096,"limit":5}),
        json!({"predicate":predicate,"budget":4096,"limit":5}),
        json!({"budget":4096}),
        json!({"query":"Harbor","budget":4096,"execution_id":"other"}),
        json!({"query":"Harbor","budget":4096,"query_vector":"unquoted"}),
        json!({"query":"Harbor","budget":4096,"query_digest":"a".repeat(64)}),
    ] {
        assert!(!validator.is_valid(&invalid));
        refused_evidence(&door, invalid).await;
    }
    assert!(listener.fixture.calls.lock().unwrap().is_empty());
    let result = door.call("context_assemble", evidence_args()).await;
    assert_eq!(structured(&result), evidence_answer());
    assert_eq!(listener.fixture.calls.lock().unwrap().len(), 2);
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_evidence_rejects_malformed_packets_and_failed_final_release() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    let door = evidence_door(&listener, &path).await;
    for (location, value) in [
        ("/items/0/handle", json!("a".repeat(64))),
        ("/items/0/citation/byte_end", json!(2)),
        ("/items/0/excerpt", json!("x")),
        ("/items/0/reasons", json!(["expanded"])),
        ("/budget", json!(6000)),
        ("/domain", json!("other")),
        ("/profile", json!("kce-e5-small-384-v2")),
        ("/omissions", json!(["query_encoder"])),
        ("/complete", json!(false)),
    ] {
        let mut malformed = evidence_answer();
        *malformed.pointer_mut(location).unwrap() = value;
        *listener.replies.evidence_reply.lock().unwrap() = Some(malformed);
        listener.fixture.calls.lock().unwrap().clear();
        refused_evidence(&door, evidence_args()).await;
        assert_eq!(
            listener.fixture.calls.lock().unwrap().len(),
            1,
            "{location}"
        );
    }
    for field in ["query_vector", "query_digest"] {
        let mut malformed = evidence_answer();
        malformed["profile"] = json!("kce-e5-small-384-v1");
        malformed[field] = json!("unquoted");
        *listener.replies.evidence_reply.lock().unwrap() = Some(malformed);
        refused_evidence(&door, evidence_args()).await;
    }
    *listener.replies.evidence_reply.lock().unwrap() = None;
    for decision in [
        Value::Null,
        json!({"allowed":false}),
        json!({"allowed":true,"extra":"unquoted"}),
    ] {
        *listener.replies.decision.lock().unwrap() = Some(decision);
        listener.fixture.calls.lock().unwrap().clear();
        refused_evidence(&door, evidence_args()).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), 2);
    }
    door.close().await;
    listener.stop().await;
}

#[tokio::test]
async fn context_evidence_binding_loss_prevents_handoff_and_latches() {
    let mut listener = ContextListener::start();
    let path = listener.path().join("binding.json");
    for (stage, calls) in [
        ("missing", 0),
        ("replaced", 0),
        ("files.context_evidence", 1),
        ("files.context_release", 2),
    ] {
        listener.fixture.calls.lock().unwrap().clear();
        let door = evidence_door(&listener, &path).await;
        let original = fs::read(&path).unwrap();
        match stage {
            "missing" => fs::remove_file(&path).unwrap(),
            "replaced" => {
                let new = path.with_extension("new");
                fs::write(&new, &original).unwrap();
                fs::rename(new, &path).unwrap();
            }
            _ => *listener.replies.change_binding.lock().unwrap() = Some((stage, path.clone())),
        }
        refused_evidence(&door, evidence_args()).await;
        *listener.replies.change_binding.lock().unwrap() = None;
        fs::write(&path, original).unwrap();
        refused_evidence(&door, evidence_args()).await;
        assert_eq!(listener.fixture.calls.lock().unwrap().len(), calls);
        door.close().await;
    }
    listener.stop().await;
}

// ------------------------------------------------- a result handed in (D-80)

/// `files.hand_in` of `name` through the door, with `more` beside its bytes.
async fn hand_in(door: &McpDoor, name: &str, more: Value) -> CallToolResult {
    let mut arguments = json!({"target": {"server": handed::URL, "domain": handed::DOMAIN},
                               "name": name, "content": "Rm91bmQuCg=="});
    for (key, value) in more.as_object().unwrap() {
        arguments[key] = value.clone();
    }
    let call = json!({"operation": "files.hand_in", "arguments": arguments});
    door.call("call_operation", call).await
}

/// The place and the two sources of a hand-in, as links.
fn tied_to(keeper: &handed::Keeper) -> Value {
    let link = |node: &str| keeper_link_api::node_link(handed::DOMAIN, node);
    let nodes = &keeper.nodes;
    json!({"place": link(&nodes.place), "sources": [link(&nodes.plan), link(&nodes.log)]})
}

/// E04-REQ-17, E04-REQ-19: refused, a hand-in leaves no line in the record. Under
/// `propose` and under `apply` it is one proposal, and the drive and the graph stand
/// where they stood.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_handed_in_is_one_proposal_and_changes_nothing() {
    use keeper_runtime_api::WriteMode;
    let keeper = handed::Keeper::start();
    let door = McpDoor::start(keeper.state.path(), Mode::Discover).await;
    let stood = keeper.stands();

    let refused = hand_in(&door, "report.md", tied_to(&keeper)).await;
    assert!(is_error(&refused));
    assert_eq!(
        text(&refused),
        "REFUSED: this device's wire does not accept changes"
    );
    assert_eq!(keeper.record(), "", "nothing is recorded");
    assert!(keeper.drive.proposals().is_empty());

    for (n, mode) in [(1, WriteMode::Propose), (2, WriteMode::Apply)] {
        keeper.set_mode(mode);
        let described = door
            .call("describe_operation", json!({"operation": "files.hand_in"}))
            .await;
        assert_eq!(structured(&described)["write_as"], "proposal", "{mode:?}");
        let handed = hand_in(&door, "report.md", tied_to(&keeper)).await;
        assert!(!is_error(&handed), "{mode:?}: {}", text(&handed));
        // The second finds the name given away by the first, which is still open.
        let named = if n == 1 { "report.md" } else { "report (2).md" };
        assert!(
            text(&handed).contains(&format!("inbox/review/{named}")),
            "{mode:?}: {}",
            text(&handed)
        );
        assert_eq!(keeper.drive.proposals().len(), n, "{mode:?}");
        assert_eq!(keeper.record().lines().count(), n, "{mode:?}");
        assert_eq!(keeper.stands(), stood, "{mode:?}");
    }
    // A caller may not say who decides it, nor for how long.
    let named = hand_in(&door, "report.md", json!({"reviewers": ["mallory"]})).await;
    assert!(is_error(&named) && text(&named).starts_with("INVALID_ARGUMENT"));
    door.close().await;
    keeper.stop().await;
}

/// E04-REQ-18: a folder of another domain, a node nobody has and what is no link at all
/// are refused by the same bytes, and nothing is recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_link_of_a_hand_in_is_refused_like_an_unknown_one() {
    let keeper = handed::Keeper::start();
    keeper.set_mode(keeper_runtime_api::WriteMode::Apply);
    let door = McpDoor::start(keeper.state.path(), Mode::Discover).await;
    let mut answers = Vec::new();
    for link in [
        keeper_link_api::node_link("quayside", &keeper.nodes.elsewhere),
        keeper_link_api::node_link(handed::DOMAIN, &node_id(999)),
        "keeper://nowhere".to_owned(),
    ] {
        let refused = hand_in(&door, "report.md", json!({"place": link})).await;
        assert!(is_error(&refused), "{link}");
        let mut line: Value = serde_json::from_str(&door.last_call_line()).unwrap();
        line["id"] = json!(0);
        answers.push(line.to_string());
    }
    assert!(answers[0].contains("NOT_FOUND"), "{}", answers[0]);
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[1], answers[2]);
    // The node of another domain is none of this one's either.
    let link = keeper_link_api::node_link(handed::DOMAIN, &keeper.nodes.elsewhere);
    let refused = hand_in(&door, "report.md", json!({"sources": [link]})).await;
    assert!(is_error(&refused));
    assert_eq!(keeper.record(), "");
    assert!(keeper.drive.proposals().is_empty());
    door.close().await;
    keeper.stop().await;
}

/// The person's decision of the list's entry `at`, as keeper's window sends it: an
/// approval is noted, then the files module decides (`wire.proposal_decide`).
async fn decide(keeper: &handed::Keeper, at: usize, approve: bool) {
    use keeper_graph::wire_list::{
        decide_input, decide_operation, file_decision_vm, wire_proposals,
    };
    let list = wire_proposals(&keeper.host, keeper_runtime::system_now_ms());
    let entry = &list.entries[at];
    let input = decide_input(entry, approve).expect("decidable");
    if approve {
        let (id, revision) = (&entry.proposal_id, &entry.revision);
        keeper_graph::hand_in::note_approval(keeper.state.path(), id, revision).unwrap();
    }
    let decided = keeper.local.call(decide_operation(entry), input).await;
    // Settings says so too, of a rejection as of an approval.
    let shown = file_decision_vm(&decided);
    assert!(
        shown.ok && shown.sentence.is_none(),
        "{decided:?}: {shown:?}"
    );
}

/// The story's own way: two results handed in through `keeper-cli mcp`. The list shows
/// what each file is tied to; one approval puts the file in review with its place and
/// its two sources, and a rejection leaves nothing.
#[tokio::test(flavor = "multi_thread")]
async fn one_approval_puts_a_result_in_review_with_its_place_and_sources() {
    use keeper_graph::wire_list::wire_proposals;
    let keeper = handed::Keeper::start();
    keeper.set_mode(keeper_runtime_api::WriteMode::Propose);
    let door = McpDoor::start(keeper.state.path(), Mode::Discover).await;
    for name in ["second.md", "report.md"] {
        let handed = hand_in(&door, name, tied_to(&keeper)).await;
        assert!(!is_error(&handed), "{}", text(&handed));
    }
    let stood = keeper.stands();
    let list = wire_proposals(&keeper.host, keeper_runtime::system_now_ms());
    assert_eq!(list.entries.len(), 2);
    for entry in &list.entries {
        assert!(entry.approvable, "{entry:?}");
        let tied = entry.hand_in.as_ref().expect("a hand-in");
        let titles: Vec<_> = tied
            .place
            .iter()
            .chain(&tied.sources)
            .map(|name| name.title.as_deref().unwrap())
            .collect();
        assert_eq!(titles, ["A", "Plan", "Log"]);
    }

    // Newest first: the report is approved, the other is not.
    decide(&keeper, 1, false).await;
    assert_eq!(keeper.stands(), stood, "a rejection leaves nothing");
    decide(&keeper, 0, true).await;
    let sending = tokio::spawn(keeper.sender.clone().run());
    let leads = ["keeper:target A", "sources Log", "sources Plan"];
    let started = std::time::Instant::now();
    while keeper.leads("report.md") != leads {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            keeper.leads("report.md")
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sending.abort();
    let names: Vec<String> = keeper
        .files_in("review")
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["report.md"]);
    let sent = keeper.stands()["sent"].clone();
    assert_eq!(sent.as_array().unwrap().len(), 1, "one change: {sent}");
    door.close().await;
    keeper.stop().await;
}

/// E04-REQ-20: under `apply` a program's put over the person's own note in `inbox` is a
/// proposal and no save, by whichever name; a file elsewhere and a new one in `inbox` are
/// saved as they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_put_over_a_note_in_the_inbox_is_proposed_under_apply() {
    use keeper_wire_api::client::Client;
    let keeper = handed::Keeper::start();
    keeper.set_mode(keeper_runtime_api::WriteMode::Apply);
    let client = Client::connect(keeper.state.path(), "test").await.unwrap();
    let put = |path: &'static str| {
        let input = json!({"target": {"server": handed::URL, "domain": handed::DOMAIN},
                           "content": "b3ZlciBpdAo=", "drive": handed::DRIVE, "path": path});
        let client = &client;
        async move {
            client
                .call("files.put", input, Default::default())
                .await
                .unwrap()
        }
    };
    let own = keeper.files_in("new");
    for (n, path) in ["inbox/new/idea.md", "Inbox/new/IDEA.md"]
        .into_iter()
        .enumerate()
    {
        let answer = put(path).await;
        assert_eq!(answer["outcome"], "proposed", "{path}: {answer}");
        assert_eq!(keeper.files_in("new"), own, "{path}: the note stands");
        let record = keeper_graph::wire_host::read_record(keeper.state.path());
        assert_eq!(record.len(), n + 1);
        assert!(record[n].gated && record[n].hand_in.is_none());
    }
    for path in ["A/plan.md", "inbox/new/other.md"] {
        let answer = put(path).await;
        assert_eq!(answer["outcome"], "accepted", "{path}: {answer}");
    }
    assert_eq!(keeper.files_in("new").len(), 2);
    drop(client);
    keeper.stop().await;
}
