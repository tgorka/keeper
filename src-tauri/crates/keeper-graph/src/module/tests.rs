use super::proposals::{describe_sources, proposal_answer};
use super::queries::{content_mark, context_unavailable};
use super::sync::{fence_on, resume_one, signal_cause};
use super::*;
use crate::protocol::wire::ProposalRow;
use crate::protocol::worker::InspectEntity;
use crate::queue::{Binding, FenceCause, GraphQueue, State};
use crate::write::{Caller, GraphWrite, Writer};
use keeper_ports::{CommandResult, LinkState, ReplicaError};
use std::sync::atomic::{AtomicU32, Ordering};

/// A connected server whose every answer about the request is
/// `outcome_unresolved`; it counts the commands sent.
struct Unresolved(AtomicU32);

fn unresolved() -> ReplicaError {
    ReplicaError::Remote {
        code: "operation.forbidden".into(),
        message: "outcome_unresolved".into(),
        retryable: false,
    }
}

impl GraphWrite for Unresolved {
    fn command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unresolved())
    }
    fn receipt(&self, _: &str) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        Ok(vec![])
    }
    fn remote_query(
        &self,
        _: &str,
        _: Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        Err(unresolved())
    }
    fn link(&self) -> LinkState {
        LinkState::Connected
    }
}

/// An entry the server cannot resolve is looked up, never sent
/// again, whether it was submitting or already unresolved
/// (112.1 r1 BLOCKING-3).
#[test]
fn resume_never_sends_what_the_server_cannot_resolve() {
    for (n, from) in [State::Submitting, State::Unresolved]
        .into_iter()
        .enumerate()
    {
        let port = Arc::new(Unresolved(AtomicU32::new(0)));
        let client = GraphClient::over(
            port.clone(),
            &Writer {
                domain: "work".into(),
                actor: "ana".into(),
                client: "dev1".into(),
            },
            Caller::Person,
        );
        let change = client
            .change(
                vec![change::ChangeOp::CreateNode {
                    id: "01JF0000000000000000000001".into(),
                    kind: "Concept".into(),
                    title: "resume".into(),
                    description: None,
                    properties: serde_json::Map::new(),
                }],
                None,
            )
            .expect("change");
        let prepared = client.mint(&change).expect("prepared");
        let dir =
            std::env::temp_dir().join(format!("kg1-driver-resume-{}-{n}", std::process::id()));
        let mut queue = GraphQueue::open(
            &dir.join("queue"),
            Binding {
                server: "https://hq.example".into(),
                domain: "work".into(),
                actor: "ana".into(),
                client: "dev1".into(),
            },
        )
        .expect("queue");
        let id = prepared.request().request_id.clone();
        queue.enqueue(&prepared, 1).expect("enqueue");
        queue
            .mark(&id, State::Queued, State::Submitting, None, 2)
            .expect("sent");
        if from == State::Unresolved {
            queue
                .mark(&id, State::Submitting, State::Unresolved, None, 3)
                .expect("unresolved");
        }
        let lifecycle = Lifecycle::open(queue).expect("lifecycle");
        let result = resume_one(&lifecycle, &client, &prepared, from, &mut false);
        let sends = port.0.load(Ordering::SeqCst);
        drop(lifecycle);
        std::fs::remove_dir_all(&dir).expect("cleanup");
        assert_eq!(sends, 0, "{from:?}: {result}");
        assert_eq!(result["state"], json!("unresolved"), "{from:?}");
    }
}

/// A lifecycle over a fresh queue file in `dir`.
fn fresh_lifecycle(dir: &std::path::Path) -> Lifecycle {
    let queue = GraphQueue::open(
        &dir.join("queue"),
        Binding {
            server: "https://hq.example".into(),
            domain: "work".into(),
            actor: "ana".into(),
            client: "dev1".into(),
        },
    )
    .expect("queue");
    Lifecycle::open(queue).expect("lifecycle")
}

