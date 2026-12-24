//! The engine against a matcher written from the language's own words: it puts
//! every pattern on the graph in every way, in the order it is written, and
//! judges a match only when it is whole. Slow and plain, it knows nothing of
//! where a search begins, of indexes or of conditions judged early, which is
//! where an engine goes wrong. Thousands of random queries on small random
//! graphs must answer the same rows. The seed is fixed: a run is always the
//! same one.
//!
//! What a query is made of: `MATCH` and `OPTIONAL MATCH` of up to three
//! patterns with labels, properties, inline conditions and variable lengths,
//! `UNWIND`, `WITH [DISTINCT]`, and conditions with three-valued logic, kinds
//! by their short words, moments, `EXISTS`, `COUNT` and patterns.

use super::common;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::iter::once;

use common::{ask_with, Limits, LIMITS};
use keeper_cypher::{Graph, NoProcedures, Params, Value};
use serde_json::{json, Value as Json};

/// The same numbers every time (SplitMix64).
struct Chance(u64);

impl Chance {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) >> 33).unwrap_or(0) % n
    }

    /// Once in `n` times.
    fn once(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }

    fn whole(&mut self, n: usize) -> i64 {
        i64::try_from(self.below(n)).unwrap_or(0)
    }
}

// ── values ─────────────────────────────────────────────────────────────

/// Whose name a text is, when it was read from the graph as one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Naming {
    Kind,
    Type,
}

#[derive(Clone, Debug)]
enum V {
    Null,
    Int(i64),
    Float(f64),
    Text(String, Option<Naming>),
    List(Vec<V>),
    Node(usize),
    Relation(usize),
    /// The relations of a way.
    Way(Vec<usize>),
    /// Its first node and its relations.
    Path(usize, Vec<usize>),
}

const KINDS: [&str; 4] = ["Collection", "Resource", "Tag", "okf:Concept"];
const TYPES: [&str; 3] = ["contains", "okf:links_to", "HAS_TAG"];
const KIND_WORDS: [&str; 6] = ["Folder", "File", "folder", "Resource", "TAG", "Concept"];
const TYPE_WORDS: [&str; 4] = ["links_to", "contains", "has_tag", "okf:links_to"];
const TEXTS: [&str; 14] = [
    "Folder",
    "Collection",
    "links_to",
    "okf:links_to",
    "a",
    "b",
    "file",
    "2026-12-21",
    "2026-12-22",
    "2026-12-21 23:00",
    "2026-12-21 23:00:00",
    "2026-12-21T23:00:00.000Z",
    "2026-12-21T23:30:00Z",
    "2026-12-22T01:00:00+02:00",
];

fn text(text: &str) -> V {
    V::Text(text.to_owned(), None)
}

/// For the moments among [`TEXTS`]: when it is in UTC, and by its own clock.
fn moment(text: &str) -> Option<(&'static str, &'static str)> {
    let eleven = "2026-12-21T23:00:00.000";
    Some(match text {
        "2026-12-21 23:00:00" | "2026-12-21T23:00:00.000Z" => (eleven, eleven),
        "2026-12-21T23:30:00Z" => ("2026-12-21T23:30:00.000", "2026-12-21T23:30:00.000"),
        "2026-12-22T01:00:00+02:00" => (eleven, "2026-12-22T01:00:00.000"),
        _ => return None,
    })
}

/// `text` as the graph writes the name it is.
fn whole_name(naming: Naming, text: &str) -> String {
    let whole = match (naming, text.to_lowercase().as_str()) {
        (Naming::Kind, "folder" | "collection") => "Collection",
        (Naming::Kind, "file" | "resource") => "Resource",
        (Naming::Kind, "tag") => "Tag",
        (Naming::Kind, "concept" | "okf:concept") => "okf:Concept",
        (Naming::Type, "contains") => "contains",
        (Naming::Type, "links_to" | "okf:links_to") => "okf:links_to",
        (Naming::Type, "has_tag") => "HAS_TAG",
        _ => text,
    };
    whole.to_owned()
}

/// Two texts as they are compared: beside a name of the graph's the other is
/// read as one.
fn as_names<'t>(
    (a, a_is): (&'t str, Option<Naming>),
    (b, b_is): (&'t str, Option<Naming>),
) -> Option<(String, String)> {
    match (a_is, b_is) {
        (Some(naming), None) => Some((a.to_owned(), whole_name(naming, b))),
        (None, Some(naming)) => Some((whole_name(naming, a), b.to_owned())),
        _ => None,
    }
}

#[allow(clippy::cast_precision_loss)] // They are all below ten.
fn number(value: &V) -> Option<f64> {
    match value {
        V::Int(n) => Some(*n as f64),
        V::Float(n) => Some(*n),
        _ => None,
    }
}

fn equal(a: &V, b: &V) -> Option<bool> {
    if let (Some(a), Some(b)) = (number(a), number(b)) {
        return Some(a == b);
    }
    match (a, b) {
        (V::Null, _) | (_, V::Null) => None,
        (V::Text(a, a_is), V::Text(b, b_is)) => Some(
            match (as_names((a, *a_is), (b, *b_is)), moment(a), moment(b)) {
                (Some((a, b)), _, _) => a == b,
                (None, Some(a), Some(b)) => a.0 == b.0,
                _ => a == b,
            },
        ),
        (V::List(a), V::List(b)) if a.len() != b.len() => Some(false),
        (V::List(a), V::List(b)) => every(a.iter().zip(b).map(|(a, b)| equal(a, b))),
        (V::Node(a), V::Node(b)) | (V::Relation(a), V::Relation(b)) => Some(a == b),
        _ => Some(false),
    }
}

fn compare(a: &V, b: &V) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (number(a), number(b)) {
        return a.partial_cmp(&b);
    }
    match (a, b) {
        (V::Text(a, a_is), V::Text(b, b_is)) => {
            Some(
                match (as_names((a, *a_is), (b, *b_is)), moment(a), moment(b)) {
                    (Some((a, b)), _, _) => a.cmp(&b),
                    (None, Some(a), Some(b)) => a.0.cmp(b.0),
                    // Beside anything else a moment is what its own clock shows.
                    (None, Some(a), None) => a.1.cmp(b),
                    (None, None, Some(b)) => a.as_str().cmp(b.1),
                    (None, None, None) => a.cmp(b),
                },
            )
        }
        (V::List(a), V::List(b)) => {
            for (a, b) in a.iter().zip(b) {
                match compare(a, b) {
                    Some(Ordering::Equal) => {}
                    other => return other,
                }
            }
            Some(a.len().cmp(&b.len()))
        }
        _ => None,
    }
}

/// Three-valued “and”.
fn every(all: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let all: Vec<Option<bool>> = all.collect();
    if all.contains(&Some(false)) {
        Some(false)
    } else if all.contains(&None) {
        None
    } else {
        Some(true)
    }
}

