//! A graph in memory: nodes of one kind each, relations of one type each,
//! and the properties of both. Built once and then only read, by as many
//! queries at a time as ask.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use crate::ast::Dir;
use crate::budget::{heap, Meter, Weight};
use crate::names::{fold, NameOf, Names};
use crate::plan::Naming;
use crate::problem::{Fallible, Span};
use crate::value::{Key, NodeId, Path, RelId, Text, Value};

/// The property holding a node's or a relation's own id.
pub(crate) const ID: &str = "id";
/// The properties that hold a node's kind and a relation's type.
pub(crate) const KIND: &str = "kind";
pub(crate) const TYPE: &str = "type";
/// The properties a node is shown by, the first that is there.
const TITLES: [&str; 2] = ["title", "text"];

/// The most properties an index is kept of: each takes a place for every
/// node, and the graph outlives the query that asked.
const INDEXES: usize = 16;

type Props = Box<[(u32, Value)]>;

/// Of one property: each value with the nodes that have it.
#[derive(Debug)]
pub(crate) struct Index {
    nodes: HashMap<Key, Vec<NodeId>>,
    /// How many nodes have the property.
    having: usize,
    /// What all of it takes.
    bytes: usize,
    /// How much text was walked to make it.
    walked: usize,
}

/// The indexes one query has looked in, each kept until the query ends: a
/// query that names more properties than the graph keeps indexes of makes
/// each once, and pays for it.
#[derive(Default)]
pub(crate) struct Lookups(HashMap<u32, (Arc<Index>, Weight)>);

impl Lookups {
    /// The index of property `key`.
    fn index(
        &mut self,
        graph: &Graph,
        key: u32,
        meter: &mut Meter<'_>,
        span: Span,
    ) -> Fallible<&Arc<Index>> {
        let (index, _) = match self.0.entry(key) {
            Entry::Occupied(before) => before.into_mut(),
            Entry::Vacant(place) => {
                // Every node is looked at to make one, and it is made in one
                // go: the clock is read just before.
                meter.step(graph.len(), span)?;
                let (index, made) = graph.index(key);
                if made {
                    meter.walk(index.walked, span)?;
                }
                let weight = meter.take(index.bytes, span)?;
                place.insert((index, weight))
            }
        };
        Ok(index)
    }

    /// How many nodes have one and the same value of property `key`, as a
    /// rule: those that have it, by how many values it has among them.
    pub fn alike(
        &mut self,
        graph: &Graph,
        key: u32,
        meter: &mut Meter<'_>,
        span: Span,
    ) -> Fallible<usize> {
        let index = self.index(graph, key, meter, span)?;
        Ok(index.having.div_ceil(index.nodes.len().max(1)))
    }

    /// The nodes whose property `key` is `value`.
    pub fn nodes(
        &mut self,
        graph: &Graph,
        (key, value): (u32, &Value),
        meter: &mut Meter<'_>,
        span: Span,
    ) -> Fallible<Having> {
        meter.walk(value.reading(), span)?;
        let index = Arc::clone(self.index(graph, key, meter, span)?);
        // Every kind is a name: what is looked for is read as one.
        let value = match value {
            Value::Text(text) if Some(key) == graph.kind_key => Value::Text(graph.kinds.full(text)),
            value => value.clone(),
        };
        Ok(Having {
            index,
            value: Key(vec![value]),
        })
    }