/// H3 (owner decision 2026-11-12): the driver's signals set the
/// fence the owner asked for, persisted. A refused link alone (a
/// `401` after an attestation lapsed) is a credential fence; a
/// revoke frame (a revoked subscription) a revocation fence; both
/// at once a revocation; a revoke frame after a credential fence
/// escalates it; a live link with nothing revoked sets none.
#[tokio::test(flavor = "current_thread")]
async fn the_signals_fence_from_their_cause() {
    for (n, (link, revoked, cause)) in [
        (LinkState::Refused, false, Some(FenceCause::Credential)),
        (LinkState::Connected, true, Some(FenceCause::Revocation)),
        (LinkState::Refused, true, Some(FenceCause::Revocation)),
        (LinkState::Connected, false, None),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = scratch(&format!("case-{n}"));
        let lifecycle = fresh_lifecycle(&dir);
        assert_eq!(signal_cause(link, revoked), cause, "case {n}");
        assert!(fence_on(&lifecycle, link, revoked, None).await.is_none());
        assert_eq!(lifecycle.fence_cause(), Ok(cause), "case {n}");
        assert_eq!(lifecycle.is_locked(), cause.is_some(), "case {n}");
        // The cause survives a restart.
        drop(lifecycle);
        let reopened = fresh_lifecycle(&dir);
        assert_eq!(reopened.fence_cause(), Ok(cause), "case {n} reopened");
        drop(reopened);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
    // A credential fence, then a revoke frame: escalated, never back.
    let dir = scratch("escalation");
    let lifecycle = fresh_lifecycle(&dir);
    assert!(fence_on(&lifecycle, LinkState::Refused, false, None)
        .await
        .is_none());
    assert_eq!(lifecycle.fence_cause(), Ok(Some(FenceCause::Credential)));
    assert!(fence_on(&lifecycle, LinkState::Connected, true, None)
        .await
        .is_none());
    assert_eq!(lifecycle.fence_cause(), Ok(Some(FenceCause::Revocation)));
    assert!(fence_on(&lifecycle, LinkState::Refused, false, None)
        .await
        .is_none());
    assert_eq!(lifecycle.fence_cause(), Ok(Some(FenceCause::Revocation)));
    drop(lifecycle);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

/// A new, empty directory for one test case.
fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("kg1-driver-signals-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// A server's typed reads: one fixture row per id, an archived one
/// answered only when the read includes archived entities.
struct Reads {
    link: LinkState,
    rows: Vec<(&'static str, Value, bool)>,
    /// What every query fails with, when set.
    fail: Option<fn() -> ReplicaError>,
}

impl GraphWrite for Reads {
    fn command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
        Err(unresolved())
    }
    fn receipt(&self, _: &str) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        Ok(vec![])
    }
    fn remote_query(
        &self,
        descriptor: &str,
        params: Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        if let Some(fail) = self.fail {
            return Err(fail());
        }
        let archived = params["include_archived"] == json!(true);
        Ok(self
            .rows
            .iter()
            .filter(|(d, row, is_archived)| {
                *d == descriptor && row["id"] == params["id"] && (archived || !is_archived)
            })
            .filter_map(|(_, row, _)| row.as_object().cloned())
            .collect())
    }
    fn link(&self) -> LinkState {
        self.link
    }
}

const NODE: &str = "01JF0000000000000000000001";
const OTHER: &str = "01JF0000000000000000000002";
const EDGE: &str = "01JF0000000000000000000010";
const CONTENT: &str = "01JF0000000000000000000020";
const ARCHIVED: &str = "01JF0000000000000000000003";

fn node(id: &str, lifecycle: &str) -> Value {
    json!({"id": id, "kind": "Concept", "title": "N", "description": null,
           "description_source_id": null, "properties": {}, "lifecycle": lifecycle,
           "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
           "tags": ["alpha"]})
}

fn reads_client(link: LinkState) -> GraphClient {
    reads_client_failing(link, None)
}

fn reads_client_failing(link: LinkState, fail: Option<fn() -> ReplicaError>) -> GraphClient {
    use crate::protocol::wire::{GET_CONTENT, GET_EDGE, GET_NODE};
    let port = Arc::new(Reads {
        link,
        fail,
        rows: vec![
            (GET_NODE, node(NODE, "active"), false),
            (GET_NODE, node(ARCHIVED, "archived"), true),
            (
                GET_EDGE,
                json!({"id": EDGE, "from_id": NODE, "to_id": OTHER, "type": "test:rel",
                       "properties": {}, "lifecycle": "active", "revision": "1"}),
                false,
            ),
            (
                GET_CONTENT,
                json!({"id": CONTENT, "owner_node_id": NODE, "revision": "1",
                       "body": {"inline_text": "hello"}}),
                false,
            ),
        ],
    });
    GraphClient::over(
        port,
        &Writer {
            domain: "work".into(),
            actor: "ana".into(),
            client: "dev1".into(),
        },
        Caller::Person,
    )
}

async fn typed(
    entity: InspectEntity,
    id: &str,
    archived: bool,
    stale: bool,
    link: LinkState,
) -> Reply {
    inspect_typed(
        reads_client(link),
        entity,
        id.into(),
        archived,
        stale,
        "work".into(),
    )
    .await
}

/// A-20 (AC10): without the worker, `graph.inspect` of a node, an edge
/// and a content answers through the typed reads, rows shaped as the
/// projection gives them; an archived one only with `include_archived`.
#[tokio::test(flavor = "current_thread")]
async fn inspect_without_the_worker_reads_the_typed_reads() {
    let up = LinkState::Connected;
    let answer = typed(InspectEntity::Node, NODE, false, false, up)
        .await
        .expect("node");
    let mut image = node(NODE, "active");
    let tags = image
        .as_object_mut()
        .and_then(|m| m.remove("tags"))
        .expect("tags");
    assert_eq!(
        answer,
        json!({
            "ok": true,
            "rows": {"image": image, "tags": tags},
            "generated": serde_json::to_value(crate::marks::Reading::default()).expect("reading"),
            "domain": "work",
            "source": "typed_reads"
        })
    );
    let edge = typed(InspectEntity::Edge, EDGE, false, false, up)
        .await
        .expect("edge");
    assert_eq!(edge["rows"]["type"], json!("test:rel"));
    assert_eq!(edge["generated"], Value::Null);
    let content = typed(InspectEntity::Content, CONTENT, false, false, up)
        .await
        .expect("content");
    assert_eq!(content["rows"]["body"], json!({"inline_text": "hello"}));
    assert_eq!(content["generated"], Value::Null);
    let hidden = typed(InspectEntity::Node, ARCHIVED, false, false, up)
        .await
        .expect("hidden");
    assert_eq!(hidden["rows"], Value::Null);
    assert_eq!(hidden["generated"], Value::Null);
    let shown = typed(InspectEntity::Node, ARCHIVED, true, false, up)
        .await
        .expect("shown");
    assert_eq!(shown["rows"]["image"]["lifecycle"], json!("archived"));
}

/// AC10: with the link down the typed read is `UNAVAILABLE`, retryable;
/// a stale read is `INVALID_ARGUMENT` (it needs the projection).
#[tokio::test(flavor = "current_thread")]
async fn inspect_without_the_worker_refuses_offline_and_stale() {
    let down = typed(InspectEntity::Node, NODE, false, false, LinkState::Offline)
        .await
        .expect_err("offline");
    assert_eq!(down.code, ErrorCode::Unavailable);
    assert!(down.retryable);
    let stale = typed(InspectEntity::Node, NODE, false, true, LinkState::Connected)
        .await
        .expect_err("stale");
    assert_eq!(stale.code, ErrorCode::InvalidArgument);
    assert_eq!(stale.reason, "allow_stale");
}

/// AC10/A-20: a freshly opened replica is `Connecting`, which `online`
/// admits; when its query is unheard (the server was not reached), or the
/// replica does not sync or is closed, the typed read is `UNAVAILABLE`
/// `offline`, never `REFUSED`; retryable unless the client says otherwise.
#[tokio::test(flavor = "current_thread")]
async fn inspect_without_the_worker_is_unavailable_while_the_server_is_unreachable() {
    fn unheard() -> ReplicaError {
        ReplicaError::Unheard {
            code: "transport.failed".into(),
            message: "connection refused".into(),
            retryable: true,
        }
    }
    fn unreadable() -> ReplicaError {
        ReplicaError::Unheard {
            code: "transport.failed".into(),
            message: "unreadable".into(),
            retryable: false,
        }
    }
    let cases: [(fn() -> ReplicaError, bool); 4] = [
        (unheard, true),
        (|| ReplicaError::NotSyncing, true),
        (|| ReplicaError::Closed, true),
        (unreadable, false),
    ];
    for (fail, retryable) in cases {
        let client = reads_client_failing(LinkState::Connecting, Some(fail));
        let error = inspect_typed(
            client,
            InspectEntity::Node,
            NODE.into(),
            false,
            false,
            "work".into(),
        )
        .await
        .expect_err("unreachable");
        assert_eq!(error.code, ErrorCode::Unavailable, "{}", fail());
        assert_eq!(error.reason, "offline", "{}", fail());
        assert_eq!(error.retryable, retryable, "{}", fail());
    }
}

fn module_over(state: &std::path::Path, source: Result<Source, OpError>) -> GraphModule {
    GraphModule::new(
        GraphConfig {
            state: state.to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: "https://hq.example".into(),
            database: "work".into(),
            actor: "ana".into(),
            client: "dev1".into(),
            source,
        }],
    )
}

fn work() -> Value {
    json!({"server": "https://hq.example", "domain": "work"})
}

/// The graph module behind the real runtime's dispatcher.
fn dispatcher(module: GraphModule) -> keeper_runtime::LocalDispatcher {
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, dispatcher) =
        keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    dispatcher
}

