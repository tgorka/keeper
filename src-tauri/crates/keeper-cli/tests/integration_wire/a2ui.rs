//! E02 (A2UI/AD-8, AD-9, AD-12): local agents draw A2UI surfaces through
//! the socket. The listener is a real `keeper-wire` server over the real
//! runtime composing the real `a2ui` module over one real store; the doors
//! are spawned `keeper-cli mcp` (driven by the official SDK's client) and the
//! `keeper-cli` thin client, and a `keeper-wire` client where a test needs
//! the raw answer. keeper-cli itself links no A2UI crate (A2UI/AD-1): the
//! module reaches it only as this test's dev-dependency.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::print_stdout
)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_a2ui::Caller;
use keeper_a2ui_api::op::StateWatchInput;
use keeper_a2ui_api::{OwnerSnapshot, TypedOwner};
use keeper_ports::RowOp;
use keeper_wire_api::{Code, Door};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
    ProtocolVersion,
};
use rmcp::service::RunningService;
use rmcp::{ClientLifecycleMode, ClientServiceExt as _, RoleClient};
use serde_json::{json, Value};

use super::reaped;
use reaped::Reaped;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const PRESENT_SENTENCE: &str = "A present operation changes only an agent surface keeper shows \
on this device: it runs at once, never as a proposal, while the person lets agents draw surfaces \
(write_as change), and is refused otherwise (write_as refused); what the person does on a surface \
reaches you as data, never as an approval.";
const PRESENT_NOTE: &str = "present: draws an agent surface; needs wire.surfaces on";
const SURFACES_REFUSED: &str = "this device does not let programs draw surfaces in keeper";
const NOT_RUNNING: &str = "keeper is not running with its wire on";

// ------------------------------------------------------------- the listener

use super::a2ui_common;
use a2ui_common::{
    bytes, client, create, open_store, patch, private_dir, through, upsert, Listening,
};

// ------------------------------------------------------------------ the door

struct McpDoor {
    service: RunningService<RoleClient, ClientConfig>,
    child: tokio::process::Child,
}

impl McpDoor {
    async fn start(state: &Path) -> Self {
        Self::start_in(state, None).await
    }

    /// The program as T3 starts it in the conversation `t3_thread`.
    async fn start_in(state: &Path, t3_thread: Option<&str>) -> Self {
        let mut command = crate::own_home::alone(tokio::process::Command::new(BIN));
        // The tests may be run in a conversation of T3 themselves.
        command.env_remove("T3CODE_THREAD_ID");
        command.envs(t3_thread.map(|id| ("T3CODE_THREAD_ID", id)));
        let mut child = command
            .args(["mcp", "--state"])
            .arg(state)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn keeper-cli mcp");
        let transport = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let config = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("keeper-cli-a2ui-test", "0"),
        );
        let service = config
            .serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                },
            )
            .await
            .expect("handshake");
        Self { service, child }
    }

    fn instructions(&self) -> String {
        self.service
            .peer_info()
            .and_then(|info| info.instructions.clone())
            .unwrap_or_default()
    }

    async fn call(&self, tool: &str, args: Value) -> CallToolResult {
        let Value::Object(args) = args else {
            panic!("arguments are an object")
        };
        self.service
            .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(args))
            .await
            .unwrap_or_else(|e| panic!("tools/call {tool}: {e}"))
    }

    async fn close(mut self) {
        let _ = self.service.cancel().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
    }
}

fn text(result: &CallToolResult) -> String {
    let value = serde_json::to_value(&result.content).unwrap();
    value[0]["text"].as_str().unwrap_or_default().to_owned()
}

fn is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

fn structured(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("structuredContent")
}

fn meta_trust(result: &CallToolResult) -> Value {
    serde_json::to_value(&result.meta).unwrap()["trust"].clone()
}

// ------------------------------------------------------------------- tests

/// A2UI/AD-19, from the program's environment to the panel: what T3 named counts
/// above what the agent makes up; the agent's word stands where T3 said nothing;
/// and without either nobody is known.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panel_is_of_the_conversation_the_program_was_started_in() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let made_up = json!({"agent": "Sedge", "t3_thread": "made-up"});
    let cases = [
        ("in_t3", Some("thread:sub%3A1"), Some(made_up.clone())),
        ("by_agent", None, Some(made_up.clone())),
        ("odd_name", Some("two words"), Some(made_up)),
        ("unknown", None, None),
    ];
    for (id, t3_thread, said) in cases {
        let door = McpDoor::start_in(dir.path(), t3_thread).await;
        let mut input = upsert(id);
        if let Some(said) = said {
            input["origin"] = said;
        }
        let drawn = door
            .call(
                "call_operation",
                json!({"operation": "a2ui.surface_upsert", "arguments": input}),
            )
            .await;
        assert!(!is_error(&drawn), "{}", text(&drawn));
        door.close().await;
    }
    let mut watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("the person's window");
    let mut origins = std::collections::BTreeMap::new();
    for _ in 0..4 {
        let batch = watch.recv().await.expect("a panel");
        origins.insert(batch.surface_id, json!(batch.origin));
    }
    let by_agent = json!({"told_by": "agent", "agent": "Sedge", "t3_thread": "made-up"});
    assert_eq!(
        json!(origins),
        json!({
            "in_t3": {"told_by": "t3", "agent": "Sedge", "t3_thread": "thread:sub%3A1"},
            "by_agent": by_agent,
            "odd_name": by_agent,
            "unknown": null,
        })
    );
    listening.stop().await;
}

