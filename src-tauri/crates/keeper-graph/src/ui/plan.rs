//! Planning, folding, keeping and describing person edits over local state.

use std::future::Future;

use keeper_graph_api::{
    GraphEditResultVm, GraphEditVm, GraphFiledVm, GraphRiverPriority, GraphStoneMode,
    GraphTargetVm, GraphValueInput, GraphVersionEditVm,
};
use keeper_ports::LinkState;
use keeper_runtime_api::Reply;
use serde_json::{json, Map, Value};

use super::views::parent_refused;
use super::{
    entry_edits, find, kept_key, latest, moves, notes, parent_locked, quoted, rules, source_edits,
    ties, topic_edits, version_edits, waiting, Graph, Moves, NodeRow, Overlay, Pending,
    ACCOUNT_CHANGED, BESIDE, CONTAINS, EXTRA, MARK_REFUSED, NO_NODE, REFUSED_DEVICE, SENDING,
    TAKEN_BACK,
};
use crate::annotation::resource_node;
use crate::protocol::change::{Change, ChangeOp, NodeFields};
use crate::protocol::file_ref::{self, EntryKind};
use crate::protocol::okf::{PRIORITY, WRITTEN};
use crate::protocol::tag::normalise;
use crate::protocol::value::property_key;
use crate::protocol::vocabulary::{stored_edge_type, stored_node_kind};
use crate::protocol::{is_ulid, Refusal};
use crate::queue::{State, Written};

pub(super) fn relation_ok(relation: &str) -> Result<(), String> {
    if relation == "HAS_TAG" {
        return Err("A tag is added as a tag, not as a connection.".to_owned());
    }
    if relation == "sources" {
        return Err("Sources are written with a model's description, not here.".to_owned());
    }
    stored_edge_type(relation).map_err(|_| {
        "A relation of your own is written as namespace:name, for example my:cites.".to_owned()
    })
}

pub(super) fn key_ok(key: &str) -> Result<(), String> {
    if key == WRITTEN {
        return Err(MARK_REFUSED.to_owned());
    }
    if let Some(kept) = kept_key(key) {
        return Err(format!("{key} is not a person's to set here. {kept}"));
    }
    if property_key(key) {
        Ok(())
    } else {
        Err(
            "Not a property name: it must not be empty, start with $, or be one of a node's \
             own fields (id, kind, title, …)."
                .to_owned(),
        )
    }
}

fn kind_ok(kind: &str) -> Result<(), String> {
    const SAID: &str = "A kind is Concept, Collection, Resource or Guidance, or one of your own \
         written as namespace:Name.";
    if kind == "Vocabulary" {
        return Err(SAID.to_owned());
    }
    stored_node_kind(kind).map_err(|_| SAID.to_owned())
}

/// An edit as the change it is, ready to keep.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub change: Change,
    pub summary: String,
    pub moves: Moves,
    /// The node the edit creates, when it makes one.
    pub created_node: Option<String>,
    /// The waiting edits, never sent, this change holds as well: withdrawn
    /// once it is kept ([`keep`]).
    pub replaces: Vec<Joined>,
    /// The node it makes with the mark `keeper:written`, if one, and what its
    /// file holds: kept beside the change, or the mark is never sent.
    pub written: Vec<Written>,
    /// What it changed of an item it files.
    pub filed: Option<GraphFiledVm>,
    /// What a person should know of it, though it is kept.
    pub note: Option<String>,
    /// Filing could not read all it needed of an item.
    pub unread: bool,
    /// The edit undoes the waiting ones it `replaces` and nothing is left of
    /// them: they are withdrawn, and `change`, the first of them, is not kept
    /// again.
    pub takes_back: bool,
}

/// A waiting edit a planned change holds as well.
#[derive(Clone, Debug, PartialEq)]
pub struct Joined {
    pub request_id: String,
    /// Its change, kept again should the joining change be withdrawn after
    /// this one already was.
    pub change: Change,
}

/// The node `id` as an edit must name it: the revision and lifecycle
/// revision the server accepted last (the replica's, or one this device's
/// accepted edit left before its rows arrived).
pub(super) struct Current {
    pub(super) node: NodeRow,
    pub(super) revision: String,
    pub(super) lifecycle_revision: String,
}

pub(super) fn current(graph: &Graph<'_>, overlay: &Overlay, id: &str) -> Result<Current, String> {
    let node = find(graph, overlay, id)
        .map_err(|e| e.sentence())?
        .ok_or_else(|| NO_NODE.to_owned())?;
    let revision = latest(&node.revision, overlay.accepted(|m| &m.nodes, id));
    let lifecycle_revision = latest(
        &node.lifecycle_revision,
        overlay.accepted(|m| &m.lifecycles, id),
    );
    Ok(Current {
        node,
        revision,
        lifecycle_revision,
    })
}

pub(super) fn editable(current: &Current) -> Result<(), String> {
    if current.node.merged_into.is_some() {
        Err("This node was merged into another: edit that node instead.".to_owned())
    } else if current.node.lifecycle != "active" {
        Err("This node is archived: restore it to edit it.".to_owned())
    } else {
        Ok(())
    }
}

/// A connection to `current` may be made or restored: no edit waiting to
/// sync archives it.
pub(super) fn connectable(overlay: &Overlay, current: &Current) -> Result<(), String> {
    if overlay.archiving(&current.node.id) {
        Err(format!(
            "{} is waiting to be archived: it cannot be connected until that is saved.",
            quoted(&current.node.title)
        ))
    } else {
        Ok(())
    }
}

pub(super) fn update(current: &Current) -> ChangeOp {
    ChangeOp::UpdateNode {
        id: current.node.id.clone(),
        expected_revision: current.revision.clone(),
        set: NodeFields::default(),
        set_properties: Map::new(),
        remove_properties: Vec::new(),
    }
}