    /// Deduplicated nodes whose property `key` matches any non-null value in
    /// `items`, in ascending [`NodeId`] order, with all temporary memory and
    /// work metered against `meter`.
    pub fn nodes_in(
        &mut self,
        graph: &Graph,
        key: u32,
        items: &[Value],
        meter: &mut Meter<'_>,
        span: Span,
    ) -> Fallible<(Vec<NodeId>, Weight)> {
        let mut seen_keys: HashSet<Key> = HashSet::new();
        let mut seen_weight = Weight::default();
        let mut matched: Vec<NodeId> = Vec::new();
        let mut matched_weight = Weight::default();
        let mut index: Option<Arc<Index>> = None;
        let key_entry_bytes = heap(size_of::<Value>()) + size_of::<Key>() + 1;
        for item in items {
            meter.step(1, span)?;
            if item.is_null() {
                continue;
            }
            meter.walk(item.reading(), span)?;
            let lookup_key = match item {
                Value::Text(text) if Some(key) == graph.kind_key => {
                    Key(vec![Value::Text(graph.kinds.full(text))])
                }
                value => Key(vec![value.clone()]),
            };
            if seen_keys.contains(&lookup_key) {
                continue;
            }
            let idx = match &index {
                Some(idx) => Arc::clone(idx),
                None => {
                    let built = Arc::clone(self.index(graph, key, meter, span)?);
                    index = Some(Arc::clone(&built));
                    built
                }
            };
            let Some(bucket) = idx.nodes.get(&lookup_key) else {
                continue;
            };
            if bucket.is_empty() {
                continue;
            }
            if seen_keys.len() == seen_keys.capacity() {
                let next_cap = (seen_keys.capacity() * 2).max(4);
                let next_weight = meter.take(next_cap * 8 / 7 * key_entry_bytes, span)?;
                seen_keys.reserve(next_cap - seen_keys.len());
                seen_weight = next_weight;
            }
            meter.step(bucket.len(), span)?;
            let needed = matched.len().saturating_add(bucket.len());
            if needed > matched.capacity() {
                let next_cap = needed.max(matched.capacity().saturating_mul(2)).max(4);
                let next_weight = meter.take(heap(next_cap * size_of::<NodeId>()), span)?;
                matched.reserve_exact(next_cap - matched.len());
                matched_weight = next_weight;
            }
            matched.extend_from_slice(bucket);
            seen_keys.insert(lookup_key);
        }
        let multi_bucket = seen_keys.len() > 1;
        drop(seen_keys);
        drop(seen_weight);
        if multi_bucket && matched.len() > 1 {
            let log_n = (usize::BITS - matched.len().leading_zeros()) as usize;
            meter.step(matched.len().saturating_mul(log_n.max(1)), span)?;
            matched.sort_unstable();
            matched.dedup();
        }
        Ok((matched, matched_weight))
    }
}

/// Where the nodes with one value stand.
pub(crate) struct Having {
    index: Arc<Index>,
    value: Key,
}

impl Having {
    pub fn nodes(&self) -> &[NodeId] {
        let nodes = self.index.nodes.get(&self.value);
        nodes.map_or(&[], Vec::as_slice)
    }
}

#[derive(Debug)]
struct Node {
    kind: u32,
    props: Props,
    out: Vec<RelId>,
    into: Vec<RelId>,
}

#[derive(Debug)]
struct Relation {
    sort: u32,
    from: NodeId,
    to: NodeId,
    props: Props,
}

/// The graph a query reads.
#[derive(Debug)]
pub struct Graph {
    nodes: Vec<Node>,
    relations: Vec<Relation>,
    by_kind: Vec<Vec<NodeId>>,
    by_sort: Vec<usize>,
    pub(crate) kinds: Names,
    pub(crate) sorts: Names,
    pub(crate) node_keys: Names,
    pub(crate) relation_keys: Names,
    /// Keys inside a property that is a map, folded, with that property.
    inner: HashMap<String, (u32, Text)>,
    /// Properties of nodes, and of relations, read only when they are named.
    quiet: [Vec<Text>; 2],
    /// The id key of a node, the keys it is shown by, and the id key of a
    /// relation.
    id_key: Option<u32>,
    kind_key: Option<u32>,
    title_keys: Vec<u32>,
    relation_id_key: Option<u32>,
    /// Made the first time a query asks for a property's value; the one
    /// asked for last stands last.
    indexes: Mutex<Vec<(u32, Arc<Index>)>>,
}

