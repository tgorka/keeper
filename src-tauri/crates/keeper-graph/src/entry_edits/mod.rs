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
//! An item in `inbox` may be tied to the place it is meant for
//! (`keeper:target`), and a note begun in keeper's own editor gets the mark
//! `keeper:written`, by the contract's rules and only with the node it is
//! made with (D-59, D-64: [`marked`]).
//!
//! Filing gives such an item its place ([`file`]) and can be taken back
//! ([`unfile`]), D-74. Neither has a word in `keeper:written`: the mark says
//! whose bytes a file holds, a move changes none, and once taken away it never
//! comes back ([`admits_mark`]).
//!
//! The manifest is read from the same replica (`files_entries`), never from
//! the caller.

mod add;
mod archive;
mod filing;
mod sync;

use std::collections::BTreeSet;

use keeper_files_api::drive_file::{in_a_zone, is_an_inbox, is_untrusted, DEFAULT_UNTRUSTED};
use keeper_files_api::names::fold;
use keeper_files_api::outside::is_a_saved_panel;
use keeper_graph_api::EntryText;
use keeper_runtime_api::FileAt;
use serde_json::{json, Map, Value};

use super::{
    collection_node, connectable, current, editable, text, Current, EdgeRow, Graph, NodeRow,
    Overlay, CONTAINS, PROFILE_NODES,
};
use crate::protocol::change::ChangeOp;
use crate::protocol::generated::revision_text;
use crate::protocol::okf::{later_key, title as okf_title, Member, SUPERSEDED_BY, TARGET};
use crate::protocol::{file_ref, locator};

pub(super) use add::{add, handed_in, hold, Adding};
pub(super) use archive::archive_tree;
pub(super) use filing::{file, is_marked, unfile, Filing};
pub(super) use sync::sync;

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
pub(super) const DOCUMENT_RELATIONS: [&str; 3] = ["okf:links_to", SOURCES, SUPERSEDED_BY];
/// The relation to what something was made from.
pub(super) const SOURCES: &str = "sources";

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

pub(super) const ZONES_UNREAD: &str =
    "Which folders of this drive hold outside content could not be read \
     here, so it stays marked as that.";
pub(super) const WORDS_UNREAD: &str =
    "Its text could not be read here, so the map does not say yet what is \
     in it.";
pub(super) const WORDS_LEFT: &str =
    "Its text could not be read here, so words of it may still stand on the \
     map.";
pub(super) const PLACE_GONE: &str = "The place it was meant for is not there any more.";
pub(super) const NOT_HERE_YET: &str =
    "This item is not in this device's copy of the drive yet: try again in a moment.";
pub(super) const HIDDEN: &str = "It is on the drive; hidden items are not shown on the map.";
pub(super) const TOO_DEEP: &str = "This item lies too deep on the drive to place on the map.";
/// The longest chain of folders walked: two operations each, inside
/// [`MAX_EDIT`].
const MAX_DEPTH: usize = 50;
/// The most members one collection is read for when its tree is archived.
const MAX_MEMBERS: usize = 10_000;
/// The most operations one of these edits is, inside the protocol's bound (a
/// change's event holds a row for the change itself too).
pub(super) const MAX_EDIT: usize = 120;
pub(super) const INTEGRITY: &str = "okf:integrity";
pub(super) const UNTRUSTED: &str = "untrusted";
pub(super) const PROFILE_VERSION: &str = "okf:profile_version";
const DRIVE_OKF_VERSION: &str = "okf:drive_okf_version";
const ORDER_KEY: &str = "order_key";
/// The title the import gives a node made from outside content.
pub(super) const OUTSIDE_TITLE: &str = "outside content";
/// Where a drive says which of its folders hold outside content too.
const DRIVE_FILE: &str = "_drive.toml";

/// One row of the drive's manifest.
pub(super) struct Entry {
    pub(super) id: String,
    pub(super) parent: Option<String>,
    pub(super) name: String,
    pub(super) dir: bool,
    pub(super) live: bool,
    /// What the drive holds of a file: `sha256:<hex>`.
    pub(super) content: Option<String>,
    pub(super) revision: Option<String>,
}

/// What the drive holds of an item being filed or taken back, read before the
/// change is planned: the caller is never asked what a file says.
#[derive(Clone, Debug, Default)]
pub(crate) struct Item {
    /// The words of a Markdown document, where they could be read.
    pub text: Option<String>,
    /// The folders the drive itself calls outside content, beside the zones
    /// every drive has. `None`: that cannot be read, so every folder is one.
    pub zones: Option<Vec<String>>,
}

