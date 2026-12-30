//! The module's tests (feature `module`): the binding classes start in a
//! real runtime, the person and an agent reach one real store through the
//! local and the wire dispatcher, `state_watch` streams the full batch then
//! deltas, the runtime's copies of the contract's module id and present rate
//! equal the contract's, and two runtimes over one `Arc<Store>` share it.

use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use keeper_a2ui_api::catalogue::{MODULE, OPERATIONS};
use keeper_a2ui_api::{A2uiPanelKind, LIMITS};
use keeper_runtime::{
    app_module, AppInfo, LocalDispatcher, Runtime, WireDispatcher, PRESENT_LIMIT,
};
use keeper_runtime_api::{
    Bindings, BoxStream, Contributions, DomainRef, Door, EdgeFacts, Effect, ErrorCode, Facts,
    Listener, Manifest, Module, OpError, OpenProposals, ProposalMade, RegistryPanelKindVm, Reply,
    SlotDecl, WireHost, WirePolicy, WriteMode,
};
use serde_json::{json, Value};

use super::{ManualClock, T0};
use crate::{A2uiModule, Clock, Store};

fn info() -> AppInfo {
    AppInfo {
        version: "0.13.1".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: "0000".to_owned(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

/// keeper's own listener, writes refused, the surfaces switch as set.
#[derive(Default)]
struct Host {
    surfaces: AtomicBool,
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

impl WireHost for Host {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            listener: Listener::App,
            domains: Vec::new(),
            group_domains: Vec::new(),
            writes: WriteMode::Refuse,
            surfaces: self.surfaces.load(Ordering::SeqCst),
            web: false,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        Vec::new()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Err("none".to_owned())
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
        T0
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        panic!("a present call never becomes a proposal")
    }
}

fn store(dir: &std::path::Path) -> Arc<Store> {
    let clock: Arc<dyn Clock> = ManualClock::at(T0);
    Arc::new(Store::open_local(dir, clock).expect("the store opens"))
}

fn compose(store: &Arc<Store>, surfaces: bool) -> (Runtime, LocalDispatcher, WireDispatcher) {
    let module: Arc<dyn Module> = Arc::new(A2uiModule::new(Arc::clone(store)));
    let (runtime, local) =
        Runtime::build(info(), vec![app_module(), module]).expect("the a2ui module starts");
    let host = Arc::new(Host::default());
    host.surfaces.store(surfaces, Ordering::SeqCst);
    let wire = runtime.wire_dispatcher(host);
    (runtime, local, wire)
}

/// The first accepted C3 vector's upsert, under `surface_id`.
fn upsert(surface_id: &str) -> Value {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../../../syncular/a2ui.vectors.json"))
            .expect("the vectors file");
    let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
    input["surface_id"] = Value::from(surface_id);
    input
}

async fn next(stream: &mut BoxStream<'static, Reply>) -> Option<Reply> {
    poll_fn(|cx| stream.as_mut().poll_next(cx)).await
}

/// E02-REQ-01, E02-REQ-12, A2UI/AD-17: the module starts with its handlers of
/// the declared classes; the four surface-presenting operations are `present`.
#[test]
fn the_module_binds_each_operation_to_its_class() {
    let dir = tempfile::tempdir().expect("dir");
    let (runtime, _, _) = compose(&store(dir.path()), false);
    let present: Vec<&str> = runtime
        .catalogue()
        .into_iter()
        .filter(|spec| spec.effect == Effect::Present)
        .map(|spec| spec.id)
        .collect();
    assert_eq!(
        present,
        [
            "a2ui.save_ask",
            "a2ui.state_patch",
            "a2ui.surface_delete",
            "a2ui.surface_upsert",
        ]
    );
    let ours: Vec<&str> = runtime
        .catalogue()
        .into_iter()
        .filter(|spec| spec.module() == MODULE)
        .map(|spec| spec.id)
        .collect();
    assert_eq!(ours.len(), OPERATIONS.len());
}

/// E03-REQ-04: the module contributes one panel kind, `a2ui`, which the
/// registry of `app` + `a2ui` lists as the a2ui module's (A2UI/AD-13).
#[test]
fn the_registry_lists_the_a2ui_panel_kind() {
    let dir = tempfile::tempdir().expect("dir");
    let (runtime, _, _) = compose(&store(dir.path()), false);
    let kinds = runtime.shell_registry().panel_kinds;
    let ours: Vec<&RegistryPanelKindVm> =
        kinds.iter().filter(|kind| kind.module == MODULE).collect();
    assert_eq!(
        ours,
        [&RegistryPanelKindVm {
            id: "a2ui".to_owned(),
            module: "a2ui".to_owned(),
            fallback_name: Some("Agent surface".to_owned()),
            component: Some("a2ui".to_owned()),
        }]
    );
    assert_eq!(ours[0].id, A2uiPanelKind::A2ui.id());
}

/// D1: the runtime's copies equal the contract's.
#[test]
fn the_runtime_names_the_contracts_module_and_rate() {
    assert_eq!(keeper_runtime::PRESENT_MODULE, MODULE);
    assert_eq!(
        u64::try_from(keeper_runtime::PRESENT_LIMIT).expect("usize fits"),
        LIMITS.present_max_per_minute
    );
}

/// The person creates with no switch and no token; an agent with no token
/// gets the bytes of an unknown surface; with the token it reads.
#[tokio::test]
async fn the_person_draws_and_an_agent_needs_the_token() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, local, wire) = compose(&store(dir.path()), false);
    let created = local
        .call("a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("the person draws with the switch off");
    let token = created["owner_token"]
        .as_str()
        .expect("a create answers its token")
        .to_owned();
    for door in [Door::Mcp, Door::Cli] {
        let none = wire
            .call(
                door,
                "g1",
                "a2ui.state_get",
                json!({"surface_id": "orders"}),
            )
            .await
            .expect_err("no token");
        assert_eq!(none.code, ErrorCode::NotFound);
        let unknown = wire
            .call(
                door,
                "g2",
                "a2ui.state_get",
                json!({"surface_id": "nobody"}),
            )
            .await
            .expect_err("unknown");
        assert_eq!(none, unknown);
        let read = wire
            .call(
                door,
                "g3",
                "a2ui.state_get",
                json!({"surface_id": "orders", "owner_token": token}),
            )
            .await
            .expect("the token reaches it");
        assert_eq!(read["surface_id"], "orders");
    }
    // A person's emit is a decide: local only.
    let emit = wire
        .call(Door::Cli, "e1", "a2ui.action_emit", json!({}))
        .await
        .expect_err("decide is not on the wire");
    assert_eq!(emit.code, ErrorCode::NotFound);
}

/// D-125: an agent's door knows no `state_check` and no `surface_restore`: it
/// is told what it is told of an operation nobody has, whatever it sends and
/// with the surfaces switch on. It saves its own panel with its token alone.
/// The person does all three.
#[tokio::test]
async fn an_agents_door_finds_no_check_and_no_restore() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, local, wire) = compose(&store(dir.path()), true);
    let created = wire
        .call(Door::Mcp, "c1", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("an agent draws");
    let token = created["owner_token"].clone();
    let saved = json!({"surface_id": "orders", "owner_token": token});
    let exported = wire
        .call(Door::Mcp, "x1", "a2ui.state_export", saved)
        .await
        .expect("its own panel");
    let text = json!({"text": exported["text"]});
    // Tags are the person's word: a door refuses them as it does every input that
    // is keeper's to set, also where they say nothing.
    for (call, tags) in [("t1", json!(["private"])), ("t2", json!(null))] {
        let named = json!({"surface_id": "orders", "owner_token": token, "tags": tags});
        for door in [Door::Mcp, Door::Cli] {
            let refused = wire
                .call(door, call, "a2ui.state_export", named.clone())
                .await
                .expect_err("not an agent's to say");
            assert_eq!(refused.code, ErrorCode::InvalidArgument);
            assert_eq!(refused.reason, "/tags");
        }
    }
    for (call, include) in [
        ("it1", json!(true)),
        ("it2", json!(false)),
        ("it3", json!(null)),
    ] {
        let with_typed = json!({
            "surface_id": "orders",
            "owner_token": token,
            "include_typed": include,
        });
        for door in [Door::Mcp, Door::Cli] {
            let refused = wire
                .call(door, call, "a2ui.state_export", with_typed.clone())
                .await
                .expect_err("unsent typing is not an agent's to ask for");
            assert_eq!(refused.code, ErrorCode::InvalidArgument);
            assert_eq!(refused.reason, "/include_typed");
        }
    }
    // Nor does it choose that its file names its conversation (Story 2.2).
    for (call, named) in [
        ("ic1", json!(true)),
        ("ic2", json!(false)),
        ("ic3", json!(null)),
    ] {
        let naming = json!({
            "surface_id": "orders",
            "owner_token": token,
            "include_conversation_id": named,
        });
        for door in [Door::Mcp, Door::Cli] {
            let refused = wire
                .call(door, call, "a2ui.state_export", naming.clone())
                .await
                .expect_err("a conversation's id is not an agent's to put into a file");
            assert_eq!(refused.code, ErrorCode::InvalidArgument);
            assert_eq!(refused.reason, "/include_conversation_id");
        }
    }
    let tagged = json!({"surface_id": "orders", "tags": ["private"]});
    let tagged = local.call("a2ui.state_export", tagged).await;
    let tagged = tagged.expect("the person says it")["text"].clone();
    assert!(tagged.as_str().expect("text").contains("\"tags\""));
    for door in [Door::Mcp, Door::Cli] {
        let unknown = wire
            .call(door, "n1", "a2ui.nope", text.clone())
            .await
            .expect_err("nobody has it");
        assert_eq!(unknown.code, ErrorCode::NotFound);
        for operation in [
            "a2ui.state_check",
            "a2ui.surface_restore",
            "a2ui.state_keep",
            "a2ui.kept_list",
            "a2ui.kept_remove",
            "a2ui.typed_keep",
            "a2ui.typed_get",
            "a2ui.save_ask_clear",
        ] {
            for input in [text.clone(), json!({}), json!({"kept_id": "0"})] {
                let refused = wire
                    .call(door, "d1", operation, input)
                    .await
                    .expect_err("the person's alone");
                assert_eq!(refused, unknown, "{operation} over {door:?}");
            }
        }
        let none = wire
            .call(
                door,
                "x2",
                "a2ui.state_export",
                json!({"surface_id": "orders"}),
            )
            .await
            .expect_err("no token");
        assert_eq!(none.code, ErrorCode::NotFound);
        assert_eq!(none.reason, keeper_a2ui_api::reason::UNKNOWN_SURFACE);
    }

    let checked = local
        .call("a2ui.state_check", text.clone())
        .await
        .expect("the person looks");
    assert_eq!(checked["drawable"], true);
    let restored = local
        .call("a2ui.surface_restore", text)
        .await
        .expect("the person restores");
    let click = local
        .call(
            "a2ui.action_emit",
            json!({"surface_id": restored["surface_id"],
                   "action_id": "01J00000000000000000000001",
                   "source_component_id": "root", "event": "send", "context": {}}),
        )
        .await
        .expect_err("nobody listens");
    assert_eq!(click.code, ErrorCode::InvalidArgument);
    assert_eq!(click.reason, keeper_a2ui_api::reason::RESTORED);

    // The person puts it here, looks at what was kept and undoes it; the agent is
    // told `CONFLICT` until it has polled.
    let here = json!({"text": exported["text"], "here": "orders"});
    let restored = local
        .call("a2ui.surface_restore", here)
        .await
        .expect("here");
    let list = local
        .call("a2ui.kept_list", json!({}))
        .await
        .expect("a list");
    assert_eq!(list["kept"][0]["kept_id"], restored["undo"]);
    assert_eq!(list["kept"][0]["why"], "restored_over");
    let patch = json!({"surface_id": "orders", "owner_token": token,
                       "patches": [{"path": "/state/n", "value": 1}]});
    let stale = wire
        .call(Door::Mcp, "p1", "a2ui.state_patch", patch.clone())
        .await
        .expect_err("not heard yet");
    assert_eq!(stale.code, ErrorCode::Conflict);
    assert_eq!(stale.reason, keeper_a2ui_api::reason::RESTORED_SINCE);
    assert!(!stale.retryable, "again would be refused again");
    let poll = json!({"surface_id": "orders", "owner_token": token});
    let heard = wire
        .call(Door::Mcp, "p2", "a2ui.action_poll", poll)
        .await
        .expect("polled");
    assert_eq!(heard["actions"][0]["event"], "surface_restored");
    wire.call(Door::Mcp, "p3", "a2ui.state_patch", patch)
        .await
        .expect("heard");
    let one = json!({"kept_id": restored["undo"]});
    local
        .call("a2ui.kept_remove", one.clone())
        .await
        .expect("removed");
    let gone = local
        .call("a2ui.kept_remove", one)
        .await
        .expect_err("gone for good");
    assert_eq!(gone.code, ErrorCode::NotFound);
    assert_eq!(gone.reason, keeper_a2ui_api::reason::UNKNOWN_KEPT);
}

/// The store's refusals reach a wire caller with their code and `a2ui_`
/// reason: a patch outside `/state` is `INVALID_ARGUMENT`, one over the
/// batch bound `RESOURCE_EXHAUSTED`; a store failure would be `INTERNAL`.
#[tokio::test]
async fn the_stores_refusals_keep_their_code_and_reason_on_the_wire() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, _, wire) = compose(&store(dir.path()), true);
    let created = wire
        .call(Door::Mcp, "c1", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("an agent draws with the switch on");
    let token = created["owner_token"]
        .as_str()
        .expect("its token")
        .to_owned();
    let outside = wire
        .call(
            Door::Mcp,
            "p1",
            "a2ui.state_patch",
            json!({"surface_id": "orders", "owner_token": token,
                   "patches": [{"path": "/draft/x", "value": 1}]}),
        )
        .await
        .expect_err("outside /state");
    assert_eq!(outside.code, ErrorCode::InvalidArgument);
    assert_eq!(outside.reason, keeper_a2ui_api::reason::OUTSIDE_STATE);
    let many = usize::try_from(LIMITS.batch_max_messages).expect("a bound") + 1;
    let patches: Vec<Value> = (0..many)
        .map(|i| json!({"path": format!("/state/k{i}"), "value": i}))
        .collect();
    let over = wire
        .call(
            Door::Cli,
            "p2",
            "a2ui.state_patch",
            json!({"surface_id": "orders", "owner_token": token, "patches": patches}),
        )
        .await
        .expect_err("over the batch bound");
    assert_eq!(over.code, ErrorCode::ResourceExhausted);
    assert_eq!(over.reason, keeper_a2ui_api::reason::BATCH_MESSAGES);
}