fn of(props: &Props, key: u32) -> Option<&Value> {
    props
        .binary_search_by_key(&key, |(key, _)| *key)
        .ok()
        .and_then(|at| props.get(at))
        .map(|(_, value)| value)
}

impl Graph {
    #[must_use]
    pub fn builder() -> GraphBuilder {
        GraphBuilder {
            kinds: Names::of(Naming::Kind),
            sorts: Names::of(Naming::Relation),
            ..GraphBuilder::default()
        }
    }

    /// Whether the index of property `key` finds every node whose value is
    /// `value` to a comparison. A name of the graph's equals its short word
    /// too, which only the kinds are kept by.
    pub(crate) fn tells(&self, key: u32, value: &Value) -> bool {
        Some(key) == self.kind_key || !value.names()
    }

    pub(crate) fn names(&self, naming: Naming) -> &Names {
        match naming {
            Naming::Kind => &self.kinds,
            Naming::Relation => &self.sorts,
        }
    }

    /// `name`, one of this graph's, as a query of it writes it: without its
    /// namespace where that finds it and nothing else, in backticks where it
    /// needs them.
    #[must_use]
    pub fn written(&self, of: NameOf, name: &str) -> String {
        match of {
            NameOf::Kind => &self.kinds,
            NameOf::Relation => &self.sorts,
            NameOf::NodeKey => &self.node_keys,
            NameOf::RelationKey => &self.relation_keys,
        }
        .literal(name)
    }

    /// How many nodes there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = NodeId> {
        (0..u32::try_from(self.nodes.len()).unwrap_or(u32::MAX)).map(NodeId)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub(crate) fn kind(&self, id: NodeId) -> u32 {
        self.nodes[id.0 as usize].kind
    }

    pub(crate) fn sort(&self, id: RelId) -> u32 {
        self.relations[id.0 as usize].sort
    }

    pub(crate) fn of_kind(&self, kind: u32) -> &[NodeId] {
        self.by_kind.get(kind as usize).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn how_many(&self, sort: u32) -> usize {
        self.by_sort.get(sort as usize).copied().unwrap_or(0)
    }

    /// Where a relation starts and ends.
    #[must_use]
    pub fn ends(&self, id: RelId) -> (NodeId, NodeId) {
        let relation = &self.relations[id.0 as usize];
        (relation.from, relation.to)
    }

    /// The kind of a node, as its row says it.
    #[must_use]
    pub fn kind_name(&self, id: NodeId) -> Text {
        self.kinds.get(self.kind(id))
    }

    /// The type of a relation, as its row says it.
    #[must_use]
    pub fn relation_name(&self, id: RelId) -> Text {
        self.sorts.get(self.sort(id))
    }

    pub(crate) fn node_value(&self, id: NodeId, key: u32) -> Option<&Value> {
        of(&self.nodes[id.0 as usize].props, key)
    }

    pub(crate) fn relation_value(&self, id: RelId, key: u32) -> Option<&Value> {
        of(&self.relations[id.0 as usize].props, key)
    }

    /// The properties of a node, but for the quiet ones.
    pub(crate) fn node_props(&self, id: NodeId) -> impl Iterator<Item = (Text, &Value)> {
        self.nodes[id.0 as usize]
            .props
            .iter()
            .map(|(key, value)| (self.node_keys.get(*key), value))
            .filter(|(key, _)| !self.quiet[0].contains(key))
    }

    pub(crate) fn relation_props(&self, id: RelId) -> impl Iterator<Item = (Text, &Value)> {
        self.relations[id.0 as usize]
            .props
            .iter()
            .map(|(key, value)| (self.relation_keys.get(*key), value))
            .filter(|(key, _)| !self.quiet[1].contains(key))
    }

    /// All properties of a node, a relation or a map, but for the quiet
    /// ones, and how many those are at most.
    pub(crate) fn props<'v>(
        &'v self,
        of: &'v Value,
    ) -> (usize, Box<dyn Iterator<Item = (Text, Value)> + 'v>) {
        fn own((key, value): (Text, &Value)) -> (Text, Value) {
            (key, value.clone())
        }
        match of {
            Value::Node(id) => (
                self.nodes[id.0 as usize].props.len(),
                Box::new(self.node_props(*id).map(own)),
            ),
            Value::Relation(id) => (
                self.relations[id.0 as usize].props.len(),
                Box::new(self.relation_props(*id).map(own)),
            ),
            Value::Map(map) => (
                map.len(),
                Box::new(map.iter().map(|(key, value)| (key.clone(), value.clone()))),
            ),
            _ => (0, Box::new(std::iter::empty())),
        }
    }

