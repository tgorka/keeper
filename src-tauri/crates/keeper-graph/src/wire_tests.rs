//! 123.4: eligibility (AC11), the device-local record and its caps' count (AC5, AC6), the reviewer-role refusal (A-21 c), and the list's view model and decide input (AC12), over real replicas and a scripted server port.

#![allow(clippy::unwrap_used)]

use std::borrow::Cow;
use std::fmt::Display;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use keeper_graph_api::{wire_gate, WireProposalStatus};
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{
    DomainRef, Door, ErrorCode, Gate, Listener, OpenProposals, ProposalMade, WireHost, WirePolicy,
    WriteMode,
};
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use crate::protocol::tag::normalise;
use crate::protocol::{change, proposal};
use crate::wire_host::{
    eligibility, read_record, record_path, revision_status, GraphWireHost, HeldDomain, Ineligible,
    WireProposalRecord,
};
use crate::wire_list::{decide_input, wire_proposals};

use scripted::Scripted;

const SERVER: &str = "https://hq.example";
const P1: &str = "01JF0000000000000000000009";
const P2: &str = "01JF0000000000000000000008";
const N1: &str = "01JF0000000000000000000001";
const N2: &str = "01JF0000000000000000000002";

mod scripted {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use keeper_ports::{
        BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, RefusedCommit, Replica,
        ReplicaError, ReplicaState, RowOp, RowWrites, Unit, UploadRefusal, WindowBase, WindowState,
    };
    use serde_json::{Map, Value};

    pub struct Scripted {
        inner: Arc<dyn Replica>,
        granted: Mutex<Vec<String>>,
        remote: Mutex<Vec<(String, Value)>>,
        answers: Mutex<HashMap<String, Vec<Map<String, Value>>>>,
    }

    impl Scripted {
        pub fn new(inner: Arc<dyn Replica>) -> Self {
            Self {
                inner,
                granted: Mutex::new(Vec::new()),
                remote: Mutex::new(Vec::new()),
                answers: Mutex::new(HashMap::new()),
            }
        }

        pub fn set_granted(&self, dirs: &[&str]) {
            let mut guard = self.granted.lock().unwrap();
            *guard = dirs.iter().map(|dir| (*dir).to_string()).collect();
        }

        pub fn set_answer(&self, key: &str, rows: Vec<Map<String, Value>>) {
            self.answers.lock().unwrap().insert(key.to_string(), rows);
        }

        pub fn remote_calls(&self) -> Vec<(String, Value)> {
            self.remote.lock().unwrap().clone()
        }
    }

    impl Replica for Scripted {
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

        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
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
            if table == "actors" && variable == "dir" {
                Ok(self.granted.lock().unwrap().clone())
            } else {
                self.inner.granted(table, variable)
            }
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
            name: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            let id = params["proposal_id"]
                .as_str()
                .or_else(|| params["id"].as_str())
                .unwrap_or("");
            let key = format!("{name}:{id}");
            self.remote.lock().unwrap().push((name.to_string(), params));
            Ok(self
                .answers
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_default())
        }

        fn remote_command(
            &self,
            descriptor: &str,
            request_id: &str,
            envelope: Value,
        ) -> Result<CommandResult, ReplicaError> {
            self.inner.remote_command(descriptor, request_id, envelope)
        }

        fn sync_now(&self) {
            self.inner.sync_now();
        }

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
    }
}

trait ReasonText {
    fn reason_str(&self) -> Option<&str>;
}

impl ReasonText for String {
    fn reason_str(&self) -> Option<&str> {
        Some(self.as_str())
    }
}

impl ReasonText for &str {
    fn reason_str(&self) -> Option<&str> {
        Some(*self)
    }
}

impl ReasonText for Cow<'_, str> {
    fn reason_str(&self) -> Option<&str> {
        Some(self.as_ref())
    }
}

impl ReasonText for Option<String> {
    fn reason_str(&self) -> Option<&str> {
        self.as_deref()
    }
}

impl ReasonText for Option<&str> {
    fn reason_str(&self) -> Option<&str> {
        *self
    }
}

trait IntoRecords {
    fn into_records(self) -> Vec<WireProposalRecord>;
}

impl IntoRecords for Vec<WireProposalRecord> {
    fn into_records(self) -> Vec<WireProposalRecord> {
        self
    }
}

impl<E: std::fmt::Debug> IntoRecords for Result<Vec<WireProposalRecord>, E> {
    fn into_records(self) -> Vec<WireProposalRecord> {
        self.unwrap()
    }
}

fn err_text(err: &impl Display) -> String {
    err.to_string()
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected JSON object, got {other}"),
    }
}

