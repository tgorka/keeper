//! Builds the Settings view of graph proposals submitted through keeper's local
//! wire socket (story 123.4, DR-12: what the person approves is what is rendered),
//! constructs the input payload for deciding a rendered proposal, and reads
//! keeper-hq's answer to that decision.

use std::collections::{HashMap, HashSet};

use keeper_graph_api::{
    WireDecisionVm, WireHandInVm, WireKindCountVm, WireNameVm, WireOperationVm, WireProposalStatus,
    WireProposalVm, WireProposalsVm, WireValueVm,
};
use keeper_ports::Source;
use keeper_runtime_api::{DomainRef, ErrorCode, Reply};
use serde_json::{json, Map, Value};

use crate::client::GraphClient;
use crate::protocol::generated::{GENERATOR, GENERATOR_NAME, SUMMARY};
use crate::protocol::tag::normalise;
use crate::protocol::wire::{NodeView, ProposalRow};
use crate::protocol::{change, proposal};
use crate::wire_host::{read_record, GraphWireHost, WireProposalRecord, FILES, GRAPH};

const NAME_FIELDS: &[&str] = &[
    "id",
    "node_id",
    "owner_node_id",
    "from_id",
    "to_id",
    "target_id",
];

#[derive(Clone, Copy)]
enum EntityKind {
    Node,
    Edge,
    Content,
}

/// keeper-hq refused the decision; nothing was applied.
pub const DECISION_REFUSED: &str =
    "keeper-hq refused it: the proposal moved or expired; nothing was applied";
/// keeper-hq has not answered the decision yet; it may still land.
pub const DECISION_PENDING: &str =
    "keeper-hq has not answered yet: the decision may still land, and this list shows it when it does";
/// The decision never reached keeper-hq.
pub const DECISION_UNREACHED: &str =
    "keeper could not reach the agents server; nothing was applied";

/// keeper-hq's answer to a decision (`graph.decide` through keeper's own
/// dispatcher), as the list shows it. `accepted` and `proposed` are done; an
/// outcome keeper does not know yet (`pending`, `pending_visibility`, or the
/// outcome read that failed) is sent and not refused, since it may still
/// land; every other answer is keeper-hq's refusal, `proposal_stale`
/// included.
#[must_use]
pub fn decision_vm(answer: &Reply) -> WireDecisionVm {
    let Ok(document) = answer else {
        return WireDecisionVm {
            ok: false,
            sentence: Some(DECISION_UNREACHED.to_owned()),
        };
    };
    let outcome = document.get("outcome");
    let kind = outcome
        .and_then(|o| o.get("outcome"))
        .and_then(Value::as_str);
    // A refusal keeper cannot classify is still rendered `pending` with its
    // code (`idempotency_mismatch`, `unsupported_version`, …): a code is a
    // refusal.
    let coded = outcome
        .and_then(|o| o.get("code"))
        .is_some_and(|code| !code.is_null());
    let unanswered =
        outcome.and_then(|o| o.get("error")).and_then(Value::as_str) == Some("pending");
    match kind {
        Some("accepted" | "proposed") => WireDecisionVm {
            ok: true,
            sentence: None,
        },
        Some("pending" | "pending_visibility") if !coded => WireDecisionVm {
            ok: true,
            sentence: Some(DECISION_PENDING.to_owned()),
        },
        None if unanswered => WireDecisionVm {
            ok: true,
            sentence: Some(DECISION_PENDING.to_owned()),
        },
        _ => WireDecisionVm {
            ok: false,
            sentence: Some(DECISION_REFUSED.to_owned()),
        },
    }
}

/// Derives the displayed proposal status from a stored [`ProposalRow`] and the
/// current wall-clock time in milliseconds.
#[must_use]
pub fn status_of(row: &ProposalRow, now_ms: u64) -> WireProposalStatus {
    match row.status.as_str() {
        "open" => match row.expires_at_ms {
            Some(at) if now_ms >= at => WireProposalStatus::Expired,
            _ => WireProposalStatus::Open,
        },
        "approved" => WireProposalStatus::Approved,
        "rejected" => WireProposalStatus::Rejected,
        "expired" => WireProposalStatus::Expired,
        "superseded" => WireProposalStatus::Superseded,
        _ => WireProposalStatus::Unknown,
    }
}