/// AC10: on a build where no worker is admitted, `graph.query` answers
/// `UNAVAILABLE` with `projection_unavailable`, and says so in
/// `unavailable`; `render` gives the command line's old line back.
#[tokio::test(flavor = "current_thread")]
async fn query_without_the_worker_is_unavailable() {
    let dir = scratch("query-unavailable");
    let replica = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
        database: "work".to_owned(),
        path: dir.join("work.sqlite"),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    let source = Source {
        database: "work".into(),
        replica: Arc::new(replica),
        actor: "ana".into(),
        client: "dev1".into(),
    };
    let module = module_over(&dir, Ok(source));
    assert!(module.unavailable("graph.query").is_some());
    assert!(module.unavailable("graph.inspect").is_none());
    let dispatcher = dispatcher(module);
    let answer = dispatcher
        .call(
            "graph.query",
            json!({"target": work(), "source": "MATCH (n) RETURN n"}),
        )
        .await;
    let error = answer.clone().expect_err("unavailable");
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert_eq!(error.reason, "projection_unavailable");
    assert_eq!(
        render(&answer).to_string(),
        fail("projection_unavailable", &error.detail).to_string()
    );
    drop(dispatcher);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

/// The replica the root could not open answers first, as the command
/// line always answered it; an unknown domain is `NOT_FOUND`.
#[tokio::test(flavor = "current_thread")]
async fn the_roots_refusal_answers_first() {
    let dir = scratch("root-refusal");
    let refusal = OpError::new(
        ErrorCode::Refused,
        "unauthorised",
        "KEEPER_GRAPH_TOKEN is required",
    );
    let dispatcher = dispatcher(module_over(&dir, Err(refusal.clone())));
    let answer = dispatcher
        .call("graph.status", json!({"target": work()}))
        .await;
    assert_eq!(answer, Err(refusal));
    let other = dispatcher
        .call(
            "graph.status",
            json!({"target": {"server": "https://hq.example", "domain": "home"}}),
        )
        .await
        .expect_err("unknown domain");
    assert_eq!(other.code, ErrorCode::NotFound);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

fn proposal_row(change: Value) -> ProposalRow {
    ProposalRow {
        id: "01JP0000000000000000000001/1".into(),
        proposal_id: "01JP0000000000000000000001".into(),
        revision: "1".into(),
        status: "pending".into(),
        reason: None,
        digest: "0000000000000000000000000000000000000000000000000000000000000001".into(),
        change,
        reviewers: vec!["ana".into()],
        expires_at_ms: None,
        proposer_actor: "okf.describe".into(),
        created_at_ms: 1,
        decided_at_ms: None,
        decided_by: None,
        decided_event_id: None,
    }
}

#[test]
fn describe_sources_picks_only_describe_update_node_entry_ids() {
    let rows = vec![
        proposal_row(json!({
            "ops": [
                {
                    "op": "create_node",
                    "properties": {
                        "okf:generator": "okf.describe",
                        "okf:source_content_id": {"entry_id": "01JE_CREATE", "revision": "1"}
                    }
                },
                {
                    "op": "update_node",
                    "set_properties": {
                        "okf:generator": "other.gen",
                        "okf:source_content_id": {"entry_id": "01JE_OTHER", "revision": "1"}
                    }
                },
                {
                    "op": "update_node",
                    "set": {"description": "d", "description_source": CONTENT},
                    "set_properties": {
                        "okf:generator": "okf.describe",
                        "okf:source_content_id": {"entry_id": "01JE_B", "revision": "2"}
                    }
                }
            ]
        })),
        proposal_row(json!({
            "ops": [
                {
                    "op": "update_node",
                    "set_properties": {
                        "okf:generator": "okf.describe",
                        "okf:source_content_id": {"entry_id": "01JE_A", "revision": "1"}
                    }
                },
                {
                    "op": "update_node",
                    "set_properties": {
                        "okf:generator": "okf.describe",
                        "okf:source_content_id": {"entry_id": "01JE_B", "revision": "3"}
                    }
                }
            ]
        })),
    ];
    assert_eq!(
        describe_sources(&rows),
        vec!["01JE_A".to_owned(), "01JE_B".to_owned()]
    );
}

#[test]
fn content_mark_classifies_notes_and_in_use_references() {
    let note_absent = json!({
        "id": CONTENT, "owner_node_id": NODE, "revision": "1",
        "body": {"inline_text": "note"}
    })
    .as_object()
    .expect("object")
    .clone();
    let note_null = json!({
        "id": CONTENT, "owner_node_id": NODE, "revision": "1",
        "generated_by": null, "body": {"inline_text": "note"}
    })
    .as_object()
    .expect("object")
    .clone();
    let generated = json!({
        "id": CONTENT, "owner_node_id": NODE, "revision": "1",
        "generated_by": "okf.describe", "body": {"inline_text": "summary"}
    })
    .as_object()
    .expect("object")
    .clone();
    let owner_plain = node(NODE, "active").as_object().expect("object").clone();
    let mut owner_desc = owner_plain.clone();
    owner_desc.insert("description_source_id".into(), json!(CONTENT));
    let mut owner_ref = owner_plain.clone();
    owner_ref.insert(
        "properties".into(),
        json!({
            "okf:summary": {
                "$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}
            }
        }),
    );

    assert_eq!(content_mark(&note_absent, Some(&owner_desc)), Value::Null);
    assert_eq!(content_mark(&note_null, Some(&owner_desc)), Value::Null);
    assert_eq!(
        content_mark(&generated, Some(&owner_desc)),
        json!({"in_use": true, "summary": false})
    );
    assert_eq!(
        content_mark(&generated, Some(&owner_ref)),
        json!({"in_use": true, "summary": false})
    );
    assert_eq!(
        content_mark(&generated, Some(&owner_plain)),
        json!({"in_use": false, "summary": false})
    );
    assert_eq!(
        content_mark(&generated, None),
        json!({"in_use": false, "summary": false})
    );
}

/// Closing review K-M1: `okf:summary` records revision 1; the content is
/// at revision 2 (a person edited it). It is model-written and in use,
/// and not the owner's generated summary; at revision 1 it is.
#[test]
fn a_person_edited_summary_is_not_marked_a_generated_summary() {
    let owner = json!({
        "id": NODE, "kind": "Resource", "title": "t", "description": null,
        "description_source_id": null, "lifecycle": "active", "revision": "3",
        "properties": {
            "okf:generator": "okf.describe",
            "okf:summary": {"$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}}
        }
    });
    let owner = owner.as_object().expect("object");
    let content = |revision: &str| {
        json!({
            "id": CONTENT, "owner_node_id": NODE, "revision": revision,
            "generated_by": "okf.describe", "body": {"inline_text": "summary"}
        })
        .as_object()
        .expect("object")
        .clone()
    };
    assert_eq!(
        content_mark(&content("2"), Some(owner)),
        json!({"in_use": true, "summary": false})
    );
    assert_eq!(
        content_mark(&content("1"), Some(owner)),
        json!({"in_use": true, "summary": true})
    );
    // E02-REQ-21: its text comes from a conversation while it is the
    // generated summary, and no longer once a person rewrote it.
    let mut marked = owner.clone();
    marked["properties"]["keeper:source_kind"] = json!("conversation");
    assert_eq!(
        content_mark(&content("1"), Some(&marked)),
        json!({"in_use": true, "summary": true, "conversation": true})
    );
    assert_eq!(
        content_mark(&content("2"), Some(&marked)),
        json!({"in_use": true, "summary": false})
    );
}

/// A server's reads, scripted per descriptor and params: the only state
/// a graph-only device has (no replica, no file unit).
pub(crate) type Answer = Box<dyn Fn(&str, &Value) -> Option<Value> + Send + Sync>;

struct Scripted(Answer);

impl GraphWrite for Scripted {
    fn command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
        Err(unresolved())
    }
    fn receipt(&self, _: &str) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        Ok(vec![])
    }
    fn remote_query(
        &self,
        descriptor: &str,
        params: Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
        scripted_answer(&self.0, descriptor, &params)
    }
    fn link(&self) -> LinkState {
        LinkState::Connected
    }
}

/// The script's answer as the server's: rows, a refusal named by its
/// code, or (no answer) a transport failure.
fn scripted_answer(
    answer: &Answer,
    descriptor: &str,
    params: &Value,
) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
    match answer(descriptor, params) {
        Some(Value::Array(rows)) => Ok(rows
            .into_iter()
            .filter_map(|row| row.as_object().cloned())
            .collect()),
        Some(Value::String(code)) => Err(ReplicaError::Remote {
            code,
            message: "refused".into(),
            retryable: false,
        }),
        _ => Err(ReplicaError::Unheard {
            code: "transport.failed".into(),
            message: "connection refused".into(),
            retryable: true,
        }),
    }
}