fn domain_ref(db: &str) -> DomainRef {
    DomainRef {
        server: SERVER.to_string(),
        domain: db.to_string(),
    }
}

fn open(dir: &Path, db: &str, actor: &str) -> (Source, Arc<Scripted>) {
    let raw = SyncularReplica::open(ReplicaSpec {
        database: db.to_string(),
        path: dir.join(format!("{db}.sqlite")),
        client_id: Some("dev1".to_string()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .unwrap();
    let replica = Arc::new(Scripted::new(Arc::new(raw)));
    let source = Source {
        database: db.to_string(),
        replica: Arc::clone(&replica) as Arc<dyn Replica>,
        actor: actor.to_string(),
        client: "dev1".to_string(),
    };
    (source, replica)
}

fn actors(source: &Source, rows: &[(&str, &str)]) {
    let ops = rows
        .iter()
        .map(|(id, kind)| RowOp::Upsert {
            table: "actors".to_string(),
            values: obj(json!({
                "id": id,
                "kind": kind,
                "display_name": id,
                "family": null,
                "dir": source.database,
                "created_at_ms": 1,
                "author_actor": "server",
                "author_client": "server",
            })),
            base_version: None,
        })
        .collect();
    source.replica.mutate(ops).unwrap();
}

fn proposal_row(
    source: &Source,
    proposal_id: &str,
    revision: &str,
    status: &str,
    expires: Option<u64>,
) {
    let values = obj(json!({
        "id": format!("{proposal_id}/{revision}"),
        "graph": source.database,
        "proposal_id": proposal_id,
        "revision": revision,
        "status": status,
        "reason": null,
        "digest": "0".repeat(64),
        "change": "{\"ops\":[]}",
        "reviewers": "[\"ana\"]",
        "expires_at_ms": expires,
        "proposer_actor": "ana",
        "proposer_client": "dev1",
        "proposer_context": null,
        "origin_actor": null,
        "origin_chain": null,
        "source_labels": "[]",
        "created_at_ms": 1,
        "decided_at_ms": null,
        "decided_by": null,
        "decided_event_id": null,
        "author_actor": "server",
        "author_client": "server",
    }));
    source
        .replica
        .mutate(vec![RowOp::Upsert {
            table: "kg_proposals".to_string(),
            values,
            base_version: None,
        }])
        .unwrap();
}

fn host(dir: &Path, sources: Vec<(DomainRef, Source)>, clock: Arc<AtomicU64>) -> GraphWireHost {
    let listed: Vec<DomainRef> = sources.iter().map(|(domain, _)| domain.clone()).collect();
    let domains: Vec<HeldDomain> = sources
        .into_iter()
        .map(|(domain, source)| HeldDomain { domain, source })
        .collect();
    let clock_fn: Arc<dyn Fn() -> u64 + Send + Sync> =
        Arc::new(move || clock.load(Ordering::SeqCst));
    GraphWireHost::new(
        move || WirePolicy {
            listener: Listener::App,
            domains: listed.clone(),
            writes: WriteMode::Propose,
        },
        domains,
        dir.to_path_buf(),
        clock_fn,
    )
}

fn proposed_answer(proposal_id: &str, revision: &str, digest: &str) -> Value {
    json!({
        "ok": true,
        "outcome": {
            "outcome": "proposed",
            "detail": {
                "proposal_id": proposal_id,
                "proposal_revision": revision,
                "proposal_digest": digest,
            }
        }
    })
}

fn sample_change() -> Value {
    json!({
        "ops": [
            {
                "op": "update_node",
                "id": N1,
                "expected_revision": "1",
                "set": { "title": "New" },
            },
            {
                "op": "archive_node",
                "id": N2,
                "expected_revision": "1",
            }
        ]
    })
}

fn remote_proposal_row(
    proposal_id: &str,
    status: &str,
    expires_at_ms: u64,
    change_value: &Value,
) -> Map<String, Value> {
    obj(json!({
        "id": format!("{proposal_id}/1"),
        "proposal_id": proposal_id,
        "revision": "1",
        "status": status,
        "reason": null,
        "digest": "a".repeat(64),
        "change": change_value,
        "reviewers": ["ana"],
        "expires_at_ms": expires_at_ms,
        "proposer_actor": "ana",
        "created_at_ms": 1,
        "decided_at_ms": null,
        "decided_by": null,
        "decided_event_id": null,
    }))
}

fn remote_node_row(id: &str, title: &str) -> Map<String, Value> {
    obj(json!({
        "id": id,
        "kind": "Concept",
        "title": title,
        "description": null,
        "description_source_id": null,
        "properties": {},
        "lifecycle": "active",
        "merged_into_id": null,
        "revision": "1",
        "lifecycle_revision": "1",
        "tags": [],
    }))
}

#[test]
fn eligibility_needs_a_synced_directory_naming_this_person_alone() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");

    assert!(matches!(eligibility(&src), Err(Ineligible::NeverSynced)));

    scripted.set_granted(&["tgdrive"]);
    assert!(matches!(eligibility(&src), Err(Ineligible::NotThisPerson)));

    actors(&src, &[("ana", "person"), ("nixie", "agent")]);
    assert!(eligibility(&src).is_ok());

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src.clone())],
        Arc::new(AtomicU64::new(10)),
    );
    assert!(wire_host.eligible(&domain).is_ok());

    actors(&src, &[("bob", "person")]);
    assert!(matches!(eligibility(&src), Err(Ineligible::OtherPerson)));

    let err = wire_host.eligible(&domain).unwrap_err();
    let message = err_text(&err);
    assert!(
        message.contains("another person"),
        "expected refusal mentioning another person, got: {message}"
    );
}