/// Review 2, minor 5: a `present` call the store refuses (a wrong owner
/// token, a component outside the catalog) passed the dispatcher, so it
/// spent a slot of the present rate (`docs/local-api.md`); the host's clock
/// stands still, so the window never slides here.
#[tokio::test]
async fn a_store_refused_present_call_spends_a_slot() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, _, wire) = compose(&store(dir.path()), true);
    let created = wire
        .call(Door::Mcp, "c0", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("created");
    let token = created["owner_token"]
        .as_str()
        .expect("its token")
        .to_owned();
    let mut outside = upsert("drawn");
    outside["components"][1]["component"] = Value::from("Marquee");
    for n in 1..PRESENT_LIMIT {
        let (operation, input, reason) = if n % 2 == 0 {
            (
                "a2ui.state_patch",
                json!({"surface_id": "orders", "owner_token": "0".repeat(64),
                       "patches": [{"path": "/state/title", "value": n}]}),
                keeper_a2ui_api::reason::UNKNOWN_SURFACE,
            )
        } else {
            (
                "a2ui.surface_upsert",
                outside.clone(),
                keeper_a2ui_api::reason::NOT_IN_CATALOG,
            )
        };
        let refused = wire
            .call(Door::Mcp, &format!("r{n}"), operation, input)
            .await
            .expect_err("the store refuses it");
        assert_eq!(refused.reason, reason, "{n}");
    }
    let past = wire
        .call(
            Door::Cli,
            "good",
            "a2ui.state_patch",
            json!({"surface_id": "orders", "owner_token": token,
                   "patches": [{"path": "/state/title", "value": "x"}]}),
        )
        .await
        .expect_err("the refused calls spent the rate");
    assert_eq!(past.code, ErrorCode::ResourceExhausted);
    assert_eq!(past.reason, keeper_runtime::reason::PRESENT_RATE);
}