/// Three-valued “or”.
fn any(all: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    every(all.map(|one| one.map(|yes| !yes))).map(|none| !none)
}

// ── the graph ──────────────────────────────────────────────────────────

type Props = BTreeMap<&'static str, V>;

#[derive(Default)]
struct Drawn {
    kinds: Vec<usize>,
    props: Vec<Props>,
    /// From, to and type.
    relations: Vec<(usize, usize, usize)>,
    on_relations: Vec<Props>,
}

fn value(value: &V) -> Value {
    match value {
        V::Int(n) => Value::Int(*n),
        V::Float(n) => Value::Float(*n),
        V::Text(text, _) => Value::from(text.as_str()),
        V::List(items) => Value::from(items.iter().map(self::value).collect::<Vec<_>>()),
        _ => Value::Null,
    }
}

impl Drawn {
    fn by(chance: &mut Chance) -> Self {
        let mut drawn = Self::default();
        let nodes = 1 + chance.below(6);
        for i in 0..nodes {
            let kind = chance.below(KINDS.len());
            let mut props = Props::from([
                ("id", text(&format!("n{i}"))),
                ("kind", V::Text(KINDS[kind].to_owned(), Some(Naming::Kind))),
            ]);
            if !chance.once(4) {
                let x = chance.whole(3);
                let float = chance.once(6);
                props.insert("x", if float { V::Float(1.0) } else { V::Int(x) });
            }
            if !chance.once(4) {
                props.insert("y", V::Int(chance.whole(2)));
            }
            if !chance.once(3) {
                props.insert("t", text(chance.of(&TEXTS)));
            }
            if chance.once(3) {
                props.insert("l", numbers(chance));
            }
            drawn.kinds.push(kind);
            drawn.props.push(props);
        }
        for i in 0..chance.below(if nodes > 3 { 11 } else { 7 }) {
            let (sort, from) = (chance.below(TYPES.len()), chance.below(nodes));
            let to = if chance.once(6) {
                from
            } else {
                chance.below(nodes)
            };
            let mut props = Props::from([
                ("id", text(&format!("r{i}"))),
                ("type", V::Text(TYPES[sort].to_owned(), Some(Naming::Type))),
            ]);
            if !chance.once(4) {
                props.insert("w", V::Int(chance.whole(3)));
            }
            drawn.relations.push((from, to, sort));
            drawn.on_relations.push(props);
        }
        drawn
    }

    fn build(&self) -> Graph {
        let mut graph = Graph::builder()
            .also_kind("Folder", "Collection")
            .also_kind("File", "Resource");
        graph = KINDS
            .iter()
            .fold(graph, |graph, kind| graph.knows_kind(kind));
        graph = (TYPES.iter()).fold(graph, |graph, sort| graph.knows_relation(sort));
        graph = (["id", "kind", "x", "y", "t", "l"].iter())
            .fold(graph, |graph, key| graph.knows_node_key(key));
        graph =
            (["id", "type", "w"].iter()).fold(graph, |graph, key| graph.knows_relation_key(key));
        let props = |props: &Props| -> Vec<(&'static str, Value)> {
            props.iter().map(|(key, one)| (*key, value(one))).collect()
        };
        let nodes: Vec<_> = (self.kinds.iter().zip(&self.props))
            .map(|(kind, all)| graph.node(KINDS[*kind], props(all)))
            .collect();
        for ((from, to, sort), all) in self.relations.iter().zip(&self.on_relations) {
            graph.relation(TYPES[*sort], nodes[*from], nodes[*to], props(all));
        }
        graph.build()
    }

    /// The nodes of a way from `first`.
    fn nodes(&self, first: usize, way: &[usize]) -> Vec<usize> {
        let mut nodes = vec![first];
        for relation in way {
            let (from, to, _) = self.relations[*relation];
            let here = nodes[nodes.len() - 1];
            nodes.push(if from == here { to } else { from });
        }
        nodes
    }

    /// For a person who reads a difference.
    fn show(&self) -> String {
        let props = |props: &Props| {
            let said = props.iter().filter(|(key, _)| **key != "id");
            let said: Vec<String> = said
                .map(|(key, one)| format!("{key}: {}", written(one)))
                .collect();
            said.join(", ")
        };
        let nodes = (self.props.iter().enumerate())
            .map(|(i, all)| format!("  (n{i} {{{}}})\n", props(all)));
        let relations = (self.relations.iter().zip(&self.on_relations).enumerate()).map(
            |(i, ((from, to, _), all))| format!("  (n{from})-[r{i} {{{}}}]->(n{to})\n", props(all)),
        );
        nodes.chain(relations).collect()
    }
}

fn numbers(chance: &mut Chance) -> V {
    let many = chance.below(3);
    V::List((0..many).map(|_| V::Int(chance.whole(2))).collect())
}

