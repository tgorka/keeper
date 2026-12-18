//! E02's trust suite at the dispatcher (A2UI/AD-8, AD-10; E02-REQ-01 …
//! E02-REQ-12): the `present` class, its module wall, the `wire.surfaces`
//! switch, its own rate, no proposal, idempotency and the audit line, over
//! fixture modules and a test host whose policy and clock a test moves.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use keeper_runtime::{
    app_module, parse_policy, reason, AppInfo, Runtime, StartError, WireDispatcher, BURST_LIMIT,
    BURST_WINDOW_MS, IDEMPOTENCY_ENTRIES, IDEMPOTENCY_MS, MAX_OPEN_PROPOSALS, PRESENT_LIMIT,
    PRESENT_MODULE,
};
use keeper_runtime_api::{
    Bindings, CallContext, CliHint, Contributions, Decide, DomainRef, Door, EdgeFacts, Effect,
    ErrorCode, Facts, Kind, Listener, Manifest, Module, OpError, OpenProposals, OperationSpec,
    Present, ProposalForm, ProposalMade, Read, Scope, WireHost, WirePolicy, Write, WriteMode,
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
static A2UI_OPS: &[OperationSpec] = &[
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
enum Bind {
    Present,
    Read,
    Write,
    Decide,
}

#[derive(Default)]
struct Counters {
    present: AtomicUsize,
    revision: AtomicU64,
}

struct A2ui {
    bind: Bind,
    counters: Arc<Counters>,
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
struct NotesPresent;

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
struct Host {
    policy: Mutex<WirePolicy>,
    clock: AtomicU64,
    open: Mutex<OpenProposals>,
    proposed: AtomicUsize,
}

impl Host {
    fn new(listener: Listener, writes: WriteMode, surfaces: bool) -> Arc<Self> {
        Arc::new(Self {
            policy: Mutex::new(WirePolicy {
                listener,
                domains: Vec::new(),
                writes,
                surfaces,
            }),
            clock: AtomicU64::new(1_000_000),
            open: Mutex::new(OpenProposals::default()),
            proposed: AtomicUsize::new(0),
        })
    }

    fn set_surfaces(&self, on: bool) {
        self.policy.lock().expect("policy").surfaces = on;
    }

    fn advance(&self, ms: u64) {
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

fn info() -> AppInfo {
    AppInfo {
        version: "0.13.1".to_string(),
        build: "test".to_string(),
        snapshot_digest: "0000".to_string(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

struct Fixture {
    runtime: Runtime,
    counters: Arc<Counters>,
    puts: Arc<AtomicUsize>,
}

fn fixture() -> Fixture {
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

fn wire(fixture: &Fixture, host: &Arc<Host>) -> WireDispatcher {
    let host: Arc<dyn WireHost> = host.clone();
    fixture.runtime.wire_dispatcher(host)
}

fn surface(id: &str) -> Value {
    json!({"surface_id": id})
}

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
            let policy = parse_policy(listener, None, None, raw);
            assert_eq!(
                policy.surfaces,
                on && listener == Listener::App,
                "{listener:?} {raw:?}"
            );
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

/// A `tracing` writer into a shared buffer.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("buffer").write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// E02-REQ-11: each `a2ui.*` wire line names the answer's surface and
/// revision (empty for none) and never a token or an input value.
#[tokio::test]
async fn the_audit_line_names_surface_and_revision_only() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    let created = wire
        .call(
            Door::Mcp,
            "c1",
            "a2ui.surface_upsert",
            json!({"surface_id": "orders", "state": {"secret": "PLAINTEXT_STATE"},
                   "owner_token": "PRESENTED_TOKEN"}),
        )
        .await
        .expect("created");
    let token = created["owner_token"].as_str().expect("token").to_owned();
    wire.call(Door::Cli, "g1", "a2ui.state_get", surface("orders"))
        .await
        .expect("read");
    host.set_surfaces(false);
    wire.call(Door::Mcp, "c2", "a2ui.state_patch", surface("refused_one"))
        .await
        .expect_err("refused");
    wire.call(Door::Cli, "w", "notes.put", json!({"text": "NOTE_TEXT"}))
        .await
        .expect_err("refused");
    let text = String::from_utf8(captured.0.lock().expect("buffer").clone()).expect("utf-8");
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("wire call")).collect();
    assert_eq!(lines.len(), 4, "{text}");
    let a2ui: Vec<&&str> = lines.iter().filter(|l| l.contains("a2ui.")).collect();
    assert_eq!(a2ui.len(), 3, "{text}");
    for line in &a2ui {
        assert!(line.contains("surface="), "{line}");
        assert!(line.contains("revision="), "{line}");
    }
    assert!(
        a2ui[0].contains("surface=\"orders\"") && a2ui[0].contains("revision=\"1\""),
        "{}",
        a2ui[0]
    );
    assert!(a2ui[1].contains("revision=\"7\""), "{}", a2ui[1]);
    assert!(
        a2ui[2].contains("surface=\"\"") && a2ui[2].contains("revision=\"\""),
        "{}",
        a2ui[2]
    );
    assert!(
        !a2ui[2].contains("refused_one"),
        "the input is never read: {}",
        a2ui[2]
    );
    let notes = lines
        .iter()
        .find(|l| l.contains("notes.put"))
        .expect("notes");
    assert!(!notes.contains("surface="), "{notes}");
    for secret in [
        token.as_str(),
        "PRESENTED_TOKEN",
        "PLAINTEXT_STATE",
        "NOTE_TEXT",
    ] {
        assert!(!text.contains(secret), "{secret} logged: {text}");
    }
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
