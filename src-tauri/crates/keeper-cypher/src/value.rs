//! What a cell of an answer holds, and openCypher's three ways to compare
//! it: equality (`=`, where an unknown stays unknown), sameness (`DISTINCT`
//! and grouping, where two unknowns are one) and order (`ORDER BY`, `min`,
//! where everything has a place).

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde_json::{json, Value as Json};

use crate::budget::{heap, shared, Weight};
use crate::graph::Graph;
use crate::plan::Naming;
use crate::time::{beside, instant, Duration};

/// A node of a [`Graph`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// A relation of a [`Graph`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelId(pub u32);

/// The deepest lists and maps stand in one another.
pub(crate) const DEEPEST: u16 = 100;

/// How many bytes a value takes in a row or a list, and what a text, a list,
/// a map and a length of time take beside what is in them. `weighed.rs`
/// holds each against the allocator.
pub(crate) const VALUE: usize = size_of::<Value>();
pub(crate) const TEXT: usize = shared::<Body>();
pub(crate) const LIST: usize = shared::<List>();
pub(crate) const LASTING: usize = shared::<Lasting>();

/// What a map of `entries` takes.
pub(crate) const fn map_weight(entries: usize) -> usize {
    shared::<Map>() + heap(entries.saturating_mul(size_of::<(Text, Value)>()))
}

/// What a path of `long` relations takes.
pub(crate) const fn path_weight(long: usize) -> usize {
    shared::<Path>() + heap((long + 1) * size_of::<NodeId>()) + heap(long * size_of::<RelId>())
}

/// A text, shared by everything that holds it.
#[derive(Clone, Debug)]
pub struct Text(Arc<Body>);

#[derive(Debug)]
struct Body {
    text: Box<str>,
    /// It was read from the graph as one of these names, so what it is
    /// compared with is read as one too, wherever the query has put it.
    naming: Option<Naming>,
    /// Kept for as long as the text is: dropping it gives the bytes back.
    _weight: Weight,
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0.text
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self::new(Box::from(text), Weight::default())
    }
}

impl Text {
    pub(crate) fn new(text: Box<str>, weight: Weight) -> Self {
        Self(Arc::new(Body {
            text,
            naming: None,
            _weight: weight,
        }))
    }

    /// One of the graph's own names.
    pub(crate) fn name(text: &str, naming: Option<Naming>) -> Self {
        Self(Arc::new(Body {
            text: Box::from(text),
            naming,
            _weight: Weight::default(),
        }))
    }
}

/// Nodes and the relations between them, from its start.
#[derive(Debug, Default)]
pub struct Path {
    /// One more than the relations.
    pub nodes: Vec<NodeId>,
    pub relations: Vec<RelId>,
    pub(crate) _weight: Weight,
}

impl PartialEq for Path {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes && self.relations == other.relations
    }
}

/// How deep a value goes, and how large it is with everything in it written
/// out: what is shared inside it is held once but read, compared and printed
/// every time.
#[derive(Clone, Copy, Debug, Default)]
struct Extent {
    depth: u16,
    size: usize,
}

/// A list.
#[derive(Debug, Default)]
pub struct List {
    items: Vec<Value>,
    extent: Extent,
    _weight: Weight,
}

/// A map.
#[derive(Debug, Default)]
pub struct Map {
    /// In the order of their keys.
    entries: Box<[(Text, Value)]>,
    extent: Extent,
    _weight: Weight,
}

/// A length of time in a row.
#[derive(Debug, Default)]
pub struct Lasting {
    duration: Duration,
    _weight: Weight,
}

impl std::ops::Deref for Lasting {
    type Target = Duration;

    fn deref(&self) -> &Duration {
        &self.duration
    }
}

/// One value. Whatever it holds is shared, so a copy takes no more than the
/// value itself.
#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Text),
    List(Arc<List>),
    Map(Arc<Map>),
    Node(NodeId),
    Relation(RelId),
    Path(Arc<Path>),
    Duration(Arc<Lasting>),
}

/// The extent of what holds `items`.
fn around<'v>(items: impl Iterator<Item = &'v Value>) -> Extent {
    items.fold(
        Extent {
            depth: 1,
            size: VALUE,
        },
        |all, item| Extent {
            depth: all.depth.max(item.extent().depth.saturating_add(1)),
            size: all.size.saturating_add(item.extent().size),
        },
    )
}

