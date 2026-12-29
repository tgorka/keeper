//! A read goes out only of rows in which nothing was marked private while it was made: it is made
//! again where something was, and refused with its own reason while more is known to come.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_app_api::DomainVm;
use keeper_runtime::{app_module, AppInfo, Runtime, WireDispatcher};
use keeper_runtime_api::{
    Addressed, Bindings, CliHint, Contributions, DomainRef, Door, EdgeFacts, Effect, ErrorCode,
    Facts, Kind, Listener, Manifest, Module, OpError, OpenProposals, OperationSpec, Private,
    ProposalForm, ProposalMade, Reply, Scope, Settled, Unsettled, WireHost, WirePolicy,
};
use serde_json::{json, Value};

const SERVER: &str = "https://hq.example";

fn schema() -> schemars::Schema {
    schemars::json_schema!({"type": "object", "properties": {"target": {}, "fails": {}}})
}

static READ: &[OperationSpec] = &[OperationSpec {
    id: "shelf.read",
    kind: Kind::Query,
    effect: Effect::Read,
    summary: "fixture",
    scope: Scope::Domain("/target"),
    private: Private::LeavesOut,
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
}];

/// Answers with how often it was read.
struct Shelf(Arc<AtomicUsize>);

impl Module for Shelf {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "shelf",
            requires: &[],
            operations: READ,
            contributions: &Contributions::NONE,
        }
    }
    fn bind(&self, bindings: &mut Bindings) {
        let reads = Arc::clone(&self.0);
        bindings.read("shelf.read", move |_ctx, input: Value| {
            let read = reads.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                match input.get("fails") {
                    Some(_) => Err(OpError::new(ErrorCode::NotFound, "gone", "gone")),
                    None => Ok(json!({ "read": read })),
                }
            }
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

/// What each look finds, in order, and afterwards that all is well.
struct Host(Mutex<VecDeque<Result<bool, Unsettled>>>);

impl WireHost for Host {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            domains: vec![DomainRef::new(SERVER, "mine")],
            ..WirePolicy::closed(Listener::App)
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        vec![DomainRef::new(SERVER, "mine")]
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Ok(())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(NoFacts)
    }
    fn names_private(&self, _: &Addressed, _: &Value, _: bool) -> Result<bool, Unsettled> {
        Ok(false)
    }
    fn settled(
        &self,
        _: &Addressed,
        _: Option<&Settled>,
        patience: Duration,
    ) -> Result<Settled, Unsettled> {
        let mut script = self.0.lock().expect("the script");
        if patience.is_zero() && matches!(script.front(), Some(Err(Unsettled::Behind))) {
            return Err(Unsettled::Behind);
        }
        let found = script.pop_front();
        found.unwrap_or(Ok(false)).map(|is_broken| Settled {
            is_broken,
            ..Settled::nothing()
        })
    }
    fn without_private(&self, _: &Addressed, answer: Value) -> Result<Option<Value>, Unsettled> {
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
        Ok(())
    }
}

/// What a caller hears where the looks find `found`, and how often it was read for that.
async fn asked(found: &[Result<bool, Unsettled>], input: Value) -> (Reply, usize) {
    let reads = Arc::new(AtomicUsize::new(0));
    let info = AppInfo {
        version: "1".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: vec![DomainVm {
            server: SERVER.to_owned(),
            domain: "mine".to_owned(),
        }],
        reserved_actions: Vec::new(),
    };
    let modules: Vec<Arc<dyn Module>> = vec![app_module(), Arc::new(Shelf(Arc::clone(&reads)))];
    let (runtime, _local) = Runtime::build(info, modules).expect("it starts");
    let host = Host(Mutex::new(found.iter().copied().collect()));
    let wire: WireDispatcher = runtime.wire_dispatcher(Arc::new(host));
    let answer = wire.call(Door::Mcp, "one", "shelf.read", input).await;
    (answer, reads.load(Ordering::SeqCst))
}

fn input() -> Value {
    json!({"target": {"server": SERVER, "domain": "mine"}})
}

const WELL: Result<bool, Unsettled> = Ok(false);

#[tokio::test(flavor = "multi_thread")]
async fn a_read_is_made_again_where_something_was_marked_meanwhile() {
    let (answer, reads) = asked(&[WELL, WELL], input()).await;
    assert_eq!((answer.expect("an answer"), reads), (json!({"read": 1}), 1));

    // Before it, and after it: a mark came. Then before the second, and after that all is well.
    let (answer, reads) = asked(&[WELL, Err(Unsettled::Moved), WELL, WELL], input()).await;
    assert_eq!((answer.expect("an answer"), reads), (json!({"read": 2}), 2));

    // Something in it was put off, and it may have taken that for nothing being there.
    let (answer, reads) = asked(&[WELL, Ok(true), WELL], input()).await;
    assert_eq!((answer.expect("an answer"), reads), (json!({"read": 2}), 2));

    // What is wrong with the question itself is said at once.
    let mut wrong = input();
    wrong["fails"] = json!(true);
    let (answer, reads) = asked(&[WELL, WELL], wrong).await;
    assert_eq!(
        (answer.expect_err("gone").reason.as_str(), reads),
        ("gone", 1)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_is_refused_while_more_is_to_come() {
    let behind = Err(Unsettled::Behind);
    let still = |answer: Reply| {
        let error = answer.expect_err("no answer");
        assert_eq!(
            (error.reason.as_str(), error.retryable),
            ("still_fetching", true)
        );
    };
    let (answer, reads) = asked(&[behind], input()).await;
    still(answer);
    assert_eq!(reads, 0, "nothing is read");
    let (answer, reads) = asked(&[WELL, behind], input()).await;
    still(answer);
    assert_eq!(reads, 1, "what was read does not go out");

    // Marks that go on coming end it after a few tries.
    let moved = Err(Unsettled::Moved);
    let (answer, reads) = asked(&[WELL, moved, WELL, moved, WELL, moved], input()).await;
    assert_eq!(answer.expect_err("no answer").reason, "marks_moved");
    assert_eq!(reads, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn notes_vaults_omits_behind_vaults_and_refuses_when_none_left() {
    static VAULTS_OP: &[OperationSpec] = &[OperationSpec {
        id: "notes.vaults",
        kind: Kind::Query,
        effect: Effect::Read,
        summary: "fixture",
        scope: Scope::App,
        private: Private::LeavesOut,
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
    }];

    struct VaultsMod(Value);
    impl Module for VaultsMod {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "notes",
                requires: &[],
                operations: VAULTS_OP,
                contributions: &Contributions::NONE,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            let reply = self.0.clone();
            bindings.read("notes.vaults", move |_ctx, _: Value| {
                let reply = reply.clone();
                async move { Ok(reply) }
            });
        }
    }

    struct VaultHost {
        behind_vault: String,
    }
    impl WireHost for VaultHost {
        fn policy(&self) -> WirePolicy {
            WirePolicy {
                domains: vec![DomainRef::new(SERVER, "mine")],
                ..WirePolicy::closed(Listener::App)
            }
        }
        fn held(&self) -> Vec<DomainRef> {
            vec![DomainRef::new(SERVER, "mine")]
        }
        fn vaults(&self) -> Vec<String> {
            vec!["local-ok".to_owned(), self.behind_vault.clone()]
        }
        fn eligible(&self, _: &DomainRef) -> Result<(), String> {
            Ok(())
        }
        fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
            Box::new(NoFacts)
        }
        fn names_private(&self, _: &Addressed, _: &Value, _: bool) -> Result<bool, Unsettled> {
            Ok(false)
        }
        fn settled(
            &self,
            place: &Addressed,
            _: Option<&Settled>,
            _: Duration,
        ) -> Result<Settled, Unsettled> {
            match place {
                Addressed::Vault(id) if id == &self.behind_vault => Err(Unsettled::Behind),
                _ => Ok(Settled::nothing()),
            }
        }
        fn without_private(
            &self,
            _: &Addressed,
            answer: Value,
        ) -> Result<Option<Value>, Unsettled> {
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
            Ok(())
        }
    }

    let make = |reply: Value| {
        let info = AppInfo {
            version: "1".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: std::collections::BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let modules: Vec<Arc<dyn Module>> = vec![app_module(), Arc::new(VaultsMod(reply))];
        let (runtime, _) = Runtime::build(info, modules).expect("starts");
        runtime.wire_dispatcher(Arc::new(VaultHost {
            behind_vault: "files-behind".to_owned(),
        }))
    };

    // Mixed: healthy vault stays, behind vault is omitted without stalling.
    let wire = make(json!({
        "vaults": [
            {"id": "local-ok", "name": "Local", "notes": 3},
            {"id": "files-behind", "name": "Behind", "notes": 9}
        ]
    }));
    let started = std::time::Instant::now();
    let out = wire
        .call(Door::Mcp, "v1", "notes.vaults", json!({}))
        .await
        .expect("mixed vaults");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "mixed notes.vaults stalled behind a behind vault: {:?}",
        started.elapsed()
    );
    let listed = out["vaults"].as_array().expect("array");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], "local-ok");

    // Only behind vault: refuses with still_fetching rather than returning an empty list.
    let wire = make(json!({
        "vaults": [{"id": "files-behind", "name": "Behind", "notes": 9}]
    }))
    .with_patience(Duration::from_millis(50));
    let err = wire
        .call(Door::Mcp, "v2", "notes.vaults", json!({}))
        .await
        .expect_err("all behind refuses");
    assert_eq!(err.reason, "still_fetching");
}

/// An already-committed write is sealed rather than falsely refused with
/// `still_fetching` if the replica falls behind right after the handler commits.
#[tokio::test]
async fn a_committed_write_is_sealed_not_refused_when_behind_after_commit() {
    use keeper_runtime_api::WriteMode;

    static WRITE: &[OperationSpec] = &[OperationSpec {
        id: "shelf.write",
        kind: Kind::Command,
        effect: Effect::Write,
        summary: "fixture",
        scope: Scope::Domain("/target"),
        private: Private::LeavesOut,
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
    }];

    struct WriteShelf(Arc<AtomicUsize>);
    impl Module for WriteShelf {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "shelf",
                requires: &[],
                operations: WRITE,
                contributions: &Contributions::NONE,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            let writes = Arc::clone(&self.0);
            bindings.write("shelf.write", move |_ctx, _: Value| {
                writes.fetch_add(1, Ordering::SeqCst);
                async move { Ok(json!({"ok": true, "secret_note": "private-body"})) }
            });
        }
    }

    struct BehindAfterWriteHost;
    impl WireHost for BehindAfterWriteHost {
        fn policy(&self) -> WirePolicy {
            WirePolicy {
                domains: vec![DomainRef::new(SERVER, "mine")],
                writes: WriteMode::Apply,
                ..WirePolicy::closed(Listener::App)
            }
        }
        fn held(&self) -> Vec<DomainRef> {
            vec![DomainRef::new(SERVER, "mine")]
        }
        fn eligible(&self, _: &DomainRef) -> Result<(), String> {
            Ok(())
        }
        fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
            Box::new(NoFacts)
        }
        fn names_private(&self, _: &Addressed, _: &Value, _: bool) -> Result<bool, Unsettled> {
            Ok(false)
        }
        fn settled(
            &self,
            _: &Addressed,
            _: Option<&Settled>,
            _: Duration,
        ) -> Result<Settled, Unsettled> {
            Ok(Settled::nothing())
        }
        fn without_private(&self, _: &Addressed, _: Value) -> Result<Option<Value>, Unsettled> {
            Err(Unsettled::Behind)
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
            Ok(())
        }
    }

    let writes = Arc::new(AtomicUsize::new(0));
    let info = AppInfo {
        version: "1".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (runtime, _) = Runtime::build(
        info,
        vec![app_module(), Arc::new(WriteShelf(Arc::clone(&writes)))],
    )
    .expect("starts");
    let wire = runtime.wire_dispatcher(Arc::new(BehindAfterWriteHost));
    let out = wire
        .call(
            Door::Cli,
            "w1",
            "shelf.write",
            json!({"target": {"server": SERVER, "domain": "mine"}}),
        )
        .await
        .expect("committed write is sealed, never falsely refused");
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert_eq!(out, json!({"ok": true}));
}

