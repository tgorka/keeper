//! `graph.vocabulary` (JS/AD-6): the kinds, relations, properties and tags
//! the domain's graph uses on this device, and the language's functions.
//!
//! **The replica only** (INV-18): the domain's rows as they are here, no
//! network call. Counted are its active nodes that are not merged away and no
//! `Vocabulary` definition, the active edges between two of them, and the
//! tags they hold. Nothing else is listed, so every name offered finds
//! something. A tag is a node of kind `Tag` joined by `HAS_TAG`, as a query
//! sees it.
//!
//! **Names** are printed as a query writes them, by the engine's own rule
//! (JS/AD-4): without a namespace where that is enough, whole and in
//! backticks where another name ends so ([`Tally::names`]).
//!
//! **The last answer** of each domain is kept until the replica's rows
//! change, so completion asks as often as it likes ([`answer`]).

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use keeper_cypher::{name_literal, NameOf};
use keeper_graph_api::{
    GraphRiverPriority, GraphVocabularyFunctionVm, GraphVocabularyJoinVm, GraphVocabularyNameVm,
    GraphVocabularyPropertyVm, GraphVocabularyTagVm, GraphVocabularyVm,
};
use keeper_ports::{Replica, Source};
use keeper_runtime_api::OpError;
use serde_json::{json, Map, Value};

use crate::cypher::SEARCHES;
use crate::find::extension_of;
use crate::module::river_error;
use crate::protocol::okf::PRIORITY;
use crate::river::{self, len, RiverError, ACTIVE};
use crate::ui::{Graph, ReadError};

/// The kind a tag is read as, and the relation that joins a node to it.
const TAG: &str = "Tag";
const HAS_TAG: &str = "HAS_TAG";
/// What a query can read of a node beside its stored keys, in the order
/// they are listed at the same count.
const FIELDS: [&str; 10] = [
    "title",
    "name",
    "description",
    "path",
    "extension",
    "priority",
    "date",
    "tags",
    "id",
    "kind",
];
/// A tag's own field, listed after [`FIELDS`] at the same count.
const TAG_TEXT: &str = "text";
/// Where a stored key is listed at the same count: a node's after every
/// field, a relation's last.
const NODE_KEY: usize = FIELDS.len() + 1;
const EDGE_KEY: usize = NODE_KEY + 1;
/// The most tags listed.
const MAX_TAGS: usize = 500;
/// The most values listed of a key.
const MAX_SAMPLES: usize = 12;
/// The longest value listed, in characters, as a query writes it.
const MAX_SAMPLE: usize = 60;
/// Values longer than this, all different, are prose or ids: none is listed.
const LONG: usize = 24;

/// The names of `source`'s graph, each list most used first.
///
/// # Errors
///
/// Rows not on this device.
pub fn vocabulary(source: &Source) -> Result<GraphVocabularyVm, OpError> {
    answer(source)
        .map(|answer| GraphVocabularyVm::clone(&answer))
        .map_err(river_error)
}

// ── the last answer ────────────────────────────────────────────────────

/// A domain's last answer, and the rows it was counted over. The replica is
/// told apart by its allocation, which a held `Weak` keeps from being reused:
/// the same domain of another server or person is another replica.
struct Kept {
    replica: Weak<dyn Replica>,
    domain: String,
    revision: u64,
    /// Per-table replica generations `(kg_gen, files_gen)` when the replica
    /// tracks them cleanly, so non-graph writes reuse the answer with zero SQL
    /// queries and `files_*`-only writes check only bound `Resource` file refs.
    gens: Option<(u64, u64)>,
    /// Fingerprint of `kg_file_refs` + bound `files_entries` for `Resource`
    /// extensions, checked when `kg_gen` is unchanged and only `files_gen` moved.
    files_fp: Option<String>,
    answer: Arc<GraphVocabularyVm>,
}

impl Kept {
    fn of(&self, source: &Source) -> bool {
        self.domain == source.database && self.replica.ptr_eq(&Arc::downgrade(&source.replica))
    }
}

/// One entry per replica and domain. `vocabulary` is handed nothing but the
/// source, so the answers are the process's.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// Per-`(replica, domain)` serialization lock so concurrent vocabulary reads do
/// not duplicate work or race while revalidating / updating [`KEPT`].
struct VocabLock {
    replica: Weak<dyn Replica>,
    domain: String,
    lock: Arc<Mutex<()>>,
}

static READING: Mutex<Vec<VocabLock>> = Mutex::new(Vec::new());