impl List {
    #[must_use]
    pub fn items(&self) -> &[Value] {
        &self.items
    }
}

impl Map {
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        let at = self.entries.binary_search_by(|(k, _)| (**k).cmp(key));
        at.ok()
            .and_then(|at| self.entries.get(at))
            .map(|(_, value)| value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Text, &Value)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    fn keys(&self) -> impl Iterator<Item = &Text> {
        self.entries.iter().map(|(key, _)| key)
    }

    fn values(&self) -> impl Iterator<Item = &Value> {
        self.entries.iter().map(|(_, value)| value)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

impl std::borrow::Borrow<str> for Text {
    fn borrow(&self) -> &str {
        self
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || **self == **other
    }
}

impl Eq for Text {}

impl PartialOrd for Text {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text {
    fn cmp(&self, other: &Self) -> Ordering {
        (**self).cmp(&**other)
    }
}

impl Hash for Text {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (**self).hash(state);
    }
}

// What the graph and the parameters are made of weighs nothing on a query:
// it is there before the query is.

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Self::Text(Text::from(text))
    }
}

impl From<String> for Value {
    fn from(text: String) -> Self {
        Self::Text(Text::new(text.into_boxed_str(), Weight::default()))
    }
}

impl From<Vec<Value>> for Value {
    fn from(items: Vec<Value>) -> Self {
        Self::list(items, Weight::default())
    }
}

impl From<BTreeMap<Text, Value>> for Value {
    fn from(entries: BTreeMap<Text, Value>) -> Self {
        Self::map(entries.into_iter().collect(), Weight::default())
    }
}

impl Value {
    pub(crate) fn list(items: Vec<Value>, weight: Weight) -> Self {
        let extent = around(items.iter());
        Self::List(Arc::new(List {
            items,
            extent,
            _weight: weight,
        }))
    }

