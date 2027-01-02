//! Local SQLite replica reads and row models for a domain's graph.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use keeper_graph_api::GraphNodeRefVm;
use keeper_ports::outside::{self, Among, MARK};
use keeper_ports::{Replica, ReplicaError};
use keeper_settings_api::connections::both_ways;
use serde_json::{json, Map, Value};

use super::{entry_edits, DocumentReader, Moves, CHUNK, MAX_LIST, NOT_HERE};
use crate::protocol::generated::revision_text;
use crate::protocol::okf::Sender;
use crate::protocol::scope::GRAPH_VARIABLE;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct NodeRow {
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) description_source_id: Option<String>,
    pub(super) properties: Map<String, Value>,
    pub(super) lifecycle: String,
    pub(super) merged_into: Option<String>,
    pub(super) revision: String,
    pub(super) lifecycle_revision: String,
    /// Only an edit waiting to sync creates it.
    pub(super) pending: bool,
}

impl NodeRow {
    pub(super) fn of(row: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            id: text(row, "id")?,
            kind: text(row, "kind")?,
            title: text(row, "title").unwrap_or_default(),
            description: text(row, "description"),
            description_source_id: text(row, "description_source_id"),
            properties: object(row.get("properties")),
            lifecycle: text(row, "lifecycle").unwrap_or_else(|| "active".to_owned()),
            merged_into: text(row, "merged_into_id"),
            revision: row.get("revision").and_then(revision_text)?,
            lifecycle_revision: row
                .get("lifecycle_revision")
                .and_then(revision_text)
                .unwrap_or_else(|| "1".to_owned()),
            pending: false,
        })
    }

    pub(super) fn active(&self) -> bool {
        self.lifecycle == "active" && self.merged_into.is_none()
    }

    pub(super) fn reference(&self) -> GraphNodeRefVm {
        GraphNodeRefVm {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            lifecycle: self.lifecycle.clone(),
            pending: self.pending,
        }
    }

    pub(super) fn image(&self) -> Map<String, Value> {
        let mut image = Map::new();
        image.insert("id".into(), json!(self.id));
        image.insert("title".into(), json!(self.title));
        image.insert("description".into(), json!(self.description));
        image.insert(
            "description_source_id".into(),
            json!(self.description_source_id),
        );
        image.insert("properties".into(), Value::Object(self.properties.clone()));
        image
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EdgeRow {
    pub(super) id: String,
    pub(super) from: String,
    pub(super) to: String,
    pub(super) relation: String,
    pub(super) lifecycle: String,
    pub(super) revision: String,
    pub(super) pending: bool,
}

impl EdgeRow {
    pub(super) fn of(row: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            id: text(row, "id")?,
            from: text(row, "from_id")?,
            to: text(row, "to_id")?,
            relation: text(row, "type")?,
            lifecycle: text(row, "lifecycle").unwrap_or_else(|| "active".to_owned()),
            revision: row.get("revision").and_then(revision_text)?,
            pending: false,
        })
    }
}

pub(super) fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub(super) fn number(row: &Map<String, Value>, key: &str) -> u32 {
    row.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

/// A JSON column: an object, or text holding one.
pub(super) fn object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(raw)) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

pub(super) fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn absent_table(error: &ReplicaError) -> bool {
    error.to_string().contains("no such table")
}

fn absent_column(error: &ReplicaError) -> bool {
    error.to_string().contains("no such column")
}

/// `revision` moved on by `by` changes.
pub(super) fn plus(revision: &str, by: usize) -> Option<String> {
    let base: u128 = revision.parse().ok()?;
    Some((base + u128::try_from(by).ok()?).to_string())
}

/// Whether decimal revision `at` is at or past `revision`.
pub(super) fn at_least(at: &str, revision: &str) -> bool {
    let (at, revision) = (at.trim_start_matches('0'), revision.trim_start_matches('0'));
    (at.len(), at) >= (revision.len(), revision)
}

/// The later of decimal revisions `a` and `b`.
pub(super) fn later<'r>(a: &'r str, b: &'r str) -> &'r str {
    if at_least(a, b) {
        a
    } else {
        b
    }
}

/// The later of the replica's revision and one an accepted edit left.
pub(super) fn latest(replica: &str, accepted: Option<&str>) -> String {
    accepted
        .map_or(replica, |accepted| later(replica, accepted))
        .to_owned()
}

pub(super) fn quoted(text: &str) -> String {
    format!("“{text}”")
}

/// Which event-timestamp columns this replica's schema holds (D-126).
/// Probed once per [`Graph`] so simplified or graph-only replicas fall back
/// without SQL errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UpdatedSchema {
    pub(crate) nodes: bool,
    pub(crate) files: bool,
}