    /// A node's own id.
    #[must_use]
    pub fn node_key(&self, id: NodeId) -> Text {
        text(self.id_key.and_then(|key| self.node_value(id, key)))
            .unwrap_or_else(|| Text::from(id.0.to_string().as_str()))
    }

    /// A relation's own id.
    #[must_use]
    pub fn relation_key(&self, id: RelId) -> Text {
        text(
            self.relation_id_key
                .and_then(|key| self.relation_value(id, key)),
        )
        .unwrap_or_else(|| Text::from(id.0.to_string().as_str()))
    }

    /// The words a node is shown by.
    #[must_use]
    pub fn title(&self, id: NodeId) -> Text {
        let mut titles = self.title_keys.iter();
        titles
            .find_map(|key| text(self.node_value(id, *key)))
            .unwrap_or_else(|| self.node_key(id))
    }

    /// A relation's type in words: `okf:links_to` is `links to`.
    #[must_use]
    pub fn relation_words(&self, id: RelId) -> String {
        let name = self.relation_name(id);
        let short = name.split_once(':').map_or(&*name, |(_, short)| short);
        short.replace('_', " ").to_lowercase()
    }

    /// The next relation at `node` in direction `dir`, and the node at its
    /// other end; `at` counts them. A relation from a node to itself is met
    /// once in either direction.
    pub(crate) fn next_at(
        &self,
        node: NodeId,
        dir: Dir,
        at: &mut usize,
    ) -> Option<(RelId, NodeId)> {
        let node_id = node;
        let node = &self.nodes[node.0 as usize];
        let (first, second): (&[RelId], &[RelId]) = match dir {
            Dir::Out => (&node.out, &[]),
            Dir::In => (&node.into, &[]),
            Dir::Both => (&node.out, &node.into),
        };
        loop {
            let here = *at;
            *at += 1;
            if let Some(id) = first.get(here) {
                let (from, to) = self.ends(*id);
                return Some((*id, if dir == Dir::In { from } else { to }));
            }
            let id = second.get(here - first.len())?;
            let (from, _) = self.ends(*id);
            if from != node_id {
                return Some((*id, from));
            }
        }
    }

    /// Go one relation further from the end of `path`.
    pub(crate) fn append(&self, path: &mut Path, id: RelId) {
        let (from, to) = self.ends(id);
        let here = path.nodes.last().copied();
        path.nodes.push(if here == Some(from) { to } else { from });
        path.relations.push(id);
    }