    /// A map of `entries`, of which the last counts where two have one key.
    pub(crate) fn map(mut entries: Vec<(Text, Value)>, weight: Weight) -> Self {
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|later, before| {
            let same = later.0 == before.0;
            if same {
                std::mem::swap(later, before);
            }
            same
        });
        let mut extent = around(entries.iter().map(|(_, value)| value));
        let keys = entries.iter().map(|(key, _)| VALUE + key.len());
        extent.size = keys.fold(extent.size, usize::saturating_add);
        Self::Map(Arc::new(Map {
            entries: entries.into_boxed_slice(),
            extent,
            _weight: weight,
        }))
    }

    pub(crate) fn duration(duration: Duration, weight: Weight) -> Self {
        Self::Duration(Arc::new(Lasting {
            duration,
            _weight: weight,
        }))
    }

    fn extent(&self) -> Extent {
        let flat = |size| Extent { depth: 0, size };
        match self {
            Self::List(list) => list.extent,
            Self::Map(map) => map.extent,
            Self::Text(text) => flat(VALUE + text.len()),
            Self::Path(path) => flat(VALUE + path.nodes.len() * VALUE),
            _ => flat(VALUE),
        }
    }

    pub(crate) fn too_deep(&self) -> bool {
        self.extent().depth > DEEPEST
    }

    /// What it takes beside its own two words, when nothing in it is shared.
    pub(crate) fn weight(&self) -> usize {
        let text = |text: &Text| TEXT + heap(text.len());
        match self {
            Self::Text(words) => text(words),
            Self::List(list) => {
                let items = list.items.iter().map(Self::weight);
                items.fold(
                    LIST + heap(list.items.capacity() * VALUE),
                    usize::saturating_add,
                )
            }
            Self::Map(map) => {
                let entries = map.iter().map(|(key, value)| text(key) + value.weight());
                entries.fold(map_weight(map.len()), usize::saturating_add)
            }
            Self::Path(path) => path_weight(path.relations.len()),
            Self::Duration(_) => LASTING,
            _ => 0,
        }
    }

    /// Whether both are one thing, held twice.
    pub(crate) fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => Arc::ptr_eq(&a.0, &b.0),
            (Self::List(a), Self::List(b)) => Arc::ptr_eq(a, b),
            (Self::Map(a), Self::Map(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Whether a name of the graph's is in it.
    pub(crate) fn names(&self) -> bool {
        match self {
            Self::Text(text) => text.0.naming.is_some(),
            Self::List(list) => list.items.iter().any(Self::names),
            Self::Map(map) => map.values().any(Self::names),
            _ => false,
        }
    }

    /// A text's words; nothing of anything else.
    pub(crate) fn as_text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            _ => "",
        }
    }

    /// How much text it is as long as to read all of it, to compare or to
    /// sort it: a text goes by quickly, a list a thing at a time, four of
    /// them a step.
    pub(crate) fn reading(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::List(_) | Self::Map(_) | Self::Path(_) => self.size().saturating_mul(4),
            _ => 0,
        }
    }

    /// Its bytes with everything in it written out.
    pub(crate) fn size(&self) -> usize {
        self.extent().size
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// `value` read as JSON. A whole number stays whole; what goes deeper
    /// than a value may is unknown.
    #[must_use]
    pub fn from_json(value: &Json) -> Self {
        Self::read(value, 0)
    }

    fn read(value: &Json, depth: u16) -> Self {
        match value {
            Json::Bool(b) => Self::Bool(*b),
            Json::Number(n) => match (n.as_i64(), n.as_f64()) {
                (Some(n), _) => Self::Int(n),
                (None, Some(n)) => Self::Float(n),
                (None, None) => Self::Null,
            },
            Json::String(text) => Self::from(text.as_str()),
            Json::Array(items) if depth < DEEPEST => items
                .iter()
                .map(|item| Self::read(item, depth + 1))
                .collect::<Vec<_>>()
                .into(),
            Json::Object(entries) if depth < DEEPEST => entries
                .iter()
                .map(|(key, item)| (Text::from(key.as_str()), Self::read(item, depth + 1)))
                .collect::<BTreeMap<_, _>>()
                .into(),
            _ => Self::Null,
        }
    }

    /// As JSON; a node and a relation is its id, a path the ids along it.
    #[must_use]
    pub fn to_json(&self, graph: &Graph) -> Json {
        self.to_json_within(graph, &mut { usize::MAX })
            .unwrap_or_default()
    }

    /// The same while it takes no more memory than `room`, which it leaves
    /// so much smaller; `None` when it would. In memory JSON is many times
    /// what it is written out: a map of one member takes some 700 bytes.
    #[must_use]
    pub fn to_json_within(&self, graph: &Graph, room: &mut usize) -> Option<Json> {
        let id = |id: Text, room: &mut usize| {
            *room = room.checked_sub(heap(id.len()))?;
            Some(Json::String((*id).to_owned()))
        };
        Some(match self {
            Self::Null => Json::Null,
            Self::Bool(b) => json!(b),
            Self::Int(n) => json!(n),
            // JSON has no word for infinity.
            Self::Float(n) => json!(n),
            Self::Text(text) => id(text.clone(), room)?,
            Self::List(list) => {
                *room = room.checked_sub(heap(list.items.len() * size_of::<Json>()))?;
                let mut all = Vec::with_capacity(list.items.len());
                for item in &list.items {
                    all.push(item.to_json_within(graph, room)?);
                }
                Json::Array(all)
            }
            Self::Map(map) => {
                *room = room.checked_sub(json_map(map.len()))?;
                let mut all = serde_json::Map::new();
                for (key, item) in map.iter() {
                    *room = room.checked_sub(heap(key.len()))?;
                    all.insert((**key).to_owned(), item.to_json_within(graph, room)?);
                }
                Json::Object(all)
            }
            Self::Node(node) => id(graph.node_key(*node), room)?,
            Self::Relation(relation) => id(graph.relation_key(*relation), room)?,
            Self::Path(path) => {
                let long = path.nodes.len() + path.relations.len();
                *room = room.checked_sub(heap(long * size_of::<Json>()))?;
                let mut ids = Vec::with_capacity(long);
                for (i, node) in path.nodes.iter().enumerate() {
                    ids.push(id(graph.node_key(*node), room)?);
                    if let Some(relation) = path.relations.get(i) {
                        ids.push(id(graph.relation_key(*relation), room)?);
                    }
                }
                Json::Array(ids)
            }
            Self::Duration(lasting) => json!(lasting.duration.to_string()),
        })
    }

    /// In words, for reading and copying: a node is its title, a path its
    /// titles with arrows between.
    #[must_use]
    pub fn to_text(&self, graph: &Graph) -> String {
        self.to_text_within(graph, usize::MAX, usize::MAX)
            .unwrap_or_default()
    }

    /// The same up to the `most` first nodes and as many relations: what
    /// comes after them is left out, from where the next would stand. `None`
    /// when even that is longer than `longest` bytes.
    #[must_use]
    pub fn to_text_within(&self, graph: &Graph, most: usize, longest: usize) -> Option<String> {
        let mut words = Words {
            out: String::new(),
            nodes: most,
            relations: most,
            longest,
            fits: true,
        };
        self.write(graph, &mut words);
        words.fits.then_some(words.out)
    }

    /// Whether all of it is written.
    fn write(&self, graph: &Graph, words: &mut Words) -> bool {
        match self {
            Self::Null => true,
            Self::Bool(b) => words.say(if *b { "true" } else { "false" }),
            Self::Int(n) => words.say(&n.to_string()),
            Self::Float(n) => words.say(&float_text(*n)),
            Self::Text(text) => words.say(text),
            Self::List(list) => (list.items.iter().enumerate())
                .all(|(i, item)| (i == 0 || words.say(", ")) && item.write(graph, words)),
            Self::Map(map) => map.iter().enumerate().all(|(i, (key, item))| {
                (i == 0 || words.say(", "))
                    && words.say(key)
                    && words.say(": ")
                    && item.write(graph, words)
            }),
            Self::Node(id) => words.node(graph, *id),
            Self::Relation(id) => {
                let may = words.relations > 0;
                words.relations = words.relations.saturating_sub(1);
                may && words.say(&graph.relation_words(*id))
            }
            Self::Path(path) => path.nodes.iter().enumerate().all(|(i, node)| {
                let before = i.checked_sub(1).and_then(|i| path.relations.get(i));
                let arrow = before.is_none_or(|relation| {
                    // Which way it runs: a path may go against a relation.
                    let forward = graph.ends(*relation).1 == *node;
                    words.say(if forward { " → " } else { " ← " })
                });
                arrow && words.node(graph, *node)
            }),
            Self::Duration(lasting) => words.say(&lasting.duration.to_string()),
        }
    }

    /// What this is, in words, for a sentence about a mistake.
    pub(crate) fn sort(&self) -> &'static str {
        match self {
            Self::Null => "nothing",
            Self::Bool(_) => "a yes or no",
            Self::Int(_) | Self::Float(_) => "a number",
            Self::Text(_) => "a text",
            Self::List(_) => "a list",
            Self::Map(_) => "a map",
            Self::Node(_) => "a node",
            Self::Relation(_) => "a relation",
            Self::Path(_) => "a path",
            Self::Duration(_) => "a length of time",
        }
    }
}

