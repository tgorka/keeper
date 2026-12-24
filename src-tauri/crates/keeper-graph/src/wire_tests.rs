//! 123.4: eligibility (AC11), the device-local record and its caps' count (AC5, AC6), the reviewer-role refusal (A-21 c), and the list's view model, decide input and decision answer (AC4, AC12), over real replicas and a scripted server port.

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

use crate::client::GraphClientError;
use crate::module::outcome_answer;
use crate::outcome::{GraphOutcome, PendingCause};
use crate::protocol::tag::normalise;
use crate::protocol::wire::ProposalRow;
use crate::protocol::{change, proposal};
use crate::wire_host::{
    eligibility, read_record, record_path, revision_status, GraphWireHost, HeldDomain, Ineligible,
    WireProposalRecord,
};
use crate::wire_list::{
    decide_input, decision_vm, status_of, wire_proposals, DECISION_PENDING, DECISION_REFUSED,
    DECISION_UNREACHED,
};

use keeper_testkit::scripted::Scripted;

const SERVER: &str = "https://hq.example";
const P1: &str = "01JF0000000000000000000009";
const P2: &str = "01JF0000000000000000000008";
const N1: &str = "01JF0000000000000000000001";
const N2: &str = "01JF0000000000000000000002";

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
    host_with(dir, sources, clock, |_| Ok(()))
}

fn host_with(
    dir: &Path,
    sources: Vec<(DomainRef, Source)>,
    clock: Arc<AtomicU64>,
    listable: impl Fn(&DomainRef) -> Result<(), String> + Send + Sync + 'static,
) -> GraphWireHost {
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
            group_domains: Vec::new(),
            writes: WriteMode::Propose,
            surfaces: false,
            web: false,
        },
        domains,
        listable,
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

/// 123.7 (A-9, A-22 d): the composition's listing rule is asked after the
/// replica's half, at every call: a domain the replica would list is refused
/// with the rule's sentence while the rule says no, and the replica's
/// sentence wins while the replica says no.
#[test]
fn the_composition_s_listing_rule_is_asked_at_every_call() {
    use std::sync::atomic::AtomicBool;
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "tgdrive", "ana");
    let domain = domain_ref("tgdrive");
    let personal = Arc::new(AtomicBool::new(true));
    let rule = Arc::clone(&personal);
    let wire_host = host_with(
        dir.path(),
        vec![(domain.clone(), src.clone())],
        Arc::new(AtomicU64::new(10)),
        move |_| {
            if rule.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("a group's domain".to_owned())
            }
        },
    );
    personal.store(false, Ordering::SeqCst);
    let first = wire_host.eligible(&domain).unwrap_err();
    assert!(first.contains("not reached"), "replica first: {first}");

    scripted.set_granted(&["tgdrive"]);
    actors(&src, &[("ana", "person")]);
    assert_eq!(wire_host.eligible(&domain).unwrap_err(), "a group's domain");
    personal.store(true, Ordering::SeqCst);
    assert!(wire_host.eligible(&domain).is_ok());
}