/// `state_watch` as the person: the whole surface first, then the opening
/// boundary (KD/AD-9), then each change.
#[tokio::test]
async fn state_watch_streams_the_full_batch_then_deltas() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, local, _) = compose(&store(dir.path()), false);
    local
        .call("a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("created");
    let mut watch = local.watch("a2ui.state_watch", json!({}));
    let full = next(&mut watch).await.expect("a batch").expect("ok");
    assert_eq!(full["surfaceId"], "orders");
    assert_eq!(full["revision"], 1);
    assert!(full["messages"]
        .as_array()
        .is_some_and(|m| m.iter().any(|m| m.get("createSurface").is_some())));
    let boundary = next(&mut watch).await.expect("the boundary").expect("ok");
    assert_eq!(keeper_runtime_api::opening_count(&boundary), Some(1));
    local
        .call(
            "a2ui.state_patch",
            json!({"surface_id": "orders", "patches": [{"path": "/state/title", "value": "Hi"}]}),
        )
        .await
        .expect("patched");
    let delta = next(&mut watch).await.expect("a batch").expect("ok");
    assert_eq!(delta["revision"], 2);
    assert!(delta["messages"]
        .as_array()
        .is_some_and(|m| m.iter().all(|m| m.get("createSurface").is_none())));
}

/// A follower that falls [`crate::WATCH_CAPACITY`] batches behind is cut
/// off by the store: the stream yields what was queued, then ends with
/// `RESOURCE_EXHAUSTED` `fell_behind`, never silently.
#[tokio::test]
async fn a_lagging_watch_ends_fell_behind() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, local, _) = compose(&store(dir.path()), false);
    local
        .call("a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("created");
    let mut watch = local.watch("a2ui.state_watch", json!({}));
    for i in 0..=crate::WATCH_CAPACITY {
        local
            .call(
                "a2ui.state_patch",
                json!({"surface_id": "orders", "patches": [{"path": "/state/n", "value": i}]}),
            )
            .await
            .expect("patched");
    }
    let mut last = None;
    let mut boundaries = 0;
    while let Some(item) = next(&mut watch).await {
        if item
            .as_ref()
            .is_ok_and(|output| keeper_runtime_api::opening_count(output).is_some())
        {
            boundaries += 1;
        }
        last = Some(item);
    }
    assert_eq!(boundaries, 1, "one boundary, after the opening");
    let ended = last.expect("an item").expect_err("ends with an error");
    assert_eq!(ended.code, ErrorCode::ResourceExhausted);
    assert_eq!(ended.reason, "fell_behind");
}