fn vocab_lock(source: &Source) -> Arc<Mutex<()>> {
    let mut locks = READING.lock().unwrap_or_else(PoisonError::into_inner);
    locks.retain(|entry| entry.replica.strong_count() > 0);
    let weak = Arc::downgrade(&source.replica);
    if let Some(found) = locks
        .iter()
        .find(|entry| entry.domain == source.database && entry.replica.ptr_eq(&weak))
    {
        return Arc::clone(&found.lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.push(VocabLock {
        replica: weak,
        domain: source.database.clone(),
        lock: Arc::clone(&lock),
    });
    lock
}

const FP_MODULUS: i64 = 1_000_000_007;

fn fp_checksum(column: &str, weight: u32) -> String {
    let terms: Vec<String> = (1..=8u32)
        .map(|k| {
            format!(
                "coalesce(unicode(substr({column}, -{k}, 1)), 0) * {}",
                weight + k
            )
        })
        .collect();
    format!("(({}) % {FP_MODULUS})", terms.join(" + "))
}

/// Fast SQL fingerprint of `kg_file_refs` + `files_entries` rows that affect
/// `Resource` file extensions in [`Rows::read`].
fn vocab_files_fingerprint(source: &Source) -> Result<String, RiverError> {
    let graph = Graph::new(source.replica.as_ref(), &source.database);
    let schema = graph.updated_schema()?;
    let file_ev = if schema.files {
        ", MAX(f.updated_event_id) AS feu"
    } else {
        ""
    };
    let name_ck = fp_checksum("COALESCE(f.name, '')", 24);
    let sql = format!(
        "SELECT count(*) AS n, \
         SUM(CAST(f.revision AS INTEGER) % {FP_MODULUS}) AS fr, \
         SUM(f.kind = 'file' AND f.lifecycle = 'live') AS fl, \
         SUM(length(COALESCE(f.name, ''))) AS fsz, \
         SUM({name_ck}) AS fnc, \
         MAX(r.entry_id) AS me, MAX(f.name) AS fn{file_ev} \
         FROM kg_file_refs r \
         LEFT JOIN files_entries f ON f.id = r.entry_id AND f.domain = r.graph \
         WHERE r.graph = ?1 AND r.node_kind = 'Resource'"
    );
    match graph.query(&sql, &[json!(source.database)]) {
        Ok(rows) => Ok(rows
            .first()
            .map(|row| Value::Object(row.clone()).to_string())
            .unwrap_or_default()),
        Err(ReadError::NotHere) => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn kept_fast(
    source: &Source,
    revision: u64,
    gens: Option<(u64, u64)>,
) -> Option<Arc<GraphVocabularyVm>> {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    // A closed replica's names go with the next question of any domain.
    kept.retain(|kept| kept.replica.strong_count() > 0);
    kept.iter()
        .find(|kept| kept.of(source) && kept.revision == revision && kept.gens == gens)
        .map(|kept| Arc::clone(&kept.answer))
}

/// `source`'s names: the ones kept, while its rows (or graph tables) are the
/// same, else counted now and kept. The global cache lock is never held over a
/// read, per-domain updates are serialized by [`vocab_lock`], and neither an
/// error nor a mid-write torn snapshot is kept.
fn answer(source: &Source) -> Result<Arc<GraphVocabularyVm>, RiverError> {
    // Read before the rows: rows that change meanwhile are counted again.
    let revision = source.replica.state().rows;
    let gens = source.replica.graph_table_generations();
    if let Some(hit) = kept_fast(source, revision, gens) {
        return Ok(hit);
    }
    let lock = vocab_lock(source);
    let _reading = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let revision = source.replica.state().rows;
    let gens = source.replica.graph_table_generations();
    if let Some(hit) = kept_fast(source, revision, gens) {
        return Ok(hit);
    }
    let prior = {
        let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        kept.iter().find(|kept| kept.of(source)).map(|entry| {
            (
                entry.gens,
                entry.files_fp.clone(),
                Arc::clone(&entry.answer),
            )
        })
    };
    let had_prior_gens = prior.as_ref().is_some_and(|(g, _, _)| g.is_some());
    if let Some((Some(prior_g), prior_files_fp, prior_answer)) = prior {
        if let Some(now_g) = gens {
            if now_g == prior_g {
                // Neither `kg_*` nor `files_*` changed: zero SQL queries.
                if source.replica.state().rows == revision
                    && source.replica.graph_table_generations() == Some(now_g)
                {
                    let updated = with_revision(&prior_answer, revision);
                    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(entry) = kept.iter_mut().find(|k| k.of(source)) {
                        entry.revision = revision;
                        entry.answer = Arc::clone(&updated);
                    }
                    return Ok(updated);
                }
            } else if now_g.0 == prior_g.0 {
                // Only `files_*` moved: check bound `Resource` file refs only.
                if let Some(prior_ffp) = prior_files_fp {
                    let before_rows = source.replica.state().rows;
                    if let Ok(now_ffp) = vocab_files_fingerprint(source) {
                        let after_rows = source.replica.state().rows;
                        if now_ffp == prior_ffp
                            && before_rows == revision
                            && after_rows == revision
                            && source.replica.graph_table_generations() == Some(now_g)
                        {
                            let updated = with_revision(&prior_answer, revision);
                            let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
                            if let Some(entry) = kept.iter_mut().find(|k| k.of(source)) {
                                entry.revision = revision;
                                entry.gens = Some(now_g);
                                entry.answer = Arc::clone(&updated);
                            }
                            return Ok(updated);
                        }
                    }
                }
            }
        }
    }
    let before_rows = source.replica.state().rows;
    let gens_before = source.replica.graph_table_generations();
    let rows = Rows::read(source)?;
    let answer = Arc::new(rows.tally().print(&source.database, revision));
    let (stable_snapshot, cached_gens, cached_files_fp) = if let Some(g_before) = gens_before {
        let ffp = vocab_files_fingerprint(source).ok();
        let gens_after = source.replica.graph_table_generations();
        let after_rows = source.replica.state().rows;
        if before_rows == revision && after_rows == revision && gens_after == Some(g_before) {
            (true, gens_after, ffp)
        } else {
            (false, None, None)
        }
    } else {
        let after_rows = source.replica.state().rows;
        (
            before_rows == revision
                && after_rows == revision
                && source.replica.graph_table_generations().is_none()
                && !had_prior_gens,
            None,
            None,
        )
    };
    if stable_snapshot {
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|kept| !kept.of(source));
        kept.push(Kept {
            replica: Arc::downgrade(&source.replica),
            domain: source.database.clone(),
            revision,
            gens: cached_gens,
            files_fp: cached_files_fp,
            answer: Arc::clone(&answer),
        });
    }
    Ok(answer)
}

fn with_revision(answer: &Arc<GraphVocabularyVm>, revision: u64) -> Arc<GraphVocabularyVm> {
    let rev = revision.to_string();
    if answer.revision == rev {
        return Arc::clone(answer);
    }
    let mut cloned = GraphVocabularyVm::clone(answer);
    cloned.revision = rev;
    Arc::new(cloned)
}

// ── the rows ───────────────────────────────────────────────────────────

struct Node {
    id: String,
    kind: String,
    described: bool,
    properties: Map<String, Value>,
}

struct Edge {
    relation: String,
    from: String,
    to: String,
    properties: Map<String, Value>,
}

/// What the names are counted over. An edge or a tag here may still end on a
/// node that is not.
struct Rows {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// Each node with each of its tags' texts, once.
    held: Vec<(String, String)>,
    /// The extension of a node's file, by the node.
    extensions: HashMap<String, String>,
}

fn take_str(row: &mut Map<String, Value>, key: &str) -> Option<String> {
    match row.remove(key)? {
        Value::String(s) => Some(s),
        _ => None,
    }
}

fn take_object(row: &mut Map<String, Value>, key: &str) -> Map<String, Value> {
    match row.remove(key) {
        Some(Value::Object(members)) => members,
        Some(Value::String(raw)) if raw.is_empty() || raw == "{}" => Map::new(),
        Some(Value::String(raw)) => serde_json::from_str(&raw).unwrap_or_default(),
        _ => Map::new(),
    }
}

impl Rows {
    fn read(source: &Source) -> Result<Self, RiverError> {
        let graph = Graph::new(source.replica.as_ref(), &source.database);
        let domain = [json!(source.database)];
        let nodes = graph.query(
            &format!(
                "SELECT n.id AS id, n.kind AS kind, n.properties AS properties, \
                   CASE WHEN n.description IS NOT NULL THEN 1 END AS described \
                 FROM kg_nodes n WHERE n.graph = ?1 AND {ACTIVE} AND n.kind <> 'Vocabulary'"
            ),
            &domain,
        )?;
        // Asked only when nothing was found: rows that cannot be read are an
        // error of their own.
        if nodes.is_empty() && !graph.ready() {
            return Err(RiverError::NotHere);
        }
        let edges = graph.query(
            "SELECT e.type AS type, e.from_id AS from_id, e.to_id AS to_id, \
               e.properties AS properties \
             FROM kg_edges e WHERE e.graph = ?1 AND e.lifecycle = 'active'",
            &domain,
        )?;
        let tags = graph.query("SELECT id, text FROM kg_tags WHERE graph = ?1", &domain)?;
        let mut tag_text: HashMap<String, String> = HashMap::with_capacity(tags.len());
        for mut row in tags {
            if let (Some(id), Some(text)) = (take_str(&mut row, "id"), take_str(&mut row, "text")) {
                tag_text.insert(id, text);
            }
        }
        let held_rows = graph.query(
            "SELECT node_id AS node, tag_id AS tag FROM kg_node_tags WHERE graph = ?1",
            &domain,
        )?;
        let mut held = Vec::with_capacity(held_rows.len());
        for mut row in held_rows {
            if let (Some(node), Some(tag_id)) =
                (take_str(&mut row, "node"), take_str(&mut row, "tag"))
            {
                if let Some(text) = tag_text.get(&tag_id) {
                    held.push((node, text.clone()));
                }
            }
        }
        Ok(Self {
            nodes: nodes
                .into_iter()
                .filter_map(|mut row| {
                    let described = row.get("described").is_some_and(|there| !there.is_null());
                    Some(Node {
                        id: take_str(&mut row, "id")?,
                        kind: take_str(&mut row, "kind")?,
                        described,
                        properties: take_object(&mut row, "properties"),
                    })
                })
                .collect(),
            edges: edges
                .into_iter()
                .filter_map(|mut row| {
                    Some(Edge {
                        relation: take_str(&mut row, "type")?,
                        from: take_str(&mut row, "from_id")?,
                        to: take_str(&mut row, "to_id")?,
                        properties: take_object(&mut row, "properties"),
                    })
                })
                .collect(),
            held,
            extensions: extensions(&graph, &domain)?,
        })
    }

    /// One pass over the rows.
    fn tally(&self) -> Tally<'_> {
        let mut tally = Tally::with_capacity(self.nodes.len(), self.edges.len(), self.held.len());
        let mut kinds: HashMap<&str, &str> = HashMap::with_capacity(self.nodes.len());
        for node in &self.nodes {
            kinds.insert(node.id.as_str(), node.kind.as_str());
        }
        for node in &self.nodes {
            tally.node(node, self.extensions.get(&node.id));
        }
        for edge in &self.edges {
            if let (Some(&from), Some(&to)) =
                (kinds.get(edge.from.as_str()), kinds.get(edge.to.as_str()))
            {
                tally.edge(edge, from, to);
            }
        }
        let mut tagged: HashSet<&str> =
            HashSet::with_capacity(self.held.len().min(self.nodes.len()));
        let mut seen_pair: HashSet<(&str, &str)> = HashSet::with_capacity(self.held.len());
        for (node, tag) in &self.held {
            if !seen_pair.insert((node.as_str(), tag.as_str())) {
                continue;
            }
            if let Some(&kind) = kinds.get(node.as_str()) {
                tally.join(HAS_TAG, kind, TAG);
                *tally.tags.entry(tag.as_str()).or_default() += 1;
                if tagged.insert(node.as_str()) {
                    tally.field_at(FIELD_TAGS).add(kind, Type::List);
                }
            }
        }
        for (&tag, &held) in &tally.tags {
            *tally.kinds.entry(TAG).or_default() += 1;
            tally.fields[FIELD_TAG_TEXT]
                .get_or_insert_with(Property::default)
                .sample_str(TAG, tag, held);
        }
        tally
    }
}

/// The extension of every `Resource`'s first live file by entry id, by the
/// node ([`extension_of`] over the whole domain). A replica of the graph alone holds no
/// files and has none. The join is `CROSS` so that SQLite walks the graph's
/// few bindings and looks each file up, never the drive's many files.
fn extensions(graph: &Graph<'_>, domain: &[Value]) -> Result<HashMap<String, String>, RiverError> {
    let mut rows = match graph.query(
        "SELECT r.node_id AS node, f.name AS name \
         FROM kg_file_refs r CROSS JOIN files_entries f \
         WHERE r.graph = ?1 AND r.node_kind = 'Resource' \
           AND f.id = r.entry_id AND f.domain = r.graph \
           AND f.kind = 'file' AND f.lifecycle = 'live' \
         ORDER BY r.node_id, r.entry_id",
        domain,
    ) {
        Ok(rows) => rows,
        Err(ReadError::NotHere) => return Ok(HashMap::new()),
        Err(error) => return Err(error.into()),
    };
    // The first file decides, even when it has no suffix.
    rows.dedup_by(|a, b| a.get("node") == b.get("node"));
    let mut out = HashMap::with_capacity(rows.len());
    for mut row in rows {
        let Some(name) = row.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(extension) = extension_of(name) else {
            continue;
        };
        if let Some(node) = take_str(&mut row, "node") {
            out.insert(node, extension);
        }
    }
    Ok(out)
}

/// A node's date as the river reads it (`river::NODE`): the text or number
/// at `date` in its `okf:extra`.
fn date_type(properties: &Map<String, Value>) -> Option<Type> {
    match properties.get("okf:extra")?.get("date")? {
        Value::String(text) => Some(if iso_date(text) {
            Type::Date
        } else {
            Type::Text
        }),
        Value::Number(_) => Some(Type::Text),
        _ => None,
    }
}

/// A node's band as a query compares it.
fn band(properties: &Map<String, Value>) -> &'static str {
    match river::priority(properties.get(PRIORITY).and_then(river::number)) {
        GraphRiverPriority::High => "high",
        GraphRiverPriority::Normal => "normal",
        GraphRiverPriority::Low => "low",
    }
}

// ── the counts ─────────────────────────────────────────────────────────

/// What a value is. A text that holds a date is told apart: a key is a date
/// only when every value of it is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    Text,
    Number,
    Boolean,
    List,
    Map,
    Date,
}