/// Renders a proposal's operations, per-kind operation counts, optional
/// `event_time_ms`, recomputed proposal digest, and whether every referenced
/// entity name resolved and the digest was computed.
#[must_use]
pub fn render(
    domain: &str,
    row: &ProposalRow,
    client: &GraphClient,
    _now_ms: u64,
) -> (
    Vec<WireOperationVm>,
    Vec<WireKindCountVm>,
    Option<u64>,
    String,
    bool,
) {
    let ops = row
        .change
        .get("ops")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let created = collect_created(ops);
    let summary_ids = describe_summary_ids(ops);
    let mut node_cache: HashMap<String, Option<NodeView>> = HashMap::new();
    let mut operations = Vec::with_capacity(ops.len());
    let mut counts: Vec<WireKindCountVm> = Vec::new();
    let mut all_names_resolved = true;

    for op in ops {
        let (rendered_op, op_resolved) =
            render_operation(op, &created, &summary_ids, client, &mut node_cache);
        if !op_resolved {
            all_names_resolved = false;
        }
        increment_count(&mut counts, &rendered_op.kind);
        operations.push(rendered_op);
    }

    let event_time_ms = row.change.get("event_time_ms").and_then(Value::as_u64);
    let (digest, digest_ok) = match compute_digest(domain, row) {
        Some(digest) => (digest, true),
        None => (String::new(), false),
    };

    (
        operations,
        counts,
        event_time_ms,
        digest,
        all_names_resolved && digest_ok,
    )
}

/// Loads recorded wire proposals from `host`, newest first, and renders each
/// entry whose domain is currently held by `host`: a graph proposal from
/// `kg_proposals`, a file proposal (story 123.7) from `files_proposals`.
#[must_use]
pub fn wire_proposals(host: &GraphWireHost, now_ms: u64) -> WireProposalsVm {
    wire_proposals_from(host, read_record(host.data_dir()), now_ms)
}

/// [`wire_proposals`] over `records` another process's ledger answered
/// (`keeperd`'s `wire.proposals`, story E02 S3): each is read from `host`'s
/// replicas, newest first, and one whose domain `host` does not hold is
/// left out.
#[must_use]
pub fn wire_proposals_from(
    host: &GraphWireHost,
    mut records: Vec<WireProposalRecord>,
    now_ms: u64,
) -> WireProposalsVm {
    records.reverse();
    records.sort_by_key(|a| std::cmp::Reverse(a.at_ms));

    let mut entries = Vec::with_capacity(records.len());
    for entry in records {
        let domain_ref = DomainRef::new(entry.server.clone(), entry.domain.clone());
        let Some(source) = host.source(&domain_ref) else {
            continue;
        };
        if entry.module.as_deref() == Some(FILES) {
            entries.push(file_vm(entry, source, now_ms));
            continue;
        }

        let client = GraphClient::new(source.clone());
        let row = client
            .proposal(&entry.proposal_id)
            .ok()
            .and_then(|rows| rows.into_iter().find(|r| r.revision == entry.revision));

        let vm = if let Some(row) = row {
            let (operations, counts, event_time_ms, digest, complete) =
                render(&entry.domain, &row, &client, now_ms);
            let status = status_of(&row, now_ms);
            let approvable = matches!(status, WireProposalStatus::Open) && complete;
            WireProposalVm {
                module: GRAPH.to_owned(),
                proposal_id: entry.proposal_id,
                revision: entry.revision,
                server: entry.server,
                domain: entry.domain,
                made_at_ms: entry.at_ms,
                expires_at_ms: row.expires_at_ms,
                door: entry.door,
                status,
                gated: entry.gated,
                event_time_ms,
                operations,
                counts,
                digest,
                hand_in: None,
                approvable,
            }
        } else {
            unread(GRAPH, entry)
        };

        entries.push(vm);
    }

    WireProposalsVm { entries }
}

