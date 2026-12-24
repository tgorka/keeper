//! Adding entries to the map, hand-in ties and move re-holding.

use std::collections::BTreeSet;

use keeper_files_api::hand_in::HandIn;
use keeper_graph_api::GraphNoteSaidVm;
use serde_json::{json, Map, Value};

use super::{
    content_of, distrust, holds, in_the_inbox, link_op, made_folders, markdown, path_of, placed,
    plain_title, same_edge, way, Before, DocumentFacts, Entry, HIDDEN, INTEGRITY, MAX_EDIT,
    NOT_HERE_YET, SOURCES, TOO_DEEP, UNCHANGED, UNTRUSTED,
};
use crate::annotation::resource_node;
use crate::protocol::change::ChangeOp;
use crate::protocol::is_ulid;
use crate::protocol::okf::{admits_mark, TARGET, WRITTEN};
use crate::queue::Written;
use crate::ui::version_edits::Variant;
use crate::ui::{
    collection_node, connectable, current, editable, find, quoted, update, EdgeRow, Graph, NodeRow,
    Overlay, EXTRA, SENDING,
};

/// What a caller asks of [`add`].
pub(in crate::ui) struct Adding<'a> {
    pub entry: &'a str,
    pub text: Option<&'a str>,
    /// The collection it is meant for.
    pub target: Option<&'a str>,
    /// `text` was begun in keeper's own editor, and is all the file holds.
    pub written: bool,
    /// What the person said of the file, which goes before what `text` says.
    pub said: Option<&'a GraphNoteSaidVm>,
    /// The node of the file it was copied from: it is a variant (D-90).
    pub variant_of: Option<&'a str>,
}

/// What [`add`] came to.
pub(in crate::ui) struct Added {
    pub node: Option<String>,
    pub ops: Vec<ChangeOp>,
    pub summary: String,
    /// Set where the node carries the mark.
    pub written: Option<Written>,
}

/// Put the mark `keeper:written` on `node`, just made for file `entry`, where
/// every rule of D-59 allows it: the person at keeper's own window made it,
/// in a domain where the mark is theirs to set; the domain declares the name;
/// the file is a text; and its first and only bytes are the very ones the
/// editor wrote, so that no undo ever brings others back under the mark.
/// Whatever is not so, or not known, leaves the mark out.
fn marked(graph: &Graph<'_>, entry: &Entry, text: &str, node: &mut ChangeOp) -> Option<Written> {
    let sender = graph.person.as_ref()?;
    let media = keeper_files_api::names::media_type(&entry.name);
    let content = content_of(text);
    let ChangeOp::CreateNode {
        id,
        kind,
        properties,
        ..
    } = node
    else {
        return None;
    };
    if entry.dir
        || !matches!(media, "text/markdown" | "text/plain")
        || entry.content.as_deref() != Some(content.as_str())
        || entry.revision.as_deref() != Some("1")
        || !graph.declares(WRITTEN)
    {
        return None;
    }
    let mut with = properties.clone();
    with.insert(WRITTEN.to_owned(), json!(true));
    let image = json!({"id": id, "kind": kind, "lifecycle": "active", "properties": with});
    if !admits_mark(None, image.as_object()?, sender) {
        return None;
    }
    *properties = with;
    Some(Written {
        node_id: id.clone(),
        entry_id: entry.id.clone(),
        content_id: content,
    })
}

/// The `keeper:target` edge from the node `from`, made in this change unless
/// `lifecycle` names its revision, to the collection `target`.
pub(super) fn meant_for(
    graph: &Graph<'_>,
    overlay: &Overlay,
    (from, lifecycle): (&str, Option<String>),
    target: &str,
    mint: &mut dyn FnMut() -> String,
) -> Result<ChangeOp, String> {
    if !graph.declares(TARGET) {
        return Err("This drive does not know yet where an item is meant to go.".to_owned());
    }
    let place = current(graph, overlay, target)?;
    editable(&place)?;
    connectable(overlay, &place)?;
    if place.node.kind != "Collection" {
        return Err("Only a folder or another collection can be an item's place.".to_owned());
    }
    Ok(ChangeOp::CreateEdge {
        id: mint(),
        from_id: from.to_owned(),
        to_id: target.to_owned(),
        edge_type: TARGET.to_owned(),
        properties: Map::new(),
        from_lifecycle_revision: lifecycle,
        to_lifecycle_revision: Some(place.lifecycle_revision),
    })
}

