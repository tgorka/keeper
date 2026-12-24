//! The two pure functions of the graph's write operations (DR-6, DR-8,
//! CR-4, SR-19): `to_proposal` turns a `graph.apply` input into
//! `graph.propose`'s, and the wire gate decides what a caller on the wire
//! may write directly, only as a proposal, or not at all. `graph.edit`
//! (RJ/AD-3) has its own pair: [`edit_to_proposal`] forwards the edit,
//! which `graph.propose` plans over the replica, and [`edit_gate`] is the
//! same gate over what the edit names.

use std::collections::BTreeSet;

use keeper_runtime_api::{Facts, Gate, OpError};
use serde_json::{json, Value};

use keeper_graph_protocol::okf::{VERSIONS, WRITTEN};

use crate::{GraphEditVm, GraphTargetVm, GraphVersionEditVm, SetRules};

/// The kind of a node that holds rules.
const GUIDANCE: &str = "Guidance";
/// The node kinds a wire caller changes only through a proposal.
const GATED_KINDS: [&str; 2] = [GUIDANCE, "Vocabulary"];
/// The edge type a wire caller changes only through a proposal.
const GATED_EDGE: &str = "guidance_scope";

fn gated_kind(kind: &str) -> bool {
    GATED_KINDS.contains(&kind)
}

fn text<'a>(op: &'a Value, key: &str) -> Option<&'a str> {
    op.get(key).and_then(Value::as_str)
}

/// `graph.apply`'s input → `graph.propose`'s, before the dispatcher's
/// fixed fields (`proposal_id`, `base_revision`, `reviewers`,
/// `expires_at_ms`): `{"target", "change": <the payload>}`.
pub fn to_proposal(input: &Value) -> Result<Value, OpError> {
    let Some(fields) = input.as_object() else {
        return Err(OpError::invalid_argument("", "the input is not an object"));
    };
    let Some(target) = fields.get("target") else {
        return Err(OpError::invalid_argument(
            "target",
            "missing field `target`",
        ));
    };
    let change: serde_json::Map<String, Value> = fields
        .iter()
        .filter(|(key, _)| key.as_str() != "target")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Ok(json!({"target": target, "change": change}))
}

/// Whether change operation `op` names the mark of a person's own writing
/// (D-59), to set it or to take it away: only keeper's own window has a word
/// in it.
fn names_mark(op: &Value) -> bool {
    let holds = |key: &str| op.get(key).and_then(|named| named.get(WRITTEN)).is_some();
    holds("properties")
        || holds("set_properties")
        || op
            .get("remove_properties")
            .and_then(Value::as_array)
            .is_some_and(|keys| keys.iter().any(|key| key == WRITTEN))
}

/// The gate over a change payload (`{ops, ...}`; a `target` beside it is
/// ignored). `Refuse` a change holding `verify_assertion` or naming
/// `keeper:written` ([`names_mark`]); `ProposeOnly` a
/// change that creates or changes a `Guidance` or `Vocabulary` node, names
/// one the replica knows as such, names an edge of type `guidance_scope` or
/// with such an end, or names a node or an edge the change does not create
/// and the replica does not know (CR-4); otherwise `Pass`.
pub fn wire_gate(input: &Value, facts: &dyn Facts) -> Gate {
    let ops: &[Value] = input
        .get("ops")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    if ops
        .iter()
        .any(|op| text(op, "op") == Some("verify_assertion"))
    {
        return Gate::Refuse("verify_assertion".into());
    }
    if ops.iter().any(names_mark) {
        return Gate::Refuse(WRITTEN.into());
    }
    // What this change creates, and the kinds it creates them with.
    let mut created_nodes = std::collections::BTreeMap::new();
    let mut created_edges = BTreeSet::new();
    for op in ops {
        match text(op, "op") {
            Some("create_node") => {
                if let Some(id) = text(op, "id") {
                    created_nodes.insert(id, text(op, "kind").unwrap_or_default());
                }
            }
            Some("create_edge") => {
                if let Some(id) = text(op, "id") {
                    created_edges.insert(id);
                }
            }
            _ => {}
        }
    }
    let mut verdict: Option<String> = None;
    let mut propose = |reason: String| {
        verdict.get_or_insert(reason);
    };
    // A node named: gated if created as, or known as, a gated kind; unknown
    // if neither created here nor known to the replica.
    let node = |id: &str, propose: &mut dyn FnMut(String)| -> Option<String> {
        if let Some(kind) = created_nodes.get(id) {
            if gated_kind(kind) {
                propose(format!("gated_kind:{kind}"));
            }
            return Some((*kind).to_owned());
        }
        match facts.node_kind(id) {
            Some(kind) => {
                if gated_kind(&kind) {
                    propose(format!("gated_kind:{kind}"));
                }
                Some(kind)
            }
            None => {
                propose("unknown_node".into());
                None
            }
        }
    };
    for op in ops {
        let name = text(op, "op").unwrap_or_default();
        match name {
            "create_node" => {
                let kind = text(op, "kind").unwrap_or_default();
                if gated_kind(kind) {
                    propose(format!("gated_kind:{kind}"));
                }
            }
            "update_node" | "archive_node" | "unarchive_node" => {
                if let Some(id) = text(op, "id") {
                    node(id, &mut propose);
                }
            }
            "add_tag" | "remove_tag" => {
                if let Some(id) = text(op, "node_id") {
                    node(id, &mut propose);
                }
            }
            "create_content" | "update_content" => {
                if let Some(id) = text(op, "owner_node_id") {
                    node(id, &mut propose);
                }
            }
            "create_edge" => {
                if text(op, "type") == Some(GATED_EDGE) {
                    propose(format!("gated_edge:{GATED_EDGE}"));
                }
                for end in ["from_id", "to_id"] {
                    if let Some(id) = text(op, end) {
                        node(id, &mut propose);
                    }
                }
            }
            "update_edge" | "archive_edge" | "unarchive_edge" => {
                if let Some(id) = text(op, "id") {
                    edge(id, &created_edges, facts, &mut propose);
                }
            }
            "merge_nodes" => {
                if let Some(id) = text(op, "target_id") {
                    node(id, &mut propose);
                }
                for absorbed in op
                    .get("absorbed")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = text(absorbed, "id") {
                        node(id, &mut propose);
                    }
                }
                for rewritten in op
                    .get("edges")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(id) = text(rewritten, "id") {
                        edge(id, &created_edges, facts, &mut propose);
                    }
                }
            }
            // An op the parser refuses anyway: never passed on the gate's word.
            _ => propose("unknown_op".into()),
        }
    }
    match verdict {
        Some(reason) => Gate::ProposeOnly(reason),
        None => Gate::Pass,
    }
}