/// The socket's idea of a conversation's id and the store's are one, letter by
/// letter and in length: neither crate may name the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_socket_and_the_store_take_the_same_ids() {
    let longest = keeper_wire_api::T3_THREAD_MAX_BYTES;
    assert_eq!(
        keeper_a2ui_api::LIMITS.origin_id_max_bytes,
        u64::try_from(longest).unwrap()
    );
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let client = client(dir.path()).await;
    let letters = (0..=127_u8).map(char::from).chain(['\u{e9}', '\u{202e}']);
    let ids = letters
        .flat_map(|c| [c.to_string(), format!("a{c}")])
        .chain([String::new(), "a".repeat(longest), "a".repeat(longest + 1)]);
    let token = create(&client, "orders").await;
    for (n, id) in ids.enumerate() {
        let mut input = upsert("orders");
        input["owner_token"] = json!(token);
        input["origin"] = json!({"t3_thread": id});
        let options = through(Door::Mcp, &format!("id-{n}"));
        let answer = client.call("a2ui.surface_upsert", input, options).await;
        assert_eq!(answer.is_ok(), keeper_wire_api::is_t3_thread(&id), "{id:?}");
    }
    client.close().await;
    listening.stop().await;
}

/// E02-REQ-09, E02-REQ-10, wrong token (E02-REQ-26), over a real store and
/// a real socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wire_reaches_the_store_under_its_rule() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let client = client(dir.path()).await;

    // REQ-09: `action_emit` is the bytes of an unknown id through each door.
    for door in [Door::Cli, Door::Mcp] {
        let unknown = client
            .call("nope.unknown", json!({}), through(door, "u1"))
            .await
            .expect_err("unknown");
        let emit = client
            .call(
                "a2ui.action_emit",
                json!({"surface_id": "orders", "action_id": "01JFZ0000000000000000000AA",
                       "source_component_id": "root", "event": "x", "context": {}}),
                through(door, "e1"),
            )
            .await
            .expect_err("decide");
        assert_eq!(bytes(emit), bytes(unknown.clone()), "{door:?}");
        // D-125: nor is there a check of a saved state, a restore, anything
        // keeper kept by itself, or the person's clear of a save ask.
        for operation in [
            "a2ui.state_check",
            "a2ui.surface_restore",
            "a2ui.state_keep",
            "a2ui.kept_list",
            "a2ui.kept_remove",
            "a2ui.typed_keep",
            "a2ui.typed_get",
            "a2ui.save_ask_clear",
        ] {
            let refused = client
                .call(operation, json!({"text": "{}"}), through(door, "r1"))
                .await
                .expect_err("decide");
            assert_eq!(bytes(refused), bytes(unknown.clone()), "{operation}");
        }
    }

    // REQ-10: one call_id answers one token; another input conflicts.
    let first = client
        .call(
            "a2ui.surface_upsert",
            upsert("orders"),
            through(Door::Mcp, "c1"),
        )
        .await
        .expect("created");
    let again = client
        .call(
            "a2ui.surface_upsert",
            upsert("orders"),
            through(Door::Mcp, "c1"),
        )
        .await
        .expect("replayed");
    assert_eq!(first, again);
    let token = first["owner_token"].as_str().expect("token").to_owned();
    let conflict = client
        .call(
            "a2ui.surface_upsert",
            upsert("orders_two"),
            through(Door::Mcp, "c1"),
        )
        .await
        .expect_err("another input");
    assert_eq!(conflict.code, Code::InvalidArgument);
    assert_eq!(conflict.field.as_deref(), Some("/call_id"));

    // Wrong or missing token: the bytes of an unknown surface.
    let unknown = client
        .call(
            "a2ui.state_get",
            json!({"surface_id": "nobody"}),
            through(Door::Mcp, "g0"),
        )
        .await
        .expect_err("unknown surface");
    assert_eq!(unknown.code, Code::NotFound);
    for (n, input) in [
        json!({"surface_id": "orders"}),
        json!({"surface_id": "orders", "owner_token": "0".repeat(64)}),
    ]
    .into_iter()
    .enumerate()
    {
        let wrong = client
            .call(
                "a2ui.state_get",
                input,
                through(Door::Mcp, &format!("g{n}")),
            )
            .await
            .expect_err("not reached");
        assert_eq!(bytes(wrong), bytes(unknown.clone()));
    }
    let wrong_patch = client
        .call(
            "a2ui.state_patch",
            patch("orders", &"1".repeat(64), "x"),
            through(Door::Cli, "p0"),
        )
        .await
        .expect_err("not reached");
    assert_eq!(bytes(wrong_patch), bytes(unknown.clone()));
    let wrong_ask = client
        .call(
            "a2ui.save_ask",
            json!({"surface_id": "orders", "owner_token": "1".repeat(64)}),
            through(Door::Mcp, "a0"),
        )
        .await
        .expect_err("not reached");
    assert_eq!(bytes(wrong_ask), bytes(unknown.clone()));
    let read = client
        .call(
            "a2ui.state_get",
            json!({"surface_id": "orders", "owner_token": token}),
            through(Door::Mcp, "g9"),
        )
        .await
        .expect("the token reaches it");
    assert_eq!(read["surface_id"], "orders");

    // The switch off: a present call is refused with its fixed sentence.
    listening.switch(false);
    for (tag, op, args) in [
        ("p1", "a2ui.state_patch", patch("orders", &token, "x")),
        (
            "a1",
            "a2ui.save_ask",
            json!({"surface_id": "orders", "owner_token": token}),
        ),
    ] {
        let refused = client
            .call(op, args, through(Door::Cli, tag))
            .await
            .expect_err("refused");
        assert_eq!(refused.code, Code::Refused, "{op}");
        assert_eq!(refused.message, SURFACES_REFUSED, "{op}");
        assert_eq!(refused.reason.as_deref(), Some("surfaces_refused"), "{op}");
    }

    client.close().await;
    listening.stop().await;
}

/// E02-REQ-15, E02-REQ-16: the wire off and on again recomposes the runtime
/// over the same `Arc<Store>`; a surface made through the first answers
/// through the second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_store_outlives_a_wire_toggle() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let first = Listening::start(dir.path(), &store, true);
    let token = {
        let client = client(dir.path()).await;
        let token = create(&client, "orders").await;
        client.close().await;
        token
    };
    let kept = Arc::clone(&first.store);
    first.stop().await;
    let second = Listening::start(dir.path(), &store, true);
    assert!(Arc::ptr_eq(&kept, &second.store));
    let client = client(dir.path()).await;
    let read = client
        .call(
            "a2ui.state_snapshot",
            json!({"surface_id": "orders", "owner_token": token}),
            through(Door::Cli, "s1"),
        )
        .await
        .expect("the second wire answers the first's surface");
    assert_eq!(read["surface_id"], "orders");
    client.close().await;
    second.stop().await;
}

