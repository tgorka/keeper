//! The fixture the `present` trust suite shares between its test files
//! (`present.rs`, and `present_audit.rs`, which captures logs and so runs in
//! a process of its own): fixture modules and a test host whose policy and
//! clock a test moves.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use keeper_runtime::{app_module, AppInfo, Runtime, WireDispatcher};
use keeper_runtime_api::{
    Bindings, CallContext, CliHint, Contributions, Decide, DomainRef, EdgeFacts, Effect, Facts,
    Kind, Listener, Manifest, Module, OpError, OpenProposals, OperationSpec, Present, ProposalForm,
    ProposalMade, Read, Scope, WireHost, WirePolicy, Write, WriteMode,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SurfaceIn {
    surface_id: String,
    #[serde(default)]
    owner_token: Option<String>,
    #[serde(default)]
    state: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoteIn {
    text: String,
}

fn schema<T: JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

const fn op(id: &'static str, kind: Kind, effect: Effect) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "fixture",
        scope: Scope::App,
        private: keeper_runtime_api::Private::CarriesNone,
        proposal: ProposalForm::None,
        input: schema::<SurfaceIn>,
        output: schema::<Value>,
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

/// The a2ui fixture: three `present` commands, a read and a `decide`.
pub static A2UI_OPS: &[OperationSpec] = &[
    op("a2ui.surface_upsert", Kind::Command, Effect::Present),
    op("a2ui.surface_delete", Kind::Command, Effect::Present),
    op("a2ui.state_patch", Kind::Command, Effect::Present),
    op("a2ui.state_get", Kind::Query, Effect::Read),
    op("a2ui.action_emit", Kind::Command, Effect::Decide),
];

/// A write with no proposal form, and nothing else.
static NOTES_OPS: &[OperationSpec] = &[OperationSpec {
    input: schema::<NoteIn>,
    ..op("notes.put", Kind::Command, Effect::Write)
}];

/// A foreign module declaring a `present` operation.
static NOTES_PRESENT_OPS: &[OperationSpec] = &[op("notes.draw", Kind::Command, Effect::Present)];

/// How the fixture binds its `present` operations.
#[derive(Clone, Copy, Debug)]
pub enum Bind {
    Present,
    Read,
    Write,
    Decide,
}

#[derive(Default)]
pub struct Counters {
    pub present: AtomicUsize,
    revision: AtomicU64,
}

pub struct A2ui {
    pub bind: Bind,
    pub counters: Arc<Counters>,
}

/// What a fixture `present` handler answers: the surface, a revision and a
/// fresh owner token (a new one every time the handler runs).
fn drawn(counters: &Counters, input: &SurfaceIn) -> Value {
    counters.present.fetch_add(1, Ordering::SeqCst);
    let revision = counters.revision.fetch_add(1, Ordering::SeqCst) + 1;
    json!({
        "surface_id": input.surface_id,
        "revision": revision,
        "owner_token": ulid::Ulid::new().to_string(),
    })
}

impl Module for A2ui {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "a2ui",
            requires: &[],
            operations: A2UI_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        for spec in &A2UI_OPS[..3] {
            let counters = Arc::clone(&self.counters);
            match self.bind {
                Bind::Present => {
                    bindings.present(spec.id, move |_: CallContext<Present>, input: SurfaceIn| {
                        let answer = drawn(&counters, &input);
                        async move { Ok(answer) }
                    });
                }
                Bind::Read => bindings.read(spec.id, |_: CallContext<Read>, _: SurfaceIn| async {
                    Ok(json!({}))
                }),
                Bind::Write => {
                    bindings.write(spec.id, |_: CallContext<Write>, _: SurfaceIn| async {
                        Ok(json!({}))
                    });
                }
                Bind::Decide => {
                    bindings.decide(spec.id, |_: CallContext<Decide>, _: SurfaceIn| async {
                        Ok(json!({}))
                    });
                }
            }
        }
        bindings.read(
            "a2ui.state_get",
            |_: CallContext<Read>, input: SurfaceIn| async move {
                Ok(json!({"surface_id": input.surface_id, "revision": 7, "value": {}}))
            },
        );
        bindings.decide(
            "a2ui.action_emit",
            |_: CallContext<Decide>, _: SurfaceIn| async { Ok(json!({})) },
        );
    }
}

struct Notes {
    puts: Arc<AtomicUsize>,
}

impl Module for Notes {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "notes",
            requires: &[],
            operations: NOTES_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let puts = Arc::clone(&self.puts);
        bindings.write("notes.put", move |_: CallContext<Write>, _: NoteIn| {
            puts.fetch_add(1, Ordering::SeqCst);
            async { Ok(json!({"ok": true})) }
        });
    }
}

/// `notes` declaring a `present` operation, bound as one.
pub struct NotesPresent;

impl Module for NotesPresent {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "notes",
            requires: &[],
            operations: NOTES_PRESENT_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        bindings.present(
            "notes.draw",
            |_: CallContext<Present>, _: SurfaceIn| async { Ok(json!({})) },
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

/// A host whose policy, clock and open proposals a test sets.
pub struct Host {
    policy: Mutex<WirePolicy>,
    clock: AtomicU64,
    pub open: Mutex<OpenProposals>,
    pub proposed: AtomicUsize,
}

impl Host {
    pub fn new(listener: Listener, writes: WriteMode, surfaces: bool) -> Arc<Self> {
        Arc::new(Self {
            policy: Mutex::new(WirePolicy {
                listener,
                domains: Vec::new(),
                group_domains: Vec::new(),
                writes,
                surfaces,
                web: false,
            }),
            clock: AtomicU64::new(1_000_000),
            open: Mutex::new(OpenProposals::default()),
            proposed: AtomicUsize::new(0),
        })
    }

    pub fn set_surfaces(&self, on: bool) {
        self.policy.lock().expect("policy").surfaces = on;
    }

    pub fn set_web(&self, on: bool) {
        self.policy.lock().expect("policy").web = on;
    }

    pub fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

impl WireHost for Host {
    fn policy(&self) -> WirePolicy {
        self.policy.lock().expect("policy").clone()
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
        self.clock.load(Ordering::SeqCst)
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        *self.open.lock().expect("open")
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        self.proposed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

pub fn info() -> AppInfo {
    AppInfo {
        version: "0.13.1".to_string(),
        build: "test".to_string(),
        snapshot_digest: "0000".to_string(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

pub struct Fixture {
    pub runtime: Runtime,
    pub counters: Arc<Counters>,
    pub puts: Arc<AtomicUsize>,
}

pub fn fixture() -> Fixture {
    let counters = Arc::new(Counters::default());
    let puts = Arc::new(AtomicUsize::new(0));
    let (runtime, _) = Runtime::build(
        info(),
        vec![
            app_module(),
            Arc::new(A2ui {
                bind: Bind::Present,
                counters: Arc::clone(&counters),
            }),
            Arc::new(Notes {
                puts: Arc::clone(&puts),
            }),
        ],
    )
    .expect("the fixture starts");
    Fixture {
        runtime,
        counters,
        puts,
    }
}

pub fn wire(fixture: &Fixture, host: &Arc<Host>) -> WireDispatcher {
    let host: Arc<dyn WireHost> = host.clone();
    fixture.runtime.wire_dispatcher(host)
}

pub fn surface(id: &str) -> Value {
    json!({"surface_id": id})
}