/// The change `edit` is over `graph` and this device's waiting edits, its
/// new ids from `mint`; or the sentence of why it is refused before
/// anything is kept. `entry_kind` answers what an entry is by this
/// device's manifest: a folder's node is a `Collection` naming it by
/// `okf:directory` (the server binds a `Collection` to a `dir` only), any
/// other entry's a `Resource`.
pub fn plan(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphEditVm,
    entry_kind: &dyn Fn(&str) -> Option<EntryKind>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let mut created_node = None;
    let mut written = Vec::new();
    let mut filed = None;
    let mut note = None;
    let mut unread = false;
    let (ops, summary) = match edit {
        GraphEditVm::SetTitle { node_id, title } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let title = title.trim();
            if title.is_empty() {
                return Err("A node needs a title.".to_owned());
            }
            if title == now.node.title {
                return Err("That is already its title.".to_owned());
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set, .. } = &mut op {
                set.title = Some(title.to_owned());
            }
            (vec![op], format!("Rename to {}", quoted(title)))
        }
        GraphEditVm::SetDescription {
            node_id,
            description,
        } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let description = description
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty());
            if description == now.node.description.as_deref() {
                return Err("That is already its description.".to_owned());
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set, .. } = &mut op {
                set.description = Some(description.map(str::to_owned));
            }
            let summary = if description.is_some() {
                "Change the description"
            } else {
                "Clear the description"
            };
            (vec![op], summary.to_owned())
        }
        GraphEditVm::SetProperty {
            node_id,
            key,
            value,
        } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let key = key.trim();
            key_ok(key)?;
            let value = match value {
                GraphValueInput::Text(text) => json!(text),
                GraphValueInput::Boolean(b) => json!(b),
                GraphValueInput::Number(typed) => {
                    let n: f64 = typed
                        .trim()
                        .parse()
                        .ok()
                        .filter(|n: &f64| n.is_finite())
                        .ok_or_else(|| format!("{} is not a number.", quoted(typed.trim())))?;
                    serde_json::Number::from_f64(n)
                        .map(Value::Number)
                        .ok_or_else(|| format!("{} is not a number.", quoted(typed.trim())))?
                }
            };
            if now.node.properties.get(key) == Some(&value) {
                return Err(format!("{key} already holds that value."));
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
                set_properties.insert(key.to_owned(), value);
            }
            (vec![op], format!("Set {key}"))
        }
        GraphEditVm::RemoveProperty { node_id, key } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            if let Some(kept) = kept_key(key) {
                return Err(format!("{key} is not a person's to remove here. {kept}"));
            }
            if !now.node.properties.contains_key(key) {
                return Err(format!("This node has no {key}."));
            }
            let mut op = update(&now);
            if let ChangeOp::UpdateNode {
                remove_properties, ..
            } = &mut op
            {
                remove_properties.push(key.clone());
            }
            (vec![op], format!("Remove {key}"))
        }
        GraphEditVm::AddTag { node_id, tag } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let canonical = normalise(tag)
                .ok_or_else(|| "Not a tag: it needs a letter or a digit.".to_owned())?;
            let held = if now.node.pending {
                Vec::new()
            } else {
                graph.tags_of(node_id).map_err(|e| e.sentence())?
            };
            if held.iter().any(|(text, _)| *text == canonical) {
                return Err(format!("It already has the tag {}.", quoted(&canonical)));
            }
            (
                vec![ChangeOp::AddTag {
                    node_id: node_id.clone(),
                    tag: canonical.clone(),
                    expected_revision: Some(now.revision.clone()),
                }],
                format!("Add the tag {}", quoted(&canonical)),
            )
        }
        GraphEditVm::RemoveTag { node_id, tag } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            let canonical = normalise(tag).ok_or_else(|| "Not a tag.".to_owned())?;
            let held = graph.tags_of(node_id).map_err(|e| e.sentence())?;
            if !held.iter().any(|(text, _)| *text == canonical) {
                return Err(format!("It has no tag {}.", quoted(&canonical)));
            }
            (
                vec![ChangeOp::RemoveTag {
                    node_id: node_id.clone(),
                    tag: canonical.clone(),
                    expected_revision: Some(now.revision.clone()),
                }],
                format!("Remove the tag {}", quoted(&canonical)),
            )
        }
        GraphEditVm::Connect {
            node_id,
            relation,
            outgoing,
            target,
        } => {
            let relation = relation.trim();
            relation_ok(relation)?;
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            connectable(overlay, &now)?;
            let now_locked = parent_locked(&now.node.properties);
            let mut other_locked = false;
            let mut ops = Vec::new();
            let (other_id, other_title, other_lifecycle) = match target {
                GraphTargetVm::Existing { id } => {
                    let other = current(graph, overlay, id)?;
                    editable(&other)?;
                    connectable(overlay, &other)?;
                    other_locked = parent_locked(&other.node.properties);
                    (id.clone(), other.node.title, Some(other.lifecycle_revision))
                }
                GraphTargetVm::New {
                    title,
                    node_kind,
                    address,
                } => {
                    let mut properties = Map::new();
                    if let Some(address) = address {
                        let held = *outgoing
                            && relation == CONTAINS
                            && node_kind == "Resource"
                            && now.node.kind == "Collection";
                        if !held {
                            return Err(source_edits::NO_PLACE.to_owned());
                        }
                        let named = source_edits::named(address, graph.programs)?;
                        if source_edits::standing(graph, overlay, node_id, address)
                            .map_err(|e| e.sentence())?
                            .is_some()
                        {
                            return Err(source_edits::STANDS.to_owned());
                        }
                        properties.insert(crate::protocol::locator::MEMBER.to_owned(), named);
                    }
                    let title = title.trim();
                    if title.is_empty() {
                        return Err("A new node needs a title.".to_owned());
                    }
                    kind_ok(node_kind)?;
                    let id = mint();
                    ops.push(ChangeOp::CreateNode {
                        id: id.clone(),
                        kind: node_kind.clone(),
                        title: title.to_owned(),
                        description: None,
                        properties,
                    });
                    created_node = Some(id.clone());
                    (id, title.to_owned(), None)
                }
            };
            let (from, to) = if *outgoing {
                (node_id.clone(), other_id.clone())
            } else {
                (other_id.clone(), node_id.clone())
            };
            // A node standing for a drive's file or folder is held where the
            // drive's path puts it: no `contains` edge into it is a person's.
            if relation == CONTAINS {
                let member = if *outgoing {
                    &other_locked
                } else {
                    &now_locked
                };
                if *member {
                    return Err(parent_refused());
                }
            }
            if created_node.is_none() {
                let held = !now.node.pending
                    && graph
                        .edge_between(&from, &to, relation)
                        .map_err(|e| e.sentence())?;
                if held
                    || overlay
                        .created_edges()
                        .iter()
                        .any(|e| e.from == from && e.to == to && e.relation == relation)
                {
                    return Err("They are already connected this way.".to_owned());
                }
            }
            let (from_lifecycle, to_lifecycle) = if *outgoing {
                (Some(now.lifecycle_revision.clone()), other_lifecycle)
            } else {
                (other_lifecycle, Some(now.lifecycle_revision.clone()))
            };
            ops.push(ChangeOp::CreateEdge {
                id: mint(),
                from_id: from,
                to_id: to,
                edge_type: relation.to_owned(),
                properties: Map::new(),
                from_lifecycle_revision: from_lifecycle,
                to_lifecycle_revision: to_lifecycle,
            });
            let (a, b) = if *outgoing {
                (now.node.title.as_str(), other_title.as_str())
            } else {
                (other_title.as_str(), now.node.title.as_str())
            };
            let verb = if created_node.is_some() {
                "Create and connect"
            } else {
                "Connect"
            };
            (
                ops,
                format!("{verb} {} —{relation}→ {}", quoted(a), quoted(b)),
            )
        }
        GraphEditVm::ArchiveConnection { edge_id } | GraphEditVm::RestoreConnection { edge_id } => {
            let archive = matches!(edit, GraphEditVm::ArchiveConnection { .. });
            let edge = graph
                .edge(edge_id)
                .map_err(|e| e.sentence())?
                .ok_or_else(|| {
                    "This connection is not on this device yet: wait for it to sync.".to_owned()
                })?;
            if archive != (edge.lifecycle == "active") {
                return Err(if archive {
                    "This connection is already archived.".to_owned()
                } else {
                    "This connection is not archived.".to_owned()
                });
            }
            let expected_revision = latest(&edge.revision, overlay.accepted(|m| &m.edges, edge_id));
            let from = current(graph, overlay, &edge.from)?;
            let to = current(graph, overlay, &edge.to)?;
            if edge.relation == CONTAINS && parent_locked(&to.node.properties) {
                return Err(parent_refused());
            }
            if !archive {
                if !from.node.active() || !to.node.active() {
                    return Err("Restore both of its nodes first.".to_owned());
                }
                connectable(overlay, &from)?;
                connectable(overlay, &to)?;
            }
            let summary = format!(
                "{} {} —{}→ {}",
                if archive { "Archive" } else { "Restore" },
                quoted(&from.node.title),
                edge.relation,
                quoted(&to.node.title)
            );
            let (id, from_lifecycle_revision, to_lifecycle_revision) = (
                edge_id.clone(),
                from.lifecycle_revision,
                to.lifecycle_revision,
            );
            let op = if archive {
                ChangeOp::ArchiveEdge {
                    id,
                    expected_revision,
                    from_lifecycle_revision,
                    to_lifecycle_revision,
                }
            } else {
                ChangeOp::UnarchiveEdge {
                    id,
                    expected_revision,
                    from_lifecycle_revision,
                    to_lifecycle_revision,
                }
            };
            (vec![op], summary)
        }
        GraphEditVm::CreateNode { title, node_kind } => {
            let title = title.trim();
            if title.is_empty() {
                return Err("A node needs a title.".to_owned());
            }
            kind_ok(node_kind)?;
            let id = mint();
            created_node = Some(id.clone());
            (
                vec![ChangeOp::CreateNode {
                    id,
                    kind: node_kind.clone(),
                    title: title.to_owned(),
                    description: None,
                    properties: Map::new(),
                }],
                format!("Create {node_kind} {}", quoted(title)),
            )
        }
        GraphEditVm::ArchiveNode { node_id } | GraphEditVm::RestoreNode { node_id } => {
            let archive = matches!(edit, GraphEditVm::ArchiveNode { .. });
            let now = current(graph, overlay, node_id)?;
            // One only a waiting edit creates is taken back with that edit.
            if now.node.pending && !archive {
                return Err("This node is not on the server yet: wait for it to sync.".to_owned());
            }
            // One an edit still waiting archives is brought back with that edit.
            let active = now.node.lifecycle == "active" && !overlay.archiving(node_id);
            if now.node.merged_into.is_some() {
                return Err("This node was merged into another.".to_owned());
            }
            if archive != active {
                return Err(if archive {
                    "This node is already archived.".to_owned()
                } else {
                    "This node is not archived.".to_owned()
                });
            }
            let summary = format!(
                "{} {}",
                if archive { "Archive" } else { "Restore" },
                quoted(&now.node.title)
            );
            let (id, expected_revision) = (node_id.clone(), now.revision);
            let op = if archive {
                ChangeOp::ArchiveNode {
                    id,
                    expected_revision,
                }
            } else {
                ChangeOp::UnarchiveNode {
                    id,
                    expected_revision,
                }
            };
            (vec![op], summary)
        }
        GraphEditVm::CreateEntryNode { entry_id, title } => {
            if !is_ulid(entry_id) {
                return Err("This item cannot have a node.".to_owned());
            }
            let title = title.trim();
            if title.is_empty() {
                return Err("A node needs a title.".to_owned());
            }
            if graph
                .node_of_entry(entry_id)
                .map_err(|e| e.sentence())?
                .is_some()
            {
                return Err("This item already has a node: reload to see it.".to_owned());
            }
            let id = mint();
            created_node = Some(id.clone());
            if entry_kind(entry_id) == Some(EntryKind::Dir) {
                (
                    vec![collection_node(&id, graph.domain, entry_id, title)],
                    format!("Create a collection for {}", quoted(title)),
                )
            } else {
                (
                    vec![resource_node(&id, graph.domain, entry_id, title)],
                    format!("Create a node for {}", quoted(title)),
                )
            }
        }
        GraphEditVm::AddEntry {
            entry_id,
            text,
            target,
            written: begun,
            said,
        } => {
            let asked = entry_edits::Adding {
                entry: entry_id,
                text: text.as_deref(),
                target: target.as_deref(),
                written: *begun == Some(true),
                said: said.as_ref(),
                variant_of: None,
            };
            let added = entry_edits::add(graph, overlay, &asked, mint)?;
            created_node = added.node;
            written.extend(added.written);
            (added.ops, added.summary)
        }
        GraphEditVm::HoldEntry { node_id } => entry_edits::hold(graph, overlay, node_id, mint)?,
        GraphEditVm::FileEntry {
            entry_id,
            folder,
            named,
        } => {
            let asked = entry_edits::Filing {
                entry: entry_id,
                folder: folder.as_deref(),
                named: named.as_deref(),
            };
            let done = entry_edits::file(graph, overlay, &asked, mint)?;
            created_node = done.node;
            filed = Some(done.filed);
            note = done.note.map(str::to_owned);
            unread = note.is_some();
            (done.ops, done.summary)
        }
        GraphEditVm::UnfileEntry {
            entry_id,
            folder,
            filed,
        } => {
            let (ops, summary, said) =
                entry_edits::unfile(graph, overlay, (entry_id, folder), filed.as_deref(), mint)?;
            note = (!said.is_empty()).then(|| said.join(" "));
            (ops, summary)
        }
        GraphEditVm::SyncDocument {
            node_id,
            before,
            text,
        } => entry_edits::sync(graph, overlay, node_id, before, text, mint)?,
        GraphEditVm::SetFields {
            node_id,
            title,
            description,
            add_tags,
            remove_tags,
        } => notes::set(
            graph,
            overlay,
            node_id,
            &notes::Fields {
                title: title.as_deref(),
                description: description.as_deref(),
                add: add_tags,
                remove: remove_tags,
            },
        )?,
        GraphEditVm::ArchiveTree { node_id } => entry_edits::archive_tree(graph, overlay, node_id)?,
        GraphEditVm::SetPriority { node_id, priority } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            // A number inside the band is a place someone gave it: kept, and
            // given back when a waiting edit never sent had moved it.
            let inside = |value: Option<&Value>| {
                let number = value.and_then(crate::river::number);
                number.filter(|_| crate::river::priority(number) == *priority)
            };
            let accepted = inside(now.node.properties.get(PRIORITY));
            let waiting = overlay.waiting_property(node_id, PRIORITY);
            let has = match &waiting {
                Some(value) => inside(value.as_ref()),
                None => accepted,
            };
            if has.is_some() {
                return Err("It already has that priority.".to_owned());
            }
            let value = json!(accepted.unwrap_or(crate::river::number_of(*priority)));
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
                set_properties.insert(PRIORITY.to_owned(), value);
            }
            let band = match priority {
                GraphRiverPriority::High => "high",
                GraphRiverPriority::Normal => "normal",
                GraphRiverPriority::Low => "low",
            };
            (vec![op], format!("Set the priority to {band}"))
        }
        GraphEditVm::SetView {
            node_id,
            mode,
            rows,
            sort,
        } => {
            let now = current(graph, overlay, node_id)?;
            editable(&now)?;
            // A waiting edit never sent that sets this node's `okf:extra`
            // is what this one joins: merge onto its value, not the
            // replica's, so neither edit's fields are lost.
            let waiting = overlay.waiting_property(node_id, EXTRA);
            let before = match &waiting {
                Some(value) => value.as_ref(),
                None => now.node.properties.get(EXTRA),
            };
            let extra = view_update(&now.node, before, *mode, *rows, sort.as_deref())?;
            let mut op = update(&now);
            if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
                set_properties.insert(EXTRA.to_owned(), extra);
            }
            (vec![op], "Change the view".to_owned())
        }
        GraphEditVm::AddTopic { .. } => {
            let (made, ops, summary) = topic_edits::add(graph, overlay, edit, mint)?;
            created_node = Some(made);
            (ops, summary)
        }
        GraphEditVm::MoveTopic { node_id, from, to } => {
            topic_edits::move_page(graph, overlay, node_id, from, to)?
        }
        GraphEditVm::SetRules {
            node_id,
            rules,
            before,
        } => {
            let (made, ops, summary) =
                rules::set(graph, overlay, node_id, rules, before.as_deref(), mint)?;
            created_node = made;
            (ops, summary)
        }
    };
    let made = (created_node, written);
    let files = matches!(
        edit,
        GraphEditVm::FileEntry { .. }
            | GraphEditVm::UnfileEntry { .. }
            | GraphEditVm::SetFields { .. }
    );
    Ok(Planned {
        filed,
        note,
        unread,
        ..planned(graph, overlay, ops, summary, made, files)?
    })
}

