//! 123.4's harness (T10, T4): the real `WireDispatcher` over a recording
//! fixture module, behind a real socket, with a host whose policy, domains,
//! eligibility, clock and open-proposal count a test sets.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use keeper_app_api::DomainVm;
use keeper_runtime::{app_module, AppInfo, Runtime};
use keeper_runtime_api::{
    Bindings, CliHint, Contributions, DomainRef, Door, EdgeFacts, Effect, ErrorCode, Facts, Fixed,
    Gate, Kind, Listener, Manifest, Module, OpError, OpenProposals, OperationSpec, ProposalForm,
    ProposalMade, Scope, WireHost, WirePolicy, WriteMode,
};
use keeper_wire::{Hooks, Server};
use keeper_wire_api::DataLock;
use serde_json::{json, Value};

use super::{data_dir, limits, Gate as OpenGate, Raw};

/// The server part of every fixture domain.
pub const SERVER: &str = "https://hq.example";
/// A second paired server holding a domain of the same name (SR-7).
pub const OTHER_SERVER: &str = "https://other.example";
/// Listed, held and eligible.
pub const LISTED: &str = "mine";
/// Held and eligible, never listed.
pub const UNLISTED: &str = "held";
/// Listed and held, but no longer eligible (a second person joined).
pub const INELIGIBLE: &str = "joined";
/// Listed, never held.
pub const UNHELD: &str = "gone";
/// No domain at all.
pub const NOWHERE: &str = "nowhere";
/// The device's person.
pub const ACTOR: &str = "ana";
/// `fx.propose`'s fixed expiry.
pub const TTL_MS: u64 = 1_000;

/// `{"server", "domain"}`.
#[must_use]
pub fn target(server: &str, domain: &str) -> Value {
    json!({"server": server, "domain": domain})
}

/// Every fixture input's schema: an object naming each pointer a wire rule
/// reads, so the start check finds them (MA/AD-1).
fn schema() -> schemars::Schema {
    schemars::json_schema!({"type": "object", "properties": {
        "target": {}, "forbidden": {}, "gate": {}, "change": {}, "reviewers": {},
        "base_revision": {}, "expires_at_ms": {}, "proposal_id": {}, "note": {}, "a": {}, "n": {}
    }})
}

/// The fixture gate: `/gate` (or `/change/gate`) = `"refuse"` refuses,
/// `"propose_only"` makes the call a proposal, anything else passes.
fn fx_gate(input: &Value, _: &dyn Facts) -> Gate {
    let gate = input
        .pointer("/gate")
        .or_else(|| input.pointer("/change/gate"))
        .and_then(Value::as_str);
    match gate {
        Some("refuse") => Gate::Refuse("verify_assertion".into()),
        Some("propose_only") => Gate::ProposeOnly("gated_kind:Guidance".into()),
        _ => Gate::Pass,
    }
}

/// `fx.write` → `fx.propose`'s input: `{"target", "change": <the rest>}`.
fn fx_to_proposal(input: &Value) -> Result<Value, OpError> {
    let mut change = input.as_object().cloned().unwrap_or_default();
    let target = change.remove("target").unwrap_or(Value::Null);
    Ok(json!({"target": target, "change": change}))
}