pub(crate) fn scripted(answer: Answer) -> GraphClient {
    GraphClient::over(
        Arc::new(Scripted(answer)),
        &Writer {
            domain: "work".into(),
            actor: "ana".into(),
            client: "dev1".into(),
        },
        Caller::Person,
    )
}

const ENTRY: &str = "01JE0000000000000000000030";

/// `files.resolve` of [`ENTRY`] at `revision`, as the server answers
/// a person who reads it.
fn resolved(revision: &str) -> Value {
    json!([{"status": "resolved", "entry_id": ENTRY, "drive_key": "work/notes",
            "path": "specs/spec.md", "kind": "file", "size": 3, "content_id": null,
            "lifecycle": "active", "revision": revision, "current": true}])
}

fn resolves(params: &Value) -> bool {
    params["locator"] == json!(format!("files:work/{ENTRY}"))
}

/// AC16 (review M1): a describe revision as the contract writes it
/// (`update_node` with `set_properties`), read by a device that holds
/// no file unit, names its document's path from the server's files
/// read rule; the CLI prints it with the revision the op records.
#[test]
fn a_describe_proposal_names_its_document_in_a_graph_only_state() {
    use crate::protocol::wire::PROPOSAL;
    let change = json!({"ops": [{
        "op": "update_node", "id": NODE, "expected_revision": "1",
        "set": {"description": "A spec.", "description_source": CONTENT},
        "set_properties": {
            "okf:generator": "okf.describe", "okf:model": "test-model",
            "okf:source_content_id": {"entry_id": ENTRY, "revision": "4"}
        }
    }]});
    let open = |change: Value| {
        let mut row = proposal_row(change);
        "open".clone_into(&mut row.status);
        serde_json::to_value(row).expect("row")
    };
    let row = open(change.clone());
    let client = scripted(Box::new(move |descriptor, params| match descriptor {
        PROPOSAL => Some(json!([row.clone()])),
        crate::annotation::RESOLVE if resolves(params) => Some(resolved("4")),
        _ => None,
    }));
    let answer = proposal_answer(&client, "01JP0000000000000000000001");
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(
        answer["sources"],
        json!({ENTRY: "notes/specs/spec.md"}),
        "{answer}"
    );
    let op = &answer["revisions"][0]["change"]["ops"][0]["set_properties"];
    assert_eq!(op["okf:source_content_id"]["revision"], json!("4"));
    // A document the person may not see, while they still read the
    // graph, names no path: the entry id is what the reader prints.
    let hidden = scripted(Box::new({
        let change = change.clone();
        move |descriptor, _| match descriptor {
            PROPOSAL => Some(json!([open(change.clone())])),
            crate::protocol::wire::READ_STATUS => Some(status_row()),
            _ => Some(json!("forbidden")),
        }
    }));
    let answer = proposal_answer(&hidden, "01JP0000000000000000000001");
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(answer["sources"], json!({}), "{answer}");
    // Review R1: the same refusal from a person whose graph authority is
    // gone refuses the whole answer, revisions included.
    let revoked = scripted(Box::new(move |descriptor, _| match descriptor {
        PROPOSAL => Some(json!([open(change.clone())])),
        _ => Some(json!("forbidden")),
    }));
    let answer = proposal_answer(&revoked, "01JP0000000000000000000001");
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert!(answer.get("revisions").is_none(), "{answer}");
}

