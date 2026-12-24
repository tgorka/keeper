//! Inbox filing and unfiling operations.

use std::collections::BTreeSet;

use keeper_graph_api::{GraphFiledVm, GraphSaidVm};
use serde_json::{json, Map, Value};

use super::add::{add, meant_for, Adding};
use super::sync::rewrite;
use super::{
    archived, in_the_inbox, markdown, path_of, placed, plain_title, restored, target_of, Before,
    DocumentFacts, DocumentRules, Entry, DOCUMENT_RELATIONS, INTEGRITY, MAX_EDIT, NOT_HERE_YET,
    OUTSIDE_TITLE, PLACE_GONE, UNCHANGED, UNTRUSTED, WORDS_LEFT, WORDS_UNREAD, ZONES_UNREAD,
};
use crate::protocol::change::ChangeOp;
use crate::protocol::okf::{RESOURCE, STALE_AFTER, TARGET};
use crate::ui::{
    connectable, current, editable, quoted, update, Current, EdgeRow, Graph, NodeRow, Overlay,
    EXTRA,
};

/// What a caller asks of [`file`].
pub(in crate::ui) struct Filing<'a> {
    pub entry: &'a str,
    /// The folder its file was moved into, by entry; `None`: wherever it lies.
    pub folder: Option<&'a str>,
    /// The name it had before, where it was given another.
    pub named: Option<&'a str>,
}

/// What [`file`] came to.
pub(in crate::ui) struct Filed {
    pub node: Option<String>,
    pub ops: Vec<ChangeOp>,
    pub summary: String,
    pub filed: GraphFiledVm,
    /// What a person should know of it, though it is done.
    pub note: Option<&'static str>,
}

/// The properties a text gives. No other is filing's to write or to take back,
/// whatever a text or a caller names: the mark of outside content follows the
/// folder, and `keeper:written` is set with the node it is made with alone.
fn of_the_text(key: &str) -> bool {
    key == EXTRA
        || [
            "okf:type",
            "okf:status",
            "okf:verified",
            "okf:generated_by",
            "okf:generated_at",
            STALE_AFTER,
            RESOURCE,
        ]
        .contains(&key)
}

/// What `item`'s own words say, where they were read and count for something.
fn words(
    graph: &Graph<'_>,
    item: &Entry,
    path: &str,
    rules: &DocumentRules,
) -> Option<DocumentFacts> {
    let text = graph.item.as_ref()?.text.as_deref()?;
    if item.dir || !markdown(&item.name) {
        return None;
    }
    let mut facts = graph.documents?(path, text, rules);
    facts.properties.retain(|key, _| of_the_text(key));
    Some(facts)
}

