//! E02's trust suite at the dispatcher (A2UI/AD-8, AD-10; E02-REQ-01 …
//! E02-REQ-12): the `present` class, its module wall, the `wire.surfaces`
//! switch, its own rate, no proposal, idempotency and the audit line, over
//! fixture modules and a test host whose policy and clock a test moves.
//! The audit line (E02-REQ-11) is `present_audit.rs`'s: it captures logs,
//! so it runs in a process of its own.

use super::present_common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use keeper_runtime::{
    app_module, parse_policy, reason, Runtime, StartError, BURST_LIMIT, BURST_WINDOW_MS,
    IDEMPOTENCY_ENTRIES, IDEMPOTENCY_MS, MAX_OPEN_PROPOSALS, PRESENT_LIMIT, PRESENT_MODULE,
};
use keeper_runtime_api::{Door, Effect, ErrorCode, Listener, OpenProposals, WirePolicy, WriteMode};
use serde_json::json;

use present_common::{
    fixture, info, surface, wire, A2ui, Bind, Counters, Host, NotesPresent, A2UI_OPS,
};

/// E02-REQ-01, E02-REQ-02: only module `a2ui` may declare `present`.
#[test]
fn only_the_a2ui_module_may_declare_present() {
    let error = match Runtime::build(info(), vec![app_module(), Arc::new(NotesPresent)]) {
        Err(error) => error,
        Ok(_) => panic!("notes declaring present started"),
    };
    assert_eq!(
        error,
        StartError::PresentOutsideA2ui {
            module: "notes".to_owned(),
            id: "notes.draw".to_owned(),
        }
    );
    assert_eq!(error.code(), "present_outside_a2ui");
    assert_eq!(
        error.to_string(),
        "module 'notes' declares present operation 'notes.draw'; only module 'a2ui' may"
    );
    assert_eq!(PRESENT_MODULE, "a2ui");
    // The a2ui module doing the same starts.
    let _ = fixture();
    // A present operation bound as another class is still a mismatch.
    for (bind, class) in [
        (Bind::Read, "read"),
        (Bind::Write, "write"),
        (Bind::Decide, "decide"),
    ] {
        let module = A2ui {
            bind,
            counters: Arc::default(),
        };
        let error = match Runtime::build(info(), vec![app_module(), Arc::new(module)]) {
            Err(error) => error,
            Ok(_) => panic!("present bound as {bind:?} started"),
        };
        assert_eq!(error.code(), "class_mismatch", "{error}");
        assert!(
            error.to_string().ends_with(&format!(
                "declares effect 'present' but bound handler is '{class}'"
            )),
            "{error}"
        );
    }
}

/// E02-REQ-03: `wire.surfaces` is on only for exactly `on`, on the app.
#[test]
fn the_switch_reads_on_only_from_exactly_on_on_the_app() {
    for listener in [Listener::App, Listener::Serve] {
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
            let policy = parse_policy(listener, None, None, None, raw, None);
            assert_eq!(
                policy.surfaces,
                on && listener == Listener::App,
                "{listener:?} {raw:?}"
            );
            assert!(!policy.web);
            assert_eq!(policy.writes, WriteMode::Refuse);
        }
    }
    assert!(!WirePolicy::closed(Listener::App).surfaces);
}

/// E02-REQ-04, E02-REQ-05: off, or on `serve` whatever the flag, a present
/// call is refused before its handler; `describe` says `refused`.
#[tokio::test]
async fn a_present_call_is_refused_while_the_switch_is_off() {
    let fixture = fixture();
    for host in [
        Host::new(Listener::App, WriteMode::Apply, false),
        Host::new(Listener::Serve, WriteMode::Apply, true),
    ] {
        let wire = wire(&fixture, &host);
        let spec = wire.reachable("a2ui.state_patch").expect("reachable");
        for door in [Door::Mcp, Door::Cli] {
            assert_eq!(wire.write_as(door, spec), Some("refused"));
            for (n, id) in A2UI_OPS[..3].iter().map(|s| s.id).enumerate() {
                let error = wire
                    .call(door, &format!("c{n}"), id, surface("orders"))
                    .await
                    .expect_err("refused");
                assert_eq!(error.code, ErrorCode::Refused);
                assert_eq!(error.reason, reason::SURFACES_REFUSED);
            }
        }
    }
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 0);
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    let spec = wire.reachable("a2ui.surface_upsert").expect("reachable");
    for door in [Door::Mcp, Door::Cli] {
        assert_eq!(wire.write_as(door, spec), Some("change"));
    }
    host.set_surfaces(false);
    assert_eq!(wire.write_as(Door::Mcp, spec), Some("refused"));
    // Reads answer whatever the switch.
    let read = wire.reachable("a2ui.state_get").expect("a read");
    assert_eq!(wire.write_as(Door::Mcp, read), None);
    wire.call(Door::Mcp, "r", "a2ui.state_get", surface("orders"))
        .await
        .expect("a read answers with the switch off");
}

