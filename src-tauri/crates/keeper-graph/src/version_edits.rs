//! What a person says of a file's versions and of its variants (graph-modules
//! E09 S3, D-90).
//!
//! **A name** stands in `keeper:versions` of the file's node, at a revision the
//! file had. One edit changes one entry of that list and leaves every other as it
//! is, over the list the server has now: where another device named a version
//! meanwhile the change is refused by its revision, and asked for again it is
//! planned over both.
//!
//! **A variant** is a file of its own whose node is tied to the main file's by
//! `keeper:variant_of`. A tie leads to a main file and never to a variant, so there
//! is no chain. The tie holds as long as the main file is on the map.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use super::entry_edits::{add, Adding, INTEGRITY, UNTRUSTED};
use super::{
    connectable, current, editable, find, quoted, text, update, Current, Graph, NodeRow, Overlay,
    UNCHANGED,
};
use crate::protocol::change::ChangeOp;
use crate::protocol::file_ref;
use crate::protocol::locator;
use crate::protocol::okf::{
    admits_versions, MAX_VERSION_NAMES, MAX_VERSION_NAME_CHARS, VARIANT_OF, VERSIONS,
};
use keeper_files_api::drive_file::is_a_saved_panel;

/// Said of a name that was taken away: what it kept is kept by it no more.
pub const UNNAMED: &str =
    "Without a name this version may be removed, as any other old version may.";
/// Why the names are not changed among a node's other properties.
pub const NAMES_ELSEWHERE: &str = "Set beside each version of the file.";
/// Said to whoever is not the person at keeper's own window.
pub const NAMES_STAY: &str = "Only a person takes the name of a version away or gives another in \
     its place, in keeper's own window.";

/// Said to one of them where the node is another here than where the change is meant for.
pub const NAMES_UNSEEN: &str = "This device does not have this node as it is there, so nobody can \
     say here which names of versions it has: try again once it is synced.";
/// Said where another device was first: what it changed stands, and is not written over.
pub const NAMES_MOVED: &str =
    "This file was changed on the map from another device a moment ago, so \
     its names were left as they are. Look at them and press again.";

const NO_NAMES: &str = "This drive does not know names for versions yet.";
const NO_VARIANTS: &str = "This drive does not know variants yet.";
const UNREADABLE: &str =
    "The names of this file's versions are written in a way this keeper cannot read, so none of \
     them is changed.";
const NO_NAME: &str = "This version has no name.";
const ELSEWHERE: &str = "This name stands on an older node of the file, which nobody changes any \
     more: it stays, and so does its version.";
const NO_VERSION: &str = "This device does not know such a version of this file yet: try again in \
     a moment.";
const ONLY_FILES: &str = "Only a file of a drive has variants.";

/// Two names that differ in case alone are one, as the contract compares them.
fn same(one: &str, other: &str) -> bool {
    let lower = |name: &str| -> Vec<char> { name.chars().flat_map(char::to_lowercase).collect() };
    lower(one) == lower(other)
}

fn in_use(name: &str) -> String {
    format!(
        "Another version of this file has the name {} already.",
        quoted(name)
    )
}

/// `name` as it is kept, or why no version may have it.
fn admitted(name: &str) -> Result<&str, String> {
    let name = name.trim();
    let long = name.chars().count();
    if name.is_empty() {
        Err("A version's name cannot be empty.".to_owned())
    } else if long > MAX_VERSION_NAME_CHARS {
        Err(format!(
            "A version's name has at most {MAX_VERSION_NAME_CHARS} characters, and this one has \
             {long}."
        ))
    } else if name.chars().any(char::is_control) {
        Err("A version's name is one line of plain text.".to_owned())
    } else {
        Ok(name)
    }
}

/// `list` with the entry at `revision` named `name`, or without it: the list and
/// what was done, or why not. Every other entry stays as it is, where it is.
fn with_name(
    mut list: Vec<Value>,
    revision: &str,
    name: Option<&str>,
) -> Result<(Vec<Value>, String), String> {
    let at = list.iter().position(|entry| entry["revision"] == revision);
    let named = |at: usize| list[at]["name"].as_str().unwrap_or_default().to_owned();
    let Some(name) = name else {
        let at = at.ok_or_else(|| NO_NAME.to_owned())?;
        let was = named(at);
        list.remove(at);
        return Ok((list, format!("Take the name {} away", quoted(&was))));
    };
    let name = admitted(name)?;
    let used = |(i, entry): (usize, &Value)| {
        Some(i) != at && entry["name"].as_str().is_some_and(|had| same(had, name))
    };
    if let Some(at) = list.iter().enumerate().position(used) {
        return Err(in_use(&named(at)));
    }
    let done = match at {
        Some(at) => {
            let was = named(at);
            if was == name {
                return Err(UNCHANGED.to_owned());
            }
            list[at] = json!({"revision": revision, "name": name});
            format!("Rename the version {} to {}", quoted(&was), quoted(name))
        }
        None if list.len() >= MAX_VERSION_NAMES => {
            return Err(format!(
                "A file has at most {MAX_VERSION_NAMES} versions with a name: take one name away \
                 first."
            ));
        }
        None => {
            list.push(json!({"revision": revision, "name": name}));
            format!("Name a version {}", quoted(name))
        }
    };
    Ok((list, done))
}

