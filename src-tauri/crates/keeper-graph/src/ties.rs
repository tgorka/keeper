//! A tie (D-69): one `okf:links_to` relation from a node that stands for
//! something outside the graph to a node of the domain. The first tie of such a
//! thing makes its node, in the same change.
//!
//! **Two devices make one node and one relation.** The caller derives the node's
//! id from what the thing is ([`Stand::id`]), and [`relation_id`] the relation's
//! from the two nodes. So the change of the device that was slower is a conflict,
//! never a second node, and [`again`] plans what is left of it over what the server
//! has then: a tie made offline is not lost because somebody tied something else.
//!
//! **What was taken away stays so.** A relation made by a rule names the rule
//! (`okf:predicate`), and is another one than a person's between the same two nodes.
//! Taken away it is archived, not gone, so the rule finds it and makes it no more
//! ([`TAKEN_AWAY`]), nor beside or after a person's own; a person may tie the two again.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use super::entry_edits::{add, Adding, DOCUMENT_RELATIONS};
use super::{
    connectable, current, editable, find, object, placeholders, quoted, text, Graph, NodeRow,
    Overlay, ReadError, CHUNK, CONTAINS, EXTRA, UNCHANGED,
};
use crate::client::{GraphClient, GraphClientError};
use crate::protocol::change::ChangeOp;
use crate::protocol::{file_ref, locator, walk};

/// The relation a tie is.
pub const LINKS_TO: &str = "okf:links_to";
/// What a relation a rule made is called after the rule.
const PREDICATE: &str = "okf:predicate";
const STATUS: &str = "keeper:status";
const MODULE: &str = "keeper:module";

/// Said to a rule whose relation a person took away.
pub const TAKEN_AWAY: &str = "Somebody said that these two do not belong together.";
/// Said where the drive's map has no collection the node would stand in.
pub const NO_PLACE: &str = "The map of this drive has no place for it yet.";
/// Said of a node that is to be tied to itself.
const ITSELF: &str = "A thing is not tied to itself.";
/// Said while what was changed of the same tie is on its way.
const ON_ITS_WAY: &str =
    "What was changed of this a moment ago is not saved yet: try again in a moment.";

/// What a node outside things are tied to stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stand {
    /// A ULID derived from what it stands for, the same on every device.
    pub id: String,
    pub title: String,
    /// Its address, `https`.
    pub url: String,
    /// When it is: the date the map orders by.
    pub date: String,
    /// The `keeper:module` of the collection it stands in.
    pub module: String,
}

/// What it is tied to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum To {
    Node(String),
    /// A file or a folder, which gets its node with the tie when it has none.
    Entry(String),
}

/// One tie to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tie {
    pub stand: Stand,
    pub to: To,
    /// The rule that makes it; `None` when a person does.
    pub rule: Option<String>,
}

/// A relation between a node that stands for something outside and another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tied {
    pub edge: String,
    /// The node that stands for something outside, and its title.
    pub stand: String,
    pub stand_title: String,
    /// The other node.
    pub node: String,
    pub title: String,
    pub kind: String,
    /// The file or folder it is, when it is one.
    pub entry: Option<String>,
    /// Its `keeper:status`: then it is a task.
    pub status: Option<String>,
    pub rule: Option<String>,
    /// Not taken away.
    pub active: bool,
    /// Made or taken away on this device, and not on the server yet.
    pub waiting: bool,
}

/// A ULID out of `parts`, the same wherever it is asked for.
fn derived(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        // Its length before it: no two lists of parts read alike.
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    ulid::Ulid::from_bytes(bytes).to_string()
}

/// The id of the relation from `stand` to `node`, the one `rule` makes or a
/// person's.
#[must_use]
pub fn relation_id(stand: &str, node: &str, rule: Option<&str>) -> String {
    derived(&["keeper.tie", stand, LINKS_TO, node, rule.unwrap_or("")])
}

