//! A place's rules (graph-modules E06 S5, D-92): what a person tells whoever
//! works there, as one `Guidance` node with its text and its one scope edge.
//!
//! A place has at most one node that is its own: a `Guidance` scoped to it and
//! to nothing else. That one is written, taken away and brought back; what else
//! holds there is named, for a change of it would reach other places.
//!
//! Nothing here makes a rule by itself: a text is written by the edit that
//! carries it, which a person asks for, or approves when a program did.

use std::collections::{BTreeMap, BTreeSet};

use keeper_graph_api::{EntryText, GraphRuleVm, GraphRulesFileVm, GraphRulesVm, MAX_RULES_CHARS};
use serde_json::{json, Map, Value};

use super::{
    connectable, current, editable, latest, object, quoted, text, Current, Graph, NodeRow, Overlay,
    ReadError,
};
use crate::protocol::change::ChangeOp;
use crate::protocol::file_ref;
use crate::protocol::generated::revision_text;
use crate::river::Reader;

/// The kind of a node that holds rules, and the relation to their places.
const GUIDANCE: &str = "Guidance";
const SCOPE: &str = "guidance_scope";
/// What the server sends of one domain's rules, all together: above it nobody
/// gets any (`contract-rules.md`), and an agent would go on without them.
const MOST_OF_A_DRIVE: usize = 256;
const BYTES_OF_A_DRIVE: usize = 512 * 1024;
/// The file whose text may be copied, by its name in lower case.
const FILE: &str = "agents.md";

/// Said of an edit after which the rules would be what they are.
pub const AS_THEY_ARE: &str = "These are its rules already.";
/// Said of rules written over others than those that were read.
pub const CHANGED: &str = "These rules were changed elsewhere since you opened them, so yours \
     are not saved. Copy what you typed, and open the rules again.";
const NO_STONE: &str = "Rules are written on a place: a folder, a topic or a module.";

fn said(error: ReadError) -> String {
    error.sentence()
}

/// A `Guidance` node that is, or was, scoped to a place, as this device's
/// waiting edits leave it.
pub(super) struct Rule {
    pub(super) id: String,
    title: String,
    active: bool,
    /// The place is the only one it is scoped to.
    alone: bool,
    /// Its text: the content's id, the revision the server accepted last, and
    /// what it says.
    pub(super) content: Option<(String, String, String)>,
    waiting: bool,
}

/// The text of a content's body, when it holds one itself.
fn inline(body: &Value) -> Option<&str> {
    body.get("inline_text").and_then(Value::as_str)
}

/// The rules scoped to `place`, by id.
pub(super) fn scoped(
    graph: &Graph<'_>,
    overlay: &Overlay,
    place: &str,
) -> Result<Vec<Rule>, ReadError> {
    let (gone, back) = (overlay.archived_edges(), overlay.restored_edges());
    let made = overlay.created_edges();
    // Every rule with an edge to the place, and each scope edge of those.
    let rows = graph.query(
        "SELECT e.id AS edge, e.to_id AS place, e.lifecycle AS holds, n.id AS id, \
           n.title AS title, n.lifecycle AS lifecycle \
         FROM kg_nodes n JOIN kg_edges e ON e.graph = n.graph AND e.from_id = n.id AND e.type = ?3 \
         WHERE n.graph = ?1 AND n.kind = ?4 AND n.merged_into_id IS NULL AND n.id IN \
           (SELECT from_id FROM kg_edges WHERE graph = ?1 AND to_id = ?2 AND type = ?3) \
         ORDER BY n.id, e.id",
        &[
            json!(graph.domain),
            json!(place),
            json!(SCOPE),
            json!(GUIDANCE),
        ],
    )?;
    let mut found: BTreeMap<String, (String, bool, BTreeSet<String>)> = BTreeMap::new();
    for row in &rows {
        let read = |key: &str| text(row, key).unwrap_or_default();
        let (edge, id) = (read("edge"), read("id"));
        let (_, _, places) = found.entry(id).or_insert_with(|| {
            (
                read("title"),
                read("lifecycle") == "active",
                BTreeSet::new(),
            )
        });
        let holds = match read("holds") == "active" {
            true => !gone.contains(edge.as_str()),
            false => back.contains(edge.as_str()),
        };
        if holds {
            places.insert(read("place"));
        }
    }
    for node in overlay.created_nodes() {
        if node.kind == GUIDANCE {
            found.insert(node.id, (node.title, true, BTreeSet::new()));
        }
    }
    for edge in made.iter().filter(|edge| edge.relation == SCOPE) {
        if let Some((_, _, places)) = found.get_mut(&edge.from) {
            places.insert(edge.to.clone());
        }
    }
    let ids: Vec<String> = found
        .iter()
        .filter(|(_, (_, _, places))| places.contains(place))
        .map(|(id, _)| id.clone())
        .collect();
    let mut contents = contents(graph, overlay, &ids)?;
    let changes = lifecycles(overlay);
    Ok(ids
        .into_iter()
        .filter_map(|id| {
            let (title, active, places) = found.remove(&id)?;
            let changed = changes.get(id.as_str());
            let (content, written) = contents.remove(&id).unwrap_or_default();
            Some(Rule {
                title,
                active: changed.copied().unwrap_or(active),
                alone: places.len() == 1,
                content,
                waiting: written || changed.is_some(),
                id,
            })
        })
        .collect())
}

