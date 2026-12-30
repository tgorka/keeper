//! Read view models for the node panel, neighbourhood, collections and suggestions.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use keeper_graph_api::{
    GraphCollectionItemVm, GraphCollectionsVm, GraphConnectionVm, GraphDomainVm, GraphFileVm,
    GraphNeighbourhoodVm, GraphNodeAnswerVm, GraphNodeRefVm, GraphNodeVm, GraphPropertyVm,
    GraphStructureEdgeVm, GraphStructureNodeVm, GraphSuggestField, GraphSuggestionsVm,
    GraphTagSuggestionVm, GraphTagVm, GraphValueKind,
};
use keeper_ports::LinkState;
use serde_json::{json, Map, Value};

use super::plan::{key_ok, relation_ok};
use super::{
    number, object, placeholders, quoted, source_edits, text, version_edits, EdgeRow, Graph,
    NodeRow, Overlay, ReadError, CHUNK, KEY_SAMPLE, MARK_REFUSED, MAX_CONNECTIONS, MAX_LIST,
    MAX_STRUCTURE_EDGES, MAX_STRUCTURE_NODES, NOT_HERE, NO_NODE, PARENT_LOCK, PROFILE_MARKERS,
};
use crate::protocol::change::ChangeOp;
use crate::protocol::file_ref::{self, SUMMARY};
use crate::protocol::generated::{read_node, GENERATED_TITLE};
use crate::protocol::okf::{VERSIONS, WRITTEN};
use crate::protocol::tag::normalise;
use crate::protocol::value::RESERVED_MEMBERS;
use crate::protocol::vocabulary::RESERVED_RELATIONS;
use crate::protocol::walk::GeneratedField;

/// The replica's link, worded for the domain picker.
#[must_use]
pub fn link_word(link: LinkState) -> &'static str {
    match link {
        LinkState::Connected => "Connected",
        LinkState::Connecting => "Connecting",
        LinkState::Offline => "Offline: edits wait on this device",
        LinkState::Local => "Not linked to the server",
        LinkState::Refused => "The server refused this device",
        LinkState::Closed => "Closed",
    }
}

/// One held domain for the picker.
#[must_use]
pub fn domain_vm(graph: &Graph<'_>, link: LinkState) -> GraphDomainVm {
    let ready = graph.ready();
    let nodes = graph
        .query(
            "SELECT COUNT(*) AS n FROM kg_nodes WHERE graph = ?1 AND lifecycle = 'active'",
            &[json!(graph.domain)],
        )
        .ok()
        .and_then(|rows| rows.first().map(|row| number(row, "n")))
        .unwrap_or(0);
    GraphDomainVm {
        domain: graph.domain.to_owned(),
        ready,
        nodes,
        link: link_word(link).to_owned(),
        sentence: (!ready).then(|| NOT_HERE.to_owned()),
    }
}

/// The node `id` as accepted, or as only a waiting edit creates it.
pub(super) fn find(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
) -> Result<Option<NodeRow>, ReadError> {
    match graph.node(id)? {
        Some(node) => Ok(Some(node)),
        None => Ok(overlay.created_node(id)),
    }
}

/// Whether `key` is model text (`okf-profile.json`'s `modelText`): the
/// summary, the generated title and their provenance, from the protocol's
/// own lists, never a copy of them.
pub(crate) fn generated_key(key: &str) -> bool {
    key == SUMMARY || key == GENERATED_TITLE || file_ref::PROVENANCE.contains(&key)
}

/// (`$locator`, `okf:directory`), so its `contains` parent is
/// [`PARENT_LOCK`]ed. No path places what is outside keeper: a person does.
pub(crate) fn parent_locked(properties: &Map<String, Value>) -> bool {
    properties.contains_key(file_ref::DIRECTORY)
        || (properties.contains_key(crate::protocol::locator::MEMBER)
            && !source_edits::outside(properties))
}

/// The sentence of an edit refused because it would move a node
/// [`parent_locked`] in or out of a collection.
pub(super) fn parent_refused() -> String {
    format!("Its collection is not a person's to change here. {PARENT_LOCK}")
}

