//! Story 3.2 (CV/AD-7, C3-REQ-06..09): `window.show` over a real
//! `keeper-wire` socket through a spawned `keeper-cli mcp` door.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_daemon_api::window::{
    validate_show_input, WindowShowInput, WindowShowOutput, WindowShowStatus, WINDOW_OPERATIONS,
    WINDOW_SHOW,
};
use keeper_runtime::{app_module, reason, AppInfo, Runtime};
use keeper_runtime_api::{
    Bindings, CallContext, Contributions, DomainRef, Door, EdgeFacts, ErrorCode, Facts, Listener,
    Manifest, Module, OpError, OpenProposals, Present, ProposalMade, WireHost, WirePolicy,
    WriteMode,
};
use keeper_wire::{Dispatch, Hooks, Limits, Server};
use keeper_wire_api::DataLock;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
    ProtocolVersion,
};
use rmcp::service::RunningService;
use rmcp::{ClientLifecycleMode, ClientServiceExt as _, RoleClient};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");

struct NoFacts;
impl Facts for NoFacts {
    fn node_kind(&self, _: &str) -> Option<String> {
        None
    }
    fn edge(&self, _: &str) -> Option<EdgeFacts> {
        None
    }
}

struct ShowSwitchHost {
    surfaces: AtomicBool,
    held: Vec<DomainRef>,
}

impl WireHost for ShowSwitchHost {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            listener: Listener::Daemon,
            domains: self.held.clone(),
            group_domains: Vec::new(),
            writes: WriteMode::Refuse,
            surfaces: self.surfaces.load(Ordering::SeqCst),
            web: false,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        self.held.clone()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Ok(())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(NoFacts)
    }
    // Nothing here is marked private.
    fn names_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: &serde_json::Value,
        _: bool,
    ) -> Result<bool, keeper_runtime_api::Unsettled> {
        Ok(false)
    }
    fn settled(
        &self,
        _: &keeper_runtime_api::Addressed,
        _: Option<&keeper_runtime_api::Settled>,
        _: std::time::Duration,
    ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
        Ok(keeper_runtime_api::Settled::nothing())
    }
    fn without_private(
        &self,
        _: &keeper_runtime_api::Addressed,
        answer: serde_json::Value,
    ) -> Result<Option<serde_json::Value>, keeper_runtime_api::Unsettled> {
        Ok(Some(answer))
    }
    fn actor(&self, _: &DomainRef) -> Option<String> {
        None
    }
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        panic!("window.show never becomes a proposal")
    }
}

/// Stand-in `window` module declaring the real `WINDOW_SHOW` spec and
/// answering as `ShowHost` does over two domains (`alpha` reachable, `beta`
/// out of reach).
struct ShowFixtureModule {
    delivered: Arc<Mutex<Vec<(Door, WindowShowInput)>>>,
}

impl Module for ShowFixtureModule {
    fn manifest(&self) -> Manifest {
        let show_slice: &'static [keeper_runtime_api::OperationSpec] =
            &WINDOW_OPERATIONS[WINDOW_OPERATIONS.len() - 1..];
        Manifest {
            id: "window",
            requires: &[],
            operations: show_slice,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let delivered = Arc::clone(&self.delivered);
        bindings.present(
            WINDOW_SHOW,
            move |ctx: CallContext<Present>, input: WindowShowInput| {
                let delivered = Arc::clone(&delivered);
                async move {
                    validate_show_input(&input)?;
                    if let Some(node) = &input.node {
                        if !(input.target.domain == "alpha" && node == "n-alpha") {
                            return Err(OpError::new(
                                ErrorCode::NotFound,
                                reason::UNKNOWN_DOMAIN,
                                reason::UNKNOWN_DOMAIN,
                            ));
                        }
                    }
                    if let Some(path) = &input.path {
                        if !(input.target.domain == "alpha" && path == "docs/plan.md") {
                            return Err(OpError::new(
                                ErrorCode::NotFound,
                                reason::UNKNOWN_DOMAIN,
                                reason::UNKNOWN_DOMAIN,
                            ));
                        }
                    }
                    if let Some(cypher) = &input.cypher {
                        let upper = cypher.to_ascii_uppercase();
                        if upper.contains("CREATE")
                            || upper.contains("DELETE")
                            || upper.contains("SET ")
                            || upper.contains("MERGE")
                        {
                            return Err(OpError::invalid_argument("/cypher", "cypher_read_only"));
                        }
                    }
                    let door = match ctx.caller() {
                        keeper_runtime_api::Caller::Wire { door } => *door,
                        keeper_runtime_api::Caller::Local(_) => Door::Cli,
                    };
                    delivered.lock().unwrap().push((door, input));
                    Ok(WindowShowOutput {
                        status: WindowShowStatus::Shown,
                    })
                }
            },
        );
    }
}

struct McpClient {
    service: RunningService<RoleClient, ClientConfig>,
    child: tokio::process::Child,
}

impl McpClient {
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
            Implementation::new("keeper-cli-show-test", "0"),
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
            panic!("arguments are an object");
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

fn structured(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("structuredContent")
}

fn text(result: &CallToolResult) -> String {
    let value = serde_json::to_value(&result.content).unwrap();
    value[0]["text"].as_str().unwrap_or_default().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_door_teaches_describes_and_enforces_window_show() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.path().join(".keeper-cli"), "test\n").unwrap();