/// The change `tie` is, as [`plan`] says an edit's; [`UNCHANGED`] when the two are
/// tied already.
pub fn plan_tie(
    graph: &Graph<'_>,
    overlay: &Overlay,
    tie: &ties::Tie,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let (ops, summary, created_node) = ties::plan(graph, overlay, tie, mint)?;
    // A marked node of a waiting edit it joins is kept beside the queue already.
    let made = (created_node, Vec::new());
    planned(graph, overlay, ops, summary, made, false)
}

/// The change `edit` is (D-90), as [`plan`] says an edit's: a name given, changed or
/// taken away, or a new file tied to its main file.
pub fn plan_version(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphVersionEditVm,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let mut note = None;
    let (created_node, ops, summary) = match edit {
        GraphVersionEditVm::Name {
            entry_id,
            revision,
            name,
        } => {
            note = name.is_none().then(|| version_edits::UNNAMED.to_owned());
            let at = (entry_id.as_str(), revision.as_str());
            version_edits::name(graph, overlay, at, name.as_deref(), mint)?
        }
        GraphVersionEditVm::Variant { entry_id, of } => {
            let asked = entry_edits::Adding {
                entry: entry_id,
                text: None,
                target: None,
                written: false,
                said: None,
                variant_of: Some(of),
            };
            let added = entry_edits::add(graph, overlay, &asked, mint)?;
            (added.node, added.ops, added.summary)
        }
    };
    let made = (created_node, Vec::new());
    Ok(Planned {
        note,
        ..planned(graph, overlay, ops, summary, made, true)?
    })
}