fn stand_node(stand: &Stand) -> ChangeOp {
    let envelope = json!({
        "kind": "https", "management": "external", "locator": stand.url,
        "selector": null, "version": null, "format": null,
    });
    ChangeOp::CreateNode {
        id: stand.id.clone(),
        kind: "Resource".to_owned(),
        title: stand.title.clone(),
        description: None,
        properties: Map::from_iter([
            (locator::MEMBER.to_owned(), envelope),
            (EXTRA.to_owned(), json!({"date": stand.date})),
        ]),
    }
}

fn relation(id: String, from: &str, to: &str, rule: Option<&str>, ends: Ends) -> ChangeOp {
    let mut properties = Map::new();
    if let Some(rule) = rule {
        properties.insert(PREDICATE.to_owned(), json!(rule));
    }
    ChangeOp::CreateEdge {
        id,
        from_id: from.to_owned(),
        to_id: to.to_owned(),
        edge_type: LINKS_TO.to_owned(),
        properties,
        from_lifecycle_revision: ends.0,
        to_lifecycle_revision: ends.1,
    }
}

/// The lifecycle revisions of a relation's two nodes; `None` for one the same
/// change makes.
type Ends = (Option<String>, Option<String>);

/// `tie` as operations, its summary, and the node it makes.
pub(super) fn plan(
    graph: &Graph<'_>,
    overlay: &Overlay,
    tie: &Tie,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Vec<ChangeOp>, String, Option<String>), String> {
    let mut ops = Vec::new();
    let held = |ops: &mut Vec<ChangeOp>, id: &str| -> Result<(String, String), String> {
        let now = current(graph, overlay, id)?;
        if now.node.merged_into.is_none() && !now.node.active() {
            ops.push(ChangeOp::UnarchiveNode {
                id: now.node.id,
                expected_revision: now.revision,
            });
        } else {
            editable(&now)?;
            connectable(overlay, &now)?;
        }
        Ok((now.node.title, now.lifecycle_revision))
    };
    let (node, node_at, node_title) = match &tie.to {
        To::Node(id) if *id == tie.stand.id => return Err(ITSELF.to_owned()),
        To::Node(id) => {
            // A person's own archive is not undone by a tie.
            editable(&current(graph, overlay, id)?)?;
            let (title, at) = held(&mut ops, id)?;
            (id.clone(), Some(at), title)
        }
        To::Entry(entry) => match graph.bound(overlay, entry)? {
            Some(node) if node.active() => {
                let (title, at) = held(&mut ops, &node.id)?;
                (node.id, Some(at), title)
            }
            bound => {
                // Its node, or the one it had before its file came back.
                let asked = Adding {
                    entry,
                    text: None,
                    target: None,
                    written: false,
                    said: None,
                    variant_of: None,
                };
                let added = add(graph, overlay, &asked, mint)?;
                let placed = added.ops;
                let found = match (added.node, bound) {
                    (Some(id), _) => {
                        let title = placed.iter().find_map(|op| match op {
                            ChangeOp::CreateNode {
                                id: made, title, ..
                            } if *made == id => Some(title.clone()),
                            _ => None,
                        });
                        (id, None, title.unwrap_or_default())
                    }
                    (None, Some(node)) => {
                        let at = current(graph, overlay, &node.id)?.lifecycle_revision;
                        (node.id, Some(at), node.title)
                    }
                    (None, None) => return Err(super::NO_NODE.to_owned()),
                };
                ops.extend(placed);
                found
            }
        },
    };

    let stand = &tie.stand;
    let mut created = None;
    let stand_at = match find(graph, overlay, &stand.id).map_err(|e| e.sentence())? {
        Some(_) => Some(held(&mut ops, &stand.id)?.1),
        None => {
            let place = graph.collection_of(&stand.module)?;
            let (_, at) = held(&mut ops, &place)?;
            ops.push(stand_node(stand));
            ops.push(ChangeOp::CreateEdge {
                id: mint(),
                from_id: place,
                to_id: stand.id.clone(),
                edge_type: CONTAINS.to_owned(),
                properties: Map::new(),
                from_lifecycle_revision: Some(at),
                to_lifecycle_revision: None,
            });
            created = Some(stand.id.clone());
            None
        }
    };

    let id = relation_id(&stand.id, &node, tie.rule.as_deref());
    let leaving = overlay.archived_edges();
    let of_stand = graph.relations("from_id", &[stand.id.as_str()])?;
    if let Some(row) = of_stand.iter().find(|row| row.active && row.to == node) {
        let said = if leaving.contains(row.edge.as_str()) {
            ON_ITS_WAY
        } else {
            UNCHANGED
        };
        return Err(said.to_owned());
    }
    let waits = overlay.created_edges();
    if waits
        .iter()
        .any(|edge| edge.from == stand.id && edge.to == node && edge.relation == LINKS_TO)
    {
        return Err(UNCHANGED.to_owned());
    }
    let person = relation_id(&stand.id, &node, None);
    if tie.rule.is_some() && graph.edge(&person).map_err(|e| e.sentence())?.is_some() {
        return Err(TAKEN_AWAY.to_owned());
    }
    match (&tie.rule, graph.edge(&id).map_err(|e| e.sentence())?) {
        (Some(_), Some(_)) => return Err(TAKEN_AWAY.to_owned()),
        (None, Some(edge)) => {
            let (Some(from), Some(to)) = (stand_at, node_at) else {
                return Err(ON_ITS_WAY.to_owned());
            };
            ops.push(ChangeOp::UnarchiveEdge {
                id,
                expected_revision: super::latest(
                    &edge.revision,
                    overlay.accepted(|m| &m.edges, &edge.id),
                ),
                from_lifecycle_revision: from,
                to_lifecycle_revision: to,
            });
        }
        (rule, None) => ops.push(relation(
            id,
            &stand.id,
            &node,
            rule.as_deref(),
            (stand_at, node_at),
        )),
    }
    let summary = format!("Tie {} to {}", quoted(&stand.title), quoted(&node_title));
    Ok((ops, summary, created))
}

