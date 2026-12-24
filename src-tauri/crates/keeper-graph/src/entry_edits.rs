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

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use keeper_files_api::drive_file::{in_a_zone, is_an_inbox, is_untrusted, DEFAULT_UNTRUSTED};
use keeper_files_api::hand_in::HandIn;
use keeper_files_api::names::fold;
use keeper_graph_api::{EntryText, GraphFiledVm, GraphNoteSaidVm, GraphSaidVm};
use keeper_runtime_api::FileAt;
use serde_json::{json, Map, Value};

use super::version_edits::Variant;
use super::{
    collection_node, connectable, current, editable, find, quoted, text, update, Current, EdgeRow,
    Graph, NodeRow, Overlay, CONTAINS, EXTRA, PROFILE_NODES, SENDING,
};
use crate::annotation::resource_node;
use crate::protocol::change::{ChangeOp, NodeFields};
use crate::protocol::generated::revision_text;
use crate::protocol::okf::{
    admits_mark, later_key, title as okf_title, Member, RESOURCE, STALE_AFTER, SUPERSEDED_BY,
    TARGET, WRITTEN,
};
use crate::protocol::{file_ref, is_ulid, locator};
use crate::queue::Written;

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

const ZONES_UNREAD: &str = "Which folders of this drive hold outside content could not be read \
     here, so it stays marked as that.";
const WORDS_UNREAD: &str = "Its text could not be read here, so the map does not say yet what is \
     in it.";
const WORDS_LEFT: &str = "Its text could not be read here, so words of it may still stand on the \
     map.";
const PLACE_GONE: &str = "The place it was meant for is not there any more.";
const NOT_HERE_YET: &str =
    "This item is not in this device's copy of the drive yet: try again in a moment.";
const HIDDEN: &str = "It is on the drive; hidden items are not shown on the map.";
const TOO_DEEP: &str = "This item lies too deep on the drive to place on the map.";
/// The longest chain of folders walked: two operations each, inside
/// [`MAX_EDIT`].
const MAX_DEPTH: usize = 50;
/// The most members one collection is read for when its tree is archived.
const MAX_MEMBERS: usize = 10_000;
/// The most operations one of these edits is, inside the protocol's bound (a
/// change's event holds a row for the change itself too).
const MAX_EDIT: usize = 120;
pub(super) const INTEGRITY: &str = "okf:integrity";
pub(super) const UNTRUSTED: &str = "untrusted";
const PROFILE_VERSION: &str = "okf:profile_version";
const DRIVE_OKF_VERSION: &str = "okf:drive_okf_version";
const ORDER_KEY: &str = "order_key";
/// The title the import gives a node made from outside content.
const OUTSIDE_TITLE: &str = "outside content";
/// Where a drive says which of its folders hold outside content too.
const DRIVE_FILE: &str = "_drive.toml";

/// One row of the drive's manifest.
struct Entry {
    id: String,
    parent: Option<String>,
    name: String,
    dir: bool,
    live: bool,
    /// What the drive holds of a file: `sha256:<hex>`.
    content: Option<String>,
    revision: Option<String>,
}

/// What a caller asks of [`add`].
pub(super) struct Adding<'a> {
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
pub(super) struct Added {
    pub node: Option<String>,
    pub ops: Vec<ChangeOp>,
    pub summary: String,
    /// Set where the node carries the mark.
    pub written: Option<Written>,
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

/// What a caller asks of [`file`].
pub(super) struct Filing<'a> {
    pub entry: &'a str,
    /// The folder its file was moved into, by entry; `None`: wherever it lies.
    pub folder: Option<&'a str>,
    /// The name it had before, where it was given another.
    pub named: Option<&'a str>,
}

/// What [`file`] came to.
pub(super) struct Filed {
    pub node: Option<String>,
    pub ops: Vec<ChangeOp>,
    pub summary: String,
    pub filed: GraphFiledVm,
    /// What a person should know of it, though it is done.
    pub note: Option<&'static str>,
}