/// An entry whose revision this device cannot read now: shown, never
/// approvable.
fn unread(module: &str, entry: WireProposalRecord) -> WireProposalVm {
    WireProposalVm {
        module: module.to_owned(),
        proposal_id: entry.proposal_id,
        revision: entry.revision,
        server: entry.server,
        domain: entry.domain,
        made_at_ms: entry.at_ms,
        expires_at_ms: entry.expires_at_ms,
        door: entry.door,
        status: WireProposalStatus::Unknown,
        gated: entry.gated,
        event_time_ms: None,
        operations: Vec::new(),
        counts: Vec::new(),
        digest: String::new(),
        hand_in: None,
        approvable: false,
    }
}

/// A whole number a replica row holds as a number or as its text.
fn whole(value: Option<&Value>) -> Option<u64> {
    value.and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
}

/// A file entry's name as the replica knows it.
fn entry_name(source: &Source, id: &str) -> Option<String> {
    source
        .replica
        .query(
            "SELECT name FROM files_entries WHERE id = ?1",
            &[Value::String(id.to_owned())],
        )
        .ok()?
        .first()?
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// An active node as a hand-in names it, titled as the replica knows it.
fn node_name(source: &Source, id: &str) -> WireNameVm {
    let rows = source.replica.query(
        "SELECT title FROM kg_nodes WHERE graph = ?1 AND id = ?2 AND lifecycle = 'active'",
        &[
            Value::String(source.database.clone()),
            Value::String(id.to_owned()),
        ],
    );
    let title = |rows: Vec<Map<String, Value>>| {
        let title = rows.first()?.get("title")?.as_str()?;
        Some(title.to_owned())
    };
    WireNameVm {
        id: id.to_owned(),
        title: rows.ok().and_then(title),
    }
}

/// One entry's row as the replica knows it.
fn entry_row(source: &Source, id: &str) -> Option<serde_json::Map<String, Value>> {
    source
        .replica
        .query(
            "SELECT name, parent_id, content_id, revision FROM files_entries WHERE id = ?1",
            &[Value::String(id.to_owned())],
        )
        .ok()?
        .into_iter()
        .next()
}

/// The deepest folder chain a path is walked through.
const PATH_DEPTH_MAX: usize = 256;

/// An entry's place as the replica knows it: its drive's name, then each
/// folder's and its own, joined by `/` (a drive's root is the row that is
/// its own parent).
fn entry_path(source: &Source, id: &str) -> Option<String> {
    let mut names = Vec::new();
    let mut current = id.to_owned();
    for _ in 0..PATH_DEPTH_MAX {
        let row = entry_row(source, &current)?;
        names.push(row.get("name")?.as_str()?.to_owned());
        let parent = row.get("parent_id")?.as_str()?;
        if parent == current {
            names.reverse();
            return Some(names.join("/"));
        }
        parent.clone_into(&mut current);
    }
    None
}

/// A value of the change, as JSON text.
fn text_value(field: &str, old: Option<&str>, new: &str) -> WireValueVm {
    WireValueVm {
        field: field.to_owned(),
        old: old.map(|old| Value::from(old).to_string()),
        new: Value::from(new).to_string(),
        generated: false,
    }
}

/// One operation of a file change: the entry it names (titled by the name
/// it gives, else by its name here; a moved entry by its name here) and the
/// folder it goes in, and the values it sets, each as JSON text. A move
/// shows its whole place before and after (`path`), a delete the place, the
/// revision the proposal recorded and, while the file is still at it, that
/// revision's content (`path`, `revision`, `content_id`). Whether every
/// name resolved and the file is still at the revision proposed.
fn file_operation(op: &Value, source: &Source) -> (WireOperationVm, bool) {
    let kind = op.get("op").and_then(Value::as_str).unwrap_or("unknown");
    let mut resolved = true;
    let mut names = Vec::new();
    let id = op.get("id").and_then(Value::as_str);
    if let Some(id) = id {
        let given = op.get("name").and_then(Value::as_str).map(str::to_owned);
        let title = if kind == "move" {
            entry_name(source, id)
        } else {
            given.or_else(|| entry_name(source, id))
        };
        resolved &= title.is_some();
        names.push(WireNameVm {
            id: id.to_owned(),
            title,
        });
    }
    let parent = op.get("parent_id").and_then(Value::as_str);
    if let Some(parent) = parent {
        let title = entry_name(source, parent);
        resolved &= title.is_some();
        names.push(WireNameVm {
            id: parent.to_owned(),
            title,
        });
    }
    let mut values: Vec<WireValueVm> = ["name", "content_id", "size"]
        .iter()
        .filter_map(|field| {
            let new = op.get(*field).filter(|v| !v.is_null())?;
            Some(WireValueVm {
                field: (*field).to_owned(),
                old: None,
                new: new.to_string(),
                generated: false,
            })
        })
        .collect();
    let mut changed = false;
    match (kind, id) {
        ("move", Some(id)) => {
            let from = entry_path(source, id);
            let to = parent
                .and_then(|parent| entry_path(source, parent))
                .zip(op.get("name").and_then(Value::as_str))
                .map(|(folder, name)| format!("{folder}/{name}"));
            resolved &= from.is_some() && to.is_some();
            if let (Some(from), Some(to)) = (from, to) {
                values.push(text_value("path", Some(&from), &to));
            }
        }
        ("delete", Some(id)) => {
            let path = entry_path(source, id);
            resolved &= path.is_some();
            if let Some(path) = path {
                values.push(text_value("path", None, &path));
            }
            // What the proposal recorded is the revision it deletes. The
            // content shown is that revision's, read here only while the
            // entry is still at it; otherwise the file changed since it was
            // proposed, and keeper-hq's revision check would refuse it.
            let proposed = op.get("expected_revision").and_then(Value::as_str);
            let row = entry_row(source, id);
            let now = row
                .as_ref()
                .and_then(|row| row.get("revision"))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| whole(Some(v)).map(|n| n.to_string()))
                });
            if let Some(proposed) = proposed {
                values.push(text_value("revision", None, proposed));
            }
            changed = proposed.is_none() || now.as_deref() != proposed;
            resolved &= !changed;
            let content = row.filter(|_| !changed).and_then(|row| {
                row.get("content_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            if let Some(content) = content {
                values.push(text_value("content_id", None, &content));
            }
        }
        _ => {}
    }
    (
        WireOperationVm {
            kind: kind.to_owned(),
            names,
            values,
            changed_since_proposed: changed,
        },
        resolved,
    )
}

