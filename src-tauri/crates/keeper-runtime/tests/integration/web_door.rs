//! The browser door at the dispatcher (KD/AD-6, KD/AD-10; story E04 S1,
//! E04-REQ-01, E04-REQ-06, E04-REQ-08): `wire.web` shuts the door before
//! anything is looked up, the door's writes are capped at `propose`, it
//! never draws an agent surface, and a Web stream ends once the switch goes
//! off.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::present_common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use keeper_runtime::{parse_policy, reason, AppInfo, Runtime};
use keeper_runtime_api::{
    Bindings, Contributions, DomainRef, Door, EdgeFacts, Effect, ErrorCode, Facts, Kind, Listener,
    Manifest, Module, OpError, OpenProposals, OperationSpec, ProposalForm, ProposalMade, Reply,
    Scope, WireHost, WirePolicy, WriteMode,
};
use serde_json::{json, Value};

use present_common::{fixture, surface, wire, Host, A2UI_OPS};

/// E04-REQ-02: `wire.web` reads on only from exactly `on`, and only where
/// keeper itself listens.
#[test]
fn the_web_switch_reads_on_only_from_exactly_on_on_keepers_listener() {
    for listener in [Listener::App, Listener::Daemon, Listener::Serve] {
        for (raw, on) in [
            (None, false),
            (Some("off"), false),
            (Some("ON"), false),
            (Some(" on"), false),
            (Some("on "), false),
            (Some("1"), false),
            (Some(""), false),
            (Some("on"), true),
        ] {
            let policy = parse_policy(listener, None, None, None, None, raw);
            assert_eq!(
                policy.web,
                on && listener != Listener::Serve,
                "{listener:?} {raw:?}"
            );
            assert!(!policy.surfaces);
        }
    }
    assert!(!WirePolicy::closed(Listener::App).web);
    assert!(!WirePolicy::closed(Listener::Daemon).web);
}

/// E04-REQ-06, Decision (b): with the switch off every Web call is `REFUSED`
/// `web_off` — a read, a `decide`, an unknown id alike — and no handler
/// runs; the Cli and Mcp doors are untouched.
#[tokio::test]
async fn a_shut_web_door_refuses_every_call_alike() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Apply, true);
    let wire = wire(&fixture, &host);
    assert_eq!(
        wire.door_open(Door::Web).expect_err("shut").reason,
        reason::WEB_OFF
    );
    assert!(wire.door_open(Door::Cli).is_ok());
    assert!(wire.door_open(Door::Mcp).is_ok());
    let mut errors = Vec::new();
    for id in [
        "app.version",
        "a2ui.state_get",
        "a2ui.surface_upsert",
        "a2ui.action_emit",
        "nope.nope",
    ] {
        let error = wire
            .call(Door::Web, "c", id, surface("orders"))
            .await
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::Refused, "{id}");
        assert_eq!(error.reason, reason::WEB_OFF, "{id}");
        errors.push(error);
    }
    assert!(errors.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 0);
    wire.call(Door::Mcp, "m", "app.version", json!({}))
        .await
        .expect("the Mcp door answers");

    host.set_web(true);
    assert!(wire.door_open(Door::Web).is_ok());
    wire.call(Door::Web, "w", "app.version", json!({}))
        .await
        .expect("the Web door answers once on");
}