/// `name_version`: the node it makes when the file had none, the change and its
/// summary.
pub(super) fn name(
    graph: &Graph<'_>,
    overlay: &Overlay,
    (entry, revision): (&str, &str),
    name: Option<&str>,
    mint: &mut dyn FnMut() -> String,
) -> Result<(Option<String>, Vec<ChangeOp>, String), String> {
    if !graph.declares(VERSIONS) {
        return Err(NO_NAMES.to_owned());
    }
    // A name at a revision the file never had would keep nothing. Which it had
    // only the server knows, but none is past the one it has now.
    if !graph.entry_reached(entry, revision) {
        return Err(NO_VERSION.to_owned());
    }
    let bound = graph.bound(overlay, entry)?;
    // Names are shown from every node of the file; this edit is of its own node.
    for (at, had) in graph.names_elsewhere(entry, bound.as_ref().map(|node| node.id.as_str()))? {
        if at == revision {
            return Err(ELSEWHERE.to_owned());
        }
        if name.is_some_and(|name| same(&had, name.trim())) {
            return Err(in_use(&had));
        }
    }
    let before = match &bound {
        None => None,
        // An edit waiting to sync that sets the list is what this one joins.
        Some(node) => match overlay.waiting_property(&node.id, VERSIONS) {
            Some(waiting) => waiting,
            None => node.properties.get(VERSIONS).cloned(),
        },
    };
    let list = match before {
        None => Vec::new(),
        Some(list) if admits_versions(&list) => list.as_array().cloned().unwrap_or_default(),
        Some(_) => return Err(UNREADABLE.to_owned()),
    };
    let (list, summary) = with_name(list, revision, name)?;
    let value = Value::Array(list);
    if !admits_versions(&value) {
        return Err(NO_VERSION.to_owned());
    }
    if let Some(node) = bound {
        let now = current(graph, overlay, &node.id)?;
        editable(&now)?;
        let mut op = update(&now);
        if let ChangeOp::UpdateNode {
            set_properties,
            remove_properties,
            ..
        } = &mut op
        {
            if value.as_array().is_some_and(Vec::is_empty) {
                remove_properties.push(VERSIONS.to_owned());
            } else {
                set_properties.insert(VERSIONS.to_owned(), value);
            }
        }
        return Ok((None, vec![op], summary));
    }
    let adding = Adding {
        entry,
        text: None,
        target: None,
        written: false,
        said: None,
        variant_of: None,
    };
    let mut added = add(graph, overlay, &adding, mint)?;
    for op in &mut added.ops {
        if let ChangeOp::CreateNode { id, properties, .. } = op {
            if Some(&*id) == added.node.as_ref() {
                properties.insert(VERSIONS.to_owned(), value.clone());
            }
        }
    }
    Ok((added.node, added.ops, summary))
}

impl Graph<'_> {
    /// The names on nodes that stand for file `entry` beside its own node `own`, each
    /// with its revision: an archived one, or one merged into another's.
    fn names_elsewhere(
        &self,
        entry: &str,
        own: Option<&str>,
    ) -> Result<Vec<(String, String)>, String> {
        let rows = self
            .query(
                &format!(
                    "SELECT id, json_extract(properties, '$.\"{VERSIONS}\"') AS names FROM kg_nodes \
                     WHERE graph = ?1 AND kind = 'Resource' \
                     AND instr(properties, '{VERSIONS}') > 0 AND json_valid(properties) \
                     AND json_extract(properties, '$.\"$locator\".locator') = ?2"
                ),
                &[
                    json!(self.domain),
                    json!(file_ref::text(self.domain, entry)),
                ],
            )
            .map_err(|e| e.sentence())?;
        let lists = rows
            .iter()
            .filter(|row| text(row, "id").as_deref() != own)
            .filter_map(|row| serde_json::from_str::<Value>(&text(row, "names")?).ok())
            .filter(admits_versions);
        let entry = |one: &Value| {
            let of = |key: &str| one[key].as_str().map(str::to_owned);
            Some((of("revision")?, of("name")?))
        };
        Ok(lists
            .flat_map(|list| list.as_array().cloned().unwrap_or_default())
            .filter_map(|one| entry(&one))
            .collect())
    }

    /// The nodes `from` is a variant of: active ones, by an edge that stands or
    /// that an edit waiting to sync makes, and none it takes away.
    fn mains(&self, overlay: &Overlay, from: &str) -> Result<Vec<String>, String> {
        let leaving = overlay.archived_edges();
        let rows = self
            .query(
                "SELECT e.id AS id, e.to_id AS main FROM kg_edges e \
                 JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
                 WHERE e.graph = ?1 AND e.from_id = ?2 AND e.type = ?3 \
                 AND e.lifecycle = 'active' AND n.lifecycle = 'active' \
                 AND n.merged_into_id IS NULL AND e.to_id <> e.from_id ORDER BY e.id",
                &[json!(self.domain), json!(from), json!(VARIANT_OF)],
            )
            .map_err(|e| e.sentence())?;
        let mut mains: Vec<String> = rows
            .iter()
            .filter(|row| text(row, "id").is_some_and(|id| !leaving.contains(id.as_str())))
            .filter_map(|row| text(row, "main"))
            .collect();
        mains.extend(
            overlay
                .created_edges()
                .into_iter()
                .filter(|edge| edge.from == from && edge.relation == VARIANT_OF)
                .map(|edge| edge.to),
        );
        Ok(mains)
    }

    /// The main file of `node`: what it is a variant of, and that again, as far as
    /// it goes; itself where it is none. A main file that is gone is none.
    fn main_of(&self, overlay: &Overlay, node: &str) -> Result<Current, String> {
        let mut seen = BTreeSet::from([node.to_owned()]);
        let mut at = node.to_owned();
        while let Some(main) = self.mains(overlay, &at)?.into_iter().next() {
            // Two that name each other: neither is more the main one.
            if overlay.archiving(&main) || !seen.insert(main.clone()) {
                break;
            }
            at = main;
        }
        current(self, overlay, &at)
    }
}