/// `graph.read_status`'s answer to a person who reads the domain.
fn status_row() -> Value {
    json!([{"domain": "work", "authority": {"epoch": "1", "digest": "a".repeat(64)}}])
}

/// A node a describe approval wrote, as the server holds it: its
/// description from summary [`CONTENT`] at revision 1, made from
/// [`ENTRY`] at revision 4.
fn described() -> Value {
    json!({"id": NODE, "kind": "Resource", "title": "spec.md",
           "description": "A spec.", "description_source_id": CONTENT,
           "properties": {
               "okf:generator": "okf.describe", "okf:model": "test-model",
               "okf:summary": {"$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}},
               "okf:source_content_id": {"entry_id": ENTRY, "revision": "4"}
           },
           "lifecycle": "active", "merged_into_id": null, "revision": "2",
           "lifecycle_revision": "1", "tags": []})
}

fn summary(revision: &str) -> Value {
    json!({"id": CONTENT, "owner_node_id": NODE, "revision": revision,
           "generated_by": "okf.describe", "body": {"inline_text": "A spec."}})
}

/// The server: [`described`], its summary at `summary_revision`, the
/// document's `files.resolve` answer, and a `graph.read_status` that
/// answers.
fn server(summary_revision: &'static str, document: Option<Value>) -> GraphClient {
    server_with(summary_revision, document, status_row())
}

/// [`server`] whose `graph.read_status` answers `status`.
fn server_with(
    summary_revision: &'static str,
    document: Option<Value>,
    status: Value,
) -> GraphClient {
    use crate::protocol::wire::{GET_CONTENT, GET_NODE, READ_STATUS};
    scripted(Box::new(move |descriptor, params| match descriptor {
        GET_NODE if params["id"] == json!(NODE) => Some(json!([described()])),
        GET_CONTENT if params["id"] == json!(CONTENT) => Some(json!([summary(summary_revision)])),
        crate::annotation::RESOLVE if resolves(params) => document.clone(),
        READ_STATUS => Some(status.clone()),
        _ => Some(json!([])),
    }))
}

async fn inspect_node(client: GraphClient) -> Reply {
    inspect_typed(
        client,
        InspectEntity::Node,
        NODE.into(),
        false,
        false,
        "work".into(),
    )
    .await
}

/// AC3/AC14/AC16 (review M2): the mark's inputs are the server's, read
/// with the node, in a state with no replica row of anything. The
/// summary at the revision the node records is generated with the
/// description; the document at that revision is not stale.
#[tokio::test(flavor = "current_thread")]
async fn inspect_marks_a_described_node_from_the_servers_reads() {
    let answer = inspect_node(server("1", Some(resolved("4"))))
        .await
        .expect("node");
    assert_eq!(
        answer["generated"]["fields"],
        json!(["description", "summary"])
    );
    assert_eq!(answer["generated"]["stale"], json!(false));
    assert_eq!(answer["generated"]["model"], json!("test-model"));
    assert_eq!(answer["generated"]["conversation"], json!(false));
}

/// E02-REQ-21: a node whose generated text carries the mark says that
/// it comes from a conversation.
#[tokio::test(flavor = "current_thread")]
async fn inspect_says_a_generated_text_comes_from_a_conversation() {
    use crate::protocol::wire::{GET_CONTENT, GET_NODE, READ_STATUS};
    let mut node = described();
    node["properties"]["keeper:source_kind"] = json!("conversation");
    let client = scripted(Box::new(move |descriptor, params| match descriptor {
        GET_NODE if params["id"] == json!(NODE) => Some(json!([node.clone()])),
        GET_CONTENT if params["id"] == json!(CONTENT) => Some(json!([summary("1")])),
        crate::annotation::RESOLVE if resolves(params) => Some(resolved("4")),
        READ_STATUS => Some(status_row()),
        _ => Some(json!([])),
    }));
    let answer = inspect_node(client).await.expect("node");
    assert_eq!(
        answer["generated"]["fields"],
        json!(["description", "summary"])
    );
    assert_eq!(answer["generated"]["conversation"], json!(true));
}

/// A summary a person edited on the server (revision 2) is theirs, even
/// while this device's copy would still be revision 1; the description
/// stays generated.
#[tokio::test(flavor = "current_thread")]
async fn inspect_reads_an_edited_summary_as_not_generated() {
    let answer = inspect_node(server("2", Some(resolved("4"))))
        .await
        .expect("node");
    assert_eq!(answer["generated"]["fields"], json!(["description"]));
}

/// A document that moved on (revision 5) makes the node stale without
/// any file unit here; one the person may not see leaves it unknown;
/// a server not reached for it refuses the read, never guesses.
#[tokio::test(flavor = "current_thread")]
async fn inspect_reads_a_moved_document_as_stale_in_a_graph_only_state() {
    let moved = inspect_node(server("1", Some(resolved("5"))))
        .await
        .expect("node");
    assert_eq!(moved["generated"]["stale"], json!(true));
    let hidden = inspect_node(server("1", Some(json!("forbidden"))))
        .await
        .expect("node");
    assert_eq!(hidden["generated"]["stale"], Value::Null);
    assert_eq!(
        hidden["generated"]["fields"],
        json!(["description", "summary"])
    );
    let unreached = inspect_node(server("1", None))
        .await
        .expect_err("unreached");
    assert_eq!(unreached.code, ErrorCode::Unavailable);
}

const MEMBER_A: &str = "01JM0000000000000000000071";
const MEMBER_B: &str = "01JM0000000000000000000072";

/// [`described`] as a folder, from what its members said (`members`).
fn described_folder(members: &str) -> Value {
    let mut folder = described();
    folder["kind"] = json!("Collection");
    folder["properties"]["okf:source_content_id"] = json!({"entry_id": ENTRY, "members": members});
    folder
}

/// A row of the walk for `member`, which says `description`.
fn walked_member(edge: u32, member: &str, description: Option<&str>) -> Value {
    json!({"edge": {"id": format!("01JM00000000000000000001{edge:02}"), "type": "contains",
                    "direction": "out", "order_key": null},
           "node": {"id": member, "kind": "Concept", "title": "Member",
                    "description": description, "cut": false, "tags": [], "more": false,
                    "okf:importance": null, "okf:type": null},
           "repeat": false})
}

/// `graph.inspect` of `folder` through the typed reads, on a server whose
/// walk answers `pages` in turn and whose nodes beside it are `nodes`.
async fn inspect_folder(folder: Value, pages: Vec<Vec<Value>>, nodes: Vec<Value>) -> Reply {
    use crate::protocol::walk::NEIGHBOURS;
    use crate::protocol::wire::{GET_CONTENT, GET_NODE};
    inspect_node(scripted(Box::new(
        move |descriptor, params| match descriptor {
            GET_NODE if params["id"] == json!(NODE) => Some(json!([folder.clone()])),
            GET_NODE => Some(
                nodes
                    .iter()
                    .filter(|node| node["id"] == params["id"])
                    .cloned()
                    .collect(),
            ),
            GET_CONTENT => Some(json!([summary("1")])),
            NEIGHBOURS => {
                assert_eq!(params["node"], json!(NODE));
                assert_eq!(params["direction"], json!("out"));
                assert_eq!(params["types"], json!(["contains"]));
                let at = params["after"]
                    .as_str()
                    .map_or(0, |after| after.parse::<usize>().expect("the cursor given"));
                let rows = pages.get(at)?;
                let next = (at + 1 < pages.len()).then(|| (at + 1).to_string());
                Some(json!([{"rows": rows, "after": next, "no_root": false}]))
            }
            other => panic!("{other} is not asked for a folder"),
        },
    )))
    .await
}

/// D-84 over the typed reads: a folder's text is held against what its
/// members say on the server now, over every page of them.
#[tokio::test(flavor = "current_thread")]
async fn inspect_reads_a_folder_by_what_its_members_say_on_the_server() {
    use crate::protocol::generated::members_digest;
    let a = || walked_member(1, MEMBER_A, Some("Plans."));
    let b = |says| walked_member(2, MEMBER_B, says);
    let then = members_digest([(MEMBER_B, "Notes."), (MEMBER_A, "Plans.")]);
    let folder = || described_folder(&then);
    for (pages, stale) in [
        (vec![vec![a(), b(Some("Notes."))]], json!(false)),
        (vec![vec![a()], vec![b(Some("Notes."))]], json!(false)),
        (vec![vec![a()], vec![b(Some("More notes."))]], json!(true)),
        (vec![vec![a(), b(None)]], json!(true)),
        (vec![vec![]], json!(true)),
        // More of them than one reading asks for.
        (vec![vec![a()]; 6], Value::Null),
    ] {
        let answer = inspect_folder(folder(), pages.clone(), vec![])
            .await
            .expect("folder");
        assert_eq!(answer["generated"]["stale"], stale, "{pages:?}");
        assert_eq!(
            answer["generated"]["source"],
            json!({"entry_id": ENTRY, "members": then})
        );
    }
    // An archived folder is walked by nobody: that is no folder without members.
    let mut archived = described_folder(&members_digest([]));
    archived["lifecycle"] = json!("archived");
    let answer = inspect_folder(archived, vec![vec![]], vec![]).await;
    assert_eq!(answer.expect("folder")["generated"]["stale"], Value::Null);
    // Nor is one that was archived between its own read and the walk.
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let gone = scripted(Box::new(move |descriptor, _| match descriptor {
        crate::protocol::wire::GET_NODE => {
            let first = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let folder = first.then(|| described_folder(&members_digest([])));
            Some(folder.into_iter().collect())
        }
        crate::protocol::wire::GET_CONTENT => Some(json!([summary("1")])),
        _ => Some(json!([{"rows": [], "after": null, "no_root": false}])),
    }));
    let answer = inspect_node(gone).await.expect("folder");
    assert_eq!(answer["generated"]["stale"], Value::Null, "{answer}");
    // A server not reached for them refuses the read, never guesses.
    let unreached = inspect_folder(folder(), vec![], vec![])
        .await
        .expect_err("unreached");
    assert_eq!(unreached.code, ErrorCode::Unavailable);
}

/// A row of the walk shows at most 512 bytes of a description, and no
/// words at all of what lies in the inbox: the first is read whole from its
/// node, and with the second nothing is known.
#[tokio::test(flavor = "current_thread")]
async fn inspect_never_takes_a_cut_or_withheld_description_for_the_whole() {
    use crate::protocol::generated::members_digest;
    let long = "ż".repeat(300);
    let folder = || described_folder(&members_digest([(MEMBER_A, long.as_str())]));
    let mut cut = walked_member(1, MEMBER_A, Some(&"ż".repeat(256)));
    cut["node"]["cut"] = json!(true);
    let mut whole = node(MEMBER_A, "active");
    whole["description"] = json!(long);
    let answer = inspect_folder(folder(), vec![vec![cut.clone()]], vec![whole])
        .await
        .expect("folder");
    assert_eq!(answer["generated"]["stale"], json!(false), "{answer}");
    let mut silent = walked_member(2, MEMBER_B, None);
    silent["node"]["title"] = json!("outside content");
    let gone = vec![vec![cut]];
    for pages in [gone, vec![vec![silent]]] {
        let answer = inspect_folder(folder(), pages, vec![])
            .await
            .expect("folder");
        assert_eq!(answer["generated"]["stale"], Value::Null, "{answer}");
    }
}

/// Review R1 on the typed path: a document read the server refuses
/// while the person's graph authority is gone (a revocation between
/// the node's read and the document's), or a refused credential, is
/// the inspect's refusal, never the node read before it.
#[tokio::test(flavor = "current_thread")]
async fn inspect_refuses_when_the_document_read_finds_the_caller_refused() {
    let revoked = inspect_node(server_with(
        "1",
        Some(json!("forbidden")),
        json!("forbidden"),
    ))
    .await
    .expect_err("revoked");
    assert_eq!(revoked.code, ErrorCode::Refused);
    let credential = inspect_node(server("1", Some(json!(keeper_ports::CREDENTIAL_REFUSED))))
        .await
        .expect_err("credential");
    assert_eq!(credential.code, ErrorCode::Refused);
    // Fix round 3: the document read is refused and the authority
    // probe asked to tell a hidden document apart is not answered. The
    // refusal stands: never an unreached server, never `stale: null`.
    let unprobed = inspect_node(server_with("1", Some(json!("forbidden")), Value::Null))
        .await
        .expect_err("unprobed");
    assert_eq!(unprobed.code, ErrorCode::Refused);
}

/// A replica whose server is scripted: everything local is `inner`'s,
/// `remote_query` is the script's, and the link is up.
struct Served {
    inner: Arc<dyn keeper_ports::Replica>,
    answer: Answer,
}

mod served {
    use super::Served;
    use keeper_ports::{
        BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
        ReplicaError, ReplicaState, RowOp, RowWrites, Unit, UploadRefusal, WindowBase, WindowState,
    };
    use serde_json::{Map, Value};

    impl Replica for Served {
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.query(sql, params)
        }
        fn query_covered(
            &self,
            sql: &str,
            params: &[Value],
            base: &WindowBase,
            units: &[String],
        ) -> Result<Covered, ReplicaError> {
            self.inner.query_covered(sql, params, base, units)
        }
        fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
            self.inner.subscribe(unit)
        }
        fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
            self.inner.set_window(base, units)
        }
        fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
            self.inner.window_state(base)
        }
        fn set_presence(&self, _: &str, _: Option<Value>) -> Result<(), ReplicaError> {
            Err(ReplicaError::NotSyncing)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<BlobBody>,
            ops: Vec<RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
            self.inner.revoked_units(base)
        }
        fn upload_refusals(&self) -> Vec<UploadRefusal> {
            self.inner.upload_refusals()
        }
        fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
            self.inner.blob_cache_bytes()
        }
        fn mutate_superseding(
            &self,
            ops: Vec<RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            descriptor: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            super::scripted_answer(&self.answer, descriptor, &params)
        }
        fn remote_command(
            &self,
            _: &str,
            _: &str,
            _: Value,
        ) -> Result<CommandResult, ReplicaError> {
            Err(ReplicaError::NotSyncing)
        }
        fn sync_now(&self) {}
        fn state(&self) -> ReplicaState {
            ReplicaState {
                link: LinkState::Connected,
                ..self.inner.state()
            }
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close();
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
        fn arrears(&self) -> keeper_ports::Arrears {
            self.inner.arrears()
        }
    }
}