    /// The index of property `key`, and whether it was made now. The one
    /// longest unasked for gives way to it.
    fn index(&self, key: u32) -> (Arc<Index>, bool) {
        let mut indexes = self.indexes.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = indexes.iter().position(|(of, _)| *of == key) {
            let asked = indexes.remove(at);
            let index = Arc::clone(&asked.1);
            indexes.push(asked);
            return (index, false);
        }
        if indexes.len() >= INDEXES {
            indexes.remove(0);
        }
        let mut index = Index {
            nodes: HashMap::new(),
            having: 0,
            bytes: 0,
            walked: 0,
        };
        for (i, node) in self.nodes.iter().enumerate() {
            if let Some(value) = of(&node.props, key) {
                index.having += 1;
                index.walked += value.reading();
                let nodes = index.nodes.entry(Key(vec![value.clone()])).or_default();
                nodes.push(NodeId(u32::try_from(i).unwrap_or(u32::MAX)));
            }
        }
        let entry = heap(size_of::<Value>()) + size_of::<(Key, Vec<NodeId>)>() + 1;
        let nodes = index
            .nodes
            .values()
            .map(|nodes| heap(nodes.capacity() * size_of::<NodeId>()));
        index.bytes = nodes.sum::<usize>() + index.nodes.capacity() * 8 / 7 * entry;
        let index = Arc::new(index);
        indexes.push((key, Arc::clone(&index)));
        (index, true)
    }

    /// The map property that holds `key`, as a query writes the way to it.
    pub(crate) fn inside(&self, key: &str) -> Option<String> {
        self.inner.get(&fold(key)).map(|(outer, key)| {
            format!(
                "{}.{}",
                self.node_keys.written(*outer),
                crate::lexer::name_literal(key)
            )
        })
    }

    /// The kinds with at least one node, most of them first.
    pub(crate) fn kinds_here(&self) -> Vec<(u32, usize)> {
        most_first(self.by_kind.iter().map(Vec::len))
    }

    /// The relation types with at least one relation, most of them first.
    pub(crate) fn sorts_here(&self) -> Vec<(u32, usize)> {
        most_first(self.by_sort.iter().copied())
    }

    /// The property keys some node or relation has, in order.
    pub(crate) fn keys_here(&self) -> Vec<Text> {
        let ids = |count: usize| 0..u32::try_from(count).unwrap_or(u32::MAX);
        let nodes = ids(self.nodes.len()).flat_map(|id| self.node_props(NodeId(id)));
        let relations = ids(self.relations.len()).flat_map(|id| self.relation_props(RelId(id)));
        let keys: BTreeSet<Text> = nodes.chain(relations).map(|(key, _)| key).collect();
        keys.into_iter().collect()
    }
}

fn most_first(counts: impl Iterator<Item = usize>) -> Vec<(u32, usize)> {
    let mut all: Vec<(u32, usize)> = counts
        .enumerate()
        .filter(|(_, n)| *n > 0)
        .filter_map(|(i, n)| Some((u32::try_from(i).ok()?, n)))
        .collect();
    all.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    all
}