/// E04-REQ-01, INV-3: on, `decide` is `NOT_FOUND` with the bytes of an
/// unknown id, and every `a2ui.*` operation — a `present` call even with
/// `wire.surfaces` on (Decision (a)), and a read — is refused
/// `surfaces_refused` on Web only; `describe` through Web lists none.
#[tokio::test]
async fn the_open_web_door_draws_no_surface_and_reaches_no_decision() {
    let fixture = fixture();
    let host = Host::new(Listener::Daemon, WriteMode::Apply, true);
    host.set_web(true);
    let wire = wire(&fixture, &host);
    let decide = wire
        .call(Door::Web, "d", "a2ui.action_emit", surface("orders"))
        .await
        .expect_err("no decide");
    let unknown = wire
        .call(Door::Web, "u", "nope.nope", surface("orders"))
        .await
        .expect_err("unknown");
    assert_eq!(decide.code, ErrorCode::NotFound);
    assert_eq!(decide, unknown);
    for (n, id) in A2UI_OPS[..4].iter().map(|s| s.id).enumerate() {
        let error = wire
            .call(Door::Web, &format!("p{n}"), id, surface("orders"))
            .await
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::Refused, "{id}");
        assert_eq!(error.reason, reason::SURFACES_REFUSED, "{id}");
    }
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 0);
    let spec = wire.reachable("a2ui.surface_upsert").expect("reachable");
    assert_eq!(wire.write_as(Door::Web, spec), Some("refused"));
    assert_eq!(wire.write_as(Door::Mcp, spec), Some("change"));
    wire.call(Door::Mcp, "m", "a2ui.surface_upsert", surface("orders"))
        .await
        .expect("the Mcp door draws under the switch");
    assert!(!keeper_runtime::WireDispatcher::door_reaches(
        Door::Web,
        "a2ui.state_get"
    ));
    assert!(keeper_runtime::WireDispatcher::door_reaches(
        Door::Mcp,
        "a2ui.state_get"
    ));
    // The read answers through another door, and a non-a2ui read through Web.
    wire.call(Door::Mcp, "r", "a2ui.state_get", surface("orders"))
        .await
        .expect("a read answers on Mcp");
    wire.call(Door::Web, "v", "app.version", json!({}))
        .await
        .expect("app.version answers on Web");
}

/// `keeper-cli serve` has no browser door: a policy that says `web` there
/// is still shut.
#[tokio::test]
async fn serve_has_no_web_door() {
    let fixture = fixture();
    let host = Host::new(Listener::Serve, WriteMode::Apply, false);
    host.set_web(true);
    let wire = wire(&fixture, &host);
    let error = wire
        .call(Door::Web, "c", "app.version", json!({}))
        .await
        .expect_err("refused");
    assert_eq!(error.reason, reason::WEB_OFF);
}

fn schema() -> schemars::Schema {
    schemars::json_schema!({"type": "object"})
}