/// Whether the edits waiting to sync leave a node active, by node: of those
/// they make, archive or bring back.
fn lifecycles(overlay: &Overlay) -> BTreeMap<&str, bool> {
    let ops = overlay.open_ops().into_iter();
    ops.filter_map(|(op, _)| match op {
        ChangeOp::CreateNode { id, .. } | ChangeOp::UnarchiveNode { id, .. } => {
            Some((id.as_str(), true))
        }
        ChangeOp::ArchiveNode { id, .. } => Some((id.as_str(), false)),
        _ => None,
    })
    .collect()
}

/// The text of each of `nodes`, and whether an edit of it waits.
type Contents = BTreeMap<String, (Option<(String, String, String)>, bool)>;

fn contents(graph: &Graph<'_>, overlay: &Overlay, nodes: &[String]) -> Result<Contents, ReadError> {
    let rows = graph.query(
        "SELECT id, owner_node_id, revision, body FROM kg_contents \
         WHERE graph = ?1 AND owner_node_id IN (SELECT value FROM json_each(?2)) ORDER BY id",
        &[json!(graph.domain), json!(json!(nodes).to_string())],
    )?;
    let mut out = Contents::new();
    let mut take = |owner: &str, id: &str, revision: String, body: &Value, waits: bool| {
        let Some(says) = inline(body).filter(|_| nodes.iter().any(|node| node == owner)) else {
            return;
        };
        let (held, waiting) = out.entry(owner.to_owned()).or_default();
        // A rule has one text; of several the first is what is written here.
        match held {
            Some((first, _, text)) if first == id => says.clone_into(text),
            Some(_) => return,
            None => *held = Some((id.to_owned(), revision, says.to_owned())),
        }
        *waiting |= waits;
    };
    for row in &rows {
        let (Some(id), Some(owner)) = (text(row, "id"), text(row, "owner_node_id")) else {
            continue;
        };
        let revision = row.get("revision").and_then(revision_text);
        let accepted = overlay.accepted(|moves| &moves.contents, &id);
        let revision = latest(&revision.unwrap_or_default(), accepted);
        take(
            &owner,
            &id,
            revision,
            &json!(object(row.get("body"))),
            false,
        );
    }
    for (op, _) in overlay.open_ops() {
        match op {
            ChangeOp::CreateContent {
                id,
                owner_node_id,
                body,
            } => take(owner_node_id, id, "1".to_owned(), body, true),
            ChangeOp::UpdateContent {
                id,
                owner_node_id,
                expected_revision,
                body,
            } => take(owner_node_id, id, expected_revision.clone(), body, true),
            _ => {}
        }
    }
    Ok(out)
}

/// The one of `rules` that is the place's own: the active one, else the one
/// that was taken away last, which is brought back before another is made.
fn own(rules: Vec<Rule>) -> (Option<Rule>, Vec<Rule>) {
    let (mut own, mut others): (Vec<Rule>, Vec<Rule>) =
        rules.into_iter().partition(|rule| rule.alone);
    let at = own.iter().position(|rule| rule.active);
    let mine = match at {
        Some(at) => Some(own.remove(at)),
        None => own.pop(),
    };
    others.extend(own);
    others.retain(|rule| rule.active);
    (mine, others)
}