/// E02-REQ-17 … E02-REQ-20: the MCP door's present sentence, `describe`'s
/// admission, untrusted reads and no stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mcp_door_says_what_present_does() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, false);
    let door = McpDoor::start(dir.path()).await;

    // REQ-17: the instructions carry the sentence; every present line
    // points at it (audit C2: the whole sentence stays in describe).
    assert!(
        door.instructions().contains(PRESENT_SENTENCE),
        "{}",
        door.instructions()
    );
    let found = door
        .call(
            "search_operations",
            json!({"query": "a2ui surface state action", "limit": 20}),
        )
        .await;
    assert_eq!(meta_trust(&found), "untrusted");
    let lines = structured(&found)["operations"].as_array().unwrap().clone();
    let ids: Vec<&str> = lines.iter().map(|l| l["id"].as_str().unwrap()).collect();
    for id in [
        "a2ui.surface_upsert",
        "a2ui.surface_delete",
        "a2ui.state_patch",
        "a2ui.save_ask",
        "a2ui.state_get",
        "a2ui.state_snapshot",
        "a2ui.state_export",
        "a2ui.action_poll",
    ] {
        assert!(ids.contains(&id), "{id} in {ids:?}");
    }
    assert!(!ids.contains(&"a2ui.state_watch"), "no stream: {ids:?}");
    for decide in [
        "a2ui.action_emit",
        "a2ui.state_check",
        "a2ui.surface_restore",
        "a2ui.state_keep",
        "a2ui.kept_list",
        "a2ui.kept_remove",
        "a2ui.typed_keep",
        "a2ui.typed_get",
        "a2ui.save_ask_clear",
    ] {
        assert!(!ids.contains(&decide), "no decide: {ids:?}");
    }
    for line in &lines {
        if line["effect"] == "present" {
            assert_eq!(line["note"], PRESENT_NOTE, "{line}");
            assert_eq!(line["write_as"], "refused", "{line}");
        } else {
            assert!(line.get("note").is_none(), "{line}");
        }
    }

    // REQ-18: describe names the effect and how it lands now.
    let described = door
        .call(
            "describe_operation",
            json!({"operation": "a2ui.state_patch"}),
        )
        .await;
    let described = structured(&described);
    assert_eq!(described["effect"], "present");
    assert_eq!(described["write_as"], "refused");
    assert_eq!(described["note"], PRESENT_SENTENCE);
    let refused = door
        .call(
            "call_operation",
            json!({"operation": "a2ui.surface_upsert", "arguments": upsert("orders")}),
        )
        .await;
    assert!(is_error(&refused));
    assert_eq!(text(&refused), format!("REFUSED: {SURFACES_REFUSED}"));
    listening.switch(true);
    let described = door
        .call(
            "describe_operation",
            json!({"operation": "a2ui.state_patch"}),
        )
        .await;
    assert_eq!(structured(&described)["write_as"], "change");

    // Story 3.1: the MCP door describes `a2ui.save_ask` — what it does, what it
    // does not, and how to go on from a saved state (read the linked file as
    // outside content, draw a panel of your own).
    let ask_described = door
        .call("describe_operation", json!({"operation": "a2ui.save_ask"}))
        .await;
    assert!(!is_error(&ask_described), "{}", text(&ask_described));
    let ask_body = structured(&ask_described);
    assert_eq!(ask_body["effect"], "present");
    assert_eq!(ask_body["write_as"], "change");
    assert_eq!(ask_body["note"], PRESENT_SENTENCE);
    let ask_words = text(&ask_described);
    for expected in [
        "writes nothing",
        "asked",
        "outside content",
        "draw a",
        "a2ui.surface_upsert",
    ] {
        assert!(
            ask_words.contains(expected),
            "describe a2ui.save_ask missing {expected:?}: {ask_words}"
        );
    }

    // REQ-19: the three reads answer framed untrusted.
    let created = door
        .call(
            "call_operation",
            json!({"operation": "a2ui.surface_upsert", "arguments": upsert("orders"),
                   "detail": "full"}),
        )
        .await;
    assert!(!is_error(&created), "{}", text(&created));
    let token = structured(&created)["result"]["owner_token"]
        .as_str()
        .expect("a token")
        .to_owned();
    for operation in [
        "a2ui.state_get",
        "a2ui.state_snapshot",
        "a2ui.state_export",
        "a2ui.action_poll",
    ] {
        let read = door
            .call(
                "call_operation",
                json!({"operation": operation,
                       "arguments": {"surface_id": "orders", "owner_token": token}}),
            )
            .await;
        assert!(!is_error(&read), "{operation}: {}", text(&read));
        assert_eq!(meta_trust(&read), "untrusted", "{operation}");
        assert_eq!(
            structured(&read)["meta"]["trust"],
            "untrusted",
            "{operation}"
        );
        assert_eq!(structured(&read)["result"]["surface_id"], "orders");
    }

    // REQ-20: the stream is an unknown id to this door.
    let unknown_describe = door
        .call("describe_operation", json!({"operation": "nope.unknown"}))
        .await;
    let watch_describe = door
        .call(
            "describe_operation",
            json!({"operation": "a2ui.state_watch"}),
        )
        .await;
    assert!(is_error(&watch_describe));
    assert_eq!(text(&watch_describe), text(&unknown_describe));
    let unknown_call = door
        .call(
            "call_operation",
            json!({"operation": "nope.unknown", "arguments": {}}),
        )
        .await;
    let watch_call = door
        .call(
            "call_operation",
            json!({"operation": "a2ui.state_watch",
                   "arguments": {"surface_id": "orders", "owner_token": token}}),
        )
        .await;
    assert!(is_error(&watch_call));
    assert_eq!(text(&watch_call), text(&unknown_call));
    assert!(
        text(&watch_call).starts_with("NOT_FOUND"),
        "{}",
        text(&watch_call)
    );

    door.close().await;
    listening.stop().await;
}