// ── queries ────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
enum Term {
    Const(V),
    Prop(String, &'static str),
    /// `labels(n)[0]`
    Kind(String),
    Labels(String),
    Type(String),
    Id(String),
    Var(String),
}

const SIGNS: [&str; 6] = ["=", "<>", "<", "<=", ">", ">="];

#[derive(Clone, Debug)]
enum Condition {
    Compare(Term, &'static str, Term),
    In(Term, Term),
    IsNull(Term, bool),
    And(Vec<Condition>),
    Or(Vec<Condition>),
    Not(Box<Condition>),
    Is(String, Label),
    Exists(Vec<Pattern>, Option<Box<Condition>>),
    Count(Vec<Pattern>, Option<Box<Condition>>, &'static str, i64),
    Pattern(Box<Pattern>),
    /// `all(z IN way WHERE z.w > 1)`
    All(String, &'static str, i64),
}

#[derive(Clone, Debug)]
enum Label {
    One(usize),
    Or(Vec<Label>),
    And(Vec<Label>),
    Not(Box<Label>),
}

type Asked = Vec<(&'static str, Term)>;

#[derive(Clone, Debug, Default)]
struct Node {
    name: Option<String>,
    label: Option<Label>,
    props: Asked,
    filter: Option<Condition>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Dir {
    Out,
    In,
    Both,
}

#[derive(Clone, Debug)]
struct Relation {
    name: Option<String>,
    types: Option<Label>,
    dir: Dir,
    /// The least, the most, and how it is written.
    length: Option<(usize, usize, &'static str)>,
    props: Asked,
    filter: Option<Condition>,
}

#[derive(Clone, Debug)]
struct Pattern {
    path: Option<String>,
    first: Node,
    rest: Vec<(Relation, Node)>,
}

impl Pattern {
    fn nodes(&self) -> impl Iterator<Item = &Node> {
        once(&self.first).chain(self.rest.iter().map(|(_, node)| node))
    }
}

#[derive(Clone, Debug)]
enum Clause {
    Match(bool, Vec<Pattern>, Option<Condition>),
    Unwind(Vec<V>, String),
    With(bool, Vec<(Term, String)>),
}

/// What a name of a query stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sort {
    Node,
    Relation,
    Way,
    Path,
    Value,
}

type Named = (String, Sort);

fn joined<T>(all: &[T], word: &str, write: impl Fn(&T) -> String) -> String {
    all.iter().map(write).collect::<Vec<_>>().join(word)
}

fn written(value: &V) -> String {
    match value {
        V::Int(n) => n.to_string(),
        V::Float(n) => format!("{n:?}"),
        V::Text(text, _) => format!("'{text}'"),
        V::List(items) => format!("[{}]", joined(items, ", ", written)),
        _ => "null".to_owned(),
    }
}

impl Term {
    fn text(&self) -> String {
        match self {
            Self::Const(value) => written(value),
            Self::Prop(of, key) => format!("{of}.{key}"),
            Self::Kind(of) => format!("labels({of})[0]"),
            Self::Labels(of) => format!("labels({of})"),
            Self::Type(of) => format!("type({of})"),
            Self::Id(of) => format!("id({of})"),
            Self::Var(name) => name.clone(),
        }
    }
}

impl Label {
    fn text(&self, names: &[&str]) -> String {
        match self {
            Self::One(at) => match names[*at] {
                "Collection" => "Folder",
                "okf:links_to" => "links_to",
                "okf:Concept" => "Concept",
                name => name,
            }
            .to_owned(),
            Self::Or(all) => format!("({})", joined(all, "|", |one| one.text(names))),
            Self::And(all) => format!("({})", joined(all, "&", |one| one.text(names))),
            Self::Not(one) => format!("!{}", one.text(names)),
        }
    }

    fn fits(&self, id: usize) -> bool {
        match self {
            Self::One(at) => *at == id,
            Self::Or(all) => all.iter().any(|one| one.fits(id)),
            Self::And(all) => all.iter().all(|one| one.fits(id)),
            Self::Not(one) => !one.fits(id),
        }
    }
}

impl Condition {
    fn text(&self) -> String {
        let inside = |patterns: &[Pattern], filter: &Option<Box<Condition>>| {
            let filter = filter.as_ref().map(|filter| filter.whole_text());
            format!("{{ MATCH {}{} }}", many(patterns), after_where(filter))
        };
        match self {
            Self::Compare(a, sign, b) => format!("{} {sign} {}", a.text(), b.text()),
            Self::In(a, b) => format!("{} IN {}", a.text(), b.text()),
            Self::IsNull(of, false) => format!("{} IS NULL", of.text()),
            Self::IsNull(of, true) => format!("{} IS NOT NULL", of.text()),
            Self::And(all) => format!("({})", joined(all, " AND ", Self::text)),
            Self::Or(all) => format!("({})", joined(all, " OR ", Self::text)),
            Self::Not(of) => format!("NOT ({})", of.text()),
            Self::Is(of, label) => format!("{of}:{}", label.text(&KINDS)),
            Self::Exists(patterns, filter) => format!("EXISTS {}", inside(patterns, filter)),
            Self::Count(patterns, filter, sign, n) => {
                format!("COUNT {} {sign} {n}", inside(patterns, filter))
            }
            Self::Pattern(pattern) => pattern.text(),
            Self::All(way, sign, n) => format!("all(z IN {way} WHERE z.w {sign} {n})"),
        }
    }

    /// After `WHERE`: an `AND` stands without brackets, so that its parts are
    /// conditions of their own.
    fn whole_text(&self) -> String {
        match self {
            Self::And(all) => joined(all, " AND ", Self::text),
            other => other.text(),
        }
    }
}

fn after_where(condition: Option<String>) -> String {
    condition.map_or_else(String::new, |condition| format!(" WHERE {condition}"))
}

fn inside(
    name: Option<&String>,
    label: String,
    props: &Asked,
    filter: Option<&Condition>,
) -> String {
    let props = if props.is_empty() {
        String::new()
    } else {
        let all = joined(props, ", ", |(key, term)| format!("{key}: {}", term.text()));
        format!(" {{{all}}}")
    };
    let name = name.map_or("", String::as_str);
    format!(
        "{name}{label}{props}{}",
        after_where(filter.map(Condition::whole_text))
    )
}

impl Pattern {
    fn text(&self) -> String {
        let node = |node: &Node| {
            let label = node.label.as_ref();
            let label = label.map_or_else(String::new, |l| format!(":{}", l.text(&KINDS)));
            format!(
                "({})",
                inside(node.name.as_ref(), label, &node.props, node.filter.as_ref())
            )
        };
        let mut out = self
            .path
            .as_ref()
            .map_or_else(String::new, |name| format!("{name} = "));
        out += &node(&self.first);
        for (relation, next) in &self.rest {
            let types = relation.types.as_ref();
            let types = types.map_or_else(String::new, |l| format!(":{}", l.text(&TYPES)));
            let types = types + relation.length.map_or("", |(_, _, written)| written);
            let filter = relation.filter.as_ref();
            let inside = inside(relation.name.as_ref(), types, &relation.props, filter);
            let (left, right) = match relation.dir {
                Dir::Out => ("-", "->"),
                Dir::In => ("<-", "-"),
                Dir::Both => ("-", "-"),
            };
            out += &format!("{left}[{inside}]{right}{}", node(next));
        }
        out
    }
}

fn many(patterns: &[Pattern]) -> String {
    joined(patterns, ", ", Pattern::text)
}

impl Clause {
    fn text(&self) -> String {
        match self {
            Self::Match(optional, patterns, filter) => {
                let word = if *optional { "OPTIONAL MATCH" } else { "MATCH" };
                let filter = after_where(filter.as_ref().map(Condition::whole_text));
                format!("{word} {}{filter}\n", many(patterns))
            }
            Self::Unwind(items, name) => {
                format!("UNWIND [{}] AS {name}\n", joined(items, ", ", written))
            }
            Self::With(distinct, kept) => {
                let word = if *distinct { "WITH DISTINCT" } else { "WITH" };
                let kept = joined(kept, ", ", |(term, name)| {
                    format!("{} AS {name}", term.text())
                });
                format!("{word} {kept}\n")
            }
        }
    }
}

// ── the matcher ────────────────────────────────────────────────────────

type Row = BTreeMap<String, V>;

/// How many places one query may try, and how many rows it may have: past
/// them it is left out, or a few of them would take all the time.
const TRIED: usize = 4_000;
const ROWS: usize = 2_000;

/// It is more than this is made for.
#[derive(Debug)]
struct TooMuch;

/// Patterns being put on the graph: the nodes of each so far, and the
/// relations gone between them.
struct Search<'s> {
    drawn: &'s Drawn,
    patterns: &'s [Pattern],
    filter: Option<&'s Condition>,
    row: &'s Row,
    placed: Vec<(Vec<usize>, Vec<Vec<usize>>)>,
    used: Vec<usize>,
    found: Vec<Row>,
    left: &'s mut usize,
}

impl Search<'_> {
    /// Pattern `at` from each node.
    fn pattern(&mut self, at: usize) -> Result<(), TooMuch> {
        if at == self.patterns.len() {
            if let Some(row) = self.judged()? {
                self.found.push(row);
            }
            return Ok(());
        }
        for node in 0..self.drawn.kinds.len() {
            self.placed.push((vec![node], Vec::new()));
            self.along(at, 0)?;
            self.placed.pop();
        }
        Ok(())
    }

    /// Pattern `at` stands up to its node `k`.
    fn along(&mut self, at: usize, k: usize) -> Result<(), TooMuch> {
        *self.left = self.left.checked_sub(1).ok_or(TooMuch)?;
        // The one thing seen early, or this would take too long: a name that
        // already stands for another node.
        if !self.names_agree() {
            return Ok(());
        }
        let patterns = self.patterns;
        if patterns[at].rest.len() == k {
            return self.pattern(at + 1);
        }
        let here = self.placed[at].0[k];
        self.way(at, k, here, &mut Vec::new())
    }

    /// Go on from `here` along the relation after node `k`, `gone` so far.
    fn way(
        &mut self,
        at: usize,
        k: usize,
        here: usize,
        gone: &mut Vec<usize>,
    ) -> Result<(), TooMuch> {
        let relation = &self.patterns[at].rest[k].0;
        let (least, most) = relation
            .length
            .map_or((1, 1), |(least, most, _)| (least, most));
        if gone.len() >= least {
            self.placed[at].0.push(here);
            self.placed[at].1.push(gone.clone());
            self.along(at, k + 1)?;
            self.placed[at].0.pop();
            self.placed[at].1.pop();
        }
        if gone.len() == most {
            return Ok(());
        }
        for (id, (from, to, sort)) in self.drawn.relations.iter().enumerate() {
            let fits = relation
                .types
                .as_ref()
                .is_none_or(|types| types.fits(*sort));
            if self.used.contains(&id) || !fits {
                continue;
            }
            let forward = (relation.dir != Dir::In && *from == here).then_some(*to);
            // One from a node to itself is met once in either direction.
            let back = (relation.dir != Dir::Out && *to == here).then_some(*from);
            let back = back.filter(|_| !(relation.dir == Dir::Both && from == to));
            for end in forward.into_iter().chain(back) {
                self.used.push(id);
                gone.push(id);
                self.way(at, k, end, gone)?;
                gone.pop();
                self.used.pop();
            }
        }
        Ok(())
    }

    fn names_agree(&self) -> bool {
        let mut here: BTreeMap<&str, usize> = BTreeMap::new();
        for (pattern, (nodes, _)) in self.patterns.iter().zip(&self.placed) {
            for (node, at) in pattern.nodes().zip(nodes) {
                let Some(name) = &node.name else {
                    continue;
                };
                let stands = match self.row.get(name) {
                    Some(V::Node(before)) => before == at,
                    Some(_) => false,
                    None => here.entry(name).or_insert(*at) == at,
                };
                if !stands {
                    return false;
                }
            }
        }
        true
    }

    /// The row of the match that is whole now, when all that is said of it
    /// holds.
    fn judged(&mut self) -> Result<Option<Row>, TooMuch> {
        let mut row = self.row.clone();
        for (pattern, (nodes, ways)) in self.patterns.iter().zip(&self.placed) {
            for (node, at) in pattern.nodes().zip(nodes) {
                row.extend(node.name.clone().map(|name| (name, V::Node(*at))));
            }
            for ((relation, _), way) in pattern.rest.iter().zip(ways) {
                let Some(name) = &relation.name else {
                    continue;
                };
                let one = match relation.length {
                    Some(_) => V::Way(way.clone()),
                    None => V::Relation(way[0]),
                };
                // One an earlier clause found stands for that one only.
                match self.row.get(name) {
                    Some(before) if equal(before, &one) != Some(true) => return Ok(None),
                    _ => row.insert(name.clone(), one),
                };
            }
            let path = pattern.path.clone();
            row.extend(path.map(|name| (name, V::Path(nodes[0], ways.concat()))));
        }
        let mut says = Vec::new();
        for (pattern, (nodes, ways)) in self.patterns.iter().zip(&self.placed) {
            for (node, at) in pattern.nodes().zip(nodes) {
                let kind = self.drawn.kinds[*at];
                says.push(Some(
                    node.label.as_ref().is_none_or(|label| label.fits(kind)),
                ));
                says.push(self.drawn.has(&self.drawn.props[*at], &node.props, &row));
                if let Some(filter) = &node.filter {
                    says.push(self.drawn.holds(filter, &row, self.left)?);
                }
            }
            for ((relation, _), way) in pattern.rest.iter().zip(ways) {
                // Each relation of a way by itself.
                for id in way {
                    says.push(
                        self.drawn
                            .has(&self.drawn.on_relations[*id], &relation.props, &row),
                    );
                    if let (Some(filter), Some(name)) = (&relation.filter, &relation.name) {
                        let mut each = row.clone();
                        each.insert(name.clone(), V::Relation(*id));
                        says.push(self.drawn.holds(filter, &each, self.left)?);
                    }
                }
            }
        }
        if let Some(filter) = self.filter {
            says.push(self.drawn.holds(filter, &row, self.left)?);
        }
        Ok((every(says.into_iter()) == Some(true)).then_some(row))
    }
}

impl Drawn {
    fn matches(
        &self,
        patterns: &[Pattern],
        filter: Option<&Condition>,
        row: &Row,
        left: &mut usize,
    ) -> Result<Vec<Row>, TooMuch> {
        let mut search = Search {
            drawn: self,
            patterns,
            filter,
            row,
            placed: Vec::new(),
            used: Vec::new(),
            found: Vec::new(),
            left,
        };
        search.pattern(0)?;
        Ok(search.found)
    }

    /// `{key: value}` on something with `props`.
    fn has(&self, props: &Props, asked: &Asked, row: &Row) -> Option<bool> {
        every(
            asked.iter().map(|(key, term)| {
                equal(props.get(key).unwrap_or(&V::Null), &self.term(term, row))
            }),
        )
    }

    fn prop(&self, of: &V, key: &str) -> V {
        let props = match of {
            V::Node(id) => &self.props[*id],
            V::Relation(id) => &self.on_relations[*id],
            _ => return V::Null,
        };
        props.get(key).cloned().unwrap_or(V::Null)
    }

    fn term(&self, term: &Term, row: &Row) -> V {
        match term {
            Term::Const(value) => value.clone(),
            Term::Prop(of, key) => self.prop(&row[of], key),
            Term::Kind(of) => self.prop(&row[of], "kind"),
            Term::Labels(of) => match self.prop(&row[of], "kind") {
                V::Null => V::Null,
                kind => V::List(vec![kind]),
            },
            Term::Type(of) => self.prop(&row[of], "type"),
            Term::Id(of) => self.prop(&row[of], "id"),
            Term::Var(name) => row[name].clone(),
        }
    }

    fn holds(
        &self,
        condition: &Condition,
        row: &Row,
        left: &mut usize,
    ) -> Result<Option<bool>, TooMuch> {
        let all = |all: &[Condition], left: &mut usize| -> Result<Vec<Option<bool>>, TooMuch> {
            all.iter().map(|one| self.holds(one, row, left)).collect()
        };
        Ok(match condition {
            Condition::Compare(a, sign, b) => {
                compared(sign, &self.term(a, row), &self.term(b, row))
            }
            Condition::In(a, b) => {
                let V::List(items) = self.term(b, row) else {
                    return Ok(None);
                };
                let one = self.term(a, row);
                any(items.iter().map(|item| equal(&one, item)))
            }
            Condition::IsNull(of, not) => Some(matches!(self.term(of, row), V::Null) != *not),
            Condition::And(of) => every(all(of, left)?.into_iter()),
            Condition::Or(of) => any(all(of, left)?.into_iter()),
            Condition::Not(of) => self.holds(of, row, left)?.map(|yes| !yes),
            Condition::Is(of, label) => match row[of] {
                V::Node(id) => Some(label.fits(self.kinds[id])),
                _ => None,
            },
            Condition::Exists(patterns, filter) => Some(
                !self
                    .matches(patterns, filter.as_deref(), row, left)?
                    .is_empty(),
            ),
            Condition::Pattern(pattern) => {
                let one = std::slice::from_ref(&**pattern);
                Some(!self.matches(one, None, row, left)?.is_empty())
            }
            Condition::Count(patterns, filter, sign, n) => {
                let found = self.matches(patterns, filter.as_deref(), row, left)?;
                let found = V::Int(i64::try_from(found.len()).unwrap_or(i64::MAX));
                compared(sign, &found, &V::Int(*n))
            }
            Condition::All(way, sign, n) => match &row[way] {
                V::Way(way) => every(
                    way.iter()
                        .map(|id| compared(sign, &self.prop(&V::Relation(*id), "w"), &V::Int(*n))),
                ),
                _ => None,
            },
        })
    }

    /// The rows of `clauses`, one after the other.
    fn answer(&self, clauses: &[Clause]) -> Result<Vec<Row>, TooMuch> {
        let mut left = TRIED;
        let mut rows = vec![Row::new()];
        for clause in clauses {
            let mut next = Vec::new();
            let mut seen = BTreeSet::new();
            for row in &rows {
                match clause {
                    Clause::Match(optional, patterns, filter) => {
                        let found = self.matches(patterns, filter.as_ref(), row, &mut left)?;
                        if *optional && found.is_empty() {
                            let mut row = row.clone();
                            for name in patterns.iter().flat_map(names) {
                                row.entry(name).or_insert(V::Null);
                            }
                            next.push(row);
                        }
                        next.extend(found);
                    }
                    Clause::Unwind(items, name) => next.extend(items.iter().map(|item| {
                        let mut row = row.clone();
                        row.insert(name.clone(), item.clone());
                        row
                    })),
                    Clause::With(distinct, kept) => {
                        let row: Row = (kept.iter())
                            .map(|(term, name)| (name.clone(), self.term(term, row)))
                            .collect();
                        let all: Vec<Json> = row.values().map(|one| self.told(one)).collect();
                        if !distinct || seen.insert(Json::from(all).to_string()) {
                            next.push(row);
                        }
                    }
                }
                if next.len() > ROWS {
                    return Err(TooMuch);
                }
            }
            rows = next;
        }
        Ok(rows)
    }

    /// `value` as `DISTINCT` tells it from others and as [`returned`] asks
    /// for it: things by their ids, two spellings of one moment alike.
    fn told(&self, value: &V) -> Json {
        let nodes = |ids: &[usize]| {
            ids.iter()
                .map(|id| json!(format!("n{id}")))
                .collect::<Vec<_>>()
        };
        let relations = |ids: &[usize]| {
            ids.iter()
                .map(|id| json!(format!("r{id}")))
                .collect::<Vec<_>>()
        };
        match value {
            V::Null => Json::Null,
            V::Int(_) | V::Float(_) => json!(number(value)),
            V::Text(text, _) => plain(&json!(text)),
            V::List(items) => items.iter().map(|item| self.told(item)).collect(),
            V::Node(id) => json!(format!("n{id}")),
            V::Relation(id) => json!(format!("r{id}")),
            V::Way(way) => relations(way).into(),
            V::Path(first, way) => {
                let mut all = nodes(&self.nodes(*first, way));
                all.extend(relations(way));
                all.into()
            }
        }
    }
}

fn compared(sign: &str, a: &V, b: &V) -> Option<bool> {
    match sign {
        "=" => equal(a, b),
        "<>" => equal(a, b).map(|same| !same),
        "<" => compare(a, b).map(Ordering::is_lt),
        "<=" => compare(a, b).map(Ordering::is_le),
        ">" => compare(a, b).map(Ordering::is_gt),
        _ => compare(a, b).map(Ordering::is_ge),
    }
}

/// The names `pattern` gives.
fn names(pattern: &Pattern) -> Vec<String> {
    let relations = pattern.rest.iter().map(|(relation, _)| &relation.name);
    let nodes = pattern.nodes().map(|node| &node.name);
    let all = nodes.chain(relations).chain(once(&pattern.path));
    all.flatten().cloned().collect()
}

/// What the engine answers, in the words of [`Drawn::told`].
fn plain(json: &Json) -> Json {
    match json {
        Json::String(text) => json!(moment(text).map_or(text.as_str(), |moment| moment.0)),
        Json::Array(items) => items.iter().map(plain).collect(),
        Json::Number(n) => json!(n.as_f64()),
        other => other.clone(),
    }
}

// ── making queries ─────────────────────────────────────────────────────

struct Maker<'c> {
    chance: &'c mut Chance,
    vars: Vec<Named>,
    named: usize,
    /// The more, the less is said of each thing.
    loose: usize,
}

impl Maker<'_> {
    fn new(chance: &mut Chance, loose: usize) -> Maker<'_> {
        Maker {
            chance,
            vars: Vec::new(),
            named: 0,
            loose,
        }
    }

