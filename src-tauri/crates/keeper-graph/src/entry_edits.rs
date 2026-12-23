//! The edits that keep the graph beside a drive's own files (the journey's
//! file actions): an entry put on a drive placed on the map, a document's
//! metadata after it was saved, and what a deleted folder leaves taken off.
//!
//! The rules are the OKF import's (keeper-hq `docs/okf-graph.md`), so its
//! next run finds the graph already as it would write it:
//!
//! - an entry has one node, a file's `Resource` or a folder's `Collection`,
//!   held where the drive's path puts it by one `contains` edge keyed by the
//!   number rule;
//! - a document's title, description, tags, `okf:` properties and links come
//!   from its text, and a field is rewritten only where the node still holds
//!   what the file said before: a person's own value stays;
//! - an entry in one of the drive's outside-content zones says nothing of
//!   itself: its node carries `okf:integrity: untrusted` and the name the
//!   person gave it.
//!
//! The manifest is read from the same replica (`files_entries`), never from
//! the caller.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use keeper_files_api::drive_file::{is_untrusted, DEFAULT_UNTRUSTED};
use serde_json::{json, Map, Value};

use super::{
    collection_node, connectable, current, editable, quoted, text, update, EdgeRow, Graph, NodeRow,
    Overlay, CONTAINS, EXTRA, PROFILE_NODES,
};
use crate::annotation::resource_node;
use crate::protocol::change::ChangeOp;
use crate::protocol::okf::{later_key, title as okf_title, Member, SUPERSEDED_BY};
use crate::protocol::{file_ref, is_ulid, locator};

/// What a document says of itself, as the OKF reader finds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentFacts {
    /// Never empty: the frontmatter's, the first heading's or the file's stem.
    pub title: String,
    pub description: Option<String>,
    /// Canonical tag texts.
    pub tags: BTreeSet<String>,
    /// The profile's `okf:` properties, unknown keys under `okf:extra`.
    pub properties: Map<String, Value>,
    /// Links to other files of the drive, in written order.
    pub links: Vec<DocumentLink>,
}

/// One link of a document to a drive-relative path.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentLink {
    /// One of [`DOCUMENT_RELATIONS`].
    pub relation: &'static str,
    pub path: String,
    /// The path tried where `path` names no file: a path field of a drive
    /// before OKF 0.3 may start at the drive's root.
    pub from_root: Option<String>,
    /// The edge's own properties (`okf:predicate`, `okf:source_title`, …).
    pub properties: Map<String, Value>,
}

/// The relations a document's own text gives.
const DOCUMENT_RELATIONS: [&str; 3] = ["okf:links_to", "sources", SUPERSEDED_BY];

/// What a document is read against.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentRules {
    /// The OKF version its drive declares, as the drive's collection holds it.
    pub okf_version: Option<String>,
    /// The names of the profile applied to the domain. The server refuses a
    /// change that uses another, so a reader leaves such a key where it was.
    pub names: BTreeSet<String>,
}

/// Reads a document: `(drive-relative path, text, what it is read against)`.
pub type DocumentReader = fn(&str, &str, &DocumentRules) -> DocumentFacts;

/// Said of an edit that would change nothing: the graph is right already.
pub const UNCHANGED: &str = "The map already says what this file says.";

const NOT_HERE_YET: &str =
    "This item is not in this device's copy of the drive yet: try again in a moment.";
/// The longest chain of folders walked: two operations each, inside
/// [`MAX_EDIT`].
const MAX_DEPTH: usize = 50;
/// The most members one collection is read for when its tree is archived.
const MAX_MEMBERS: usize = 10_000;
/// The most operations one of these edits is, inside the protocol's bound (a
/// change's event holds a row for the change itself too).
const MAX_EDIT: usize = 120;
const INTEGRITY: &str = "okf:integrity";
const UNTRUSTED: &str = "untrusted";
const PROFILE_VERSION: &str = "okf:profile_version";
const DRIVE_OKF_VERSION: &str = "okf:drive_okf_version";
const ORDER_KEY: &str = "order_key";