/// E02-REQ-23: with nothing listening the door answers that keeper is not
/// running with its wire on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mcp_door_with_no_listener_says_keeper_is_not_running() {
    let dir = private_dir();
    let door = McpDoor::start(dir.path()).await;
    let answer = door
        .call(
            "call_operation",
            json!({"operation": "a2ui.state_patch", "arguments": {}}),
        )
        .await;
    assert!(is_error(&answer));
    assert_eq!(text(&answer), format!("UNAVAILABLE: {NOT_RUNNING}"));
    door.close().await;
}

fn cli(args: &[&str], state: &Path) -> Command {
    let mut cmd = crate::own_home::alone(Command::new(BIN));
    cmd.args(args).arg("--state").arg(state);
    cmd.env_remove("KEEPER_GRAPH_TOKEN");
    cmd
}

/// Run to its end off the async runtime: (code, stdout).
async fn run(mut cmd: Command) -> (Option<i32>, String) {
    let out = tokio::task::spawn_blocking(move || cmd.output().expect("keeper-cli runs"))
        .await
        .expect("join");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned(),
    )
}

fn last_json(stdout: &str) -> Value {
    let last = stdout.lines().last().unwrap_or_default();
    serde_json::from_str(last).unwrap_or_else(|e| panic!("one JSON line, got {stdout:?}: {e}"))
}

/// The follower's next line, as JSON, within ten seconds.
async fn next_line(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Value {
    let line = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("a line in time")
        .expect("a line");
    serde_json::from_str::<Value>(&line).expect("a JSON line")
}

/// E02-REQ-21, E02-REQ-22: the thin client's verbs come from `describe`
/// (`a2ui surface-upsert`, `state-patch`, `state-watch`), and
/// `--follow` prints one JSON line per event: the full batch first, then
/// the opening boundary (KD/AD-9), then each change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_thin_client_draws_and_follows() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);

    // Every wire-reachable a2ui operation is listed and is a verb; the
    // person's own (`action_emit`, `state_check`, `surface_restore`,
    // `kept_list`, `kept_remove`: decide) are neither.
    let (code, out) = run(cli(&["--json", "describe", "a2ui"], dir.path())).await;
    assert_eq!(code, Some(0), "{out}");
    let mut listed: Vec<String> = last_json(&out)["operations"]
        .as_array()
        .expect("operations")
        .iter()
        .filter_map(|op| op["id"].as_str().map(str::to_owned))
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            "a2ui.action_poll",
            "a2ui.save_ask",
            "a2ui.state_export",
            "a2ui.state_get",
            "a2ui.state_patch",
            "a2ui.state_snapshot",
            "a2ui.state_watch",
            "a2ui.surface_delete",
            "a2ui.surface_upsert",
        ]
    );
    for id in &listed {
        let verb = id.trim_start_matches("a2ui.").replace('_', "-");
        let (code, out) = run(cli(&["a2ui", &verb, "--help"], dir.path())).await;
        assert_eq!(code, Some(0), "{verb}: {out}");
    }
    for verb in [
        "action-emit",
        "state-check",
        "surface-restore",
        "save-ask-clear",
    ] {
        let (code, _) = run(cli(&["a2ui", verb, "--help"], dir.path())).await;
        assert_ne!(code, Some(0), "{verb} is no thin-client verb");
    }

    let (code, out) = run(cli(
        &[
            "--json",
            "a2ui",
            "surface-upsert",
            "--surface-id",
            "orders",
            "--input",
            &upsert("orders").to_string(),
        ],
        dir.path(),
    ))
    .await;
    assert_eq!(code, Some(0), "{out}");
    let created = last_json(&out);
    assert_eq!(created["created"], true, "{out}");
    let token = created["owner_token"].as_str().expect("a token").to_owned();
    let (code, out) = run(cli(
        &[
            "--json",
            "a2ui",
            "state-patch",
            "--input",
            &json!({"surface_id": "orders", "owner_token": token,
                    "patches": [{"path": "/state/title", "value": "From the CLI"}]})
            .to_string(),
        ],
        dir.path(),
    ))
    .await;
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(last_json(&out)["revision"], 2, "{out}");

    // A wrong token on follow: the bytes of an unknown surface.
    let (code, out) = run(cli(
        &[
            "--json",
            "a2ui",
            "state-watch",
            "--follow",
            "--input",
            &json!({"surface_id": "orders", "owner_token": "f".repeat(64)}).to_string(),
        ],
        dir.path(),
    ))
    .await;
    assert_ne!(code, Some(0), "{out}");
    assert!(out.contains("NOT_FOUND"), "{out}");

    let mut follower = Reaped(
        cli(
            &[
                "--json",
                "a2ui",
                "state-watch",
                "--follow",
                "--input",
                &json!({"surface_id": "orders", "owner_token": token}).to_string(),
            ],
            dir.path(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("follow"),
    );
    let stdout = follower.stdout.take().expect("stdout");
    let (lines_tx, mut lines_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if lines_tx.send(line).is_err() {
                break;
            }
        }
    });
    let full = next_line(&mut lines_rx).await;
    assert_eq!(full["surfaceId"], "orders");
    assert_eq!(full["revision"], 2);
    assert!(full["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m.get("createSurface").is_some()));
    // KD/AD-9: the opening's end is one boundary event, relayed by every
    // channel, the socket's included.
    let boundary = next_line(&mut lines_rx).await;
    assert_eq!(
        boundary,
        json!({"opening_complete": {"count": 1}}),
        "{boundary}"
    );
    let client = client(dir.path()).await;
    for (n, title) in ["one", "two"].into_iter().enumerate() {
        client
            .call(
                "a2ui.state_patch",
                patch("orders", &token, title),
                through(Door::Cli, &format!("f{n}")),
            )
            .await
            .expect("patched");
    }
    for revision in [3, 4] {
        let batch = next_line(&mut lines_rx).await;
        assert_eq!(batch["revision"], revision, "{batch}");
        assert!(batch["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m.get("createSurface").is_none()));
    }
    drop(follower);
    client.close().await;
    listening.stop().await;
}

/// E02-REQ-14: the catalogue snapshot names no operation reading or changing
/// `wire.surfaces`.
/// MA/AD-8's B2 ceiling (bytes of a search page's text block), as
/// `tests/integration_wire/mcp.rs` holds it for keeper-cli's own compositions.
const B2: usize = 2_400;

/// MA/AD-8's B3 ceiling (bytes of a `describe_operation` text block) for an
/// operation that carries no graph change schema.
const B3: usize = 6_000;

/// Audit C2 (B2): a default `search_operations` page with the `a2ui` module
/// composed, ten lines, the three present operations among them (`a2ui.*`
/// sort first), stays within B2.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b2_a_search_page_with_a2ui_composed() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let door = McpDoor::start(dir.path()).await;
    let found = door.call("search_operations", json!({"query": ""})).await;
    assert!(!is_error(&found), "{}", text(&found));
    let lines = structured(&found)["operations"].as_array().unwrap().clone();
    assert_eq!(lines.len(), 10);
    let ids: Vec<&str> = lines.iter().map(|l| l["id"].as_str().unwrap()).collect();
    assert_eq!(
        lines.iter().filter(|l| l["effect"] == "present").count(),
        4,
        "{ids:?}"
    );
    assert!(ids.iter().any(|id| !id.starts_with("a2ui.")), "{ids:?}");
    let bytes = text(&found).len();
    println!("B2 search page with a2ui: {bytes} bytes");
    assert!(bytes <= B2, "B2: {bytes} > {B2}");
    door.close().await;
    listening.stop().await;
}

/// Audit C2 (B3): `describe_operation` of every operation the door lists
/// with the `a2ui` module composed stays within B3; a present entry keeps
/// the whole present sentence there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b3_describe_every_operation_with_a2ui_composed() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let door = McpDoor::start(dir.path()).await;
    let found = door
        .call("search_operations", json!({"query": "", "limit": 20}))
        .await;
    let ids: Vec<String> = structured(&found)["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(structured(&found).get("next_cursor").is_none(), "{ids:?}");
    assert_eq!(ids.iter().filter(|id| id.starts_with("a2ui.")).count(), 8);
    for id in &ids {
        let described = door
            .call("describe_operation", json!({"operation": id}))
            .await;
        assert!(!is_error(&described), "{id}: {}", text(&described));
        let bytes = text(&described).len();
        println!("B3 describe {id}: {bytes} bytes");
        assert!(bytes <= B3, "B3: {id} {bytes} > {B3}");
        if structured(&described)["effect"] == "present" {
            assert_eq!(structured(&described)["note"], PRESENT_SENTENCE, "{id}");
        }
    }
    door.close().await;
    listening.stop().await;
}

#[test]
fn no_operation_names_the_surfaces_switch() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../catalogue/modules");
    let mut combined = String::new();
    for entry in std::fs::read_dir(&dir).expect("catalogue/modules") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            combined.push_str(&std::fs::read_to_string(&path).expect("module snapshot"));
        }
    }
    assert!(combined.contains("a2ui.state_patch"));
    assert!(!combined.contains("wire.surfaces"));
}

