//! The probe's fixture module: one operation of each class the spike needs,
//! each answering who called it. A slim copy of keeper-wire's authority
//! fixture (`tests/common/authority.rs`), not an import of it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use keeper_runtime_api::{
    Bindings, Caller, CliHint, Contributions, Effect, Kind, Manifest, Module, OpError,
    OperationSpec, ProposalForm, Scope,
};
use serde_json::{json, Value};
use tokio::sync::broadcast;

fn schema() -> schemars::Schema {
    schemars::json_schema!({"type": "object", "properties": {"url": {}, "n": {}}})
}

const fn spec(id: &'static str, kind: Kind, effect: Effect) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "keeperd-probe fixture",
        scope: Scope::App,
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

/// `probe.ping` (the bench), `probe.link` (a deep link's navigation, a
/// `read` with no data effect: the probe's stand-in for KD/AD-17's
/// `open_window` envelope frame, which no door reaches), and the two classes
/// INV-3 walls off: `probe.decide` and `probe.secret`.
static OPERATIONS: &[OperationSpec] = &[
    spec("probe.ping", Kind::Query, Effect::Read),
    spec("probe.link", Kind::Query, Effect::Read),
    spec("probe.decide", Kind::Command, Effect::Decide),
    spec("probe.secret", Kind::Query, Effect::Secret),
];

/// How many times each handler ran.
#[derive(Default, Debug)]
pub struct Counts {
    pub ping: AtomicU64,
    pub link: AtomicU64,
    pub decide: AtomicU64,
    pub secret: AtomicU64,
}

impl Counts {
    pub fn snapshot(&self) -> Value {
        json!({
            "ping": self.ping.load(Ordering::SeqCst),
            "link": self.link.load(Ordering::SeqCst),
            "decide": self.decide.load(Ordering::SeqCst),
            "secret": self.secret.load(Ordering::SeqCst),
        })
    }
}

pub struct ProbeModule {
    pub counts: Arc<Counts>,
    /// Links handed to an attached shell over its pair.
    pub links: broadcast::Sender<String>,
}

/// `local`, or `wire:<door>`.
pub fn caller_name(caller: &Caller) -> String {
    match caller {
        Caller::Local(_) => "local".to_owned(),
        Caller::Wire { door } => format!("wire:{door:?}").to_lowercase(),
    }
}

impl Module for ProbeModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "probe",
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        let counts = Arc::clone(&self.counts);
        b.read("probe.ping", move |ctx, input: Value| {
            counts.ping.fetch_add(1, Ordering::Relaxed);
            let caller = caller_name(ctx.caller());
            // The handler counts ride along, so a caller on either channel can
            // show `decide` did not run for it.
            let ran = counts.snapshot();
            async move { Ok::<_, OpError>(json!({"pong": input, "caller": caller, "counts": ran})) }
        });

        let counts = Arc::clone(&self.counts);
        let links = self.links.clone();
        b.read("probe.link", move |ctx, input: Value| {
            counts.link.fetch_add(1, Ordering::SeqCst);
            let caller = caller_name(ctx.caller());
            let url = input
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            // Navigation only (INV-10): the link becomes an event on the
            // attached shell's pair, nothing else.
            let shells = links.send(url.clone()).unwrap_or(0);
            tracing::info!(%caller, %url, shells, "probe.link ran: handing the link to the shell");
            async move { Ok::<_, OpError>(json!({"caller": caller, "shells": shells})) }
        });

        let counts = Arc::clone(&self.counts);
        b.decide("probe.decide", move |ctx, _input: Value| {
            let n = counts.decide.fetch_add(1, Ordering::SeqCst) + 1;
            let caller = caller_name(ctx.caller());
            tracing::info!(%caller, runs = n, "probe.decide ran");
            async move { Ok::<_, OpError>(json!({"ran": "probe.decide", "caller": caller})) }
        });

        let counts = Arc::clone(&self.counts);
        b.secret("probe.secret", move |ctx, _input: Value| {
            let n = counts.secret.fetch_add(1, Ordering::SeqCst) + 1;
            let caller = caller_name(ctx.caller());
            tracing::info!(%caller, runs = n, "probe.secret ran");
            async move { Ok::<_, OpError>(json!({"ran": "probe.secret", "caller": caller})) }
        });
    }
}