/// D-52: a group's domain is listed once its directory names this person,
/// whoever else it names, and the composition's rule says it is a group's;
/// a host given no such rule lists none. Settings offers it with the groups.
#[test]
fn a_groups_domain_needs_a_directory_naming_this_person_and_the_group_rule() {
    let dir = tempdir().unwrap();
    let (src, scripted) = open(dir.path(), "team", "ana");
    let domain = domain_ref("team");
    let build = || {
        host_with(
            dir.path(),
            vec![(domain.clone(), src.clone())],
            Arc::new(AtomicU64::new(10)),
            |_| Err("not your own".to_owned()),
        )
    };
    let with_rule = build().with_groups(|_| Ok(()));
    assert!(with_rule.group_eligible(&domain).is_err(), "never synced");
    scripted.set_granted(&["team"]);
    actors(&src, &[("bob", "person")]);
    assert_eq!(
        with_rule.group_eligible(&domain).unwrap_err(),
        Ineligible::NotThisPerson.sentence()
    );
    actors(&src, &[("ana", "person")]);
    assert!(with_rule.group_eligible(&domain).is_ok());
    assert!(with_rule.eligible(&domain).is_err(), "never as her own");
    let standing = with_rule.standing(&domain);
    assert!(standing.group && standing.reason.is_none());

    let without = build();
    assert!(without.group_eligible(&domain).is_err());
    assert!(!without.standing(&domain).group);
    let refusing = build().with_groups(|_| Err("no group's".to_owned()));
    assert_eq!(refusing.group_eligible(&domain).unwrap_err(), "no group's");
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

/// E04-REQ-20: no program on the socket has a word in the mark that a note is
/// its person's own writing, by whichever operation, named or not; nothing is
/// queued, sent or proposed.
#[tokio::test(flavor = "current_thread")]
async fn no_program_marks_a_note() {
    use crate::river_tests::{id, node, target};
    const OWN: u32 = 930;
    let w = crate::journey_tests::wire();
    let held = json!({"keeper:written": true, "$locator": {"kind": "internal",
        "management": "managed", "locator": format!("files:tgdrive/{}", id(931)),
        "selector": null, "version": null, "format": null}});
    let mut own = node(OWN, "Resource", "Mine", held);
    if let RowOp::Upsert { values, .. } = &mut own {
        values.insert("lifecycle".into(), json!("archived"));
    }
    w.replica
        .mutate(vec![own, node(932, "Resource", "Theirs", json!({}))])
        .unwrap();

    let create = json!({"op": "create_node", "id": id(940), "kind": "Resource", "title": "T",
                        "properties": {"keeper:written": true}});
    let update = |set: Value, remove: Value| {
        json!({"op": "update_node", "id": id(932), "expected_revision": "1", "set": {},
               "set_properties": set, "remove_properties": remove})
    };
    let back = json!({"op": "unarchive_node", "id": id(OWN), "expected_revision": "1"});
    let named = [
        create,
        update(json!({"keeper:written": true}), json!([])),
        update(json!({"keeper:written": false}), json!([])),
        update(json!({}), json!(["keeper:written"])),
    ];
    let mut asked = 0;
    for door in [Door::Cli, Door::Mcp, Door::Web] {
        for op in named.iter().chain([&back]) {
            for (operation, member) in [
                ("graph.apply", None),
                ("graph.enqueue", None),
                ("graph.propose", Some("change")),
            ] {
                let mut input = match member {
                    None => json!({"ops": [op]}),
                    Some(member) => json!({member: {"ops": [op]}}),
                };
                input["target"] = target();
                let answer = w.wire.call(door, "c1", operation, input).await;
                assert!(refuses(&answer), "{door:?} {operation} {op}: {answer:?}");
                asked += 1;
            }
        }
        let value = json!({"kind": "boolean", "value": true});
        for edit in [
            json!({"kind": "set_property", "node_id": id(932), "key": "keeper:written", "value": value}),
            json!({"kind": "set_property", "node_id": id(932), "key": " keeper:written ", "value": value}),
            json!({"kind": "remove_property", "node_id": id(932), "key": "keeper:written"}),
            json!({"kind": "restore_node", "node_id": id(OWN)}),
            json!({"kind": "add_entry", "entry_id": id(931), "text": "t", "written": true}),
            json!({"kind": "hold_entry", "node_id": id(932)}),
            json!({"kind": "file_entry", "entry_id": id(931), "folder": id(930)}),
            json!({"kind": "unfile_entry", "entry_id": id(931), "folder": id(930),
                   "filed": {"was": {"tags": [], "properties": {}},
                             "gave": {"tags": [], "properties": {"keeper:written": true}},
                             "archived": [], "made": [], "had": []}}),
        ] {
            for (operation, extra) in [("graph.edit", None), ("graph.propose", Some(()))] {
                let input = json!({"target": target(), "edit": edit});
                let answer = w.wire.call(door, "c1", operation, input).await;
                assert!(refuses(&answer), "{door:?} {operation} {edit}: {answer:?}");
                asked += usize::from(extra.is_none());
            }
        }
    }
    assert_eq!(asked, 69);
    assert!(
        w.recording.commands().is_empty(),
        "nothing sent or proposed"
    );
    assert!(
        !crate::ui::queue_file(w.dir.path(), "tgdrive").exists() || {
            let pending = w
                .local
                .call("graph.pending", json!({"target": target()}))
                .await
                .unwrap();
            pending["entries"] == json!([])
        }
    );
}

/// D-76, D-90: no program on the socket takes the name of a version away or gives
/// another in its place, through whichever door and operation, a change that writes
/// the whole node among them; nothing is queued, sent or proposed. It may give a name
/// beside the others. An approval and a reversal are no operations there at all.
#[tokio::test(flavor = "current_thread")]
async fn no_program_takes_the_name_of_a_version_away() {
    use crate::module::NAMES_STAY;
    use crate::river_tests::{id, node, target};
    use crate::ui::version_edits::NAMES_UNSEEN;
    const FILE: u32 = 933;
    let locator = |entry: u32| {
        json!({"kind": "internal", "management": "managed",
               "locator": format!("files:tgdrive/{}", id(entry)),
               "selector": null, "version": null, "format": null})
    };
    let sent = json!([{"revision": "3", "name": "sent"}]);
    let held = json!({"keeper:versions": sent, "$locator": locator(934)});
    // Ten writes a minute reach a handler from one listener: a few cases have one, so
    // none is refused for having come too often.
    let listener = || {
        let w = crate::journey_tests::wire();
        let known = json!({"$definition": {"defines": "keeper:versions", "of": "property",
            "status": "active"}});
        let entry = json!({"id": id(934), "domain": "tgdrive", "drive_key": "tgdrive/main",
            "parent_id": id(935), "name": "offer.md", "name_fold": "offer.md",
            "kind": "file", "content_id": null, "size": 1, "media_type": null, "mtime_ms": 1,
            "mode": "normal", "revision": "5", "lifecycle": "live", "created_event_id": "e",
            "updated_event_id": "e", "updated_seq": "1", "author_actor": "ana",
            "author_client": "dev1"});
        let row = |table: &str, values: Value| RowOp::Upsert {
            table: table.to_owned(),
            values: obj(values),
            base_version: None,
        };
        let named = json!({"entry_id": id(934), "graph": "tgdrive", "node_id": id(FILE),
            "node_kind": "Resource"});
        w.replica
            .mutate(vec![
                node(FILE, "Resource", "Offer", held.clone()),
                node(936, "Vocabulary", "keeper:versions", known),
                row("files_entries", entry),
                row("kg_file_refs", named),
            ])
            .unwrap();
        w
    };
    // Why a call was refused: the rule on names, by the gate or by the handler, or
    // that the door is shut to such a call at all.
    let by_the_rule = |answer: &keeper_runtime_api::Reply| match answer {
        Err(error) => {
            [NAMES_STAY, NAMES_UNSEEN].contains(&error.detail.as_str())
                || error.reason == "keeper:versions"
        }
        Ok(answer) => answer["ok"] == false && answer["sentence"] == NAMES_STAY,
    };
    let update = |n: u32, set: Value, remove: Value| {
        let mut op = json!({"op": "update_node", "id": id(n), "expected_revision": "1"});
        for (key, value) in [("set_properties", set), ("remove_properties", remove)] {
            if value != json!({}) && value != json!([]) {
                op[key] = value;
            }
        }
        op
    };
    let moved = json!([{"revision": "4", "name": "sent"}]);
    let renamed = json!([{"revision": "3", "name": "signed"}]);
    let taking = [
        update(FILE, json!({}), json!(["keeper:versions"])),
        update(FILE, json!({"keeper:versions": []}), json!([])),
        update(FILE, json!({"keeper:versions": moved}), json!([])),
        update(
            FILE,
            json!({"keeper:versions": renamed, "okf:status": "x"}),
            json!([]),
        ),
        update(FILE, json!({"$locator": locator(937)}), json!([])),
        // One that is not on this device: nobody here can say what it holds.
        update(938, json!({"keeper:versions": sent}), json!([])),
    ];
    let mut asked: Vec<(&str, Value)> = Vec::new();
    for op in &taking {
        asked.push(("graph.apply", json!({"ops": [op]})));
        asked.push(("graph.enqueue", json!({"ops": [op]})));
        asked.push(("graph.propose", json!({"change": {"ops": [op]}})));
    }
    for edit in [
        json!({"kind": "name", "entry_id": id(934), "revision": "3"}),
        json!({"kind": "name", "entry_id": id(934), "revision": "3", "name": "signed"}),
    ] {
        asked.push(("graph.edit_version", json!({"edit": edit})));
    }
    // The other edits have no word in it either, and say so in their own.
    let mut others: Vec<(&str, Value)> = vec![(
        "graph.edit_version",
        json!({"edit": {"kind": "variant", "entry_id": id(934), "of": id(FILE)}}),
    )];
    for edit in [
        json!({"kind": "remove_property", "node_id": id(FILE), "key": "keeper:versions"}),
        json!({"kind": "set_property", "node_id": id(FILE), "key": "keeper:versions",
               "value": {"kind": "text", "value": ""}}),
    ] {
        others.push(("graph.edit", json!({"edit": edit})));
        others.push(("graph.propose", json!({"edit": edit})));
    }
    let cases: Vec<(bool, &(&str, Value))> = asked
        .iter()
        .map(|case| (true, case))
        .chain(others.iter().map(|case| (false, case)))
        .collect();
    let mut ruled = 0;
    for door in [Door::Cli, Door::Mcp, Door::Web] {
        for some in cases.chunks(8) {
            let w = listener();
            for (n, (names, (operation, input))) in some.iter().enumerate() {
                let mut input = input.clone();
                input["target"] = target();
                let answer = w
                    .wire
                    .call(door, &format!("c{n}"), operation, input.clone())
                    .await;
                assert!(refuses(&answer), "{door:?} {operation} {input}: {answer:?}");
                let closed = matches!(&answer, Err(e) if e.reason == "no_proposal_form");
                if *names && !closed {
                    assert!(
                        by_the_rule(&answer),
                        "{door:?} {operation} {input}: {answer:?}"
                    );
                    ruled += 1;
                }
            }
            let commands = w.recording.commands();
            assert!(commands.is_empty(), "{door:?}: {commands:?}");
            let queue = crate::ui::queue_file(w.dir.path(), "tgdrive");
            if queue.exists() {
                let pending = json!({"target": target()});
                let pending = w.local.call("graph.pending", pending).await.unwrap();
                assert_eq!(pending["entries"], json!([]), "{door:?}");
            }
        }
        let w = listener();
        for operation in ["graph.decide", "graph.reverse", "graph.discard"] {
            let input = json!({"target": target(), "event_id": id(939)});
            let answer = w.wire.call(door, operation, operation, input).await;
            assert!(answer.is_err_and(|error| error.code == ErrorCode::NotFound));
        }
    }
    // Every case at the command line's door but one, a queued change of a node nobody
    // knows, which only a proposal may be; and each change as a proposal at the agents'
    // and the browser's.
    assert_eq!(ruled, 19 + 12 + 12);

    // A name beside the one that stands, by the door that may write.
    let w = listener();
    let given = json!({"target": target(), "edit": {"kind": "name", "entry_id": id(934),
        "revision": "4", "name": "signed"}});
    let answer = w.wire.call(Door::Cli, "given", "graph.edit_version", given);
    let answer = answer.await.unwrap();
    assert_eq!(answer["kept"], true, "{answer}");
}

/// Refused, as an error or as an edit's own answer.
fn refuses(answer: &keeper_runtime_api::Reply) -> bool {
    match answer {
        Err(_) => true,
        Ok(answer) => answer["ok"] == false,
    }
}

fn made<'a>(
    domain: &'a DomainRef,
    door: Door,
    at_ms: u64,
    gated: bool,
    answer: &'a Value,
) -> ProposalMade<'a> {
    ProposalMade {
        requested: "graph.apply",
        operation: "graph.propose",
        domain,
        door,
        at_ms,
        expires_at_ms: Some(5000),
        change_bytes: 64,
        gated,
        answer,
    }
}