/// A file proposal's entry (story 123.7): its revision's row in the
/// replica's `files_proposals`, every operation of its change shown.
/// Approve is offered while it is open, every name resolves and the change
/// reads; deciding names the revision, whose digest keeper-hq holds.
fn file_vm(entry: WireProposalRecord, source: &Source, now_ms: u64) -> WireProposalVm {
    let row = source
        .replica
        .query(
            "SELECT status, expires_at_ms, digest, change FROM files_proposals \
             WHERE proposal_id = ?1 AND revision = ?2",
            &[
                Value::String(entry.proposal_id.clone()),
                Value::String(entry.revision.clone()),
            ],
        )
        .ok()
        .and_then(|rows| rows.into_iter().next());
    let Some(row) = row else {
        return unread(FILES, entry);
    };
    let expires_at_ms = whole(row.get("expires_at_ms"));
    let status = match row.get("status").and_then(Value::as_str) {
        Some("open") if expires_at_ms.is_some_and(|at| now_ms >= at) => WireProposalStatus::Expired,
        Some("open") => WireProposalStatus::Open,
        Some("approved") => WireProposalStatus::Approved,
        Some("rejected") => WireProposalStatus::Rejected,
        Some("expired") => WireProposalStatus::Expired,
        Some("superseded") => WireProposalStatus::Superseded,
        _ => WireProposalStatus::Unknown,
    };
    let change = match row.get("change") {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok(),
        Some(other) => Some(other.clone()),
        None => None,
    };
    let ops = change
        .as_ref()
        .and_then(|c| c.get("operations"))
        .and_then(Value::as_array);
    let mut complete = ops.is_some_and(|ops| !ops.is_empty());
    let mut operations = Vec::new();
    let mut counts = Vec::new();
    for op in ops.into_iter().flatten() {
        let (rendered, resolved) = file_operation(op, source);
        complete &= resolved;
        increment_count(&mut counts, &rendered.kind);
        operations.push(rendered);
    }
    let hand_in = entry.hand_in.as_ref().map(|hand_in| WireHandInVm {
        place: hand_in.place.as_deref().map(|id| node_name(source, id)),
        sources: hand_in
            .sources
            .iter()
            .map(|id| node_name(source, id))
            .collect(),
    });
    // What the person approves is what is rendered (DR-12): a tie to something
    // that has no name here any more is not theirs to approve.
    complete &= hand_in.as_ref().is_none_or(|hand_in| {
        hand_in
            .place
            .iter()
            .chain(&hand_in.sources)
            .all(|name| name.title.is_some())
    });
    let digest = row
        .get("digest")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    WireProposalVm {
        module: FILES.to_owned(),
        approvable: matches!(status, WireProposalStatus::Open) && complete,
        proposal_id: entry.proposal_id,
        revision: entry.revision,
        server: entry.server,
        domain: entry.domain,
        made_at_ms: entry.at_ms,
        expires_at_ms,
        door: entry.door,
        status,
        gated: entry.gated,
        event_time_ms: None,
        operations,
        counts,
        digest,
        hand_in,
    }
}