/// About what a map of JSON takes for `members` beside their keys and what is
/// in them: its tree has leaves of eleven, of which half may be free.
fn json_map(members: usize) -> usize {
    let leaf = heap(11 * (size_of::<String>() + size_of::<Json>()) + 16);
    members.div_ceil(6) * leaf + members / 36 * leaf / 2
}

/// A value being written in words.
struct Words {
    out: String,
    /// How many nodes and relations still may be.
    nodes: usize,
    relations: usize,
    longest: usize,
    /// It is not longer than that.
    fits: bool,
}

impl Words {
    /// Write `words`, or stop.
    fn say(&mut self, words: &str) -> bool {
        self.fits = words.len() <= self.longest.saturating_sub(self.out.len());
        if self.fits {
            self.out.push_str(words);
        }
        self.fits
    }

    fn node(&mut self, graph: &Graph, id: NodeId) -> bool {
        let may = self.nodes > 0;
        self.nodes = self.nodes.saturating_sub(1);
        may && self.say(&graph.title(id))
    }
}

/// A number with a point as Cypher prints it.
pub(crate) fn float_text(n: f64) -> String {
    if n.is_nan() {
        "NaN".to_owned()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else if n != 0.0 && !(1e-4..1e16).contains(&n.abs()) {
        format!("{n:E}")
    } else {
        format!("{n:?}")
    }
}

// ── comparing ──────────────────────────────────────────────────────────

/// A whole number beside one with a point, exactly.
fn whole_beside(a: i64, b: f64) -> Option<Ordering> {
    if b.is_nan() {
        return None;
    }
    // Past the whole numbers' range the sign decides.
    if b >= 9_223_372_036_854_775_808.0 {
        return Some(Ordering::Less);
    }
    if b < -9_223_372_036_854_775_808.0 {
        return Some(Ordering::Greater);
    }
    #[allow(clippy::cast_possible_truncation)]
    let floor = b.floor() as i64;
    Some(a.cmp(&floor).then_with(|| {
        if b.fract() == 0.0 {
            Ordering::Equal
        } else {
            Ordering::Less
        }
    }))
}

fn numbers(a: &Value, b: &Value) -> Option<Option<Ordering>> {
    Some(match (a, b) {
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Int(a), Value::Float(b)) => whole_beside(*a, *b),
        (Value::Float(a), Value::Int(b)) => whole_beside(*b, *a).map(Ordering::reverse),
        _ => return None,
    })
}