fn text(value: Option<&Value>) -> Option<Text> {
    match value {
        Some(Value::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

/// Puts a [`Graph`] together.
#[derive(Debug, Default)]
pub struct GraphBuilder {
    nodes: Vec<Node>,
    relations: Vec<Relation>,
    kinds: Names,
    sorts: Names,
    node_keys: Names,
    relation_keys: Names,
    inner: HashMap<String, (u32, Text)>,
    quiet: [Vec<Text>; 2],
}

impl GraphBuilder {
    /// A property of nodes a query can name that `keys`, `properties` and
    /// `.*` leave out: a row's own bookkeeping.
    #[must_use]
    pub fn quiet_node_key(mut self, name: &str) -> Self {
        self.quiet[0].push(Text::from(name));
        self.knows_node_key(name)
    }

    /// The same for a property of relations.
    #[must_use]
    pub fn quiet_relation_key(mut self, name: &str) -> Self {
        self.quiet[1].push(Text::from(name));
        self.knows_relation_key(name)
    }

    /// A kind a query may name although no node may have it.
    #[must_use]
    pub fn knows_kind(mut self, name: &str) -> Self {
        self.kinds.add(name);
        self
    }

    /// Another word for a kind.
    #[must_use]
    pub fn also_kind(mut self, word: &'static str, name: &str) -> Self {
        self.kinds.also(word, name);
        self
    }

    /// A relation type a query may name although there may be none.
    #[must_use]
    pub fn knows_relation(mut self, name: &str) -> Self {
        self.sorts.add(name);
        self
    }

    /// A property of nodes a query may name although none may have it.
    #[must_use]
    pub fn knows_node_key(mut self, name: &str) -> Self {
        self.node_keys.add(name);
        self
    }

    /// A property of relations a query may name although none may have it.
    #[must_use]
    pub fn knows_relation_key(mut self, name: &str) -> Self {
        self.relation_keys.add(name);
        self
    }

    /// Add a node. Values that are nothing are left out.
    pub fn node<'k>(
        &mut self,
        kind: &str,
        props: impl IntoIterator<Item = (&'k str, Value)>,
    ) -> NodeId {
        let id = NodeId(u32::try_from(self.nodes.len()).unwrap_or(u32::MAX));
        let kind_id = self.kinds.add(kind);
        let named = (KIND, kind, self.kinds.get(kind_id));
        let props = gather(&mut self.node_keys, props, named);
        for (key, value) in &props {
            if let Value::Map(map) = value {
                for (inner, _) in map.iter() {
                    self.inner
                        .entry(fold(inner))
                        .or_insert_with(|| (*key, inner.clone()));
                }
            }
        }
        self.nodes.push(Node {
            kind: kind_id,
            props,
            out: Vec::new(),
            into: Vec::new(),
        });
        id
    }

    /// Add a relation between two nodes added before.
    pub fn relation<'k>(
        &mut self,
        name: &str,
        from: NodeId,
        to: NodeId,
        props: impl IntoIterator<Item = (&'k str, Value)>,
    ) -> RelId {
        let id = RelId(u32::try_from(self.relations.len()).unwrap_or(u32::MAX));
        self.nodes[from.0 as usize].out.push(id);
        self.nodes[to.0 as usize].into.push(id);
        let sort = self.sorts.add(name);
        let named = (TYPE, name, self.sorts.get(sort));
        self.relations.push(Relation {
            sort,
            from,
            to,
            props: gather(&mut self.relation_keys, props, named),
        });
        id
    }

    #[must_use]
    pub fn build(self) -> Graph {
        let mut by_kind = vec![Vec::new(); self.kinds.len()];
        for (i, node) in self.nodes.iter().enumerate() {
            by_kind[node.kind as usize].push(NodeId(u32::try_from(i).unwrap_or(u32::MAX)));
        }
        let mut by_sort = vec![0; self.sorts.len()];
        for relation in &self.relations {
            by_sort[relation.sort as usize] += 1;
        }
        let key = |names: &Names, name| match names.find(name) {
            crate::names::Found::One(id) => Some(id),
            _ => None,
        };
        Graph {
            by_kind,
            by_sort,
            id_key: key(&self.node_keys, ID),
            kind_key: key(&self.node_keys, KIND),
            title_keys: (TITLES.iter())
                .filter_map(|name| key(&self.node_keys, name))
                .collect(),
            relation_id_key: key(&self.relation_keys, ID),
            nodes: self.nodes,
            relations: self.relations,
            kinds: self.kinds,
            sorts: self.sorts,
            node_keys: self.node_keys,
            relation_keys: self.relation_keys,
            inner: self.inner,
            quiet: self.quiet,
            indexes: Mutex::default(),
        }
    }
}

/// `props` by their keys. The one under `field` that says `name` is the
/// graph's own `text` of it, which knows that it is a name.
fn gather<'k>(
    names: &mut Names,
    props: impl IntoIterator<Item = (&'k str, Value)>,
    (field, name, text): (&str, &str, Text),
) -> Props {
    let own = |key: &str, value: Value| match &value {
        Value::Text(said) if key == field && &**said == name => Value::Text(text.clone()),
        _ => value,
    };
    let sorted: BTreeMap<u32, Value> = props
        .into_iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| (names.add(key), own(key, value)))
        .collect();
    sorted.into_iter().collect()
}
