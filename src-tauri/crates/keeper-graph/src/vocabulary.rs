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
//! **Names** are printed as a query writes them ([`written`]).
//!
//! **The last answer** of each domain is kept until the replica's rows
//! change, so completion asks as often as it likes ([`answer`]).

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use keeper_graph_api::{
    GraphRiverPriority, GraphVocabularyFunctionVm, GraphVocabularyJoinVm, GraphVocabularyNameVm,
    GraphVocabularyPropertyVm, GraphVocabularyTagVm, GraphVocabularyVm,
};
use keeper_ports::{Replica, Source};
use keeper_runtime_api::OpError;
use serde_json::{json, Map, Value};

use crate::cypher::SEARCHES;
use crate::module::river_error;
use crate::protocol::okf::{Of, Profile};
use crate::protocol::vocabulary::{
    EDGE_FIELDS, NODE_FIELDS, RESERVED_KINDS, RESERVED_RELATIONS, TAG_FIELDS,
};
use crate::river::{self, len, text, RiverError, ACTIVE};
use crate::ui::{Graph, ReadError};

/// The kind a tag is read as, and the relation that joins a node to it.
const TAG: &str = "Tag";
const HAS_TAG: &str = "HAS_TAG";
/// The kinds a query may also call a `Collection` and a `Resource`.
const ALIASES: [&str; 2] = ["Folder", "File"];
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

/// `source`'s names: the ones kept, while its rows are the same, else
/// counted now and kept. The lock is never held over a read, and an error is
/// never kept.
fn answer(source: &Source) -> Result<Arc<GraphVocabularyVm>, RiverError> {
    // Read before the rows: rows that change meanwhile are counted again.
    let revision = source.replica.state().rows;
    {
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        // A closed replica's names go with the next question of any domain.
        kept.retain(|kept| kept.replica.strong_count() > 0);
        if let Some(kept) = kept
            .iter()
            .find(|kept| kept.revision == revision && kept.of(source))
        {
            return Ok(Arc::clone(&kept.answer));
        }
    }
    let rows = Rows::read(source)?;
    let answer = Arc::new(rows.tally().print(&source.database, revision));
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    kept.retain(|kept| !kept.of(source));
    kept.push(Kept {
        replica: Arc::downgrade(&source.replica),
        domain: source.database.clone(),
        revision,
        answer: Arc::clone(&answer),
    });
    Ok(answer)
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
        let held = graph.query(
            "SELECT DISTINCT h.node_id AS node, t.text AS text \
             FROM kg_node_tags h JOIN kg_tags t ON t.graph = h.graph AND t.id = h.tag_id \
             WHERE h.graph = ?1",
            &domain,
        )?;
        Ok(Self {
            nodes: nodes
                .iter()
                .filter_map(|row| {
                    Some(Node {
                        id: text(row, "id")?,
                        kind: text(row, "kind")?,
                        described: row.get("described").is_some_and(|there| !there.is_null()),
                        properties: object(row.get("properties")),
                    })
                })
                .collect(),
            edges: edges
                .iter()
                .filter_map(|row| {
                    Some(Edge {
                        relation: text(row, "type")?,
                        from: text(row, "from_id")?,
                        to: text(row, "to_id")?,
                        properties: object(row.get("properties")),
                    })
                })
                .collect(),
            held: held
                .iter()
                .filter_map(|row| Some((text(row, "node")?, text(row, "text")?)))
                .collect(),
            extensions: extensions(&graph, &domain)?,
        })
    }

    /// One pass over the rows.
    fn tally(&self) -> Tally<'_> {
        let mut tally = Tally::default();
        let kinds: HashMap<&str, &str> = self
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.kind.as_str()))
            .collect();
        for node in &self.nodes {
            tally.node(node, self.extensions.get(&node.id));
        }
        for edge in &self.edges {
            if let (Some(from), Some(to)) =
                (kinds.get(edge.from.as_str()), kinds.get(edge.to.as_str()))
            {
                tally.edge(edge, from, to);
            }
        }
        let mut tagged = HashSet::new();
        for (node, tag) in &self.held {
            if let Some(kind) = kinds.get(node.as_str()) {
                tally.join(HAS_TAG, kind, TAG);
                *tally.tags.entry(tag).or_default() += 1;
                if tagged.insert(node) {
                    tally.field("tags").add(kind, Type::List);
                }
            }
        }
        for (tag, held) in tally.tags.clone() {
            *tally.kinds.entry(TAG).or_default() += 1;
            tally.field(TAG_TEXT).sample(TAG, &json!(tag), held);
        }
        tally
    }
}