/// `a` and `b` as they are compared when one of them is a name of the
/// graph's: the other is read as such a name, `Folder` as `Collection`.
fn as_names(a: &Text, b: &Text, graph: &Graph) -> Option<(Text, Text)> {
    match (a.0.naming, b.0.naming) {
        (Some(naming), None) => Some((a.clone(), graph.names(naming).full(b))),
        (None, Some(naming)) => Some((graph.names(naming).full(a), b.clone())),
        _ => None,
    }
}

/// `a = b`: `None` when it cannot be known.
pub(crate) fn equals(a: &Value, b: &Value, graph: &Graph) -> Option<bool> {
    if let Some(order) = numbers(a, b) {
        return Some(order == Some(Ordering::Equal));
    }
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => None,
        (Value::List(a), Value::List(b)) => {
            if a.items.len() != b.items.len() {
                return Some(false);
            }
            all_equal(a.items.iter().zip(&b.items), graph)
        }
        (Value::Map(a), Value::Map(b)) => {
            if !a.keys().eq(b.keys()) {
                return Some(false);
            }
            all_equal(a.values().zip(b.values()), graph)
        }
        (Value::Text(a), Value::Text(b)) if a != b => match as_names(a, b, graph) {
            Some((a, b)) => Some(a == b),
            None => Some(instant(a) == instant(b)),
        },
        _ => Some(same(a, b)),
    }
}

fn all_equal<'v>(
    pairs: impl Iterator<Item = (&'v Value, &'v Value)>,
    graph: &Graph,
) -> Option<bool> {
    let mut known = Some(true);
    for (a, b) in pairs {
        match equals(a, b, graph) {
            Some(true) => {}
            Some(false) => return Some(false),
            None => known = None,
        }
    }
    known
}

/// How `a` stands to `b` under `<`: `None` when it cannot be known, and
/// `Some(None)` when it is neither less, equal nor more (`NaN`).
pub(crate) fn compare(a: &Value, b: &Value, graph: &Graph) -> Option<Option<Ordering>> {
    if let Some(order) = numbers(a, b) {
        return Some(order);
    }
    match (a, b) {
        (Value::Text(a), Value::Text(b)) => Some(Some(match as_names(a, b, graph) {
            Some((a, b)) => a.cmp(&b),
            None if Arc::ptr_eq(&a.0, &b.0) => Ordering::Equal,
            None => beside(a, b),
        })),
        (Value::Bool(a), Value::Bool(b)) => Some(Some(a.cmp(b))),
        (Value::List(a), Value::List(b)) => {
            for (a, b) in a.items.iter().zip(&b.items) {
                match compare(a, b, graph) {
                    Some(Some(Ordering::Equal)) => {}
                    other => return other,
                }
            }
            Some(Some(a.items.len().cmp(&b.items.len())))
        }
        _ => None,
    }
}

