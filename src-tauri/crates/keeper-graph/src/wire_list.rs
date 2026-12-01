//! Builds the Settings view of graph proposals submitted through keeper's local
//! wire socket (story 123.4, DR-12: what the person approves is what is rendered),
//! constructs the input payload for deciding a rendered proposal, and reads
//! keeper-hq's answer to that decision.

use std::collections::HashMap;

use keeper_graph_api::{
    WireDecisionVm, WireKindCountVm, WireNameVm, WireOperationVm, WireProposalStatus,
    WireProposalVm, WireProposalsVm, WireValueVm,
};
use keeper_runtime_api::{DomainRef, Reply};
use serde_json::{json, Map, Value};

use crate::client::GraphClient;
use crate::protocol::tag::normalise;
use crate::protocol::wire::{NodeView, ProposalRow};
use crate::protocol::{change, proposal};
use crate::wire_host::{read_record, GraphWireHost};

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
    let mut node_cache: HashMap<String, Option<NodeView>> = HashMap::new();
    let mut operations = Vec::with_capacity(ops.len());
    let mut counts: Vec<WireKindCountVm> = Vec::new();
    let mut all_names_resolved = true;

    for op in ops {
        let (rendered_op, op_resolved) = render_operation(op, &created, client, &mut node_cache);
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
/// entry whose domain is currently held by `host`.
#[must_use]
pub fn wire_proposals(host: &GraphWireHost, now_ms: u64) -> WireProposalsVm {
    let mut records = read_record(host.data_dir());
    records.reverse();
    records.sort_by_key(|a| std::cmp::Reverse(a.at_ms));

    let mut entries = Vec::with_capacity(records.len());
    for entry in records {
        let domain_ref = DomainRef::new(entry.server.clone(), entry.domain.clone());
        let Some(source) = host.source(&domain_ref) else {
            continue;
        };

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
                approvable,
            }
        } else {
            WireProposalVm {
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
                approvable: false,
            }
        };

        entries.push(vm);
    }

    WireProposalsVm { entries }
}

/// Builds the JSON payload to approve or reject a rendered wire proposal.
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

    Ok(json!({
        "target": {
            "server": entry.server,
            "domain": entry.domain,
        },
        "proposal_id": entry.proposal_id,
        "proposal_revision": entry.revision,
        "proposal_digest": entry.digest,
        "decision": decision,
    }))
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

fn render_operation(
    op: &Value,
    created: &HashMap<String, String>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> (WireOperationVm, bool) {
    let Some(obj) = op.as_object() else {
        return (
            WireOperationVm {
                kind: "unknown".to_owned(),
                names: Vec::new(),
                values: Vec::new(),
            },
            true,
        );
    };

    let kind = obj.get("op").and_then(Value::as_str).unwrap_or("unknown");
    let names = extract_names(kind, obj, created, client, node_cache);
    let all_resolved = names.iter().all(|name| name.title.is_some());
    let values = extract_values(kind, obj, client, node_cache);

    (
        WireOperationVm {
            kind: kind.to_owned(),
            names,
            values,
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
                    });
                }
            }
            _ => values.push(WireValueVm {
                field: key.clone(),
                old: None,
                new: serde_json::to_string(value).unwrap_or_default(),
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

fn compute_digest(domain: &str, row: &ProposalRow) -> Option<String> {
    let parsed = change::parse(&row.change, normalise).ok()?;
    let built = proposal::Proposal::new(
        row.proposal_id.clone(),
        None,
        parsed,
        row.reviewers.clone(),
        row.expires_at_ms,
    )
    .ok()?;
    proposal::digest(domain, &built).ok()
}