/// The change that ties a result handed in (D-80), as [`plan`] says an edit's;
/// [`UNCHANGED`] when nothing is left of it.
pub fn plan_hand_in(
    graph: &Graph<'_>,
    overlay: &Overlay,
    asked: &keeper_files_api::hand_in::HandIn,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    if let Some(sentence) = &overlay.unreadable {
        return Err(sentence.clone());
    }
    let (created_node, ops, summary) = entry_edits::handed_in(graph, overlay, asked, mint)?;
    let made = (created_node, Vec::new());
    planned(graph, overlay, ops, summary, made, false)
}

/// `ops` as one change over the waiting edits it joins; `summary` words it,
/// `created_node` is the node it makes, when it makes one, and `written` what the
/// file of that one holds, when it is marked. Of one that `files` an item, or
/// takes that back, sets the fields of a note or names a version, what the node says already is
/// left out once it is joined: an undo of a filing never sent sets back what was
/// never changed, and so does a title typed back.
fn planned(
    graph: &Graph<'_>,
    overlay: &Overlay,
    ops: Vec<ChangeOp>,
    summary: String,
    (created_node, written): (Option<String>, Vec<Written>),
    files: bool,
) -> Result<Planned, String> {
    let lifecycle = |id: &str| {
        current(graph, overlay, id)
            .ok()
            .map(|c| c.lifecycle_revision)
    };
    let moved = moves(graph, &ops, &lifecycle);
    // An edit of something a waiting edit changes is never planned on the
    // revision that one would leave: it joins it while it was never sent,
    // and waits for it while it is being sent.
    let under: Vec<&Pending> = overlay
        .pending
        .iter()
        .filter(|p| waiting(p.intent.state) && p.change.is_some() && p.moves.under(&moved))
        .collect();
    if under.iter().any(|p| !p.intent.state.never_sent()) {
        return Err(SENDING.to_owned());
    }
    let (ops, summary, replaces) = if under.is_empty() {
        (ops, summary, Vec::new())
    } else {
        let mut joined: Vec<ChangeOp> = Vec::new();
        let mut summaries = Vec::new();
        for pending in &under {
            if let Some(change) = &pending.change {
                joined = fold(joined, change.ops().to_vec())?;
            }
            summaries.extend(pending.summary.clone());
        }
        summaries.push(summary);
        let mut ops = fold(joined, ops)?;
        if files {
            ops.retain_mut(|op| !says_nothing_new(graph, op));
        }
        (
            ops,
            summaries.join("; "),
            under
                .iter()
                .filter_map(|p| {
                    Some(Joined {
                        request_id: p.intent.request_id.clone(),
                        change: p.change.clone()?,
                    })
                })
                .collect(),
        )
    };
    if let (true, Some(first)) = (ops.is_empty(), replaces.first()) {
        return Ok(Planned {
            change: first.change.clone(),
            summary,
            moves: Moves::default(),
            created_node: None,
            replaces,
            written: Vec::new(),
            filed: None,
            note: None,
            unread: false,
            takes_back: true,
        });
    }
    let change = Change::new(ops, None, None, normalise).map_err(refused)?;
    let mut moved = moves(graph, change.ops(), &lifecycle);
    // The new node of a connection is named too; an edge archived or
    // restored names both its nodes.
    if let Some(id) = &created_node {
        moved.named.insert(id.clone());
    }
    Ok(Planned {
        change,
        summary,
        moves: moved,
        created_node,
        replaces,
        written,
        filed: None,
        note: None,
        unread: false,
        takes_back: false,
    })
}