/// E02-REQ-06: on, a present call runs as sent through both doors under
/// `refuse` and full proposal caps; nothing is proposed.
#[tokio::test]
async fn a_present_call_is_never_a_proposal() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    *host.open.lock().expect("open") = OpenProposals {
        count: MAX_OPEN_PROPOSALS,
        bytes: 0,
    };
    let wire = wire(&fixture, &host);
    for door in [Door::Mcp, Door::Cli] {
        let answer = wire
            .call(door, "u", "a2ui.surface_upsert", surface("orders"))
            .await
            .expect("runs at once");
        assert_eq!(answer["surface_id"], "orders");
    }
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 2);
    assert_eq!(host.proposed.load(Ordering::SeqCst), 0);
    // A write is still refused under `refuse`.
    let write = wire
        .call(Door::Cli, "w", "notes.put", json!({"text": "x"}))
        .await
        .expect_err("refused");
    assert_eq!(write.reason, reason::WRITES_REFUSED);
}

// The rate test runs more present calls than the burst allows writes, and
// still fewer than the present rate.
const _: () = assert!(BURST_LIMIT + 1 < PRESENT_LIMIT);

/// E02-REQ-07, E02-REQ-08: present calls count against their own rate,
/// never the write burst; replays take no slot; the window slides on the
/// host's clock.
#[tokio::test]
async fn present_calls_have_their_own_rate() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Apply, true);
    let wire = wire(&fixture, &host);
    for n in 0..=BURST_LIMIT {
        wire.call(
            Door::Mcp,
            &format!("p{n}"),
            "a2ui.state_patch",
            surface("orders"),
        )
        .await
        .expect("a present call");
    }
    wire.call(Door::Cli, "w1", "notes.put", json!({"text": "x"}))
        .await
        .expect("the write burst is untouched");
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    for n in (BURST_LIMIT + 1)..PRESENT_LIMIT {
        let door = if n % 2 == 0 { Door::Mcp } else { Door::Cli };
        wire.call(
            door,
            &format!("p{n}"),
            "a2ui.state_patch",
            surface("orders"),
        )
        .await
        .expect("within the rate");
    }
    let ran = fixture.counters.present.load(Ordering::SeqCst);
    assert_eq!(ran, PRESENT_LIMIT);
    for door in [Door::Mcp, Door::Cli] {
        let past = wire
            .call(door, "over", "a2ui.surface_upsert", surface("orders"))
            .await
            .expect_err("past the rate");
        assert_eq!(past.code, ErrorCode::ResourceExhausted);
        assert_eq!(past.reason, reason::PRESENT_RATE);
    }
    // A replay answers its first outcome and takes no slot.
    let replay = wire
        .call(Door::Mcp, "p0", "a2ui.state_patch", surface("orders"))
        .await
        .expect("a replay");
    assert_eq!(replay["revision"], 1);
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), ran);
    host.advance(BURST_WINDOW_MS);
    wire.call(Door::Mcp, "after", "a2ui.state_patch", surface("orders"))
        .await
        .expect("the window slid");
}

/// E02-REQ-09: `action_emit` stays a person's: through each door it is the
/// bytes of an unknown id.
#[tokio::test]
async fn action_emit_is_an_unknown_id_on_the_wire() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Apply, true);
    let wire = wire(&fixture, &host);
    assert!(wire.reachable("a2ui.action_emit").is_none());
    for door in [Door::Mcp, Door::Cli] {
        let unknown = wire
            .call(door, "u", "nope.unknown", surface("orders"))
            .await
            .expect_err("unknown");
        let emit = wire
            .call(door, "e", "a2ui.action_emit", surface("orders"))
            .await
            .expect_err("decide");
        assert_eq!(emit, unknown, "{door:?}");
        assert_eq!(emit.code, ErrorCode::NotFound);
    }
}