    fn name(&mut self, sort: Sort) -> String {
        self.named += 1;
        let name = format!("v{}", self.named);
        self.vars.push((name.clone(), sort));
        name
    }

    /// One of the names there are.
    fn var(&mut self, sort: Sort) -> Option<String> {
        let all: Vec<String> = (self.vars.iter())
            .filter(|(_, of)| *of == sort)
            .map(|(name, _)| name.clone())
            .collect();
        (!all.is_empty()).then(|| self.chance.of(&all))
    }

    fn constant(&mut self) -> V {
        match self.chance.below(12) {
            0 => V::Null,
            1 => V::Float(1.0),
            2..=6 => V::Int(self.chance.whole(3)),
            7 => text(self.chance.of(&KIND_WORDS)),
            8 => text(self.chance.of(&TYPE_WORDS)),
            _ => text(self.chance.of(&TEXTS)),
        }
    }

    fn term(&mut self) -> Term {
        let keys = ["x", "x", "y", "t", "t", "kind", "l", "id"];
        let on_relations = ["w", "w", "type", "id"];
        let of = match self.chance.below(14) {
            0..=5 => self
                .var(Sort::Node)
                .map(|of| Term::Prop(of, self.chance.of(&keys))),
            6 => (self.var(Sort::Relation)).map(|of| Term::Prop(of, self.chance.of(&on_relations))),
            7 => self.var(Sort::Node).map(Term::Kind),
            8 => self.var(Sort::Relation).map(Term::Type),
            9 => self.var(Sort::Node).map(Term::Id),
            10 | 11 => self.var(Sort::Value).map(Term::Var),
            _ => None,
        };
        of.unwrap_or_else(|| Term::Const(self.constant()))
    }