/// E02-REQ-25 (OKR-1): 200 `a2ui.state_patch` through a spawned
/// `keeper-cli mcp` over the socket, timed from the send to the batch on an
/// in-process `state_watch` receiver.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bench_state_patch_through_the_mcp_door() {
    const CALLS: usize = 200;
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let token = {
        let client = client(dir.path()).await;
        let token = create(&client, "orders").await;
        client.close().await;
        token
    };
    let mut batches = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let full = batches.recv().await.expect("the full batch");
    let mut revision = full.revision;
    let door = McpDoor::start(dir.path()).await;
    let mut elapsed = Vec::with_capacity(CALLS);
    for n in 0..CALLS {
        let arguments = patch("orders", &token, &format!("title {n}"));
        let sent = Instant::now();
        let call = door.call(
            "call_operation",
            json!({"operation": "a2ui.state_patch", "arguments": arguments}),
        );
        let seen = async {
            let batch = batches.recv().await.expect("a batch");
            (batch.revision, sent.elapsed())
        };
        let (answer, (batch_revision, took)) = tokio::join!(call, seen);
        assert!(!is_error(&answer), "{}", text(&answer));
        revision += 1;
        assert_eq!(batch_revision, revision);
        elapsed.push(took);
    }
    elapsed.sort();
    let p50 = elapsed[CALLS / 2];
    let p95 = elapsed[CALLS * 95 / 100];
    println!(
        "E02-REQ-25: {CALLS} a2ui.state_patch through keeper-cli mcp: p50 {:.2} ms, p95 {:.2} ms",
        p50.as_secs_f64() * 1000.0,
        p95.as_secs_f64() * 1000.0
    );
    // OKR-1 speaks for a person's machine, not a shared CI runner building
    // debug: gated everywhere except under `CI`, where `KEEPER_OKR_GATE=1`
    // turns the gate back on.
    let gated = std::env::var_os("CI").is_none()
        || std::env::var("KEEPER_OKR_GATE").is_ok_and(|v| v == "1");
    if gated {
        assert!(
            p95 <= Duration::from_millis(150),
            "p95 {p95:?} > 150 ms (OKR-1)"
        );
    } else if p95 > Duration::from_millis(150) {
        println!("note: p95 {p95:?} over 150 ms on a shared CI runner; reported, not gated");
    }
    door.close().await;
    listening.stop().await;
}