/// Take out of `op`, an update of a node, what the node holds already, as the
/// server has it: whether nothing is left of it. Where the server's own row is
/// not here yet, nobody can say.
fn says_nothing_new(graph: &Graph<'_>, op: &mut ChangeOp) -> bool {
    let ChangeOp::UpdateNode {
        id,
        expected_revision,
        set,
        set_properties,
        remove_properties,
    } = op
    else {
        return false;
    };
    let Ok(Some(node)) = graph.node(id) else {
        return false;
    };
    if node.revision != *expected_revision {
        return false;
    }
    if set.title.as_ref() == Some(&node.title) {
        set.title = None;
    }
    // A description made by a machine is a person's once a person sets it.
    if set.description.as_ref() == Some(&node.description) && node.description_source_id.is_none() {
        set.description = None;
    }
    set_properties.retain(|key, value| node.properties.get(key) != Some(value));
    remove_properties.retain(|key| node.properties.contains_key(key));
    *set == NodeFields::default() && set_properties.is_empty() && remove_properties.is_empty()
}

/// The `create_node` of folder entry `entry_id`'s `Collection` node `id` in
/// `domain`, titled `title`: its `okf:directory` names the entry.
pub(super) fn collection_node(id: &str, domain: &str, entry_id: &str, title: &str) -> ChangeOp {
    let mut properties = Map::new();
    properties.insert(
        file_ref::DIRECTORY.to_owned(),
        Value::String(file_ref::text(domain, entry_id)),
    );
    ChangeOp::CreateNode {
        id: id.to_owned(),
        kind: "Collection".to_owned(),
        title: title.to_owned(),
        description: None,
        properties,
    }
}

/// `before` (`node`'s `okf:extra`, as accepted or as a waiting edit sets
/// it) with the given view fields merged into
/// `keeper.view` (RJ/AD-5): every other key of `okf:extra`, and of
/// `keeper`, stays as it was; a `view` that is no object starts afresh.
/// Refused for a node that is no collection, with no field given, a field
/// out of bounds, an `okf:extra` or `keeper` that is no object (left as it
/// is), or a view already so.
fn view_update(
    node: &NodeRow,
    before: Option<&Value>,
    mode: Option<GraphStoneMode>,
    rows: Option<u32>,
    sort: Option<&str>,
) -> Result<Value, String> {
    if node.kind != "Collection" {
        return Err("Only a collection has a view.".to_owned());
    }
    if mode.is_none() && rows.is_none() && sort.is_none() {
        return Err("Choose what the view shows: its display, rows or sort.".to_owned());
    }
    let max_rows = keeper_graph_api::RIVER_LIMITS.max_rows;
    if rows.is_some_and(|rows| !(1..=max_rows).contains(&rows)) {
        return Err(format!("A stone shows 1 to {max_rows} rows."));
    }
    let sort = sort.map(str::trim);
    if sort.is_some_and(|sort| !crate::river::sort_ok(sort)) {
        return Err("A view sorts by updated, order, title, date or a property name.".to_owned());
    }
    let mut extra = match before {
        None => Map::new(),
        Some(Value::Object(extra)) => extra.clone(),
        Some(_) => {
            return Err("okf:extra is not an object on this node: it is left as it is.".to_owned())
        }
    };
    let mut keeper = match extra.get("keeper") {
        None => Map::new(),
        Some(Value::Object(keeper)) => keeper.clone(),
        Some(_) => {
            return Err(
                "okf:extra.keeper is not an object on this node: it is left as it is.".to_owned(),
            )
        }
    };
    let mut view = match keeper.get("view") {
        Some(Value::Object(view)) => view.clone(),
        _ => Map::new(),
    };
    if let Some(mode) = mode {
        view.insert(
            "mode".to_owned(),
            serde_json::to_value(mode).map_err(|e| e.to_string())?,
        );
    }
    if let Some(rows) = rows {
        view.insert("rows".to_owned(), json!(rows));
    }
    if let Some(sort) = sort {
        view.insert("sort".to_owned(), json!(sort));
    }
    keeper.insert("view".to_owned(), Value::Object(view));
    extra.insert("keeper".to_owned(), Value::Object(keeper));
    let extra = Value::Object(extra);
    if before == Some(&extra) {
        return Err("That is already its view.".to_owned());
    }
    Ok(extra)
}