/// AC4 and AC12 (M-5, M-7): each entry carries the domain and server it
/// was made in, the time the wire made it, the door the caller declared and
/// whether `apply` made it a proposal, as the record says.
#[test]
fn each_entry_says_where_when_through_which_door_and_why_it_is_a_proposal() {
    let dir = tempdir().unwrap();
    let (tg, tg_scripted) = open(dir.path(), "tgdrive", "ana");
    let (neura, neura_scripted) = open(dir.path(), "neuradrive", "ana");
    for (src, scripted, db) in [
        (&tg, &tg_scripted, "tgdrive"),
        (&neura, &neura_scripted, "neuradrive"),
    ] {
        scripted.set_granted(&[db]);
        actors(src, &[("ana", "person")]);
    }
    let (tg_ref, neura_ref) = (domain_ref("tgdrive"), domain_ref("neuradrive"));
    let wire_host = host(
        dir.path(),
        vec![(tg_ref.clone(), tg), (neura_ref.clone(), neura)],
        Arc::new(AtomicU64::new(10)),
    );
    let first = proposed_answer(P1, "1", &"a".repeat(64));
    let second = proposed_answer(P2, "1", &"b".repeat(64));
    wire_host
        .proposed(&made(&tg_ref, Door::Mcp, 3, true, &first))
        .unwrap();
    wire_host
        .proposed(&made(&neura_ref, Door::Cli, 7, false, &second))
        .unwrap();

    let ch = sample_change();
    tg_scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5000, &ch)],
    );
    neura_scripted.set_answer(
        &format!("graph.proposal:{P2}"),
        vec![remote_proposal_row(P2, "open", 5000, &ch)],
    );

    let vm = wire_proposals(&wire_host, 10);
    let seen: Vec<(&str, &str, &str, u64, &str, bool, &str)> = vm
        .entries
        .iter()
        .map(|e| {
            (
                e.proposal_id.as_str(),
                e.server.as_str(),
                e.domain.as_str(),
                e.made_at_ms,
                e.door.as_str(),
                e.gated,
                e.revision.as_str(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (P2, SERVER, "neuradrive", 7, "cli", false, "1"),
            (P1, SERVER, "tgdrive", 3, "mcp", true, "1"),
        ]
    );
    assert!(vm
        .entries
        .iter()
        .all(|e| e.status == WireProposalStatus::Open));
    assert!(vm.entries.iter().all(|e| e.expires_at_ms == Some(5000)));
}

/// M-2 (AC12, DR-12): a body edit sent under `propose` names its content by
/// the owner node's title and can be approved with the digest of what was
/// rendered; a content id this device cannot read stays unresolved.
#[test]
fn an_update_content_proposal_is_rendered_and_approvable() {
    const C1: &str = "01JF0000000000000000000005";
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
        .proposed(&made(&domain, Door::Cli, 1, false, &answer))
        .unwrap();

    let body = json!({"inline_text": "the new body"});
    let ch = json!({"ops": [{
        "op": "update_content",
        "id": C1,
        "owner_node_id": N1,
        "expected_revision": "1",
        "body": body,
    }]});
    let parsed = change::parse(&ch, normalise).expect("valid change");
    scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5000, &ch)],
    );
    scripted.set_answer(
        &format!("graph.get_node:{N1}"),
        vec![remote_node_row(N1, "Reading list")],
    );

    let unread = wire_proposals(&wire_host, 10);
    let entry = &unread.entries[0];
    assert_eq!(entry.operations[0].names[0].id, C1);
    assert_eq!(entry.operations[0].names[0].title, None);
    assert!(!entry.approvable);
    assert!(decide_input(entry, true).is_err());

    scripted.set_answer(
        &format!("graph.get_content:{C1}"),
        vec![obj(json!({
            "id": C1,
            "owner_node_id": N1,
            "revision": "1",
            "body": {"inline_text": "the old body"},
        }))],
    );
    let vm = wire_proposals(&wire_host, 10);
    let entry = &vm.entries[0];
    assert_eq!(entry.operations.len(), 1);
    let op = &entry.operations[0];
    assert_eq!(op.kind, "update_content");
    let names: Vec<(&str, Option<&str>)> = op
        .names
        .iter()
        .map(|n| (n.id.as_str(), n.title.as_deref()))
        .collect();
    assert_eq!(
        names,
        vec![
            (C1, Some("content of Reading list")),
            (N1, Some("Reading list"))
        ]
    );
    let body_text = body.to_string();
    assert!(op
        .values
        .iter()
        .any(|v| v.field == "body" && v.new == body_text));
    assert!(entry.approvable);

    let expected = proposal::Proposal::new(
        P1.to_string(),
        None,
        parsed,
        vec!["ana".to_string()],
        Some(5000),
    )
    .unwrap();
    let digest = proposal::digest("tgdrive", &expected).unwrap();
    let approve = decide_input(entry, true).unwrap();
    assert_eq!(approve["decision"], json!("approve"));
    assert_eq!(approve["proposal_digest"], json!(digest));
}

