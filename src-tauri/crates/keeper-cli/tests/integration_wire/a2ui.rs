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

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_a2ui::Caller;
use keeper_a2ui_api::op::StateWatchInput;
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
        // D-125: nor is there a check of a saved state, a restore, or anything
        // keeper kept by itself.
        for operation in [
            "a2ui.state_check",
            "a2ui.surface_restore",
            "a2ui.state_keep",
            "a2ui.kept_list",
            "a2ui.kept_remove",
            "a2ui.typed_keep",
            "a2ui.typed_get",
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
    let refused = client
        .call(
            "a2ui.state_patch",
            patch("orders", &token, "x"),
            through(Door::Cli, "p1"),
        )
        .await
        .expect_err("refused");
    assert_eq!(refused.code, Code::Refused);
    assert_eq!(refused.message, SURFACES_REFUSED);
    assert_eq!(refused.reason.as_deref(), Some("surfaces_refused"));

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
    for verb in ["action-emit", "state-check", "surface-restore"] {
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
        3,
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
    assert_eq!(ids.iter().filter(|id| id.starts_with("a2ui.")).count(), 7);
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