/// Maximum active `keeper:variant_of` edges cached per [`Graph`]; above this
/// threshold reads fall back to SQL `is_a_row` / `varied`.
const MAX_CACHED_VARIANTS: usize = 500;

/// Active `keeper:variant_of` edges between distinct active non-merged nodes.
#[derive(Clone, Debug)]
pub(crate) struct VariantCache {
    /// All active `(variant_id, main_id)` pairs whose endpoints are distinct
    /// active non-merged nodes.
    pub(crate) all: Vec<(String, String)>,
    /// Subset of `all` where `main_id` is not itself a variant of another
    /// active non-merged node (`NO_VARIANT`).
    pub(crate) foldable: Vec<(String, String)>,
}

/// One domain's graph rows on this device.
pub struct Graph<'a> {
    pub(super) replica: &'a dyn Replica,
    pub(super) domain: &'a str,
    pub(super) documents: Option<DocumentReader>,
    /// An `archive_tree` lets go of the folders the drive no longer has.
    pub(super) freeing: bool,
    /// The person at keeper's own window, as the mark's rule asks for them
    /// ([`admits_mark`](crate::protocol::okf::admits_mark)); without them no
    /// node is marked.
    pub(super) person: Option<Sender>,
    /// What the drive holds of the item an edit files or takes back.
    pub(super) item: Option<entry_edits::Item>,
    /// Whether the domain takes the address of a place in a program (D-93).
    pub(super) programs: bool,
    /// The nodes of texts from outside, once they were asked for.
    outside: OnceLock<Vec<String>>,
    /// Whether `kg_nodes` and `files_entries` expose `updated_event_id`.
    updated_schema: OnceLock<UpdatedSchema>,
    /// Cached domain `keeper:variant_of` edges (`None` when over [`MAX_CACHED_VARIANTS`]).
    variants: OnceLock<Option<VariantCache>>,
}

/// Why a read could not be made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    /// The domain's graph rows are not on this device.
    #[error("{NOT_HERE}")]
    NotHere,
    #[error("this domain's graph could not be read here: {0}")]
    Replica(String),
}

impl ReadError {
    pub(super) fn sentence(&self) -> String {
        self.to_string()
    }
}

type Rows = Vec<Map<String, Value>>;

/// A page of a node's edges, and its outgoing and incoming counts when
/// either direction has more than the page.
type Page = (Vec<EdgeRow>, Option<(u32, u32)>);

impl<'a> Graph<'a> {
    #[must_use]
    pub fn new(replica: &'a dyn Replica, domain: &'a str) -> Self {
        Self {
            replica,
            domain,
            documents: None,
            freeing: false,
            person: None,
            item: None,
            programs: false,
            outside: OnceLock::new(),
            updated_schema: OnceLock::new(),
            variants: OnceLock::new(),
        }
    }

    /// Cached active `keeper:variant_of` pairs for this domain (`Ok(None)` when
    /// more than [`MAX_CACHED_VARIANTS`] exist and callers should fall back to
    /// SQL). Read once via `_keeper_kg_edges_special`.
    pub(crate) fn variants(&self) -> Result<Option<&VariantCache>, ReadError> {
        if let Some(cached) = self.variants.get() {
            return Ok(cached.as_ref());
        }
        let rows = self.query(
            &format!(
                "SELECT DISTINCT e.from_id AS variant, e.to_id AS main \
                 FROM kg_edges e \
                 CROSS JOIN kg_nodes v ON v.graph = e.graph AND v.id = e.from_id \
                 CROSS JOIN kg_nodes m ON m.graph = e.graph AND m.id = e.to_id \
                 WHERE e.type = 'keeper:variant_of' AND e.graph = ?1 AND e.lifecycle = 'active' \
                   AND e.from_id <> e.to_id \
                   AND v.lifecycle = 'active' AND v.merged_into_id IS NULL \
                   AND m.lifecycle = 'active' AND m.merged_into_id IS NULL \
                 LIMIT {}",
                MAX_CACHED_VARIANTS + 1
            ),
            &[json!(self.domain)],
        )?;
        let cache = if rows.len() > MAX_CACHED_VARIANTS {
            None
        } else {
            let mut all = Vec::with_capacity(rows.len());
            for row in &rows {
                if let (Some(variant), Some(main)) = (text(row, "variant"), text(row, "main")) {
                    all.push((variant, main));
                }
            }
            let variant_set: HashSet<&str> = all.iter().map(|(v, _)| v.as_str()).collect();
            let foldable = all
                .iter()
                .filter(|(_, main)| !variant_set.contains(main.as_str()))
                .cloned()
                .collect();
            Some(VariantCache { all, foldable })
        };
        let _ = self.variants.set(cache);
        Ok(self.variants.get().and_then(Option::as_ref))
    }