    /// What `term` may well be equal to.
    fn like(&mut self, term: &Term) -> Term {
        let key = match term {
            Term::Prop(_, key) => *key,
            Term::Kind(_) => "kind",
            Term::Type(_) => "type",
            Term::Id(_) => "id",
            _ => "",
        };
        if self.chance.once(4) {
            return self.term();
        }
        if self.chance.once(2) {
            let same = match key {
                "" => None,
                "w" => self.var(Sort::Relation).map(|of| Term::Prop(of, "w")),
                "type" => self.var(Sort::Relation).map(Term::Type),
                _ => self.var(Sort::Node).map(|of| Term::Prop(of, key)),
            };
            if let Some(same) = same {
                return same;
            }
        }
        Term::Const(match key {
            "x" | "y" | "w" => V::Int(self.chance.whole(3)),
            "t" => text(self.chance.of(&TEXTS)),
            "kind" => text(self.chance.of(&KIND_WORDS)),
            "type" => text(self.chance.of(&TYPE_WORDS)),
            "id" => text(&format!("n{}", self.chance.below(4))),
            "l" => numbers(self.chance),
            _ => self.constant(),
        })
    }

    fn label(&mut self, names: usize, deep: usize) -> Label {
        let some = |maker: &mut Self, many: usize| -> Vec<Label> {
            (0..many).map(|_| maker.label(names, deep - 1)).collect()
        };
        match self.chance.below(if deep > 0 { 10 } else { 5 }) {
            0..=4 => Label::One(self.chance.below(names)),
            5..=7 => {
                let many = 2 + self.chance.below(2);
                Label::Or(some(self, many))
            }
            8 => Label::Not(Box::new(self.label(names, deep - 1))),
            _ => Label::And(some(self, 2)),
        }
    }

