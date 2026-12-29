//! The `link` module (KD/AD-8, story D1.3): `link.resolve` through the local
//! and the wire dispatcher — a bound domain's target with its server, an
//! unknown domain, a refused link, the wire's reach (an unlisted domain and an
//! unknown one answer the same bytes) — and no link reaching anything but a
//! read (E01-REQ-15, INV-10).

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use keeper_app_api::DomainVm;
use keeper_link_api::{node_link, view_link, INVALID_LINK};
use keeper_runtime::{app_module, link_module, AppInfo, Runtime, WireDispatcher};
use keeper_runtime_api::{
    Bindings, CliHint, Contributions, DomainRef, Door, EdgeFacts, Effect, ErrorCode, Facts, Kind,
    Listener, Manifest, Module, OpError, OpenProposals, OperationSpec, ProposalForm, ProposalMade,
    Scope, WireHost, WirePolicy, WriteMode,
};
use serde_json::{json, Value};

const SERVER: &str = "https://hq.example";
const OTHER_SERVER: &str = "https://other.example";

/// The shared vectors, read from the repository at build.
const VECTORS: &str = include_str!("../../../../../syncular/link.vectors.json");

fn info() -> AppInfo {
    AppInfo {
        version: "0.13.1".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: "0000".to_owned(),
        module_digests: std::collections::BTreeMap::new(),
        domains: vec![
            DomainVm {
                server: SERVER.to_owned(),
                domain: "tgdrive".to_owned(),
            },
            DomainVm {
                server: SERVER.to_owned(),
                domain: "teamdrive".to_owned(),
            },
            DomainVm {
                server: OTHER_SERVER.to_owned(),
                domain: "neuradrive".to_owned(),
            },
        ],
        reserved_actions: Vec::new(),
    }
}

fn schema<T: schemars::JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

const fn op(id: &'static str, kind: Kind, effect: Effect) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary: "counting fixture",
        scope: Scope::App,
        private: keeper_runtime_api::Private::CarriesNone,
        proposal: ProposalForm::None,
        input: schema::<Value>,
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

/// A module whose every non-read handler counts its calls.
static COUNT_OPS: &[OperationSpec] = &[
    op("count.read", Kind::Query, Effect::Read),
    op("count.write", Kind::Command, Effect::Write),
    op("count.decide", Kind::Command, Effect::Decide),
    op("count.secret", Kind::Command, Effect::Secret),
];

struct Counting {
    non_reads: Arc<AtomicUsize>,
}

/// The one module that may declare a `present` operation (A2UI/AD-8): its
/// `present` handler counts too.
static PRESENT_OPS: &[OperationSpec] = &[op("a2ui.draw", Kind::Command, Effect::Present)];

struct CountingA2ui {
    non_reads: Arc<AtomicUsize>,
}

impl Module for CountingA2ui {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "a2ui",
            requires: &[],
            operations: PRESENT_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let hits = Arc::clone(&self.non_reads);
        bindings.present("a2ui.draw", move |_ctx, _: Value| {
            hits.fetch_add(1, Ordering::SeqCst);
            async move { Ok(json!({})) }
        });
    }
}

impl Module for Counting {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "count",
            requires: &[],
            operations: COUNT_OPS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        bindings.read("count.read", |_ctx, _: Value| async move { Ok(json!({})) });
        let hits = Arc::clone(&self.non_reads);
        bindings.write("count.write", move |_ctx, _: Value| {
            hits.fetch_add(1, Ordering::SeqCst);
            async move { Ok(json!({})) }
        });
        let hits = Arc::clone(&self.non_reads);
        bindings.decide("count.decide", move |_ctx, _: Value| {
            hits.fetch_add(1, Ordering::SeqCst);
            async move { Ok(json!({})) }
        });
        let hits = Arc::clone(&self.non_reads);
        bindings.secret("count.secret", move |_ctx, _: Value| {
            hits.fetch_add(1, Ordering::SeqCst);
            async move { Ok(json!({})) }
        });
    }
}