/// The operation that decides `entry`: its module's `decide`.
#[must_use]
pub fn decide_operation(entry: &WireProposalVm) -> &'static str {
    if entry.module == FILES {
        "files.decide"
    } else {
        "graph.decide"
    }
}

/// Builds the JSON payload to approve or reject a rendered wire proposal:
/// the graph's names the digest of the change as rendered (DR-12); a
/// file's names the revision rendered (`<proposal_id>/<revision>`), whose
/// digest `files.decide` reads from keeper-hq.
///
/// # Errors
///
/// Returns an error message when approving a proposal that is not `approvable`,
/// or when rejecting a proposal whose status is neither `Open` nor `Expired`.
pub fn decide_input(entry: &WireProposalVm, approve: bool) -> Result<Value, &'static str> {
    let decision = if approve {
        if !entry.approvable {
            return Err("this proposal cannot be approved as shown");
        }
        "approve"
    } else {
        if !matches!(
            entry.status,
            WireProposalStatus::Open | WireProposalStatus::Expired
        ) {
            return Err("this proposal is already decided");
        }
        "reject"
    };
    let target = json!({
        "server": entry.server,
        "domain": entry.domain,
    });
    if entry.module == FILES {
        return Ok(json!({
            "target": target,
            "ids": [format!("{}/{}", entry.proposal_id, entry.revision)],
            decision: true,
        }));
    }
    Ok(json!({
        "target": target,
        "proposal_id": entry.proposal_id,
        "proposal_revision": entry.revision,
        "proposal_digest": entry.digest,
        "decision": decision,
    }))
}

/// keeper-hq's answer to a file decision (`files.decide` through keeper's
/// own dispatcher), as the list shows it: `accepted` is done, and so is the
/// `proposed` a recorded rejection answers; a decision
/// keeper-hq rejected (`proposal_stale`, …) or a refusal is refused; one
/// sent with no receipt yet may still land; anything else never reached
/// keeper-hq.
#[must_use]
pub fn file_decision_vm(answer: &Reply) -> WireDecisionVm {
    let (ok, sentence) = match answer {
        Ok(document)
            if matches!(
                document.get("outcome").and_then(Value::as_str),
                Some("accepted" | "proposed")
            ) =>
        {
            (true, None)
        }
        Err(error) if error.reason == "unanswered" => (true, Some(DECISION_PENDING)),
        Ok(_) => (false, Some(DECISION_REFUSED)),
        Err(error) if error.code == ErrorCode::Refused => (false, Some(DECISION_REFUSED)),
        Err(_) => (false, Some(DECISION_UNREACHED)),
    };
    WireDecisionVm {
        ok,
        sentence: sentence.map(str::to_owned),
    }
}

fn collect_created(ops: &[Value]) -> HashMap<String, String> {
    let mut created = HashMap::new();
    for op in ops {
        let Some(obj) = op.as_object() else {
            continue;
        };
        let Some(kind) = obj.get("op").and_then(Value::as_str) else {
            continue;
        };
        if !kind.starts_with("create_") {
            continue;
        }
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        created.insert(id.to_owned(), title);
    }
    created
}