const CONTEXT_REVISION: &str = "6a8a2b98-8357-47ed-a7d8-de20c6a27a12";

fn context_snapshot() -> Value {
    json!([{
        "domain":"work", "revision":CONTEXT_REVISION, "edges":[], "vocabulary":[],
        "nodes":[{"id":NODE,"kind":"Collection","title":"Notes","description":null,
                  "revision":"1","tags":[]}]
    }])
}

fn context_dispatcher(state: &std::path::Path, answer: Answer) -> keeper_runtime::LocalDispatcher {
    let (mut source, _) = keeper_testkit::hub::Hub::new().source("work", "ana", "dev1");
    source.replica = Arc::new(Served {
        inner: source.replica,
        answer,
    });
    dispatcher(module_over(state, Ok(source)))
}

#[tokio::test]
async fn context_reads_use_only_the_execution_and_recheck_each_page() {
    let state = tempfile::tempdir().expect("state");
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&calls);
    let dispatcher = context_dispatcher(
        state.path(),
        Box::new(move |id, params| {
            record
                .lock()
                .expect("calls")
                .push((id.to_owned(), params.clone()));
            match id {
                "graph.context_snapshot" => Some(context_snapshot()),
                "graph.context_check" => Some(json!([{"allowed":true}])),
                _ => None,
            }
        }),
    );

    let input = json!({"target":work(),"execution_id":"run"});
    let map = dispatcher
        .call("graph.context_map", input)
        .await
        .expect("map");
    assert_eq!(map["nodes"], context_snapshot()[0]["nodes"]);
    let query = dispatcher
        .call(
            "graph.context_query",
            json!({
                "target":work(),"execution_id":"run","revision":CONTEXT_REVISION,
                "template":"related","direction":"out","root":NODE,"relation":"contains"
            }),
        )
        .await
        .expect("query");
    assert_eq!(query["rows"], json!([]));
    for page in [map, query] {
        assert_eq!(page["revision"], CONTEXT_REVISION);
        assert!(page.get("execution_id").is_none());
    }
    let check = dispatcher
        .call(
            "graph.context_check",
            json!({
                "target":work(),"execution_id":"run","revision":CONTEXT_REVISION
            }),
        )
        .await
        .expect("check");
    assert_eq!(check, json!({"allowed":true}));

    let snapshot = (
        "graph.context_snapshot".to_owned(),
        json!({"version":1,"execution_id":"run"}),
    );
    let verify = (
        "graph.context_check".to_owned(),
        json!({
            "version":1,"execution_id":"run","revision":CONTEXT_REVISION
        }),
    );
    assert_eq!(
        *calls.lock().expect("calls"),
        [
            snapshot.clone(),
            verify.clone(),
            snapshot,
            verify.clone(),
            verify
        ]
    );
    assert!(state.path().read_dir().expect("state").next().is_none());
}