/// One relation as its row says it.
struct Row {
    edge: String,
    from: String,
    to: String,
    rule: Option<String>,
    active: bool,
}

impl Row {
    fn of(row: &Map<String, Value>) -> Option<Self> {
        let rule = object(row.get("properties"))
            .get(PREDICATE)
            .and_then(Value::as_str)
            .map(str::to_owned);
        Some(Self {
            edge: text(row, "id")?,
            from: text(row, "from_id")?,
            to: text(row, "to_id")?,
            rule,
            active: text(row, "lifecycle")? == "active",
        })
    }
}

impl Graph<'_> {
    /// The first active collection of `module`.
    fn collection_of(&self, module: &str) -> Result<String, String> {
        self.query(
            "SELECT id FROM kg_nodes WHERE graph = ?1 AND kind = 'Collection' \
             AND lifecycle = 'active' AND merged_into_id IS NULL \
             AND json_extract(properties, '$.\"keeper:module\"') = ?2 ORDER BY id LIMIT 1",
            &[json!(self.domain), json!(module)],
        )
        .map_err(|e| e.sentence())?
        .first()
        .and_then(|row| text(row, "id"))
        .ok_or_else(|| NO_PLACE.to_owned())
    }

    /// The `okf:links_to` relations whose `end` (`from_id` or `to_id`) is one of
    /// `ids`, archived ones too.
    fn relations(&self, end: &str, ids: &[&str]) -> Result<Vec<Row>, String> {
        let mut out = Vec::new();
        for chunk in ids.chunks(CHUNK) {
            let sql = format!(
                "SELECT id, from_id, to_id, properties, lifecycle FROM kg_edges \
                 WHERE graph = ? AND type = ? AND {end} IN ({}) ORDER BY id",
                placeholders(chunk.len())
            );
            let mut params = vec![json!(self.domain), json!(LINKS_TO)];
            params.extend(chunk.iter().map(|id| json!(id)));
            let rows = self.query(&sql, &params).map_err(|e| e.sentence())?;
            out.extend(rows.iter().filter_map(Row::of));
        }
        Ok(out)
    }

    /// Those of `ids` that a collection of `module` holds.
    fn held_by(&self, module: &str, ids: &[String]) -> Result<BTreeSet<String>, ReadError> {
        let mut out = BTreeSet::new();
        for chunk in ids.chunks(CHUNK) {
            let sql = format!(
                "SELECT DISTINCT e.to_id AS id FROM kg_edges e \
                 JOIN kg_nodes n ON n.id = e.from_id AND n.graph = e.graph \
                 WHERE e.graph = ? AND e.type = 'contains' AND e.lifecycle = 'active' \
                 AND json_extract(n.properties, '$.\"{MODULE}\"') = ? AND e.to_id IN ({})",
                placeholders(chunk.len())
            );
            let mut params = vec![json!(self.domain), json!(module)];
            params.extend(chunk.iter().map(|id| json!(id)));
            let rows = self.query(&sql, &params)?;
            out.extend(rows.iter().filter_map(|row| text(row, "id")));
        }
        Ok(out)
    }
}

