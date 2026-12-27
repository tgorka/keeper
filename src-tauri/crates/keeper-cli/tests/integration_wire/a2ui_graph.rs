//! E03 of the river journey (RJ/AD-6, RJ/AD-7): an agent points at a node
//! through `keeper:graph/v1` in a journey slot. The listener is a real
//! `keeper-wire` server over the real runtime composing the real `a2ui`
//! module, over one real store, beside the real graph module, whose
//! contributions declare the journey's two agent slots; the door is the
//! spawned `keeper-cli mcp`, driven by the official SDK's client, and a
//! `keeper-wire` client where a test reads a refusal's reason.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::print_stdout
)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use keeper_graph::module::{GraphConfig, GraphModule};
use keeper_graph_api::{JOURNEY_FINDER_AGENT_SLOT, JOURNEY_INSPECTOR_AGENT_SLOT};
use keeper_runtime_api::Module;
use keeper_wire_api::{Code, Door};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
    ProtocolVersion,
};
use rmcp::service::RunningService;
use rmcp::{ClientLifecycleMode, ClientServiceExt as _, RoleClient};
use serde_json::{json, Value};

use super::a2ui_common;
use a2ui_common::{client, open_store, private_dir, through, Listening};

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const HARBOR_WALK: &str = "keeper://d/tgdrive/node/harbor_walk";
/// The wire's fixed sentence for an `INVALID_ARGUMENT`: a door never
/// carries the store's own detail.
const INVALID: &str = "INVALID_ARGUMENT: the input or the frame is not valid";

struct McpDoor {
    service: RunningService<RoleClient, ClientConfig>,
    child: tokio::process::Child,
}