    /// Whether the domain holds any active `keeper:variant_of` edge between
    /// distinct active non-merged nodes.
    pub(crate) fn has_variants(&self) -> Result<bool, ReadError> {
        Ok(match self.variants()? {
            Some(cache) => !cache.all.is_empty(),
            None => true,
        })
    }

    /// Which tables on this replica carry `updated_event_id` for `Sort::Updated`.
    /// Missing tables or columns fall back safely; unexpected replica errors
    /// propagate rather than silently mis-sorting.
    pub(crate) fn updated_schema(&self) -> Result<UpdatedSchema, ReadError> {
        if let Some(&schema) = self.updated_schema.get() {
            return Ok(schema);
        }
        let probe = |sql: &str| match self.replica.query(sql, &[]) {
            Ok(_) => Ok(true),
            Err(error) if absent_table(&error) || absent_column(&error) => Ok(false),
            Err(error) => Err(ReadError::Replica(error.to_string())),
        };
        let schema = UpdatedSchema {
            nodes: probe("SELECT updated_event_id FROM kg_nodes LIMIT 0")?,
            files: probe("SELECT id, domain, updated_event_id FROM files_entries LIMIT 0")?,
        };
        let _ = self.updated_schema.set(schema);
        Ok(schema)
    }

    /// The nodes that were made of a text from outside (D-95): it stands beside
    /// the file it is another version of until a person chooses one, and a person
    /// sees the two as one. As the drive has them when they are first asked for.
    pub(crate) fn texts_from_outside(&self) -> &[String] {
        self.outside.get_or_init(|| {
            self.nodes_of_outside().unwrap_or_else(|error| {
                tracing::debug!(domain = self.domain, %error, "graph: the texts from outside");
                Vec::new()
            })
        })
    }

    fn nodes_of_outside(&self) -> Result<Vec<String>, ReplicaError> {
        let kept = outside::folders(self.replica, both_ways)?;
        if kept.is_empty() {
            return Ok(Vec::new());
        }
        // By the files that have a node: far fewer than the drive's.
        let named = self.replica.query(
            &format!(
                "SELECT r.node_id AS node, f.id AS entry FROM kg_file_refs r \
                 CROSS JOIN files_entries f ON f.id = r.entry_id \
                 WHERE r.graph = ?1 AND f.lifecycle = 'live' AND instr(f.name, '{MARK}') > 0"
            ),
            &[json!(self.domain)],
        );
        let named = match named {
            Err(error) if absent_table(&error) => return Ok(Vec::new()),
            named => named?,
        };
        let entries: Vec<String> = named.iter().filter_map(|row| text(row, "entry")).collect();
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let among = Among::Files(&entries);
        let texts = outside::beside(self.replica, self.domain, &kept, among)?;
        let is_text = |entry: &str| texts.iter().any(|one| one.text == entry);
        let of_texts = named
            .iter()
            .filter(|row| text(row, "entry").is_some_and(|entry| is_text(&entry)));
        Ok(of_texts.filter_map(|row| text(row, "node")).collect())
    }

    /// With what the drive holds of the item an edit files or takes back.
    #[must_use]
    pub(crate) fn with_item(mut self, item: Option<entry_edits::Item>) -> Self {
        self.item = item;
        self
    }

    /// With the person whose own edit this is, made at keeper's own window: a
    /// note they begin there may be marked as theirs.
    #[must_use]
    pub fn by(mut self, person: Option<Sender>) -> Self {
        self.person = person;
        self
    }

    /// With `programs`, a new node may have the address of a place in a
    /// program: the domain's server says that it takes one (D-93).
    #[must_use]
    pub fn taking_programs(mut self, programs: bool) -> Self {
        self.programs = programs;
        self
    }

    /// With `freeing`, an `archive_tree` is planned as the change that lets
    /// go of the deleted folders its collections stand for, and nothing else.
    #[must_use]
    pub fn freeing(mut self, freeing: bool) -> Self {
        self.freeing = freeing;
        self
    }

    /// With `documents`, what a Markdown document's text says of itself: the
    /// composition root's, where the OKF reader is linked.
    #[must_use]
    pub fn reading(mut self, documents: Option<DocumentReader>) -> Self {
        self.documents = documents;
        self
    }

