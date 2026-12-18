//! E01-REQ-07 (A2UI/AD-1, AD-8): `Effect::Present` is contract data only
//! until E02. No handler class carries it, so the start check refuses a
//! module that declares a `present` operation, whatever it binds, and a wire
//! caller naming one gets the bytes of an unknown id.

use std::sync::Arc;

use keeper_runtime::{app_module, AppInfo, ClosedHost, Runtime, StartError};
use keeper_runtime_api::{
    Bindings, CallContext, CliHint, Contributions, Decide, Door, Effect, ErrorCode, Kind, Listener,
    Manifest, Module, OperationSpec, ProposalForm, Read, Scope, Write,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PatchIn {
    surface_id: String,
}

fn schema<T: JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

/// `a2ui.state_patch` as A2UI/AD-9 declares it: a `present` command.
static PRESENT_OPS: &[OperationSpec] = &[OperationSpec {
    id: "a2ui.state_patch",
    kind: Kind::Command,
    effect: Effect::Present,
    summary: "fixture present command",
    scope: Scope::App,
    proposal: ProposalForm::None,
    input: schema::<PatchIn>,
    output: schema::<Value>,
    concise: &[],
    page: None,
    cli: CliHint {
        words: &["a2ui", "state-patch"],
        positional: &[],
    },
    wire_forbid: &[],
    wire_fix: &[],
    to_proposal: None,
    wire_refuse: None,
    wire_gate: None,
    vectors: &[],
}];

#[derive(Clone, Copy, Debug)]
enum Bind {
    Nothing,
    Read,
    Write,
    Decide,
}

struct PresentModule(Bind);

impl Module for PresentModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "a2ui",
            requires: &[],
            operations: PRESENT_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let id = PRESENT_OPS[0].id;
        match self.0 {
            Bind::Nothing => {}
            Bind::Read => bindings.read(id, |_: CallContext<Read>, _: PatchIn| async move {
                Ok(json!({}))
            }),
            Bind::Write => bindings.write(id, |_: CallContext<Write>, _: PatchIn| async move {
                Ok(json!({}))
            }),
            Bind::Decide => bindings.decide(id, |_: CallContext<Decide>, _: PatchIn| async move {
                Ok(json!({}))
            }),
        }
    }
}

fn info() -> AppInfo {
    AppInfo {
        version: "0.13.1".to_string(),
        build: "test".to_string(),
        snapshot_digest: "0000".to_string(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

fn refusal(bind: Bind) -> StartError {
    match Runtime::build(info(), vec![app_module(), Arc::new(PresentModule(bind))]) {
        Err(error) => error,
        Ok(_) => panic!("a present operation bound as {bind:?} started"),
    }
}

#[test]
fn a_module_declaring_a_present_operation_fails_the_start_check() {
    let unbound = refusal(Bind::Nothing);
    assert_eq!(unbound.code(), "unbound_operation", "{unbound}");
    assert!(
        unbound.to_string().contains("a2ui.state_patch"),
        "{unbound}"
    );
    for (bind, class) in [
        (Bind::Read, "read"),
        (Bind::Write, "write"),
        (Bind::Decide, "decide"),
    ] {
        let error = refusal(bind);
        assert_eq!(error.code(), "class_mismatch", "{error}");
        assert_eq!(
            error.to_string(),
            format!(
                "module 'a2ui' operation 'a2ui.state_patch' declares effect 'present' but \
                 bound handler is '{class}'"
            )
        );
    }
}

#[tokio::test]
async fn a_wire_call_to_a_present_operation_is_an_unknown_id() {
    let (runtime, _) = Runtime::build(info(), vec![app_module()]).expect("the app module starts");
    for listener in [Listener::App, Listener::Serve] {
        let wire = runtime.wire_dispatcher(Arc::new(ClosedHost(listener)));
        assert!(wire.reachable("a2ui.state_patch").is_none());
        assert!(wire
            .reachable_operations()
            .iter()
            .all(|spec| spec.effect != Effect::Present));
        for door in [Door::Mcp, Door::Cli] {
            let unknown = wire
                .call(door, "c1", "nope.unknown", json!({}))
                .await
                .expect_err("an unknown id");
            assert_eq!(unknown.code, ErrorCode::NotFound);
            let present = wire
                .call(
                    door,
                    "c2",
                    "a2ui.state_patch",
                    json!({"surface_id": "orders"}),
                )
                .await
                .expect_err("no present operation is reachable");
            assert_eq!(present, unknown, "{door:?}");
        }
    }
}
