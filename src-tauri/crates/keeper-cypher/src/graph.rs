//! A graph in memory: nodes of one kind each, relations of one type each,
//! and the properties of both. Built once and then only read, by as many
//! queries at a time as ask.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use crate::ast::Dir;
use crate::names::{fold, Names};
use crate::plan::Naming;
use crate::value::{Key, NodeId, Path, RelId, Text, Value};

/// The property holding a node's or a relation's own id.
pub(crate) const ID: &str = "id";
/// The properties a node is shown by, the first that is there.
const TITLES: [&str; 2] = ["title", "text"];

/// The most properties an index is kept of: each takes a place for every
/// node, and the graph outlives the query that asked.
const INDEXES: usize = 16;

type Props = Box<[(u32, Value)]>;
/// Of one property: each value with the nodes that have it.
type Index = HashMap<Key, Vec<NodeId>>;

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
    title_keys: Vec<u32>,
    relation_id_key: Option<u32>,
    /// Made the first time a query asks for a property's value.
    indexes: Mutex<HashMap<u32, Arc<Index>>>,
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
        GraphBuilder::default()
    }

    pub(crate) fn names(&self, naming: Naming) -> &Names {
        match naming {
            Naming::Kind => &self.kinds,
            Naming::Relation => &self.sorts,
        }
    }

    /// How many nodes there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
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

    /// The nodes whose property `key` is `value`, and how much text was
    /// walked to find out where they are, when no query had asked yet.
    pub(crate) fn having(&self, key: u32, value: &Value) -> (Arc<Index>, Key, usize) {
        let mut walked = 0;
        let mut indexes = self.indexes.lock().unwrap_or_else(PoisonError::into_inner);
        if indexes.len() >= INDEXES && !indexes.contains_key(&key) {
            indexes.clear();
        }
        let index = indexes.entry(key).or_insert_with(|| {
            let mut index = Index::new();
            for (i, node) in self.nodes.iter().enumerate() {
                walked += 256;
                if let Some(value) = of(&node.props, key) {
                    walked += value.reading();
                    index
                        .entry(Key(vec![value.clone()]))
                        .or_default()
                        .push(NodeId(u32::try_from(i).unwrap_or(u32::MAX)));
                }
            }
            Arc::new(index)
        });
        (Arc::clone(index), Key(vec![value.clone()]), walked)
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
        let props = gather(&mut self.node_keys, props);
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
            kind: self.kinds.add(kind),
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
        self.relations.push(Relation {
            sort: self.sorts.add(name),
            from,
            to,
            props: gather(&mut self.relation_keys, props),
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

fn gather<'k>(names: &mut Names, props: impl IntoIterator<Item = (&'k str, Value)>) -> Props {
    let sorted: BTreeMap<u32, Value> = props
        .into_iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| (names.add(key), value))
        .collect();
    sorted.into_iter().collect()
}