/// The `update_node`'s `set_properties`: where the contract carries
/// provenance (`set` is closed to title, description and its source).
fn update_node_properties(obj: &Map<String, Value>) -> Option<&Map<String, Value>> {
    obj.get("set_properties").and_then(Value::as_object)
}

fn is_describe_update_op(obj: &Map<String, Value>) -> bool {
    update_node_properties(obj)
        .and_then(|props| props.get(GENERATOR_NAME))
        .and_then(Value::as_str)
        == Some(GENERATOR)
}

fn describe_summary_ids(ops: &[Value]) -> HashSet<&str> {
    let mut ids = HashSet::new();
    for op in ops {
        let Some(obj) = op.as_object() else {
            continue;
        };
        if obj.get("op").and_then(Value::as_str) != Some("update_node") {
            continue;
        }
        if !is_describe_update_op(obj) {
            continue;
        }
        if let Some(id) = update_node_properties(obj)
            .and_then(|props| props.get(SUMMARY))
            .and_then(|summary| summary.get("$ref"))
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
        {
            ids.insert(id);
        }
    }
    ids
}

fn render_operation(
    op: &Value,
    created: &HashMap<String, String>,
    summary_ids: &HashSet<&str>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> (WireOperationVm, bool) {
    let Some(obj) = op.as_object() else {
        return (
            WireOperationVm {
                kind: "unknown".to_owned(),
                names: Vec::new(),
                values: Vec::new(),
                changed_since_proposed: false,
            },
            true,
        );
    };

    let kind = obj.get("op").and_then(Value::as_str).unwrap_or("unknown");
    let names = extract_names(kind, obj, created, client, node_cache);
    let all_resolved = names.iter().all(|name| name.title.is_some());
    let values = extract_values(kind, obj, summary_ids, client, node_cache);

    (
        WireOperationVm {
            kind: kind.to_owned(),
            names,
            values,
            changed_since_proposed: false,
        },
        all_resolved,
    )
}

fn extract_names(
    kind: &str,
    obj: &Map<String, Value>,
    created: &HashMap<String, String>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> Vec<WireNameVm> {
    let mut names = Vec::new();
    let is_create = kind.starts_with("create_");

    for &field in NAME_FIELDS {
        if field == "id" && is_create {
            continue;
        }
        let Some(id) = obj.get(field).and_then(Value::as_str) else {
            continue;
        };
        let entity = match kind {
            _ if field != "id" => EntityKind::Node,
            "update_content" => EntityKind::Content,
            _ if is_edge_id_op(kind) => EntityKind::Edge,
            _ => EntityKind::Node,
        };
        names.push(resolve_name(id, entity, created, client, node_cache));
    }

    if kind == "merge_nodes" {
        if let Some(absorbed) = obj.get("absorbed").and_then(Value::as_array) {
            for item in absorbed {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    names.push(resolve_name(
                        id,
                        EntityKind::Node,
                        created,
                        client,
                        node_cache,
                    ));
                }
            }
        }
        if let Some(edges) = obj.get("edges").and_then(Value::as_array) {
            for item in edges {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    names.push(resolve_name(
                        id,
                        EntityKind::Edge,
                        created,
                        client,
                        node_cache,
                    ));
                }
            }
        }
    }

    names
}