/// If a stream yields an error while its domain is behind, `Reached` suppresses
/// it and waits until settled rather than ending the stream prematurely.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_err_while_behind_is_suppressed_until_settled() {
    use std::sync::atomic::AtomicBool;

    static STREAM: &[OperationSpec] = &[OperationSpec {
        id: "shelf.watch",
        kind: Kind::Stream,
        effect: Effect::Read,
        summary: "fixture",
        scope: Scope::Domain("/target"),
        private: Private::LeavesOut,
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
    }];

    struct SeqStream(VecDeque<Reply>);
    impl futures_core::Stream for SeqStream {
        type Item = Reply;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.0.pop_front())
        }
    }

    struct WatchShelf;
    impl Module for WatchShelf {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "shelf",
                requires: &[],
                operations: STREAM,
                contributions: &Contributions::NONE,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            bindings.stream("shelf.watch", move |_ctx, _: Value| {
                Box::pin(SeqStream(VecDeque::from([
                    Err(OpError::new(
                        ErrorCode::Unavailable,
                        "still_fetching",
                        "fetching",
                    )),
                    Ok(json!({"tick": 2})),
                ])))
            });
        }
    }

    struct ToggleHost(Arc<AtomicBool>);
    impl WireHost for ToggleHost {
        fn policy(&self) -> WirePolicy {
            WirePolicy {
                domains: vec![DomainRef::new(SERVER, "mine")],
                ..WirePolicy::closed(Listener::App)
            }
        }
        fn held(&self) -> Vec<DomainRef> {
            vec![DomainRef::new(SERVER, "mine")]
        }
        fn eligible(&self, _: &DomainRef) -> Result<(), String> {
            Ok(())
        }
        fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
            Box::new(NoFacts)
        }
        fn names_private(&self, _: &Addressed, _: &Value, _: bool) -> Result<bool, Unsettled> {
            Ok(false)
        }
        fn settled(
            &self,
            _: &Addressed,
            _: Option<&Settled>,
            _: Duration,
        ) -> Result<Settled, Unsettled> {
            if self.0.load(Ordering::SeqCst) {
                Err(Unsettled::Behind)
            } else {
                Ok(Settled::nothing())
            }
        }
        fn without_private(
            &self,
            _: &Addressed,
            answer: Value,
        ) -> Result<Option<Value>, Unsettled> {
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
            Ok(())
        }
    }

    let behind = Arc::new(AtomicBool::new(false));
    let info = AppInfo {
        version: "1".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (runtime, _) =
        Runtime::build(info, vec![app_module(), Arc::new(WatchShelf)]).expect("starts");
    let wire = runtime.wire_dispatcher(Arc::new(ToggleHost(Arc::clone(&behind))));
    let mut stream = wire.watch(
        Door::Cli,
        "shelf.watch",
        json!({"target": {"server": SERVER, "domain": "mine"}}),
    );
    // Flip behind right after stream opens, before first item arrives.
    behind.store(true, Ordering::SeqCst);
    let release = Arc::clone(&behind);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        release.store(false, Ordering::SeqCst);
    });
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("stream yielded after settling")
    .expect("stream did not terminate on suppressed behind error");
    assert_eq!(next.expect("ok event"), json!({"tick": 2}));
}

