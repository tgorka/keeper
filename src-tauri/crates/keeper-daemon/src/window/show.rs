//! `window.show` (CV/AD-7, amending D-51): show one node, file path, plain
//! search or read-only Cypher query of one domain in keeper's window.
//!
//! - Checked against the caller's reach (the wire dispatcher's step 6) and the
//!   domain's local replica alone (zero remote calls).
//! - Out-of-reach domain, missing node/path, or a node/path in another domain
//!   all answer the exact same `NOT_FOUND` (`unknown_domain`, detail
//!   `"unknown_domain"`), with no distinguishing log line.
//! - Cypher is checked by the same read-only `graph.cypher { check: true }`
//!   check that guards the person's composer; any write clause or invalid query
//!   is refused (`INVALID_ARGUMENT`, `/cypher`) and never shown or run.
//! - Marked with keeper's own knowledge of the caller (`Caller::Wire { door }`
//!   -> `mcp` / `cli`, never caller-supplied text).
//! - Foreground bringing shares [`WindowOpens`] with `open_window`; past that
//!   rate the event is still delivered with `bring_forward = false` so the
//!   window shows a quiet sign without coming forward.
//! - Answers only `{"status":"shown"}` — never a result set, title or count.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Instant;

use keeper_daemon_api::window::{
    validate_show_input, WindowShowBy, WindowShowEvent, WindowShowInput, WindowShowKind,
    WindowShowOutput, WindowShowStatus,
};
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{BoxFuture, Caller, Door, ErrorCode, OpError};
use keeper_wire::WindowOpens;
use serde_json::{json, Value};

/// Delivers one verified [`WindowShowEvent`] to keeper's window.
pub type ShowDeliver =
    Arc<dyn Fn(WindowShowEvent) -> BoxFuture<'static, Result<(), OpError>> + Send + Sync>;

/// Shared state for `window.show`: monotonic sequence counter, the
/// [`WindowOpens`] foreground-rate bucket shared with `open_window`, and the
/// current window delivery sink.
pub struct ShowHost {
    seq: AtomicU64,
    opens: WindowOpens,
    deliver: RwLock<Option<ShowDeliver>>,
}

impl ShowHost {
    #[must_use]
    pub fn new(opens: WindowOpens, deliver: Option<ShowDeliver>) -> Self {
        Self {
            seq: AtomicU64::new(0),
            opens,
            deliver: RwLock::new(deliver),
        }
    }

    /// The shared foreground-rate bucket (handed to the wire listener so
    /// `open_window` and `window.show` share one rate).
    #[must_use]
    pub fn opens(&self) -> WindowOpens {
        self.opens.clone()
    }

    /// Install or replace the window delivery sink (e.g., once the embedded
    /// shell binds its window).
    pub fn set_deliver(&self, deliver: Option<ShowDeliver>) {
        *self.deliver.write().unwrap_or_else(PoisonError::into_inner) = deliver;
    }

    fn deliver(&self) -> Option<ShowDeliver> {
        self.deliver
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Execute one verified `window.show` call against `local`.
    pub async fn show(
        &self,
        local: &LocalDispatcher,
        caller: &Caller,
        input: WindowShowInput,
    ) -> Result<WindowShowOutput, OpError> {
        let (by, relayed) = match caller {
            Caller::Wire { door: Door::Mcp } => {
                (WindowShowBy::Mcp, keeper_runtime::Relayed::Wire(Door::Mcp))
            }
            Caller::Wire { door: Door::Cli } => {
                (WindowShowBy::Cli, keeper_runtime::Relayed::Wire(Door::Cli))
            }
            Caller::Wire { door: Door::Web } => {
                return Err(OpError::new(
                    ErrorCode::Refused,
                    keeper_runtime::reason::SURFACES_REFUSED,
                    keeper_runtime::reason::SURFACES_REFUSED,
                ));
            }
            Caller::Local(_) => (WindowShowBy::Local, keeper_runtime::Relayed::Local),
        };
        validate_show_input(&input)?;
        let kind = verify_target(local, relayed, &input).await?;
        let Some(deliver) = self.deliver() else {
            return Err(crate::shell::window_closed());
        };
        // `peer: None` keeps the launcher's reserved new-process slot intact
        // while enforcing `open_window`'s burst + per-second foreground rate.
        let bring_forward = self.opens.take(None, Instant::now());
        let event = WindowShowEvent {
            seq: self.next_seq(),
            server: input.target.server,
            domain: input.target.domain,
            by,
            bring_forward,
            target: kind,
        };
        deliver(event).await?;
        Ok(WindowShowOutput {
            status: WindowShowStatus::Shown,
        })
    }
}

/// The uniform `NOT_FOUND` error for an out-of-reach domain, a missing node or
/// path, or an entity in another domain: byte-identical code, reason and
/// detail to `WireDispatcher` step 6.
fn not_found() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        keeper_runtime::reason::UNKNOWN_DOMAIN,
        keeper_runtime::reason::UNKNOWN_DOMAIN,
    )
}