/// The members of a JSON column, which the replica hands over as an object
/// or as its text.
fn object(column: Option<&Value>) -> Map<String, Value> {
    match column {
        Some(Value::Object(members)) => members.clone(),
        Some(Value::String(raw)) => serde_json::from_str(raw).unwrap_or_default(),
        _ => Map::new(),
    }
}

/// `find.rs`'s rule (`file_extensions`) over the whole domain: the suffix of
/// a `Resource`'s first live file by entry id, 1 to 12 ASCII letters or
/// digits after a stem, in lowercase. A replica of the graph alone holds no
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
    Ok(rows
        .iter()
        .filter_map(|row| {
            let (stem, suffix) = row.get("name")?.as_str()?.rsplit_once('.')?;
            let format = !stem.is_empty()
                && (1..=12).contains(&suffix.len())
                && suffix.bytes().all(|b| b.is_ascii_alphanumeric());
            format.then_some((text(row, "node")?, suffix.to_ascii_lowercase()))
        })
        .collect())
}

/// A node's date as the river reads it (`river::NODE`): the text or number
/// at `date` in its `okf:extra`, as text.
fn date(properties: &Map<String, Value>) -> Option<Value> {
    match properties.get("okf:extra")?.get("date")? {
        date @ Value::String(_) => Some(date.clone()),
        Value::Number(date) => Some(json!(date.to_string())),
        _ => None,
    }
}

/// A node's band as a query compares it.
fn band(properties: &Map<String, Value>) -> &'static str {
    let importance = properties
        .get("okf:importance")
        .and_then(Value::as_u64)
        .and_then(|importance| u8::try_from(importance).ok());
    match river::priority(importance) {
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

/// One property: a field or a stored key.
#[derive(Default)]
struct Property<'r> {
    count: usize,
    /// How many values are of each [`Type`].
    types: [usize; 6],
    /// How many values each kind, or each relation, has.
    owners: BTreeMap<&'r str, usize>,
    /// How often each value occurs; empty where a list of them says nothing.
    values: HashMap<Value, usize>,
}

impl<'r> Property<'r> {
    /// One more value, on a node of kind or a relation of type `owner`.
    fn add(&mut self, owner: &'r str, of: Type) {
        self.count += 1;
        self.types[of as usize] += 1;
        *self.owners.entry(owner).or_default() += 1;
    }

    /// [`Self::add`], with `value` one of the values listed; `times` ranks it
    /// among them.
    fn sample(&mut self, owner: &'r str, value: &Value, times: usize) {
        self.add(owner, Type::of(value));
        if let Some(seen) = self.values.get_mut(value) {
            *seen += times;
        } else {
            self.values.insert(value.clone(), times);
        }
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
        let long = |value: &Value| {
            let length = match value {
                Value::String(text) => text.chars().count(),
                other => literal(other).chars().count(),
            };
            length > LONG
        };
        if self.values.len() == self.count && self.values.keys().all(long) {
            return Vec::new();
        }
        let literals: BTreeMap<String, usize> = self
            .values
            .iter()
            .filter(|(value, _)| findable(value))
            .map(|(value, times)| (literal(value), *times))
            // Left out, never cut: half a value would find nothing.
            .filter(|(literal, _)| literal.chars().count() <= MAX_SAMPLE)
            .collect();
        let mut samples = most_used(literals);
        samples.truncate(MAX_SAMPLES);
        samples.into_iter().map(|(literal, _)| literal).collect()
    }
}