fn extract_values(
    kind: &str,
    obj: &Map<String, Value>,
    summary_ids: &HashSet<&str>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> Vec<WireValueVm> {
    let mut fields: Vec<(&String, &Value)> = obj
        .iter()
        .filter(|(key, _)| {
            let key_str = key.as_str();
            key_str != "op" && !NAME_FIELDS.contains(&key_str)
        })
        .collect();
    fields.sort_by_key(|(a, _)| *a);

    let current_image = if kind == "update_node" {
        obj.get("id")
            .and_then(Value::as_str)
            .and_then(|id| lookup_node(client, node_cache, id))
            .map(|view| &view.image)
    } else {
        None
    };

    // An update's `set` is its new values field by field, each beside the
    // node's value now; every other field is shown as written.
    let is_describe = kind == "update_node" && is_describe_update_op(obj);
    let is_summary_content = matches!(kind, "create_content" | "update_content")
        && obj
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| summary_ids.contains(id));
    let mut values = Vec::new();
    for (key, value) in fields {
        match (key.as_str(), value.as_object()) {
            ("set", Some(set)) if kind == "update_node" => {
                for (field, new) in set {
                    values.push(WireValueVm {
                        field: field.clone(),
                        old: current_image
                            .and_then(|image| image.get(field))
                            .and_then(|old| serde_json::to_string(old).ok()),
                        new: serde_json::to_string(new).unwrap_or_default(),
                        generated: is_describe
                            && matches!(
                                field.as_str(),
                                "description" | "description_source" | "title"
                            ),
                    });
                }
            }
            _ => values.push(WireValueVm {
                field: key.clone(),
                old: None,
                new: serde_json::to_string(value).unwrap_or_default(),
                generated: is_summary_content && key.as_str() == "body",
            }),
        }
    }
    values
}

fn resolve_name(
    id: &str,
    entity: EntityKind,
    created: &HashMap<String, String>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> WireNameVm {
    let title = if let Some(created_title) = created.get(id) {
        Some(created_title.clone())
    } else {
        match entity {
            EntityKind::Node => node_title(client, node_cache, id),
            EntityKind::Edge => lookup_edge_title(client, id),
            EntityKind::Content => lookup_content_title(client, created, node_cache, id),
        }
    };

    WireNameVm {
        id: id.to_owned(),
        title,
    }
}

fn node_title(
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
    id: &str,
) -> Option<String> {
    lookup_node(client, node_cache, id)
        .and_then(|view| view.image.get("title"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A content has no title of its own: it is named by its owner node's, read
/// from the content's row (an id that is not a content stays unresolved, and
/// approve stays disabled).
fn lookup_content_title(
    client: &GraphClient,
    created: &HashMap<String, String>,
    node_cache: &mut HashMap<String, Option<NodeView>>,
    id: &str,
) -> Option<String> {
    let content = client.get_content(id, true).ok()??;
    let owner = content.get("owner_node_id").and_then(Value::as_str)?;
    let title = match created.get(owner) {
        Some(title) => title.clone(),
        None => node_title(client, node_cache, owner)?,
    };
    Some(format!("content of {title}"))
}

fn lookup_node<'a>(
    client: &GraphClient,
    node_cache: &'a mut HashMap<String, Option<NodeView>>,
    id: &str,
) -> Option<&'a NodeView> {
    node_cache
        .entry(id.to_owned())
        .or_insert_with(|| client.get_node(id, true).ok().flatten())
        .as_ref()
}

fn lookup_edge_title(client: &GraphClient, id: &str) -> Option<String> {
    let map = client.get_edge(id, true).ok()??;
    map.get("type")
        .and_then(Value::as_str)
        .map(|edge_type| format!("{edge_type} edge"))
}

fn is_edge_id_op(kind: &str) -> bool {
    matches!(kind, "update_edge" | "archive_edge" | "unarchive_edge")
}

fn increment_count(counts: &mut Vec<WireKindCountVm>, kind: &str) {
    if let Some(entry) = counts.iter_mut().find(|entry| entry.kind == kind) {
        entry.count = entry.count.saturating_add(1);
    } else {
        counts.push(WireKindCountVm {
            kind: kind.to_owned(),
            count: 1,
        });
    }
}

/// The digest of `row` as this build reads its change.
pub(crate) fn compute_digest(domain: &str, row: &ProposalRow) -> Option<String> {
    let parsed = change::parse(&row.change, normalise).ok()?;
    // The digest names the revision, which a proposal counts from its base.
    let base = row.revision.parse::<u128>().ok()?.checked_sub(1)?;
    let built = proposal::Proposal::new(
        row.proposal_id.clone(),
        (base > 0).then(|| base.to_string()),
        parsed,
        row.reviewers.clone(),
        row.expires_at_ms,
    )
    .ok()?;
    proposal::digest(domain, &built).ok()
}