/// Why property `key` is not a person's to change here, if it is not.
pub(crate) fn kept_key(key: &str) -> Option<&'static str> {
    if key == crate::protocol::locator::MEMBER {
        Some("Names the file this node stands for.")
    } else if key == file_ref::DIRECTORY {
        Some("Names the folder this collection stands for.")
    } else if key == crate::protocol::assertion::MEMBER {
        Some("An assertion's status: only a review verifies it.")
    } else if key == crate::protocol::vocabulary::DEFINITION_MEMBER {
        Some("A vocabulary definition.")
    } else if RESERVED_MEMBERS.contains(&key) || key.starts_with('$') {
        Some("Kept by keeper.")
    } else if PROFILE_MARKERS.contains(&key) {
        Some("Set by the domain's profile tool.")
    } else if generated_key(key) {
        Some("Written with a model's description of this node; it changes with it.")
    } else if key == VERSIONS {
        Some(version_edits::NAMES_ELSEWHERE)
    } else {
        None
    }
}

fn display(value: &Value) -> (String, GraphValueKind) {
    match value {
        Value::String(s) => (s.clone(), GraphValueKind::Text),
        Value::Number(n) => (n.to_string(), GraphValueKind::Number),
        Value::Bool(b) => (b.to_string(), GraphValueKind::Boolean),
        other => (other.to_string(), GraphValueKind::Structured),
    }
}

fn property_vm(key: &str, value: &Value, pending: Option<&str>) -> GraphPropertyVm {
    let (display, value_kind) = if key == crate::protocol::locator::MEMBER {
        display(&source_edits::shown(value))
    } else {
        display(value)
    };
    let kept = if key == crate::protocol::locator::MEMBER && source_edits::outside_kind(value) {
        Some("Names what this node stands for outside keeper.")
    } else {
        kept_key(key)
    };
    let structured = value_kind == GraphValueKind::Structured;
    let mark = key == WRITTEN;
    GraphPropertyVm {
        key: key.to_owned(),
        display,
        value_kind,
        editable: kept.is_none() && !structured && !mark,
        removable: kept.is_none(),
        reason: kept.map(str::to_owned).or_else(|| {
            if mark {
                return Some(MARK_REFUSED.to_owned());
            }
            structured.then(|| "A structured value: it can be removed here, not edited.".to_owned())
        }),
        pending: pending.map(str::to_owned),
    }
}

/// The node panel's answer for node `id`; `files` places an entry
/// (`(drive, path)`) when this device's manifest knows it.
#[must_use]
pub fn node_answer(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
    files: &dyn Fn(&str) -> Option<(String, String)>,
) -> GraphNodeAnswerVm {
    let mut answer = GraphNodeAnswerVm {
        domain: graph.domain.to_owned(),
        node: None,
        sentence: None,
        create_for_entry: None,
        create_title: None,
        archived_node: None,
        queue_sentence: overlay.unreadable.clone(),
    };
    match node_vm(graph, overlay, id, files) {
        Ok(Some(mut node)) => {
            for property in &mut node.properties {
                let names = version_edits::shown_of(&property.key, &property.display);
                property.display = names.unwrap_or_else(|| std::mem::take(&mut property.display));
            }
            answer.node = Some(node);
        }
        Ok(None) => answer.sentence = Some(NO_NODE.to_owned()),
        Err(error) => answer.sentence = Some(error.sentence()),
    }
    answer
}

/// The node panel's answer for entry `entry_id` (a file or folder, a
/// note): its node; or, without one, that one can be made (titled `title`,
/// the entry's name) or its archived node restored.
#[must_use]
pub fn entry_answer(
    graph: &Graph<'_>,
    overlay: &Overlay,
    entry_id: &str,
    title: Option<&str>,
    files: &dyn Fn(&str) -> Option<(String, String)>,
) -> GraphNodeAnswerVm {
    let mut answer = GraphNodeAnswerVm {
        domain: graph.domain.to_owned(),
        node: None,
        sentence: None,
        create_for_entry: None,
        create_title: None,
        archived_node: None,
        queue_sentence: overlay.unreadable.clone(),
    };
    if !graph.ready() {
        answer.sentence = Some(NOT_HERE.to_owned());
        return answer;
    }
    let bound = match graph.node_of_entry(entry_id) {
        Ok(bound) => bound,
        Err(error) => {
            answer.sentence = Some(error.sentence());
            return answer;
        }
    };
    // A node an edit waiting to sync makes for the entry.
    let waiting_for = || {
        overlay.created_nodes().into_iter().find(|node| {
            file_ref::named(&node.image_with_kind()).is_some_and(|named| named.entry_id == entry_id)
        })
    };
    let node_id = bound.or_else(|| waiting_for().map(|node| node.id));
    let Some(node_id) = node_id else {
        answer.sentence = Some("This item has no node in the graph yet.".to_owned());
        answer.create_for_entry = Some(entry_id.to_owned());
        answer.create_title = title.map(str::to_owned);
        return answer;
    };
    match node_vm(graph, overlay, &node_id, files) {
        Ok(Some(node)) if node.lifecycle == "archived" && node.merged_into.is_none() => {
            answer.sentence = Some("This item's node is archived.".to_owned());
            answer.archived_node = Some(GraphNodeRefVm {
                id: node.id.clone(),
                kind: node.kind.clone(),
                title: node.title.clone(),
                lifecycle: node.lifecycle.clone(),
                pending: node.pending,
            });
            answer.node = Some(node);
        }
        Ok(Some(node)) => answer.node = Some(node),
        Ok(None) => answer.sentence = Some(NO_NODE.to_owned()),
        Err(error) => answer.sentence = Some(error.sentence()),
    }
    answer
}

