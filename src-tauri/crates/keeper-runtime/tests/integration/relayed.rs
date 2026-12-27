//! A relayed call (KD/AD-5, DR-6; story E02 S3): keeper's window runs what
//! `keeperd`'s dispatcher admitted, with the caller it names. `Local` is the
//! person's call; `Wire` runs the handler as that door's caller with the
//! read, present or write witness, and answers `decide` and `secret`
//! byte-identical to an unknown id, because no wire caller holds them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use keeper_runtime::{AppInfo, Relayed, Runtime};
use keeper_runtime_api::{
    Bindings, Caller, CliHint, Contributions, Door, Effect, ErrorCode, Kind, Manifest, Module,
    OperationSpec, ProposalForm, Scope,
};
use serde_json::{json, Value};

fn schema() -> schemars::Schema {
    schemars::json_schema!({"type": "object"})
}

const fn spec(id: &'static str, kind: Kind, effect: Effect) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "fixture",
        scope: Scope::App,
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
    spec("relay.read", Kind::Query, Effect::Read),
    spec("relay.write", Kind::Command, Effect::Write),
    spec("relay.decide", Kind::Command, Effect::Decide),
    spec("relay.secret", Kind::Query, Effect::Secret),
    spec("relay.follow", Kind::Stream, Effect::Read),
];

/// What each handler saw: its operation and its caller.
type Seen = Arc<Mutex<Vec<(String, Caller)>>>;

/// Records the caller each handler saw.
struct Recorder {
    seen: Seen,
}

fn who(caller: &Caller) -> &'static str {
    match caller {
        Caller::Local(_) => "local",
        Caller::Wire { door: Door::Cli } => "cli",
        Caller::Wire { door: Door::Mcp } => "mcp",
        Caller::Wire { door: Door::Web } => "web",
    }
}

impl Module for Recorder {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "relay",
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        let seen = Arc::clone(&self.seen);
        b.read("relay.read", move |ctx, _: Value| {
            seen.lock()
                .unwrap()
                .push(("relay.read".into(), ctx.caller().clone()));
            let caller = who(ctx.caller());
            async move { Ok(json!({"caller": caller})) }
        });
        let seen = Arc::clone(&self.seen);
        b.write("relay.write", move |ctx, _: Value| {
            seen.lock()
                .unwrap()
                .push(("relay.write".into(), ctx.caller().clone()));
            let caller = who(ctx.caller());
            async move { Ok(json!({"caller": caller})) }
        });
        let seen = Arc::clone(&self.seen);
        b.decide("relay.decide", move |ctx, _: Value| {
            seen.lock()
                .unwrap()
                .push(("relay.decide".into(), ctx.caller().clone()));
            async move { Ok(json!({"decided": true})) }
        });
        let seen = Arc::clone(&self.seen);
        b.secret("relay.secret", move |ctx, _: Value| {
            seen.lock()
                .unwrap()
                .push(("relay.secret".into(), ctx.caller().clone()));
            async move { Ok(json!({"secret": true})) }
        });
        b.stream("relay.follow", |ctx, _: Value| {
            let caller = who(ctx.caller());
            Box::pin(futures_util_stream(caller))
        });
    }
}

/// A one-item stream naming the caller.
fn futures_util_stream(
    caller: &'static str,
) -> impl futures_core::Stream<Item = keeper_runtime_api::Reply> {
    struct One(Option<Value>);
    impl futures_core::Stream for One {
        type Item = keeper_runtime_api::Reply;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.0.take().map(Ok))
        }
    }
    One(Some(json!({"caller": caller})))
}

fn composed() -> (keeper_runtime::LocalDispatcher, Seen) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (_, local) = Runtime::build(
        AppInfo {
            version: "0".into(),
            build: "test".into(),
            snapshot_digest: "d".into(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        },
        vec![
            keeper_runtime::app_module(),
            Arc::new(Recorder {
                seen: Arc::clone(&seen),
            }),
        ],
    )
    .expect("the fixture starts");
    (local, seen)
}

async fn first(
    mut stream: keeper_runtime_api::BoxStream<'static, keeper_runtime_api::Reply>,
) -> keeper_runtime_api::Reply {
    std::future::poll_fn(|cx| stream.as_mut().poll_next(cx))
        .await
        .expect("one item")
}

/// `Relayed::Local` is the person's call: every class runs, as `call` does.
#[tokio::test]
async fn a_local_relay_is_the_persons_call() {
    let (local, seen) = composed();
    for op in ["relay.read", "relay.write", "relay.decide", "relay.secret"] {
        local
            .relayed(Relayed::Local, op, json!({}))
            .await
            .unwrap_or_else(|e| panic!("{op}: {e:?}"));
    }
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|(_, caller)| caller.is_local()));
    let event = first(local.relayed_watch(Relayed::Local, "relay.follow", json!({}))).await;
    assert_eq!(event.unwrap()["caller"], "local");
}

/// `Relayed::Wire(door)` runs read and write as that door's caller, and
/// answers decide and secret exactly as an unknown id, running nothing.
#[tokio::test]
async fn a_wire_relay_keeps_its_door_and_never_decides() {
    let (local, seen) = composed();
    for door in [Door::Cli, Door::Mcp, Door::Web] {
        let read = local
            .relayed(Relayed::Wire(door), "relay.read", json!({}))
            .await
            .unwrap();
        assert_eq!(read["caller"], who(&Caller::Wire { door }));
        let write = local
            .relayed(Relayed::Wire(door), "relay.write", json!({}))
            .await
            .unwrap();
        assert_eq!(write["caller"], who(&Caller::Wire { door }));
        let unknown = local
            .relayed(Relayed::Wire(door), "relay.missing", json!({}))
            .await
            .unwrap_err();
        for op in ["relay.decide", "relay.secret"] {
            let refused = local
                .relayed(Relayed::Wire(door), op, json!({}))
                .await
                .unwrap_err();
            assert_eq!(refused.code, ErrorCode::NotFound, "{op}");
            assert_eq!(refused.reason, unknown.reason, "{op}");
            assert_eq!(refused.code, unknown.code, "{op}");
        }
        let event =
            first(local.relayed_watch(Relayed::Wire(door), "relay.follow", json!({}))).await;
        assert_eq!(event.unwrap()["caller"], who(&Caller::Wire { door }));
    }
    let seen = seen.lock().unwrap();
    assert!(
        seen.iter()
            .all(|(op, _)| op != "relay.decide" && op != "relay.secret"),
        "no decide or secret handler ran: {seen:?}"
    );
    assert!(seen.iter().all(|(_, caller)| !caller.is_local()));
}

/// A stream relayed as a wire caller of an id that is not a stream answers
/// `NOT_FOUND`, as `watch` does.
#[tokio::test]
async fn a_wire_relay_of_a_non_stream_watch_is_not_found() {
    let (local, _) = composed();
    let ended =
        first(local.relayed_watch(Relayed::Wire(Door::Cli), "relay.decide", json!({}))).await;
    assert_eq!(ended.unwrap_err().code, ErrorCode::NotFound);
}