/// `read_vaults` retries when a vault appears after the pre-read `host.vaults()`
/// snapshot (rather than accepting it unbracketed), and reports `marks_moved`
/// rather than `still_fetching` when retries are exhausted solely by moving marks.
#[tokio::test]
async fn read_vaults_retries_new_vault_and_preserves_moved_error() {
    static OPS: &[OperationSpec] = &[OperationSpec {
        id: "notes.vaults",
        kind: Kind::Query,
        effect: Effect::Read,
        summary: "fixture",
        scope: Scope::App,
        private: Private::LeavesOut,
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
    }];

    struct NotesFixture(Arc<AtomicUsize>);
    impl Module for NotesFixture {
        fn manifest(&self) -> Manifest {
            Manifest {
                id: "notes",
                requires: &[],
                operations: OPS,
                contributions: &Contributions::NONE,
            }
        }
        fn bind(&self, bindings: &mut Bindings) {
            let calls = Arc::clone(&self.0);
            bindings.read("notes.vaults", move |_, _: Value| {
                let calls = Arc::clone(&calls);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"vaults": [{"id": "v1"}, {"id": "v2"}]}))
                }
            });
        }
    }

    struct VaultsHost {
        vault_snapshots: Arc<AtomicUsize>,
        always_moved: bool,
    }
    impl WireHost for VaultsHost {
        fn policy(&self) -> WirePolicy {
            WirePolicy {
                domains: vec![DomainRef::new(SERVER, "mine")],
                ..WirePolicy::closed(Listener::App)
            }
        }
        fn held(&self) -> Vec<DomainRef> {
            vec![DomainRef::new(SERVER, "mine")]
        }
        fn vaults(&self) -> Vec<String> {
            let n = self.vault_snapshots.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // On attempt 1, `v2` is not yet in the pre-read snapshot.
                vec!["v1".to_owned()]
            } else {
                vec!["v1".to_owned(), "v2".to_owned()]
            }
        }
        fn eligible(&self, _: &DomainRef) -> Result<(), String> {
            Ok(())
        }
        fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
            Box::new(NoFacts)
        }
        fn names_private(&self, _: &Addressed, _: &Value, _: bool) -> Result<bool, Unsettled> {
            Ok(false)
        }
        fn settled(
            &self,
            _: &Addressed,
            was: Option<&Settled>,
            _: Duration,
        ) -> Result<Settled, Unsettled> {
            if self.always_moved && was.is_some() {
                return Err(Unsettled::Moved);
            }
            Ok(Settled::nothing())
        }
        fn without_private(
            &self,
            _: &Addressed,
            answer: Value,
        ) -> Result<Option<Value>, Unsettled> {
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
            Ok(())
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let info = AppInfo {
        version: "1".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (runtime, _) = Runtime::build(
        info,
        vec![app_module(), Arc::new(NotesFixture(Arc::clone(&calls)))],
    )
    .expect("starts");

    // 1. A vault appearing after `host.vaults()` forces a retry so it is read
    //    inside a full pre+post settled bracket.
    let snapshots = Arc::new(AtomicUsize::new(0));
    let wire = runtime.wire_dispatcher(Arc::new(VaultsHost {
        vault_snapshots: Arc::clone(&snapshots),
        always_moved: false,
    }));
    let out = wire
        .call(Door::Cli, "v1", "notes.vaults", json!({}))
        .await
        .expect("retried notes.vaults succeeds once v2 is bracketed");
    assert_eq!(out["vaults"].as_array().expect("vaults").len(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // 2. Exhausting retries purely on `Unsettled::Moved` reports `marks_moved`.
    let wire_moved = runtime.wire_dispatcher(Arc::new(VaultsHost {
        vault_snapshots: Arc::new(AtomicUsize::new(1)),
        always_moved: true,
    }));
    let err = wire_moved
        .call(Door::Cli, "v2", "notes.vaults", json!({}))
        .await
        .expect_err("exhausted moved retries must fail");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.reason, "marks_moved");
}