#[test]
fn a_proposal_answer_is_recorded_once_with_its_door_and_size() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src)],
        Arc::new(AtomicU64::new(5)),
    );
    let answer = proposed_answer("P1", "1", "abc");

    wire_host
        .proposed(&ProposalMade {
            requested: "graph.apply",
            operation: "graph.propose",
            domain: &domain,
            door: Door::Mcp,
            at_ms: 5,
            expires_at_ms: Some(100),
            change_bytes: 42,
            gated: true,
            answer: &answer,
        })
        .unwrap();

    assert!(record_path(dir.path()).ends_with("wire/proposals.jsonl"));

    let records = read_record(dir.path()).into_records();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.proposal_id, "P1");
    assert_eq!(record.revision, "1");
    assert_eq!(record.digest, "abc");
    assert_eq!(record.server, SERVER);
    assert_eq!(record.domain, "tgdrive");
    assert_eq!(record.at_ms, 5);
    assert_eq!(record.expires_at_ms, Some(100));
    assert_eq!(record.door, "mcp");
    assert_eq!(record.bytes, 42);
    assert!(record.gated);
}

#[test]
fn keeper_hq_refusing_a_reviewer_is_answered_refused() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src)],
        Arc::new(AtomicU64::new(5)),
    );

    for reason in ["invalid_change", "forbidden"] {
        let answer = json!({
            "ok": true,
            "outcome": {
                "outcome": "rejected",
                "reason": reason,
            }
        });
        let err = wire_host
            .proposed(&ProposalMade {
                requested: "graph.apply",
                operation: "graph.propose",
                domain: &domain,
                door: Door::Mcp,
                at_ms: 5,
                expires_at_ms: Some(100),
                change_bytes: 16,
                gated: true,
                answer: &answer,
            })
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason.reason_str(), Some("not_reviewer"));
    }

    assert!(read_record(dir.path()).into_records().is_empty());
}

#[test]
fn open_proposals_count_what_is_open_now() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src.clone())],
        Arc::new(AtomicU64::new(50)),
    );

    let first = proposed_answer("P1", "1", "d1");
    wire_host
        .proposed(&ProposalMade {
            requested: "graph.apply",
            operation: "graph.propose",
            domain: &domain,
            door: Door::Mcp,
            at_ms: 10,
            expires_at_ms: Some(100),
            change_bytes: 10,
            gated: true,
            answer: &first,
        })
        .unwrap();

    let second = proposed_answer("P2", "1", "d2");
    wire_host
        .proposed(&ProposalMade {
            requested: "graph.apply",
            operation: "graph.propose",
            domain: &domain,
            door: Door::Mcp,
            at_ms: 11,
            expires_at_ms: Some(1000),
            change_bytes: 20,
            gated: true,
            answer: &second,
        })
        .unwrap();

    assert_eq!(
        wire_host.open_proposals(50),
        OpenProposals {
            count: 2,
            bytes: 30,
        }
    );
    assert_eq!(
        wire_host.open_proposals(100),
        OpenProposals {
            count: 1,
            bytes: 20,
        }
    );

    proposal_row(&src, "P2", "1", "approved", Some(1000));
    assert_eq!(
        revision_status(&src, "P2", "1").as_deref(),
        Some("approved")
    );
    assert_eq!(
        wire_host.open_proposals(50),
        OpenProposals {
            count: 1,
            bytes: 10,
        }
    );
}