pub(crate) fn node_vm(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
    files: &dyn Fn(&str) -> Option<(String, String)>,
) -> Result<Option<GraphNodeVm>, ReadError> {
    node_vm_inner(graph, overlay, id, files, true)
}

/// Like [`node_vm`], skipping connection and file-ref lists when the caller
/// (`river::view_node`) reads its own incoming links and locator path directly.
pub(crate) fn node_vm_for_inspector(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
) -> Result<Option<GraphNodeVm>, ReadError> {
    node_vm_inner(graph, overlay, id, &|_| None, false)
}

fn node_vm_inner(
    graph: &Graph<'_>,
    overlay: &Overlay,
    id: &str,
    files: &dyn Fn(&str) -> Option<(String, String)>,
    include_details: bool,
) -> Result<Option<GraphNodeVm>, ReadError> {
    if !graph.ready() && overlay.created_node(id).is_none() {
        return Err(ReadError::NotHere);
    }
    let Some(node) = find(graph, overlay, id)? else {
        return Ok(None);
    };
    let reading = read_node(&node.image(), None, None, None);
    let open = overlay.open_ops();

    // Properties: the accepted ones, with what waiting edits set or remove.
    let mut setting: BTreeMap<String, Value> = BTreeMap::new();
    let mut removing: BTreeSet<String> = BTreeSet::new();
    let mut tags_adding: Vec<String> = Vec::new();
    let mut tags_removing: BTreeSet<String> = BTreeSet::new();
    let mut edges_archiving: BTreeSet<String> = BTreeSet::new();
    let mut edges_restoring: BTreeSet<String> = BTreeSet::new();
    for (op, tag) in &open {
        match op {
            ChangeOp::UpdateNode {
                id: target,
                set_properties,
                remove_properties,
                ..
            } if target == id => {
                setting.extend(set_properties.iter().map(|(k, v)| (k.clone(), v.clone())));
                removing.extend(remove_properties.iter().cloned());
            }
            ChangeOp::AddTag { node_id, .. } if node_id == id => {
                tags_adding.extend(tag.map(str::to_owned));
            }
            ChangeOp::RemoveTag { node_id, .. } if node_id == id => {
                tags_removing.extend(tag.map(str::to_owned));
            }
            ChangeOp::ArchiveEdge { id: edge, .. } => {
                edges_archiving.insert(edge.clone());
            }
            ChangeOp::UnarchiveEdge { id: edge, .. } => {
                edges_restoring.insert(edge.clone());
            }
            _ => {}
        }
    }
    let mut properties: Vec<GraphPropertyVm> = node
        .properties
        .iter()
        .map(|(key, value)| {
            let pending = if removing.contains(key) {
                Some("removing")
            } else if setting.contains_key(key) {
                Some("setting")
            } else {
                None
            };
            property_vm(key, value, pending)
        })
        .collect();
    for (key, value) in &setting {
        if !node.properties.contains_key(key) {
            properties.push(property_vm(key, value, Some("setting")));
        }
    }

    let mut tags: Vec<GraphTagVm> = if node.pending {
        Vec::new()
    } else {
        graph
            .tags_of(id)?
            .into_iter()
            .map(|(text, label)| GraphTagVm {
                pending: tags_removing.contains(&text).then(|| "removing".to_owned()),
                text,
                label,
            })
            .collect()
    };
    for text in tags_adding {
        if !tags.iter().any(|tag| tag.text == text) {
            tags.push(GraphTagVm {
                text,
                label: None,
                pending: Some("adding".to_owned()),
            });
        }
    }

    // Connections: archived ones too, at most a page in each direction (a
    // big folder's collection is never read whole), and the waiting ones.
    let (connections, connections_sentence, files) = if include_details {
        let (mut edges, counts) = if node.pending {
            (Vec::new(), None)
        } else {
            graph.connections(id, MAX_CONNECTIONS)?
        };
        let connections_sentence = counts.map(|(outgoing, incoming)| {
            format!(
                "{outgoing} outgoing and {incoming} incoming connections: the first \
                 {MAX_CONNECTIONS} of each are listed. Find a node to reach the others."
            )
        });
        edges.extend(
            overlay
                .created_edges()
                .into_iter()
                .filter(|edge| edge.from == id || edge.to == id),
        );
        let others: Vec<String> = edges
            .iter()
            .map(|edge| {
                if edge.from == id {
                    edge.to.clone()
                } else {
                    edge.from.clone()
                }
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut known = graph.nodes(&others)?;
        for created in overlay.created_nodes() {
            known.entry(created.id.clone()).or_insert(created);
        }
        let connections = edges
            .iter()
            .filter_map(|edge| {
                let outgoing = edge.from == id;
                let other = if outgoing { &edge.to } else { &edge.from };
                let other = known.get(other)?.reference();
                let pending = if edge.pending {
                    Some("adding")
                } else if edges_archiving.contains(&edge.id) {
                    Some("archiving")
                } else if edges_restoring.contains(&edge.id) {
                    Some("restoring")
                } else {
                    None
                };
                Some(GraphConnectionVm {
                    edge_id: edge.id.clone(),
                    relation: edge.relation.clone(),
                    direction: if outgoing { "out" } else { "in" }.to_owned(),
                    other,
                    lifecycle: edge.lifecycle.clone(),
                    pending: pending.map(str::to_owned),
                })
            })
            .collect();

        let mut entries = if node.pending {
            Vec::new()
        } else {
            graph.entries_of(id)?
        };
        if let Some(named) = file_ref::named(&node.image_with_kind()) {
            if !entries.contains(&named.entry_id) {
                entries.push(named.entry_id);
            }
        }
        let files = entries
            .into_iter()
            .map(|entry_id| match files(&entry_id) {
                Some((drive, path)) => GraphFileVm {
                    place: if path.is_empty() {
                        drive.clone()
                    } else {
                        format!("{drive}/{path}")
                    },
                    entry_id,
                    folder: Some(
                        std::path::Path::new(&path)
                            .parent()
                            .and_then(std::path::Path::to_str)
                            .unwrap_or_default()
                            .to_owned(),
                    ),
                    drive: Some(drive),
                    path: Some(path),
                },
                None => GraphFileVm {
                    entry_id,
                    place: "Not in a drive this device holds.".to_owned(),
                    drive: None,
                    path: None,
                    folder: None,
                },
            })
            .collect();
        (connections, connections_sentence, files)
    } else {
        (Vec::new(), None, Vec::new())
    };

    let merged_into = match &node.merged_into {
        Some(survivor) => Some(
            find(graph, overlay, survivor)?
                .map(|n| n.reference())
                .unwrap_or_else(|| GraphNodeRefVm {
                    id: survivor.clone(),
                    kind: String::new(),
                    title: survivor.clone(),
                    lifecycle: String::new(),
                    pending: false,
                }),
        ),
        None => None,
    };
    let read_only_reason = if let Some(survivor) = &merged_into {
        Some(format!(
            "Merged into {}: edit that node instead.",
            quoted(&survivor.title)
        ))
    } else if node.lifecycle != "active" {
        Some("Archived: restore it to edit it.".to_owned())
    } else {
        None
    };

    Ok(Some(GraphNodeVm {
        domain: graph.domain.to_owned(),
        id: node.id.clone(),
        kind: node.kind.clone(),
        title: node.title.clone(),
        description: node.description.clone(),
        title_generated: reading.has(GeneratedField::Title),
        description_generated: reading.has(GeneratedField::Description),
        lifecycle: node.lifecycle.clone(),
        merged_into,
        revision: (!node.pending).then(|| node.revision.clone()),
        pending: node.pending,
        properties,
        tags,
        connections,
        connections_sentence,
        files,
        intents: overlay.intents_of(id),
        editable: read_only_reason.is_none(),
        read_only_reason,
    }))
}

/// The neighbourhood of `focus` to `depth` (1 or 2) hops over active
/// edges, at most `limit` nodes ([`MAX_STRUCTURE_NODES`] at most), the
/// waiting edits' nodes and edges included.
#[must_use]
pub fn neighbourhood(
    graph: &Graph<'_>,
    overlay: &Overlay,
    focus: &str,
    depth: u32,
    limit: usize,
) -> GraphNeighbourhoodVm {
    let depth = depth.clamp(1, 2);
    let limit = limit.clamp(1, MAX_STRUCTURE_NODES);
    let mut vm = GraphNeighbourhoodVm {
        domain: graph.domain.to_owned(),
        focus: focus.to_owned(),
        depth,
        nodes: Vec::new(),
        edges: Vec::new(),
        truncated: false,
        sentence: None,
        kinds: Vec::new(),
    };
    match walk(graph, overlay, focus, depth, limit, &mut vm) {
        Ok(()) if vm.nodes.is_empty() => vm.sentence = Some(NO_NODE.to_owned()),
        Ok(()) if vm.truncated => {
            vm.sentence = Some(format!(
                "More nodes are near than the {limit} shown: focus a neighbour to see further."
            ));
        }
        Ok(()) => {}
        Err(error) => vm.sentence = Some(error.sentence()),
    }
    vm
}

fn walk(
    graph: &Graph<'_>,
    overlay: &Overlay,
    focus: &str,
    depth: u32,
    limit: usize,
    vm: &mut GraphNeighbourhoodVm,
) -> Result<(), ReadError> {
    let Some(root) = find(graph, overlay, focus)? else {
        return Ok(());
    };
    let created = overlay.created_nodes();
    let created_edges = overlay.created_edges();
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut order: Vec<(NodeRow, u32)> = vec![(root.clone(), 0)];
    seen.insert(root.id.clone(), 0);
    let mut edges: BTreeMap<String, EdgeRow> = BTreeMap::new();
    let mut frontier = vec![root.id];
    'hops: for hop in 1..=depth {
        let (mut found, cut) = graph.edges_of(&frontier, MAX_STRUCTURE_EDGES)?;
        vm.truncated |= cut;
        let at: HashSet<&str> = frontier.iter().map(String::as_str).collect();
        found.extend(
            created_edges
                .iter()
                .filter(|e| at.contains(e.from.as_str()) || at.contains(e.to.as_str()))
                .cloned(),
        );
        let mut next: Vec<String> = Vec::new();
        let mut queued: HashSet<String> = HashSet::new();
        for edge in found {
            for end in [&edge.from, &edge.to] {
                if !seen.contains_key(end) && queued.insert(end.clone()) {
                    next.push(end.clone());
                }
            }
            edges.insert(edge.id.clone(), edge);
        }
        // Node rows are read a chunk at a time, only until the view is full.
        let mut admitted = Vec::new();
        for chunk in next.chunks(CHUNK) {
            let mut rows = graph.nodes(chunk)?;
            for node in &created {
                if !rows.contains_key(&node.id) && chunk.contains(&node.id) {
                    rows.insert(node.id.clone(), node.clone());
                }
            }
            for id in chunk {
                let Some(node) = rows.remove(id) else {
                    continue;
                };
                if !node.active() {
                    continue;
                }
                if order.len() >= limit {
                    vm.truncated = true;
                    break 'hops;
                }
                seen.insert(id.clone(), hop);
                order.push((node, hop));
                admitted.push(id.clone());
            }
        }
        frontier = admitted;
    }
    for (node, depth) in order {
        if !vm.kinds.contains(&node.kind) {
            vm.kinds.push(node.kind.clone());
        }
        vm.nodes.push(GraphStructureNodeVm {
            node: node.reference(),
            depth,
        });
    }
    vm.edges = edges
        .into_values()
        .filter(|e| seen.contains_key(&e.from) && seen.contains_key(&e.to))
        .map(|e| GraphStructureEdgeVm {
            id: e.id,
            from: e.from,
            to: e.to,
            relation: e.relation,
            pending: e.pending,
        })
        .collect();
    Ok(())
}

/// One level of the `contains` hierarchy: the top-level collections
/// (collections nothing contains) when `parent` is `None`, else `parent`'s
/// members, collections first.
#[must_use]
pub fn collections(graph: &Graph<'_>, parent: Option<&str>, limit: usize) -> GraphCollectionsVm {
    let limit = limit.clamp(1, MAX_LIST);
    let mut vm = GraphCollectionsVm {
        domain: graph.domain.to_owned(),
        parent: None,
        items: Vec::new(),
        truncated: false,
        sentence: None,
    };
    if let Err(error) = level(graph, parent, limit, &mut vm) {
        vm.sentence = Some(error.sentence());
    } else if vm.items.is_empty() {
        vm.sentence = Some(match parent {
            None => "This domain's graph has no collection yet.".to_owned(),
            Some(_) => "This collection is empty.".to_owned(),
        });
    }
    vm
}

fn level(
    graph: &Graph<'_>,
    parent: Option<&str>,
    limit: usize,
    vm: &mut GraphCollectionsVm,
) -> Result<(), ReadError> {
    if !graph.ready() {
        return Err(ReadError::NotHere);
    }
    let fetch = i64::try_from(limit + 1).unwrap_or(i64::MAX);
    let columns = Graph::NODE_COLUMNS
        .split(", ")
        .map(|c| format!("n.{c} AS {c}"))
        .collect::<Vec<_>>()
        .join(", ");
    let rows = match parent {
        None => graph.query(
            &format!(
                "SELECT {columns} FROM kg_nodes n WHERE n.graph = ?1 AND n.kind = 'Collection' \
                 AND n.lifecycle = 'active' AND n.merged_into_id IS NULL AND NOT EXISTS ( \
                   SELECT 1 FROM kg_edges e WHERE e.graph = n.graph AND e.to_id = n.id \
                   AND e.type = 'contains' AND e.lifecycle = 'active') \
                 ORDER BY n.title, n.id LIMIT ?2"
            ),
            &[json!(graph.domain), json!(fetch)],
        )?,
        Some(parent) => {
            vm.parent = graph.node(parent)?.map(|n| n.reference());
            let (left_out, outside) = left_out("n.id", graph.texts_from_outside());
            let asked = [json!(graph.domain), json!(parent)].into_iter();
            let asked: Vec<Value> = asked.chain(outside).chain([json!(fetch)]).collect();
            graph.query(
                &format!(
                    "SELECT {columns} FROM kg_edges e JOIN kg_nodes n \
                       ON n.graph = e.graph AND n.id = e.to_id \
                     WHERE e.graph = ? AND e.from_id = ? AND e.type = 'contains' \
                     AND e.lifecycle = 'active' AND n.lifecycle = 'active' \
                     AND n.merged_into_id IS NULL{left_out} \
                     ORDER BY CASE WHEN n.kind = 'Collection' THEN 0 ELSE 1 END, n.title, n.id \
                     LIMIT ?"
                ),
                &asked,
            )?
        }
    };
    let mut nodes: Vec<NodeRow> = rows.iter().filter_map(NodeRow::of).collect();
    if nodes.len() > limit {
        nodes.truncate(limit);
        vm.truncated = true;
    }
    let ids: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    let (left_out, outside) = left_out("to_id", graph.texts_from_outside());
    for chunk in ids.chunks(CHUNK) {
        let sql = format!(
            "SELECT from_id, COUNT(*) AS n FROM kg_edges WHERE graph = ? AND type = 'contains' \
             AND lifecycle = 'active' AND from_id IN ({}){left_out} GROUP BY from_id",
            placeholders(chunk.len())
        );
        let mut params = vec![json!(graph.domain)];
        params.extend(chunk.iter().map(|id| json!(id)));
        params.extend(outside.clone());
        for row in graph.query(&sql, &params)? {
            if let Some(id) = text(&row, "from_id") {
                counts.insert(id, number(&row, "n"));
            }
        }
    }
    vm.items = nodes
        .into_iter()
        .map(|node| GraphCollectionItemVm {
            members: counts.get(&node.id).copied().unwrap_or(0),
            node: node.reference(),
        })
        .collect();
    Ok(())
}

/// That `column` is none of the nodes `outside`, as the end of a condition, with
/// what it binds; nothing where there are none, which is nearly always.
pub(crate) fn left_out(column: &str, outside: &[String]) -> (String, Option<Value>) {
    if outside.is_empty() {
        return (String::new(), None);
    }
    let sql = format!(" AND {column} NOT IN (SELECT value FROM json_each(?))");
    (sql, Some(json!(json!(outside).to_string())))
}

/// `%` and `_` taken literally in a `LIKE … ESCAPE '\'`.
pub(crate) fn like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// What `field` offers for `typed`: nodes by title (prefix matches first,
/// then containing ones; archived and merged ones never; `kinds` when not
/// empty), tags by canonical text or label, the relations in use with the
/// reserved ones, and the property keys in use (for nodes of `kind` when
/// given).
#[must_use]
pub fn suggest(
    graph: &Graph<'_>,
    overlay: &Overlay,
    field: GraphSuggestField,
    typed: &str,
    kinds: &[String],
    limit: usize,
) -> GraphSuggestionsVm {
    let typed = typed.trim();
    let limit = limit.clamp(1, MAX_LIST);
    let mut vm = GraphSuggestionsVm {
        nodes: Vec::new(),
        tags: Vec::new(),
        relations: Vec::new(),
        property_keys: Vec::new(),
        preview: None,
        can_create: false,
    };
    match field {
        GraphSuggestField::Nodes => {
            vm.nodes = suggest_nodes(graph, overlay, typed, kinds, limit).unwrap_or_default();
            vm.can_create = !typed.is_empty();
        }
        GraphSuggestField::Tags => {
            let canonical = normalise(typed);
            vm.tags = suggest_tags(graph, typed, canonical.as_deref(), limit).unwrap_or_default();
            if !typed.is_empty() {
                vm.can_create = canonical
                    .as_ref()
                    .is_some_and(|c| !vm.tags.iter().any(|t| &t.text == c));
                vm.preview = Some(match canonical {
                    Some(canonical) => canonical,
                    None => "Not a tag: it needs a letter or a digit.".to_owned(),
                });
            }
        }
        GraphSuggestField::Relations => {
            vm.relations = suggest_relations(graph, typed, limit).unwrap_or_default();
            if !typed.is_empty() && !vm.relations.iter().any(|r| r == typed) {
                vm.can_create = relation_ok(typed).is_ok();
                if let Err(sentence) = relation_ok(typed) {
                    vm.preview = Some(sentence);
                }
            }
        }
        GraphSuggestField::PropertyKeys => {
            vm.property_keys = suggest_keys(graph, typed, kinds.first().map(String::as_str), limit)
                .unwrap_or_default();
            if !typed.is_empty() && !vm.property_keys.iter().any(|k| k == typed) {
                vm.can_create = key_ok(typed).is_ok();
                if let Err(sentence) = key_ok(typed) {
                    vm.preview = Some(sentence);
                }
            }
        }
    }
    vm
}

fn suggest_nodes(
    graph: &Graph<'_>,
    overlay: &Overlay,
    typed: &str,
    kinds: &[String],
    limit: usize,
) -> Result<Vec<GraphNodeRefVm>, ReadError> {
    let fetch = i64::try_from(limit).unwrap_or(i64::MAX);
    let kind_filter = if kinds.is_empty() {
        String::new()
    } else {
        format!(" AND kind IN ({})", placeholders(kinds.len()))
    };
    let mut out: Vec<NodeRow> = Vec::new();
    let patterns = if typed.is_empty() {
        vec!["%".to_owned()]
    } else {
        vec![format!("{}%", like(typed)), format!("%{}%", like(typed))]
    };
    for pattern in patterns {
        if out.len() >= limit {
            break;
        }
        let sql = format!(
            "SELECT {} FROM kg_nodes WHERE graph = ? AND lifecycle = 'active' \
             AND merged_into_id IS NULL AND title LIKE ? ESCAPE '\\'{kind_filter} \
             ORDER BY title, id LIMIT ?",
            Graph::NODE_COLUMNS
        );
        let mut params = vec![json!(graph.domain), json!(pattern)];
        params.extend(kinds.iter().map(|k| json!(k)));
        params.push(json!(fetch));
        for row in graph.query(&sql, &params)? {
            if let Some(node) = NodeRow::of(&row) {
                if !out.iter().any(|n| n.id == node.id) && out.len() < limit {
                    out.push(node);
                }
            }
        }
    }
    let folded = typed.to_lowercase();
    for created in overlay.created_nodes() {
        if out.len() < limit
            && created.title.to_lowercase().contains(&folded)
            && (kinds.is_empty() || kinds.contains(&created.kind))
        {
            out.push(created);
        }
    }
    Ok(out.iter().map(NodeRow::reference).collect())
}

fn suggest_tags(
    graph: &Graph<'_>,
    typed: &str,
    canonical: Option<&str>,
    limit: usize,
) -> Result<Vec<GraphTagSuggestionVm>, ReadError> {
    let fetch = i64::try_from(limit).unwrap_or(i64::MAX);
    let prefix = format!("{}%", like(canonical.unwrap_or("")));
    let label = format!("%{}%", like(typed));
    let rows = graph.query(
        "SELECT t.text AS text, t.label AS label, \
           (SELECT COUNT(*) FROM kg_node_tags nt WHERE nt.tag_id = t.id) AS uses \
         FROM kg_tags t WHERE t.graph = ?1 AND (t.text LIKE ?2 ESCAPE '\\' \
           OR t.label LIKE ?3 ESCAPE '\\') \
         ORDER BY CASE WHEN t.text LIKE ?2 ESCAPE '\\' THEN 0 ELSE 1 END, uses DESC, t.text \
         LIMIT ?4",
        &[
            json!(graph.domain),
            json!(prefix),
            json!(label),
            json!(fetch),
        ],
    )?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(GraphTagSuggestionVm {
                text: text(row, "text")?,
                label: text(row, "label"),
                uses: number(row, "uses"),
            })
        })
        .collect())
}

