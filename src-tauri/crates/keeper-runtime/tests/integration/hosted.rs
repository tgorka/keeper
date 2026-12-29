//! The hosted step (KD/AD-5, story E02 S2; E02-REQ-07): a module hosted in
//! keeper's window while no window is attached answers `UNAVAILABLE`
//! (`window_closed`) after the dispatcher's own steps and before reach, and
//! `Listener::Daemon` takes the app's column of the policy.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use keeper_runtime::{parse_policy, reason, AppInfo, ClosedHost, Runtime};
use keeper_runtime_api::{
    Bindings, CliHint, Contributions, DomainRef, Door, EdgeFacts, Effect, ErrorCode, Facts, Hosted,
    Kind, Listener, Manifest, Module, OpError, OpenProposals, OperationSpec, ProposalForm,
    ProposalMade, Scope, WireHost, WirePolicy, WriteMode,
};
use serde_json::{json, Value};

fn schema() -> schemars::Schema {
    schemars::json_schema!({"type": "object", "properties": {"target": {}, "forbidden": {}}})
}

const fn spec(id: &'static str, kind: Kind, effect: Effect, scope: Scope) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "fixture",
        scope,
        private: keeper_runtime_api::Private::CarriesNone,
        proposal: ProposalForm::None,
        input: schema,
        output: schema,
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

static OPERATIONS: &[OperationSpec] = &[
    OperationSpec {
        wire_forbid: &["/forbidden"],
        ..spec(
            "shell.list",
            Kind::Query,
            Effect::Read,
            Scope::Domain("/target"),
        )
    },
    spec(
        "shell.change",
        Kind::Command,
        Effect::Write,
        Scope::Domain("/target"),
    ),
    spec("shell.follow", Kind::Stream, Effect::Read, Scope::App),
    spec("shell.decide", Kind::Command, Effect::Decide, Scope::App),
    spec("shell.secret", Kind::Query, Effect::Secret, Scope::App),
];

/// A module whose handlers run in keeper's window: `attached` says whether
/// that window is.
struct InWindow {
    attached: Arc<AtomicBool>,
    ran: Arc<AtomicUsize>,
}

impl Module for InWindow {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "shell",
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        let ran = Arc::clone(&self.ran);
        b.read("shell.list", move |_, input: Value| {
            ran.fetch_add(1, Ordering::SeqCst);
            async move { Ok(input) }
        });
        let ran = Arc::clone(&self.ran);
        b.write("shell.change", move |_, input: Value| {
            ran.fetch_add(1, Ordering::SeqCst);
            async move { Ok(input) }
        });
        b.stream("shell.follow", |_, _: Value| {
            keeper_runtime_api::stream_error(OpError::new(ErrorCode::Internal, "x", "x"))
        });
        b.decide("shell.decide", |_, input: Value| async move { Ok(input) });
        b.secret("shell.secret", |_, input: Value| async move { Ok(input) });
    }

    fn hosted(&self) -> Hosted {
        Hosted::Shell {
            attached: self.attached.load(Ordering::SeqCst),
        }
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

/// `keeperd` with no domain held (no shell reports one), `writes` set.
struct Daemon(WriteMode);

impl WireHost for Daemon {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            writes: self.0,
            domains: vec![DomainRef::new("https://hq.example", "mine")],
            ..WirePolicy::closed(Listener::Daemon)
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        Vec::new()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Err("no shell".into())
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
        1
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        Ok(())
    }
}

fn info() -> AppInfo {
    AppInfo {
        version: "0".into(),
        build: "test".into(),
        snapshot_digest: "d".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

fn composed(host: Arc<dyn WireHost>) -> (keeper_runtime::WireDispatcher, Arc<InWindow>) {
    let module = Arc::new(InWindow {
        attached: Arc::new(AtomicBool::new(false)),
        ran: Arc::new(AtomicUsize::new(0)),
    });
    let (runtime, _) = Runtime::build(
        info(),
        vec![keeper_runtime::app_module(), Arc::clone(&module) as _],
    )
    .unwrap();
    (runtime.wire_dispatcher(host), module)
}

fn target() -> Value {
    json!({"target": {"server": "https://hq.example", "domain": "mine"}})
}

/// E02-REQ-07: with no window, a domain-scoped read answers
/// `window_closed`, not reach's `NOT_FOUND`; once attached, every step runs
/// as before (here reach refuses the domain no shell reports).
#[tokio::test]
async fn a_detached_shell_module_answers_window_closed_before_reach() {
    let (wire, module) = composed(Arc::new(Daemon(WriteMode::Apply)));
    assert_eq!(wire.hosted("shell.list"), Hosted::Shell { attached: false });
    assert_eq!(wire.hosted("app.health"), Hosted::Here);
    for door in [Door::Cli, Door::Mcp] {
        let error = wire
            .call(door, "c1", "shell.list", target())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(error.reason, reason::WINDOW_CLOSED);
    }
    assert_eq!(module.ran.load(Ordering::SeqCst), 0);

    module.attached.store(true, Ordering::SeqCst);
    let error = wire
        .call(Door::Cli, "c2", "shell.list", target())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.reason, reason::UNKNOWN_DOMAIN);
}

/// The steps before the hosted one still answer first: `decide` and
/// `secret` are `NOT_FOUND`, a forbidden field is `INVALID_ARGUMENT`, a
/// write under `refuse` is `writes_refused`, a non-object input is invalid.
#[tokio::test]
async fn the_steps_before_the_hosted_one_answer_first() {
    let (wire, module) = composed(Arc::new(Daemon(WriteMode::Refuse)));
    for id in ["shell.decide", "shell.secret"] {
        let error = wire.call(Door::Cli, "c1", id, json!({})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{id}");
        assert_eq!(error.reason, reason::UNKNOWN_OPERATION, "{id}");
    }
    let mut forbidden = target();
    forbidden["forbidden"] = json!(1);
    let error = wire
        .call(Door::Cli, "c2", "shell.list", forbidden)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    let error = wire
        .call(Door::Cli, "c3", "shell.change", target())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Refused);
    assert_eq!(error.reason, reason::WRITES_REFUSED);
    let error = wire
        .call(Door::Cli, "c4", "shell.list", json!([]))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(module.ran.load(Ordering::SeqCst), 0);
}

/// A stream of a detached module ends at once with `window_closed`.
#[tokio::test]
async fn a_detached_stream_ends_window_closed() {
    let (wire, _) = composed(Arc::new(ClosedHost(Listener::Daemon)));
    let mut stream = wire.watch(Door::Cli, "shell.follow", json!({}));
    let first = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx))
        .await
        .expect("one answer");
    let error = first.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert_eq!(error.reason, reason::WINDOW_CLOSED);
}

/// `Listener::Daemon` is the app's column: `wire.surfaces` reads on, a
/// `propose` mode is kept, and the MCP door is capped at `propose`.
#[tokio::test]
async fn the_daemon_listener_takes_the_apps_policy() {
    for listener in [Listener::App, Listener::Daemon] {
        let policy = parse_policy(
            listener,
            None,
            None,
            Some("propose"),
            Some("on"),
            Some("on"),
        );
        assert_eq!(policy.writes, WriteMode::Propose);
        assert!(policy.surfaces);
        assert!(policy.web);
    }
    let serve = parse_policy(
        Listener::Serve,
        None,
        None,
        Some("propose"),
        Some("on"),
        Some("on"),
    );
    assert_eq!(serve.writes, WriteMode::Refuse);
    assert!(!serve.surfaces);
    assert!(!serve.web);

    let (wire, _) = composed(Arc::new(Daemon(WriteMode::Apply)));
    let spec = wire.reachable("shell.change").expect("reachable");
    assert_eq!(wire.write_as(Door::Cli, spec), Some("change"));
    assert_eq!(wire.write_as(Door::Mcp, spec), Some("refused"));
}