fn proposal_status_row(status: &str, expires_at_ms: Option<u64>) -> ProposalRow {
    ProposalRow {
        id: format!("{P1}/1"),
        proposal_id: P1.to_owned(),
        revision: "1".to_owned(),
        status: status.to_owned(),
        reason: None,
        digest: "a".repeat(64),
        change: json!({"ops": []}),
        reviewers: vec!["ana".to_owned()],
        expires_at_ms,
        proposer_actor: "ana".to_owned(),
        created_at_ms: 1,
        decided_at_ms: None,
        decided_by: None,
        decided_event_id: None,
    }
}

/// AC12 (M-3): each revision status as the list shows it, `expired` from the
/// clock while keeper-hq still says `open` (m2).
#[test]
fn the_list_shows_each_status_keeper_hq_holds() {
    use WireProposalStatus as S;
    let cases = [
        ("open", Some(100), 99, S::Open),
        ("open", None, u64::MAX, S::Open),
        ("open", Some(100), 100, S::Expired),
        ("approved", Some(100), 10, S::Approved),
        ("rejected", Some(100), 10, S::Rejected),
        ("expired", Some(100), 10, S::Expired),
        ("superseded", Some(100), 10, S::Superseded),
        ("withdrawn", Some(100), 10, S::Unknown),
    ];
    for (status, expires, now, want) in cases {
        assert_eq!(
            status_of(&proposal_status_row(status, expires), now),
            want,
            "{status} at {now}"
        );
    }
}