/// Said of an edit that cannot be one change with the waiting edit of the
/// same node it would join.
const NOT_JOINED: &str = "This edit cannot join the edit of this node still waiting to sync: \
     make it once that one is saved.";

/// `later` joined to `ops` (one change sent instead of two, as if made at
/// once): an update of a node `ops` creates goes into its creation, one of
/// a node `ops` updates into that update, a tag or archive `later` undoes
/// drops both, archiving a node `ops` creates drops all that `ops` say of it,
/// and every precondition `later` names for what `ops` names is the one `ops`
/// named (a node created there is named `null`). `Err`: they cannot be one
/// change, or `later` asks again for what waits.
fn fold(mut ops: Vec<ChangeOp>, later: Vec<ChangeOp>) -> Result<Vec<ChangeOp>, String> {
    for op in later {
        let created = |ops: &[ChangeOp], id: &str| {
            ops.iter()
                .any(|o| matches!(o, ChangeOp::CreateNode { id: made, .. } if made == id))
        };
        let named = |ops: &[ChangeOp], id: &str| -> Option<String> {
            ops.iter().find_map(|o| match o {
                ChangeOp::UpdateNode {
                    id: n,
                    expected_revision,
                    ..
                }
                | ChangeOp::ArchiveNode {
                    id: n,
                    expected_revision,
                }
                | ChangeOp::UnarchiveNode {
                    id: n,
                    expected_revision,
                } if n == id => Some(expected_revision.clone()),
                ChangeOp::AddTag {
                    node_id,
                    expected_revision: Some(r),
                    ..
                }
                | ChangeOp::RemoveTag {
                    node_id,
                    expected_revision: Some(r),
                    ..
                } if node_id == id => Some(r.clone()),
                _ => None,
            })
        };
        let explicit = |ops: &[ChangeOp], id: &str| {
            ops.iter().position(|o| match o {
                ChangeOp::CreateNode { id: n, .. }
                | ChangeOp::UpdateNode { id: n, .. }
                | ChangeOp::ArchiveNode { id: n, .. }
                | ChangeOp::UnarchiveNode { id: n, .. } => n == id,
                _ => false,
            })
        };
        let archive_node = matches!(op, ChangeOp::ArchiveNode { .. });
        match op {
            ChangeOp::UpdateNode {
                id,
                expected_revision,
                set,
                set_properties,
                remove_properties,
            } => match explicit(&ops, &id).map(|at| &mut ops[at]) {
                Some(ChangeOp::CreateNode {
                    title,
                    description,
                    properties,
                    ..
                }) => {
                    if let Some(new) = set.title {
                        *title = new;
                    }
                    if let Some(new) = set.description {
                        *description = new;
                    }
                    properties.extend(set_properties);
                    for key in &remove_properties {
                        properties.remove(key);
                    }
                }
                Some(ChangeOp::UpdateNode {
                    set: was,
                    set_properties: setting,
                    remove_properties: removing,
                    ..
                }) => {
                    was.title = set.title.or(was.title.take());
                    if set.description.is_some() {
                        was.description = set.description;
                        was.description_source = set.description_source;
                    }
                    for (key, value) in set_properties {
                        removing.retain(|k| *k != key);
                        setting.insert(key, value);
                    }
                    for key in remove_properties {
                        setting.remove(&key);
                        if !removing.contains(&key) {
                            removing.push(key);
                        }
                    }
                }
                Some(_) => return Err(NOT_JOINED.to_owned()),
                None => ops.push(ChangeOp::UpdateNode {
                    expected_revision: named(&ops, &id).unwrap_or(expected_revision),
                    id,
                    set,
                    set_properties,
                    remove_properties,
                }),
            },
            ChangeOp::ArchiveNode {
                id,
                expected_revision,
            }
            | ChangeOp::UnarchiveNode {
                id,
                expected_revision,
            } => {
                let archive = archive_node;
                match explicit(&ops, &id) {
                    Some(at) => match &ops[at] {
                        ChangeOp::ArchiveNode { .. } if !archive => {
                            ops.remove(at);
                        }
                        ChangeOp::UnarchiveNode { .. } if archive => {
                            ops.remove(at);
                        }
                        ChangeOp::CreateNode { .. } if archive => {
                            // What waits here inside it would be left nowhere.
                            let holds = |o: &ChangeOp| {
                                matches!(o, ChangeOp::CreateEdge { from_id, to_id, edge_type, .. }
                                    if *from_id == id && edge_type == CONTAINS
                                        && created(&ops, to_id))
                            };
                            if ops.iter().any(holds) {
                                return Err(NOT_JOINED.to_owned());
                            }
                            let tied = ties::tied_stands(&ops);
                            ops.retain(|op| !says_of(op, &id));
                            // What was made only to be tied to it is made no more.
                            let left = ties::tied_stands(&ops);
                            for alone in tied.difference(&left) {
                                ops.retain(|op| !says_of(op, alone));
                            }
                        }
                        _ => return Err(NOT_JOINED.to_owned()),
                    },
                    None => {
                        let expected_revision = named(&ops, &id).unwrap_or(expected_revision);
                        ops.push(if archive {
                            ChangeOp::ArchiveNode {
                                id,
                                expected_revision,
                            }
                        } else {
                            ChangeOp::UnarchiveNode {
                                id,
                                expected_revision,
                            }
                        });
                    }
                }
            }
            ChangeOp::AddTag {
                ref node_id,
                ref tag,
                ..
            }
            | ChangeOp::RemoveTag {
                ref node_id,
                ref tag,
                ..
            } => {
                let add = matches!(op, ChangeOp::AddTag { .. });
                let canonical = normalise(tag);
                let same = ops.iter().position(|o| match o {
                    ChangeOp::AddTag {
                        node_id: n, tag: t, ..
                    }
                    | ChangeOp::RemoveTag {
                        node_id: n, tag: t, ..
                    } => n == node_id && normalise(t) == canonical,
                    _ => false,
                });
                if let Some(at) = same {
                    if matches!(ops[at], ChangeOp::AddTag { .. }) == add {
                        return Err("That is already waiting to sync.".to_owned());
                    }
                    ops.remove(at);
                    continue;
                }
                let expected = if created(&ops, node_id) {
                    None
                } else {
                    named(&ops, node_id).or_else(|| match &op {
                        ChangeOp::AddTag {
                            expected_revision, ..
                        }
                        | ChangeOp::RemoveTag {
                            expected_revision, ..
                        } => expected_revision.clone(),
                        _ => None,
                    })
                };
                let (node_id, tag) = (node_id.clone(), tag.clone());
                ops.push(if add {
                    ChangeOp::AddTag {
                        node_id,
                        tag,
                        expected_revision: expected,
                    }
                } else {
                    ChangeOp::RemoveTag {
                        node_id,
                        tag,
                        expected_revision: expected,
                    }
                });
            }
            ChangeOp::CreateEdge {
                id,
                from_id,
                to_id,
                edge_type,
                properties,
                from_lifecycle_revision,
                to_lifecycle_revision,
            } => {
                let end = |node: &str, named: Option<String>| {
                    if created(&ops, node) {
                        None
                    } else {
                        named
                    }
                };
                let from_lifecycle_revision = end(&from_id, from_lifecycle_revision);
                let to_lifecycle_revision = end(&to_id, to_lifecycle_revision);
                ops.push(ChangeOp::CreateEdge {
                    id,
                    from_id,
                    to_id,
                    edge_type,
                    properties,
                    from_lifecycle_revision,
                    to_lifecycle_revision,
                });
            }
            ChangeOp::ArchiveEdge { ref id, .. } | ChangeOp::UnarchiveEdge { ref id, .. } => {
                let archive = matches!(op, ChangeOp::ArchiveEdge { .. });
                // One that was never made is not made and archived: neither.
                let making = ops
                    .iter()
                    .position(|o| matches!(o, ChangeOp::CreateEdge { id: made, .. } if made == id));
                if let (true, Some(at)) = (archive, making) {
                    ops.remove(at);
                    continue;
                }
                let same = ops.iter().position(|o| {
                    matches!(o, ChangeOp::ArchiveEdge { id: e, .. }
                        | ChangeOp::UnarchiveEdge { id: e, .. } if e == id)
                });
                match same {
                    Some(at) if matches!(ops[at], ChangeOp::ArchiveEdge { .. }) == archive => {
                        return Err("That is already waiting to sync.".to_owned());
                    }
                    Some(at) => {
                        ops.remove(at);
                    }
                    None => ops.push(op),
                }
            }
            // A text written twice is written once, over what the first one had.
            ChangeOp::UpdateContent {
                id,
                owner_node_id,
                expected_revision,
                body,
            } => {
                let same = ops.iter_mut().find_map(|o| match o {
                    ChangeOp::CreateContent { id: c, body, .. }
                    | ChangeOp::UpdateContent { id: c, body, .. }
                        if *c == id =>
                    {
                        Some(body)
                    }
                    _ => None,
                });
                match same {
                    Some(was) => *was = body,
                    None => ops.push(ChangeOp::UpdateContent {
                        id,
                        owner_node_id,
                        expected_revision,
                        body,
                    }),
                }
            }
            other => ops.push(other),
        }
    }
    Ok(ops)
}