/// E02-REQ-15, E02-REQ-16: two compositions (wire off, then on) over one
/// store see the same surface.
#[tokio::test]
async fn two_runtimes_over_one_store_share_it() {
    let dir = tempfile::tempdir().expect("dir");
    let shared = store(dir.path());
    let (_, _, off) = compose(&shared, false);
    let refused = off
        .call(Door::Mcp, "u0", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect_err("the switch is off");
    assert_eq!(refused.code, ErrorCode::Refused);
    let (first, _, on) = compose(&shared, true);
    let created = on
        .call(Door::Mcp, "u1", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("the switch is on");
    let token = created["owner_token"].clone();
    let (second, _, again) = compose(&shared, true);
    let read = again
        .call(
            Door::Cli,
            "s1",
            "a2ui.state_snapshot",
            json!({"surface_id": "orders", "owner_token": token}),
        )
        .await
        .expect("the second composition sees the surface");
    assert_eq!(read["surface_id"], "orders");
    drop((first, second));
    let a = A2uiModule::new(Arc::clone(&shared));
    let b = A2uiModule::new(Arc::clone(&shared));
    assert!(Arc::ptr_eq(
        &a.store().expect("open"),
        &b.store().expect("open")
    ));
}

/// E03.1b on E04.1: a composition built before its store opens (the
/// desktop's registry composition) lists the same manifest, answers every
/// operation `UNAVAILABLE` `a2ui_unavailable` (retryable) and ends
/// `state_watch` with it until the slot holds the store; then the person
/// draws and watches through it, on that very store.
#[tokio::test]
async fn a_module_composed_before_its_store_opens_serves_it_once_open() {
    let slot: &'static std::sync::OnceLock<Arc<Store>> =
        Box::leak(Box::new(std::sync::OnceLock::new()));
    let module: Arc<dyn Module> = Arc::new(A2uiModule::opening(slot));
    let dir = tempfile::tempdir().expect("dir");
    let opened = A2uiModule::new(store(dir.path()));
    assert_eq!(module.manifest().id, opened.manifest().id);
    assert!(std::ptr::eq(
        module.manifest().operations,
        opened.manifest().operations
    ));
    let (runtime, local) =
        Runtime::build(info(), vec![app_module(), module]).expect("the a2ui module starts");
    assert!(runtime
        .shell_registry()
        .panel_kinds
        .iter()
        .any(|kind| kind.module == MODULE && kind.id == A2uiPanelKind::A2ui.id()));
    let before = local
        .call("a2ui.surface_upsert", upsert("orders"))
        .await
        .expect_err("not open yet");
    assert_eq!(before.code, ErrorCode::Unavailable);
    assert_eq!(before.reason, crate::NOT_OPEN_REASON);
    assert!(before.retryable);
    let mut early = local.watch("a2ui.state_watch", json!({}));
    let ended = next(&mut early)
        .await
        .expect("an answer")
        .expect_err("not open yet");
    assert_eq!(ended.reason, crate::NOT_OPEN_REASON);
    assert!(next(&mut early).await.is_none());

    let shared = opened.store().expect("open");
    assert!(slot.set(Arc::clone(&shared)).is_ok());
    let mut watch = local.watch("a2ui.state_watch", json!({}));
    local
        .call("a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("drawn once open");
    let boundary = next(&mut watch).await.expect("the boundary").expect("ok");
    assert_eq!(
        keeper_runtime_api::opening_count(&boundary),
        Some(0),
        "no surface: the boundary first"
    );
    let batch = next(&mut watch).await.expect("a batch").expect("ok");
    assert_eq!(batch["surfaceId"], "orders");
    assert!(shared
        .state_get(
            crate::Caller::Person,
            serde_json::from_value(json!({"surface_id": "orders"})).expect("input")
        )
        .is_ok());
}

/// E01-REQ-18 (on E03.1b review (Neon) 1): `state_watch` marks the end of
/// its opening with one boundary event carrying how many full batches came
/// before it, as the store counted them while it registered the watch: a
/// surface drawn after it is a live change behind the boundary.
#[tokio::test]
async fn state_watch_marks_its_opening_with_the_boundary() {
    let dir = tempfile::tempdir().expect("dir");
    let shared = store(dir.path());
    let (_, local, _) = compose(&shared, false);
    for id in ["orders", "triage", "billing"] {
        local
            .call("a2ui.surface_upsert", upsert(id))
            .await
            .expect("drawn");
    }
    let mut stream = local.watch("a2ui.state_watch", json!({}));
    local
        .call("a2ui.surface_upsert", upsert("late"))
        .await
        .expect("drawn after");
    let mut items = Vec::new();
    for _ in 0..5 {
        items.push(next(&mut stream).await.expect("an item").expect("ok"));
    }
    for full in &items[..3] {
        assert_eq!(keeper_runtime_api::opening_count(full), None, "{full}");
    }
    assert_eq!(keeper_runtime_api::opening_count(&items[3]), Some(3));
    assert_eq!(items[4]["surfaceId"], "late", "the late surface follows it");
}

/// E03.1b review (Neon) 2: an agent's delete leaves a revision floor, so the
/// same id drawn again continues above the delete batch's revision; a
/// follower that missed the delete (it lagged) sees a newer revision, never
/// one it would drop as already applied.
#[tokio::test]
async fn an_agents_recreated_surface_continues_above_its_deleted_revision() {
    let dir = tempfile::tempdir().expect("dir");
    let shared = store(dir.path());
    let (_, _, wire) = compose(&shared, true);
    let (_, local, _) = compose(&shared, false);
    let mut stream = local.watch("a2ui.state_watch", json!({}));
    let boundary = next(&mut stream).await.expect("the boundary").expect("ok");
    assert_eq!(keeper_runtime_api::opening_count(&boundary), Some(0));
    let created = wire
        .call(Door::Mcp, "c1", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("the agent draws");
    let token = created["owner_token"].clone();
    wire.call(
        Door::Mcp,
        "d1",
        "a2ui.surface_delete",
        json!({"surface_id": "orders", "owner_token": token}),
    )
    .await
    .expect("the agent deletes");
    wire.call(Door::Mcp, "c2", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("the agent draws it again");
    let mut revisions = Vec::new();
    for _ in 0..3 {
        let batch = next(&mut stream).await.expect("a batch").expect("ok");
        revisions.push(batch["revision"].as_u64().expect("a revision"));
    }
    assert!(
        revisions[0] < revisions[1] && revisions[1] < revisions[2],
        "{revisions:?}"
    );
}

/// A module that hosts one agent slot, as the graph module hosts the
/// journey's, and one slot for fills only, as Files hosts its header's;
/// it serves nothing.
struct Hosting;

static HOSTING: Contributions = Contributions {
    slots: &[
        SlotDecl {
            id: "hosting/finder-agent/v1",
            agents: true,
            order: &[],
        },
        SlotDecl {
            id: "hosting/fill-actions/v1",
            agents: false,
            order: &[],
        },
    ],
    ..Contributions::NONE
};

impl Module for Hosting {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "hosting",
            requires: &[],
            operations: &[],
            contributions: &HOSTING,
        }
    }

    fn bind(&self, _: &mut Bindings) {}
}

fn slotted(surface_id: &str, slot: &str) -> Value {
    json!({
        "surface_id": surface_id,
        "catalog_id": "keeper:graph/v1",
        "slot": slot,
        "components": [
            {"id": "root", "component": "NodeRef", "node": "keeper://d/tgdrive/node/harbor_walk"},
        ],
    })
}

/// E03-REQ-15, E03-REQ-16: through the runtime, a surface may ask for a
/// slot a module of the composition declares for agent surfaces and for no
/// other, a fill-only one included; while no
/// module declares one, every slotted upsert is refused `a2ui_slot`. The
/// person's `node_focused` click comes back to the agent's poll, and an
/// agent still cannot emit an action (INV-3).
#[tokio::test]
async fn a_surface_asks_only_for_a_declared_slot() {
    let dir = tempfile::tempdir().expect("dir");
    let shared = store(dir.path());
    let module: Arc<dyn Module> = Arc::new(A2uiModule::new(Arc::clone(&shared)));
    let (runtime, local) = Runtime::build(info(), vec![app_module(), Arc::new(Hosting), module])
        .expect("the composition starts");
    let host = Arc::new(Host::default());
    host.surfaces.store(true, Ordering::SeqCst);
    let wire = runtime.wire_dispatcher(host);
    let created = wire
        .call(
            Door::Mcp,
            "s1",
            "a2ui.surface_upsert",
            slotted("finder_help", "hosting/finder-agent/v1"),
        )
        .await
        .expect("a declared slot");
    let token = created["owner_token"].clone();
    let nope = wire
        .call(
            Door::Mcp,
            "s2",
            "a2ui.surface_upsert",
            slotted("finder_nope", "hosting/nope/v1"),
        )
        .await
        .expect_err("an undeclared slot");
    assert_eq!(nope.code, ErrorCode::InvalidArgument);
    assert_eq!(nope.reason, keeper_a2ui_api::reason::SLOT);
    // A slot for modules' fills is never an agent's (Neon review).
    let fill = wire
        .call(
            Door::Mcp,
            "s3",
            "a2ui.surface_upsert",
            slotted("finder_fill", "hosting/fill-actions/v1"),
        )
        .await
        .expect_err("a fill-only slot");
    assert_eq!(fill.code, ErrorCode::InvalidArgument);
    assert_eq!(fill.reason, keeper_a2ui_api::reason::SLOT);

    local
        .call(
            "a2ui.action_emit",
            json!({"surface_id": "finder_help", "action_id": "01J0000000000000000000000A",
                   "source_component_id": "root", "event": "node_focused",
                   "context": {"node": "keeper://d/tgdrive/node/harbor_walk"}}),
        )
        .await
        .expect("the person's click");
    let polled = wire
        .call(
            Door::Mcp,
            "p1",
            "a2ui.action_poll",
            json!({"surface_id": "finder_help", "owner_token": token}),
        )
        .await
        .expect("the agent polls");
    assert_eq!(polled["actions"][0]["event"], json!("node_focused"));
    assert_eq!(
        polled["actions"][0]["context"],
        json!({"node": "keeper://d/tgdrive/node/harbor_walk"})
    );
    let forged = wire
        .call(
            Door::Mcp,
            "e1",
            "a2ui.action_emit",
            json!({"surface_id": "finder_help", "action_id": "01J0000000000000000000000B",
                   "source_component_id": "root", "event": "node_focused", "context": {}}),
        )
        .await
        .expect_err("an agent never emits");
    assert_eq!(forged.code, ErrorCode::NotFound);

    // A composition no module of which declares a slot.
    let other = tempfile::tempdir().expect("dir");
    let (_, _, bare) = compose(&store(other.path()), true);
    let refused = bare
        .call(
            Door::Mcp,
            "s3",
            "a2ui.surface_upsert",
            slotted("finder_help", "hosting/finder-agent/v1"),
        )
        .await
        .expect_err("no slot is declared");
    assert_eq!(refused.reason, keeper_a2ui_api::reason::SLOT);
}

/// LOW 3 (module path): after a concurrent SQLite reader blocks `kept_remove`
/// and closes, opening `a2ui.state_watch` through `A2uiModule` retries deferred
/// erasure off the async runtime without blocking watch registration, clears
/// `kept_wipe_owed`, and removes all plaintext bytes from disk.
#[tokio::test]
async fn state_watch_over_module_completes_deferred_erasure() {
    const MARKER: &str = "ASTRA-L3-MODULE-WATCH-ERASE-5519";
    let dir = tempfile::tempdir().expect("dir");
    let shared = store(dir.path());
    let (_, local, wire) = compose(&shared, true);

    local
        .call("a2ui.surface_upsert", upsert("live_other"))
        .await
        .expect("live surface");
    let created = wire
        .call(Door::Mcp, "c1", "a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("orders");
    let token = created["owner_token"].clone();
    let many: Vec<String> = (0..300).map(|n| format!("{MARKER}-{n}")).collect();
    local
        .call(
            "a2ui.state_patch",
            json!({"surface_id": "orders", "patches": [{"path": "/state/many", "value": many}]}),
        )
        .await
        .expect("patched");
    local
        .call("a2ui.surface_delete", json!({"surface_id": "orders"}))
        .await
        .expect("dismissed");
    wire.call(
        Door::Mcp,
        "d1",
        "a2ui.surface_delete",
        json!({"surface_id": "orders", "owner_token": token}),
    )
    .await
    .expect("deleted");
    let list = local
        .call("a2ui.kept_list", json!({}))
        .await
        .expect("kept_list");
    let kept_id = list["kept"][0]["kept_id"]
        .as_str()
        .expect("kept_id")
        .to_owned();

    let reader = rusqlite::Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    reader
        .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
        .expect("reader snapshot");

    let removed = local
        .call("a2ui.kept_remove", json!({"kept_id": kept_id}))
        .await
        .expect("removed");
    assert_eq!(removed["erasure_pending"], json!(true));
    drop(reader);

    // Opening `a2ui.state_watch` and consuming through the opening boundary
    // completes deferred erasure cleanly.
    let mut stream = local.watch("a2ui.state_watch", json!({}));
    let first = next(&mut stream).await.expect("opening batch").expect("ok");
    assert_eq!(first["surfaceId"], "live_other");
    let boundary = next(&mut stream).await.expect("boundary").expect("ok");
    assert_eq!(boundary, keeper_runtime_api::opening_complete(1));

    let owed: bool = rusqlite::Connection::open(dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')",
            [],
            |r| r.get(0),
        )
        .expect("meta");
    assert!(!owed, "durable wipe marker must clear after state_watch");
    for file in ["a2ui.db", "a2ui.db-wal", "a2ui.db-shm"] {
        let bytes = std::fs::read(dir.path().join("a2ui").join(file)).unwrap_or_default();
        assert!(
            !bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()),
            "{file} must contain zero plaintext bytes"
        );
    }
}

/// L10: Omitting the required `turn` field on `a2ui.typed_keep` is refused at
/// input deserialization with `INVALID_ARGUMENT`, while an unknown or stale
/// `turn` token is refused with `CONFLICT` (`a2ui_typed_owner_changed`).
#[tokio::test]
async fn typed_keep_missing_turn_is_invalid_argument_and_stale_turn_is_conflict() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, local, _) = compose(&store(dir.path()), true);
    local
        .call("a2ui.surface_upsert", upsert("orders"))
        .await
        .expect("create");

    let missing = local
        .call(
            "a2ui.typed_keep",
            json!({"surface_id": "orders", "typed": {}}),
        )
        .await
        .expect_err("omitting turn must fail");
    assert_eq!(missing.code, ErrorCode::InvalidArgument);

    let stale = local
        .call(
            "a2ui.typed_keep",
            json!({"surface_id": "orders", "typed": {}, "turn": 999}),
        )
        .await
        .expect_err("unknown turn must fail");
    assert_eq!(stale.code, ErrorCode::Conflict);
    assert_eq!(stale.reason, "a2ui_typed_owner_changed");
}

/// Wire callers cannot export a panel restored from a saved file carrying the
/// `private` tag (restored surfaces hold no owner token), and wire callers may
/// not pass `/tags` to `a2ui.state_export`.
#[tokio::test]
async fn wire_state_export_cannot_read_private_restored_panel_or_set_tags() {
    let dir = tempfile::tempdir().expect("dir");
    let shared = store(dir.path());
    let (_, local, wire) = compose(&shared, true);

    // Agent creates its own surface and receives an owner token.
    let created = wire
        .call(Door::Mcp, "e1", "a2ui.surface_upsert", upsert("mine"))
        .await
        .expect("mine");
    let token = created["owner_token"]
        .as_str()
        .expect("owner_token")
        .to_owned();

    // Wire caller cannot supply tags on state_export.
    let tagged_err = wire
        .call(
            Door::Mcp,
            "e2",
            "a2ui.state_export",
            json!({
                "surface_id": "mine",
                "owner_token": token,
                "tags": ["private"],
            }),
        )
        .await
        .expect_err("wire must not pass tags");
    assert_eq!(tagged_err.code, ErrorCode::InvalidArgument);

    // Person exports the panel with the `private` tag and restores it beside.
    let exported = local
        .call(
            "a2ui.state_export",
            json!({"surface_id": "mine", "tags": ["private"]}),
        )
        .await
        .expect("person export");
    let saved_text = exported["text"].as_str().expect("saved text").to_owned();
    let restored = local
        .call("a2ui.surface_restore", json!({"text": saved_text}))
        .await
        .expect("person restore");
    let restored_id = restored["surface_id"]
        .as_str()
        .expect("restored surface_id")
        .to_owned();

    // Wire caller cannot reach the restored private panel via state_export,
    // even when presenting another surface's valid owner token.
    let err = wire
        .call(
            Door::Mcp,
            "e3",
            "a2ui.state_export",
            json!({"surface_id": restored_id, "owner_token": token}),
        )
        .await
        .expect_err("restored panel must not be reachable over wire");
    assert_eq!(err.code, ErrorCode::NotFound);
}

/// A2UI/AD-19: the conversation the connection was told of reaches the store
/// with the environment the composition knows, asked for that alone; the
/// person's own dispatcher tells none; and the operation takes the agent's own
/// word, refusing one it has no field for.
#[tokio::test(flavor = "multi_thread")]
async fn the_connections_conversation_is_told_to_the_store() {
    let dir = tempfile::tempdir().expect("dir");
    let store = store(dir.path());
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    let module = A2uiModule::new(Arc::clone(&store)).with_t3_environment(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some("environment-1".to_owned())
    }));
    let modules: Vec<Arc<dyn Module>> = vec![app_module(), Arc::new(module)];
    let (runtime, local) = Runtime::build(info(), modules).expect("starts");
    let host = Arc::new(Host::default());
    host.surfaces.store(true, Ordering::SeqCst);
    let wire = runtime.wire_dispatcher(host);
    let told = wire.from_t3(Some(Arc::from("thread-1")));

    let drawn = |id: &str| {
        let mut input = upsert(id);
        input["origin"] = json!({"agent": "Sedge", "t3_thread": "made-up"});
        input
    };
    let draw = |wire: &WireDispatcher, id: &'static str| {
        let (wire, input) = (wire.clone(), drawn(id));
        async move {
            let answer = wire.call(Door::Mcp, id, "a2ui.surface_upsert", input);
            answer.await.expect("drawn")
        }
    };
    draw(&told, "from_t3").await;
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    draw(&wire, "by_agent").await;
    local
        .call("a2ui.surface_upsert", drawn("by_person"))
        .await
        .expect("drawn");
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "no conversation, no question"
    );

    let mut opening = local.watch("a2ui.state_watch", json!({}));
    let mut origins = std::collections::BTreeMap::new();
    for _ in 0..3 {
        let batch = next(&mut opening).await.expect("a batch").expect("whole");
        let id = batch["surfaceId"].as_str().expect("an id").to_owned();
        origins.insert(id, batch["origin"].clone());
    }
    let by_agent = json!({"told_by": "agent", "agent": "Sedge", "t3_thread": "made-up"});
    assert_eq!(origins["by_agent"], by_agent);
    assert_eq!(origins["by_person"], by_agent);
    assert_eq!(
        origins["from_t3"],
        json!({
            "told_by": "t3",
            "agent": "Sedge",
            "t3_environment": "environment-1",
            "t3_thread": "thread-1",
        })
    );

    let mut more = drawn("more");
    more["origin"]["told_by"] = json!("t3");
    let refused = told
        .call(Door::Mcp, "more", "a2ui.surface_upsert", more)
        .await
        .expect_err("who told it is not the agent's to say");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