#[test]
fn the_list_renders_every_operation_and_approve_sends_its_digest() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src)],
        Arc::new(AtomicU64::new(10)),
    );

    let answer = proposed_answer(P1, "1", &"a".repeat(64));
    wire_host
        .proposed(&ProposalMade {
            requested: "graph.apply",
            operation: "graph.propose",
            domain: &domain,
            door: Door::Mcp,
            at_ms: 1,
            expires_at_ms: Some(5000),
            change_bytes: 64,
            gated: true,
            answer: &answer,
        })
        .unwrap();

    let ch = sample_change();
    let parsed = change::parse(&ch, normalise).expect("valid change");
    scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5000, &ch)],
    );
    scripted.set_answer(
        &format!("graph.get_node:{N1}"),
        vec![remote_node_row(N1, "Old")],
    );

    let vm = wire_proposals(&wire_host, 10);
    assert_eq!(vm.entries.len(), 1);
    let entry = &vm.entries[0];
    assert_eq!(entry.status, WireProposalStatus::Open);

    let kinds: Vec<&str> = entry.operations.iter().map(|op| op.kind.as_str()).collect();
    assert_eq!(kinds, vec!["update_node", "archive_node"]);

    assert_eq!(entry.counts.len(), 2);
    assert!(entry
        .counts
        .iter()
        .any(|item| item.kind == "update_node" && item.count == 1));
    assert!(entry
        .counts
        .iter()
        .any(|item| item.kind == "archive_node" && item.count == 1));

    assert_eq!(entry.operations[0].names.len(), 1);
    assert_eq!(entry.operations[0].names[0].id, N1);
    assert_eq!(entry.operations[0].names[0].title.as_deref(), Some("Old"));
    assert_eq!(entry.operations[1].names.len(), 1);
    assert_eq!(entry.operations[1].names[0].id, N2);
    assert_eq!(entry.operations[1].names[0].title, None);

    assert!(!entry.approvable);
    assert!(decide_input(entry, true).is_err());
    let reject = decide_input(entry, false).unwrap();
    assert_eq!(reject["decision"], json!("reject"));
    assert!(scripted
        .remote_calls()
        .iter()
        .any(|(name, _)| name == "graph.proposal"));

    scripted.set_answer(
        &format!("graph.get_node:{N2}"),
        vec![remote_node_row(N2, "Gone")],
    );

    let resolved = wire_proposals(&wire_host, 10);
    assert_eq!(resolved.entries.len(), 1);
    let ready = &resolved.entries[0];
    assert_eq!(ready.operations[1].names[0].title.as_deref(), Some("Gone"));
    assert!(ready.approvable);

    let expected_proposal = proposal::Proposal::new(
        P1.to_string(),
        None,
        parsed,
        vec!["ana".to_string()],
        Some(5000),
    )
    .unwrap();
    let expected_digest = proposal::digest("tgdrive", &expected_proposal).unwrap();
    assert_eq!(ready.digest, expected_digest);

    let approve = decide_input(ready, true).unwrap();
    assert_eq!(approve["decision"], json!("approve"));
    assert_eq!(approve["proposal_digest"], json!(expected_digest));
    assert_eq!(
        approve["target"],
        json!({ "server": SERVER, "domain": "tgdrive" })
    );
}

#[test]
fn expired_by_the_clock_before_any_decision() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src)],
        Arc::new(AtomicU64::new(10)),
    );

    let answer = proposed_answer(P1, "1", &"a".repeat(64));
    wire_host
        .proposed(&ProposalMade {
            requested: "graph.apply",
            operation: "graph.propose",
            domain: &domain,
            door: Door::Mcp,
            at_ms: 1,
            expires_at_ms: Some(5),
            change_bytes: 64,
            gated: true,
            answer: &answer,
        })
        .unwrap();

    let ch = sample_change();
    let _ = change::parse(&ch, normalise).expect("valid change");
    scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5, &ch)],
    );
    scripted.set_answer(
        &format!("graph.get_node:{N1}"),
        vec![remote_node_row(N1, "Old")],
    );
    scripted.set_answer(
        &format!("graph.get_node:{N2}"),
        vec![remote_node_row(N2, "Gone")],
    );

    let vm = wire_proposals(&wire_host, 10);
    assert_eq!(vm.entries.len(), 1);
    let entry = &vm.entries[0];
    assert_eq!(entry.status, WireProposalStatus::Expired);
    assert!(!entry.approvable);
    assert!(decide_input(entry, true).is_err());

    let reject = decide_input(entry, false).unwrap();
    assert_eq!(reject["decision"], json!("reject"));
}