/// The place of two texts in an order: as they are written, but for a moment
/// with its time, which stands where it happens ([`instant`]).
fn texts(a: &Text, b: &Text) -> Ordering {
    match (instant(a), instant(b)) {
        // One text is not walked to find that it is itself.
        (Cow::Borrowed(_), Cow::Borrowed(_)) if Arc::ptr_eq(&a.0, &b.0) => Ordering::Equal,
        (a, b) => a.cmp(&b),
    }
}

/// Whether `a` and `b` are one value to `DISTINCT` and to a group.
pub(crate) fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan() => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Text(a), Value::Text(b)) => a == b || instant(a) == instant(b),
        (Value::Node(a), Value::Node(b)) => a == b,
        (Value::Relation(a), Value::Relation(b)) => a == b,
        (Value::Path(a), Value::Path(b)) => a == b,
        (Value::Duration(a), Value::Duration(b)) => a.duration == b.duration,
        (Value::List(a), Value::List(b)) => {
            Arc::ptr_eq(a, b)
                || (a.items.len() == b.items.len()
                    && a.items.iter().zip(&b.items).all(|(a, b)| same(a, b)))
        }
        (Value::Map(a), Value::Map(b)) if Arc::ptr_eq(a, b) => true,
        (Value::Map(a), Value::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((k, a), (l, b))| k == l && same(a, b))
        }
        _ => matches!(numbers(a, b), Some(Some(Ordering::Equal))),
    }
}

/// Where a sort of value stands among the others, from the first.
fn rank(value: &Value) -> u8 {
    match value {
        Value::Map(_) => 0,
        Value::Node(_) => 1,
        Value::Relation(_) => 2,
        Value::List(_) => 3,
        Value::Path(_) => 4,
        Value::Duration(_) => 5,
        Value::Text(_) => 6,
        Value::Bool(_) => 7,
        Value::Int(_) | Value::Float(_) => 8,
        Value::Null => 9,
    }
}

/// The place of `a` before or after `b` in an ordered answer: maps, nodes,
/// relations, lists, paths, texts, yes and no, numbers, and nothing last.
pub(crate) fn order(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Map(a), Value::Map(b)) if Arc::ptr_eq(a, b) => Ordering::Equal,
        (Value::List(a), Value::List(b)) if Arc::ptr_eq(a, b) => Ordering::Equal,
        (Value::Map(a), Value::Map(b)) => a
            .keys()
            .cmp(b.keys())
            .then_with(|| in_turn(a.values(), b.values())),
        (Value::Node(a), Value::Node(b)) => a.cmp(b),
        (Value::Relation(a), Value::Relation(b)) => a.cmp(b),
        (Value::List(a), Value::List(b)) => in_turn(a.items.iter(), b.items.iter()),
        (Value::Path(a), Value::Path(b)) => {
            let ids = |p: &Path| -> Vec<u32> {
                let mut ids = Vec::with_capacity(p.nodes.len() * 2);
                for (i, node) in p.nodes.iter().enumerate() {
                    ids.push(node.0);
                    ids.extend(p.relations.get(i).map(|r| r.0));
                }
                ids
            };
            ids(a).cmp(&ids(b))
        }
        (Value::Duration(a), Value::Duration(b)) => a.about().cmp(&b.about()),
        (Value::Text(a), Value::Text(b)) => texts(a, b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        _ => match numbers(a, b) {
            Some(Some(order)) => order,
            // `NaN` is more than every number.
            Some(None) => {
                let nan = |v: &Value| matches!(v, Value::Float(n) if n.is_nan());
                nan(a).cmp(&nan(b))
            }
            None => rank(a).cmp(&rank(b)),
        },
    }
}

fn in_turn<'v>(a: impl Iterator<Item = &'v Value>, b: impl Iterator<Item = &'v Value>) -> Ordering {
    let mut b = b.fuse();
    for a in a {
        let Some(b) = b.next() else {
            return Ordering::Greater;
        };
        match order(a, b) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    if b.next().is_some() {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

/// Values as the key of a group or of a row already seen.
#[derive(Clone, Debug)]
pub(crate) struct Key(pub Vec<Value>);

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.0.iter().zip(&other.0).all(|(a, b)| same(a, b))
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for value in &self.0 {
            hash(value, state);
        }
    }
}