    fn condition(&mut self, deep: usize) -> Condition {
        let few = ["=", ">", "<="];
        let made = match self.chance.below(if deep > 0 { 22 } else { 11 }) {
            6 => {
                let term = self.term();
                let many = 1 + self.chance.below(3);
                let items = (0..many).map(|_| match self.like(&term) {
                    Term::Const(value) => value,
                    _ => self.constant(),
                });
                let items = V::List(items.collect());
                Some(Condition::In(term, Term::Const(items)))
            }
            7 => Some(Condition::IsNull(self.term(), self.chance.once(2))),
            8 => (self.var(Sort::Node)).map(|of| Condition::Is(of, self.label(KINDS.len(), 1))),
            9 => (self.var(Sort::Way))
                .map(|way| Condition::All(way, self.chance.of(&few), self.chance.whole(3))),
            10 => self.var(Sort::Node).map(|of| {
                let kinds = V::List(vec![text(self.chance.of(&KIND_WORDS))]);
                Condition::Compare(Term::Labels(of), "=", Term::Const(kinds))
            }),
            11..=14 => {
                let many = 2 + self.chance.below(2);
                Some(Condition::And(
                    (0..many).map(|_| self.condition(deep - 1)).collect(),
                ))
            }
            15 | 16 => Some(Condition::Or(
                (0..2).map(|_| self.condition(deep - 1)).collect(),
            )),
            17 => Some(Condition::Not(Box::new(self.condition(deep - 1)))),
            18 | 19 => {
                let vars = self.vars.clone();
                let many = 1 + usize::from(self.chance.once(3));
                let patterns = self.patterns(many, 2);
                let filter = self.chance.once(2);
                let filter = filter.then(|| Box::new(self.condition(deep - 1)));
                self.vars = vars;
                Some(if self.chance.once(3) {
                    let (sign, n) = (self.chance.of(&few), self.chance.whole(3));
                    Condition::Count(patterns, filter, sign, n)
                } else {
                    Condition::Exists(patterns, filter)
                })
            }
            20 | 21 => self.var(Sort::Node).map(|from| self.bare_pattern(from)),
            _ => None,
        };
        made.unwrap_or_else(|| {
            let (a, sign) = (self.term(), self.chance.of(&SIGNS));
            let (sign, b) = (if self.chance.once(2) { "=" } else { sign }, self.like(&a));
            if self.chance.once(2) {
                Condition::Compare(a, sign, b)
            } else {
                Condition::Compare(b, sign, a)
            }
        })
    }

    /// A pattern that is a condition: it brings no names.
    fn bare_pattern(&mut self, from: String) -> Condition {
        let end = self.var(Sort::Node).filter(|_| self.chance.once(2));
        let label = end.is_none() && self.chance.once(2);
        let relation = Relation {
            name: None,
            ..self.relation()
        };
        let end = Node {
            name: end,
            label: label.then(|| self.label(KINDS.len(), 1)),
            ..Node::default()
        };
        Condition::Pattern(Box::new(Pattern {
            path: None,
            first: Node {
                name: Some(from),
                ..Node::default()
            },
            rest: vec![(relation, end)],
        }))
    }

    fn node(&mut self) -> Node {
        let before = self.var(Sort::Node).filter(|_| self.chance.once(3));
        let named = !self.chance.once(4);
        let name = named.then(|| before.unwrap_or_else(|| self.name(Sort::Node)));
        let label = self.chance.once(2 + self.loose);
        Node {
            name,
            label: label.then(|| self.label(KINDS.len(), 1)),
            ..Node::default()
        }
    }