#[test]
fn a_proposal_made_by_hand_is_not_listed() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);

    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src.clone())],
        Arc::new(AtomicU64::new(10)),
    );

    let answer = proposed_answer(P1, "1", &"a".repeat(64));
    wire_host
        .proposed(&ProposalMade {
            requested: "graph.apply",
            operation: "graph.propose",
            domain: &domain,
            door: Door::Mcp,
            at_ms: 1,
            expires_at_ms: Some(5000),
            change_bytes: 64,
            gated: true,
            answer: &answer,
        })
        .unwrap();

    let ch = sample_change();
    proposal_row(&src, P2, "1", "open", Some(5000));
    scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5000, &ch)],
    );
    scripted.set_answer(
        &format!("graph.proposal:{P2}"),
        vec![remote_proposal_row(P2, "open", 5000, &ch)],
    );

    let vm = wire_proposals(&wire_host, 10);
    assert_eq!(vm.entries.len(), 1);
    assert_eq!(vm.entries[0].proposal_id, P1);
}

/// `kg_nodes` rows `(id, kind)` and `kg_edges` rows `(id, type, from, to)`
/// in `source`'s replica, as a sync would leave them.
fn graph_rows(source: &Source, nodes: &[(&str, &str)], edges: &[(&str, &str, &str, &str)]) {
    let common = |id: &str| {
        json!({
            "id": id,
            "graph": source.database,
            "properties": "{}",
            "lifecycle": "active",
            "revision": "1",
            "created_event_id": "e",
            "updated_event_id": "e",
            "author_actor": "server",
            "author_client": "server",
        })
    };
    let mut ops = Vec::new();
    for (id, kind) in nodes {
        let mut values = obj(common(id));
        values.extend(obj(json!({
            "kind": kind,
            "title": id,
            "description": null,
            "description_source_id": null,
            "merged_into_id": null,
            "lifecycle_revision": "1",
        })));
        ops.push(RowOp::Upsert {
            table: "kg_nodes".to_string(),
            values,
            base_version: None,
        });
    }
    for (id, edge_type, from, to) in edges {
        let mut values = obj(common(id));
        values.extend(obj(
            json!({"type": edge_type, "from_id": from, "to_id": to}),
        ));
        ops.push(RowOp::Upsert {
            table: "kg_edges".to_string(),
            values,
            base_version: None,
        });
    }
    source.replica.mutate(ops).unwrap();
}

/// M3 (AC4, CR-4): the replica's facts behind the gate. A held `Vocabulary`
/// or `Guidance` node, a held `guidance_scope` edge (between two `Concept`
/// nodes, so its type alone decides) and an id the replica does not hold
/// make a change a proposal; a held `Concept` and an ordinary edge pass.
#[test]
fn the_replica_tells_the_gate_what_never_lands_directly() {
    const N3: &str = "01JF0000000000000000000003";
    const N4: &str = "01JF0000000000000000000004";
    const E1: &str = "01JF00000000000000000000E1";
    const E2: &str = "01JF00000000000000000000E2";
    const UNKNOWN: &str = "01JF0000000000000000000099";
    let dir = tempdir().unwrap();
    let (src, _scripted) = open(dir.path(), "tgdrive", "ana");
    graph_rows(
        &src,
        &[
            (N1, "Concept"),
            (N2, "Vocabulary"),
            (N3, "Guidance"),
            (N4, "Concept"),
        ],
        &[(E1, "guidance_scope", N1, N4), (E2, "related", N1, N4)],
    );
    let domain = domain_ref("tgdrive");
    let wire_host = host(
        dir.path(),
        vec![(domain.clone(), src)],
        Arc::new(AtomicU64::new(1)),
    );
    let facts = wire_host.facts(&domain);
    let gate = |op: Value| wire_gate(&json!({"ops": [op]}), &*facts);
    let update_node = |id: &str| json!({"op": "update_node", "id": id, "expected_revision": "1", "set": {"title": "t"}});
    let update_edge =
        |id: &str| json!({"op": "update_edge", "id": id, "expected_revision": "1", "set": {}});
    let propose = |reason: &str| Gate::ProposeOnly(reason.to_owned());

    assert_eq!(gate(update_node(N2)), propose("gated_kind:Vocabulary"));
    assert_eq!(gate(update_node(N3)), propose("gated_kind:Guidance"));
    assert_eq!(gate(update_edge(E1)), propose("gated_edge:guidance_scope"));
    assert_eq!(gate(update_node(UNKNOWN)), propose("unknown_node"));
    assert_eq!(gate(update_edge(UNKNOWN)), propose("unknown_edge"));
    assert_eq!(gate(update_node(N1)), Gate::Pass);
    assert_eq!(gate(update_edge(E2)), Gate::Pass);
}