#[tokio::test]
async fn context_reads_withhold_the_page_on_any_failed_or_malformed_decision() {
    let state = tempfile::tempdir().expect("state");
    for decision in [
        None,
        Some(json!("context_revoked")),
        Some(json!([])),
        Some(json!([{"allowed":false}])),
        Some(json!([{"allowed":true, "detail":"extra"}])),
        Some(json!([{"allowed":true},{"allowed":true}])),
    ] {
        let dispatcher = context_dispatcher(
            state.path(),
            Box::new(move |id, _| match id {
                "graph.context_snapshot" => Some(context_snapshot()),
                "graph.context_check" => decision.clone(),
                _ => None,
            }),
        );
        let input = json!({"target":work(),"execution_id":"run"});
        let denied = dispatcher
            .call("graph.context_map", input)
            .await
            .expect_err("withheld");
        assert_eq!(denied, context_unavailable());
    }
}

/// `Caller::Local` graph context reads keep working while a drive is behind;
/// wire callers receive `still_fetching`.
#[tokio::test]
async fn local_context_check_succeeds_while_behind_and_wire_is_refused() {
    use keeper_runtime::Relayed;
    use keeper_runtime_api::Door as WireDoor;
    use keeper_testkit::tables::Tables;
    use std::sync::atomic::Ordering;

    let state = tempfile::tempdir().expect("state");
    let tables = Arc::new(Tables::new());
    tables.is_behind.store(true, Ordering::SeqCst);
    let source = Source {
        database: "work".to_owned(),
        replica: Arc::new(Served {
            inner: Arc::clone(&tables) as _,
            answer: Box::new(|id, _| match id {
                "graph.context_check" => Some(json!([{"allowed": true}])),
                _ => None,
            }),
        }),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let dispatcher = dispatcher(module_over(state.path(), Ok(source)));
    let input = json!({
        "target": work(),
        "execution_id": "run",
        "revision": CONTEXT_REVISION,
    });
    let ok = dispatcher
        .call("graph.context_check", input.clone())
        .await
        .expect("Caller::Local context_check must not be blocked while behind");
    assert_eq!(ok, json!({"allowed": true}));
    let err = dispatcher
        .relayed(Relayed::Wire(WireDoor::Cli), "graph.context_check", input)
        .await
        .expect_err("Caller::Wire context_check must refuse while behind");
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.reason, keeper_private::BEHIND);
}