    fn relation(&mut self) -> Relation {
        let any = usize::MAX;
        let types = self.chance.once(1 + self.loose);
        let far = self.chance.once(4);
        Relation {
            name: None,
            types: types.then(|| self.label(TYPES.len(), 1)),
            dir: self.chance.of(&[Dir::Out, Dir::Out, Dir::In, Dir::Both]),
            length: far.then(|| {
                self.chance.of(&[
                    (1, any, "*"),
                    (0, any, "*0.."),
                    (2, 2, "*2"),
                    (0, 1, "*0..1"),
                    (1, 2, "*..2"),
                    (2, any, "*2.."),
                    (0, 0, "*0"),
                    (1, 3, "*1..3"),
                ])
            }),
            props: Vec::new(),
            filter: None,
        }
    }

    /// `many` patterns of up to `long` relations, and then what is said of
    /// their things, which may read any of them.
    fn patterns(&mut self, many: usize, long: usize) -> Vec<Pattern> {
        let mut before: Vec<String> = (self.vars.iter())
            .filter(|(_, sort)| *sort == Sort::Relation)
            .map(|(name, _)| name.clone())
            .collect();
        let mut fresh = Vec::new();
        let mut out = Vec::new();
        for _ in 0..many {
            let first = self.node();
            let mut rest = Vec::new();
            for _ in 0..self.chance.below(long + 1) {
                let mut relation = self.relation();
                if self.chance.once(3) {
                    let far = relation.length.is_some();
                    let name = self.name(if far { Sort::Way } else { Sort::Relation });
                    fresh.push(name.clone());
                    relation.name = Some(name);
                } else if relation.length.is_none() && !before.is_empty() && self.chance.once(5) {
                    // One an earlier clause found, and once in this one.
                    relation.name = Some(before.remove(self.chance.below(before.len())));
                }
                rest.push((relation, self.node()));
            }
            let path = self.chance.once(6).then(|| self.name(Sort::Path));
            out.push(Pattern { path, first, rest });
        }
        for pattern in &mut out {
            self.say_of_node(&mut pattern.first);
            for (relation, node) in &mut pattern.rest {
                self.say_of_node(node);
                if self.chance.once(4 + 2 * self.loose) {
                    let term = self.like(&Term::Prop(String::new(), "x"));
                    relation.props.push(("w", term));
                }
                let own = relation.name.clone().filter(|name| fresh.contains(name));
                if let Some(name) = own.filter(|_| self.chance.once(8)) {
                    let (sign, n) = (self.chance.of(&[">", "=", "<>"]), self.chance.whole(2));
                    let n = Term::Const(V::Int(n));
                    relation.filter = Some(Condition::Compare(Term::Prop(name, "w"), sign, n));
                }
            }
        }
        out
    }

    fn say_of_node(&mut self, node: &mut Node) {
        if self.chance.once(2 + self.loose) {
            let key = self.chance.of(&["x", "x", "y", "t", "kind", "l"]);
            node.props
                .push((key, self.like(&Term::Prop(String::new(), key))));
        } else if self.chance.once(12) {
            node.filter = Some(self.condition(0));
        }
    }