/// A host holding `tgdrive` and `teamdrive` on [`SERVER`] and `neuradrive` on
/// [`OTHER_SERVER`], listing only `tgdrive` and `neuradrive`.
struct Host {
    proposed: Mutex<usize>,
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
            domains: vec![
                DomainRef::new(SERVER, "tgdrive"),
                DomainRef::new(OTHER_SERVER, "neuradrive"),
            ],
            group_domains: Vec::new(),
            writes: WriteMode::Apply,
            surfaces: true,
            // The browser door is open (KD/AD-6): `link.resolve` is a read
            // there too, under the same reach.
            web: true,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        vec![
            DomainRef::new(SERVER, "tgdrive"),
            DomainRef::new(SERVER, "teamdrive"),
            DomainRef::new(OTHER_SERVER, "neuradrive"),
        ]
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
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        *self.proposed.lock().expect("proposed") += 1;
        Ok(())
    }
}

struct Composed {
    runtime: Runtime,
    local: keeper_runtime::LocalDispatcher,
    wire: WireDispatcher,
    non_reads: Arc<AtomicUsize>,
}

fn composed() -> Composed {
    let non_reads = Arc::new(AtomicUsize::new(0));
    let (runtime, local) = Runtime::build(
        info(),
        vec![
            app_module(),
            link_module(),
            Arc::new(Counting {
                non_reads: Arc::clone(&non_reads),
            }),
            Arc::new(CountingA2ui {
                non_reads: Arc::clone(&non_reads),
            }),
        ],
    )
    .expect("the composition starts");
    let host: Arc<dyn WireHost> = Arc::new(Host {
        proposed: Mutex::new(0),
    });
    let wire = runtime.wire_dispatcher(host);
    Composed {
        runtime,
        local,
        wire,
        non_reads,
    }
}

fn input(link: &str) -> Value {
    json!({ "link": link })
}

/// E01-REQ-11: a bound domain's node, path and view-with-focus targets carry
/// the bound pair's server, for a local caller; an app link answers its kind
/// only.
#[tokio::test]
async fn a_local_caller_resolves_a_bound_domain_with_its_server() {
    let c = composed();
    let node = c
        .local
        .call("link.resolve", input(&node_link("tgdrive", "01JFX")))
        .await
        .expect("resolves");
    assert_eq!(
        node,
        json!({"kind": "node", "server": SERVER, "domain": "tgdrive", "node": "01JFX"})
    );
    let path = c
        .local
        .call(
            "link.resolve",
            input("keeper://d/neuradrive/path/notes/journal/2026/harbor-walk.md"),
        )
        .await
        .expect("resolves");
    assert_eq!(
        path,
        json!({"kind": "path", "server": OTHER_SERVER, "domain": "neuradrive",
               "path": "notes/journal/2026/harbor-walk.md"})
    );
    let view = c
        .local
        .call(
            "link.resolve",
            input(&view_link("journey", Some(&node_link("teamdrive", "x")))),
        )
        .await
        .expect("resolves");
    assert_eq!(
        view,
        json!({"kind": "view", "view": "journey",
               "focus": {"kind": "node", "server": SERVER, "domain": "teamdrive", "node": "x"}})
    );
    let app = c
        .local
        .call("link.resolve", input("keeper://voice/talk"))
        .await
        .expect("resolves");
    assert_eq!(app, json!({"kind": "app_link"}));
}

/// E01-REQ-12: a domain the runtime does not bind is the graph's
/// `NOT_FOUND` `unknown_domain`, as a node link and as a view's focus.
#[tokio::test]
async fn a_local_caller_meets_an_unknown_domain() {
    let c = composed();
    for link in [
        node_link("elsewhere", "x"),
        view_link("journey", Some(&node_link("elsewhere", "x"))),
    ] {
        let error = c
            .local
            .call("link.resolve", input(&link))
            .await
            .expect_err("unknown");
        assert_eq!(error.code, ErrorCode::NotFound, "{link}");
        assert_eq!(error.reason, "unknown_domain", "{link}");
    }
}