/// An edge named by its id alone: its type and ends come from the replica.
fn edge(id: &str, created: &BTreeSet<&str>, facts: &dyn Facts, propose: &mut dyn FnMut(String)) {
    if created.contains(id) {
        return;
    }
    match facts.edge(id) {
        None => propose("unknown_edge".into()),
        Some(edge) => {
            if edge.edge_type == GATED_EDGE {
                propose(format!("gated_edge:{GATED_EDGE}"));
            }
            for kind in [&edge.from_kind, &edge.to_kind] {
                match kind {
                    Some(kind) if gated_kind(kind) => propose(format!("gated_kind:{kind}")),
                    Some(_) => {}
                    // An end the replica does not know: never passed.
                    None => propose("unknown_node".into()),
                }
            }
        }
    }
}

/// `graph.propose`'s gate: the same gate over its `/change`, and over its
/// `/edit` ([`edit_gate`]) when it carries one (the handler refuses a
/// proposal carrying both).
pub fn propose_gate(input: &Value, facts: &dyn Facts) -> Gate {
    match (input.get("change"), input.get("edit")) {
        (change, None) => wire_gate(change.unwrap_or(&Value::Null), facts),
        (None, Some(_)) => edit_gate(input, facts),
        (Some(change), Some(_)) => match wire_gate(change, facts) {
            Gate::Pass => edit_gate(input, facts),
            gate => gate,
        },
    }
}

/// `graph.edit`'s input → `graph.propose`'s, before the dispatcher's fixed
/// fields: `{"target", "edit"}`, the edit decoded strictly. It cannot read
/// the replica, so the edit goes on as it is and `graph.propose` plans it
/// into the change it proposes. Any other member is refused.
pub fn edit_to_proposal(input: &Value) -> Result<Value, OpError> {
    let Some(fields) = input.as_object() else {
        return Err(OpError::invalid_argument("", "the input is not an object"));
    };
    if let Some(other) = fields
        .keys()
        .find(|key| !matches!(key.as_str(), "target" | "edit"))
    {
        return Err(OpError::invalid_argument(
            format!("/{other}"),
            "not a member of graph.edit's input",
        ));
    }
    let Some(target) = fields.get("target") else {
        return Err(OpError::invalid_argument(
            "/target",
            "missing field `target`",
        ));
    };
    let Some(edit) = fields.get("edit") else {
        return Err(OpError::invalid_argument("/edit", "missing field `edit`"));
    };
    if let Err(error) = GraphEditVm::strict(edit) {
        return Err(OpError::invalid_argument("/edit", error));
    }
    Ok(json!({"target": target, "edit": edit}))
}

/// `graph.set_rules`' input as `graph.edit`'s: `{"target", "edit"}`.
fn rules_edit(input: &Value) -> Result<Value, OpError> {
    let asked: SetRules = serde_json::from_value(input.clone())
        .map_err(|error| OpError::invalid_argument("", error.to_string()))?;
    let (target, edit) = asked.edit();
    Ok(json!({"target": target, "edit": edit}))
}

/// `graph.set_rules`' input → `graph.propose`'s, as [`edit_to_proposal`]'s.
pub fn rules_to_proposal(input: &Value) -> Result<Value, OpError> {
    edit_to_proposal(&rules_edit(input)?)
}