/// What the person said of a file that does not say it itself, over what its
/// text gave `node`, in the import's own places: `keeper` in `okf:extra` holds
/// where the note came from.
fn as_said(said: &GraphNoteSaidVm, node: &mut ChangeOp) {
    let ChangeOp::CreateNode {
        title,
        description,
        properties,
        ..
    } = node
    else {
        return;
    };
    if let Some(text) = typed(&said.title) {
        text.clone_into(title);
    }
    if let Some(text) = typed(&said.description) {
        *description = Some(text.to_owned());
    }
    let keeper = origin(said);
    if keeper.is_empty() {
        return;
    }
    let extra = properties
        .entry(EXTRA)
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(Value::Object(held)) = extra
        .as_object_mut()
        .map(|extra| extra.entry("keeper").or_insert_with(|| json!({})))
    {
        held.extend(keeper);
    }
}

/// `text` where it says something.
fn typed(text: &Option<String>) -> Option<&str> {
    text.as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Where a note came from, as `keeper` in `okf:extra` holds it.
fn origin(said: &GraphNoteSaidVm) -> Map<String, Value> {
    let mut keeper = Map::new();
    if said.captured {
        keeper.insert("capture".to_owned(), json!(true));
    }
    for (key, value) in [
        ("from_template", &said.from_template),
        ("from_template_id", &said.from_template_id),
    ] {
        if let Some(value) = value {
            keeper.insert(key.to_owned(), json!(value));
        }
    }
    keeper
}

/// What the person `said` of a file whose node was made first, by the import or
/// from another device: told only where that node says no more than the file's
/// own name and text (`facts`) gave it. A title somebody set there stays.
fn said_since(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node_id: &str,
    (name, facts): (&str, Option<&DocumentFacts>),
    said: &GraphNoteSaidVm,
) -> Result<Vec<ChangeOp>, String> {
    let now = current(graph, overlay, node_id)?;
    if editable(&now).is_err() {
        return Ok(Vec::new());
    }
    let shown = overlay.waited(now.node.clone(), &mut BTreeSet::new());
    let untold = shown.title == plain_title(name, false)
        || facts.is_some_and(|facts| facts.title == shown.title);
    let bare = shown.description.is_none()
        || facts.is_some_and(|facts| facts.description == shown.description);
    let fields = crate::ui::notes::Fields {
        title: typed(&said.title).filter(|_| untold),
        description: typed(&said.description).filter(|_| bare),
        add: &said.tags,
        remove: &[],
    };
    let mut ops = match crate::ui::notes::set(graph, overlay, node_id, &fields) {
        Ok((ops, _)) => ops,
        Err(sentence) if sentence == UNCHANGED => Vec::new(),
        Err(sentence) => return Err(sentence),
    };
    let mut extra = match shown.properties.get(EXTRA) {
        Some(Value::Object(extra)) => extra.clone(),
        _ => Map::new(),
    };
    let from = origin(said);
    if !from.is_empty() && !extra.contains_key("keeper") {
        extra.insert("keeper".to_owned(), Value::Object(from));
        if !matches!(ops.first(), Some(ChangeOp::UpdateNode { .. })) {
            ops.insert(0, update(&now));
        }
        if let Some(ChangeOp::UpdateNode { set_properties, .. }) = ops.first_mut() {
            set_properties.insert(EXTRA.to_owned(), Value::Object(extra));
        }
    }
    Ok(ops)
}

/// Place an entry on the map: its node, a collection for each folder above
/// it that has none, their `contains` edges, what its text says, and where it
/// is meant to go.
pub(in crate::ui) fn add(
    graph: &Graph<'_>,
    overlay: &Overlay,
    asked: &Adding<'_>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Added, String> {
    if !is_ulid(asked.entry) {
        return Err("This item cannot have a node.".to_owned());
    }
    let lineage = graph.lineage(asked.entry)?;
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
        return Err(HIDDEN.to_owned());
    }
    let summary = format!("Add {}", quoted(&entry.name));
    let path = path_of(&lineage);
    let untrusted = graph.outside(&path);
    let facts = match (asked.text, graph.documents) {
        (Some(document), Some(read)) if !untrusted && !entry.dir && markdown(&entry.name) => {
            let rules = graph.document_rules(overlay, &root.id)?;
            Some(read(&path, document, &rules))
        }
        _ => None,
    };
    let variant = match asked.variant_of {
        Some(of) => Some(Variant::of(graph, overlay, of)?),
        None => None,
    };
    if let Some(node) = graph.bound(overlay, asked.entry)? {
        if node.active() {
            // The import was first. Its node stays as it is, unmarked, and is
            // told what the person said of the item and where it is meant to go.
            let from = (entry.name.as_str(), facts.as_ref());
            let mut ops = match asked.said {
                Some(said) => said_since(graph, overlay, &node.id, from, said)?,
                None => Vec::new(),
            };
            if let Some(target) = asked.target {
                let same = |edge: &EdgeRow| {
                    edge.from == node.id && edge.to == target && edge.relation == TARGET
                };
                let held = graph
                    .edge_between(&node.id, target, TARGET)
                    .map_err(|e| e.sentence())?;
                if !held && !overlay.created_edges().iter().any(same) {
                    let now = current(graph, overlay, &node.id)?;
                    let from = (node.id.as_str(), Some(now.lifecycle_revision));
                    ops.push(meant_for(graph, overlay, from, target, mint)?);
                }
            }
            if let Some(variant) = &variant {
                ops.extend(varied(graph, overlay, &node, variant, mint)?);
            }
            if ops.is_empty() {
                return Err(UNCHANGED.to_owned());
            }
            return Ok(Added {
                node: None,
                ops,
                summary,
                written: None,
            });
        }
        // Its file came back: the node, its tags and its edges with it.
        let now = current(graph, overlay, &node.id)?;
        return Ok(Added {
            node: None,
            ops: vec![ChangeOp::UnarchiveNode {
                id: node.id,
                expected_revision: now.revision,
            }],
            summary,
            written: None,
        });
    }

    // Up to the nearest folder the map already holds.
    let way = way(graph, overlay, folders)?;

    let mut ops = Vec::new();
    let holder = made_folders(graph, &lineage, &way, &mut ops, mint)?;
    let node_id = mint();
    let title = facts
        .as_ref()
        .map(|facts| facts.title.clone())
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| plain_title(&entry.name, entry.dir));
    let mut node = if entry.dir {
        collection_node(&node_id, graph.domain, &entry.id, &title)
    } else {
        resource_node(&node_id, graph.domain, &entry.id, &title)
    };
    distrust(graph, &mut node, &path);
    if let (ChangeOp::CreateNode { properties, .. }, true) =
        (&mut node, variant.as_ref().is_some_and(|it| it.untrusted))
    {
        properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
    }
    if let (
        ChangeOp::CreateNode {
            description,
            properties,
            ..
        },
        Some(facts),
    ) = (&mut node, &facts)
    {
        description.clone_from(&facts.description);
        properties.extend(facts.properties.clone());
        // What a text says of itself never vouches for it.
        properties.remove(WRITTEN);
    }
    if let Some(said) = asked.said {
        as_said(said, &mut node);
    }
    let written = asked
        .text
        .filter(|_| asked.written)
        .and_then(|text| marked(graph, entry, text, &mut node));
    ops.push(node);
    ops.push(holds(graph, holder, entry, &path, (&node_id, None), mint)?);
    if let Some(target) = asked.target {
        ops.push(meant_for(graph, overlay, (&node_id, None), target, mint)?);
    }
    ops.extend(variant.map(|variant| variant.tie((&node_id, None), mint)));
    let said = asked.said.into_iter().flat_map(|said| &said.tags);
    let mut tags: BTreeSet<String> = said.filter_map(|tag| crate::ui::normalise(tag)).collect();
    tags.extend(facts.iter().flat_map(|facts| facts.tags.clone()));
    for tag in tags {
        if ops.len() >= MAX_EDIT {
            break;
        }
        ops.push(ChangeOp::AddTag {
            node_id: node_id.clone(),
            tag,
            expected_revision: None,
        });
    }
    if let Some(facts) = &facts {
        let made = (node_id.as_str(), None);
        for link in &facts.links {
            if ops.len() >= MAX_EDIT {
                break;
            }
            let op = link_op(graph, overlay, &root.id, made, link, mint)?;
            ops.extend(op.filter(|op| !ops.iter().any(|made| same_edge(made, op))));
        }
    }
    Ok(Added {
        node: Some(node_id),
        ops,
        summary,
        written,
    })
}