    pub(crate) fn query(&self, sql: &str, params: &[Value]) -> Result<Rows, ReadError> {
        match self.replica.query(sql, params) {
            Ok(rows) => Ok(rows),
            Err(error) if absent_table(&error) => Err(ReadError::NotHere),
            Err(error) => Err(ReadError::Replica(error.to_string())),
        }
    }

    /// Whether this device holds the domain's graph rows: the server
    /// granted the `kg_graph` unit for it and it was pulled, or rows of it
    /// are here (a unit revoked since leaves none: the replica purges them).
    #[must_use]
    pub fn ready(&self) -> bool {
        self.whole()
            || self
                .query(
                    "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 LIMIT 1",
                    &[json!(self.domain)],
                )
                .is_ok_and(|rows| !rows.is_empty())
    }

    /// Whether every graph row of the domain is here: its unit was granted and
    /// its first pull is over. Some rows can be here before that.
    pub(crate) fn whole(&self) -> bool {
        self.replica
            .granted("kg_nodes", GRAPH_VARIABLE)
            .is_ok_and(|granted| granted.iter().any(|d| d == self.domain))
    }

    pub(super) const NODE_COLUMNS: &'static str =
        "id, kind, title, description, description_source_id, \
         properties, lifecycle, merged_into_id, revision, lifecycle_revision";

    pub(super) fn node(&self, id: &str) -> Result<Option<NodeRow>, ReadError> {
        let sql = format!(
            "SELECT {} FROM kg_nodes WHERE graph = ?1 AND id = ?2",
            Self::NODE_COLUMNS
        );
        Ok(self
            .query(&sql, &[json!(self.domain), json!(id)])?
            .first()
            .and_then(NodeRow::of))
    }

    pub(super) fn nodes(&self, ids: &[String]) -> Result<BTreeMap<String, NodeRow>, ReadError> {
        let mut out = BTreeMap::new();
        for chunk in ids.chunks(CHUNK) {
            let sql = format!(
                "SELECT {} FROM kg_nodes WHERE graph = ?1 AND id IN ({})",
                Self::NODE_COLUMNS,
                placeholders(chunk.len())
            );
            let mut params = vec![json!(self.domain)];
            params.extend(chunk.iter().map(|id| json!(id)));
            for row in self.query(&sql, &params)? {
                if let Some(node) = NodeRow::of(&row) {
                    out.insert(node.id.clone(), node);
                }
            }
        }
        Ok(out)
    }

    pub(super) fn edge(&self, id: &str) -> Result<Option<EdgeRow>, ReadError> {
        Ok(self
            .query(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ?1 AND id = ?2",
                &[json!(self.domain), json!(id)],
            )?
            .first()
            .and_then(EdgeRow::of))
    }