impl Type {
    fn of(value: &Value) -> Self {
        match value {
            Value::String(text) if iso_date(text) => Self::Date,
            Value::String(_) | Value::Null => Self::Text,
            Value::Number(_) => Self::Number,
            Value::Bool(_) => Self::Boolean,
            Value::Array(_) => Self::List,
            Value::Object(_) => Self::Map,
        }
    }
}

/// Borrowed sample value key: avoids cloning JSON values or allocating
/// temporary `Value::String`s on every node/property during [`Rows::tally`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SampleKey<'r> {
    Str(&'r str),
    Other(&'r Value),
}

impl<'r> SampleKey<'r> {
    fn from_value(value: &'r Value) -> Self {
        match value {
            Value::String(text) => Self::Str(text.as_str()),
            other => Self::Other(other),
        }
    }

    fn is_long(&self) -> bool {
        let length = match self {
            Self::Str(text) => text.chars().count(),
            Self::Other(other) => literal(other).chars().count(),
        };
        length > LONG
    }

    fn findable(&self) -> bool {
        match self {
            Self::Str(_) => true,
            Self::Other(other) => findable(other),
        }
    }

    fn literal(&self) -> String {
        match self {
            Self::Str(text) => quoted(text),
            Self::Other(other) => literal(other),
        }
    }
}

/// One property: a field or a stored key.
#[derive(Default)]
struct Property<'r> {
    count: usize,
    /// How many values are of each [`Type`].
    types: [usize; 6],
    /// How many values each kind, or each relation, has.
    owners: HashMap<&'r str, usize>,
    /// How often each value occurs; empty where a list of them says nothing.
    values: HashMap<SampleKey<'r>, usize>,
}