/// E02-REQ-10: a create retried with one `call_id` answers the same token
/// inside the window and runs again after it; another input conflicts.
#[tokio::test]
async fn a_create_is_idempotent_by_call_id() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    let first = wire
        .call(
            Door::Mcp,
            "create",
            "a2ui.surface_upsert",
            surface("orders"),
        )
        .await
        .expect("created");
    let again = wire
        .call(
            Door::Mcp,
            "create",
            "a2ui.surface_upsert",
            surface("orders"),
        )
        .await
        .expect("replayed");
    assert_eq!(again["owner_token"], first["owner_token"]);
    let conflict = wire
        .call(Door::Mcp, "create", "a2ui.surface_upsert", surface("other"))
        .await
        .expect_err("another input");
    assert_eq!(conflict.code, ErrorCode::InvalidArgument);
    assert_eq!(conflict.reason, "/call_id");
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 1);
    host.advance(IDEMPOTENCY_MS + 1);
    let later = wire
        .call(
            Door::Mcp,
            "create",
            "a2ui.surface_upsert",
            surface("orders"),
        )
        .await
        .expect("runs again");
    assert_ne!(later["owner_token"], first["owner_token"]);
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 2);
}

/// Review (Neon, 5b0a91cc) MED 3: a dispatcher made over another runtime
/// (`with_runtime`, a composition root's rebinding) keeps the idempotency
/// table: a create replayed after it answers the first token and runs
/// nothing again.
#[tokio::test]
async fn a_replay_after_the_runtime_changes_answers_from_the_table() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    let first = wire
        .call(Door::Mcp, "kept", "a2ui.surface_upsert", surface("orders"))
        .await
        .expect("created");
    let rebound = wire.with_runtime(fixture.runtime.clone());
    assert_eq!(rebound.remembered_commands(), wire.remembered_commands());
    let again = rebound
        .call(Door::Mcp, "kept", "a2ui.surface_upsert", surface("orders"))
        .await
        .expect("replayed");
    assert_eq!(again["owner_token"], first["owner_token"]);
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 1);
}

/// Review 2, minor 4: the table forgets a command [`IDEMPOTENCY_MS`] after
/// it on any later call, a read included, not only on a later command: a
/// remembered input (a presented token among them) stays no longer.
#[tokio::test]
async fn the_idempotency_table_forgets_on_any_call() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    wire.call(Door::Mcp, "c1", "a2ui.surface_upsert", surface("orders"))
        .await
        .expect("created");
    assert_eq!(wire.remembered_commands(), 1);
    host.advance(IDEMPOTENCY_MS + 1);
    wire.call(Door::Cli, "g1", "a2ui.state_get", surface("orders"))
        .await
        .expect("a read");
    assert_eq!(wire.remembered_commands(), 0, "a read forgets it too");
    wire.call(Door::Cli, "u1", "nope.unknown", json!({}))
        .await
        .expect_err("unknown");
    assert_eq!(wire.remembered_commands(), 0);
}

/// Review 2, minor 4: the table never holds more than
/// [`IDEMPOTENCY_ENTRIES`] commands, even right after an insert.
#[tokio::test]
async fn the_idempotency_table_holds_at_most_its_bound() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    for n in 0..=IDEMPOTENCY_ENTRIES {
        if n > 0 && n % PRESENT_LIMIT == 0 {
            // The present rate's window, well inside the table's age.
            host.advance(BURST_WINDOW_MS);
        }
        wire.call(
            Door::Mcp,
            &format!("c{n}"),
            "a2ui.state_patch",
            surface("orders"),
        )
        .await
        .expect("within the rate");
        assert!(
            wire.remembered_commands() <= IDEMPOTENCY_ENTRIES,
            "{n}: {}",
            wire.remembered_commands()
        );
    }
    assert_eq!(wire.remembered_commands(), IDEMPOTENCY_ENTRIES);
}

/// Review 2, minor 5: a `present` call the handler refuses (its input does
/// not decode) passed the dispatcher, so it took a slot of the present rate;
/// one the dispatcher refuses before step 8 takes none.
#[tokio::test]
async fn a_handler_refused_present_call_takes_a_slot() {
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, false);
    let wire = wire(&fixture, &host);
    for n in 0..PRESENT_LIMIT {
        wire.call(
            Door::Mcp,
            &format!("off{n}"),
            "a2ui.state_patch",
            surface("orders"),
        )
        .await
        .expect_err("surfaces_refused");
    }
    host.set_surfaces(true);
    for n in 0..PRESENT_LIMIT {
        let refused = wire
            .call(
                Door::Mcp,
                &format!("bad{n}"),
                "a2ui.state_patch",
                json!({"surface_id": "orders", "unknown": true}),
            )
            .await
            .expect_err("the handler refuses it");
        assert_eq!(refused.code, ErrorCode::InvalidArgument);
    }
    assert_eq!(fixture.counters.present.load(Ordering::SeqCst), 0);
    let past = wire
        .call(Door::Cli, "good", "a2ui.state_patch", surface("orders"))
        .await
        .expect_err("the refused calls spent the rate");
    assert_eq!(past.reason, reason::PRESENT_RATE);
}