/// One row of the drive's manifest.
struct Entry {
    id: String,
    parent: Option<String>,
    name: String,
    dir: bool,
    live: bool,
}

/// An edge a document gave, with its properties.
type LinkEdge = (EdgeRow, Map<String, Value>);

impl Graph<'_> {
    fn entry(&self, id: &str) -> Result<Option<Entry>, String> {
        Ok(self
            .query(
                "SELECT id, parent_id, name, kind, lifecycle FROM files_entries \
                 WHERE domain = ?1 AND id = ?2",
                &[json!(self.domain), json!(id)],
            )
            .map_err(|e| e.sentence())?
            .first()
            .and_then(|row| {
                let id = text(row, "id")?;
                Some(Entry {
                    parent: text(row, "parent_id").filter(|parent| *parent != id),
                    name: text(row, "name").unwrap_or_default(),
                    dir: text(row, "kind")? == "dir",
                    live: text(row, "lifecycle")? == "live",
                    id,
                })
            }))
    }

    /// Whether the manifest's row of entry `id` is on this device.
    pub(crate) fn has_entry(&self, id: &str) -> bool {
        matches!(self.entry(id), Ok(Some(_)))
    }

    /// Whether the entry collection `node` stands for is live in this
    /// device's copy of the drive.
    pub(crate) fn folder_is_live(&self, node: &str) -> bool {
        self.entries_of(node).is_ok_and(|entries| {
            entries
                .iter()
                .any(|entry| matches!(self.entry(entry), Ok(Some(entry)) if entry.live))
        })
    }

    /// `id` and the folders above it, the drive's root last.
    fn lineage(&self, id: &str) -> Result<Vec<Entry>, String> {
        let mut out = Vec::new();
        let mut at = Some(id.to_owned());
        while let Some(id) = at.take() {
            if out.len() >= MAX_DEPTH {
                return Err("This item lies too deep on the drive to place on the map.".to_owned());
            }
            let Some(entry) = self.entry(&id)? else {
                return Err(NOT_HERE_YET.to_owned());
            };
            at = entry.parent.clone();
            out.push(entry);
        }
        Ok(out)
    }

    /// The live entry at drive-relative `path` under the root `root`.
    fn entry_at(&self, root: &str, path: &str) -> Result<Option<String>, String> {
        let mut at = root.to_owned();
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let found = self
                .query(
                    "SELECT id FROM files_entries WHERE parent_id = ?1 AND name = ?2 \
                     AND domain = ?3 AND lifecycle = 'live' AND id <> ?1 LIMIT 1",
                    &[json!(at), json!(name), json!(self.domain)],
                )
                .map_err(|e| e.sentence())?;
            match found.first().and_then(|row| text(row, "id")) {
                Some(id) => at = id,
                None => return Ok(None),
            }
        }
        Ok(Some(at))
    }

    /// The node standing for `entry`: the accepted one, else the one an edit
    /// waiting to sync creates for it (a file made in a folder made offline).
    fn bound(&self, overlay: &Overlay, entry: &str) -> Result<Option<NodeRow>, String> {
        if let Some(id) = self.node_of_entry(entry).map_err(|e| e.sentence())? {
            return self.node(&id).map_err(|e| e.sentence());
        }
        let names = Value::String(file_ref::text(self.domain, entry));
        Ok(overlay.created_nodes().into_iter().find(|node| {
            let held = &node.properties;
            held.get(file_ref::DIRECTORY) == Some(&names)
                || held.get(locator::MEMBER).and_then(|l| l.get("locator")) == Some(&names)
        }))
    }

    /// The order keys on `collection`'s active members.
    fn order_keys(&self, collection: &str) -> Result<Vec<String>, String> {
        Ok(self
            .query(
                "SELECT properties FROM kg_edges WHERE graph = ?1 AND from_id = ?2 \
                 AND type = 'contains' AND lifecycle = 'active'",
                &[json!(self.domain), json!(collection)],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(|row| {
                super::object(row.get("properties"))
                    .get(ORDER_KEY)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect())
    }

    /// What the documents of the drive whose top folder is entry `root` are
    /// read against.
    fn document_rules(&self, overlay: &Overlay, root: &str) -> Result<DocumentRules, String> {
        let drive = self.bound(overlay, root)?;
        let okf_version = drive
            .as_ref()
            .and_then(|drive| drive.properties.get(DRIVE_OKF_VERSION)?.as_str())
            .map(str::to_owned);
        let names = self
            .query(
                "SELECT properties FROM kg_nodes WHERE graph = ?1 AND kind = 'Collection' \
                 AND lifecycle = 'active' AND json_type(properties, ?2) = 'object' LIMIT 1",
                &[json!(self.domain), json!(format!("$.\"{PROFILE_NODES}\""))],
            )
            .map_err(|e| e.sentence())?
            .first()
            .and_then(|row| {
                let properties = super::object(row.get("properties"));
                let nodes = properties.get(PROFILE_NODES)?.as_object()?;
                Some(nodes.keys().cloned().collect())
            })
            .unwrap_or_default();
        Ok(DocumentRules { okf_version, names })
    }

    /// `from`'s active edges of [`DOCUMENT_RELATIONS`], with their
    /// properties.
    fn document_links(&self, from: &str) -> Result<Vec<LinkEdge>, String> {
        Ok(self
            .query(
                "SELECT id, from_id, to_id, type, lifecycle, revision, properties FROM kg_edges \
                 WHERE graph = ?1 AND from_id = ?2 AND lifecycle = 'active' \
                 AND type IN (?3, ?4, ?5)",
                &[
                    json!(self.domain),
                    json!(from),
                    json!(DOCUMENT_RELATIONS[0]),
                    json!(DOCUMENT_RELATIONS[1]),
                    json!(DOCUMENT_RELATIONS[2]),
                ],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(|row| Some((EdgeRow::of(row)?, super::object(row.get("properties")))))
            .collect())
    }

    /// The collections `node` is an active member of.
    fn holders(&self, node: &str) -> Result<BTreeSet<String>, String> {
        Ok(self
            .query(
                "SELECT e.from_id AS holder FROM kg_edges e \
                 JOIN kg_nodes n ON n.id = e.from_id AND n.graph = e.graph \
                 WHERE e.graph = ?1 AND e.to_id = ?2 AND e.type = 'contains' \
                 AND e.lifecycle = 'active' AND n.lifecycle = 'active'",
                &[json!(self.domain), json!(node)],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(|row| text(row, "holder"))
            .collect())
    }

    /// `node`'s active members, active themselves.
    fn members(&self, node: &str) -> Result<Vec<String>, String> {
        Ok(self
            .query(
                "SELECT e.to_id AS member FROM kg_edges e \
                 JOIN kg_nodes n ON n.id = e.to_id AND n.graph = e.graph \
                 WHERE e.graph = ?1 AND e.from_id = ?2 AND e.type = 'contains' \
                 AND e.lifecycle = 'active' AND n.lifecycle = 'active' \
                 ORDER BY e.to_id LIMIT ?3",
                &[json!(self.domain), json!(node), json!(MAX_MEMBERS)],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(|row| text(row, "member"))
            .collect())
    }
}

/// The drive-relative path of a lineage's first entry.
fn path_of(lineage: &[Entry]) -> String {
    let mut names: Vec<&str> = lineage
        .iter()
        .take(lineage.len().saturating_sub(1))
        .map(|entry| entry.name.as_str())
        .collect();
    names.reverse();
    names.join("/")
}

/// Whether `path` lies in an outside-content zone every drive has. A drive's
/// own list only adds zones; the import marks what lies in those.
fn outside(path: &str) -> bool {
    let globs: Vec<String> = DEFAULT_UNTRUSTED
        .iter()
        .map(|glob| (*glob).to_owned())
        .collect();
    is_untrusted(&globs, path)
}

fn markdown(name: &str) -> bool {
    name.len() > 3 && name.to_ascii_lowercase().ends_with(".md")
}

/// The title of an entry whose text says none: a folder's by the number
/// rule, a document's stem, any other file's name.
fn plain_title(name: &str, dir: bool) -> String {
    let title = if dir {
        okf_title(name, Member::Folder, None)
    } else if markdown(name) {
        &name[..name.len() - 3]
    } else {
        name
    };
    if title.trim().is_empty() { name } else { title }.to_owned()
}

/// Place `entry_id` on the map: its node, a collection for each folder above
/// it that has none, their `contains` edges, and what its text says.
pub(super) fn add(
    graph: &Graph<'_>,
    overlay: &Overlay,
    entry_id: &str,
    document: Option<&str>,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Option<String>, Vec<ChangeOp>, String), String> {
    if !is_ulid(entry_id) {
        return Err("This item cannot have a node.".to_owned());
    }
    let lineage = graph.lineage(entry_id)?;
    let [entry, folders @ ..] = lineage.as_slice() else {
        return Err(NOT_HERE_YET.to_owned());
    };
    let (Some(root), false) = (lineage.last(), folders.is_empty()) else {
        return Err("A drive's own top folder is placed by its import.".to_owned());
    };
    if lineage.iter().any(|e| !e.live) {
        return Err("This item is no longer on the drive.".to_owned());
    }
    if lineage[..lineage.len() - 1]
        .iter()
        .any(|e| e.name.starts_with('.'))
    {
        return Err("It is on the drive; hidden items are not shown on the map.".to_owned());
    }
    let summary = format!("Add {}", quoted(&entry.name));
    if let Some(node) = graph.bound(overlay, entry_id)? {
        if node.active() {
            return Err(UNCHANGED.to_owned());
        }
        // Its file came back: the node, its tags and its edges with it.
        let now = current(graph, overlay, &node.id)?;
        return Ok((
            None,
            vec![ChangeOp::UnarchiveNode {
                id: node.id,
                expected_revision: now.revision,
            }],
            summary,
        ));
    }

    // Up to the nearest folder the map already holds.
    let mut missing = vec![entry];
    let mut holder = None;
    for folder in folders {
        // The drive's own collection is its import's to make, never a file's.
        match graph.bound(overlay, &folder.id)?.filter(NodeRow::active) {
            Some(node) => {
                holder = Some(node.id);
                break;
            }
            None => missing.push(folder),
        }
    }
    let holder =
        holder.ok_or_else(|| "The drive's import has not placed it on the map yet.".to_owned())?;
    let held = current(graph, overlay, &holder)?;
    editable(&held)?;
    connectable(overlay, &held)?;

    let path = path_of(&lineage);
    let untrusted = outside(&path);
    let facts = match (document, graph.documents) {
        (Some(document), Some(read)) if !untrusted && !entry.dir && markdown(&entry.name) => {
            let rules = graph.document_rules(overlay, &root.id)?;
            Some(read(&path, document, &rules))
        }
        _ => None,
    };

    let mut ops = Vec::new();
    let mut parent = (holder, Some(held.lifecycle_revision));
    let mut node_id = String::new();
    // The folders first, from the top: a change creates a node before the
    // edges that name it.
    for item in missing.iter().rev() {
        let id = mint();
        let place = path_of(&lineage[lineage.iter().position(|e| e.id == item.id).unwrap_or(0)..]);
        let itself = item.id == entry.id;
        let title = facts
            .as_ref()
            .filter(|_| itself)
            .map(|facts| facts.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| plain_title(&item.name, item.dir));
        let mut node = if item.dir {
            collection_node(&id, graph.domain, &item.id, &title)
        } else {
            resource_node(&id, graph.domain, &item.id, &title)
        };
        let outside = outside(&place);
        if let ChangeOp::CreateNode {
            description,
            properties,
            ..
        } = &mut node
        {
            if outside {
                properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
            }
            if let Some(facts) = facts.as_ref().filter(|_| itself) {
                description.clone_from(&facts.description);
                properties.extend(facts.properties.clone());
            }
        }
        ops.push(node);
        let siblings = match &parent.1 {
            Some(_) => graph.order_keys(&parent.0)?,
            None => Vec::new(),
        };
        let siblings: Vec<&str> = siblings.iter().map(String::as_str).collect();
        let mut properties = Map::new();
        if !outside {
            if let Some(key) = later_key(&item.name, &siblings) {
                properties.insert(ORDER_KEY.to_owned(), json!(key));
            }
        }
        ops.push(ChangeOp::CreateEdge {
            id: mint(),
            from_id: parent.0,
            to_id: id.clone(),
            edge_type: CONTAINS.to_owned(),
            properties,
            from_lifecycle_revision: parent.1,
            to_lifecycle_revision: None,
        });
        node_id.clone_from(&id);
        parent = (id, None);
    }
    if let Some(facts) = &facts {
        for tag in &facts.tags {
            if ops.len() >= MAX_EDIT {
                break;
            }
            ops.push(ChangeOp::AddTag {
                node_id: node_id.clone(),
                tag: tag.clone(),
                expected_revision: None,
            });
        }
        let made = (node_id.as_str(), None);
        for link in &facts.links {
            if ops.len() >= MAX_EDIT {
                break;
            }
            let op = link_op(graph, overlay, &root.id, made, link, mint)?;
            ops.extend(op.filter(|op| !ops.iter().any(|made| same_edge(made, op))));
        }
    }
    Ok((Some(node_id), ops, summary))
}

/// The edge `link` gives from node `from`, or none where its path names no
/// file the map holds (the import lists those; a later one connects them).
fn link_op(
    graph: &Graph<'_>,
    overlay: &Overlay,
    root: &str,
    (from, lifecycle): (&str, Option<&str>),
    link: &DocumentLink,
    mint: &mut dyn FnMut() -> String,
) -> Result<Option<ChangeOp>, String> {
    let Some(target) = target_of(graph, overlay, root, link)? else {
        return Ok(None);
    };
    if target == from || overlay.archiving(&target) {
        return Ok(None);
    }
    let to = current(graph, overlay, &target)?;
    Ok(Some(ChangeOp::CreateEdge {
        id: mint(),
        from_id: from.to_owned(),
        to_id: target,
        edge_type: link.relation.to_owned(),
        properties: link.properties.clone(),
        from_lifecycle_revision: lifecycle.map(str::to_owned),
        to_lifecycle_revision: Some(to.lifecycle_revision),
    }))
}

/// Whether two operations make one edge twice: two paths of a document may
/// lead to one file.
fn same_edge(one: &ChangeOp, other: &ChangeOp) -> bool {
    let of = |op: &ChangeOp| match op {
        ChangeOp::CreateEdge {
            to_id,
            edge_type,
            properties,
            ..
        } => Some((to_id.clone(), edge_type.clone(), properties.clone())),
        _ => None,
    };
    of(one).is_some_and(|one| Some(one) == of(other))
}

/// The active node of the file `link` leads to; only a page replaces a page.
fn target_of(
    graph: &Graph<'_>,
    overlay: &Overlay,
    root: &str,
    link: &DocumentLink,
) -> Result<Option<String>, String> {
    let mut entry = graph.entry_at(root, &link.path)?;
    if let (None, Some(path)) = (&entry, &link.from_root) {
        entry = graph.entry_at(root, path)?;
    }
    let Some(entry) = entry else {
        return Ok(None);
    };
    Ok(graph
        .bound(overlay, &entry)?
        .filter(|node| node.active() && (link.relation != SUPERSEDED_BY || node.kind == "Resource"))
        .map(|node| node.id))
}

/// What `after` changes of what `before` said, on a node holding `held`: the
/// value to set, or its removal. A value the file never gave is a person's
/// and stays.
fn moved<'v>(
    before: Option<&'v Value>,
    after: Option<&'v Value>,
    held: Option<&Value>,
) -> Option<Option<&'v Value>> {
    (before != after && held == before && held != after).then_some(after)
}

/// The document `node_id` stands for, saved: what its text now says of it.
pub(super) fn sync(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node_id: &str,
    before: &str,
    after: &str,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Vec<ChangeOp>, String), String> {
    let mut now = current(graph, overlay, node_id)?;
    editable(&now)?;
    let mut tags: BTreeSet<String> = graph
        .tags_of(node_id)
        .map_err(|e| e.sentence())?
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    now.node = overlay.waited(now.node, &mut tags);
    let entries = graph.entries_of(node_id).map_err(|e| e.sentence())?;
    let ([entry], Some(read)) = (entries.as_slice(), graph.documents) else {
        return Err(UNCHANGED.to_owned());
    };
    let lineage = graph.lineage(entry)?;
    let (Some(file), Some(root)) = (lineage.first(), lineage.last()) else {
        return Err(NOT_HERE_YET.to_owned());
    };
    let path = path_of(&lineage);
    let held = &now.node.properties;
    if !markdown(&file.name) || outside(&path) || held.get(INTEGRITY) == Some(&json!(UNTRUSTED)) {
        return Err(UNCHANGED.to_owned());
    }
    let rules = graph.document_rules(overlay, &root.id)?;
    let (was, is) = (read(&path, before, &rules), read(&path, after, &rules));

    let mut op = update(&now);
    let mut changed = false;
    if let ChangeOp::UpdateNode {
        set,
        set_properties,
        remove_properties,
        ..
    } = &mut op
    {
        if was.title != is.title && now.node.title == was.title && !is.title.trim().is_empty() {
            set.title = Some(is.title.clone());
            changed = true;
        }
        let generated = now.node.description_source_id.is_some();
        if was.description != is.description
            && (now.node.description == was.description || (generated && is.description.is_some()))
            && now.node.description != is.description
        {
            set.description = Some(is.description.clone());
            changed = true;
        }
        let keys: BTreeSet<&String> = was.properties.keys().chain(is.properties.keys()).collect();
        for key in keys {
            let (old, new) = (was.properties.get(key), is.properties.get(key));
            if key == EXTRA {
                if let Some(extra) = extra(old, new, held.get(key)) {
                    // Nothing of the file's nor a person's left: no key at all.
                    if extra.is_empty() {
                        remove_properties.push(key.clone());
                    } else {
                        set_properties.insert(key.clone(), Value::Object(extra));
                    }
                    changed = true;
                }
                continue;
            }
            match moved(old, new, held.get(key)) {
                Some(Some(value)) => {
                    set_properties.insert(key.clone(), value.clone());
                    changed = true;
                }
                Some(None) => {
                    remove_properties.push(key.clone());
                    changed = true;
                }
                None => {}
            }
        }
    }
    let mut ops = Vec::new();
    if changed {
        ops.push(op);
    }
    let revision = Some(now.revision.clone());
    for tag in is.tags.difference(&was.tags).filter(|t| !tags.contains(*t)) {
        if ops.len() >= MAX_EDIT {
            break;
        }
        ops.push(ChangeOp::AddTag {
            node_id: node_id.to_owned(),
            tag: tag.clone(),
            expected_revision: revision.clone(),
        });
    }
    for tag in was.tags.difference(&is.tags).filter(|t| tags.contains(*t)) {
        if ops.len() >= MAX_EDIT {
            break;
        }
        ops.push(ChangeOp::RemoveTag {
            node_id: node_id.to_owned(),
            tag: tag.clone(),
            expected_revision: revision.clone(),
        });
    }

    let leaving = overlay.archived_edges();
    let mut edges = graph.document_links(node_id)?;
    edges.retain(|(edge, _)| !leaving.contains(edge.id.as_str()));
    let joining = overlay.created_edges();
    let same = |edge: &LinkEdge, to: &str, link: &DocumentLink| {
        edge.0.to == to && edge.0.relation == link.relation && edge.1 == link.properties
    };
    for link in is.links.iter().filter(|link| !was.links.contains(link)) {
        if ops.len() >= MAX_EDIT {
            break;
        }
        let Some(to) = target_of(graph, overlay, &root.id, link)? else {
            continue;
        };
        let waits = joining
            .iter()
            .any(|edge| edge.from == node_id && edge.to == to && edge.relation == link.relation);
        if waits || edges.iter().any(|edge| same(edge, &to, link)) {
            continue;
        }
        let from = (node_id, Some(now.lifecycle_revision.as_str()));
        let op = link_op(graph, overlay, &root.id, from, link, mint)?;
        ops.extend(op.filter(|op| !ops.iter().any(|made| same_edge(made, op))));
    }
    for link in was.links.iter().filter(|link| !is.links.contains(link)) {
        let Some(to) = target_of(graph, overlay, &root.id, link)? else {
            continue;
        };
        // Another path of the file's may still lead there.
        let mut kept = false;
        for other in &is.links {
            kept |= other.relation == link.relation
                && other.properties == link.properties
                && target_of(graph, overlay, &root.id, other)?.as_ref() == Some(&to);
        }
        if kept {
            continue;
        }
        for (edge, _) in edges.iter().filter(|edge| same(edge, &to, link)) {
            if ops.len() >= MAX_EDIT {
                break;
            }
            let gone =
                |op: &ChangeOp| matches!(op, ChangeOp::ArchiveEdge { id, .. } if *id == edge.id);
            if ops.iter().any(gone) {
                continue;
            }
            let end = current(graph, overlay, &to)?;
            ops.push(ChangeOp::ArchiveEdge {
                id: edge.id.clone(),
                expected_revision: edge.revision.clone(),
                from_lifecycle_revision: now.lifecycle_revision.clone(),
                to_lifecycle_revision: end.lifecycle_revision,
            });
        }
    }
    if ops.is_empty() {
        return Err(UNCHANGED.to_owned());
    }
    Ok((ops, "Update from the file".to_owned()))
}

/// `okf:extra` with the document's own keys as the file now has them; the
/// view a person chose for the node (`keeper.view`) and every key the file
/// never gave stay. `None`: nothing to write.
fn extra(
    was: Option<&Value>,
    is: Option<&Value>,
    held: Option<&Value>,
) -> Option<Map<String, Value>> {
    let empty = Map::new();
    let of = |value: Option<&Value>| match value {
        Some(Value::Object(map)) => Some(map.clone()),
        None => Some(empty.clone()),
        Some(_) => None,
    };
    let (was, is, held) = (of(was)?, of(is)?, of(held)?);
    let mut out = held.clone();
    let keys: BTreeSet<&String> = was.keys().chain(is.keys()).collect();
    for key in keys {
        match moved(was.get(key), is.get(key), held.get(key)) {
            Some(Some(value)) => {
                out.insert(key.clone(), value.clone());
            }
            Some(None) => {
                out.remove(key);
            }
            None => {}
        }
    }
    (out != held).then_some(out)
}

/// Take `node_id` and what only it holds off the map, at most one change's
/// worth at a time: the deepest first and `node_id` last, so a caller plans
/// again until the change archives `node_id` itself.
pub(super) fn archive_tree(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node_id: &str,
) -> Result<(Vec<ChangeOp>, String), String> {
    let top = current(graph, overlay, node_id)?;
    if top.node.pending {
        return Err("This node is not on the server yet: wait for it to sync.".to_owned());
    }
    if top.node.properties.contains_key(PROFILE_VERSION) {
        return Err("The domain's own collection cannot be taken off the map.".to_owned());
    }
    if !top.node.active() || overlay.archiving(node_id) {
        return Err("This node is already archived.".to_owned());
    }
    // The folder deleted, when the node stands for one: a member whose file
    // is live outside it was moved, and stays.
    let folder = graph
        .entries_of(node_id)
        .map_err(|e| e.sentence())?
        .into_iter()
        .next();
    let mut order = vec![node_id.to_owned()];
    let mut taken = BTreeSet::from([node_id.to_owned()]);
    let mut waiting: VecDeque<String> = VecDeque::from([node_id.to_owned()]);
    // A member another collection holds may be met before that collection:
    // kept aside and asked again once more of the tree is known.
    let mut aside: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    while let Some(at) = waiting.pop_front() {
        for member in graph.members(&at)? {
            if taken.contains(&member) || aside.contains_key(&member) {
                continue;
            }
            if elsewhere(graph, folder.as_deref(), &member)? {
                continue;
            }
            let holders = graph.holders(&member)?;
            if holders.is_subset(&taken) {
                taken.insert(member.clone());
                order.push(member.clone());
                waiting.push_back(member);
            } else {
                aside.insert(member, holders);
            }
        }
        if waiting.is_empty() {
            let free: Vec<String> = aside
                .iter()
                .filter(|(_, holders)| holders.is_subset(&taken))
                .map(|(member, _)| member.clone())
                .collect();
            for member in free {
                aside.remove(&member);
                taken.insert(member.clone());
                order.push(member.clone());
                waiting.push_back(member);
            }
        }
    }
    let summary = format!("Take {} off the map", quoted(&top.node.title));
    if graph.freeing {
        let ops = freed(graph, overlay, &order)?;
        return if ops.is_empty() {
            Err(UNCHANGED.to_owned())
        } else {
            Ok((ops, summary))
        };
    }
    let ops = order
        .iter()
        .rev()
        .filter(|id| !overlay.archiving(id))
        .take(MAX_EDIT)
        .map(|id| {
            Ok(ChangeOp::ArchiveNode {
                id: id.clone(),
                expected_revision: current(graph, overlay, id)?.revision,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((ops, format!("Take {} off the map", quoted(&top.node.title))))
}

/// The collections of `nodes` standing for a folder no longer on the drive, let
/// go of it: a server older than keeper-hq's `archive a deleted folder's
/// collection` takes no other write of such a node, its archive included, and
/// one change moves a node once. The caller asks for it only once such a
/// server refused the archive.
fn freed(graph: &Graph<'_>, overlay: &Overlay, nodes: &[String]) -> Result<Vec<ChangeOp>, String> {
    let mut out = Vec::new();
    for id in nodes {
        if out.len() == MAX_EDIT {
            break;
        }
        let now = current(graph, overlay, id)?;
        let entries = graph.entries_of(id).map_err(|e| e.sentence())?;
        let gone = match entries.first() {
            Some(entry) => graph.entry(entry)?.is_none_or(|entry| !entry.live),
            None => false,
        };
        if !gone || !now.node.properties.contains_key(file_ref::DIRECTORY) {
            continue;
        }
        let mut op = update(&now);
        if let ChangeOp::UpdateNode {
            remove_properties, ..
        } = &mut op
        {
            remove_properties.push(file_ref::DIRECTORY.to_owned());
        }
        out.push(op);
    }
    Ok(out)
}

/// Whether `node`'s file is live outside `folder` (a move changes no
/// membership, so a node may stay where its file no longer is). With no
/// `folder` — the collection let go of the one deleted, and what was in it
/// went with it — a live file is always one that was moved out before.
fn elsewhere(graph: &Graph<'_>, folder: Option<&str>, node: &str) -> Result<bool, String> {
    for entry in graph.entries_of(node).map_err(|e| e.sentence())? {
        let Ok(lineage) = graph.lineage(&entry) else {
            continue;
        };
        let live = lineage.first().is_some_and(|entry| entry.live);
        if live
            && !lineage
                .iter()
                .any(|entry| Some(entry.id.as_str()) == folder)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "entry_edits_tests.rs"]
mod tests;