impl<'r> Property<'r> {
    /// One more value, on a node of kind or a relation of type `owner`.
    fn add(&mut self, owner: &'r str, of: Type) {
        self.count += 1;
        self.types[of as usize] += 1;
        *self.owners.entry(owner).or_default() += 1;
    }

    /// [`Self::add`], with a borrowed string `value` (`Type::Date` or `Type::Text`).
    fn sample_str(&mut self, owner: &'r str, value: &'r str, times: usize) {
        let of = if iso_date(value) {
            Type::Date
        } else {
            Type::Text
        };
        self.add(owner, of);
        *self.values.entry(SampleKey::Str(value)).or_default() += times;
    }

    /// [`Self::add`], with a borrowed JSON `value`; `times` ranks it among them.
    fn sample(&mut self, owner: &'r str, value: &'r Value, times: usize) {
        self.add(owner, Type::of(value));
        *self.values.entry(SampleKey::from_value(value)).or_default() += times;
    }

    /// The type of most values; of every value for a date.
    fn word(&self) -> &'static str {
        let [text, number, boolean, list, map, date] = self.types;
        if date == self.count {
            return "date";
        }
        // In the order that decides between two equally frequent ones.
        let mut most = ("text", text + date);
        for next in [
            ("number", number),
            ("boolean", boolean),
            ("list", list),
            ("map", map),
        ] {
            if next.1 > most.1 {
                most = next;
            }
        }
        most.0
    }

    /// The most frequent values as a query writes them, equally frequent ones
    /// in their own order.
    fn samples(&self) -> Vec<String> {
        if self.values.len() == self.count && self.values.keys().all(SampleKey::is_long) {
            return Vec::new();
        }
        let literals: BTreeMap<String, usize> = self
            .values
            .iter()
            .filter(|(value, _)| value.findable())
            .map(|(value, times)| (value.literal(), *times))
            // Left out, never cut: half a value would find nothing.
            .filter(|(literal, _)| literal.chars().count() <= MAX_SAMPLE)
            .collect();
        let mut samples = most_used(literals);
        samples.truncate(MAX_SAMPLES);
        samples.into_iter().map(|(literal, _)| literal).collect()
    }
}