const fn spec(
    id: &'static str,
    kind: Kind,
    effect: Effect,
    scope: Scope,
    proposal: ProposalForm,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "fixture",
        scope,
        private: keeper_runtime_api::Private::CarriesNone,
        proposal,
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

const DOMAIN: Scope = Scope::Domain("/target");

/// Every class, every proposal form, every `Fixed` kind, a forbidden
/// pointer, a `Refuse` and a `ProposeOnly` gate (T10).
pub static OPERATIONS: &[OperationSpec] = &[
    spec(
        "fx.app",
        Kind::Query,
        Effect::Read,
        Scope::App,
        ProposalForm::None,
    ),
    spec(
        "fx.read",
        Kind::Query,
        Effect::Read,
        DOMAIN,
        ProposalForm::None,
    ),
    OperationSpec {
        wire_forbid: &["/forbidden"],
        to_proposal: Some(fx_to_proposal),
        wire_gate: Some(fx_gate),
        ..spec(
            "fx.write",
            Kind::Command,
            Effect::Write,
            DOMAIN,
            ProposalForm::Via("fx.propose"),
        )
    },
    OperationSpec {
        wire_forbid: &[
            "/reviewers",
            "/base_revision",
            "/expires_at_ms",
            "/proposal_id",
        ],
        wire_fix: &[
            ("/reviewers", Fixed::DeviceActor),
            ("/base_revision", Fixed::Null),
            ("/expires_at_ms", Fixed::ExpiresIn(TTL_MS)),
            ("/proposal_id", Fixed::FreshUlid),
        ],
        wire_gate: Some(fx_gate),
        ..spec(
            "fx.propose",
            Kind::Command,
            Effect::Write,
            DOMAIN,
            ProposalForm::Itself,
        )
    },
    spec(
        "fx.plain",
        Kind::Command,
        Effect::Write,
        DOMAIN,
        ProposalForm::None,
    ),
    spec(
        "fx.slow",
        Kind::Command,
        Effect::Write,
        Scope::App,
        ProposalForm::None,
    ),
    spec(
        "fx.decide",
        Kind::Command,
        Effect::Decide,
        DOMAIN,
        ProposalForm::None,
    ),
    spec(
        "fx.secret",
        Kind::Query,
        Effect::Secret,
        Scope::App,
        ProposalForm::None,
    ),
];

/// What the fixture module ran: `(operation, input)` in order.
#[derive(Default)]
pub struct Recorder {
    pub ran: Mutex<Vec<(String, Value)>>,
    /// `fx.slow` waits on this gate, once it has counted itself.
    pub slow_gate: OpenGate,
    pub slow_runs: AtomicUsize,
    /// While set, `fx.write`, `fx.propose` and `fx.plain` count themselves
    /// in `entered` and wait on `hold`: a handler in flight, as keeper-hq's
    /// round trip keeps it.
    pub holding: AtomicBool,
    pub hold: OpenGate,
    pub entered: AtomicUsize,
}

impl Recorder {
    #[must_use]
    pub fn ran(&self) -> Vec<(String, Value)> {
        self.ran.lock().unwrap().clone()
    }
    #[must_use]
    pub fn count(&self, operation: &str) -> usize {
        self.ran().iter().filter(|(id, _)| id == operation).count()
    }
}

struct FixtureModule(Arc<Recorder>);

impl Module for FixtureModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "fx",
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        fn answer(rec: &Recorder, id: &str, input: Value) -> Result<Value, OpError> {
            rec.ran.lock().unwrap().push((id.to_owned(), input.clone()));
            if id == "fx.propose" {
                if input.pointer("/change/fail") == Some(&Value::Bool(true)) {
                    return Err(OpError::new(ErrorCode::Unavailable, "fx", "keeper-hq away"));
                }
                return Ok(
                    json!({"ok": true, "outcome": {"outcome": "proposed", "detail": {
                    "proposal_id": "p", "proposal_revision": "1",
                    "proposal_digest": "d"}}}),
                );
            }
            Ok(json!({"ran": id, "input": input}))
        }
        for id in ["fx.app", "fx.read"] {
            let rec = Arc::clone(&self.0);
            b.read(id, move |_ctx, input: Value| {
                let rec = Arc::clone(&rec);
                async move { answer(&rec, id, input) }
            });
        }
        for id in ["fx.write", "fx.propose", "fx.plain"] {
            let rec = Arc::clone(&self.0);
            b.write(id, move |_ctx, input: Value| {
                let rec = Arc::clone(&rec);
                async move {
                    if rec.holding.load(Ordering::SeqCst) {
                        rec.entered.fetch_add(1, Ordering::SeqCst);
                        rec.hold.wait().await;
                    }
                    answer(&rec, id, input)
                }
            });
        }
        let rec = Arc::clone(&self.0);
        b.write("fx.slow", move |_ctx, input: Value| {
            let rec = Arc::clone(&rec);
            async move {
                rec.slow_runs.fetch_add(1, Ordering::SeqCst);
                rec.slow_gate.wait().await;
                answer(&rec, "fx.slow", input)
            }
        });
        let rec = Arc::clone(&self.0);
        b.decide("fx.decide", move |_ctx, input: Value| {
            let rec = Arc::clone(&rec);
            async move { answer(&rec, "fx.decide", input) }
        });
        let rec = Arc::clone(&self.0);
        b.secret("fx.secret", move |_ctx, input: Value| {
            let rec = Arc::clone(&rec);
            async move { answer(&rec, "fx.secret", input) }
        });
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

/// A proposal the host recorded: requested operation, domain, door, gated,
/// expiry.
pub type Recorded = (String, DomainRef, Door, bool, Option<u64>);

/// A host a test steers.
pub struct TestHost {
    pub policy: Mutex<WirePolicy>,
    pub held: Vec<DomainRef>,
    /// Held domains that no longer pass the eligibility rule.
    pub ineligible: Mutex<BTreeSet<DomainRef>>,
    /// Held domains that are a group's: never the person's own.
    pub groups: Mutex<BTreeSet<DomainRef>>,
    /// How many times the eligibility rule was asked.
    pub eligible_calls: AtomicUsize,
    pub clock: AtomicU64,
    /// What is open besides what this host recorded, as a test sets it.
    pub open: Mutex<OpenProposals>,
    pub proposals: Mutex<Vec<Recorded>>,
    /// While set, a recorded proposal counts as open until its expiry, as
    /// the device-local record makes it: `open_proposals(now)` adds one, and
    /// its change's bytes, for each one whose expiry is after `now`.
    pub records_open: AtomicBool,
    /// The recorded proposals that count as open: `(expires_at_ms, bytes)`.
    pub recorded_open: Mutex<Vec<(Option<u64>, u64)>>,
}

impl TestHost {
    /// Listener `listener`, writes `writes`: `LISTED`, `INELIGIBLE` and
    /// `UNHELD` listed on `SERVER`; `LISTED`, `UNLISTED` and `INELIGIBLE`
    /// held there, and `LISTED` held on `OTHER_SERVER` too, unlisted.
    #[must_use]
    pub fn new(listener: Listener, writes: WriteMode) -> Arc<Self> {
        let on = |d: &str| DomainRef::new(SERVER, d);
        Arc::new(Self {
            policy: Mutex::new(WirePolicy {
                listener,
                domains: vec![on(LISTED), on(INELIGIBLE), on(UNHELD)],
                group_domains: Vec::new(),
                writes,
                surfaces: false,
                // The matrix's browser door is open (E04 S1); a test shuts
                // it with `set_web`.
                web: true,
            }),
            held: vec![
                on(LISTED),
                on(UNLISTED),
                on(INELIGIBLE),
                DomainRef::new(OTHER_SERVER, LISTED),
            ],
            ineligible: Mutex::new([on(INELIGIBLE)].into_iter().collect()),
            groups: Mutex::default(),
            eligible_calls: AtomicUsize::new(0),
            clock: AtomicU64::new(1_000_000),
            open: Mutex::new(OpenProposals::default()),
            proposals: Mutex::new(Vec::new()),
            records_open: AtomicBool::new(false),
            recorded_open: Mutex::new(Vec::new()),
        })
    }

    pub fn set_writes(&self, writes: WriteMode) {
        self.policy.lock().unwrap().writes = writes;
    }

    pub fn set_web(&self, on: bool) {
        self.policy.lock().unwrap().web = on;
    }

    pub fn set_listed(&self, domains: Vec<DomainRef>) {
        self.policy.lock().unwrap().domains = domains;
    }

    pub fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

impl WireHost for TestHost {
    fn policy(&self) -> WirePolicy {
        self.policy.lock().unwrap().clone()
    }
    fn held(&self) -> Vec<DomainRef> {
        self.held.clone()
    }
    fn eligible(&self, domain: &DomainRef) -> Result<(), String> {
        self.eligible_calls.fetch_add(1, Ordering::SeqCst);
        if self.ineligible.lock().unwrap().contains(domain)
            || self.groups.lock().unwrap().contains(domain)
        {
            Err("another person is a member of this domain".into())
        } else {
            Ok(())
        }
    }
    fn group_eligible(&self, domain: &DomainRef) -> Result<(), String> {
        if self.groups.lock().unwrap().contains(domain) {
            Ok(())
        } else {
            Err("not a group's".into())
        }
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
    fn actor(&self, domain: &DomainRef) -> Option<String> {
        self.held.contains(domain).then(|| ACTOR.to_owned())
    }
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn open_proposals(&self, now_ms: u64) -> OpenProposals {
        let mut open = *self.open.lock().unwrap();
        for (expires, bytes) in self.recorded_open.lock().unwrap().iter() {
            if expires.is_none_or(|at| at > now_ms) {
                open.count += 1;
                open.bytes += bytes;
            }
        }
        open
    }
    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        if self.records_open.load(Ordering::SeqCst) {
            self.recorded_open
                .lock()
                .unwrap()
                .push((made.expires_at_ms, made.change_bytes));
        }
        self.proposals.lock().unwrap().push((
            made.requested.to_owned(),
            made.domain.clone(),
            made.door,
            made.gated,
            made.expires_at_ms,
        ));
        Ok(())
    }
}

/// The fixture behind the real dispatcher, on a real socket.
pub struct Served {
    pub dir: tempfile::TempDir,
    pub server: Server,
    pub host: Arc<TestHost>,
    pub recorder: Arc<Recorder>,
    pub lock: Arc<DataLock>,
}

impl Served {
    /// A client on the socket, after `hello`.
    pub async fn raw(&self) -> Raw {
        let mut raw = Raw::connect(self.server.socket()).await;
        raw.hello().await;
        raw
    }

    /// A client on the in-memory transport, after `hello`.
    pub async fn duplex(&self) -> Raw {
        let mut raw = Raw::duplex(self.server.duplex());
        raw.hello().await;
        raw
    }
}

/// Serve the fixture under `host`. Must run inside a tokio runtime.
#[must_use]
pub fn serve(host: Arc<TestHost>) -> Served {
    serve_with_hooks(host, Hooks::default())
}

/// [`serve`] with the server's test hooks (the start gate).
#[must_use]
pub fn serve_with_hooks(host: Arc<TestHost>, hooks: Hooks) -> Served {
    let recorder = Arc::new(Recorder::default());
    let info = AppInfo {
        version: "0.0.0".into(),
        build: "test".into(),
        snapshot_digest: "digest".into(),
        module_digests: std::collections::BTreeMap::new(),
        domains: host
            .held
            .iter()
            .map(|d| DomainVm {
                server: d.server.clone(),
                domain: d.domain.clone(),
            })
            .collect(),
        reserved_actions: Vec::new(),
    };
    let modules: Vec<Arc<dyn Module>> =
        vec![app_module(), Arc::new(FixtureModule(Arc::clone(&recorder)))];
    let (runtime, _) = Runtime::build(info, modules).unwrap();
    let dir = data_dir();
    let lock = Arc::new(DataLock::acquire(dir.path(), "keeper-wire authority").unwrap());
    let server = Server::start(
        Arc::clone(&lock),
        Arc::new(runtime.wire_dispatcher(Arc::clone(&host) as Arc<dyn WireHost>)),
        limits(),
        hooks,
    )
    .unwrap();
    Served {
        dir,
        server,
        host,
        recorder,
        lock,
    }
}

/// Send one `call` through `door` and return its terminal frame.
pub async fn call(raw: &mut Raw, door: &str, operation: &str, input: Value) -> Value {
    let id = super::id();
    raw.send(
        &json!({"type": "call", "call_id": id, "operation": operation,
                      "door": door, "input": input}),
    )
    .await;
    let mut others = Vec::new();
    raw.terminal(&id, &mut others).await
}