    fn clause(&mut self, first: bool) -> Clause {
        match self.chance.below(8) {
            0 => {
                let many = 1 + self.chance.below(3);
                let items = (0..many).map(|_| self.constant()).collect();
                Clause::Unwind(items, self.name(Sort::Value))
            }
            1 if !first && !self.vars.is_empty() => {
                let mut kept: Vec<Named> = Vec::new();
                for var in self.vars.clone() {
                    if kept.is_empty() || !self.chance.once(3) {
                        kept.push(var);
                    }
                }
                let more = self.chance.once(2).then(|| self.term());
                self.vars = kept;
                let mut all: Vec<(Term, String)> = (self.vars.iter())
                    .map(|(name, _)| (Term::Var(name.clone()), name.clone()))
                    .collect();
                all.extend(more.map(|term| (term, self.name(Sort::Value))));
                Clause::With(self.chance.once(2), all)
            }
            _ => {
                let many = 1 + self.chance.below(3);
                let patterns = self.patterns(many, if many == 1 { 3 } else { 4 - many });
                let deep = if self.chance.once(self.loose) { 2 } else { 0 };
                let filter = !self.chance.once(3);
                let filter = filter.then(|| self.condition(deep));
                Clause::Match(!first && self.chance.once(2), patterns, filter)
            }
        }
    }
}

/// `var` as a query returns it: things by their ids.
fn returned((name, sort): &Named) -> String {
    match sort {
        Sort::Node | Sort::Relation => format!("{name}.id AS o{name}"),
        Sort::Way => format!("[z IN {name} | z.id] AS o{name}"),
        Sort::Path => {
            format!("[z IN nodes({name}) | z.id] + [z IN relationships({name}) | z.id] AS o{name}")
        }
        Sort::Value => format!("{name} AS o{name}"),
    }
}

/// What the engine answers to `query`, in no order.
fn engine(graph: &Graph, query: &str) -> Vec<String> {
    let limits = Limits {
        steps: 50_000_000,
        rows: 1_000_000,
        answers: 1_000_000,
        ..LIMITS
    };
    let table = ask_with(graph, query, &Params::new(), &NoProcedures, &limits)
        .unwrap_or_else(|problem| panic!("{query}\n{problem:?}"));
    let rows = common::rows(graph, &table);
    let mut rows: Vec<String> = rows.iter().map(|row| plain(row).to_string()).collect();
    rows.sort();
    rows
}

/// What is in `a` and not in `b`, a few of it.
fn only(a: &[String], b: &[String]) -> Vec<String> {
    let mut b = b.to_vec();
    let mut missing = a.to_vec();
    missing.retain(|row| match b.iter().position(|other| other == row) {
        Some(at) => {
            b.swap_remove(at);
            false
        }
        None => true,
    });
    missing.truncate(4);
    missing
}

#[test]
fn random_queries_answer_what_the_language_says() {
    let mut chance = Chance(20_261_222);
    let (mut asked, mut with_rows, mut wrong) = (0, 0, Vec::new());
    for _ in 0..1_000 {
        let drawn = Drawn::by(&mut chance);
        let graph = drawn.build();
        for _ in 0..4 {
            let loose = 1 + chance.below(6);
            let mut maker = Maker::new(&mut chance, loose);
            let many = 1 + maker.chance.below(3);
            let clauses: Vec<Clause> = (0..many).map(|i| maker.clause(i == 0)).collect();
            let mut vars = maker.vars;
            if vars.is_empty() {
                continue;
            }
            let distinct = chance.once(3);
            if distinct {
                let all = vars.clone();
                vars.retain(|_| chance.once(2));
                vars.extend(vars.is_empty().then(|| chance.of(&all)));
            }
            let Ok(rows) = drawn.answer(&clauses) else {
                continue;
            };
            let mut expected: Vec<String> = (rows.iter())
                .map(|row| {
                    let all = vars.iter().map(|(name, _)| drawn.told(&row[name]));
                    Json::from(all.collect::<Vec<_>>()).to_string()
                })
                .collect();
            expected.sort();
            if distinct {
                expected.dedup();
            }
            let word = if distinct {
                "RETURN DISTINCT"
            } else {
                "RETURN"
            };
            let clauses: String = clauses.iter().map(Clause::text).collect();
            let query = format!("{clauses}{word} {}", joined(&vars, ", ", returned));
            let found = engine(&graph, &query);
            asked += 1;
            with_rows += usize::from(!expected.is_empty());
            if found != expected {
                wrong.push(format!(
                    "{query}\n{}  missing {:?}\n  too many {:?}",
                    drawn.show(),
                    only(&expected, &found),
                    only(&found, &expected)
                ));
            }
        }
    }
    println!("{asked} asked, {with_rows} with rows");
    assert!(
        wrong.is_empty(),
        "{}: {}",
        wrong.len(),
        wrong[..wrong.len().min(5)].join("\n\n")
    );
    assert!(
        asked > 3_000 && with_rows > 600,
        "{asked} asked, {with_rows} with rows"
    );
}

/// The shortest ways between two ends, found by going every way there is.
/// The ends are said of in every way a pattern can, and the condition may be
/// on each relation, on each node or on the whole of the way.
#[test]
fn random_shortest_ways_are_the_shortest() {
    let mut chance = Chance(20_261_223);
    let (mut asked, mut with_rows, mut wrong) = (0, 0, Vec::new());
    for _ in 0..2_000 {
        let drawn = Drawn::by(&mut chance);
        let mut maker = Maker::new(&mut chance, 4);
        let before = maker.chance.once(2).then(|| maker.patterns(1, 1));
        let mut ends = maker.patterns(2, 0);
        let mut names = Vec::new();
        for end in &mut ends {
            end.path = None;
            let name = end.first.name.clone();
            names.push(name.unwrap_or_else(|| maker.name(Sort::Node)));
            end.first.name = names.last().cloned();
        }
        maker.vars.retain(|(_, sort)| *sort != Sort::Path);
        let filter = maker.chance.once(2).then(|| maker.condition(1));
        let relation = maker.relation();
        let any = usize::MAX;
        let lengths = [
            (1, any, "*"),
            (1, any, "*"),
            (0, any, "*0.."),
            (1, 2, "*..2"),
            (1, 3, "*..3"),
        ];
        let length = chance.of(&lengths);
        let node = |name: &String| Node {
            name: Some(name.clone()),
            ..Node::default()
        };
        let link = Pattern {
            path: None,
            first: node(&names[0]),
            rest: vec![(
                Relation {
                    name: Some("way".to_owned()),
                    length: Some(length),
                    ..relation
                },
                node(&names[1]),
            )],
        };
        let (n, all) = (chance.whole(3), chance.once(2));
        let on = chance.below(5);
        let on_the_way = match on {
            0 => format!("all(z IN relationships(p) WHERE z.w >= {n})"),
            1 => format!("none(z IN nodes(p) WHERE z.x = {n})"),
            2 => format!("length(p) > {n}"),
            3 => format!("all(z IN way WHERE z.w >= {n})"),
            _ => "true".to_owned(),
        };
        let fits = |first: usize, way: &[usize]| {
            let n = V::Int(n);
            let weights = way.iter().map(|id| drawn.prop(&V::Relation(*id), "w"));
            let nodes = drawn.nodes(first, way);
            let xs = nodes.iter().map(|id| drawn.prop(&V::Node(*id), "x"));
            let long = V::Int(i64::try_from(way.len()).unwrap_or(i64::MAX));
            match on {
                0 | 3 => every(weights.map(|w| compared(">=", &w, &n))),
                1 => every(xs.map(|x| compared("<>", &x, &n))),
                2 => compared(">", &long, &n),
                _ => Some(true),
            }
        };
        let expected = || -> Result<Vec<String>, TooMuch> {
            let mut left = TRIED;
            let empty = Row::new();
            let starts = match &before {
                Some(before) => drawn.matches(before, None, &empty, &mut left)?,
                None => vec![empty],
            };
            let mut out = Vec::new();
            for start in &starts {
                for row in drawn.matches(&ends, filter.as_ref(), start, &mut left)? {
                    let (V::Node(from), V::Node(to)) = (&row[&names[0]], &row[&names[1]]) else {
                        continue;
                    };
                    let mut ways: Vec<Vec<usize>> = Vec::new();
                    if from == to {
                        // The shortest way from a node to itself is to stay.
                        ways.extend((length.0 == 0).then(Vec::new));
                    } else {
                        let link = std::slice::from_ref(&link);
                        for found in drawn.matches(link, None, &row, &mut left)? {
                            if let V::Way(way) = &found["way"] {
                                ways.push(way.clone());
                            }
                        }
                    }
                    ways.retain(|way| fits(*from, way) == Some(true));
                    let least = ways.iter().map(Vec::len).min();
                    ways.retain(|way| Some(way.len()) == least);
                    // Of several one is taken: which is nobody's to say.
                    ways.truncate(if all { usize::MAX } else { 1 });
                    out.extend(ways.into_iter().map(|way| {
                        let way = if all {
                            drawn.told(&V::Way(way))
                        } else {
                            plain(&json!(way.len()))
                        };
                        json!([format!("n{from}"), format!("n{to}"), way]).to_string()
                    }));
                }
            }
            out.sort();
            Ok(out)
        };
        let Ok(expected) = expected() else {
            continue;
        };
        let before = before.map_or_else(String::new, |before| format!("MATCH {}\n", many(&before)));
        let filter = filter.map_or_else(|| "true".to_owned(), |filter| filter.text());
        let (word, way) = if all {
            ("allShortestPaths", "[z IN relationships(p) | z.id]")
        } else {
            ("shortestPath", "length(p)")
        };
        let query = format!(
            "{before}MATCH {}, p = {word}({}) WHERE ({filter}) AND {on_the_way}\nRETURN {}.id AS a, {}.id AS b, {way} AS way",
            many(&ends),
            link.text(),
            names[0],
            names[1]
        );
        let found = engine(&drawn.build(), &query);
        asked += 1;
        with_rows += usize::from(!expected.is_empty());
        if found != expected {
            wrong.push(format!(
                "{query}\n{}  missing {:?}\n  too many {:?}",
                drawn.show(),
                only(&expected, &found),
                only(&found, &expected)
            ));
        }
    }
    println!("{asked} asked, {with_rows} with rows");
    assert!(
        wrong.is_empty(),
        "{}: {}",
        wrong.len(),
        wrong[..wrong.len().min(5)].join("\n\n")
    );
    assert!(
        asked > 1_500 && with_rows > 300,
        "{asked} asked, {with_rows} with rows"
    );
}