/// Why no rules are written on `at`.
fn refused(at: &Current) -> Result<(), String> {
    editable(at)?;
    match at.node.kind == "Collection" {
        true => Ok(()),
        false => Err(NO_STONE.to_owned()),
    }
}

/// `set_rules`: the change that leaves the rules of `place` as `rules` says, and
/// its summary.
pub(super) fn set(
    graph: &Graph<'_>,
    overlay: &Overlay,
    place: &str,
    rules: &str,
    before: Option<&str>,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Option<String>, Vec<ChangeOp>, String), String> {
    let at = current(graph, overlay, place)?;
    refused(&at)?;
    let long = rules.chars().count();
    if long > MAX_RULES_CHARS {
        return Err(format!(
            "These rules have {long} characters, and {MAX_RULES_CHARS} is the most a place can \
             have. Nothing was saved."
        ));
    }
    let mut all = scoped(graph, overlay, place).map_err(said)?;
    // The way back from taking them away leads to that very node, also where
    // another device has written some meanwhile.
    let taken = all.iter().position(|rule| {
        let says = rule.content.as_ref().map(|(_, _, text)| text.as_str());
        rule.alone && !rule.active && before == Some("") && says == Some(rules)
    });
    let own = match taken {
        Some(at) => Some(all.swap_remove(at)),
        None => own(all).0,
    };
    let standing = own
        .as_ref()
        .filter(|rule| rule.active)
        .and_then(|rule| rule.content.as_ref())
        .map_or("", |(_, _, text)| text.as_str());
    let blank = rules.trim().is_empty();
    let rules = if blank { "" } else { rules };
    if rules == standing {
        return Err(AS_THEY_ARE.to_owned());
    }
    if before.is_some_and(|before| before != standing) {
        return Err(CHANGED.to_owned());
    }
    if !blank {
        fits(graph, own.as_ref(), rules)?;
    }
    let on = quoted(&at.node.title);
    let Some(own) = own else {
        connectable(overlay, &at)?;
        let id = mint();
        let ops = vec![
            ChangeOp::CreateNode {
                id: id.clone(),
                kind: GUIDANCE.to_owned(),
                title: format!("Rules of {}", at.node.title),
                description: None,
                properties: Map::new(),
            },
            written(mint(), &id, rules),
            ChangeOp::CreateEdge {
                id: mint(),
                from_id: id.clone(),
                to_id: place.to_owned(),
                edge_type: SCOPE.to_owned(),
                properties: Map::new(),
                from_lifecycle_revision: None,
                to_lifecycle_revision: Some(at.lifecycle_revision),
            },
        ];
        return Ok((Some(id), ops, format!("Write the rules of {on}")));
    };
    let node = current(graph, overlay, &own.id)?;
    let (id, expected_revision) = (own.id, node.revision);
    if blank {
        let archive = ChangeOp::ArchiveNode {
            id,
            expected_revision,
        };
        return Ok((None, vec![archive], format!("Take away the rules of {on}")));
    }
    let mut ops = Vec::new();
    if !own.active {
        ops.push(ChangeOp::UnarchiveNode {
            id: id.clone(),
            expected_revision,
        });
    }
    match own.content {
        Some((_, _, text)) if text == rules => {}
        Some((content, revision, _)) => ops.push(ChangeOp::UpdateContent {
            id: content,
            owner_node_id: id,
            expected_revision: revision,
            body: json!({"inline_text": rules}),
        }),
        None => ops.push(written(mint(), &id, rules)),
    }
    let summary = match own.active {
        true => format!("Change the rules of {on}"),
        false => format!("Write the rules of {on}"),
    };
    Ok((None, ops, summary))
}

/// Refused where the drive's rules would be more with `text`, in the place of
/// what `own` says, than its server sends.
fn fits(graph: &Graph<'_>, own: Option<&Rule>, text: &str) -> Result<(), String> {
    let rows = graph.query(
        "SELECT COUNT(DISTINCT n.id) AS n, \
           COALESCE(SUM(octet_length(json_extract(c.body, '$.inline_text'))), 0) AS bytes \
         FROM kg_nodes n JOIN kg_contents c ON c.graph = n.graph AND c.owner_node_id = n.id \
         WHERE n.graph = ?1 AND n.kind = ?2 AND n.lifecycle = 'active' AND n.id <> ?3",
        &[
            json!(graph.domain),
            json!(GUIDANCE),
            json!(own.map_or("", |rule| rule.id.as_str())),
        ],
    );
    let rows = rows.map_err(said)?;
    let read = |key: &str| {
        let value = rows.first().and_then(|row| row.get(key)?.as_u64());
        value.and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
    };
    if read("n") < MOST_OF_A_DRIVE && read("bytes") + text.len() <= BYTES_OF_A_DRIVE {
        return Ok(());
    }
    Err(format!(
        "This drive has room for {MOST_OF_A_DRIVE} rules of {} KB together, and these do not fit \
         any more. Shorten or take away others first. Nothing was saved.",
        BYTES_OF_A_DRIVE / 1024
    ))
}