const fn spec(
    id: &'static str,
    kind: Kind,
    effect: Effect,
    proposal: ProposalForm,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "fixture",
        scope: Scope::App,
        private: keeper_runtime_api::Private::CarriesNone,
        proposal,
        input: schema,
        output: schema,
        concise: &[],
        page: None,
        cli: keeper_runtime_api::CliHint {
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

static TICK_OPS: &[OperationSpec] = &[
    spec(
        "tick.follow",
        Kind::Stream,
        Effect::Read,
        ProposalForm::None,
    ),
    spec(
        "tick.plain",
        Kind::Command,
        Effect::Write,
        ProposalForm::None,
    ),
    spec(
        "tick.propose",
        Kind::Command,
        Effect::Write,
        ProposalForm::Itself,
    ),
];

/// A stream that never yields: only the dispatcher's recheck ends it.
struct Pending;

impl futures_core::Stream for Pending {
    type Item = Reply;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Reply>> {
        std::task::Poll::Pending
    }
}

struct Tick;

impl Module for Tick {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "tick",
            requires: &[],
            operations: TICK_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        b.stream("tick.follow", |_, _: Value| Box::pin(Pending));
        b.write("tick.plain", |_, input: Value| async move { Ok(input) });
        b.write("tick.propose", |_, input: Value| async move { Ok(input) });
    }
}

static AGENT_OPS: &[OperationSpec] = &[spec(
    "a2ui.state_watch",
    Kind::Stream,
    Effect::Read,
    ProposalForm::None,
)];

/// An `a2ui` module with one stream: the browser door reaches none of it.
struct AgentStream;

impl Module for AgentStream {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "a2ui",
            requires: &[],
            operations: AGENT_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        b.stream("a2ui.state_watch", |_, _: Value| Box::pin(Pending));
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

/// `keeperd`'s listener with `wire.writes = apply` and a switchable
/// `wire.web`.
struct Switch(AtomicBool);

impl WireHost for Switch {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            writes: WriteMode::Apply,
            web: self.0.load(Ordering::SeqCst),
            ..WirePolicy::closed(Listener::Daemon)
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        Vec::new()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Err("none".into())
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

fn ticking(on: bool) -> (keeper_runtime::WireDispatcher, Arc<Switch>) {
    let info = AppInfo {
        version: "0".into(),
        build: "test".into(),
        snapshot_digest: "d".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (runtime, _) = Runtime::build(
        info,
        vec![
            keeper_runtime::app_module(),
            Arc::new(Tick),
            Arc::new(AgentStream),
        ],
    )
    .expect("starts");
    let host = Arc::new(Switch(AtomicBool::new(on)));
    (runtime.wire_dispatcher(Arc::clone(&host) as _), host)
}

/// E04-REQ-01: under `apply`, a Web write lands as a proposal at most — a
/// write with no proposal form is refused, a proposal is one — as on the
/// Mcp door; the Cli door applies.
#[tokio::test]
async fn web_writes_are_capped_at_propose() {
    let (wire, _) = ticking(true);
    let plain = wire.reachable("tick.plain").expect("reachable");
    let propose = wire.reachable("tick.propose").expect("reachable");
    for door in [Door::Mcp, Door::Web] {
        assert_eq!(wire.write_as(door, plain), Some("refused"), "{door:?}");
        assert_eq!(wire.write_as(door, propose), Some("proposal"), "{door:?}");
        let error = wire
            .call(door, "c", "tick.plain", json!({}))
            .await
            .expect_err("no proposal form");
        assert_eq!(error.reason, reason::NO_PROPOSAL_FORM, "{door:?}");
    }
    assert_eq!(wire.write_as(Door::Cli, plain), Some("change"));
}

/// E04-REQ-06: a Web stream opened with the switch on ends `REFUSED`
/// `web_off` at its next recheck once the switch goes off; a shut door
/// refuses the stream outright.
#[tokio::test]
async fn a_web_stream_ends_when_the_switch_goes_off() {
    let (wire, host) = ticking(true);
    let mut stream = wire.watch(Door::Web, "tick.follow", json!({}));
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(600),
        std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await;
    assert!(waited.is_err(), "the stream runs while the switch is on");
    host.0.store(false, Ordering::SeqCst);
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("ended within the recheck")
    .expect("one answer");
    let error = ended.expect_err("refused");
    assert_eq!(error.code, ErrorCode::Refused);
    assert_eq!(error.reason, reason::WEB_OFF);

    let mut shut = wire.watch(Door::Web, "tick.follow", json!({}));
    let first = std::future::poll_fn(|cx| shut.as_mut().poll_next(cx))
        .await
        .expect("one answer");
    assert_eq!(first.expect_err("refused").reason, reason::WEB_OFF);
    // The Mcp door's stream is not the switch's.
    let mut mcp = wire.watch(Door::Mcp, "tick.follow", json!({}));
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(400),
        std::future::poll_fn(|cx| mcp.as_mut().poll_next(cx)),
    )
    .await;
    assert!(waited.is_err(), "the Mcp stream runs on");
}

/// KD/AD-6: an `a2ui.*` stream through the browser door is refused
/// `surfaces_refused` at once; through the Mcp door it runs.
#[tokio::test]
async fn the_web_door_watches_no_agent_surface() {
    let (wire, _) = ticking(true);
    let mut web = wire.watch(Door::Web, "a2ui.state_watch", json!({}));
    let first = std::future::poll_fn(|cx| web.as_mut().poll_next(cx))
        .await
        .expect("one answer");
    let error = first.expect_err("refused");
    assert_eq!(error.code, ErrorCode::Refused);
    assert_eq!(error.reason, reason::SURFACES_REFUSED);
    let mut mcp = wire.watch(Door::Mcp, "a2ui.state_watch", json!({}));
    let waited = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        std::future::poll_fn(|cx| mcp.as_mut().poll_next(cx)),
    )
    .await;
    assert!(waited.is_err(), "the Mcp stream runs");
}

/// CV/AD-7 (C3-REQ-07): `window.show` is never reachable through the Web door,
/// even when both `wire.web` and `wire.surfaces` are on.
#[test]
fn the_web_door_never_reaches_window_show() {
    assert!(!keeper_runtime::WireDispatcher::door_reaches(
        Door::Web,
        keeper_runtime::WINDOW_SHOW_OP
    ));
    assert!(keeper_runtime::WireDispatcher::door_reaches(
        Door::Mcp,
        keeper_runtime::WINDOW_SHOW_OP
    ));
    assert!(keeper_runtime::WireDispatcher::door_reaches(
        Door::Cli,
        keeper_runtime::WINDOW_SHOW_OP
    ));
}