/// E01-REQ-10: a refused link is `INVALID_ARGUMENT` `invalid_link` for every
/// caller, and its detail never repeats the link.
#[tokio::test]
async fn a_refused_link_is_invalid_link_for_every_caller() {
    let c = composed();
    let link = "keeper://d/tgdrive/path/notes/../secrets";
    let local = c
        .local
        .call("link.resolve", input(link))
        .await
        .expect_err("refused");
    for door in [Door::Cli, Door::Mcp, Door::Web] {
        let wire = c
            .wire
            .call(door, "c-invalid", "link.resolve", input(link))
            .await
            .expect_err("refused");
        assert_eq!(wire, local, "{door:?}");
    }
    assert_eq!(local.code, ErrorCode::InvalidArgument);
    assert_eq!(local.reason, INVALID_LINK);
    assert!(!local.detail.contains("secrets"), "{}", local.detail);
}

/// E01-REQ-12, OKR-3: through every door (the browser's included) the target's server is the
/// visible set's; a bound but unlisted domain, an unknown one and a focus on
/// either answer what an unknown domain answers.
#[tokio::test]
async fn a_wire_caller_reaches_its_visible_set_only() {
    let c = composed();
    for door in [Door::Cli, Door::Mcp, Door::Web] {
        let listed = c
            .wire
            .call(
                door,
                "c1",
                "link.resolve",
                input(&node_link("tgdrive", "x")),
            )
            .await
            .expect("a listed domain");
        assert_eq!(
            listed,
            json!({"kind": "node", "server": SERVER, "domain": "tgdrive", "node": "x"})
        );
        let unknown = c
            .wire
            .call(
                door,
                "c2",
                "link.resolve",
                input(&node_link("elsewhere", "x")),
            )
            .await
            .expect_err("an unknown domain");
        assert_eq!(unknown.code, ErrorCode::NotFound);
        for link in [
            // Bound here, not listed.
            node_link("teamdrive", "x"),
            "keeper://d/teamdrive/path/notes".to_owned(),
            view_link("journey", Some(&node_link("teamdrive", "x"))),
            view_link("journey", Some(&node_link("elsewhere", "x"))),
        ] {
            let error = c
                .wire
                .call(door, "c3", "link.resolve", input(&link))
                .await
                .expect_err("out of reach");
            assert_eq!(error, unknown, "{link} over {door:?}");
        }
        let app = c
            .wire
            .call(door, "c4", "link.resolve", input("keeper://setup?d=eyJ9"))
            .await
            .expect("an app link");
        assert_eq!(app, json!({"kind": "app_link"}));
    }
}

/// E01-REQ-15, INV-10: every vector link, resolved as the person and
/// through every door, reaches no handler but a read.
#[tokio::test]
async fn no_link_reaches_anything_but_a_read() {
    let c = composed();
    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors");
    let mut links: Vec<String> = Vec::new();
    for group in ["accept", "refuse", "builders"] {
        for entry in vectors[group].as_array().expect("a group") {
            links.push(entry["link"].as_str().expect("a link").to_owned());
        }
    }
    assert!(links.len() > 80, "{}", links.len());
    let reads_before = c.runtime.wire_handler_calls();
    for (i, link) in links.iter().enumerate() {
        let _ = c.local.call("link.resolve", input(link)).await;
        for door in [Door::Cli, Door::Mcp, Door::Web] {
            let _ = c
                .wire
                .call(door, &format!("c{i}"), "link.resolve", input(link))
                .await;
        }
    }
    assert_eq!(c.non_reads.load(Ordering::SeqCst), 0);
    // Every wire call reached the one read handler, `link.resolve`.
    assert_eq!(
        c.runtime.wire_handler_calls() - reads_before,
        u64::try_from(links.len() * 3).expect("fits")
    );
    // And the counting module does count what does reach it.
    c.local
        .call("count.write", json!({}))
        .await
        .expect("a write");
    assert_eq!(c.non_reads.load(Ordering::SeqCst), 1);
    c.local
        .call("a2ui.draw", json!({}))
        .await
        .expect("a present");
    assert_eq!(c.non_reads.load(Ordering::SeqCst), 2);
}