/// A new file's tie to the main file of `of`, the node it was copied from.
pub(super) struct Variant {
    main: Current,
    /// What it was copied from is outside content, so it is as well.
    pub(super) untrusted: bool,
}

impl Variant {
    /// The tie of a file made from `of`, or why there is none.
    pub(super) fn of(graph: &Graph<'_>, overlay: &Overlay, of: &str) -> Result<Self, String> {
        if !graph.declares(VARIANT_OF) {
            return Err(NO_VARIANTS.to_owned());
        }
        let copied = find(graph, overlay, of)
            .map_err(|e| e.sentence())?
            .ok_or_else(|| super::NO_NODE.to_owned())?;
        let main = graph.main_of(overlay, of)?;
        editable(&main)?;
        connectable(overlay, &main)?;
        for node in [&copied, &main.node] {
            if !is_a_file(node) {
                return Err(ONLY_FILES.to_owned());
            }
        }
        // A saved panel is outside content by its name, which the copy may not have,
        // and its node need not say so.
        let mut untrusted = copied.properties.get(INTEGRITY) == Some(&json!(UNTRUSTED));
        for entry in graph.entries_of(of).map_err(|e| e.sentence())? {
            let file = graph.entry(&entry)?;
            untrusted |= file.is_some_and(|file| is_a_saved_panel(&file.name));
        }
        Ok(Self { untrusted, main })
    }

    /// Whether `node` is the main file itself.
    pub(super) fn is(&self, node: &str) -> bool {
        self.main.node.id == node
    }

    /// Whether `node` is tied so already.
    pub(super) fn holds(
        &self,
        graph: &Graph<'_>,
        overlay: &Overlay,
        node: &str,
    ) -> Result<bool, String> {
        Ok(graph.mains(overlay, node)?.contains(&self.main.node.id))
    }

    /// The edge from the node `from`, made in this change unless `lifecycle`
    /// names its revision.
    pub(super) fn tie(
        &self,
        (from, lifecycle): (&str, Option<String>),
        mint: &mut dyn FnMut() -> String,
    ) -> ChangeOp {
        ChangeOp::CreateEdge {
            id: mint(),
            from_id: from.to_owned(),
            to_id: self.main.node.id.clone(),
            edge_type: VARIANT_OF.to_owned(),
            properties: Map::new(),
            from_lifecycle_revision: lifecycle,
            to_lifecycle_revision: Some(self.main.lifecycle_revision.clone()),
        }
    }
}

/// Whether `node` stands for a file of a drive.
fn is_a_file(node: &NodeRow) -> bool {
    names_a_file(&node.kind, &node.properties)
}

/// [`is_a_file`], of a node's `kind` and `properties`.
pub(crate) fn names_a_file(kind: &str, properties: &Map<String, Value>) -> bool {
    let named = properties
        .get(locator::MEMBER)
        .and_then(|named| named.get("locator"))
        .and_then(Value::as_str);
    kind == "Resource" && named.is_some_and(|named| file_ref::parse(named).is_some())
}

/// What a person is shown of property `key`, held as the JSON `text`, when it is
/// the names of a file's versions: `sent, signed`.
pub(crate) fn shown_of(key: &str, text: &str) -> Option<String> {
    let value = (key == VERSIONS).then(|| serde_json::from_str::<Value>(text).ok())??;
    let list = value.as_array().filter(|_| admits_versions(&value))?;
    let names: Vec<&str> = list.iter().filter_map(|one| one["name"].as_str()).collect();
    Some(names.join(", "))
}