/// The counts of one domain, by stored name. The maps are ordered as names
/// with the same count are listed.
#[derive(Default)]
struct Tally<'r> {
    kinds: BTreeMap<&'r str, usize>,
    relations: BTreeMap<&'r str, usize>,
    /// By relation, the kind it starts from and the kind it ends on.
    joins: BTreeMap<(&'r str, &'r str, &'r str), usize>,
    /// By place (in [`FIELDS`], [`NODE_KEY`] or [`EDGE_KEY`]) and name.
    properties: BTreeMap<(usize, &'r str), Property<'r>>,
    tags: BTreeMap<&'r str, usize>,
}

impl<'r> Tally<'r> {
    /// A node's field `name`, or a tag's.
    fn field(&mut self, name: &'static str) -> &mut Property<'r> {
        let place = FIELDS
            .iter()
            .position(|field| *field == name)
            .unwrap_or(FIELDS.len());
        self.properties.entry((place, name)).or_default()
    }

    /// The members stored on a node or an edge, without the reserved ones
    /// (`$…`) and the absent ones.
    fn stored(&mut self, place: usize, owner: &'r str, properties: &'r Map<String, Value>) {
        for (key, value) in properties {
            // A node's own field answers for a key spelt as it is.
            let shadowed = place == NODE_KEY && FIELDS.contains(&key.as_str());
            if !(key.starts_with('$') || value.is_null() || shadowed) {
                self.properties
                    .entry((place, key))
                    .or_default()
                    .sample(owner, value, 1);
            }
        }
    }

    fn node(&mut self, node: &'r Node, extension: Option<&String>) {
        let kind = node.kind.as_str();
        *self.kinds.entry(kind).or_default() += 1;
        for name in ["title", "name", "path", "id"] {
            self.field(name).add(kind, Type::Text);
        }
        if node.described {
            self.field("description").add(kind, Type::Text);
        }
        if let Some(extension) = extension {
            self.field("extension").sample(kind, &json!(extension), 1);
        }
        self.field("priority")
            .sample(kind, &json!(band(&node.properties)), 1);
        if let Some(date) = date(&node.properties) {
            self.field("date").add(kind, Type::of(&date));
        }
        self.field("kind").sample(kind, &json!(kind), 1);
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
        let names = self.names();
        let named = |counts: BTreeMap<&str, usize>, ends: &Ends| {
            most_used(counts)
                .into_iter()
                .map(|(name, count)| GraphVocabularyNameVm {
                    name: written(name, ends),
                    label: label(name),
                    count: len(count),
                })
                .collect()
        };
        let owners = |owners: &BTreeMap<&str, usize>, ends: &Ends| {
            most_used(owners.iter().map(|(name, count)| (*name, *count)))
                .into_iter()
                .map(|(name, _)| written(name, ends))
                .collect()
        };
        let joins = most_used(self.joins)
            .into_iter()
            .map(|((relation, from, to), count)| GraphVocabularyJoinVm {
                relation: written(relation, &names.relations),
                from: written(from, &names.kinds),
                to: written(to, &names.kinds),
                count: len(count),
            })
            .collect();
        let properties = self.properties.into_iter().map(|(at, property)| {
            let count = property.count;
            ((at, property), count)
        });
        let properties = most_used(properties)
            .into_iter()
            .map(|(((place, key), property), count)| {
                let (key_ends, kinds, relations) = if place == EDGE_KEY {
                    let relations = owners(&property.owners, &names.relations);
                    (&names.edge_keys, Vec::new(), relations)
                } else {
                    let kinds = owners(&property.owners, &names.kinds);
                    (&names.node_keys, kinds, Vec::new())
                };
                GraphVocabularyPropertyVm {
                    key: written(key, key_ends),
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
            kinds: named(self.kinds, &names.kinds),
            relations: named(self.relations, &names.relations),
            joins,
            properties,
            tags: most_used(self.tags)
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

    /// How the names of each sort end: the ones in use here and the ones
    /// that always mean something, used or not: the reserved ones, a node's
    /// and a relation's fields and the `okf` profile's. A node's keys and a
    /// relation's are one sort, since `x.key` does not say which `x` is.
    ///
    /// `type` alone differs: it is a relation's field and no node's, so
    /// `n.type` can only mean a stored key (`okf:type`), while a relation's
    /// key that ends so is written whole.
    fn names(&self) -> Names {
        // The profile is part of the build: it always reads.
        let profile = Profile::pinned().map_or_else(|_| Vec::new(), |profile| profile.names);
        let profiled = |of: Of| {
            let names = profile.iter().filter(move |name| name.of == of);
            names.map(|name| name.name.as_str())
        };
        let keys = || {
            let fields = NODE_FIELDS.into_iter().chain(EDGE_FIELDS);
            let fields = fields.chain(TAG_FIELDS).chain(FIELDS);
            let fields = fields.chain(profiled(Of::Property));
            fields.chain(self.properties.keys().map(|(_, key)| *key))
        };
        let kinds = RESERVED_KINDS.into_iter().chain(ALIASES);
        let kinds = kinds.chain(profiled(Of::Kind));
        let relations = RESERVED_RELATIONS.into_iter();
        let relations = relations.chain(profiled(Of::Relation));
        Names {
            kinds: ends(kinds.chain(self.kinds.keys().copied())),
            relations: ends(relations.chain(self.relations.keys().copied())),
            node_keys: ends(keys().filter(|key| *key != "type")),
            edge_keys: ends(keys()),
        }
    }
}

/// The greatest count first; equal ones stay in the order given.
fn most_used<T>(counts: impl IntoIterator<Item = (T, usize)>) -> Vec<(T, usize)> {
    let mut counts: Vec<(T, usize)> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| Reverse(*count));
    counts
}

// ── names ──────────────────────────────────────────────────────────────

/// How many names of one sort a word can stand for, by the word in lowercase:
/// a name whole, or a name by its end.
type Ends = HashMap<String, usize>;

struct Names {
    kinds: Ends,
    relations: Ends,
    node_keys: Ends,
    edge_keys: Ends,
}

/// The words for `names`, each name counted once however often it is given.
fn ends<'n>(names: impl IntoIterator<Item = &'n str>) -> Ends {
    let names: HashSet<&str> = names.into_iter().collect();
    let mut ends = Ends::new();
    for name in names {
        let end = end(name);
        *ends.entry(end.to_lowercase()).or_default() += 1;
        if end != name {
            *ends.entry(name.to_lowercase()).or_default() += 1;
        }
    }
    ends
}

/// A name without its namespace, which ends at the first `:` as the
/// contract's does (`is_custom_name`); the whole name when it has none.
fn end(name: &str) -> &str {
    match name.split_once(':') {
        Some((_, end)) if !end.is_empty() => end,
        _ => name,
    }
}

/// The rule for names (JS/AD-4): `name` as a query writes it, among the names
/// of its sort that `ends` counts. Without its namespace when no other name
/// ends so or is so, whatever the case (`okf:links_to` is `links_to`), else
/// whole. A name with no namespace is thereby always itself, and is found,
/// because a whole name wins over one that only ends so.
fn written(name: &str, ends: &Ends) -> String {
    let end = end(name);
    let alone = ends.get(&end.to_lowercase()).is_none_or(|n| *n < 2);
    ticked(if alone { end } else { name })
}

/// `name` in backticks, one inside it doubled, unless it is a plain word.
/// Plain is ASCII only: backticks are right for any reader.
fn ticked(name: &str) -> String {
    let letter = |c: char| c.is_ascii_alphabetic() || c == '_';
    if name.starts_with(letter) && name.chars().all(|c| letter(c) || c.is_ascii_digit()) {
        name.to_owned()
    } else {
        format!("`{}`", name.replace('`', "``"))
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
                .map(|(key, value)| format!("{}: {}", ticked(key), literal(value)))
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

/// A function's name, how it is called, what it answers and its class.
type Function = (&'static str, &'static str, &'static str, &'static str);

#[rustfmt::skip]
const FUNCTIONS: [Function; 61] = [
    ("id", "id(thing)", "The id of a node or a relation.", "scalar"),
    ("labels", "labels(node)", "A node's kind, in a list.", "list"),
    ("type", "type(relation)", "A relation's type.", "scalar"),
    ("properties", "properties(thing)", "All that a node or a relation holds, as a map.", "scalar"),
    ("keys", "keys(thing)", "The names of all that a node, a relation or a map holds.", "list"),
    ("startNode", "startNode(relation)", "The node a relation starts from.", "scalar"),
    ("endNode", "endNode(relation)", "The node a relation ends on.", "scalar"),
    ("nodes", "nodes(path)", "The nodes along a path.", "list"),
    ("relationships", "relationships(path)", "The relations along a path.", "list"),
    ("length", "length(path)", "How many relations a path has.", "scalar"),
    ("size", "size(value)", "How many items a list has, or characters a text.", "list"),
    ("head", "head(list)", "The first item of a list.", "list"),
    ("last", "last(list)", "The last item of a list.", "list"),
    ("tail", "tail(list)", "A list without its first item.", "list"),
    ("reverse", "reverse(value)", "A list or a text from its end to its start.", "list"),
    ("range", "range(first, last [, step])", "The whole numbers from the first to the last.", "list"),
    ("coalesce", "coalesce(value, ...)", "The first of the values that is not null.", "scalar"),
    ("exists", "exists(value)", "Whether a property has a value.", "scalar"),
    ("toLower", "toLower(text)", "A text in small letters.", "scalar"),
    ("toUpper", "toUpper(text)", "A text in capital letters.", "scalar"),
    ("trim", "trim(text)", "A text without the spaces around it.", "scalar"),
    ("lTrim", "lTrim(text)", "A text without the spaces before it.", "scalar"),
    ("rTrim", "rTrim(text)", "A text without the spaces after it.", "scalar"),
    ("replace", "replace(text, part, new)", "A text with every such part changed to the new one.", "scalar"),
    ("split", "split(text, separator)", "The parts of a text between the separators, in a list.", "list"),
    ("substring", "substring(text, start [, length])", "A part of a text, its first character counted as 0.", "scalar"),
    ("left", "left(text, length)", "The first characters of a text.", "scalar"),
    ("right", "right(text, length)", "The last characters of a text.", "scalar"),
    ("toString", "toString(value)", "A value as text.", "scalar"),
    ("toInteger", "toInteger(value)", "A value as a whole number, or null.", "scalar"),
    ("toFloat", "toFloat(value)", "A value as a decimal number, or null.", "scalar"),
    ("toBoolean", "toBoolean(value)", "A value as true or false, or null.", "scalar"),
    ("abs", "abs(number)", "A number without its sign.", "scalar"),
    ("ceil", "ceil(number)", "The nearest whole number not below it.", "scalar"),
    ("floor", "floor(number)", "The nearest whole number not above it.", "scalar"),
    ("round", "round(number)", "The nearest whole number.", "scalar"),
    ("sign", "sign(number)", "-1, 0 or 1: whether a number is below, at or above zero.", "scalar"),
    ("sqrt", "sqrt(number)", "The square root of a number.", "scalar"),
    ("rand", "rand()", "A random number from 0 up to 1.", "scalar"),
    ("date", "date([text])", "Today, or the day a text holds, as 2026-12-18.", "scalar"),
    ("datetime", "datetime([text])", "Now, or the moment a text holds, in ISO form.", "scalar"),
    ("timestamp", "timestamp()", "Now, in milliseconds since 1970.", "scalar"),
    ("count", "count(value)", "How many values are not null; count(*) counts the rows.", "aggregate"),
    ("collect", "collect(value)", "The values that are not null, in a list.", "aggregate"),
    ("sum", "sum(number)", "The sum of the numbers.", "aggregate"),
    ("avg", "avg(number)", "The average of the numbers.", "aggregate"),
    ("min", "min(value)", "The smallest value.", "aggregate"),
    ("max", "max(value)", "The greatest value.", "aggregate"),
    ("stDev", "stDev(number)", "The standard deviation of the numbers, as a sample.", "aggregate"),
    ("percentileCont", "percentileCont(number, share)", "The number that share of them, 0 to 1, lies below.", "aggregate"),
    ("all", "all(item IN list WHERE test)", "Whether every item passes the test.", "list"),
    ("any", "any(item IN list WHERE test)", "Whether at least one item passes the test.", "list"),
    ("none", "none(item IN list WHERE test)", "Whether no item passes the test.", "list"),
    ("single", "single(item IN list WHERE test)", "Whether exactly one item passes the test.", "list"),
    ("reduce", "reduce(total = start, item IN list | step)", "One value made from a list, item by item.", "list"),
    ("db.labels", "db.labels() YIELD label", "Every kind the graph uses.", "procedure"),
    ("db.relationshipTypes", "db.relationshipTypes() YIELD relationshipType", "Every relation type the graph uses.", "procedure"),
    ("db.propertyKeys", "db.propertyKeys() YIELD propertyKey", "Every property key the graph uses.", "procedure"),
    (SEARCHES[0].name, SEARCHES[0].signature, SEARCHES[0].summary, "procedure"),
    (SEARCHES[1].name, SEARCHES[1].signature, SEARCHES[1].summary, "procedure"),
    (SEARCHES[2].name, SEARCHES[2].signature, SEARCHES[2].summary, "procedure"),
];

/// The language's functions and procedures. The list is story 5.1's; story
/// 5.8 reads it from `keeper-cypher`, which will hold the one table.
fn functions() -> Vec<GraphVocabularyFunctionVm> {
    FUNCTIONS
        .iter()
        .map(
            |(name, signature, summary, class)| GraphVocabularyFunctionVm {
                name: (*name).to_owned(),
                signature: (*signature).to_owned(),
                summary: (*summary).to_owned(),
                class: (*class).to_owned(),
            },
        )
        .collect()
}

#[cfg(test)]
#[path = "vocabulary_tests.rs"]
mod tests;