/// Review M1 closure, AC16 through the real path: a describe change
/// built and read back by the contract's change parser, proposed, then
/// read as `graph.proposal` through the runtime's dispatcher and the
/// graph facade of a device that holds no file unit; the answer names
/// the document's path. A revocation the path lookup meets refuses it,
/// and so does a refused lookup whose authority probe is not answered
/// (review R1, fix round 3).
#[tokio::test(flavor = "current_thread")]
async fn a_proposal_read_through_the_dispatcher_names_its_document() {
    use crate::protocol::change::{ChangeOp, NodeFields};
    use crate::protocol::wire::{PROPOSAL, READ_STATUS};
    let change = Change::new(
        vec![ChangeOp::UpdateNode {
            id: NODE.into(),
            expected_revision: "1".into(),
            set: NodeFields {
                title: None,
                description: Some(Some("A spec.".into())),
                description_source: Some(Some(CONTENT.into())),
            },
            set_properties: json!({
                "okf:generator": "okf.describe", "okf:model": "test-model",
                "okf:source_content_id": {"entry_id": ENTRY, "revision": "4"}
            })
            .as_object()
            .expect("props")
            .clone(),
            remove_properties: Vec::new(),
        }],
        None,
        None,
        normalise,
    )
    .expect("a contract change");
    let payload = change.payload();
    assert_eq!(
        change::parse(&payload, normalise).expect("parses"),
        change,
        "the contract parser reads it back"
    );
    for case in ["path", "revoked", "unprobed"] {
        let dir = scratch(&format!("proposal-{case}"));
        let local = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
            database: "work".to_owned(),
            path: dir.join("work.sqlite"),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
        let mut row = proposal_row(payload.clone());
        "open".clone_into(&mut row.status);
        let row = serde_json::to_value(row).expect("row");
        let answer: Answer = Box::new(move |descriptor, params| match descriptor {
            PROPOSAL => Some(json!([row.clone()])),
            crate::annotation::RESOLVE if resolves(params) && case == "path" => Some(resolved("4")),
            READ_STATUS if case == "path" => Some(status_row()),
            // The probe after the refused lookup: nothing comes back.
            READ_STATUS if case == "unprobed" => None,
            _ => Some(json!("forbidden")),
        });
        let source = Source {
            database: "work".into(),
            replica: Arc::new(Served {
                inner: Arc::new(local),
                answer,
            }),
            actor: "ana".into(),
            client: "dev1".into(),
        };
        let dispatcher = dispatcher(module_over(&dir, Ok(source)));
        let answer = dispatcher
            .call(
                "graph.proposal",
                json!({"target": work(), "proposal_id": "01JP0000000000000000000001"}),
            )
            .await;
        if case == "path" {
            let answer = answer.expect("answered");
            assert_eq!(
                answer["sources"],
                json!({ENTRY: "notes/specs/spec.md"}),
                "{answer}"
            );
            let props = &answer["revisions"][0]["change"]["ops"][0]["set_properties"];
            assert_eq!(props["okf:source_content_id"]["revision"], json!("4"));
        } else {
            assert!(answer.is_err(), "{case}: {answer:?}");
        }
        drop(dispatcher);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