/// The `graph.decide` answer keeper's dispatcher gives for `outcome` (its
/// stable code beside it), or for an outcome keeper could not read.
fn decided(outcome: Result<(&GraphOutcome, Option<&str>), &GraphClientError>) -> Value {
    json!({
        "ok": true,
        "request_id": "r",
        "descriptor": "graph.decide",
        "outcome": outcome_answer(outcome),
        "fenced": null,
    })
}

/// AC12 (M-3): keeper-hq's answer to a decision. Accepted is done; an answer
/// keeper has not read yet may still land and is never shown as refused;
/// `proposal_stale` and every coded answer are refusals; a decision that
/// never reached keeper-hq says so.
#[test]
fn a_decision_is_shown_as_keeper_hq_answered() {
    let done = |sentence: Option<&str>| keeper_graph_api::WireDecisionVm {
        ok: true,
        sentence: sentence.map(str::to_owned),
    };
    let refused = |sentence: &str| keeper_graph_api::WireDecisionVm {
        ok: false,
        sentence: Some(sentence.to_owned()),
    };

    let accepted = GraphOutcome::Accepted {
        event_id: "e1".into(),
        graph_seq: "7".into(),
        commit_seq: Some(3),
        detail: Map::new(),
    };
    assert_eq!(decision_vm(&Ok(decided(Ok((&accepted, None))))), done(None));

    let stale = GraphOutcome::Rejected {
        reason: "proposal_stale".into(),
        detail: Map::new(),
    };
    assert_eq!(
        decision_vm(&Ok(decided(Ok((&stale, Some("proposal_stale")))))),
        refused(DECISION_REFUSED)
    );

    for pending in [
        GraphOutcome::Pending {
            cause: PendingCause::Unresolved,
        },
        GraphOutcome::Pending {
            cause: PendingCause::Transport,
        },
        GraphOutcome::PendingVisibility {
            commit_seq: Some(4),
        },
    ] {
        assert_eq!(
            decision_vm(&Ok(decided(Ok((&pending, None))))),
            done(Some(DECISION_PENDING)),
            "{pending:?}"
        );
    }
    assert_eq!(
        decision_vm(&Ok(decided(Err(&GraphClientError::Offline)))),
        done(Some(DECISION_PENDING))
    );

    assert_eq!(
        decision_vm(&Ok(decided(Ok((
            &GraphOutcome::IdempotencyMismatch,
            Some("idempotency_mismatch")
        ))))),
        refused(DECISION_REFUSED)
    );
    let conflict = GraphOutcome::Conflict { detail: Map::new() };
    assert_eq!(
        decision_vm(&Ok(decided(Ok((&conflict, Some("revision_conflict")))))),
        refused(DECISION_REFUSED)
    );
    assert_eq!(
        decision_vm(&Ok(
            json!({"ok": false, "error": "refused", "detail": "no"})
        )),
        refused(DECISION_REFUSED)
    );
    assert_eq!(
        decision_vm(&Err(keeper_runtime_api::OpError::new(
            ErrorCode::Unavailable,
            "graph",
            "away"
        ))),
        refused(DECISION_UNREACHED)
    );
}