/// An edge a document gave, with its properties.
type LinkEdge = (EdgeRow, Map<String, Value>);

impl Graph<'_> {
    fn entry(&self, id: &str) -> Result<Option<Entry>, String> {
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
    fn coming_back(&self, overlay: &Overlay) -> Result<Vec<EdgeRow>, String> {
        let mut edges = Vec::new();
        for id in overlay.restored_edges() {
            edges.extend(self.edge(id).map_err(|e| e.sentence())?);
        }
        edges.retain(|edge| edge.lifecycle != "active");
        Ok(edges)
    }

    /// The edges `relation` from `from`, to `to` where one is named, that are
    /// archived or in `leaving`: the last made first.
    fn edges_left(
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
    fn lying_in(&self, entry: &str, folder: Option<&str>) -> Result<Vec<Entry>, String> {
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

    /// Whether `path` lies in outside content: in a zone every drive has, and
    /// for an item being filed ([`Item`]) in one of the drive's own too. A
    /// drive's own list only adds zones; elsewhere the import marks what lies in
    /// those.
    fn outside(&self, path: &str) -> bool {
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
    fn target_edges(&self, from: &str) -> Result<Vec<EdgeRow>, String> {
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
    fn lineage(&self, id: &str) -> Result<Vec<Entry>, String> {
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

/// Whether `path` lies in an outside-content zone every drive has.
fn outside(path: &str) -> bool {
    let globs: Vec<String> = DEFAULT_UNTRUSTED
        .iter()
        .map(|glob| (*glob).to_owned())
        .collect();
    is_untrusted(&globs, path)
}

/// Whether `path` lies in the inbox, under either of its names.
fn in_the_inbox(path: &str) -> bool {
    path.split_once('/')
        .is_some_and(|(top, _)| is_an_inbox(top))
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

/// The folders between an entry and the nearest one the map holds, and that
/// one: an active collection a member may be put in.
struct Way<'l> {
    holder: Current,
    /// From the entry's own folder up.
    missing: Vec<&'l Entry>,
}

fn way<'l>(graph: &Graph<'_>, overlay: &Overlay, folders: &'l [Entry]) -> Result<Way<'l>, String> {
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
type Holder = (String, Option<String>);

/// The `contains` edge that puts `item`, whose node is `member`, in `holder`,
/// in the order its name gives.
fn holds(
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
fn made_folders(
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
fn distrust(graph: &Graph<'_>, node: &mut ChangeOp, path: &str) {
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
fn meant_for(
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
    let fields = super::notes::Fields {
        title: typed(&said.title).filter(|_| untold),
        description: typed(&said.description).filter(|_| bare),
        add: &said.tags,
        remove: &[],
    };
    let mut ops = match super::notes::set(graph, overlay, node_id, &fields) {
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
pub(super) fn add(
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
    let mut tags: BTreeSet<String> = said.filter_map(|tag| super::normalise(tag)).collect();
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
pub(super) fn handed_in(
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
            let bound = bound.ok_or_else(|| super::NO_NODE.to_owned())?;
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
pub(super) fn hold(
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

/// Which edge that held a node in a folder before holds it there again.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    /// None: it is held by a new one.
    Left,
    /// One that only an edit waiting to sync takes away.
    Leaving,
    /// Whichever did.
    Any,
}

/// What puts `now` into the collection of the folder its entry `item` lies in,
/// and out of every other folder's.
fn placed(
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
fn archived(graph: &Graph<'_>, overlay: &Overlay, edge: &EdgeRow) -> Result<ChangeOp, String> {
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
fn restored(graph: &Graph<'_>, overlay: &Overlay, edge: &EdgeRow) -> Result<ChangeOp, String> {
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
fn rewrite(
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
pub(super) fn is_marked(graph: &Graph<'_>, overlay: &Overlay, entry: &str) -> Result<bool, String> {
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
pub(super) fn file(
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
pub(super) fn unfile(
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
pub(crate) mod tests;
