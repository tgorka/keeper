//! A person's two acts on topics (graph-modules 8.3, D-71): a new topic, and a
//! page moved from one topic to another. Each is one change.
//!
//! A topic is a collection whose `keeper:tag` names what it gathers (D-58), so
//! a page moves by its tags alone: no file, folder or edge of it is touched,
//! and the same edit the other way round puts it back.

use std::collections::BTreeSet;

use keeper_graph_api::GraphEditVm;
use serde_json::{json, Map, Value};

use super::{connectable, current, editable, quoted, Graph, Overlay, ReadError, CONTAINS, SENDING};
use crate::protocol::change::ChangeOp;
use crate::protocol::file_ref::PROFILE_VERSION;
use crate::protocol::okf::{MAX_TAG_LEVELS, MODULE, PRIORITY, PRIORITY_MAX, TAG};
use crate::protocol::tag::normalise;
use crate::river::{defined_tag, Reader};

/// Said where a topic would stand at a third level.
pub const PLAIN_TAG: &str = "A topic has at most two levels. A third one is a plain tag: \
     write it on the page itself.";
/// The profile version that has topics.
const SINCE: f64 = 3.0;
/// The module whose collection holds the topics.
const WIKI: &str = "wiki";
const NO_TAG: &str = "Not a tag: it needs a letter or a digit.";

fn said(error: ReadError) -> String {
    error.sentence()
}

fn levels(tag: &str) -> usize {
    tag.split('/').count()
}

