//! Recursive collection tree archival.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{MAX_EDIT, PROFILE_VERSION, UNCHANGED};
use crate::protocol::change::ChangeOp;
use crate::protocol::file_ref;
use crate::ui::{current, quoted, update, Graph, Overlay};

/// Take `node_id` and what only it holds off the map, at most one change's
/// worth at a time: the deepest first and `node_id` last, so a caller plans
/// again until the change archives `node_id` itself.
pub(in crate::ui) fn archive_tree(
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