fn written(id: String, owner: &str, text: &str) -> ChangeOp {
    ChangeOp::CreateContent {
        id,
        owner_node_id: owner.to_owned(),
        body: json!({"inline_text": text}),
    }
}

/// What the rules of `place` say now, with this device's edits that wait.
///
/// # Errors
/// The place is not here, or its rows cannot be read.
pub(crate) fn read(
    graph: &Graph<'_>,
    overlay: &Overlay,
    place: &str,
) -> Result<GraphRulesVm, String> {
    let at = current(graph, overlay, place)?;
    let (own, others) = own(scoped(graph, overlay, place).map_err(said)?);
    let written = own.filter(|rule| rule.active).and_then(|rule| {
        let (_, _, text) = rule.content?;
        Some(GraphRuleVm {
            id: rule.id,
            title: rule.title,
            text,
            waiting: rule.waiting,
        })
    });
    Ok(GraphRulesVm {
        ok: true,
        written,
        others: others.into_iter().map(|rule| rule.title).collect(),
        file: file(graph, &at.node).map_err(said)?,
        most: u32::try_from(MAX_RULES_CHARS).unwrap_or(u32::MAX),
        why: refused(&at).err(),
    })
}

/// `file` with what it says, or why that cannot be copied.
pub(crate) fn copied(file: GraphRulesFileVm, read: EntryText) -> GraphRulesFileVm {
    let (text, unread) = match read {
        EntryText::Text(text) => (Some(text), None),
        EntryText::NotText => (None, Some(format!("{} is no text.", file.name))),
        EntryText::TooLarge => (None, Some(format!("{} is too large to copy.", file.name))),
        EntryText::Unreadable(why) => (
            None,
            Some(format!("{} could not be read: {why}.", file.name)),
        ),
    };
    GraphRulesFileVm {
        text,
        unread,
        ..file
    }
}

/// The `AGENTS.md` in the folder `place` stands for.
fn file(graph: &Graph<'_>, place: &NodeRow) -> Result<Option<GraphRulesFileVm>, ReadError> {
    let Some(folder) = folder(graph, place)? else {
        return Ok(None);
    };
    let rows = graph.query(
        "SELECT id, name FROM files_entries WHERE domain = ?1 AND parent_id = ?2 AND id <> ?2 \
           AND kind = 'file' AND lifecycle = 'live' AND lower(name) = ?3 ORDER BY name LIMIT 1",
        &[json!(graph.domain), json!(folder), json!(FILE)],
    );
    let rows = match rows {
        // A graph alone, without the drive's files.
        Err(ReadError::NotHere) => return Ok(None),
        rows => rows?,
    };
    Ok(rows.first().and_then(|row| {
        Some(GraphRulesFileVm {
            entry_id: text(row, "id")?,
            name: text(row, "name")?,
            text: None,
            unread: None,
        })
    }))
}

/// The entry of the folder `place` stands for: its own, and for the root of the
/// graph that of the domain's one drive.
fn folder(graph: &Graph<'_>, place: &NodeRow) -> Result<Option<String>, ReadError> {
    if let Some(target) = file_ref::named(&place.image_with_kind()) {
        return Ok((target.domain == graph.domain).then_some(target.entry_id));
    }
    let reader = Reader {
        graph,
        domain: graph.domain,
    };
    if reader.root()?.is_none_or(|root| root.id() != place.id) {
        return Ok(None);
    }
    let sql = "SELECT json_extract(d.value, '$.root_id') AS id FROM files_head h, \
         json_each(h.drives) d WHERE h.id = ?1";
    match graph.query(sql, &[json!(graph.domain)]) {
        Ok(rows) => Ok(match rows.as_slice() {
            [one] => text(one, "id"),
            _ => None,
        }),
        Err(ReadError::NotHere) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