async fn verify_target(
    local: &LocalDispatcher,
    relayed: keeper_runtime::Relayed,
    input: &WindowShowInput,
) -> Result<WindowShowKind, OpError> {
    let target = json!({
        "server": input.target.server,
        "domain": input.target.domain,
    });
    if let Some(node) = &input.node {
        match local
            .relayed(
                relayed,
                "graph.view_node",
                json!({ "target": target, "node": node }),
            )
            .await
        {
            Ok(_) => return Ok(WindowShowKind::Node { node: node.clone() }),
            Err(err) if err.code == ErrorCode::NotFound => return Err(not_found()),
            Err(err) => return Err(err),
        }
    }
    if let Some(path) = &input.path {
        // AD-65: every path passes `keeper_paths::plain_segments`.
        if keeper_paths::plain_segments(path).is_err() {
            return Err(OpError::invalid_argument(
                "/path",
                "a plain relative path within the domain",
            ));
        }
        return verify_path(local, relayed, &target, path).await;
    }
    if let Some(search) = &input.search {
        // Confirm `target` is bound on this device (for local callers too; wire
        // callers already passed step 6's `visible()`).
        match local
            .relayed(relayed, "graph.vocabulary", json!({ "target": target }))
            .await
        {
            Ok(_) => {
                return Ok(WindowShowKind::Search {
                    query: search.clone(),
                });
            }
            Err(err) if err.code == ErrorCode::NotFound => return Err(not_found()),
            Err(err) => return Err(err),
        }
    }
    if let Some(cypher) = &input.cypher {
        let checked = match local
            .relayed(
                relayed,
                "graph.cypher",
                json!({ "target": target, "query": cypher, "check": true }),
            )
            .await
        {
            Ok(vm) => vm,
            Err(err) if err.code == ErrorCode::NotFound => return Err(not_found()),
            Err(err) => return Err(err),
        };
        if checked.get("problem").is_some_and(|p| !p.is_null()) {
            // Never return `problem.message` (could name graph vocabulary);
            // the wire layer maps this to the fixed `INVALID_ARGUMENT` sentence
            // on `/cypher`.
            return Err(OpError::invalid_argument("/cypher", "cypher_read_only"));
        }
        return Ok(WindowShowKind::Cypher {
            query: cypher.clone(),
        });
    }
    Err(OpError::invalid_argument(
        "",
        "exactly one of node, path, search or cypher is required",
    ))
}