/// The entry `node` is, by its own members.
fn entry_of(node: &NodeRow) -> Option<String> {
    file_ref::named(&node.image_with_kind()).map(|target| target.entry_id)
}

/// `rows` with their nodes, and what this device's waiting edits make and take
/// away of them. A relation whose nodes are not both here is left out.
fn joined(
    graph: &Graph<'_>,
    overlay: &Overlay,
    rows: Vec<Row>,
    among: impl Fn(&str, &str) -> bool,
) -> Result<Vec<Tied>, String> {
    let mut rows: Vec<(Row, bool)> = rows.into_iter().map(|row| (row, false)).collect();
    for (op, _) in overlay.open_ops() {
        match op {
            ChangeOp::CreateEdge {
                id,
                from_id,
                to_id,
                edge_type,
                properties,
                ..
            } if edge_type == LINKS_TO && among(from_id, to_id) => rows.push((
                Row {
                    edge: id.clone(),
                    from: from_id.clone(),
                    to: to_id.clone(),
                    rule: properties
                        .get(PREDICATE)
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    active: true,
                },
                true,
            )),
            ChangeOp::ArchiveEdge { id, .. } | ChangeOp::UnarchiveEdge { id, .. } => {
                let active = matches!(op, ChangeOp::UnarchiveEdge { .. });
                for (row, waiting) in rows.iter_mut().filter(|(row, _)| row.edge == *id) {
                    (row.active, *waiting) = (active, true);
                }
            }
            _ => {}
        }
    }
    let ids: BTreeSet<String> = rows
        .iter()
        .flat_map(|(row, _)| [row.from.clone(), row.to.clone()])
        .collect();
    let ids: Vec<String> = ids.into_iter().collect();
    let mut nodes = graph.nodes(&ids).map_err(|e| e.sentence())?;
    for made in overlay.created_nodes() {
        nodes.entry(made.id.clone()).or_insert(made);
    }
    let mut seen = BTreeSet::new();
    Ok(rows
        .into_iter()
        .filter(|(row, _)| seen.insert(row.edge.clone()))
        .filter_map(|(row, waiting)| {
            let (stand, node) = (nodes.get(&row.from)?, nodes.get(&row.to)?);
            Some(Tied {
                edge: row.edge,
                stand: row.from,
                stand_title: stand.title.clone(),
                node: row.to,
                title: node.title.clone(),
                kind: node.kind.clone(),
                entry: entry_of(node),
                status: node
                    .properties
                    .get(STATUS)
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                rule: row.rule,
                active: row.active,
                waiting,
            })
        })
        .collect())
}

/// What each of `stands` is tied to, and what was taken away again.
///
/// # Errors
/// The sentence of why the graph on this device could not be read.
pub fn of_stands(
    graph: &Graph<'_>,
    overlay: &Overlay,
    stands: &[String],
) -> Result<Vec<Tied>, String> {
    if stands.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = stands.iter().map(String::as_str).collect();
    let rows = graph.relations("from_id", &ids)?;
    joined(graph, overlay, rows, |from, _| ids.contains(&from))
}