    /// The active edges touching any of `ids`, at most `limit`; `true`
    /// when more are there (a hub is never read whole).
    pub(super) fn edges_of(
        &self,
        ids: &[String],
        limit: usize,
    ) -> Result<(Vec<EdgeRow>, bool), ReadError> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for chunk in ids.chunks(CHUNK / 2) {
            let list = placeholders(chunk.len());
            let sql = format!(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ? AND (from_id IN ({list}) OR to_id IN ({list})) \
                 AND lifecycle = 'active' ORDER BY type, id LIMIT ?"
            );
            let room = limit + 1 - out.len();
            let mut params = vec![json!(self.domain)];
            params.extend(chunk.iter().map(|id| json!(id)));
            params.extend(chunk.iter().map(|id| json!(id)));
            params.push(json!(i64::try_from(room).unwrap_or(i64::MAX)));
            for row in self.query(&sql, &params)? {
                if let Some(edge) = EdgeRow::of(&row) {
                    if seen.insert(edge.id.clone()) {
                        out.push(edge);
                    }
                }
            }
            if out.len() > limit {
                out.truncate(limit);
                return Ok((out, true));
            }
        }
        Ok((out, false))
    }

    /// Whether an active `relation` edge from `from` to `to` is accepted.
    pub(super) fn edge_between(
        &self,
        from: &str,
        to: &str,
        relation: &str,
    ) -> Result<bool, ReadError> {
        Ok(!self
            .query(
                "SELECT 1 AS one FROM kg_edges WHERE graph = ?1 AND from_id = ?2 AND to_id = ?3 \
                 AND type = ?4 AND lifecycle = 'active' LIMIT 1",
                &[json!(self.domain), json!(from), json!(to), json!(relation)],
            )?
            .is_empty())
    }

    /// `id`'s edges, archived ones too: at most `limit` in each direction,
    /// active ones first, and how many there are in each when either has
    /// more.
    pub(super) fn connections(&self, id: &str, limit: usize) -> Result<Page, ReadError> {
        let fetch = i64::try_from(limit + 1).unwrap_or(i64::MAX);
        let mut out = Vec::new();
        let mut more = false;
        for column in ["from_id", "to_id"] {
            let sql = format!(
                "SELECT id, from_id, to_id, type, lifecycle, revision FROM kg_edges \
                 WHERE graph = ?1 AND {column} = ?2 \
                 ORDER BY CASE WHEN lifecycle = 'active' THEN 0 ELSE 1 END, type, id LIMIT ?3"
            );
            let mut rows: Vec<EdgeRow> = self
                .query(&sql, &[json!(self.domain), json!(id), json!(fetch)])?
                .iter()
                .filter_map(EdgeRow::of)
                .collect();
            if rows.len() > limit {
                rows.truncate(limit);
                more = true;
            }
            // A loop is both outgoing and incoming: listed once.
            rows.retain(|edge| !out.iter().any(|e: &EdgeRow| e.id == edge.id));
            out.extend(rows);
        }
        if !more {
            return Ok((out, None));
        }
        let count = |column: &str| -> Result<u32, ReadError> {
            let sql =
                format!("SELECT COUNT(*) AS n FROM kg_edges WHERE graph = ?1 AND {column} = ?2");
            Ok(self
                .query(&sql, &[json!(self.domain), json!(id)])?
                .first()
                .map_or(0, |row| number(row, "n")))
        };
        Ok((out, Some((count("from_id")?, count("to_id")?))))
    }

    /// The canonical texts and labels of `id`'s tags.
    pub(super) fn tags_of(&self, id: &str) -> Result<Vec<(String, Option<String>)>, ReadError> {
        Ok(self
            .query(
                "SELECT t.text AS text, t.label AS label FROM kg_node_tags nt \
                 JOIN kg_tags t ON t.id = nt.tag_id \
                 WHERE nt.graph = ?1 AND nt.node_id = ?2 ORDER BY t.text",
                &[json!(self.domain), json!(id)],
            )?
            .iter()
            .filter_map(|row| Some((text(row, "text")?, text(row, "label"))))
            .collect())
    }

    /// The entries `id` stands for (a page of them).
    pub(super) fn entries_of(&self, id: &str) -> Result<Vec<String>, ReadError> {
        Ok(self
            .query(
                "SELECT entry_id FROM kg_file_refs WHERE graph = ?1 AND node_id = ?2 \
                 ORDER BY entry_id LIMIT ?3",
                &[json!(self.domain), json!(id), json!(MAX_LIST)],
            )?
            .iter()
            .filter_map(|row| text(row, "entry_id"))
            .collect())
    }

    /// Whether the replica's rows hold what `moves` left: every node and edge
    /// at or past its revision.
    #[must_use]
    pub fn holds(&self, moves: &Moves) -> bool {
        moves.nodes.iter().all(|(id, revision)| {
            matches!(self.node(id), Ok(Some(n)) if at_least(&n.revision, revision))
        }) && moves.lifecycles.iter().all(|(id, revision)| {
            matches!(self.node(id), Ok(Some(n)) if at_least(&n.lifecycle_revision, revision))
        }) && moves.edges.iter().all(|(id, revision)| {
            matches!(self.edge(id), Ok(Some(e)) if at_least(&e.revision, revision))
        }) && moves.contents.iter().all(|(id, revision)| {
            matches!(self.content_revision(id), Ok(Some(at)) if at_least(&at, revision))
        })
    }

    /// The revision of content `id`.
    pub(super) fn content_revision(&self, id: &str) -> Result<Option<String>, ReadError> {
        let sql = "SELECT revision FROM kg_contents WHERE graph = ?1 AND id = ?2";
        let rows = self.query(sql, &[json!(self.domain), json!(id)])?;
        Ok(rows
            .first()
            .and_then(|row| row.get("revision"))
            .and_then(revision_text))
    }

    /// The node standing for entry `entry_id`, if any.
    pub(super) fn node_of_entry(&self, entry_id: &str) -> Result<Option<String>, ReadError> {
        Ok(self
            .query(
                "SELECT node_id FROM kg_file_refs WHERE graph = ?1 AND entry_id = ?2",
                &[json!(self.domain), json!(entry_id)],
            )?
            .first()
            .and_then(|row| text(row, "node_id")))
    }
}

impl NodeRow {
    /// The image `file_ref::named` reads (it needs the kind and the
    /// properties).
    pub(super) fn image_with_kind(&self) -> Map<String, Value> {
        let mut image = self.image();
        image.insert("kind".into(), json!(self.kind));
        image
    }
}