    let delivered = Arc::new(Mutex::new(Vec::new()));
    let info = AppInfo {
        version: "0.0.0-show".into(),
        build: "test".into(),
        snapshot_digest: "show".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (runtime, _) = Runtime::build(
        info,
        vec![
            app_module(),
            Arc::new(ShowFixtureModule {
                delivered: Arc::clone(&delivered),
            }),
        ],
    )
    .expect("runtime");

    let host = Arc::new(ShowSwitchHost {
        surfaces: AtomicBool::new(true),
        held: vec![DomainRef {
            server: "https://hq.example".into(),
            domain: "alpha".into(),
        }],
    });
    let host_dyn: Arc<dyn WireHost> = host.clone();
    let dispatch: Arc<dyn Dispatch> = Arc::new(runtime.wire_dispatcher(host_dyn));
    let lock = Arc::new(DataLock::acquire(dir.path(), "show test").expect("lock"));
    let server = Server::start(lock, dispatch, Limits::default(), Hooks::default()).expect("serve");

    let mcp = McpClient::start(dir.path()).await;

    // C3-REQ-09: instructions teach node, path, search, cypher and that nothing comes back.
    let instructions = mcp.instructions();
    for phrase in [
        "window.show",
        "node",
        "path",
        "search",
        "cypher",
        "shown",
        "no result set",
    ] {
        assert!(
            instructions.contains(phrase),
            "MCP instructions missing '{phrase}': {instructions}"
        );
    }

    // describe_operation reports write_as "change" while wire.surfaces is on.
    let described = mcp
        .call("describe_operation", json!({ "operation": WINDOW_SHOW }))
        .await;
    assert_ne!(described.is_error, Some(true));
    assert_eq!(structured(&described)["write_as"], "change");

    // C3-REQ-06: success returns {"status":"shown"} alone — never a title, count or result set.
    let alpha = json!({ "server": "https://hq.example", "domain": "alpha" });
    let beta = json!({ "server": "https://hq.example", "domain": "beta" });

    for input in [
        json!({ "target": alpha, "node": "n-alpha" }),
        json!({ "target": alpha, "path": "docs/plan.md" }),
        json!({ "target": alpha, "search": "/help :: query" }),
        json!({ "target": alpha, "cypher": "MATCH (n) RETURN n LIMIT 5" }),
    ] {
        let res = mcp
            .call(
                "call_operation",
                json!({ "operation": WINDOW_SHOW, "arguments": input }),
            )
            .await;
        assert_ne!(
            res.is_error,
            Some(true),
            "expected ok for {input}: {}",
            text(&res)
        );
        assert_eq!(structured(&res)["result"], json!({ "status": "shown" }));
    }
    assert_eq!(delivered.lock().unwrap().len(), 4);
    assert!(delivered
        .lock()
        .unwrap()
        .iter()
        .all(|(door, _)| *door == Door::Mcp));

    // C3-REQ-07: out-of-reach domain, missing node, missing path, cross-domain answer identical words.
    let out_of_reach = mcp
        .call(
            "call_operation",
            json!({ "operation": WINDOW_SHOW, "arguments": { "target": beta, "node": "n-beta" } }),
        )
        .await;
    assert_eq!(out_of_reach.is_error, Some(true));
    let missing_node = mcp
        .call(
            "call_operation",
            json!({ "operation": WINDOW_SHOW, "arguments": { "target": alpha, "node": "nope" } }),
        )
        .await;
    let missing_path = mcp
        .call(
            "call_operation",
            json!({ "operation": WINDOW_SHOW, "arguments": { "target": alpha, "path": "docs/nope.md" } }),
        )
        .await;
    assert_eq!(text(&missing_node), text(&out_of_reach));
    assert_eq!(text(&missing_path), text(&out_of_reach));

    // Write Cypher is refused and delivers nothing.
    let write_cypher = mcp
        .call(
            "call_operation",
            json!({ "operation": WINDOW_SHOW, "arguments": { "target": alpha, "cypher": "CREATE (n) RETURN n" } }),
        )
        .await;
    assert_eq!(write_cypher.is_error, Some(true));

    // Switching wire.surfaces off refuses and changes describe_operation write_as to "refused".
    host.surfaces.store(false, Ordering::SeqCst);
    let described_off = mcp
        .call("describe_operation", json!({ "operation": WINDOW_SHOW }))
        .await;
    assert_eq!(structured(&described_off)["write_as"], "refused");
    let refused = mcp
        .call(
            "call_operation",
            json!({ "operation": WINDOW_SHOW, "arguments": { "target": alpha, "node": "n-alpha" } }),
        )
        .await;
    assert_eq!(refused.is_error, Some(true));
    assert_eq!(delivered.lock().unwrap().len(), 4);

    mcp.close().await;
    server.stop().await;
}