/// What of `module` each of `entries` is tied to, by entry, and what was taken
/// away again.
///
/// # Errors
/// As [`of_stands`].
pub fn of_entries(
    graph: &Graph<'_>,
    overlay: &Overlay,
    module: &str,
    entries: &[String],
) -> Result<BTreeMap<String, Vec<Tied>>, String> {
    let mut nodes = BTreeMap::new();
    for entry in entries {
        if let Some(node) = graph.bound(overlay, entry)? {
            nodes.insert(node.id, entry.clone());
        }
    }
    if nodes.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids: Vec<&str> = nodes.keys().map(String::as_str).collect();
    let rows = graph.relations("to_id", &ids)?;
    let found = joined(graph, overlay, rows, |_, to| ids.contains(&to))?;
    // Other documents link to a recording as well: only what stands in the module is one of its.
    let stands: Vec<String> = found.iter().map(|one| one.stand.clone()).collect();
    let mut of_module = graph.held_by(module, &stands).map_err(|e| e.sentence())?;
    let place = graph.collection_of(module).ok();
    of_module.extend(
        overlay
            .created_edges()
            .into_iter()
            .filter(|edge| edge.relation == CONTAINS && Some(&edge.from) == place.as_ref())
            .map(|edge| edge.to),
    );
    let mut out: BTreeMap<String, Vec<Tied>> = BTreeMap::new();
    for one in found {
        if of_module.contains(&one.stand) {
            if let Some(entry) = nodes.get(&one.node) {
                out.entry(entry.clone()).or_default().push(one);
            }
        }
    }
    Ok(out)
}

// ── what is left of a tie another device was quicker with ──────────────

/// What the server has now.
pub(crate) trait Now {
    /// The node `id`, archived or not.
    fn node(&self, id: &str) -> Result<Option<Map<String, Value>>, GraphClientError>;
    /// The relation `id`, archived or not.
    fn edge(&self, id: &str) -> Result<Option<Map<String, Value>>, GraphClientError>;
    /// The node that counts for the entry `id`.
    fn holder(&self, entry: &str) -> Result<Option<String>, GraphClientError>;
    /// The active relations from the node `id` of the kinds a text gives.
    fn links(&self, id: &str) -> Result<Vec<Leads>, GraphClientError>;
}

/// A relation from a node: its id, its kind and the node it leads to.
type Leads = (String, String, String);

impl Now for GraphClient {
    fn node(&self, id: &str) -> Result<Option<Map<String, Value>>, GraphClientError> {
        Ok(self.get_node(id, true)?.map(|view| view.image))
    }
    fn edge(&self, id: &str) -> Result<Option<Map<String, Value>>, GraphClientError> {
        self.get_edge(id, true)
    }
    fn holder(&self, entry: &str) -> Result<Option<String>, GraphClientError> {
        let rows = self.resource_of(entry)?;
        Ok(rows.first().and_then(|row| text(row, "node_id")))
    }
    fn links(&self, id: &str) -> Result<Vec<Leads>, GraphClientError> {
        let types = DOCUMENT_RELATIONS.map(str::to_owned);
        let (node, most) = (walk::Subject::Node(id), *walk::NEIGHBOURS_LIMIT.end());
        let (mut out, mut after) = (Vec::new(), None::<String>);
        loop {
            let page =
                self.neighbours(node, walk::Direction::Out, &types, after.as_deref(), most)?;
            out.extend(page.rows.iter().filter_map(|row| {
                let edge = row.get("edge")?.as_object()?;
                let to = row.get("node")?.as_object()?;
                Some((text(edge, "id")?, text(edge, "type")?, text(to, "id")?))
            }));
            if page.after.is_none() || page.after == after {
                return Ok(out);
            }
            after = page.after;
        }
    }
}