/// Story 3.1 at the wire (`WireDispatcher` + `LocalDispatcher` + `OwnerProvider`):
/// - `a2ui.save_ask` obeys `wire.surfaces` (never a proposal), answers `asked`
///   uniformly across `Not now` and person saves, and `a2ui.save_ask_clear` is
///   invisible on the wire;
/// - no right is handed over: agent 1's token does nothing on agent 2's panel
///   drawn from agent 1's exported saved state, and agent 2's does nothing on
///   agent 1's;
/// - what an agent never gets at the wire: typed text, kept states, who is
///   signed in, and that a state was saved on this device alone.
#[tokio::test(flavor = "multi_thread")]
async fn save_ask_handoff_and_wire_secrecy() {
    use keeper_a2ui_api::{OwnerSnapshot, TypedOwner};
    use std::sync::Mutex;

    let dir = tempfile::tempdir().expect("dir");
    let active_owner = Arc::new(Mutex::new(OwnerSnapshot::new(
        TypedOwner::paired("https://secret-hq.example", "alice-real-account"),
        1,
    )));
    let provider_owner = Arc::clone(&active_owner);
    let store = store(dir.path());
    let module = A2uiModule::new(Arc::clone(&store)).with_owner(Arc::new(move || {
        provider_owner.lock().expect("owner").clone()
    }));
    let (runtime, local) =
        Runtime::build(info(), vec![app_module(), Arc::new(module)]).expect("starts");
    let host = Arc::new(Host::default());
    let wire = runtime.wire_dispatcher(Arc::clone(&host) as Arc<dyn WireHost>);

    // `save_ask` is refused while `wire.surfaces` is off.
    let refused = wire
        .call(
            Door::Mcp,
            "off1",
            "a2ui.save_ask",
            json!({"surface_id": "panel_one"}),
        )
        .await
        .expect_err("surfaces off");
    assert_eq!(refused.code, ErrorCode::Refused);
    assert_eq!(refused.reason, keeper_runtime::reason::SURFACES_REFUSED);

    // Switch on: Agent 1 draws `panel_one` with a draft-bound field.
    host.surfaces.store(true, Ordering::SeqCst);
    let mut one_upsert = upsert("panel_one");
    one_upsert["components"] = json!([
        {"id": "root", "component": "Column", "children": ["heading", "note", "send"]},
        {"id": "heading", "component": "Text", "text": {"@path": "/state/title"}},
        {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/draft/note"}},
        {"id": "send", "component": "Button", "label": "Send", "action": {"event": {"name": "send"}}},
    ]);
    one_upsert["state"] = json!({"title": "Morning count", "count": 4});
    let created1 = wire
        .call(Door::Mcp, "a1-create", "a2ui.surface_upsert", one_upsert)
        .await
        .expect("agent 1 creates panel_one");
    let token1 = created1["owner_token"].as_str().expect("token1").to_owned();

    // Person types unsent text under Alice's account.
    let typed_get = local
        .call("a2ui.typed_get", json!({"surface_id": "panel_one"}))
        .await
        .expect("typed_get");
    let turn = typed_get["turn"].as_u64().expect("turn");
    local
        .call(
            "a2ui.typed_keep",
            json!({
                "surface_id": "panel_one",
                "typed": {"/draft/note": "UNSENT_TYPED_SECRET"},
                "turn": turn,
            }),
        )
        .await
        .expect("typed_keep");

    // Agent 1 asks to save; person watches and sees it, agent 1 watches and sees nothing.
    let mut person_watch = local.watch("a2ui.state_watch", json!({}));
    let opening = next(&mut person_watch).await.expect("open").expect("ok");
    assert_eq!(opening["surfaceId"], "panel_one");
    let _boundary = next(&mut person_watch)
        .await
        .expect("boundary")
        .expect("ok");

    let asked = wire
        .call(
            Door::Mcp,
            "a1-ask1",
            "a2ui.save_ask",
            json!({
                "surface_id": "panel_one",
                "owner_token": token1,
                "name": "First sweep",
            }),
        )
        .await
        .expect("save_ask");
    assert_eq!(asked, json!({"surface_id": "panel_one", "status": "asked"}));
    let ask_event = next(&mut person_watch).await.expect("ask").expect("ok");
    assert_eq!(ask_event["saveAsk"]["name"], "First sweep");

    // An agent opening `state_watch` while an ask is standing never sees
    // `saveAsk`, `turn`, `origin`, or `fromSaved` on the wire.
    let mut agent_watch = wire.watch(
        Door::Cli,
        "a2ui.state_watch",
        json!({"surface_id": "panel_one", "owner_token": token1}),
    );
    let agent_opening = next(&mut agent_watch)
        .await
        .expect("agent opening")
        .expect("ok");
    assert_eq!(agent_opening["surfaceId"], "panel_one");
    for person_only in ["saveAsk", "turn", "origin", "fromSaved"] {
        assert!(
            agent_opening.get(person_only).is_none(),
            "agent watch leaked {person_only}: {agent_opening}"
        );
    }
    drop(agent_watch);

    // Wire cannot ask `state_export` for unsent typed text or call any
    // person-only operation (`typed_get`, `kept_list`, `state_keep`, `save_ask_clear`).
    let typed_export_err = wire
        .call(
            Door::Mcp,
            "x-include-typed",
            "a2ui.state_export",
            json!({
                "surface_id": "panel_one",
                "owner_token": token1,
                "include_typed": true,
            }),
        )
        .await
        .expect_err("wire cannot request include_typed");
    assert_eq!(typed_export_err.code, ErrorCode::InvalidArgument);
    let unknown_op = wire
        .call(Door::Mcp, "x-nope", "nope.unknown", json!({}))
        .await
        .expect_err("unknown op");
    for (tag, op, input) in [
        ("x-tg", "a2ui.typed_get", json!({"surface_id": "panel_one"})),
        ("x-kl", "a2ui.kept_list", json!({"surface_id": "panel_one"})),
        (
            "x-sk",
            "a2ui.state_keep",
            json!({"surface_id": "panel_one"}),
        ),
        (
            "x-sc",
            "a2ui.save_ask_clear",
            json!({"surface_id": "panel_one", "not_now": false}),
        ),
    ] {
        let err = wire
            .call(Door::Mcp, tag, op, input)
            .await
            .expect_err("decide op invisible on wire");
        assert_eq!(err, unknown_op, "{op}");
    }

    // Snapshot wire-visible answers BEFORE saving on this device alone.
    let get_before = wire
        .call(
            Door::Mcp,
            "g-before",
            "a2ui.state_get",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("state_get before");
    let snap_before = wire
        .call(
            Door::Mcp,
            "s-before",
            "a2ui.state_snapshot",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("state_snapshot before");
    let poll_before = wire
        .call(
            Door::Mcp,
            "p-before",
            "a2ui.action_poll",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("action_poll before");

    // Person saves on this device alone (`a2ui.state_keep`): clears the ask on person's watch,
    // reveals NOTHING at the wire.
    let kept = local
        .call("a2ui.state_keep", json!({"surface_id": "panel_one"}))
        .await
        .expect("state_keep");
    let kept_id = kept["kept_id"].as_str().expect("kept_id").to_owned();
    let cleared_event = next(&mut person_watch).await.expect("cleared").expect("ok");
    assert!(cleared_event.get("saveAsk").is_none());

    let get_after = wire
        .call(
            Door::Mcp,
            "g-after",
            "a2ui.state_get",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("state_get after");
    let snap_after = wire
        .call(
            Door::Mcp,
            "s-after",
            "a2ui.state_snapshot",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("state_snapshot after");
    let poll_after = wire
        .call(
            Door::Mcp,
            "p-after",
            "a2ui.action_poll",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("action_poll after");
    assert_eq!(get_after, get_before);
    assert_eq!(snap_after, snap_before);
    assert_eq!(poll_after, poll_before);

    // Export over the wire (and check every wire answer) reveals none of:
    // typed text, kept states, who is signed in, or that it was saved on this device.
    let export_wire = wire
        .call(
            Door::Mcp,
            "x-wire",
            "a2ui.state_export",
            json!({"surface_id": "panel_one", "owner_token": token1}),
        )
        .await
        .expect("wire export");
    let all_wire_text = json!([get_after, snap_after, poll_after, export_wire, asked]).to_string();
    for forbidden in [
        "UNSENT_TYPED_SECRET",
        kept_id.as_str(),
        "alice-real-account",
        "secret-hq.example",
        "\"typed\"",
        "\"turn\"",
    ] {
        assert!(
            !all_wire_text.contains(forbidden),
            "wire leaked {forbidden}: {all_wire_text}"
        );
    }

    // Switching signed-in account (Alice -> Bob -> local_unpaired -> unknown) changes
    // nothing an agent sees at the wire.
    for next_owner in [
        OwnerSnapshot::new(
            TypedOwner::paired("https://other-hq.example", "bob-real-account"),
            2,
        ),
        OwnerSnapshot::local_unpaired(3),
        OwnerSnapshot::new(TypedOwner::unknown(), 4),
    ] {
        let epoch = next_owner.epoch;
        *active_owner.lock().expect("owner") = next_owner;
        let ask_again = wire
            .call(
                Door::Mcp,
                &format!("ask-owner-{epoch}"),
                "a2ui.save_ask",
                json!({"surface_id": "panel_one", "owner_token": token1}),
            )
            .await
            .expect("ask under any account");
        assert_eq!(
            ask_again,
            json!({"surface_id": "panel_one", "status": "asked"})
        );
        let snap_now = wire
            .call(
                Door::Mcp,
                &format!("snap-owner-{epoch}"),
                "a2ui.state_snapshot",
                json!({"surface_id": "panel_one", "owner_token": token1}),
            )
            .await
            .expect("snap under any account");
        assert_eq!(snap_now, snap_before);
        let dumped = snap_now.to_string();
        assert!(!dumped.contains("bob-real-account") && !dumped.contains("other-hq.example"));
    }

    // Person clicks `Not now`: agent still gets identical `asked` answer to the
    // byte, even if it deletes `panel_one` and draws it anew under the same id.
    let asked_bytes = serde_json::to_vec(&asked).expect("asked json");
    local
        .call(
            "a2ui.save_ask_clear",
            json!({"surface_id": "panel_one", "not_now": true}),
        )
        .await
        .expect("not_now");
    let asked_after_not_now = wire
        .call(
            Door::Mcp,
            "a1-ask-muted",
            "a2ui.save_ask",
            json!({"surface_id": "panel_one", "owner_token": token1, "name": "Ignored"}),
        )
        .await
        .expect("still answers asked");
    assert_eq!(
        serde_json::to_vec(&asked_after_not_now).expect("json"),
        asked_bytes
    );

    // Drain any prior ask/clear events on `person_watch`, then delete and
    // recreate `panel_one` under the same `surface_id`: `Not now` holds, the
    // person sees no sign, and the agent's answer is identical to the byte.
    let mut fresh_watch = local.watch("a2ui.state_watch", json!({}));
    let _open1 = next(&mut fresh_watch).await.expect("open").expect("ok");
    let _b1 = next(&mut fresh_watch).await.expect("boundary").expect("ok");
    wire.call(
        Door::Mcp,
        "a1-del-recreate",
        "a2ui.surface_delete",
        json!({"surface_id": "panel_one", "owner_token": token1}),
    )
    .await
    .expect("delete panel_one");
    let deleted_ev = next(&mut fresh_watch).await.expect("deleted").expect("ok");
    assert_eq!(deleted_ev["surfaceId"], "panel_one");
    let mut recreated_upsert = upsert("panel_one");
    recreated_upsert["state"] = json!({"title": "Morning count", "count": 4});
    let recreated1 = wire
        .call(
            Door::Mcp,
            "a1-recreate",
            "a2ui.surface_upsert",
            recreated_upsert,
        )
        .await
        .expect("recreate panel_one");
    let token1 = recreated1["owner_token"]
        .as_str()
        .expect("new token1")
        .to_owned();
    let recreated_ev = next(&mut fresh_watch)
        .await
        .expect("recreated")
        .expect("ok");
    assert!(recreated_ev.get("saveAsk").is_none());
    let asked_after_recreate = wire
        .call(
            Door::Mcp,
            "a1-ask-after-recreate",
            "a2ui.save_ask",
            json!({"surface_id": "panel_one", "owner_token": token1, "name": "Nag"}),
        )
        .await
        .expect("asked after recreate");
    assert_eq!(
        serde_json::to_vec(&asked_after_recreate).expect("json"),
        asked_bytes
    );
    // Patch once to emit a fresh event and prove no saveAsk batch preceded it.
    wire.call(
        Door::Mcp,
        "a1-patch-probe",
        "a2ui.state_patch",
        json!({
            "surface_id": "panel_one",
            "owner_token": token1,
            "patches": [{"path": "/state/count", "value": 5}],
        }),
    )
    .await
    .expect("patch probe");
    let next_ev = next(&mut fresh_watch).await.expect("patch ev").expect("ok");
    assert!(next_ev.get("saveAsk").is_none());
    assert!(!next_ev["messages"].as_array().expect("msgs").is_empty());
    drop(fresh_watch);

    // Person exports the saved state (as to a drive file), and Agent 2 continues
    // from that saved state by drawing its own panel `panel_two`.
    let saved_file = local
        .call("a2ui.state_export", json!({"surface_id": "panel_one"}))
        .await
        .expect("person export");
    let saved_json: Value =
        serde_json::from_str(saved_file["text"].as_str().expect("text")).expect("json");
    let created2 = wire
        .call(
            Door::Mcp,
            "a2-create",
            "a2ui.surface_upsert",
            json!({
                "surface_id": "panel_two",
                "title": saved_json["title"],
                "catalog_id": saved_json["catalog_id"],
                "components": saved_json["components"],
                "state": saved_json["state"],
            }),
        )
        .await
        .expect("agent 2 draws its own panel");
    let token2 = created2["owner_token"].as_str().expect("token2").to_owned();
    assert_ne!(token1, token2);

    // No right is handed over: token1 does nothing on panel_two, and token2
    // does nothing on panel_one — exact same NOT_FOUND bytes as an unknown panel.
    let unknown_err = wire
        .call(
            Door::Mcp,
            "u-ref",
            "a2ui.state_get",
            json!({"surface_id": "no_such_panel", "owner_token": token1}),
        )
        .await
        .expect_err("unknown");
    for (label, target, wrong_token) in [
        ("t1-on-p2", "panel_two", token1.as_str()),
        ("t2-on-p1", "panel_one", token2.as_str()),
    ] {
        let cases: [(&str, Value); 7] = [
            (
                "a2ui.save_ask",
                json!({"surface_id": target, "owner_token": wrong_token, "name": "Mine"}),
            ),
            (
                "a2ui.state_get",
                json!({"surface_id": target, "owner_token": wrong_token}),
            ),
            (
                "a2ui.state_snapshot",
                json!({"surface_id": target, "owner_token": wrong_token}),
            ),
            (
                "a2ui.state_export",
                json!({"surface_id": target, "owner_token": wrong_token}),
            ),
            (
                "a2ui.action_poll",
                json!({"surface_id": target, "owner_token": wrong_token}),
            ),
            (
                "a2ui.state_patch",
                json!({
                    "surface_id": target,
                    "owner_token": wrong_token,
                    "patches": [{"path": "/state/count", "value": 99}],
                }),
            ),
            (
                "a2ui.surface_delete",
                json!({"surface_id": target, "owner_token": wrong_token}),
            ),
        ];
        for (i, (op, input)) in cases.into_iter().enumerate() {
            let err = wire
                .call(Door::Mcp, &format!("{label}-{i}"), op, input)
                .await
                .expect_err(&format!("{label} {op} must be refused"));
            assert_eq!(err, unknown_err, "{label} {op}");
        }
        // Upsert with wrong token also gets the exact same NOT_FOUND.
        let mut hijack = upsert(target);
        hijack["owner_token"] = json!(wrong_token);
        let err = wire
            .call(
                Door::Mcp,
                &format!("{label}-upsert"),
                "a2ui.surface_upsert",
                hijack,
            )
            .await
            .expect_err("upsert with wrong token");
        assert_eq!(err, unknown_err, "{label} upsert");
    }
}