fn hash<H: Hasher>(value: &Value, state: &mut H) {
    rank(value).hash(state);
    match value {
        Value::Null => {}
        Value::Bool(b) => b.hash(state),
        Value::Int(n) => n.hash(state),
        Value::Float(n) => {
            // A whole number hashes as one, however it is written.
            #[allow(clippy::cast_possible_truncation)]
            let whole = *n as i64;
            if n.is_nan() {
                f64::NAN.to_bits().hash(state);
            } else if numbers(&Value::Int(whole), value) == Some(Some(Ordering::Equal)) {
                whole.hash(state);
            } else {
                n.to_bits().hash(state);
            }
        }
        Value::Text(text) => instant(text).hash(state),
        Value::List(list) => list.items.iter().for_each(|v| hash(v, state)),
        Value::Map(map) => {
            for (key, v) in map.iter() {
                key.hash(state);
                hash(v, state);
            }
        }
        Value::Node(id) => id.hash(state),
        Value::Relation(id) => id.hash(state),
        Value::Path(path) => {
            path.nodes.hash(state);
            path.relations.hash(state);
        }
        Value::Duration(lasting) => lasting.duration.hash(state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: Vec<Value>) -> Value {
        Value::from(items)
    }

    /// Rows and lists are counted by this.
    #[test]
    fn a_value_is_two_words() {
        assert_eq!(VALUE, 16);
    }

    #[test]
    fn equality_keeps_the_unknown_unknown() {
        let graph = Graph::builder().build();
        let (one, two, null) = (Value::Int(1), Value::Int(2), Value::Null);
        assert_eq!(equals(&one, &Value::Float(1.0), &graph), Some(true));
        assert_eq!(equals(&one, &null, &graph), None);
        assert_eq!(equals(&one, &Value::from("1"), &graph), Some(false));
        let known = list(vec![one.clone(), two.clone()]);
        let unknown = list(vec![one.clone(), null.clone()]);
        assert_eq!(equals(&known, &unknown, &graph), None);
        let other = list(vec![two, null.clone()]);
        assert_eq!(equals(&known, &other, &graph), Some(false));
        assert_eq!(equals(&known, &list(vec![one]), &graph), Some(false));
        let nan = Value::Float(f64::NAN);
        assert_eq!(equals(&nan, &nan, &graph), Some(false));
        assert!(same(&nan, &nan) && same(&null, &null));
    }

    #[test]
    fn whole_and_broken_numbers_compare_exactly() {
        let big = (1_i64 << 53) + 1;
        #[allow(clippy::cast_precision_loss)]
        let near = (1_i64 << 53) as f64;
        assert_eq!(whole_beside(big, near), Some(Ordering::Greater));
        assert_eq!(whole_beside(-3, -2.5), Some(Ordering::Less));
        assert_eq!(whole_beside(-2, -2.5), Some(Ordering::Greater));
        assert_eq!(whole_beside(i64::MAX, 1e300), Some(Ordering::Less));
    }

    #[test]
    fn everything_has_its_place_in_an_order() {
        let sorted = [
            Value::from(BTreeMap::from([(Text::from("a"), Value::Int(1))])),
            Value::Node(NodeId(0)),
            Value::Relation(RelId(0)),
            list(vec![]),
            list(vec![Value::Int(1)]),
            list(vec![Value::Int(1), Value::Int(0)]),
            Value::from("A"),
            Value::from("a"),
            Value::Bool(false),
            Value::Bool(true),
            Value::Float(-1.5),
            Value::Int(1),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NAN),
            Value::Null,
        ];
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(order(a, b), i.cmp(&j), "{a:?} beside {b:?}");
            }
        }
    }

    #[test]
    fn a_number_is_printed_as_cypher_prints_it() {
        assert_eq!(float_text(1.0), "1.0");
        assert_eq!(float_text(0.1), "0.1");
        assert_eq!(float_text(-0.0), "-0.0");
        assert_eq!(float_text(1e20), "1E20");
        assert_eq!(float_text(f64::NEG_INFINITY), "-Infinity");
    }
}