/// Whether `tag` lies somewhere below `above`.
fn below(tag: &str, above: &str) -> bool {
    tag.strip_prefix(above)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Refused where the domain's profile has no topics yet.
fn profiled(graph: &Graph<'_>, reader: &Reader<'_>) -> Result<(), String> {
    let root = match reader.root().map_err(said)? {
        Some(root) => graph.node(root.id()).map_err(said)?,
        None => None,
    };
    let version = root.and_then(|root| root.properties.get(PROFILE_VERSION)?.as_f64());
    match version {
        Some(version) if version >= SINCE => Ok(()),
        version => Err(format!(
            "Topics need version {SINCE} of the graph's profile, and this drive has {}.",
            version.map_or_else(|| "none".to_owned(), |version| format!("version {version}"))
        )),
    }
}

/// The domain's topics as `(title, tag)`, those only a waiting edit makes too.
fn topics(reader: &Reader<'_>, overlay: &Overlay) -> Result<Vec<(String, String)>, String> {
    let mut topics: Vec<_> = reader
        .topics()
        .map_err(said)?
        .into_iter()
        .filter(|topic| !overlay.archiving(topic.id()))
        .filter_map(|topic| Some((topic.node.title, topic.node.tag?)))
        .collect();
    topics.extend(
        overlay
            .created_nodes()
            .into_iter()
            .filter_map(|node| Some((node.title.clone(), tag_of(&node.kind, &node.properties)?))),
    );
    Ok(topics)
}

/// The tag a node defines, when it is a topic.
fn tag_of(kind: &str, properties: &Map<String, Value>) -> Option<String> {
    let tag = properties.get(TAG).filter(|_| kind == "Collection")?;
    defined_tag(tag.as_str()?)
}

/// `add_topic`: its collection with its tag and priority, and the one edge that
/// holds it, as `(its id, the change, its summary)`.
pub(super) fn add(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphEditVm,
    mint: &mut dyn FnMut() -> String,
) -> Result<(String, Vec<ChangeOp>, String), String> {
    let GraphEditVm::AddTopic {
        parent,
        title,
        description,
        tag,
        priority,
    } = edit
    else {
        return Err("Not a topic.".to_owned());
    };
    let reader = Reader {
        graph,
        domain: graph.domain,
    };
    let holder = current(graph, overlay, parent)?;
    editable(&holder)?;
    connectable(overlay, &holder)?;
    profiled(graph, &reader)?;
    let holds = &holder.node;
    let above = tag_of(&holds.kind, &holds.properties);
    let wiki = holds.kind == "Collection" && holds.properties.get(MODULE) == Some(&json!(WIKI));
    match &above {
        Some(above) if levels(above) >= MAX_TAG_LEVELS => return Err(PLAIN_TAG.to_owned()),
        None if !wiki => {
            return Err("A topic is made in the wiki or in another topic.".to_owned());
        }
        _ => {}
    }
    let title = title.trim();
    if title.is_empty() {
        return Err("A topic needs a name.".to_owned());
    }
    let full = match (tag, &above) {
        (Some(tag), _) => tag.clone(),
        (None, Some(above)) => format!("{above}/{title}"),
        (None, None) => title.to_owned(),
    };
    let tag = normalise(&full).ok_or_else(|| NO_TAG.to_owned())?;
    if levels(&tag) > MAX_TAG_LEVELS {
        return Err(PLAIN_TAG.to_owned());
    }
    if tag.rsplit_once('/').map(|(up, _)| up) != above.as_deref() {
        return Err(match &above {
            Some(above) => format!(
                "The tag of a topic in {} is one level below {}.",
                quoted(&holds.title),
                quoted(above)
            ),
            None => format!(
                "The tag of a topic in {} is one level.",
                quoted(&holds.title)
            ),
        });
    }
    if let Some((has, _)) = topics(&reader, overlay)?.iter().find(|(_, t)| *t == tag) {
        return Err(format!(
            "{} has the tag {} already.",
            quoted(has),
            quoted(&tag)
        ));
    }
    let mut properties = Map::from_iter([(TAG.to_owned(), json!(tag))]);
    if let Some(priority) = priority {
        if i64::from(*priority) > PRIORITY_MAX {
            return Err(format!("A priority is a number from 0 to {PRIORITY_MAX}."));
        }
        properties.insert(PRIORITY.to_owned(), json!(priority));
    }
    let id = mint();
    let ops = vec![
        ChangeOp::CreateNode {
            id: id.clone(),
            kind: "Collection".to_owned(),
            title: title.to_owned(),
            description: description
                .as_deref()
                .map(str::trim)
                .filter(|sentence| !sentence.is_empty())
                .map(str::to_owned),
            properties,
        },
        ChangeOp::CreateEdge {
            id: mint(),
            from_id: parent.clone(),
            to_id: id.clone(),
            edge_type: CONTAINS.to_owned(),
            properties: Map::new(),
            from_lifecycle_revision: Some(holder.lifecycle_revision),
            to_lifecycle_revision: None,
        },
    ];
    Ok((id, ops, format!("Make the topic {}", quoted(title))))
}

/// `move_topic`: the tag that has `node_id` in the topic `from` replaced by
/// `to`, which a topic of the domain defines or has above it.
pub(super) fn move_page(
    graph: &Graph<'_>,
    overlay: &Overlay,
    node_id: &str,
    from: &str,
    to: &str,
) -> Result<(Vec<ChangeOp>, String), String> {
    let reader = Reader {
        graph,
        domain: graph.domain,
    };
    let now = current(graph, overlay, node_id)?;
    editable(&now)?;
    profiled(graph, &reader)?;
    if overlay.sending(node_id) {
        return Err(SENDING.to_owned());
    }
    let read = |tag: &str| normalise(tag).ok_or_else(|| NO_TAG.to_owned());
    let (from, to) = (read(from)?, read(to)?);
    let mut tags: BTreeSet<String> = graph
        .tags_of(node_id)
        .map_err(said)?
        .into_iter()
        .map(|(tag, _)| tag)
        .collect();
    // An edit joins the waiting ones never sent: the page's tags are theirs.
    overlay.waited(now.node.clone(), &mut tags);
    let leaves = if tags.contains(&from) {
        from
    } else {
        let mut placed = tags.iter().filter(|tag| below(tag, &from));
        match (placed.next(), placed.next()) {
            (Some(tag), None) => tag.clone(),
            (Some(one), Some(other)) => {
                return Err(format!(
                    "It is in that topic by {} and by {}: say which one goes.",
                    quoted(one),
                    quoted(other)
                ));
            }
            _ => return Err(format!("It has no tag {}.", quoted(&from))),
        }
    };
    if tags.contains(&to) {
        return Err(format!("It has the tag {} already.", quoted(&to)));
    }
    let topics = topics(&reader, overlay)?;
    if !topics.iter().any(|(_, tag)| *tag == to || below(&to, tag)) {
        return Err(format!(
            "No topic of this drive has the tag {}.",
            quoted(&to)
        ));
    }
    let (node_id, expected_revision) = (node_id.to_owned(), Some(now.revision));
    let summary = format!("Move to {}", quoted(&to));
    let ops = vec![
        ChangeOp::RemoveTag {
            node_id: node_id.clone(),
            tag: leaves,
            expected_revision: expected_revision.clone(),
        },
        ChangeOp::AddTag {
            node_id,
            tag: to,
            expected_revision,
        },
    ];
    Ok((ops, summary))
}

#[cfg(test)]
#[path = "topic_edits_tests.rs"]
mod tests;