/// An edge a document gave, with its properties.
pub(super) type LinkEdge = (EdgeRow, Map<String, Value>);

impl Graph<'_> {
    pub(super) fn entry(&self, id: &str) -> Result<Option<Entry>, String> {
        Ok(self
            .query(
                "SELECT id, parent_id, name, kind, lifecycle, content_id, revision FROM files_entries \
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
                    content: text(row, "content_id"),
                    revision: row.get("revision").and_then(revision_text),
                    id,
                })
            }))
    }

    /// The revision of entry `id` as this device has it, where it has it.
    pub(super) fn revision_of(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.entry(id)?.and_then(|entry| entry.revision))
    }

    /// Whether this device's row of entry `id` is at `revision` or past it.
    pub(crate) fn entry_reached(&self, id: &str, revision: &str) -> bool {
        self.revision_of(id)
            .is_ok_and(|now| now.is_some_and(|now| super::at_least(&now, revision)))
    }

    /// Whether the manifest's row of entry `id` is on this device.
    pub(crate) fn has_entry(&self, id: &str) -> bool {
        matches!(self.entry(id), Ok(Some(_)))
    }

    /// Whether entry `id` is live on the drive; `None` while this device has no
    /// row of it.
    pub(crate) fn is_live(&self, id: &str) -> Option<bool> {
        self.entry(id).ok()?.map(|entry| entry.live)
    }

    /// Whether `file` is a live file in its drive's inbox, by this device's rows;
    /// `None` where they cannot be read.
    pub(crate) fn waits_in_inbox(&self, file: FileAt<'_>) -> Option<bool> {
        let id = match file {
            FileAt::Entry(id) => Some(id.to_owned()),
            FileAt::Path { drive, path } => self.file_at(drive, path).ok()?,
        };
        let entry = match id {
            Some(id) => self.entry(&id).ok()?,
            None => None,
        };
        let Some(mut at) = entry.filter(|entry| entry.live && !entry.dir) else {
            return Some(false);
        };
        // The folder at the drive's top that it lies in, as deep as a drive goes.
        for step in 0..=keeper_files_api::MAX_DEPTH {
            let above = self.entry(&at.parent?).ok()??;
            if above.parent.is_none() {
                return Some(step > 0 && is_an_inbox(&at.name));
            }
            at = above;
        }
        None
    }

    /// The live entry at `path` in the drive named `drive`, each name by its
    /// fold as the files module finds it.
    fn file_at(&self, drive: &str, path: &str) -> Result<Option<String>, String> {
        let query = |sql: &str, params: &[Value]| -> Result<Vec<(String, String)>, String> {
            let rows = self.query(sql, params).map_err(|e| e.sentence())?;
            let named = |row| Some((text(row, "id")?, text(row, "name").unwrap_or_default()));
            Ok(rows.iter().filter_map(named).collect())
        };
        let roots = query(
            "SELECT id, name FROM files_entries WHERE domain = ?1 AND id = parent_id \
             AND lifecycle = 'live' ORDER BY name",
            &[json!(self.domain)],
        )?;
        let root = roots
            .iter()
            .find(|(_, name)| name == drive)
            .or_else(|| roots.iter().find(|(_, name)| fold(name) == fold(drive)));
        let Some((root, _)) = root else {
            return Ok(None);
        };
        let mut at = root.clone();
        for name in path.split('/') {
            let found = query(
                "SELECT id, name FROM files_entries WHERE domain = ?1 AND parent_id = ?2 \
                 AND name_fold = ?3 AND lifecycle = 'live' AND id <> ?2 ORDER BY id LIMIT 1",
                &[json!(self.domain), json!(at), json!(fold(name))],
            )?;
            match found.into_iter().next() {
                Some((id, _)) => at = id,
                None => return Ok(None),
            }
        }
        Ok(Some(at))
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

    /// Whether `entry` is live in the folder `folder`, both by entry, in this
    /// device's copy of the drive.
    pub(crate) fn lies_in(&self, entry: &str, folder: &str) -> bool {
        matches!(self.entry(entry), Ok(Some(entry))
            if entry.live && entry.parent.as_deref() == Some(folder))
    }

    /// Whether this device holds every one of `edges`, whatever became of it.
    pub(crate) fn knows(&self, edges: &[String]) -> bool {
        edges
            .iter()
            .all(|id| matches!(self.edge(id), Ok(Some(_)) | Err(_)))
    }

    /// The edges archived here that an edit waiting to sync takes up again.
    pub(super) fn coming_back(&self, overlay: &Overlay) -> Result<Vec<EdgeRow>, String> {
        let mut edges = Vec::new();
        for id in overlay.restored_edges() {
            edges.extend(self.edge(id).map_err(|e| e.sentence())?);
        }
        edges.retain(|edge| edge.lifecycle != "active");
        Ok(edges)
    }

    /// The edges `relation` from `from`, to `to` where one is named, that are
    /// archived or in `leaving`: the last made first.
    pub(super) fn edges_left(
        &self,
        (from, to): (&str, Option<&str>),
        relation: &str,
        leaving: &BTreeSet<&str>,
    ) -> Result<Vec<EdgeRow>, String> {
        let mut edges: Vec<EdgeRow> = self
            .query(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ?1 AND from_id = ?2 AND type = ?3 AND (?4 IS NULL OR to_id = ?4) \
                 ORDER BY id DESC",
                &[json!(self.domain), json!(from), json!(relation), json!(to)],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(EdgeRow::of)
            .collect();
        edges.retain(|edge| edge.lifecycle != "active" || leaving.contains(edge.id.as_str()));
        Ok(edges)
    }

    /// `entry` and the folders above it, once this device knows that it lies in
    /// `folder`, where one is named: a change planned on where it lay before
    /// would leave the map as it is and say that it is right.
    pub(super) fn lying_in(&self, entry: &str, folder: Option<&str>) -> Result<Vec<Entry>, String> {
        let lineage = self.lineage(entry)?;
        if lineage.iter().any(|entry| !entry.live) {
            return Err("This item is no longer on the drive.".to_owned());
        }
        let lies = lineage.get(1).map(|parent| parent.id.as_str());
        if folder.is_some() && lies != folder {
            return Err(NOT_HERE_YET.to_owned());
        }
        Ok(lineage)
    }

    /// The live file in which the drive of the root `root` declares its rules:
    /// at its top or in a folder directly below, as the import looks for it.
    /// `Err` where that cannot be told, or where there are more than one.
    fn declaration(&self, root: &str) -> Result<Option<String>, String> {
        let found = self
            .query(
                "SELECT e.id AS id FROM files_entries e JOIN files_entries p ON p.id = e.parent_id \
                 WHERE e.domain = ?1 AND e.name = ?2 AND e.kind = 'file' AND e.lifecycle = 'live' \
                 AND p.lifecycle = 'live' AND (p.id = ?3 OR p.parent_id = ?3) LIMIT 2",
                &[json!(self.domain), json!(DRIVE_FILE), json!(root)],
            )
            .map_err(|e| e.sentence())?;
        match found.as_slice() {
            [] => Ok(None),
            [one] => Ok(text(one, "id")),
            _ => Err("This drive declares its rules twice.".to_owned()),
        }
    }

    /// Reads through `text` what filing `entry` needs of its drive.
    pub(crate) fn item(&self, entry: &str, text: &dyn Fn(&str) -> EntryText) -> Item {
        let Ok(lineage) = self.lineage(entry) else {
            return Item::default();
        };
        let read = |entry: &str| match text(entry) {
            EntryText::Text(text) => Some(text),
            _ => None,
        };
        let zones = lineage
            .last()
            .and_then(|root| self.declaration(&root.id).ok())
            .and_then(|found| match found {
                None => Some(Vec::new()),
                Some(rules) => {
                    let rules = keeper_files_api::drive_file::read(&read(&rules)?).ok()?;
                    Some(rules.untrusted)
                }
            });
        let document = lineage
            .first()
            .is_some_and(|entry| !entry.dir && markdown(&entry.name));
        Item {
            text: document.then(|| read(entry)).flatten(),
            zones,
        }
    }

    /// Whether what lies at `path` is outside content: a saved panel by its
    /// name, what lies in a zone every drive has, and for an item being filed
    /// ([`Item`]) in one of the drive's own too. A
    /// drive's own list only adds zones; elsewhere the import marks what lies in
    /// those.
    pub(super) fn outside(&self, path: &str) -> bool {
        outside(path)
            || self.item.as_ref().is_some_and(|item| {
                in_a_zone(path)
                    || item
                        .zones
                        .as_ref()
                        .is_none_or(|zones| is_untrusted(zones, path))
            })
    }

    /// `from`'s active `keeper:target` edges.
    pub(super) fn target_edges(&self, from: &str) -> Result<Vec<EdgeRow>, String> {
        Ok(self
            .query(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ?1 AND from_id = ?2 AND type = ?3 AND lifecycle = 'active' \
                 ORDER BY id",
                &[json!(self.domain), json!(from), json!(TARGET)],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(EdgeRow::of)
            .collect())
    }

    /// Whether this domain's graph declares `name`, as this device holds it: a
    /// change that uses a name it does not declare is refused whole.
    pub(crate) fn declares(&self, name: &str) -> bool {
        self.query(
            "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 AND kind = 'Vocabulary' \
             AND lifecycle = 'active' AND json_valid(properties) \
             AND json_extract(properties, '$.\"$definition\".defines') = ?2 LIMIT 1",
            &[json!(self.domain), json!(name)],
        )
        .is_ok_and(|rows| !rows.is_empty())
    }

    /// Whether `node` is held by the collection of the folder its entry lies
    /// in now, as this device has both.
    pub(crate) fn is_held_where_it_lies(&self, node: &str) -> bool {
        let folder = || -> Option<String> {
            let entries = self.entries_of(node).ok()?;
            let entry = self.entry(entries.first()?).ok()??;
            self.node_of_entry(&entry.parent?).ok()?
        };
        folder().is_some_and(|folder| self.holders(node).is_ok_and(|held| held.contains(&folder)))
    }

    /// The active `contains` edges into `node` from the collections of
    /// folders.
    fn folder_edges(&self, node: &str) -> Result<Vec<EdgeRow>, String> {
        Ok(self
            .query(
                "SELECT e.id AS id, e.from_id AS from_id, e.to_id AS to_id, e.type AS type, \
                 e.lifecycle AS lifecycle, e.revision AS revision FROM kg_edges e \
                 JOIN kg_file_refs r ON r.graph = e.graph AND r.node_id = e.from_id \
                 WHERE e.graph = ?1 AND e.to_id = ?2 AND e.type = 'contains' \
                 AND e.lifecycle = 'active' ORDER BY e.id",
                &[json!(self.domain), json!(node)],
            )
            .map_err(|e| e.sentence())?
            .iter()
            .filter_map(EdgeRow::of)
            .collect())
    }

    /// `id` and the folders above it, the drive's root last.
    pub(super) fn lineage(&self, id: &str) -> Result<Vec<Entry>, String> {
        let mut out = Vec::new();
        let mut at = Some(id.to_owned());
        while let Some(id) = at.take() {
            if out.len() >= MAX_DEPTH {
                return Err(TOO_DEEP.to_owned());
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
    pub(super) fn entry_at(&self, root: &str, path: &str) -> Result<Option<String>, String> {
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
    pub(super) fn bound(&self, overlay: &Overlay, entry: &str) -> Result<Option<NodeRow>, String> {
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
    pub(super) fn document_rules(
        &self,
        overlay: &Overlay,
        root: &str,
    ) -> Result<DocumentRules, String> {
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
    pub(super) fn document_links(&self, from: &str) -> Result<Vec<LinkEdge>, String> {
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
    pub(super) fn holders(&self, node: &str) -> Result<BTreeSet<String>, String> {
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
    pub(super) fn members(&self, node: &str) -> Result<Vec<String>, String> {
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
pub(super) fn path_of(lineage: &[Entry]) -> String {
    let mut names: Vec<&str> = lineage
        .iter()
        .take(lineage.len().saturating_sub(1))
        .map(|entry| entry.name.as_str())
        .collect();
    names.reverse();
    names.join("/")
}

/// Whether what lies at `path` is outside content in every drive: a saved panel
/// by its name, anything else by the zone it lies in.
fn outside(path: &str) -> bool {
    if is_a_saved_panel(path) {
        return true;
    }
    let globs: Vec<String> = DEFAULT_UNTRUSTED
        .iter()
        .map(|glob| (*glob).to_owned())
        .collect();
    is_untrusted(&globs, path)
}

/// Whether `path` lies in the inbox, under either of its names.
pub(super) fn in_the_inbox(path: &str) -> bool {
    path.split_once('/')
        .is_some_and(|(top, _)| is_an_inbox(top))
}

pub(super) fn markdown(name: &str) -> bool {
    name.len() > 3 && name.to_ascii_lowercase().ends_with(".md")
}

/// The title of an entry whose text says none: a folder's by the number
/// rule, a document's stem, any other file's name.
pub(super) fn plain_title(name: &str, dir: bool) -> String {
    let title = if dir {
        okf_title(name, Member::Folder, None)
    } else if markdown(name) {
        &name[..name.len() - 3]
    } else {
        name
    };
    if title.trim().is_empty() { name } else { title }.to_owned()
}

/// The folders between an entry and the nearest one the map holds, and that
/// one: an active collection a member may be put in.
pub(super) struct Way<'l> {
    pub(super) holder: Current,
    /// From the entry's own folder up.
    pub(super) missing: Vec<&'l Entry>,
}

pub(super) fn way<'l>(
    graph: &Graph<'_>,
    overlay: &Overlay,
    folders: &'l [Entry],
) -> Result<Way<'l>, String> {
    let mut missing = Vec::new();
    for folder in folders {
        // The drive's own collection is its import's to make, never a file's.
        match graph.bound(overlay, &folder.id)?.filter(NodeRow::active) {
            Some(node) => {
                let holder = current(graph, overlay, &node.id)?;
                editable(&holder)?;
                connectable(overlay, &holder)?;
                return Ok(Way { holder, missing });
            }
            None => missing.push(folder),
        }
    }
    Err("The drive's import has not placed it on the map yet.".to_owned())
}

/// The collection a member is put in: its id, and its lifecycle revision
/// unless this change makes it.
pub(super) type Holder = (String, Option<String>);

/// The `contains` edge that puts `item`, whose node is `member`, in `holder`,
/// in the order its name gives.
pub(super) fn holds(
    graph: &Graph<'_>,
    holder: Holder,
    item: &Entry,
    path: &str,
    (member, lifecycle): (&str, Option<String>),
    mint: &mut dyn FnMut() -> String,
) -> Result<ChangeOp, String> {
    let siblings = match &holder.1 {
        Some(_) => graph.order_keys(&holder.0)?,
        None => Vec::new(),
    };
    let siblings: Vec<&str> = siblings.iter().map(String::as_str).collect();
    let mut properties = Map::new();
    if !graph.outside(path) {
        if let Some(key) = later_key(&item.name, &siblings) {
            properties.insert(ORDER_KEY.to_owned(), json!(key));
        }
    }
    Ok(ChangeOp::CreateEdge {
        id: mint(),
        from_id: holder.0,
        to_id: member.to_owned(),
        edge_type: CONTAINS.to_owned(),
        properties,
        from_lifecycle_revision: holder.1,
        to_lifecycle_revision: lifecycle,
    })
}

/// The path of `item`, one of `lineage`.
fn path_in(lineage: &[Entry], item: &Entry) -> String {
    path_of(&lineage[lineage.iter().position(|e| e.id == item.id).unwrap_or(0)..])
}

/// The collections of the folders `missing`, from the top, each in the one
/// above it; and the holder the entry itself goes into. A change creates a
/// node before the edges that name it.
pub(super) fn made_folders(
    graph: &Graph<'_>,
    lineage: &[Entry],
    way: &Way<'_>,
    ops: &mut Vec<ChangeOp>,
    mint: &mut dyn FnMut() -> String,
) -> Result<Holder, String> {
    let held = &way.holder;
    let mut holder = (held.node.id.clone(), Some(held.lifecycle_revision.clone()));
    for item in way.missing.iter().rev() {
        let id = mint();
        let path = path_in(lineage, item);
        let mut node = collection_node(&id, graph.domain, &item.id, &plain_title(&item.name, true));
        distrust(graph, &mut node, &path);
        ops.push(node);
        ops.push(holds(graph, holder, item, &path, (&id, None), mint)?);
        holder = (id, None);
    }
    Ok(holder)
}

/// What a node made for something at `path` says of a zone it lies in.
pub(super) fn distrust(graph: &Graph<'_>, node: &mut ChangeOp, path: &str) {
    if let ChangeOp::CreateNode { properties, .. } = node {
        if graph.outside(path) {
            properties.insert(INTEGRITY.to_owned(), json!(UNTRUSTED));
        }
    }
}

/// `sha256:<hex>` of `text`, as the drive names a content.
pub(crate) fn content_of(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

/// Which edge that held a node in a folder before holds it there again.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Before {
    /// None: it is held by a new one.
    Left,
    /// One that only an edit waiting to sync takes away.
    Leaving,
    /// Whichever did.
    Any,
}

/// What puts `now` into the collection of the folder its entry `item` lies in,
/// and out of every other folder's.
pub(super) fn placed(
    graph: &Graph<'_>,
    overlay: &Overlay,
    now: &Current,
    (item, folders, lineage): (&Entry, &[Entry], &[Entry]),
    before: Before,
    mint: &mut dyn FnMut() -> String,
) -> Result<Vec<ChangeOp>, String> {
    let node_id = now.node.id.as_str();
    let way = way(graph, overlay, folders)?;
    let holder = &way.holder.node.id;
    let leaving = overlay.archived_edges();
    let mut held = false;
    let mut ops = Vec::new();
    let mut edges = graph.folder_edges(node_id)?;
    for edge in graph.coming_back(overlay)? {
        let folders = graph.entries_of(&edge.from).map_err(|e| e.sentence())?;
        if edge.to == node_id && edge.relation == CONTAINS && !folders.is_empty() {
            edges.push(edge);
        }
    }
    for edge in edges {
        if leaving.contains(edge.id.as_str()) {
            continue;
        }
        if way.missing.is_empty() && edge.from == *holder && !held {
            held = true;
            continue;
        }
        ops.push(archived(graph, overlay, &edge)?);
    }
    for edge in overlay.created_edges() {
        if edge.to != node_id || edge.relation != CONTAINS {
            continue;
        }
        if way.missing.is_empty() && edge.from == *holder && !held {
            held = true;
        } else {
            ops.push(archived(graph, overlay, &edge)?);
        }
    }
    if held {
        return Ok(ops);
    }
    if before != Before::Left && way.missing.is_empty() {
        let mut left = graph.edges_left((holder, Some(node_id)), CONTAINS, &leaving)?;
        left.retain(|edge| before == Before::Any || leaving.contains(edge.id.as_str()));
        if let Some(edge) = left.first() {
            ops.push(restored(graph, overlay, edge)?);
            return Ok(ops);
        }
    }
    let holder = made_folders(graph, lineage, &way, &mut ops, mint)?;
    let member = (node_id, Some(now.lifecycle_revision.clone()));
    ops.push(holds(graph, holder, item, &path_of(lineage), member, mint)?);
    Ok(ops)
}

/// The archive of `edge`; of one still waiting to be sent, joined with what
/// makes it, neither is left.
pub(super) fn archived(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edge: &EdgeRow,
) -> Result<ChangeOp, String> {
    let (from, to) = (
        current(graph, overlay, &edge.from)?,
        current(graph, overlay, &edge.to)?,
    );
    Ok(ChangeOp::ArchiveEdge {
        expected_revision: super::latest(&edge.revision, overlay.accepted(|m| &m.edges, &edge.id)),
        id: edge.id.clone(),
        from_lifecycle_revision: from.lifecycle_revision,
        to_lifecycle_revision: to.lifecycle_revision,
    })
}

/// `edge` active again, between two nodes that are.
pub(super) fn restored(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edge: &EdgeRow,
) -> Result<ChangeOp, String> {
    let (from, to) = (
        current(graph, overlay, &edge.from)?,
        current(graph, overlay, &edge.to)?,
    );
    for end in [&from, &to] {
        editable(end)?;
        connectable(overlay, end)?;
    }
    Ok(ChangeOp::UnarchiveEdge {
        expected_revision: super::latest(&edge.revision, overlay.accepted(|m| &m.edges, &edge.id)),
        id: edge.id.clone(),
        from_lifecycle_revision: from.lifecycle_revision,
        to_lifecycle_revision: to.lifecycle_revision,
    })
}

/// The edge `link` gives from node `from`, or none where its path names no
/// file the map holds (the import lists those; a later one connects them).
pub(super) fn link_op(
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
pub(super) fn same_edge(one: &ChangeOp, other: &ChangeOp) -> bool {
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
pub(super) fn target_of(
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

#[cfg(test)]
#[path = "../entry_edits_tests.rs"]
pub(crate) mod tests;