async fn verify_path(
    local: &LocalDispatcher,
    relayed: keeper_runtime::Relayed,
    target: &Value,
    path: &str,
) -> Result<WindowShowKind, OpError> {
    let drives_answer = match local
        .relayed(relayed, "files.drives", json!({ "target": target }))
        .await
    {
        Ok(value) => value,
        Err(err) if err.code == ErrorCode::NotFound => return Err(not_found()),
        Err(err) => return Err(err),
    };
    let Some(drives) = drives_answer.get("drives").and_then(Value::as_array) else {
        return Err(not_found());
    };
    let (parent, name) = path
        .rsplit_once('/')
        .map_or(("", path), |(folder, base)| (folder, base));
    for drive_entry in drives {
        let Some(drive) = drive_entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let mut after: Option<String> = None;
        for _ in 0..500 {
            let mut input = json!({ "target": target, "drive": drive, "path": parent });
            if let Some(cursor) = after.as_deref() {
                input["after"] = json!(cursor);
            }
            let listing = match local.relayed(relayed, "files.ls", input).await {
                Ok(listing) => listing,
                Err(err)
                    if err.reason == keeper_runtime::reason::STILL_FETCHING
                        || err.reason == keeper_runtime::reason::MARKS_MOVED =>
                {
                    return Err(err);
                }
                Err(_) => break,
            };
            let Some(entries) = listing.get("entries").and_then(Value::as_array) else {
                break;
            };
            if let Some(found) = entries.iter().find(|entry| {
                entry.get("name").and_then(Value::as_str) == Some(name)
                    || entry.get("path").and_then(Value::as_str) == Some(path)
            }) {
                let entry_id = found.get("id").and_then(Value::as_str).map(str::to_owned);
                return Ok(WindowShowKind::Path {
                    path: path.to_owned(),
                    drive: Some(drive.to_owned()),
                    folder: Some(parent.to_owned()),
                    entry_id,
                });
            }
            match listing.get("next").and_then(Value::as_str) {
                Some(cursor) if !cursor.is_empty() => after = Some(cursor.to_owned()),
                _ => break,
            }
        }
    }
    Err(not_found())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use keeper_daemon_api::window::{
        WindowShowBy, WindowShowEvent, WindowShowKind, WINDOW_OPERATIONS, WINDOW_SHOW,
    };
    use keeper_runtime::{app_module, reason, AppInfo, Runtime, WireDispatcher};
    use keeper_runtime_api::{
        Bindings, CallContext, CliHint, Contributions, DomainRef, Door, EdgeFacts, Effect,
        ErrorCode, Facts, Kind, Listener, Manifest, Module, OpError, OpenProposals, OperationSpec,
        ProposalForm, ProposalMade, Read, Scope, WireHost, WirePolicy, WriteMode,
    };
    use keeper_wire::{Limits, WindowOpens};
    use serde_json::{json, Value};

    use super::ShowHost;
    use crate::window::WindowModule;

    fn val_schema() -> keeper_runtime_api::Schema {
        // Reuse any open JSON schema fn from the contract crate without adding schemars.
        (WINDOW_OPERATIONS[0].output)()
    }

    const fn read_op(id: &'static str) -> OperationSpec {
        OperationSpec {
            id,
            kind: Kind::Query,
            effect: Effect::Read,
            summary: "stand-in",
            scope: Scope::Domain("/target"),
            private: keeper_runtime_api::Private::CarriesNone,
            proposal: ProposalForm::None,
            input: val_schema,
            output: val_schema,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &[],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        }
    }

    static GRAPH_OPS: &[OperationSpec] = &[
        read_op("graph.view_node"),
        read_op("graph.vocabulary"),
        read_op("graph.cypher"),
    ];
    static FILES_OPS: &[OperationSpec] = &[read_op("files.drives"), read_op("files.ls")];

    /// Stand-in `graph` module with two domains (`alpha` and `beta`) and real
    /// read-only Cypher check semantics (`keeper_cypher`-style write refusal).
    struct FakeGraph;
    impl Module for FakeGraph {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "graph",
                requires: &[],
                operations: GRAPH_OPS,
                contributions: &Contributions::NONE,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            bindings.read(
                "graph.view_node",
                |_: CallContext<Read>, input: Value| async move {
                    let domain = input["target"]["domain"].as_str().unwrap_or("");
                    let node = input["node"].as_str().unwrap_or("");
                    if (domain == "alpha" && node == "n-alpha")
                        || (domain == "beta" && node == "n-beta")
                    {
                        return Ok(json!({ "id": node, "title": "Secret Title" }));
                    }
                    Err(OpError::new(
                        ErrorCode::NotFound,
                        "node_not_found",
                        "no such node",
                    ))
                },
            );
            bindings.read(
                "graph.vocabulary",
                |_: CallContext<Read>, input: Value| async move {
                    let domain = input["target"]["domain"].as_str().unwrap_or("");
                    if domain == "alpha" || domain == "beta" {
                        return Ok(json!({ "kinds": [] }));
                    }
                    Err(OpError::new(
                        ErrorCode::NotFound,
                        "unknown_domain",
                        "unknown_domain",
                    ))
                },
            );
            bindings.read(
                "graph.cypher",
                |_: CallContext<Read>, input: Value| async move {
                    let domain = input["target"]["domain"].as_str().unwrap_or("");
                    if domain != "alpha" && domain != "beta" {
                        return Err(OpError::new(
                            ErrorCode::NotFound,
                            "unknown_domain",
                            "unknown_domain",
                        ));
                    }
                    let query = input["query"].as_str().unwrap_or("");
                    let upper = query.to_ascii_uppercase();
                    let write_clause = [
                        "CREATE", "DELETE", "DETACH", "SET ", "MERGE", "REMOVE", "DROP",
                    ]
                    .iter()
                    .any(|kw| upper.contains(kw));
                    if write_clause || !upper.contains("RETURN") {
                        return Ok(json!({
                            "problem": { "message": "read-only query required" },
                            "rows": []
                        }));
                    }
                    Ok(json!({
                        "problem": null,
                        "columns": ["n"],
                        "rows": [["secret-row"]]
                    }))
                },
            );
        }
    }

    static FAKE_FILES_CONTRIBUTIONS: Contributions = Contributions {
        slots: &[keeper_runtime_api::SlotDecl {
            id: "files/selection-actions/v1",
            agents: false,
            order: &[],
        }],
        ..Contributions::NONE
    };

    struct FakeFiles;
    impl Module for FakeFiles {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "files",
                requires: &[],
                operations: FILES_OPS,
                contributions: &FAKE_FILES_CONTRIBUTIONS,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            bindings.read(
                "files.drives",
                |_: CallContext<Read>, input: Value| async move {
                    let domain = input["target"]["domain"].as_str().unwrap_or("");
                    if domain == "alpha" {
                        return Ok(json!({ "drives": [{ "name": "notes" }] }));
                    }
                    if domain == "beta" {
                        return Ok(json!({ "drives": [{ "name": "other" }] }));
                    }
                    Err(OpError::new(
                        ErrorCode::NotFound,
                        "unknown_domain",
                        "unknown_domain",
                    ))
                },
            );
            bindings.read(
                "files.ls",
                |_: CallContext<Read>, input: Value| async move {
                    let domain = input["target"]["domain"].as_str().unwrap_or("");
                    let drive = input["drive"].as_str().unwrap_or("");
                    let path = input["path"].as_str().unwrap_or("");
                    if domain == "alpha" && drive == "notes" && path == "docs" {
                        return Ok(json!({
                            "folder": { "id": "f-docs", "name": "docs" },
                            "entries": [{ "id": "e-1", "name": "plan.md" }]
                        }));
                    }
                    if domain == "beta" && drive == "other" && path.is_empty() {
                        return Ok(json!({
                            "folder": { "id": "f-root", "name": "" },
                            "entries": [{ "id": "e-b", "name": "beta.md" }]
                        }));
                    }
                    Ok(json!({ "folder": { "id": "f-empty", "name": "" }, "entries": [] }))
                },
            );
        }
    }

    struct NoFacts;
    impl Facts for NoFacts {
        fn node_kind(&self, _: &str) -> Option<String> {
            None
        }
        fn edge(&self, _: &str) -> Option<EdgeFacts> {
            None
        }
    }

    struct TestHost {
        surfaces: Mutex<bool>,
        web: Mutex<bool>,
        held: Vec<DomainRef>,
        behind: Mutex<bool>,
        post_broken: Mutex<bool>,
    }

    impl TestHost {
        fn new(surfaces: bool) -> Self {
            Self {
                surfaces: Mutex::new(surfaces),
                web: Mutex::new(true),
                held: vec![DomainRef {
                    server: "https://hq.example".to_owned(),
                    domain: "alpha".to_owned(),
                }],
                behind: Mutex::new(false),
                post_broken: Mutex::new(false),
            }
        }
    }

    impl WireHost for TestHost {
        fn policy(&self) -> WirePolicy {
            WirePolicy {
                listener: Listener::Daemon,
                domains: self.held.clone(),
                group_domains: Vec::new(),
                writes: WriteMode::Refuse,
                surfaces: *self.surfaces.lock().unwrap(),
                web: *self.web.lock().unwrap(),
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
            input: &serde_json::Value,
            _: bool,
        ) -> Result<bool, keeper_runtime_api::Unsettled> {
            Ok(input["node"] == "n-private" || input["path"] == "docs/private.md")
        }
        fn settled(
            &self,
            _: &keeper_runtime_api::Addressed,
            was: Option<&keeper_runtime_api::Settled>,
            _: std::time::Duration,
        ) -> Result<keeper_runtime_api::Settled, keeper_runtime_api::Unsettled> {
            if *self.behind.lock().unwrap() {
                return Err(keeper_runtime_api::Unsettled::Behind);
            }
            let mut out = keeper_runtime_api::Settled::nothing();
            if was.is_some() && *self.post_broken.lock().unwrap() {
                out.is_broken = true;
            }
            Ok(out)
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
            1_700_000_000_000
        }
        fn open_proposals(&self, _: u64) -> OpenProposals {
            OpenProposals::default()
        }
        fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
            Ok(())
        }
    }

    fn setup(
        surfaces: bool,
    ) -> (
        WireDispatcher,
        Arc<TestHost>,
        Arc<Mutex<Vec<WindowShowEvent>>>,
        WindowOpens,
    ) {
        let delivered = Arc::new(Mutex::new(Vec::<WindowShowEvent>::new()));
        let sink_buf = Arc::clone(&delivered);
        let opens = WindowOpens::new(Limits::default());
        let show = Arc::new(ShowHost::new(
            opens.clone(),
            Some(Arc::new(move |event: WindowShowEvent| {
                let sink_buf = Arc::clone(&sink_buf);
                Box::pin(async move {
                    sink_buf.lock().unwrap().push(event);
                    Ok(())
                })
            })),
        ));
        let local_slot = Arc::new(OnceLock::new());
        let (runtime, local) = Runtime::build(
            AppInfo {
                version: "0.0.0-test".to_owned(),
                build: "test".to_owned(),
                snapshot_digest: "0000".to_owned(),
                module_digests: std::collections::BTreeMap::new(),
                domains: Vec::new(),
                reserved_actions: Vec::new(),
            },
            vec![
                app_module(),
                Arc::new(FakeGraph),
                Arc::new(FakeFiles),
                Arc::new(WindowModule::show_only(Arc::clone(&local_slot), show)),
            ],
        )
        .expect("runtime builds");
        let _ = local_slot.set(local.downgrade());
        let host = Arc::new(TestHost::new(surfaces));
        let host_dyn: Arc<dyn WireHost> = host.clone();
        let wire = runtime.wire_dispatcher(host_dyn);
        (wire, host, delivered, opens)
    }

    fn alpha() -> Value {
        json!({ "server": "https://hq.example", "domain": "alpha" })
    }
    fn beta() -> Value {
        json!({ "server": "https://hq.example", "domain": "beta" })
    }

    #[tokio::test]
    async fn shows_node_path_search_and_cypher_and_returns_only_shown() {
        let (wire, _, delivered, _) = setup(true);

        let a = wire
            .call(
                Door::Mcp,
                "c1",
                WINDOW_SHOW,
                json!({ "target": alpha(), "node": "n-alpha" }),
            )
            .await
            .expect("node");
        assert_eq!(a, json!({ "status": "shown" }));

        let b = wire
            .call(
                Door::Cli,
                "c2",
                WINDOW_SHOW,
                json!({ "target": alpha(), "path": "docs/plan.md" }),
            )
            .await
            .expect("path");
        assert_eq!(b, json!({ "status": "shown" }));

        let c = wire
            .call(
                Door::Mcp,
                "c3",
                WINDOW_SHOW,
                json!({ "target": alpha(), "search": "/help :: <img onerror=1>" }),
            )
            .await
            .expect("search");
        assert_eq!(c, json!({ "status": "shown" }));

        let d = wire
            .call(
                Door::Mcp,
                "c4",
                WINDOW_SHOW,
                json!({ "target": alpha(), "cypher": "MATCH (n) RETURN n LIMIT 5" }),
            )
            .await
            .expect("cypher");
        assert_eq!(d, json!({ "status": "shown" }));

        let events = delivered.lock().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].by, WindowShowBy::Mcp);
        assert_eq!(
            events[0].target,
            WindowShowKind::Node {
                node: "n-alpha".to_owned()
            }
        );
        assert_eq!(events[1].by, WindowShowBy::Cli);
        assert_eq!(
            events[1].target,
            WindowShowKind::Path {
                path: "docs/plan.md".to_owned(),
                drive: Some("notes".to_owned()),
                folder: Some("docs".to_owned()),
                entry_id: Some("e-1".to_owned()),
            }
        );
        assert_eq!(
            events[2].target,
            WindowShowKind::Search {
                query: "/help :: <img onerror=1>".to_owned()
            }
        );
        assert_eq!(
            events[3].target,
            WindowShowKind::Cypher {
                query: "MATCH (n) RETURN n LIMIT 5".to_owned()
            }
        );
        // Shared WindowOpens burst is 3: first 3 bring forward, 4th waits quietly.
        assert!(events[0].bring_forward);
        assert!(events[1].bring_forward);
        assert!(events[2].bring_forward);
        assert!(!events[3].bring_forward);
    }

    /// What is marked private is refused in the same words whether the window could
    /// show it or not, and nothing is handed to the window.
    #[tokio::test]
    async fn what_is_private_is_not_shown() {
        let (wire, _, delivered, _) = setup(true);
        for (call, target) in [
            ("p1", json!({ "target": alpha(), "node": "n-private" })),
            (
                "p2",
                json!({ "target": alpha(), "path": "docs/private.md" }),
            ),
        ] {
            let refused = wire
                .call(Door::Mcp, call, WINDOW_SHOW, target)
                .await
                .expect_err("private");
            assert_eq!(refused.code, ErrorCode::Refused);
            assert_eq!(refused.reason, reason::PRIVATE);
        }
        assert!(delivered.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn out_of_reach_missing_and_cross_domain_answer_identical_not_found() {
        let (wire, _, delivered, _) = setup(true);

        let started = Instant::now();
        let out_of_reach = wire
            .call(
                Door::Mcp,
                "nf1",
                WINDOW_SHOW,
                json!({ "target": beta(), "node": "n-beta" }),
            )
            .await
            .expect_err("out of reach");
        assert!(
            started.elapsed() >= Duration::from_millis(12),
            "uniform timing floor"
        );

        let missing_node = wire
            .call(
                Door::Mcp,
                "nf2",
                WINDOW_SHOW,
                json!({ "target": alpha(), "node": "nope" }),
            )
            .await
            .expect_err("missing node");
        let cross_domain_node = wire
            .call(
                Door::Mcp,
                "nf3",
                WINDOW_SHOW,
                json!({ "target": alpha(), "node": "n-beta" }),
            )
            .await
            .expect_err("other domain node");
        let missing_path = wire
            .call(
                Door::Mcp,
                "nf4",
                WINDOW_SHOW,
                json!({ "target": alpha(), "path": "docs/nope.md" }),
            )
            .await
            .expect_err("missing path");
        let cross_domain_path = wire
            .call(
                Door::Mcp,
                "nf5",
                WINDOW_SHOW,
                json!({ "target": alpha(), "path": "beta.md" }),
            )
            .await
            .expect_err("other domain path");

        for err in [
            &missing_node,
            &cross_domain_node,
            &missing_path,
            &cross_domain_path,
        ] {
            assert_eq!(err, &out_of_reach);
            assert_eq!(err.code, ErrorCode::NotFound);
            assert_eq!(err.reason, reason::UNKNOWN_DOMAIN);
            assert_eq!(err.detail, reason::UNKNOWN_DOMAIN);
        }
        assert!(delivered.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn refuses_write_cypher_and_surfaces_off_and_web_door() {
        let (wire, host, delivered, _) = setup(true);

        for bad in [
            "CREATE (n:Note) RETURN n",
            "MATCH (n) DELETE n RETURN n",
            "MATCH (n) SET n.x = 1 RETURN n",
            "MERGE (n:Note) RETURN n",
            "NOT VALID CYPHER",
        ] {
            let err = wire
                .call(
                    Door::Mcp,
                    &format!("bad-{bad}"),
                    WINDOW_SHOW,
                    json!({ "target": alpha(), "cypher": bad }),
                )
                .await
                .expect_err(bad);
            assert_eq!(err.code, ErrorCode::InvalidArgument, "{bad}");
            assert_eq!(err.reason, "/cypher", "{bad}");
        }

        // Web door is refused even while wire.web and wire.surfaces are on.
        let web_err = wire
            .call(
                Door::Web,
                "w1",
                WINDOW_SHOW,
                json!({ "target": alpha(), "node": "n-alpha" }),
            )
            .await
            .expect_err("web refused");
        assert_eq!(web_err.code, ErrorCode::Refused);
        assert_eq!(web_err.reason, reason::SURFACES_REFUSED);

        // Switching wire.surfaces off refuses before delivery.
        *host.surfaces.lock().unwrap() = false;
        let off_err = wire
            .call(
                Door::Mcp,
                "off1",
                WINDOW_SHOW,
                json!({ "target": alpha(), "node": "n-alpha" }),
            )
            .await
            .expect_err("surfaces off");
        assert_eq!(off_err.code, ErrorCode::Refused);
        assert_eq!(off_err.reason, reason::SURFACES_REFUSED);

        assert!(delivered.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn shares_foreground_rate_bucket_with_open_window() {
        let (wire, _, delivered, opens) = setup(true);
        let now = Instant::now();
        // Spend all 3 open_window burst tokens first.
        assert!(opens.take(None, now));
        assert!(opens.take(None, now));
        assert!(opens.take(None, now));

        wire.call(
            Door::Mcp,
            "s1",
            WINDOW_SHOW,
            json!({ "target": alpha(), "node": "n-alpha" }),
        )
        .await
        .expect("delivered quietly");
        let events = delivered.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert!(
            !events[0].bring_forward,
            "shared WindowOpens budget suppresses bringing keeper forward"
        );
    }

    #[tokio::test]
    async fn behind_and_post_broken_refuse_and_subcalls_run_as_wire_caller() {
        let (wire, host, delivered, _) = setup(true);
        let wire = wire.with_patience(Duration::from_millis(20));

        // While behind, window.show refuses with still_fetching and delivers nothing.
        *host.behind.lock().unwrap() = true;
        let err = wire
            .call(
                Door::Mcp,
                "b1",
                WINDOW_SHOW,
                json!({ "target": alpha(), "node": "n-alpha" }),
            )
            .await
            .expect_err("behind refuses");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.reason, reason::STILL_FETCHING);
        assert!(delivered.lock().unwrap().is_empty());

        // When post-read settlement reports is_broken, window.show refuses with still_fetching.
        *host.behind.lock().unwrap() = false;
        *host.post_broken.lock().unwrap() = true;
        let err = wire
            .call(
                Door::Mcp,
                "b2",
                WINDOW_SHOW,
                json!({ "target": alpha(), "path": "docs/plan.md" }),
            )
            .await
            .expect_err("post broken refuses");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.reason, reason::STILL_FETCHING);

        // Verify ShowHost relays internal reads as Caller::Wire and propagates still_fetching
        // from files.ls in verify_path instead of turning it into not_found.
        struct CheckingFiles {
            saw_wire: Arc<Mutex<Vec<keeper_runtime_api::Caller>>>,
            fail_ls_behind: Arc<Mutex<bool>>,
        }
        impl Module for CheckingFiles {
            fn manifest(&self) -> Manifest {
                Manifest {
                    id: "files",
                    requires: &[],
                    operations: FILES_OPS,
                    contributions: &FAKE_FILES_CONTRIBUTIONS,
                }
            }
            fn bind(&self, bindings: &mut Bindings) {
                let saw = Arc::clone(&self.saw_wire);
                bindings.read("files.drives", move |ctx: CallContext<Read>, _: Value| {
                    let saw = Arc::clone(&saw);
                    async move {
                        saw.lock().unwrap().push(ctx.caller().clone());
                        Ok(json!({ "drives": [{ "name": "notes" }] }))
                    }
                });
                let saw = Arc::clone(&self.saw_wire);
                let fail_behind = Arc::clone(&self.fail_ls_behind);
                bindings.read("files.ls", move |ctx: CallContext<Read>, _: Value| {
                    let saw = Arc::clone(&saw);
                    let fail_behind = Arc::clone(&fail_behind);
                    async move {
                        saw.lock().unwrap().push(ctx.caller().clone());
                        if *fail_behind.lock().unwrap() {
                            return Err(OpError::new(
                                ErrorCode::Unavailable,
                                reason::STILL_FETCHING,
                                "still fetching",
                            ));
                        }
                        Ok(json!({
                            "folder": { "id": "f-docs", "name": "docs" },
                            "entries": [{ "id": "e-1", "name": "plan.md" }]
                        }))
                    }
                });
            }
        }

        let saw_wire = Arc::new(Mutex::new(Vec::new()));
        let fail_ls_behind = Arc::new(Mutex::new(true));
        let opens = WindowOpens::new(Limits::default());
        let show = Arc::new(ShowHost::new(
            opens,
            Some(Arc::new(|_| Box::pin(async { Ok(()) }))),
        ));
        let local_slot = Arc::new(OnceLock::new());
        let (rt, local) = Runtime::build(
            AppInfo {
                version: "0.0.0-test".to_owned(),
                build: "test".to_owned(),
                snapshot_digest: "0000".to_owned(),
                module_digests: std::collections::BTreeMap::new(),
                domains: Vec::new(),
                reserved_actions: Vec::new(),
            },
            vec![
                app_module(),
                Arc::new(FakeGraph),
                Arc::new(CheckingFiles {
                    saw_wire: Arc::clone(&saw_wire),
                    fail_ls_behind: Arc::clone(&fail_ls_behind),
                }),
                Arc::new(WindowModule::show_only(Arc::clone(&local_slot), show)),
            ],
        )
        .expect("runtime");
        let _ = local_slot.set(local.downgrade());
        let wire2 = rt.wire_dispatcher(Arc::new(TestHost::new(true)));
        let err = wire2
            .call(
                Door::Mcp,
                "b3",
                WINDOW_SHOW,
                json!({ "target": alpha(), "path": "docs/plan.md" }),
            )
            .await
            .expect_err("files.ls still_fetching must propagate");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.reason, reason::STILL_FETCHING);
        let callers = saw_wire.lock().unwrap();
        assert_eq!(callers.len(), 2);
        assert!(callers
            .iter()
            .all(|c| *c == keeper_runtime_api::Caller::Wire { door: Door::Mcp }));
    }
}