const FIELD_TITLE: usize = 0;
const FIELD_NAME: usize = 1;
const FIELD_DESCRIPTION: usize = 2;
const FIELD_PATH: usize = 3;
const FIELD_EXTENSION: usize = 4;
const FIELD_PRIORITY: usize = 5;
const FIELD_DATE: usize = 6;
const FIELD_TAGS: usize = 7;
const FIELD_ID: usize = 8;
const FIELD_KIND: usize = 9;
const FIELD_TAG_TEXT: usize = FIELDS.len();
const FIXED_FIELDS: usize = FIELDS.len() + 1;

/// The counts of one domain, by stored name. Collected in hash maps during the
/// scan and sorted into deterministic tie-break order once in [`Self::print`].
struct Tally<'r> {
    kinds: HashMap<&'r str, usize>,
    relations: HashMap<&'r str, usize>,
    /// By relation, the kind it starts from and the kind it ends on.
    joins: HashMap<(&'r str, &'r str, &'r str), usize>,
    /// Built-in fields ([`FIELDS`] + [`TAG_TEXT`]), indexed directly for O(1) updates.
    fields: [Option<Property<'r>>; FIXED_FIELDS],
    /// Stored properties keyed by `(NODE_KEY | EDGE_KEY, key)`.
    stored_props: HashMap<(usize, &'r str), Property<'r>>,
    tags: HashMap<&'r str, usize>,
}

impl<'r> Tally<'r> {
    fn with_capacity(nodes: usize, edges: usize, held: usize) -> Self {
        Self {
            kinds: HashMap::with_capacity(16),
            relations: HashMap::with_capacity(16),
            joins: HashMap::with_capacity(32),
            fields: std::array::from_fn(|_| None),
            stored_props: HashMap::with_capacity(64.min(nodes + edges)),
            tags: HashMap::with_capacity(held.min(512)),
        }
    }

    fn field_at(&mut self, index: usize) -> &mut Property<'r> {
        self.fields[index].get_or_insert_with(Property::default)
    }

    /// The members stored on a node or an edge, without the reserved ones
    /// (`$…`) and the absent ones.
    fn stored(&mut self, place: usize, owner: &'r str, properties: &'r Map<String, Value>) {
        for (key, value) in properties {
            // A node's own field answers for a key spelt as it is.
            let shadowed = place == NODE_KEY && FIELDS.contains(&key.as_str());
            if !(key.starts_with('$') || value.is_null() || shadowed) {
                self.stored_props
                    .entry((place, key.as_str()))
                    .or_default()
                    .sample(owner, value, 1);
            }
        }
    }

    fn node(&mut self, node: &'r Node, extension: Option<&'r String>) {
        let kind = node.kind.as_str();
        *self.kinds.entry(kind).or_default() += 1;
        for index in [FIELD_TITLE, FIELD_NAME, FIELD_PATH, FIELD_ID] {
            self.field_at(index).add(kind, Type::Text);
        }
        if node.described {
            self.field_at(FIELD_DESCRIPTION).add(kind, Type::Text);
        }
        if let Some(extension) = extension {
            self.field_at(FIELD_EXTENSION)
                .sample_str(kind, extension.as_str(), 1);
        }
        self.field_at(FIELD_PRIORITY)
            .sample_str(kind, band(&node.properties), 1);
        if let Some(of) = date_type(&node.properties) {
            self.field_at(FIELD_DATE).add(kind, of);
        }
        self.field_at(FIELD_KIND).sample_str(kind, kind, 1);
        self.stored(NODE_KEY, kind, &node.properties);
    }

    fn edge(&mut self, edge: &'r Edge, from: &'r str, to: &'r str) {
        self.join(&edge.relation, from, to);
        self.stored(EDGE_KEY, &edge.relation, &edge.properties);
    }

    fn join(&mut self, relation: &'r str, from: &'r str, to: &'r str) {
        *self.relations.entry(relation).or_default() += 1;
        *self.joins.entry((relation, from, to)).or_default() += 1;
    }

    /// The counts as the answer gives them.
    fn print(self, domain: &str, revision: u64) -> GraphVocabularyVm {
        let kinds_sorted: BTreeMap<&'r str, usize> = self.kinds.into_iter().collect();
        let relations_sorted: BTreeMap<&'r str, usize> = self.relations.into_iter().collect();
        let joins_sorted: BTreeMap<(&'r str, &'r str, &'r str), usize> =
            self.joins.into_iter().collect();
        let tags_sorted: BTreeMap<&'r str, usize> = self.tags.into_iter().collect();
        let mut properties_sorted: BTreeMap<(usize, &'r str), Property<'r>> =
            self.stored_props.into_iter().collect();
        for (idx, prop) in self.fields.into_iter().enumerate() {
            if let Some(prop) = prop {
                let name = if idx < FIELDS.len() {
                    FIELDS[idx]
                } else {
                    TAG_TEXT
                };
                properties_sorted.insert((idx, name), prop);
            }
        }
        let names = names_for(&kinds_sorted, &relations_sorted, &properties_sorted);
        let named = |counts: BTreeMap<&str, usize>, of: NameOf| {
            most_used(counts)
                .into_iter()
                .map(|(name, count)| GraphVocabularyNameVm {
                    name: names.written(of, name),
                    label: label(name),
                    count: len(count),
                })
                .collect()
        };
        let owners = |owners: &HashMap<&str, usize>, of: NameOf| {
            let sorted: BTreeMap<&str, usize> = owners.iter().map(|(&k, &v)| (k, v)).collect();
            most_used(sorted)
                .into_iter()
                .map(|(name, _)| names.written(of, name))
                .collect()
        };
        let joins = most_used(joins_sorted)
            .into_iter()
            .map(|((relation, from, to), count)| GraphVocabularyJoinVm {
                relation: names.written(NameOf::Relation, relation),
                from: names.written(NameOf::Kind, from),
                to: names.written(NameOf::Kind, to),
                count: len(count),
            })
            .collect();
        let properties = properties_sorted.into_iter().map(|(at, property)| {
            let count = property.count;
            ((at, property), count)
        });
        let properties = most_used(properties)
            .into_iter()
            .map(|(((place, key), property), count)| {
                let (of, kinds, relations) = if place == EDGE_KEY {
                    let relations = owners(&property.owners, NameOf::Relation);
                    (NameOf::RelationKey, Vec::new(), relations)
                } else {
                    let kinds = owners(&property.owners, NameOf::Kind);
                    (NameOf::NodeKey, kinds, Vec::new())
                };
                GraphVocabularyPropertyVm {
                    key: names.written(of, key),
                    label: label(key),
                    kinds,
                    relations,
                    value: property.word().to_owned(),
                    count: len(count),
                    samples: property.samples(),
                }
            })
            .collect();
        GraphVocabularyVm {
            ok: true,
            domain: domain.to_owned(),
            revision: revision.to_string(),
            kinds: named(kinds_sorted, NameOf::Kind),
            relations: named(relations_sorted, NameOf::Relation),
            joins,
            properties,
            tags: most_used(tags_sorted)
                .into_iter()
                .take(MAX_TAGS)
                .map(|(text, count)| GraphVocabularyTagVm {
                    text: text.to_owned(),
                    count: len(count),
                })
                .collect(),
            functions: functions(),
        }
    }
}

/// A graph of no nodes that knows every name a query of this domain finds:
/// the ones in use here, and the ones that always mean something.
fn names_for(
    kinds: &BTreeMap<&str, usize>,
    relations: &BTreeMap<&str, usize>,
    properties: &BTreeMap<(usize, &str), Property<'_>>,
) -> keeper_cypher::Graph {
    let mut names = crate::cypher::vocabulary();
    for kind in kinds.keys() {
        names = names.knows_kind(kind);
    }
    for relation in relations.keys() {
        names = names.knows_relation(relation);
    }
    for (place, key) in properties.keys() {
        names = if *place == EDGE_KEY {
            names.knows_relation_key(key)
        } else {
            names.knows_node_key(key)
        };
    }
    names.build()
}

/// The greatest count first; equal ones stay in the order given.
fn most_used<T>(counts: impl IntoIterator<Item = (T, usize)>) -> Vec<(T, usize)> {
    let mut counts: Vec<(T, usize)> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| Reverse(*count));
    counts
}

// ── names ──────────────────────────────────────────────────────────────

/// A name without its namespace, which ends at the first `:` as the
/// contract's does (`is_custom_name`); the whole name when it has none.
fn end(name: &str) -> &str {
    match name.split_once(':') {
        Some((_, end)) if !end.is_empty() => end,
        _ => name,
    }
}

/// `name`'s end in words: `okf:links_to` is `links to`.
fn label(name: &str) -> String {
    match name {
        "Collection" => return "folder".to_owned(),
        "Resource" => return "file".to_owned(),
        _ => {}
    }
    let mut spaced = String::new();
    let mut lower = false;
    for c in end(name).chars() {
        if matches!(c, '_' | '-') {
            spaced.push(' ');
        } else {
            if lower && c.is_uppercase() {
                spaced.push(' ');
            }
            spaced.extend(c.to_lowercase());
        }
        lower = c.is_lowercase();
    }
    let words: Vec<&str> = spaced.split_whitespace().collect();
    if words.is_empty() {
        name.to_owned()
    } else {
        words.join(" ")
    }
}

// ── values ─────────────────────────────────────────────────────────────

/// Whether a query that writes `value` finds what holds it: a null is equal
/// to nothing at any depth, and an empty key cannot be written.
fn findable(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Array(items) => items.iter().all(findable),
        Value::Object(members) => members.iter().all(|(k, v)| !k.is_empty() && findable(v)),
        Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
    }
}

/// `value` as a query writes it.
fn literal(value: &Value) -> String {
    match value {
        Value::String(text) => quoted(text),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(literal).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(members) => {
            let members: Vec<String> = members
                .iter()
                .map(|(key, value)| format!("{}: {}", name_literal(key), literal(value)))
                .collect();
            format!("{{{}}}", members.join(", "))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => value.to_string(),
    }
}

fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for c in text.chars() {
        match c {
            '\'' => quoted.push_str("\\'"),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// Whether `text` is a day in ISO form (`2026-12-18`), alone or with a time
/// (`T10:30`, with seconds or not) and an offset from UTC or not.
fn iso_date(text: &str) -> bool {
    let (day, time) = match text.split_once('T') {
        Some((day, time)) => (day, Some(time)),
        None => (text, None),
    };
    iso_day(day) && time.is_none_or(iso_time)
}

/// `text` as a number of exactly `digits` digits.
fn number(text: &str, digits: usize) -> Option<u32> {
    (text.len() == digits && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// `YYYY-MM-DD`, a day its month has that year.
fn iso_day(text: &str) -> bool {
    let mut parts = text.splitn(3, '-');
    let mut part = |digits| parts.next().and_then(|part| number(part, digits));
    let (Some(year), Some(month), Some(day)) = (part(4), part(2), part(2)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
}

/// `HH:MM`, `HH:MM:SS` or `HH:MM:SS.fff`, then `Z`, `+HH:MM`, `+HHMM`, `+HH`
/// (or with `-`) or nothing.
fn iso_time(text: &str) -> bool {
    let within = |text: &str, most: u32| number(text, 2).is_some_and(|n| n <= most);
    let (clock, zone) = match text.find(['Z', '+', '-']) {
        Some(at) => text.split_at(at),
        None => (text, "Z"),
    };
    let zoned = zone == "Z"
        || zone.strip_prefix(['+', '-']).is_some_and(|offset| {
            let (hours, minutes) = match offset.split_once(':') {
                Some(parts) => parts,
                None if offset.len() == 4 && offset.is_ascii() => offset.split_at(2),
                None => (offset, "00"),
            };
            within(hours, 23) && within(minutes, 59)
        });
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
    let parts: Vec<&str> = clock.split(':').collect();
    let timed = match parts[..] {
        [hour, minute] => within(hour, 23) && within(minute, 59) && !text.contains('.'),
        [hour, minute, second] => within(hour, 23) && within(minute, 59) && within(second, 59),
        _ => false,
    };
    timed && zoned && !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit())
}

// ── the language's words ───────────────────────────────────────────────

/// The language's functions and procedures, as the engine lists its own, and
/// the ones `graph.cypher` adds to them.
fn functions() -> Vec<GraphVocabularyFunctionVm> {
    let own = keeper_cypher::functions()
        .map(|word| (word.name, word.signature, word.summary, word.class));
    let searches = (SEARCHES.iter())
        .map(|search| (search.name, search.signature, search.summary, "procedure"));
    own.chain(searches)
        .map(
            |(name, signature, summary, class)| GraphVocabularyFunctionVm {
                name: name.to_owned(),
                signature: signature.to_owned(),
                summary: summary.to_owned(),
                class: class.to_owned(),
            },
        )
        .collect()
}

#[cfg(test)]
#[path = "vocabulary_tests.rs"]
mod tests;