/// Whether `op`, of a change that creates node `id`, creates it or says
/// something of it.
fn says_of(op: &ChangeOp, id: &str) -> bool {
    match op {
        ChangeOp::CreateNode { id: node, .. }
        | ChangeOp::AddTag { node_id: node, .. }
        | ChangeOp::RemoveTag { node_id: node, .. }
        | ChangeOp::CreateContent {
            owner_node_id: node,
            ..
        }
        | ChangeOp::UpdateContent {
            owner_node_id: node,
            ..
        } => node == id,
        ChangeOp::CreateEdge { from_id, to_id, .. } => from_id == id || to_id == id,
        _ => false,
    }
}

fn refused(refusal: Refusal) -> String {
    match refusal {
        Refusal::ChangeLimit => "This edit is too large for one change.".to_owned(),
        _ => "This edit breaks the graph's rules: check the names and values.".to_owned(),
    }
}

/// What keeping `planned` came to: the graph module's `graph.enqueue`
/// answer.
#[must_use]
pub fn kept(reply: &Reply, planned: &Planned) -> GraphEditResultVm {
    match reply {
        Ok(answer) => match answer.get("request_id").and_then(Value::as_str) {
            Some(request_id) => GraphEditResultVm {
                kept: true,
                request_id: Some(request_id.to_owned()),
                sentence: format!(
                    "{}: kept on this device and sent to the server as soon as it can be reached.",
                    planned.summary
                ),
                created_node: planned.created_node.clone(),
            },
            None => GraphEditResultVm {
                kept: false,
                request_id: None,
                sentence: "Not kept: the graph's queue gave no request.".to_owned(),
                created_node: None,
            },
        },
        Err(error) => GraphEditResultVm {
            kept: false,
            request_id: None,
            sentence: match error.reason.as_str() {
                "forbidden" => "This domain's graph is locked on this device: its access was \
                     withdrawn or refused. Nothing was kept."
                    .to_owned(),
                "unknown_domain" => "This domain is not open on this device.".to_owned(),
                _ => format!("Not kept: {}.", error.detail),
            },
            created_node: None,
        },
    }
}