/// The reserved relation types a person may make here: not `HAS_TAG` (a
/// tag) nor `sources` (a model's description writes them, with typed
/// references).
fn reserved_relations() -> impl Iterator<Item = &'static str> {
    RESERVED_RELATIONS
        .into_iter()
        .filter(|r| !matches!(*r, "HAS_TAG" | "sources"))
}

fn suggest_relations(
    graph: &Graph<'_>,
    typed: &str,
    limit: usize,
) -> Result<Vec<String>, ReadError> {
    let rows = graph.query(
        "SELECT type, COUNT(*) AS n FROM kg_edges WHERE graph = ?1 AND lifecycle = 'active' \
         GROUP BY type ORDER BY n DESC, type",
        &[json!(graph.domain)],
    )?;
    let folded = typed.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let in_use = rows.iter().filter_map(|row| text(row, "type"));
    for relation in in_use.chain(reserved_relations().map(str::to_owned)) {
        if relation.to_lowercase().contains(&folded) && !out.contains(&relation) {
            out.push(relation);
        }
    }
    // Prefix matches first, in their order.
    out.sort_by_key(|r| !r.to_lowercase().starts_with(&folded));
    out.truncate(limit);
    Ok(out)
}

fn suggest_keys(
    graph: &Graph<'_>,
    typed: &str,
    kind: Option<&str>,
    limit: usize,
) -> Result<Vec<String>, ReadError> {
    let sample = i64::try_from(KEY_SAMPLE).unwrap_or(i64::MAX);
    let rows = match kind {
        Some(kind) => graph.query(
            "SELECT properties FROM kg_nodes WHERE graph = ?1 AND kind = ?2 \
             AND lifecycle = 'active' LIMIT ?3",
            &[json!(graph.domain), json!(kind), json!(sample)],
        )?,
        None => graph.query(
            "SELECT properties FROM kg_nodes WHERE graph = ?1 AND lifecycle = 'active' LIMIT ?2",
            &[json!(graph.domain), json!(sample)],
        )?,
    };
    let mut uses: BTreeMap<String, usize> = BTreeMap::new();
    for row in &rows {
        for key in object(row.get("properties")).keys() {
            if kept_key(key).is_none() {
                *uses.entry(key.clone()).or_default() += 1;
            }
        }
    }
    let folded = typed.to_lowercase();
    let mut keys: Vec<(String, usize)> = uses
        .into_iter()
        .filter(|(key, _)| key.to_lowercase().contains(&folded))
        .collect();
    keys.sort_by(|a, b| {
        let prefix = |k: &str| !k.to_lowercase().starts_with(&folded);
        (prefix(&a.0), std::cmp::Reverse(a.1), &a.0).cmp(&(
            prefix(&b.0),
            std::cmp::Reverse(b.1),
            &b.0,
        ))
    });
    Ok(keys.into_iter().take(limit).map(|(key, _)| key).collect())
}