fn is_active(image: &Map<String, Value>) -> bool {
    text(image, "lifecycle").as_deref() == Some("active")
}

/// The rule of the tie `op` makes; `None` when it makes none.
fn made_by(op: &ChangeOp) -> Option<Option<String>> {
    let ChangeOp::CreateEdge {
        id,
        from_id,
        to_id,
        properties,
        ..
    } = op
    else {
        return None;
    };
    let rule = properties.get(PREDICATE).and_then(Value::as_str);
    (*id == relation_id(from_id, to_id, rule)).then(|| rule.map(str::to_owned))
}

/// The nodes of outside things that `ops` make and tie to something.
pub(super) fn tied_stands(ops: &[ChangeOp]) -> BTreeSet<String> {
    let made = |id: &str| {
        ops.iter()
            .any(|op| matches!(op, ChangeOp::CreateNode { id: node, .. } if node == id))
    };
    ops.iter()
        .filter(|op| made_by(op).is_some())
        .filter_map(|op| match op {
            ChangeOp::CreateEdge { from_id, .. } if made(from_id) => Some(from_id.clone()),
            _ => None,
        })
        .collect()
}

/// One end of a relation: the node, and its lifecycle revision unless the same
/// change makes it.
type End = (String, Option<String>);

/// Whether one of `links` is of the kind `relation`, leads to `to` and says `properties`:
/// then the text that gave it gave this one too.
fn has(
    now: &dyn Now,
    links: &[Leads],
    (relation, to): (&str, &str),
    properties: &Map<String, Value>,
) -> Result<bool, GraphClientError> {
    for (id, kind, node) in links {
        if kind == relation && node == to {
            let edge = now.edge(id)?;
            if edge.is_some_and(|edge| object(edge.get("properties")) == *properties) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// What is left to do of `ops`, a change with a tie in it that the server answered
/// with a conflict, over what it has `now`: nodes and relations that are there
/// already are not made again, and the ties are joined to them. Empty: all of it is
/// there. `None`: it is no such change, or it holds an edit of something that was
/// changed elsewhere, which only its person can make again.
///
/// # Errors
/// The server could not be asked.
pub(crate) fn again(
    ops: &[ChangeOp],
    now: &dyn Now,
) -> Result<Option<Vec<ChangeOp>>, GraphClientError> {
    if !ops.iter().any(|op| made_by(op).is_some()) {
        return Ok(None);
    }
    // By the id this change gave each node: the node the server has for it.
    let mut there: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut made: BTreeSet<&str> = BTreeSet::new();
    for op in ops {
        let ChangeOp::CreateNode {
            id,
            kind,
            properties,
            ..
        } = op
        else {
            continue;
        };
        let image = Map::from_iter([
            ("kind".to_owned(), json!(kind)),
            ("properties".to_owned(), Value::Object(properties.clone())),
        ]);
        let found = match (now.node(id)?, file_ref::named(&image)) {
            (None, Some(target)) => match now.holder(&target.entry_id)? {
                Some(other) => now.node(&other)?,
                None => None,
            },
            (found, _) => found,
        };
        match found {
            Some(image) if image.get("merged_into_id").is_some_and(|v| !v.is_null()) => {
                return Ok(None)
            }
            Some(image) => drop(there.insert(id.clone(), image)),
            None => drop(made.insert(id)),
        }
    }

    let mut left: Vec<ChangeOp> = Vec::new();
    let mut woken: BTreeSet<String> = BTreeSet::new();
    // What each node that is there links to.
    let mut links: BTreeMap<String, Vec<Leads>> = BTreeMap::new();
    let wake =
        |left: &mut Vec<ChangeOp>, woken: &mut BTreeSet<String>, image: &Map<String, Value>| {
            let id = text(image, "id").unwrap_or_default();
            if !is_active(image) && woken.insert(id.clone()) {
                left.push(ChangeOp::UnarchiveNode {
                    id,
                    expected_revision: text(image, "revision").unwrap_or_default(),
                });
            }
        };
    for op in ops {
        match op {
            ChangeOp::CreateNode { id, .. } => match there.get(id) {
                Some(image) => wake(&mut left, &mut woken, image),
                None => left.push(op.clone()),
            },
            ChangeOp::UnarchiveNode { id, .. } => match now.node(id)? {
                Some(image) => wake(&mut left, &mut woken, &image),
                None => return Ok(None),
            },
            // What is there has its place, its tags and its words.
            ChangeOp::CreateEdge {
                to_id, edge_type, ..
            } if edge_type == CONTAINS && there.contains_key(to_id) => {}
            ChangeOp::AddTag { node_id, .. } if there.contains_key(node_id) => {}
            ChangeOp::AddTag { node_id, .. } if made.contains(node_id.as_str()) => {
                left.push(op.clone());
            }
            ChangeOp::CreateEdge {
                id,
                from_id,
                to_id,
                edge_type,
                properties,
                ..
            } => {
                let end = |id: &str| -> Result<Option<End>, GraphClientError> {
                    if made.contains(id) {
                        return Ok(Some((id.to_owned(), None)));
                    }
                    let image = match there.get(id) {
                        Some(image) => Some(image.clone()),
                        None => now.node(id)?,
                    };
                    Ok(image
                        .filter(|image| {
                            there.contains_key(id) || woken.contains(id) || is_active(image)
                        })
                        .and_then(|image| {
                            let at = text(&image, "lifecycle_revision")?;
                            Some((text(&image, "id")?, Some(at)))
                        }))
                };
                let (Some((from, from_at)), Some((to, to_at))) = (end(from_id)?, end(to_id)?)
                else {
                    return Ok(None);
                };
                let rule = made_by(op);
                // The node that is there was made of the same text.
                if rule.is_none()
                    && there.contains_key(from_id)
                    && DOCUMENT_RELATIONS.contains(&edge_type.as_str())
                {
                    // Of one that is archived by now nobody says what it links to:
                    // its person looks at it.
                    if there.get(from_id).is_some_and(|image| !is_active(image)) {
                        return Ok(None);
                    }
                    if !links.contains_key(&from) {
                        links.insert(from.clone(), now.links(&from)?);
                    }
                    if has(now, &links[&from], (edge_type, &to), properties)? {
                        continue;
                    }
                }
                // A person said so before the rule did, or took it away.
                if matches!(rule, Some(Some(_)))
                    && now.edge(&relation_id(&from, &to, None))?.is_some()
                {
                    continue;
                }
                let id = match &rule {
                    Some(rule) => relation_id(&from, &to, rule.as_deref()),
                    None => id.clone(),
                };
                match (now.edge(&id)?, rule, from_at, to_at) {
                    (None, _, from_at, to_at) => left.push(ChangeOp::CreateEdge {
                        id,
                        from_id: from,
                        to_id: to,
                        edge_type: edge_type.clone(),
                        properties: properties.clone(),
                        from_lifecycle_revision: from_at,
                        to_lifecycle_revision: to_at,
                    }),
                    // Taken away meanwhile, and a person ties the two now.
                    (Some(edge), Some(None), Some(from_at), Some(to_at)) if !is_active(&edge) => {
                        left.push(ChangeOp::UnarchiveEdge {
                            id,
                            expected_revision: text(&edge, "revision").unwrap_or_default(),
                            from_lifecycle_revision: from_at,
                            to_lifecycle_revision: to_at,
                        });
                    }
                    _ => {}
                }
            }
            _ => return Ok(None),
        }
    }
    // Nodes woken for a tie that is there already are nobody's wish.
    let ties = left.iter().any(|op| {
        !matches!(op, ChangeOp::UnarchiveNode { .. }) || ops.iter().any(|before| before == op)
    });
    if !ties {
        left.clear();
    }
    // The same again would be the same conflict.
    Ok((left != ops).then_some(left))
}

#[cfg(test)]
#[path = "ties_tests.rs"]
mod tests;