/// AC12 (M-3): a proposal keeper still shows open, approved after keeper-hq
/// stored it stale: the answer `proposal_stale` is a refusal, and the list
/// then shows the revision `rejected` with no event, nothing left to
/// decide.
#[test]
fn a_stale_approval_is_refused_and_leaves_the_history_unchanged() {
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
        .proposed(&made(&domain, Door::Cli, 1, false, &answer))
        .unwrap();
    let ch = json!({"ops": [{"op": "archive_node", "id": N1, "expected_revision": "1"}]});
    scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5000, &ch)],
    );
    scripted.set_answer(
        &format!("graph.get_node:{N1}"),
        vec![remote_node_row(N1, "Old")],
    );
    let entry = wire_proposals(&wire_host, 10).entries.remove(0);
    assert!(entry.approvable);
    assert!(decide_input(&entry, true).is_ok());

    let stale = GraphOutcome::Rejected {
        reason: "proposal_stale".into(),
        detail: Map::new(),
    };
    let shown = decision_vm(&Ok(decided(Ok((&stale, Some("proposal_stale"))))));
    assert!(!shown.ok);
    assert_eq!(shown.sentence.as_deref(), Some(DECISION_REFUSED));

    let mut row = remote_proposal_row(P1, "rejected", 5000, &ch);
    row.insert("reason".into(), json!("proposal_stale"));
    row.insert("decided_at_ms".into(), json!(9));
    scripted.set_answer(&format!("graph.proposal:{P1}"), vec![row]);
    let after = wire_proposals(&wire_host, 10).entries.remove(0);
    assert_eq!(after.status, WireProposalStatus::Rejected);
    assert!(!after.approvable);
    assert!(decide_input(&after, true).is_err());
    assert!(decide_input(&after, false).is_err());
}

