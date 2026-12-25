//! When a node was made and last changed, and by whom (map-ways MW/AD-2,
//! D-110), by the events of this device's own copy.
//!
//! The node and the entry of the file or folder it stands for each name their
//! first and their last event. The earlier of the two first ones made the
//! node, the later of the two last ones changed it, both at the time the
//! server took them. The server mints an event's id in the very moment it
//! writes as `recorded_at_ms`, so the id alone says when that was where the
//! event's row is not here; whose it was is then not known. No date is known
//! where the entry is not here, nor by an id without a time in it. Each row is
//! read by its key, so a long history costs what a short one does.

use chrono::DateTime;
use keeper_graph_api::{GraphNodeTimesVm, GraphWriter};
use keeper_ports::Source;
use serde_json::{json, Map, Value};

use crate::protocol::file_ref;
use crate::protocol::okf::{admits_timestamp, CREATED_AT};
use crate::river::text;
use crate::ui::notes::written_at;
use crate::ui::{Graph, ReadError};
use crate::writer::writer;

/// The accepted node `?1` of the domain `?2`.
pub(crate) const NODE: &str = "SELECT kind, properties, created_event_id AS first, \
     updated_event_id AS last FROM kg_nodes WHERE id = ?1 AND graph = ?2";
/// The entry `?1` of a drive of the domain `?2`.
pub(crate) const ENTRY: &str = "SELECT created_event_id AS first, updated_event_id AS last \
     FROM files_entries WHERE id = ?1 AND domain = ?2";
/// The event `?1` of the graph `?2`.
pub(crate) const NODE_EVENT: &str = "SELECT actor_id AS actor, origin_class AS origin, \
     approval_basis AS basis, recorded_at_ms AS at FROM kg_events WHERE id = ?1 AND graph = ?2";
/// The event `?1` of the drives of the domain `?2`.
pub(crate) const ENTRY_EVENT: &str = "SELECT actor_id AS actor, origin_class AS origin, \
     approval_basis AS basis, recorded_at_ms AS at FROM files_events WHERE id = ?1 AND domain = ?2";

type Row = Map<String, Value>;

/// When the server took an event, and whose it was where its row is here.
struct Event {
    at: i64,
    by: Option<GraphWriter>,
}

/// The times of the accepted node `id` of `source`'s domain; `None` when it has
/// no row here. A waiting edit moves none of them.
pub(crate) fn of(
    graph: &Graph<'_>,
    source: &Source,
    id: &str,
) -> Result<Option<GraphNodeTimesVm>, ReadError> {
    let read = |sql: &str, key: &str| match graph.query(sql, &[json!(key), json!(source.database)])
    {
        Ok(rows) => Ok(rows.into_iter().next()),
        // A table this device does not have holds none of its rows.
        Err(ReadError::NotHere) => Ok(None),
        Err(error) => Err(error),
    };
    let Some(mut node) = read(NODE, id)? else {
        return Ok(None);
    };
    if let Some(Value::String(raw)) = node.get("properties") {
        let properties = serde_json::from_str(raw).unwrap_or_default();
        node.insert("properties".to_owned(), properties);
    }
    // The entry it stands for, then the node: whose rows name the events, and
    // where those are. An entry that is not here has events nobody knows of.
    let mut rows = Vec::new();
    if let Some(target) = file_ref::named(&node) {
        let here = target.domain == source.database;
        let entry = here
            .then(|| read(ENTRY, &target.entry_id))
            .transpose()?
            .flatten();
        rows.push((entry, ENTRY_EVENT));
    }
    let said = made_by_its_word(&node);
    rows.push((Some(node), NODE_EVENT));

    let events = |which: &str| -> Result<Option<Vec<Event>>, ReadError> {
        let mut events = Vec::new();
        for (row, sql) in &rows {
            let Some(id) = row.as_ref().and_then(|row| text(row, which)) else {
                return Ok(None);
            };
            let row = read(sql, &id)?;
            match event(graph, &source.actor, &id, row.as_ref()) {
                Some(event) => events.push(event),
                None => return Ok(None),
            }
        }
        Ok(Some(events))
    };
    // Of two at one moment the entry's counts.
    let last = events("last")?.and_then(|all| all.into_iter().rev().max_by_key(|e| e.at));
    let first = match said {
        Some(_) => None,
        None => events("first")?.and_then(|all| all.into_iter().min_by_key(|e| e.at)),
    };
    Ok(Some(GraphNodeTimesVm {
        created_ms: said.or(first.as_ref().map(|event| event.at)),
        created_by: first.and_then(|event| event.by),
        changed_ms: last.as_ref().map(|event| event.at),
        changed_by: last.and_then(|event| event.by),
    }))
}

/// The event `id`, whose row is `row` where that is here; `None` when nothing
/// says when it was.
fn event(graph: &Graph<'_>, me: &str, id: &str, row: Option<&Row>) -> Option<Event> {
    let taken = row.and_then(|row| Some((row, row.get("at")?.as_i64()?)));
    Some(match taken {
        Some((row, at)) => Event {
            at,
            by: writer(graph, me, row),
        },
        None => Event {
            at: written_at(id)?,
            by: None,
        },
    })
}

/// When the document of `node` says that it was made, where that is a moment.
fn made_by_its_word(node: &Row) -> Option<i64> {
    let said = node.get("properties")?.get(CREATED_AT)?;
    let moment = said.as_str().filter(|_| admits_timestamp(said))?;
    let moment = DateTime::parse_from_rfc3339(moment).ok()?;
    Some(moment.timestamp_millis())
}