/// Keep `planned` in the domain's graph queue through the graph module:
/// `call` dispatches `graph.enqueue`, then `graph.discard` for each waiting
/// edit the change holds as well (each input names `target`). Refused
/// before anything is asked while the server refuses this device (`link`):
/// the module would take that as a credential fence and lock every edit
/// waiting here.
///
/// A joined edit may have changed between planning and keeping: the send
/// driver took it (it left the never-sent state, so it cannot be
/// withdrawn), or this device's identity changed and the queue suspended
/// it (withdrawn, it says so). Either way the change just kept must not
/// stand on it, so it is withdrawn, but only after each joined edit it
/// already withdrew that was never sent is kept again as it was: at every
/// moment an open entry holds those edits. A suspended edit is never kept
/// again (that would send it under another identity). When a joined edit
/// cannot be kept again, or the change just kept was itself taken
/// meanwhile, the change stays kept beside the edit being sent: they name
/// the same revisions, so at most one of them is accepted, and the person
/// is told this one may come back as changed elsewhere.
pub async fn keep<F, Fut>(
    planned: &Planned,
    link: LinkState,
    target: &Value,
    call: F,
) -> GraphEditResultVm
where
    F: Fn(&'static str, Value) -> Fut,
    Fut: Future<Output = Reply>,
{
    if link == LinkState::Refused {
        return not_kept(REFUSED_DEVICE);
    }
    let enqueue = |change: &Change| {
        let mut input = change.payload();
        if let Value::Object(fields) = &mut input {
            fields.insert("target".to_owned(), target.clone());
        }
        call("graph.enqueue", input)
    };
    let discard = |request_id: &str| {
        call(
            "graph.discard",
            json!({"target": target, "request_id": request_id}),
        )
    };
    let vm = if planned.takes_back {
        GraphEditResultVm {
            kept: true,
            request_id: None,
            sentence: TAKEN_BACK.to_owned(),
            created_node: None,
        }
    } else {
        kept(&enqueue(&planned.change).await, planned)
    };
    let own = vm.request_id.clone().filter(|_| vm.kept);
    if own.is_none() && !planned.takes_back {
        return vm;
    }
    let mut withdrawn: Vec<&Joined> = Vec::new();
    let mut changed = None;
    for joined in &planned.replaces {
        match discard(&joined.request_id).await {
            Ok(answer) if was_never_sent(&answer) => withdrawn.push(joined),
            Ok(_) => {
                tracing::info!(request_id = %joined.request_id,
                    "graph: a joined edit was suspended meanwhile; it is not kept again");
                changed = Some(ACCOUNT_CHANGED);
                break;
            }
            Err(error) => {
                tracing::info!(request_id = %joined.request_id, reason = %error.reason,
                    "graph: a joined edit is being sent; the edit joining it is withdrawn");
                changed = Some(SENDING);
                break;
            }
        }
    }
    let Some(sentence) = changed else {
        return vm;
    };
    let beside = || GraphEditResultVm {
        sentence: format!("{}: {BESIDE}", planned.summary),
        ..vm.clone()
    };
    for earlier in withdrawn {
        if let Err(error) = enqueue(&earlier.change).await {
            tracing::warn!(request_id = %earlier.request_id, reason = %error.reason,
                "graph: a withdrawn joined edit was not kept again; the edit holding it stays");
            return beside();
        }
    }
    if let Some(own) = own {
        if let Err(error) = discard(&own).await {
            tracing::warn!(request_id = %own, reason = %error.reason,
                "graph: the joining edit was taken too; at most one of them is accepted");
            return beside();
        }
    }
    not_kept(sentence)
}

fn not_kept(sentence: &str) -> GraphEditResultVm {
    GraphEditResultVm {
        kept: false,
        request_id: None,
        sentence: sentence.to_owned(),
        created_node: None,
    }
}

/// Whether `graph.discard` withdrew an entry never sent (`was`), which may
/// be kept again under a new request id.
fn was_never_sent(answer: &Value) -> bool {
    answer
        .get("was")
        .and_then(Value::as_str)
        .is_some_and(|was| was == State::Queued.as_str() || was == State::AwaitingApproval.as_str())
}

/// One change's operations, worded (for an edit whose summary this run
/// does not remember).
#[must_use]
pub fn describe(graph: &Graph<'_>, change: &Change) -> String {
    let title = |id: &str| -> String {
        let created = change.ops().iter().find_map(|op| match op {
            ChangeOp::CreateNode {
                id: made, title, ..
            } if made == id => Some(title.clone()),
            _ => None,
        });
        created
            .or_else(|| graph.node(id).ok().flatten().map(|n| n.title))
            .map_or_else(|| "a node".to_owned(), |t| quoted(&t))
    };
    let words: Vec<String> = change
        .ops()
        .iter()
        .enumerate()
        .map(|(i, op)| match op {
            ChangeOp::CreateNode { kind, title, .. } => format!("Create {kind} {}", quoted(title)),
            ChangeOp::UpdateNode {
                set,
                set_properties,
                remove_properties,
                ..
            } => {
                let mut parts = Vec::new();
                if let Some(t) = &set.title {
                    parts.push(format!("Rename to {}", quoted(t)));
                }
                match &set.description {
                    Some(Some(_)) => parts.push("Change the description".to_owned()),
                    Some(None) => parts.push("Clear the description".to_owned()),
                    None => {}
                }
                parts.extend(set_properties.keys().map(|k| format!("Set {k}")));
                parts.extend(remove_properties.iter().map(|k| format!("Remove {k}")));
                parts.join(", ")
            }
            ChangeOp::ArchiveNode { id, .. } => format!("Archive {}", title(id)),
            ChangeOp::UnarchiveNode { id, .. } => format!("Restore {}", title(id)),
            ChangeOp::CreateEdge {
                from_id,
                to_id,
                edge_type,
                ..
            } => format!("Connect {} —{edge_type}→ {}", title(from_id), title(to_id)),
            ChangeOp::ArchiveEdge { .. } => "Archive a connection".to_owned(),
            ChangeOp::UnarchiveEdge { .. } => "Restore a connection".to_owned(),
            ChangeOp::AddTag { tag, .. } => format!(
                "Add the tag {}",
                quoted(change.canonical_tag(i).unwrap_or(tag))
            ),
            ChangeOp::RemoveTag { tag, .. } => format!(
                "Remove the tag {}",
                quoted(change.canonical_tag(i).unwrap_or(tag))
            ),
            ChangeOp::CreateContent { owner_node_id, .. }
            | ChangeOp::UpdateContent { owner_node_id, .. } => {
                format!("Write the text of {}", title(owner_node_id))
            }
            _ => "Change the graph".to_owned(),
        })
        .filter(|w| !w.is_empty())
        .collect();
    words.join("; ")
}
