//! Document save sync and metadata diff rewriting.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use super::{
    archived, link_op, markdown, path_of, same_edge, target_of, DocumentFacts, DocumentLink,
    LinkEdge, INTEGRITY, MAX_EDIT, NOT_HERE_YET, UNCHANGED, UNTRUSTED,
};
use crate::protocol::change::{ChangeOp, NodeFields};
use crate::protocol::okf::WRITTEN;
use crate::ui::{current, editable, update, Current, Graph, Overlay, EXTRA};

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
pub(in crate::ui) fn sync(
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
    if !markdown(&file.name)
        || graph.outside(&path)
        || held.get(INTEGRITY) == Some(&json!(UNTRUSTED))
    {
        return Err(UNCHANGED.to_owned());
    }
    let rules = graph.document_rules(overlay, &root.id)?;
    let (was, is) = (read(&path, before, &rules), read(&path, after, &rules));

    let op = update(&now);
    let mut ops = Vec::new();
    let said = (&was, &is);
    rewrite(
        graph,
        overlay,
        (&now, &tags),
        &root.id,
        said,
        op,
        &mut ops,
        mint,
    )?;
    if ops.is_empty() {
        return Err(UNCHANGED.to_owned());
    }
    Ok((ops, "Update from the file".to_owned()))
}

/// Add to `ops` what a document that said `was` and says `is` changes of its
/// node `now`, in `op`, an update of it that may say something already, and
/// after it: a field moves only where the node still holds what the file said
/// before.
#[allow(clippy::too_many_arguments)]
pub(super) fn rewrite(
    graph: &Graph<'_>,
    overlay: &Overlay,
    (now, tags): (&Current, &BTreeSet<String>),
    root: &str,
    (was, is): (&DocumentFacts, &DocumentFacts),
    mut op: ChangeOp,
    ops: &mut Vec<ChangeOp>,
    mint: &mut dyn FnMut() -> String,
) -> Result<(), String> {
    let node_id = now.node.id.as_str();
    let held = &now.node.properties;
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
        }
        let generated = now.node.description_source_id.is_some();
        if was.description != is.description
            && (now.node.description == was.description || (generated && is.description.is_some()))
            && now.node.description != is.description
        {
            set.description = Some(is.description.clone());
        }
        let keys: BTreeSet<&String> = was
            .properties
            .keys()
            .chain(is.properties.keys())
            .filter(|key| *key != WRITTEN)
            .collect();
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
                }
                continue;
            }
            match moved(old, new, held.get(key)) {
                Some(Some(value)) => {
                    set_properties.insert(key.clone(), value.clone());
                }
                Some(None) => remove_properties.push(key.clone()),
                None => {}
            }
        }
        changed = *set != NodeFields::default()
            || !set_properties.is_empty()
            || !remove_properties.is_empty();
    }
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
        let Some(to) = target_of(graph, overlay, root, link)? else {
            continue;
        };
        let waits = joining
            .iter()
            .any(|edge| edge.from == node_id && edge.to == to && edge.relation == link.relation);
        if waits || edges.iter().any(|edge| same(edge, &to, link)) {
            continue;
        }
        let from = (node_id, Some(now.lifecycle_revision.as_str()));
        let op = link_op(graph, overlay, root, from, link, mint)?;
        ops.extend(op.filter(|op| !ops.iter().any(|made| same_edge(made, op))));
    }
    for link in was.links.iter().filter(|link| !is.links.contains(link)) {
        let Some(to) = target_of(graph, overlay, root, link)? else {
            continue;
        };
        // Another path of the file's may still lead there.
        let mut kept = false;
        for other in &is.links {
            kept |= other.relation == link.relation
                && other.properties == link.properties
                && target_of(graph, overlay, root, other)?.as_ref() == Some(&to);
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
            if !ops.iter().any(gone) {
                ops.push(archived(graph, overlay, edge)?);
            }
        }
    }
    Ok(())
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