#[test]
fn a_describe_change_marks_its_generated_values() {
    const C1: &str = "01JF0000000000000000000005";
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
        .proposed(&made(&domain, Door::Cli, 1, false, &answer))
        .unwrap();

    let ch = json!({
        "ops": [
            {
                "op": "create_content",
                "id": C1,
                "owner_node_id": N1,
                "body": {"inline_text": "Model summary"}
            },
            {
                "op": "update_node",
                "id": N1,
                "expected_revision": "1",
                "set": {
                    "description": "Model description",
                    "description_source": C1,
                    "title": "Model title"
                },
                "set_properties": {
                    "okf:generator": "okf.describe",
                    "okf:summary": {
                        "$ref": {
                            "entity_type": "content",
                            "id": C1,
                            "revision": "1"
                        }
                    }
                }
            },
            {
                "op": "update_node",
                "id": N2,
                "expected_revision": "1",
                "set": {
                    "description": "Person description"
                }
            }
        ]
    });
    // The change as the contract carries it (closing review K-M3): the
    // provenance in `set_properties`, never under `set`.
    change::parse(&ch, normalise).expect("a contract-shaped describe change");
    scripted.set_answer(
        &format!("graph.proposal:{P1}"),
        vec![remote_proposal_row(P1, "open", 5000, &ch)],
    );

    let vm = wire_proposals(&wire_host, 10);
    assert_eq!(vm.entries.len(), 1);
    let ops = &vm.entries[0].operations;
    assert_eq!(ops.len(), 3);
    let flag = |idx: usize, field: &str| {
        ops[idx]
            .values
            .iter()
            .find(|v| v.field == field)
            .map(|v| v.generated)
    };

    assert_eq!(flag(0, "body"), Some(true));
    assert_eq!(flag(1, "description"), Some(true));
    assert_eq!(flag(1, "description_source"), Some(true));
    assert_eq!(flag(1, "title"), Some(true));
    assert_eq!(flag(1, "set_properties"), Some(false));
    assert_eq!(flag(2, "description"), Some(false));

    let serialized = serde_json::to_value(&ops[1].values).unwrap();
    let items = serialized.as_array().unwrap();
    assert!(items
        .iter()
        .any(|v| v["field"] == "description" && v["generated"] == json!(true)));
    assert!(items
        .iter()
        .any(|v| v["field"] == "set_properties" && v["generated"] == json!(false)));
}
