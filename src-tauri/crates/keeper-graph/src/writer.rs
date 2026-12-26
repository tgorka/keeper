//! Whose an event is, by this device's own copy; and by that who wrote the
//! address a node has for something outside keeper (graph-modules E07 S2, D-89).
//!
//! An address counts for the person's own only when every change that gave the
//! node this address was: theirs, by their own hand and on nobody's proposal.
//! One change by anybody else, before or after theirs, and it is that one's.
//! What cannot be told is said to be unknown, which nobody may take for theirs.

use keeper_graph_api::GraphWriter;
use keeper_ports::Source;
use serde_json::{json, Map, Value};

use crate::river::text;
use crate::source::{ledger_coming, UNITS};
use crate::ui::Graph;

/// The events that gave node `?2` the address `?3`, or gave it another kind.
const GAVE: &str = "SELECT e.actor_id AS actor, e.origin_class AS origin, \
       e.approval_basis AS basis \
     FROM kg_event_ops o LEFT JOIN kg_events e ON e.id = o.event_id \
     WHERE o.graph = ?1 AND o.entity_id = ?2 AND o.entity_type = 'node' \
       AND json_extract(o.after_value, '$.properties.\"$locator\".locator') = ?3 \
       AND (json_extract(o.before_value, '$.properties.\"$locator\".locator') IS NOT ?3 \
         OR json_extract(o.before_value, '$.properties.\"$locator\".kind') \
           IS NOT json_extract(o.after_value, '$.properties.\"$locator\".kind')) \
     ORDER BY CAST(e.graph_seq AS INTEGER), o.ordinal";

/// Who gave `node` of `source`'s domain its `address`. `None` where the history
/// does not say, or is not all here yet: whose change is missing is not known.
pub(crate) fn wrote(
    graph: &Graph<'_>,
    source: &Source,
    node: &str,
    address: &str,
) -> Option<GraphWriter> {
    if ledger_coming(&source.database, &graph.query(UNITS, &[]).ok()?) {
        return None;
    }
    let asked = [json!(source.database), json!(node), json!(address)];
    let events = graph.query(GAVE, &asked).ok()?;
    let by = events
        .iter()
        .map(|event| writer(graph, &source.actor, event))
        .collect::<Option<Vec<_>>>()?;
    let others = by.iter().rfind(|writer| **writer != GraphWriter::Me);
    others.or(by.last()).copied()
}

/// Whose one event is, `me` being the person's actor.
/// It names its `actor`, its `origin` and its `basis`.
pub(crate) fn writer(
    graph: &Graph<'_>,
    me: &str,
    event: &Map<String, Value>,
) -> Option<GraphWriter> {
    let actor = text(event, "actor")?;
    let basis = match event.get("basis") {
        Some(Value::String(basis)) => serde_json::from_str(basis).ok()?,
        basis => basis.cloned().unwrap_or_default(),
    };
    match (
        text(event, "origin")?.as_str(),
        basis["basis"].as_str().unwrap_or_default(),
    ) {
        ("human", "direct") if actor == me => Some(GraphWriter::Me),
        ("human", "direct") => Some(GraphWriter::Person),
        // What was proposed is its proposer's, though the event is of whoever
        // approved it. A proposal of the person's own came from a program
        // that may only propose for them.
        ("human", "proposal") => match basis["proposer_actor"].as_str()? {
            proposer if proposer == me => Some(GraphWriter::Tool),
            proposer => kind(graph, proposer),
        },
        // A tool's event says `agent` too: the directory tells them apart.
        ("agent", _) => match kind(graph, &actor) {
            Some(GraphWriter::Tool) => Some(GraphWriter::Tool),
            _ => Some(GraphWriter::Agent),
        },
        // A drive's event says so itself (`files_events`). An import's is nobody's.
        ("tool" | "job", _) => Some(GraphWriter::Tool),
        _ => None,
    }
}

/// What `actor` is in the domain's directory, where that knows them.
fn kind(graph: &Graph<'_>, actor: &str) -> Option<GraphWriter> {
    let found = graph
        .query("SELECT kind FROM actors WHERE id = ?1", &[json!(actor)])
        .ok()?;
    match text(found.first()?, "kind")?.as_str() {
        "person" => Some(GraphWriter::Person),
        "agent" => Some(GraphWriter::Agent),
        "tool" => Some(GraphWriter::Tool),
        _ => None,
    }
}