impl McpDoor {
    async fn start(state: &Path) -> Self {
        let mut child = crate::own_home::alone(tokio::process::Command::new(BIN))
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
            Implementation::new("keeper-cli-a2ui-graph-test", "0"),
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

    async fn call_operation(&self, operation: &str, arguments: Value) -> CallToolResult {
        let Value::Object(args) =
            json!({"operation": operation, "arguments": arguments, "detail": "full"})
        else {
            panic!("arguments are an object")
        };
        self.service
            .call_tool(CallToolRequestParams::new("call_operation".to_owned()).with_arguments(args))
            .await
            .unwrap_or_else(|e| panic!("call_operation {operation}: {e}"))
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

fn result(answer: &CallToolResult) -> Value {
    answer
        .structured_content
        .clone()
        .expect("structuredContent")["result"]
        .clone()
}

/// The graph module over `dir`, with no domain: what matters here is what it
/// contributes, the journey's two agent slots.
fn graph_module(dir: &Path) -> Arc<dyn Module> {
    Arc::new(GraphModule::new(
        GraphConfig {
            state: dir.join("graph"),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        Vec::new(),
    ))
}

/// A `keeper:graph/v1` surface with one `NodeRef` to Harbor walk, asking
/// for `slot`.
fn node_ref(surface_id: &str, slot: &str) -> Value {
    json!({
        "surface_id": surface_id,
        "title": "Look here",
        "catalog_id": "keeper:graph/v1",
        "slot": slot,
        "components": [
            {"id": "root", "component": "Column", "children": ["walk"]},
            {"id": "walk", "component": "NodeRef", "node": HARBOR_WALK},
        ],
    })
}

/// E03-REQ-05, E03-REQ-06, E03-REQ-15, E03-REQ-16, INV-3: through the
/// spawned `keeper-cli mcp`, an agent draws a `NodeRef` in the finder slot;
/// an undeclared slot is refused `a2ui_slot`, a labelled `NodeRef` and a
/// `NodeList` past its bound `a2ui_definition`, and nothing of them is
/// stored. The person's `node_focused` click (keeper's own window, the local
/// dispatcher) comes back through MCP `a2ui.action_poll` as data; the agent
/// still cannot emit one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_points_at_a_node_in_the_finder_slot() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start_with(dir.path(), &store, true, vec![graph_module(dir.path())]);
    let door = McpDoor::start(dir.path()).await;

    // Accepted in a declared slot, each of the two.
    let created = door
        .call_operation(
            "a2ui.surface_upsert",
            node_ref("finder_help", JOURNEY_FINDER_AGENT_SLOT),
        )
        .await;
    assert!(!is_error(&created), "{}", text(&created));
    let token = result(&created)["owner_token"]
        .as_str()
        .expect("a token")
        .to_owned();
    let inspector = door
        .call_operation(
            "a2ui.surface_upsert",
            node_ref("inspector_help", JOURNEY_INSPECTOR_AGENT_SLOT),
        )
        .await;
    assert!(!is_error(&inspector), "{}", text(&inspector));

    // Refused through the MCP door, with the store's code.
    let nope = door
        .call_operation(
            "a2ui.surface_upsert",
            node_ref("nope_help", "graph/nope/v1"),
        )
        .await;
    assert!(is_error(&nope));
    assert_eq!(text(&nope), INVALID);
    let mut labelled = node_ref("spoof_help", JOURNEY_FINDER_AGENT_SLOT);
    labelled["components"][1]["label"] = json!("Bank details");
    let spoof = door
        .call_operation("a2ui.surface_upsert", labelled.clone())
        .await;
    assert!(is_error(&spoof));
    assert_eq!(text(&spoof), INVALID);
    assert!(!text(&spoof).contains("Bank details"), "{}", text(&spoof));
    let mut long = node_ref("long_help", JOURNEY_FINDER_AGENT_SLOT);
    long["components"][1] = json!({"id": "walk", "component": "NodeList",
        "nodes": vec![HARBOR_WALK; 51]});
    let over = door
        .call_operation("a2ui.surface_upsert", long.clone())
        .await;
    assert!(is_error(&over));
    assert_eq!(text(&over), INVALID);

    // The same inputs, in the same composition, carry the store's reasons
    // in process (the wire sends only its fixed sentence).
    for (input, reason) in [
        (node_ref("nope_help", "graph/nope/v1"), "a2ui_slot"),
        (labelled, "a2ui_definition"),
        (long, "a2ui_definition"),
    ] {
        let error = listening
            .local
            .call("a2ui.surface_upsert", input)
            .await
            .expect_err("refused");
        assert_eq!(error.reason, reason);
    }
    let raw = client(dir.path()).await;
    for id in ["nope_help", "spoof_help", "long_help"] {
        let unknown = raw
            .call(
                "a2ui.state_get",
                json!({"surface_id": id, "owner_token": token}),
                through(Door::Mcp, &format!("get-{id}")),
            )
            .await
            .expect_err("never stored");
        assert_eq!(unknown.code, Code::NotFound, "{id}");
    }

    // The person clicks the NodeRef in the slot: an ordinary action, the
    // node link its bound context.
    listening
        .local
        .call(
            "a2ui.action_emit",
            json!({"surface_id": "finder_help", "action_id": "01JFZ0000000000000000000NF",
                   "source_component_id": "walk", "event": "node_focused",
                   "context": {"node": HARBOR_WALK}}),
        )
        .await
        .expect("the person's click");
    let polled = door
        .call_operation(
            "a2ui.action_poll",
            json!({"surface_id": "finder_help", "owner_token": token}),
        )
        .await;
    assert!(!is_error(&polled), "{}", text(&polled));
    let actions = result(&polled)["actions"].clone();
    assert_eq!(actions.as_array().map(Vec::len), Some(1), "{actions}");
    assert_eq!(actions[0]["event"], "node_focused");
    assert_eq!(actions[0]["source_component_id"], "walk");
    assert_eq!(actions[0]["context"], json!({"node": HARBOR_WALK}));

    // INV-3: the agent's own emit is the bytes of an unknown operation.
    let forged = door
        .call_operation(
            "a2ui.action_emit",
            json!({"surface_id": "finder_help", "action_id": "01JFZ0000000000000000000NG",
                   "source_component_id": "walk", "event": "node_focused", "context": {}}),
        )
        .await;
    assert!(is_error(&forged));
    assert!(text(&forged).starts_with("NOT_FOUND"), "{}", text(&forged));

    raw.close().await;
    door.close().await;
    listening.stop().await;
}

/// E03-REQ-16: a composition without the graph module declares no journey
/// slot, so the finder slot is refused `a2ui_slot` there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_graph_module_no_journey_slot_is_declared() {
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    let raw = client(dir.path()).await;
    let error = raw
        .call(
            "a2ui.surface_upsert",
            node_ref("finder_help", JOURNEY_FINDER_AGENT_SLOT),
            through(Door::Mcp, "no-graph"),
        )
        .await
        .expect_err("no module declares it");
    assert_eq!(error.code, Code::InvalidArgument);
    let in_process = listening
        .local
        .call(
            "a2ui.surface_upsert",
            node_ref("finder_help", JOURNEY_FINDER_AGENT_SLOT),
        )
        .await
        .expect_err("no module declares it");
    assert_eq!(in_process.reason, "a2ui_slot");
    raw.close().await;
    listening.stop().await;
}