/// Whether one of `folders` is marked as outside content on the map: what a
/// connection that is not trusted brings lies in such a folder, though no zone
/// names it.
fn in_a_marked_folder(
    graph: &Graph<'_>,
    overlay: &Overlay,
    folders: &[Entry],
) -> Result<bool, String> {
    for folder in folders {
        if is_marked(graph, overlay, &folder.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the node of `entry` says that it is outside content.
pub(in crate::ui) fn is_marked(
    graph: &Graph<'_>,
    overlay: &Overlay,
    entry: &str,
) -> Result<bool, String> {
    let node = graph.bound(overlay, entry)?;
    Ok(node.is_some_and(|node| node.properties.get(INTEGRITY) == Some(&json!(UNTRUSTED))))
}

/// The title of `item` where its text gives none: a document's as the import
/// reads it.
fn names_title(graph: &Graph<'_>, item: &Entry, rules: &DocumentRules) -> String {
    graph
        .documents
        .filter(|_| !item.dir && markdown(&item.name))
        .map(|read| read(&item.name, "", rules).title)
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| plain_title(&item.name, item.dir))
}

/// Whether `title` is nobody's word for the item but what its name gives, or the
/// import's for something it does not read.
fn is_the_names(
    graph: &Graph<'_>,
    rules: &DocumentRules,
    title: &str,
    names: &[&str],
    dir: bool,
) -> bool {
    let title = title.trim();
    title.is_empty()
        || title == OUTSIDE_TITLE
        || names.iter().any(|name| {
            title == *name
                || title == plain_title(name, dir)
                // A document with no title of its own, as the OKF reader calls it.
                || (!dir
                    && markdown(name)
                    && graph
                        .documents
                        .is_some_and(|read| read(name, "", rules).title == title))
        })
}

/// An item of `inbox` whose file was moved into its place: its node held there,
/// meant for nowhere any more, and what its text says of it, never over what a
/// person gave it (E04-REQ-07, E04-REQ-10). An item without a node gets one.
pub(in crate::ui) fn file(
    graph: &Graph<'_>,
    overlay: &Overlay,
    asked: &Filing<'_>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Filed, String> {
    let lineage = graph.lying_in(asked.entry, asked.folder)?;
    let ([item, folders @ ..], Some(root)) = (lineage.as_slice(), lineage.last()) else {
        return Err(NOT_HERE_YET.to_owned());
    };
    let path = path_of(&lineage);
    if in_the_inbox(&path) {
        return Err("This item still lies in the inbox.".to_owned());
    }
    let summary = format!("File {}", quoted(&item.name));
    // A caller that read nothing of the drive clears nothing either.
    let zones = graph.item.as_ref().is_some_and(|item| item.zones.is_some());
    let clean = zones && !graph.outside(&path) && !in_a_marked_folder(graph, overlay, folders)?;
    let rules = graph.document_rules(overlay, &root.id)?;
    let says = words(graph, item, &path, &rules).filter(|_| clean);
    let note = match (clean, &says) {
        (false, _) if !zones => Some(ZONES_UNREAD),
        (true, None) if !item.dir && markdown(&item.name) => Some(WORDS_UNREAD),
        _ => None,
    };
    let Some(node) = graph.bound(overlay, asked.entry)? else {
        let text = graph.item.as_ref().and_then(|item| item.text.as_deref());
        let mut added = add(
            graph,
            overlay,
            &Adding {
                entry: asked.entry,
                text: text.filter(|_| clean),
                target: None,
                written: false,
                said: None,
                variant_of: None,
            },
            mint,
        )?;
        if !clean {
            for op in &mut added.ops {
                if let ChangeOp::CreateNode { id, properties, .. } = op {
                    if Some(&*id) == added.node.as_ref() {
                        properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
                    }
                }
            }
        }
        let gave = says.map(|says| GraphSaidVm {
            title: Some(says.title),
            description: says.description,
            tags: says.tags.into_iter().collect(),
            properties: says.properties,
        });
        let made = edges_of(&added.ops);
        return Ok(Filed {
            node: added.node,
            ops: added.ops,
            summary,
            filed: GraphFiledVm {
                gave: gave.unwrap_or_default(),
                made,
                ..GraphFiledVm::default()
            },
            note,
        });
    };
    let mut tags = tags_here(graph, &node)?;
    let mut now = current(graph, overlay, &node.id)?;
    editable(&now)?;
    connectable(overlay, &now)?;
    now.node = overlay.waited(now.node, &mut tags);

    let place = (item, folders, lineage.as_slice());
    let mut ops = placed(graph, overlay, &now, place, Before::Leaving, mint)?;
    let leaving = overlay.archived_edges();
    let mut waits = overlay.created_edges();
    waits.extend(graph.coming_back(overlay)?);
    let targets = graph.target_edges(&node.id)?.into_iter().chain(
        waits
            .into_iter()
            .filter(|edge| edge.from == node.id && edge.relation == TARGET),
    );
    let mut meant = Vec::new();
    for edge in targets.filter(|edge| !leaving.contains(edge.id.as_str())) {
        ops.push(archived(graph, overlay, &edge)?);
        meant.push(edge.to);
    }

    let mut op = update(&now);
    let held = &now.node.properties;
    if let (
        true,
        ChangeOp::UpdateNode {
            remove_properties, ..
        },
    ) = (clean, &mut op)
    {
        if held.contains_key(INTEGRITY) {
            remove_properties.push(INTEGRITY.to_owned());
        }
    }
    let mut is = says.unwrap_or_default();
    if is.title.trim().is_empty() {
        is.title = names_title(graph, item, &rules);
    }
    let names: Vec<&str> = std::iter::once(item.name.as_str())
        .chain(asked.named)
        .collect();
    // What was said before is nothing; a title that is only the name's gives way.
    let was = DocumentFacts {
        title: if clean && is_the_names(graph, &rules, &now.node.title, &names, item.dir) {
            now.node.title.clone()
        } else {
            is.title.clone()
        },
        ..DocumentFacts::default()
    };
    let had = links_from(graph, overlay, &node.id)?
        .into_iter()
        .map(|edge| edge.id)
        .collect();
    let moved = ops.len();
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
    let written = &ops[moved..];
    let filed = GraphFiledVm {
        was: GraphSaidVm {
            title: Some(now.node.title.clone()),
            description: now.node.description.clone(),
            tags: tags.iter().cloned().collect(),
            properties: held
                .iter()
                .filter(|(key, _)| of_the_text(key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        },
        gave: given(written, &is),
        targets: meant,
        made: edges_of(&ops),
        had,
    };
    if ops.is_empty() {
        return Err(UNCHANGED.to_owned());
    }
    Ok(Filed {
        node: None,
        ops,
        summary,
        filed,
        note,
    })
}

/// What `ops`, made of a document that says `is`, give its node.
fn given(ops: &[ChangeOp], is: &DocumentFacts) -> GraphSaidVm {
    let mut gave = GraphSaidVm::default();
    for op in ops {
        match op {
            ChangeOp::UpdateNode {
                set,
                set_properties,
                ..
            } => {
                gave.title.clone_from(&set.title);
                gave.description = set.description.clone().flatten();
                // The file's own keys, not those a person keeps beside them.
                gave.properties = set_properties
                    .keys()
                    .filter_map(|key| Some((key.clone(), is.properties.get(key)?.clone())))
                    .collect();
            }
            ChangeOp::AddTag { tag, .. } => gave.tags.push(tag.clone()),
            _ => {}
        }
    }
    gave
}

/// The edges `ops` make.
fn edges_of(ops: &[ChangeOp]) -> Vec<String> {
    ops.iter()
        .filter_map(|op| match op {
            ChangeOp::CreateEdge { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// `node`'s tags as this device holds them; one still waiting to be made has
/// those of the edit that makes it.
fn tags_here(graph: &Graph<'_>, node: &NodeRow) -> Result<BTreeSet<String>, String> {
    if node.pending {
        return Ok(BTreeSet::new());
    }
    Ok(graph
        .tags_of(&node.id)
        .map_err(|e| e.sentence())?
        .into_iter()
        .map(|(text, _)| text)
        .collect())
}

/// The links from `node` as the edits waiting to sync leave them.
fn links_from(graph: &Graph<'_>, overlay: &Overlay, node: &str) -> Result<Vec<EdgeRow>, String> {
    let leaving = overlay.archived_edges();
    let waits = overlay
        .created_edges()
        .into_iter()
        .filter(|edge| edge.from == node && DOCUMENT_RELATIONS.contains(&edge.relation.as_str()));
    Ok(graph
        .document_links(node)?
        .into_iter()
        .map(|(edge, _)| edge)
        .chain(waits)
        .filter(|edge| !leaving.contains(edge.id.as_str()))
        .collect())
}

/// What [`unfile`] came to: its operations, its summary, and what a person
/// should know of it.
type Unfiled = (Vec<ChangeOp>, String, Vec<&'static str>);

/// A filing taken back, its file moved into the folder of `inbox` it came from:
/// its node is held there again, meant for the place it was meant for, and says
/// nothing of itself (E04-REQ-09). What filing wrote from the text goes, and
/// what a later save wrote; what a person wrote since stays. Without `filed`
/// nobody knows what filing changed: then all goes that the text says too, so
/// that no word of it is left. Whether the node carries `keeper:written` is left
/// as it is: a mark taken away meanwhile is no undo's to bring back
/// ([`admits_mark`]).
pub(in crate::ui) fn unfile(
    graph: &Graph<'_>,
    overlay: &Overlay,
    (entry, folder): (&str, &str),
    filed: Option<&GraphFiledVm>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Unfiled, String> {
    let lineage = graph.lying_in(entry, Some(folder))?;
    let ([item, folders @ ..], Some(root)) = (lineage.as_slice(), lineage.last()) else {
        return Err(NOT_HERE_YET.to_owned());
    };
    let path = path_of(&lineage);
    if !in_the_inbox(&path) {
        return Err("This item does not lie in the inbox.".to_owned());
    }
    // No node ever stood for it: there is nothing to take back.
    let Some(node) = graph.bound(overlay, entry)? else {
        return Err(UNCHANGED.to_owned());
    };
    let mut tags = tags_here(graph, &node)?;
    let mut now = current(graph, overlay, &node.id)?;
    editable(&now)?;
    connectable(overlay, &now)?;
    now.node = overlay.waited(now.node, &mut tags);
    let place = (item, folders, lineage.as_slice());
    let mut ops = placed(graph, overlay, &now, place, Before::Any, mint)?;
    let mut notes = Vec::new();
    notes.extend(meant_again(graph, overlay, &now, filed, &mut ops, mint)?);

    let held = &now.node.properties;
    let marked = held.get(INTEGRITY) == Some(&json!(UNTRUSTED));
    let unknown = GraphFiledVm::default();
    let filed = filed.unwrap_or(&unknown);
    let mut op = update(&now);
    if let ChangeOp::UpdateNode { set_properties, .. } = &mut op {
        if !marked {
            set_properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
        }
    }
    // Under the mark no word of the text was ever let out: there is none to take
    // back, and what the node says is a person's.
    let rules = graph.document_rules(overlay, &root.id)?;
    let says = words(graph, item, &path, &rules).filter(|_| !marked);
    if !marked && says.is_none() && !item.dir && markdown(&item.name) {
        notes.push(WORDS_LEFT);
    }
    let says = says.unwrap_or_default();
    let (was, is) = if marked {
        (DocumentFacts::default(), DocumentFacts::default())
    } else {
        taken_back(&now.node, item, filed, &says)
    };
    let links: BTreeSet<String> = says
        .links
        .iter()
        .filter_map(|link| {
            let to = target_of(graph, overlay, &root.id, link).ok()??;
            Some(format!("{} {to}", link.relation))
        })
        .collect();
    for edge in links_from(graph, overlay, &node.id)? {
        let texts = filed.made.contains(&edge.id)
            || links.contains(&format!("{} {}", edge.relation, edge.to));
        if texts && !filed.had.contains(&edge.id) && ops.len() < MAX_EDIT {
            ops.push(archived(graph, overlay, &edge)?);
        }
    }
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
    let summary = format!("Put {} back into the inbox", quoted(&item.name));
    Ok((ops, summary, notes))
}

/// Tie `now` to the places it was meant for before it was filed, by the edges it
/// had where they are still there; what to say of a place that is not.
fn meant_again(
    graph: &Graph<'_>,
    overlay: &Overlay,
    now: &Current,
    filed: Option<&GraphFiledVm>,
    ops: &mut Vec<ChangeOp>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Option<&'static str>, String> {
    let node = now.node.id.as_str();
    let leaving = overlay.archived_edges();
    let left = graph.edges_left((node, None), TARGET, &leaving)?;
    let targets: Vec<String> = match filed {
        Some(filed) => filed.targets.clone(),
        None => {
            // The one place it was ever meant for: of several nobody can say
            // which it was.
            let places: BTreeSet<&String> = left.iter().map(|edge| &edge.to).collect();
            let one = places.len() == 1;
            places.into_iter().filter(|_| one).cloned().collect()
        }
    };
    let stands: BTreeSet<String> = graph
        .target_edges(node)?
        .into_iter()
        .chain(overlay.created_edges())
        .chain(graph.coming_back(overlay)?)
        .filter(|edge| {
            edge.from == node && edge.relation == TARGET && !leaving.contains(edge.id.as_str())
        })
        .map(|edge| edge.to)
        .collect();
    let mut note = None;
    for target in targets.iter().filter(|target| !stands.contains(*target)) {
        let again = match left.iter().find(|edge| edge.to == *target) {
            Some(edge) => restored(graph, overlay, edge),
            None => {
                let from = (node, Some(now.lifecycle_revision.clone()));
                meant_for(graph, overlay, from, target, mint)
            }
        };
        match again {
            Ok(op) => ops.push(op),
            Err(why) => {
                tracing::info!(%why, "graph: an item's place is not there any more");
                note = Some(PLACE_GONE);
            }
        }
    }
    Ok(note)
}

/// What `node` holds by its text, from its filing or a save since (`says`), and
/// what stood there before: a field a person wrote since is in neither.
fn taken_back(
    node: &NodeRow,
    item: &Entry,
    filed: &GraphFiledVm,
    says: &DocumentFacts,
) -> (DocumentFacts, DocumentFacts) {
    let (gave, before) = (&filed.gave, &filed.was);
    let mut was = DocumentFacts::default();
    let mut is = DocumentFacts {
        title: before
            .title
            .clone()
            .unwrap_or_else(|| plain_title(&item.name, item.dir)),
        ..DocumentFacts::default()
    };
    was.title = if gave.title.as_deref() == Some(node.title.as_str()) || says.title == node.title {
        node.title.clone()
    } else {
        is.title.clone()
    };
    is.description.clone_from(&before.description);
    let texts = [&gave.description, &says.description];
    was.description = if node.description.is_some() && texts.contains(&&node.description) {
        node.description.clone()
    } else {
        is.description.clone()
    };
    was.tags = gave
        .tags
        .iter()
        .chain(&says.tags)
        .filter(|tag| !before.tags.contains(tag))
        .cloned()
        .collect();
    let held = |key: &str| node.properties.get(key);
    let keys: BTreeSet<&String> = gave
        .properties
        .keys()
        .chain(says.properties.keys())
        .filter(|key| of_the_text(key))
        .collect();
    for key in keys {
        let (given, said) = (gave.properties.get(key), says.properties.get(key));
        if key == EXTRA {
            let old = before.properties.get(key).and_then(Value::as_object);
            let mut from = Map::new();
            let mut to = Map::new();
            let names = [given, said]
                .into_iter()
                .filter_map(|map| map?.as_object())
                .flatten();
            for (name, value) in names {
                if held(key).and_then(|held| held.get(name)) == Some(value) {
                    from.insert(name.clone(), value.clone());
                    if let Some(old) = old.and_then(|old| old.get(name)) {
                        to.insert(name.clone(), old.clone());
                    }
                }
            }
            was.properties.insert(key.clone(), Value::Object(from));
            is.properties.insert(key.clone(), Value::Object(to));
        } else if held(key).is_some() && (held(key) == given || held(key) == said) {
            was.properties
                .extend(held(key).map(|value| (key.clone(), value.clone())));
            is.properties.extend(
                before
                    .properties
                    .get(key)
                    .map(|value| (key.clone(), value.clone())),
            );
        }
    }
    (was, is)
}