/// What ties `node`, which stood before this edit, to its main file.
fn varied(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node: &NodeRow,
    variant: &Variant,
    mint: &mut dyn FnMut() -> String,
) -> Result<Vec<ChangeOp>, String> {
    if variant.is(&node.id) {
        return Err("A file is no variant of itself.".to_owned());
    }
    let now = current(graph, overlay, &node.id)?;
    let mut ops = Vec::new();
    if variant.untrusted && node.properties.get(INTEGRITY) != Some(&json!(UNTRUSTED)) {
        let mut op = update(&now);
        if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
            set_properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
        }
        ops.push(op);
    }
    if !variant.holds(graph, overlay, &node.id)? {
        ops.push(variant.tie((&node.id, Some(now.lifecycle_revision)), mint));
    }
    Ok(ops)
}

/// The node of a result an agent handed in, once its file is on the drive, tied
/// to the place it is meant for and to what it was made from (D-80). It says
/// nothing of its text and takes no mark, as an upload's. What is not there any
/// more by now is left out, and so is the place once the file left the inbox.
/// [`UNCHANGED`] only when the map holds all of it: while an edit that waits here
/// holds a part, it is [`SENDING`].
pub(in crate::ui) fn handed_in(
    graph: &Graph<'_>,
    overlay: &Overlay,
    asked: &HandIn,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Option<String>, Vec<ChangeOp>, String), String> {
    let usable = |id: &str| -> Result<Option<NodeRow>, String> {
        let node = find(graph, overlay, id).map_err(|e| e.sentence())?;
        Ok(node.filter(|node| {
            node.active() && node.merged_into.is_none() && !overlay.archiving(&node.id)
        }))
    };
    let lineage = match graph.lineage(&asked.entry_id) {
        // Its person moved it to where the map shows nothing: there is no node.
        Err(sentence) if sentence == TOO_DEEP => return Err(UNCHANGED.to_owned()),
        lineage => lineage?,
    };
    let here = in_the_inbox(&path_of(&lineage));
    let place = match &asked.place {
        Some(id) if here && graph.declares(TARGET) => {
            usable(id)?.filter(|node| node.kind == "Collection")
        }
        _ => None,
    };
    let adding = Adding {
        entry: &asked.entry_id,
        text: None,
        target: place.as_ref().map(|place| place.id.as_str()),
        written: false,
        said: None,
        variant_of: None,
    };
    let (made, mut ops, summary) = match add(graph, overlay, &adding, mint) {
        Ok(added) => (added.node, added.ops, added.summary),
        Err(sentence) if sentence == UNCHANGED => {
            (None, Vec::new(), "Tie what was handed in".to_owned())
        }
        Err(sentence) if sentence == HIDDEN => return Err(UNCHANGED.to_owned()),
        Err(sentence) => return Err(sentence),
    };
    let holds = |node: &str, to: &str, relation: &str| {
        graph
            .edge_between(node, to, relation)
            .map_err(|e| e.sentence())
    };
    let mut waits = false;
    let (node, lifecycle) = match &made {
        Some(id) => (id.clone(), None),
        None => {
            let bound = graph.bound(overlay, &asked.entry_id)?;
            let bound = bound.ok_or_else(|| crate::ui::NO_NODE.to_owned())?;
            waits |= bound.pending;
            if let (Some(place), true) = (&place, ops.is_empty()) {
                waits |= !holds(&bound.id, &place.id, TARGET)?;
            }
            let now = current(graph, overlay, &bound.id)?;
            (bound.id, Some(now.lifecycle_revision))
        }
    };
    let waiting = overlay.created_edges();
    for source in &asked.sources {
        let Some(source) = usable(source)?.filter(|source| source.id != node) else {
            continue;
        };
        let same =
            |edge: &EdgeRow| edge.from == node && edge.to == source.id && edge.relation == SOURCES;
        if holds(&node, &source.id, SOURCES)? {
            continue;
        }
        if waiting.iter().any(same) {
            waits = true;
            continue;
        }
        ops.push(ChangeOp::CreateEdge {
            id: mint(),
            from_id: node.clone(),
            to_id: source.id.clone(),
            edge_type: SOURCES.to_owned(),
            properties: Map::new(),
            from_lifecycle_revision: lifecycle.clone(),
            to_lifecycle_revision: Some(current(graph, overlay, &source.id)?.lifecycle_revision),
        });
    }
    if ops.is_empty() {
        return Err(if waits { SENDING } else { UNCHANGED }.to_owned());
    }
    Ok((made, ops, summary))
}

/// `node_id` held by the collection of the folder its entry lies in now, and
/// by no other folder's: what a move on the drive changes of the map.
pub(in crate::ui) fn hold(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node_id: &str,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Vec<ChangeOp>, String), String> {
    let now = current(graph, overlay, node_id)?;
    editable(&now)?;
    connectable(overlay, &now)?;
    if now.node.pending {
        return Err("This node is not on the server yet: wait for it to sync.".to_owned());
    }
    let entries = graph.entries_of(node_id).map_err(|e| e.sentence())?;
    let [entry] = entries.as_slice() else {
        return Err("This node stands for no single file or folder.".to_owned());
    };
    let lineage = graph.lineage(entry)?;
    let [item, folders @ ..] = lineage.as_slice() else {
        return Err(NOT_HERE_YET.to_owned());
    };
    if folders.is_empty() || lineage.iter().any(|e| !e.live) {
        return Err("This item is no longer on the drive.".to_owned());
    }
    let place = (item, folders, lineage.as_slice());
    let ops = placed(graph, overlay, &now, place, Before::Left, mint)?;
    if ops.is_empty() {
        return Err(UNCHANGED.to_owned());
    }
    Ok((ops, format!("Move {}", quoted(&now.node.title))))
}