/// E02-REQ-12: the composed catalogue's `present` set is exactly the three.
#[test]
fn the_composed_present_set_is_the_three_mutators() {
    let fixture = fixture();
    let present: Vec<&str> = fixture
        .runtime
        .catalogue()
        .into_iter()
        .filter(|spec| spec.effect == Effect::Present)
        .map(|spec| spec.id)
        .collect();
    assert_eq!(
        present,
        [
            "a2ui.state_patch",
            "a2ui.surface_delete",
            "a2ui.surface_upsert"
        ]
    );
}

/// D7: a person's local call mints `Present` with no switch.
#[tokio::test]
async fn the_person_draws_with_no_switch() {
    let counters = Arc::new(Counters::default());
    let (_, local) = Runtime::build(
        info(),
        vec![
            app_module(),
            Arc::new(A2ui {
                bind: Bind::Present,
                counters: Arc::clone(&counters),
            }),
        ],
    )
    .expect("starts");
    local
        .call("a2ui.surface_upsert", surface("orders"))
        .await
        .expect("the person draws");
    assert_eq!(counters.present.load(Ordering::SeqCst), 1);
}

/// CV/AD-7 (story 3.2): `window.show` is the one non-`a2ui` operation allowed
/// to declare `Effect::Present`; it obeys `wire.surfaces`, runs on App/Daemon
/// (never Serve), is never a proposal, and an out-of-reach domain consumes the
/// same `present` rate slot and returns `NOT_FOUND` (`unknown_domain`).
#[tokio::test]
async fn window_show_obeys_present_policy_and_uniform_not_found_rate() {
    use keeper_runtime::WINDOW_SHOW_OP;
    use keeper_runtime_api::{
        Bindings, CallContext, CliHint, Contributions, DomainRef, EdgeFacts, Facts, Kind, Manifest,
        Module, OperationSpec, Present, ProposalForm, ProposalMade, Scope, WireHost,
    };
    use serde::{Deserialize, Serialize};
    use std::sync::Mutex;

    #[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
    struct ShowTarget {
        server: String,
        domain: String,
    }
    #[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
    struct ShowIn {
        target: ShowTarget,
        #[serde(default)]
        node: Option<String>,
    }

    fn show_in_schema() -> schemars::Schema {
        schemars::schema_for!(ShowIn)
    }
    fn val_schema() -> schemars::Schema {
        schemars::schema_for!(serde_json::Value)
    }

    static SHOW_OPS: &[OperationSpec] = &[OperationSpec {
        id: WINDOW_SHOW_OP,
        kind: Kind::Command,
        effect: Effect::Present,
        summary: "show",
        scope: Scope::Domain("/target"),
        private: keeper_runtime_api::Private::CarriesNone,
        proposal: ProposalForm::None,
        input: show_in_schema,
        output: val_schema,
        concise: &[],
        page: None,
        cli: CliHint {
            words: &["window", "show"],
            positional: &[],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }];

    struct WindowShowMod {
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Module for WindowShowMod {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "window",
                requires: &[],
                operations: SHOW_OPS,
                contributions: &Contributions::NONE,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            let calls = Arc::clone(&self.calls);
            bindings.present(
                WINDOW_SHOW_OP,
                move |_: CallContext<Present>, input: ShowIn| {
                    let calls = Arc::clone(&calls);
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        if input.node.as_deref() == Some("missing") {
                            return Err(keeper_runtime_api::OpError::new(
                                ErrorCode::NotFound,
                                reason::UNKNOWN_DOMAIN,
                                reason::UNKNOWN_DOMAIN,
                            ));
                        }
                        Ok(json!({ "status": "shown" }))
                    }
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

    struct ShowHostFixture {
        policy: Mutex<WirePolicy>,
        held: Vec<DomainRef>,
        proposed: std::sync::atomic::AtomicUsize,
    }
    impl ShowHostFixture {
        fn new(
            listener: Listener,
            writes: WriteMode,
            surfaces: bool,
            held: Vec<DomainRef>,
        ) -> Arc<Self> {
            let domains = held.clone();
            Arc::new(Self {
                policy: Mutex::new(WirePolicy {
                    listener,
                    domains,
                    group_domains: Vec::new(),
                    writes,
                    surfaces,
                    web: false,
                }),
                held,
                proposed: std::sync::atomic::AtomicUsize::new(0),
            })
        }
    }
    impl WireHost for ShowHostFixture {
        fn policy(&self) -> WirePolicy {
            self.policy.lock().expect("policy").clone()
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
            1_000_000
        }
        fn open_proposals(&self, _: u64) -> OpenProposals {
            OpenProposals::default()
        }
        fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), keeper_runtime_api::OpError> {
            self.proposed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    let alpha_ref = DomainRef {
        server: "https://hq.example".to_owned(),
        domain: "alpha".to_owned(),
    };
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (runtime, _) = Runtime::build(
        info(),
        vec![
            app_module(),
            Arc::new(WindowShowMod {
                calls: Arc::clone(&calls),
            }),
        ],
    )
    .expect("window.show is allowed to declare Effect::Present");

    // Serve and surfaces-off refuse before the handler runs.
    for host in [
        ShowHostFixture::new(
            Listener::App,
            WriteMode::Apply,
            false,
            vec![alpha_ref.clone()],
        ),
        ShowHostFixture::new(
            Listener::Serve,
            WriteMode::Apply,
            true,
            vec![alpha_ref.clone()],
        ),
    ] {
        let host_dyn: Arc<dyn WireHost> = host;
        let wire = runtime.wire_dispatcher(host_dyn);
        let spec = wire.reachable(WINDOW_SHOW_OP).expect("reachable");
        assert_eq!(wire.write_as(Door::Mcp, spec), Some("refused"));
        let err = wire
            .call(
                Door::Mcp,
                "s0",
                WINDOW_SHOW_OP,
                json!({ "target": { "server": "https://hq.example", "domain": "alpha" }, "node": "n1" }),
            )
            .await
            .expect_err("refused");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, reason::SURFACES_REFUSED);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // On App with wire.surfaces on (even under WriteMode::Refuse): runs at once, never a proposal.
    let host = ShowHostFixture::new(Listener::App, WriteMode::Refuse, true, vec![alpha_ref]);
    let host_dyn: Arc<dyn WireHost> = host.clone();
    let wire = runtime.wire_dispatcher(host_dyn);
    let spec = wire.reachable(WINDOW_SHOW_OP).expect("reachable");
    assert_eq!(wire.write_as(Door::Mcp, spec), Some("change"));
    assert_eq!(wire.write_as(Door::Cli, spec), Some("change"));

    let ok = wire
        .call(
            Door::Mcp,
            "ok-1",
            WINDOW_SHOW_OP,
            json!({ "target": { "server": "https://hq.example", "domain": "alpha" }, "node": "n1" }),
        )
        .await
        .expect("shown");
    assert_eq!(ok, json!({ "status": "shown" }));
    assert_eq!(host.proposed.load(Ordering::SeqCst), 0);

    // Out-of-reach domain and missing node in an in-reach domain return the exact same error.
    let out_of_reach = wire
        .call(
            Door::Mcp,
            "nf-1",
            WINDOW_SHOW_OP,
            json!({ "target": { "server": "https://hq.example", "domain": "beta" }, "node": "n1" }),
        )
        .await
        .expect_err("out of reach");
    let missing_node = wire
        .call(
            Door::Mcp,
            "nf-2",
            WINDOW_SHOW_OP,
            json!({ "target": { "server": "https://hq.example", "domain": "alpha" }, "node": "missing" }),
        )
        .await
        .expect_err("missing node");
    assert_eq!(out_of_reach, missing_node);
    assert_eq!(out_of_reach.code, ErrorCode::NotFound);
    assert_eq!(out_of_reach.reason, reason::UNKNOWN_DOMAIN);

    // Out-of-reach domain calls spend the present rate identically to in-reach calls.
    // We already made 3 calls (ok-1, nf-1, nf-2); fill the rest of PRESENT_LIMIT with out-of-reach.
    for i in 3..PRESENT_LIMIT {
        let err = wire
            .call(
                Door::Mcp,
                &format!("probe-{i}"),
                WINDOW_SHOW_OP,
                json!({ "target": { "server": "https://hq.example", "domain": "beta" }, "node": "n1" }),
            )
            .await
            .expect_err("not found");
        assert_eq!(err.code, ErrorCode::NotFound);
    }
    let throttled = wire
        .call(
            Door::Mcp,
            "over-limit",
            WINDOW_SHOW_OP,
            json!({ "target": { "server": "https://hq.example", "domain": "alpha" }, "node": "n1" }),
        )
        .await
        .expect_err("rate limited");
    assert_eq!(throttled.code, ErrorCode::ResourceExhausted);
    assert_eq!(throttled.reason, reason::PRESENT_RATE);
}