/// Story 3.1 end-to-end at the real MCP wire with two spawned `keeper-cli mcp`
/// clients and a real `keeper-cli serve` personal drive:
/// - Agent 1 draws a panel and calls `a2ui.save_ask`; person sees the ask, saves
///   on this device alone (`state_keep`) without Agent 1 learning anything, and
///   presses `Not now` which holds across delete+recreate with byte-identical
///   `asked` answers;
/// - Person exports an open `*.panel.json` and a `private`-tagged `*.panel.json`
///   to the drive: Agent 2 reads the open state via `files.text` (`outside_content: true`)
///   and draws its own panel, while the `private` state is omitted from `files.ls`
///   and refused on `files.text`;
/// - No right is handed over: Agent 1's token does nothing on Agent 2's panel
///   and Agent 2's token does nothing on Agent 1's panel;
/// - None of typed text, kept states, who is signed in, local-only saves, or
///   `private` states ever reaches an agent at the wire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_mcp_agents_save_ask_handoff_and_wire_secrecy() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let active_owner = Arc::new(Mutex::new(OwnerSnapshot::new(
        TypedOwner::paired("https://secret-hq.example", "alice-wire-secret"),
        1,
    )));
    let owner_ref = Arc::clone(&active_owner);
    store.set_owner_provider(Arc::new(move || owner_ref.lock().unwrap().clone()));
    let listening = Listening::start(dir.path(), &store, true);

    let agent1 = McpDoor::start(dir.path()).await;
    let agent2 = McpDoor::start(dir.path()).await;

    // Agent 1 draws `panel_one` with a draft-bound field.
    let mut one_upsert = upsert("panel_one");
    one_upsert["components"] = json!([
        {"id": "root", "component": "Column", "children": ["heading", "note", "send"]},
        {"id": "heading", "component": "Text", "text": {"@path": "/state/title"}},
        {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/draft/note"}},
        {"id": "send", "component": "Button", "label": "Send", "action": {"event": {"name": "send"}}},
    ]);
    one_upsert["state"] = json!({"title": "Dawn bird count", "count": 7});
    let created1 = agent1
        .call(
            "call_operation",
            json!({"operation": "a2ui.surface_upsert", "arguments": one_upsert, "detail": "full"}),
        )
        .await;
    assert!(!is_error(&created1), "{}", text(&created1));
    let token1 = structured(&created1)["result"]["owner_token"]
        .as_str()
        .expect("token1")
        .to_owned();

    // Person types unsent text under Alice's account.
    let typed_get = listening
        .local
        .call("a2ui.typed_get", json!({"surface_id": "panel_one"}))
        .await
        .expect("typed_get");
    let turn = typed_get["turn"].as_u64().expect("turn");
    listening
        .local
        .call(
            "a2ui.typed_keep",
            json!({
                "surface_id": "panel_one",
                "typed": {"/draft/note": "UNSENT_WIRE_SECRET"},
                "turn": turn,
            }),
        )
        .await
        .expect("typed_keep");

    // Person watches the store.
    let mut person_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("person watch");
    let open_batch = person_watch.recv().await.expect("opening");
    assert_eq!(open_batch.surface_id, "panel_one");
    assert!(open_batch.save_ask.is_none());

    // Agent 1 asks to save via MCP.
    let asked1 = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.save_ask",
                "arguments": {
                    "surface_id": "panel_one",
                    "owner_token": token1,
                    "name": "Dawn count",
                },
            }),
        )
        .await;
    assert!(!is_error(&asked1), "{}", text(&asked1));
    let asked1_text = text(&asked1);
    assert_eq!(
        structured(&asked1)["result"],
        json!({"surface_id": "panel_one", "status": "asked"})
    );
    let ask_batch = person_watch.recv().await.expect("ask batch");
    assert_eq!(
        ask_batch.save_ask.as_ref().and_then(|a| a.name.as_deref()),
        Some("Dawn count")
    );

    // Capture Agent 1's wire-visible reads BEFORE saving on this device alone.
    async fn read_all(door: &McpDoor, sid: &str, tok: &str) -> Vec<(&'static str, Value)> {
        let mut out = Vec::new();
        for op in [
            "a2ui.state_get",
            "a2ui.state_snapshot",
            "a2ui.state_export",
            "a2ui.action_poll",
        ] {
            let res = door
                .call(
                    "call_operation",
                    json!({"operation": op, "arguments": {"surface_id": sid, "owner_token": tok}}),
                )
                .await;
            assert!(!is_error(&res), "{op}: {}", text(&res));
            out.push((op, structured(&res)["result"].clone()));
        }
        out
    }
    let before_keep = read_all(&agent1, "panel_one", &token1).await;

    // Person saves on this device alone (`a2ui.state_keep`): clears the ask on
    // person's watch, reveals nothing at the wire.
    let kept = listening
        .local
        .call("a2ui.state_keep", json!({"surface_id": "panel_one"}))
        .await
        .expect("state_keep");
    let kept_id = kept["kept_id"].as_str().expect("kept_id").to_owned();
    let cleared = person_watch.recv().await.expect("cleared batch");
    assert!(cleared.save_ask.is_none());
    assert!(cleared.messages.is_empty());

    let after_keep = read_all(&agent1, "panel_one", &token1).await;
    assert_eq!(after_keep[0], before_keep[0], "state_get unchanged");
    assert_eq!(after_keep[1], before_keep[1], "state_snapshot unchanged");
    assert_eq!(after_keep[3], before_keep[3], "action_poll unchanged");

    // Switch signed-in account and check every wire answer leaks nothing of
    // typed text, kept states, who is signed in, or local saves.
    *active_owner.lock().unwrap() = OwnerSnapshot::new(
        TypedOwner::paired("https://other-hq.example", "bob-wire-secret"),
        2,
    );
    let after_switch = read_all(&agent1, "panel_one", &token1).await;
    assert_eq!(after_switch[0], before_keep[0]);
    assert_eq!(after_switch[1], before_keep[1]);
    let dump = json!([before_keep, after_keep, after_switch, asked1_text]).to_string();
    for secret in [
        "UNSENT_WIRE_SECRET",
        kept_id.as_str(),
        "alice-wire-secret",
        "bob-wire-secret",
        "secret-hq.example",
        "other-hq.example",
        "\"typed\"",
        "\"turn\"",
    ] {
        assert!(!dump.contains(secret), "wire leaked {secret}: {dump}");
    }

    // Wire cannot pass `include_typed` or `tags` to `a2ui.state_export`, and
    // person-only operations answer exact `NOT_FOUND` bytes of `nope.unknown`.
    let bad_export = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.state_export",
                "arguments": {"surface_id": "panel_one", "owner_token": token1, "include_typed": true},
            }),
        )
        .await;
    assert!(is_error(&bad_export));
    let unknown_op = agent1
        .call(
            "call_operation",
            json!({"operation": "nope.unknown", "arguments": {}}),
        )
        .await;
    for op in [
        "a2ui.typed_get",
        "a2ui.kept_list",
        "a2ui.state_keep",
        "a2ui.save_ask_clear",
    ] {
        let err = agent1
            .call(
                "call_operation",
                json!({"operation": op, "arguments": {"surface_id": "panel_one"}}),
            )
            .await;
        assert!(is_error(&err), "{op}");
        assert_eq!(text(&err), text(&unknown_op), "{op}");
    }

    // Person exports TWO saved states from `panel_one`: one open, one `private`.
    let open_saved = listening
        .local
        .call("a2ui.state_export", json!({"surface_id": "panel_one"}))
        .await
        .expect("open export")["text"]
        .as_str()
        .expect("open text")
        .to_owned();
    let patched_priv = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.state_patch",
                "arguments": {
                    "surface_id": "panel_one",
                    "owner_token": token1,
                    "patches": [{"path": "/state/title", "value": "PRIVATE_PANEL_SECRET"}],
                },
            }),
        )
        .await;
    assert!(!is_error(&patched_priv), "{}", text(&patched_priv));
    let _ = person_watch.recv().await.expect("patch batch");
    let private_saved = listening
        .local
        .call(
            "a2ui.state_export",
            json!({"surface_id": "panel_one", "tags": ["private"]}),
        )
        .await
        .expect("private export")["text"]
        .as_str()
        .expect("private text")
        .to_owned();
    assert!(private_saved.contains("PRIVATE_PANEL_SECRET"));

    // Person clicks `Not now`, then Agent 1 deletes and recreates `panel_one`
    // under the same id: `Not now` holds, person sees no ask, and Agent 1 gets
    // the exact same `asked` answer to the byte.
    listening
        .local
        .call(
            "a2ui.save_ask_clear",
            json!({"surface_id": "panel_one", "not_now": true}),
        )
        .await
        .expect("not now");
    let del1 = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.surface_delete",
                "arguments": {"surface_id": "panel_one", "owner_token": token1},
            }),
        )
        .await;
    assert!(!is_error(&del1), "{}", text(&del1));
    let _ = person_watch.recv().await.expect("delete batch");
    let recreated1 = agent1
        .call(
            "call_operation",
            json!({"operation": "a2ui.surface_upsert", "arguments": one_upsert, "detail": "full"}),
        )
        .await;
    assert!(!is_error(&recreated1), "{}", text(&recreated1));
    let token1 = structured(&recreated1)["result"]["owner_token"]
        .as_str()
        .expect("new token1")
        .to_owned();
    let rec_batch = person_watch.recv().await.expect("recreated batch");
    assert!(rec_batch.save_ask.is_none());
    let asked_muted = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.save_ask",
                "arguments": {
                    "surface_id": "panel_one",
                    "owner_token": token1,
                    "name": "Nag after recreate",
                },
            }),
        )
        .await;
    assert!(!is_error(&asked_muted), "{}", text(&asked_muted));
    assert_eq!(text(&asked_muted), asked1_text);
    let probe = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.state_patch",
                "arguments": {
                    "surface_id": "panel_one",
                    "owner_token": token1,
                    "patches": [{"path": "/state/count", "value": 8}],
                },
            }),
        )
        .await;
    assert!(!is_error(&probe), "{}", text(&probe));
    let probe_batch = person_watch.recv().await.expect("probe batch");
    assert!(probe_batch.save_ask.is_none());
    assert!(!probe_batch.messages.is_empty());

    // Seed a real `keeper-cli serve` personal drive (`harbor`) with BOTH real
    // exported `*.panel.json` files (open + `private`) and verify through a
    // spawned `keeper-cli mcp` client that Agent 2 reads the open state as
    // outside content and NEVER sees or reads the `private` state.
    let open_bytes = open_saved.as_bytes().to_vec();
    let priv_bytes = private_saved.as_bytes().to_vec();
    let open_cid = keeper_testkit::blob_id(&open_bytes);
    let priv_cid = keeper_testkit::blob_id(&priv_bytes);
    let mut serve = super::mcp_common::Serve::listed({
        let open_cid = open_cid.clone();
        let priv_cid = priv_cid.clone();
        let open_len = open_bytes.len();
        let priv_len = priv_bytes.len();
        move |domain| {
            let row = |table: &str, values: Value| RowOp::Upsert {
                table: table.to_owned(),
                values: values.as_object().unwrap().clone(),
                base_version: None,
            };
            vec![
                row(
                    "files_head",
                    json!({
                        "id": domain, "domain": domain, "seq": "1", "event_id": "e1",
                        "digest": "d",
                        "drives": json!([{"name": "main", "root_id": "root1"}]).to_string(),
                        "author_actor": "a1", "author_client": "c1",
                    }),
                ),
                row(
                    "files_entries",
                    json!({
                        "id": "root1", "domain": domain, "drive_key": format!("{domain}/main"),
                        "parent_id": "root1", "name": "main", "name_fold": "main", "kind": "dir",
                        "content_id": null, "size": null, "media_type": null, "mtime_ms": 1,
                        "mode": "normal", "revision": "1", "lifecycle": "live",
                        "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
                        "author_actor": "a1", "author_client": "c1",
                    }),
                ),
                row(
                    "files_entries",
                    json!({
                        "id": "panels_dir", "domain": domain, "drive_key": format!("{domain}/main"),
                        "parent_id": "root1", "name": "panels", "name_fold": "panels", "kind": "dir",
                        "content_id": null, "size": null, "media_type": null, "mtime_ms": 1,
                        "mode": "normal", "revision": "1", "lifecycle": "live",
                        "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
                        "author_actor": "a1", "author_client": "c1",
                    }),
                ),
                row(
                    "files_entries",
                    json!({
                        "id": "entry_open", "domain": domain, "drive_key": format!("{domain}/main"),
                        "parent_id": "panels_dir",
                        "name": "2026-12-29-0230-open-dawn.panel.json",
                        "name_fold": "2026-12-29-0230-open-dawn.panel.json",
                        "kind": "file", "content_id": open_cid, "size": open_len,
                        "media_type": "application/json", "mtime_ms": 1,
                        "mode": "normal", "revision": "1", "lifecycle": "live",
                        "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
                        "author_actor": "a1", "author_client": "c1",
                    }),
                ),
                row(
                    "files_entries",
                    json!({
                        "id": "entry_private", "domain": domain, "drive_key": format!("{domain}/main"),
                        "parent_id": "panels_dir",
                        "name": "2026-12-29-0231-private-dawn.panel.json",
                        "name_fold": "2026-12-29-0231-private-dawn.panel.json",
                        "kind": "file", "content_id": priv_cid, "size": priv_len,
                        "media_type": "application/json", "mtime_ms": 1,
                        "mode": "normal", "revision": "1", "lifecycle": "live",
                        "created_event_id": "e1", "updated_event_id": "e1", "updated_seq": "1",
                        "author_actor": "a1", "author_client": "c1",
                    }),
                ),
            ]
        }
    });
    serve.go_offline();
    let cache = serve.path().join("harbor.files/cache/sha256");
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        cache.join(open_cid.strip_prefix("sha256:").unwrap()),
        &open_bytes,
    )
    .unwrap();
    fs::write(
        cache.join(priv_cid.strip_prefix("sha256:").unwrap()),
        &priv_bytes,
    )
    .unwrap();

    let files_door = McpDoor::start(serve.path()).await;
    let target = json!({"server": serve.url, "domain": super::mcp_common::LISTED});

    // `files.ls` lists the open saved state and omits the `private`-tagged one.
    let ls = files_door
        .call(
            "call_operation",
            json!({
                "operation": "files.ls",
                "arguments": {"target": target, "drive": "main", "path": "panels"},
            }),
        )
        .await;
    assert!(!is_error(&ls), "{}", text(&ls));
    let ls_text = text(&ls);
    assert!(
        ls_text.contains("2026-12-29-0230-open-dawn.panel.json"),
        "{ls_text}"
    );
    assert!(
        !ls_text.contains("private-dawn"),
        "private state leaked in ls: {ls_text}"
    );

    // `files.text` refuses the `private` saved state and leaks nothing of it.
    let priv_read = files_door
        .call(
            "call_operation",
            json!({
                "operation": "files.text",
                "arguments": {"target": target, "entry": "entry_private"},
            }),
        )
        .await;
    assert!(is_error(&priv_read), "private saved state must be refused");
    let priv_err = text(&priv_read);
    assert!(
        priv_err.contains("REFUSED") || priv_err.contains("private"),
        "{priv_err}"
    );
    assert!(!priv_err.contains("PRIVATE_PANEL_SECRET"), "{priv_err}");

    // `files.text` returns the open saved state framed as outside content.
    let open_read = files_door
        .call(
            "call_operation",
            json!({
                "operation": "files.text",
                "arguments": {"target": target, "entry": "entry_open"},
            }),
        )
        .await;
    assert!(!is_error(&open_read), "{}", text(&open_read));
    assert_eq!(meta_trust(&open_read), "untrusted");
    let open_result = &structured(&open_read)["result"];
    assert_eq!(open_result["outside_content"], true, "{open_result}");
    let read_saved: Value =
        serde_json::from_str(open_result["text"].as_str().expect("open text")).expect("json");
    assert_eq!(read_saved["state"]["title"], "Dawn bird count");
    files_door.close().await;

    // Agent 2 continues from the open saved state by drawing its own panel `panel_two`.
    let created2 = agent2
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.surface_upsert",
                "arguments": {
                    "surface_id": "panel_two",
                    "title": read_saved["title"],
                    "catalog_id": read_saved["catalog_id"],
                    "components": read_saved["components"],
                    "state": read_saved["state"],
                },
                "detail": "full",
            }),
        )
        .await;
    assert!(!is_error(&created2), "{}", text(&created2));
    let token2 = structured(&created2)["result"]["owner_token"]
        .as_str()
        .expect("token2")
        .to_owned();
    assert_ne!(token1, token2);

    // No right is handed over: Agent 1's token does nothing on `panel_two`,
    // and Agent 2's token does nothing on `panel_one` — exact `NOT_FOUND` text
    // of an unknown panel.
    let unknown_surface = agent1
        .call(
            "call_operation",
            json!({
                "operation": "a2ui.state_get",
                "arguments": {"surface_id": "no_such_panel", "owner_token": token1},
            }),
        )
        .await;
    assert!(is_error(&unknown_surface));
    let unknown_text = text(&unknown_surface);
    for (label, door, sid, wrong_token) in [
        ("a1-on-p2", &agent1, "panel_two", token1.as_str()),
        ("a2-on-p1", &agent2, "panel_one", token2.as_str()),
    ] {
        for (op, args) in [
            (
                "a2ui.save_ask",
                json!({"surface_id": sid, "owner_token": wrong_token, "name": "Hijack"}),
            ),
            (
                "a2ui.state_get",
                json!({"surface_id": sid, "owner_token": wrong_token}),
            ),
            (
                "a2ui.state_snapshot",
                json!({"surface_id": sid, "owner_token": wrong_token}),
            ),
            (
                "a2ui.state_export",
                json!({"surface_id": sid, "owner_token": wrong_token}),
            ),
            (
                "a2ui.action_poll",
                json!({"surface_id": sid, "owner_token": wrong_token}),
            ),
            (
                "a2ui.state_patch",
                json!({
                    "surface_id": sid,
                    "owner_token": wrong_token,
                    "patches": [{"path": "/state/count", "value": 99}],
                }),
            ),
            (
                "a2ui.surface_delete",
                json!({"surface_id": sid, "owner_token": wrong_token}),
            ),
        ] {
            let err = door
                .call(
                    "call_operation",
                    json!({"operation": op, "arguments": args}),
                )
                .await;
            assert!(is_error(&err), "{label} {op} must fail");
            assert_eq!(text(&err), unknown_text, "{label} {op}");
        }
    }

    agent1.close().await;
    agent2.close().await;
    listening.stop().await;
}