/// The gate over `graph.set_rules`: a program's rules are a proposal in every
/// write mode, whatever they are written on. An input that does not decode is
/// refused by whoever reads it next.
pub fn rules_gate(input: &Value, facts: &dyn Facts) -> Gate {
    rules_edit(input).map_or(Gate::Pass, |edit| edit_gate(&edit, facts))
}

/// The gate over an edit (`{edit, ...}`), CR-4's parity with [`wire_gate`]:
/// `ProposeOnly` an edit that names a node the replica knows as a
/// `Guidance` or `Vocabulary` node or does not know, creates such a node,
/// connects by `guidance_scope`, or names an edge of that type, with such
/// an end, or unknown; `Refuse` one that says what a drive's file did, or
/// that names `keeper:written`; otherwise `Pass`. One that does not decode
/// passes to `to_proposal` and the handler, which refuse it.
pub fn edit_gate(input: &Value, facts: &dyn Facts) -> Gate {
    let Some(edit) = input
        .get("edit")
        .and_then(|edit| GraphEditVm::strict(edit).ok())
    else {
        return Gate::Pass;
    };
    let mut verdict: Option<String> = None;
    let mut propose = |reason: String| {
        verdict.get_or_insert(reason);
    };
    let node = |id: &str, propose: &mut dyn FnMut(String)| match facts.node_kind(id) {
        Some(kind) if gated_kind(&kind) => propose(format!("gated_kind:{kind}")),
        Some(_) => {}
        None => propose("unknown_node".into()),
    };
    let created = |kind: &str, propose: &mut dyn FnMut(String)| {
        if gated_kind(kind) {
            propose(format!("gated_kind:{kind}"));
        }
    };
    match &edit {
        GraphEditVm::SetProperty { key, .. } | GraphEditVm::RemoveProperty { key, .. }
            if key.trim() == WRITTEN =>
        {
            return Gate::Refuse(WRITTEN.into());
        }
        GraphEditVm::SetTitle { node_id, .. }
        | GraphEditVm::SetDescription { node_id, .. }
        | GraphEditVm::SetProperty { node_id, .. }
        | GraphEditVm::RemoveProperty { node_id, .. }
        | GraphEditVm::AddTag { node_id, .. }
        | GraphEditVm::RemoveTag { node_id, .. }
        | GraphEditVm::SetFields { node_id, .. }
        | GraphEditVm::ArchiveNode { node_id }
        | GraphEditVm::RestoreNode { node_id }
        | GraphEditVm::SetPriority { node_id, .. }
        | GraphEditVm::SetView { node_id, .. }
        | GraphEditVm::MoveTopic { node_id, .. }
        | GraphEditVm::AddTopic {
            parent: node_id, ..
        } => node(node_id, &mut propose),
        GraphEditVm::Connect {
            node_id,
            relation,
            target,
            ..
        } => {
            if relation.trim() == GATED_EDGE {
                propose(format!("gated_edge:{GATED_EDGE}"));
            }
            node(node_id, &mut propose);
            match target {
                GraphTargetVm::Existing { id } => node(id, &mut propose),
                GraphTargetVm::New { node_kind, .. } => created(node_kind, &mut propose),
            }
        }
        GraphEditVm::ArchiveConnection { edge_id } | GraphEditVm::RestoreConnection { edge_id } => {
            edge(edge_id, &BTreeSet::new(), facts, &mut propose);
        }
        GraphEditVm::CreateNode { node_kind, .. } => created(node_kind, &mut propose),
        // Rules are a `Guidance` node, there already or made.
        GraphEditVm::SetRules { .. } => created(GUIDANCE, &mut propose),
        // A file's `Resource` or a folder's `Collection`, never gated.
        GraphEditVm::CreateEntryNode { .. } => {}
        // What a drive's file did is said by the person who made it do so.
        GraphEditVm::AddEntry { .. }
        | GraphEditVm::HoldEntry { .. }
        | GraphEditVm::FileEntry { .. }
        | GraphEditVm::UnfileEntry { .. }
        | GraphEditVm::SyncDocument { .. }
        | GraphEditVm::ArchiveTree { .. } => return Gate::Refuse("edit_of_a_file".into()),
    }
    match verdict {
        Some(reason) => Gate::ProposeOnly(reason),
        None => Gate::Pass,
    }
}

/// The gate over `graph.edit_version` (D-90): `Refuse` one that takes a
/// version's name away, and one that says from what a file was made, which is
/// its maker's to say; `Pass` a name that is given. Whether it comes in the place
/// of another is not to be seen here: the handler refuses that, as it does one
/// that does not decode.
pub fn version_gate(input: &Value, _: &dyn Facts) -> Gate {
    let edit = input.get("edit").map(GraphVersionEditVm::strict);
    match edit {
        Some(Ok(GraphVersionEditVm::Name { name: None, .. })) => Gate::Refuse(VERSIONS.into()),
        Some(Ok(GraphVersionEditVm::Variant { .. })) => Gate::Refuse("edit_of_a_file".into()),
        _ => Gate::Pass,
    }
}
