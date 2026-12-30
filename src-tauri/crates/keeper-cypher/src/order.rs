//! The order a pattern is searched in: from where the fewest nodes can
//! stand, then along its relations, each condition judged as soon as what it
//! reads is found.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ast::{Cmp, Dir};
use crate::budget::Meter;
use crate::check::every;
use crate::functions::{Agg, Func};
use crate::graph::{Graph, Lookups};
use crate::plan::{Act, By, Each, Ex, Mask, Op, Slot, Step, Way, E};
use crate::problem::{Fallible, Span};
use crate::value::Value;

/// What one `MATCH` looks for.
#[derive(Debug, Default)]
pub(crate) struct Search {
    pub nodes: Vec<Node>,
    pub relations: Vec<Relation>,
    pub trails: Vec<Trail>,
    pub conditions: Vec<Condition>,
}

#[derive(Debug)]
pub(crate) struct Node {
    pub slot: Slot,
    /// Found by an earlier clause.
    pub known: bool,
    pub kinds: Option<Mask>,
}

#[derive(Debug)]
pub(crate) enum Route {
    One { known: bool },
    Far,
    Shortest { all: bool, path: Slot },
}

#[derive(Debug)]
pub(crate) struct Relation {
    pub slot: Slot,
    pub from: usize,
    pub to: usize,
    /// Written with its arrow to the left: `from` stands on the right.
    pub turned: bool,
    pub dir: Dir,
    pub sorts: Option<Mask>,
    pub min: u32,
    pub max: Option<u32>,
    pub length: Span,
    pub each: Vec<Each>,
    pub route: Route,
}

/// A named path: its first node and its relations as written.
#[derive(Debug)]
pub(crate) struct Trail {
    pub slot: Slot,
    pub first: usize,
    pub links: Vec<usize>,
}

#[derive(Debug)]
pub(crate) struct Condition {
    pub ex: Arc<Ex>,
    reads: Vec<Slot>,
}

impl Condition {
    pub fn new(ex: Ex) -> Self {
        Self {
            reads: ex.slots(),
            ex: Arc::new(ex),
        }
    }
}

impl Search {
    /// The slots this match fills.
    pub fn fresh(&self) -> Vec<Slot> {
        let nodes = self.nodes.iter().filter(|n| !n.known).map(|n| n.slot);
        let relations = self.relations.iter().flat_map(|r| match r.route {
            Route::One { known: true } => vec![],
            Route::One { known: false } | Route::Far => vec![r.slot],
            Route::Shortest { path, .. } => vec![r.slot, path],
        });
        let trails = self.trails.iter().map(|t| t.slot);
        nodes.chain(relations).chain(trails).collect()
    }
}

/// A named path: its slot, its first node's, and its links as
/// [`Act::Path`] has them.
type Named = (Slot, Slot, Vec<(Slot, bool, Slot)>);

/// One place a node can be looked for, and about how many stand there; what
/// its value reads must be found first.
struct Source {
    size: usize,
    by: By,
    reads: Vec<Slot>,
}

/// A relation still to be followed, with what choosing one asks each time.
struct Open {
    relation: Relation,
    /// How many there are of its types.
    many: usize,
    /// What the conditions on each relation of a way read.
    reads: Vec<Slot>,
}

struct Order {
    fresh: HashSet<Slot>,
    bound: HashSet<Slot>,
    waiting: Vec<Condition>,
    trails: Vec<Named>,
    steps: Vec<Step>,
}

/// The steps that find `search`, which stands at `span`; `searches` counts
/// the query's shortest paths. `None` when the conditions on two of its
/// relations wait for each other.
///
/// Every place a node can be looked for is worked out once, before the first
/// is chosen, and each choice is charged: there may be as many choices as
/// parts, among as many places as conditions.
pub(crate) fn arrange(
    graph: &Graph,
    search: Search,
    searches: &mut usize,
    (lookups, meter): (&mut Lookups, &mut Meter<'_>),
    span: Span,
) -> Fallible<Option<Vec<Step>>> {
    let Search {
        nodes,
        relations,
        trails,
        ..
    } = &search;
    let mut order = Order {
        fresh: search.fresh().into_iter().collect(),
        bound: HashSet::new(),
        waiting: Vec::new(),
        trails: trails
            .iter()
            .map(|trail| {
                let links = trail.links.iter().map(|at| {
                    let relation = &relations[*at];
                    let next = if relation.turned {
                        relation.from
                    } else {
                        relation.to
                    };
                    (
                        relation.slot,
                        matches!(relation.route, Route::Far),
                        nodes[next].slot,
                    )
                });
                (trail.slot, nodes[trail.first].slot, links.collect())
            })
            .collect(),
        steps: Vec::new(),
    };
    let Search {
        nodes,
        relations,
        conditions,
        ..
    } = search;
    order.waiting = conditions;
    let sources = sources(graph, &nodes, &order.waiting, (lookups, meter), span)?;
    let places: usize = sources.iter().map(Vec::len).sum();
    let (mut shortest, open): (Vec<Relation>, Vec<Relation>) = relations
        .into_iter()
        .partition(|r| matches!(r.route, Route::Shortest { .. }));
    let ways: Vec<Slot> = shortest
        .iter()
        .flat_map(|r| match r.route {
            Route::Shortest { path, .. } => vec![r.slot, path],
            _ => vec![],
        })
        .collect();
    let mut judged: Vec<(Vec<Each>, Vec<Arc<Ex>>)> = Vec::new();
    for relation in &mut shortest {
        judged.push(order.on_the_way(relation, &ways));
    }
    for relation in &open {
        if let Route::One { known: true } = relation.route {
            order.bound.insert(relation.slot);
        }
    }
    let mut open: Vec<Open> = open
        .into_iter()
        .map(|relation| Open {
            many: graph_count(graph, &relation.sorts),
            reads: (relation.each.iter())
                .flat_map(|each| each.check.slots())
                .collect(),
            relation,
        })
        .collect();
    for node in nodes.iter().filter(|n| n.known) {
        order.bound.insert(node.slot);
        order.step(Act::Known {
            node: node.slot,
            kinds: node.kinds.clone(),
        });
    }
    loop {
        let bound = |order: &Order, at: usize| order.bound.contains(&nodes[at].slot);
        meter.step(1 + (places + open.len() + order.waiting.len()) / 8, span)?;
        let next = open
            .iter()
            .enumerate()
            .filter(|(_, r)| bound(&order, r.relation.from) || bound(&order, r.relation.to))
            // What each relation of a way must meet may read another node.
            .filter(|(_, r)| order.readable(&r.reads))
            .min_by_key(|(_, r)| {
                let both = bound(&order, r.relation.from) && bound(&order, r.relation.to);
                let far = matches!(r.relation.route, Route::Far);
                (
                    match (far, both) {
                        (false, true) => 0,
                        (false, false) => 1,
                        (true, true) => 2,
                        (true, false) => 3,
                    },
                    r.many,
                )
            })
            .map(|(at, _)| at);
        if let Some(at) = next {
            let relation = open.remove(at).relation;
            order.follow(&nodes, relation);
            continue;
        }
        let best = |at: usize| {
            let ready = sources[at].iter().filter(|s| order.readable(&s.reads));
            ready.min_by_key(|source| source.size)
        };
        let Some((node, source)) = (nodes.iter().enumerate())
            .filter(|(_, n)| !order.bound.contains(&n.slot))
            .filter_map(|(at, node)| Some((node, best(at)?)))
            .min_by_key(|(_, source)| source.size)
        else {
            break;
        };
        let by = source.by.clone();
        order.bound.insert(node.slot);
        order.step(Act::Scan {
            node: node.slot,
            kinds: node.kinds.clone(),
            by,
        });
    }
    if !open.is_empty() {
        return Ok(None);
    }
    for (relation, (on_nodes, judged)) in shortest.into_iter().zip(judged) {
        let Route::Shortest { all, path } = relation.route else {
            continue;
        };
        order.bound.extend([relation.slot, path]);
        let backward = relation.turned;
        let way = way_of(&nodes, relation, true, backward, false);
        *searches += 1;
        order.step(Act::Shortest {
            way,
            all,
            path,
            nodes: on_nodes,
            judged,
            id: *searches - 1,
        });
    }
    Ok(Some(order.steps))
}

/// Where each of `nodes` can be looked for: by a property a condition gives,
/// and by its kinds or among all.
fn sources(
    graph: &Graph,
    nodes: &[Node],
    conditions: &[Condition],
    (lookups, meter): (&mut Lookups, &mut Meter<'_>),
    span: Span,
) -> Fallible<Vec<Vec<Source>>> {
    let at: HashMap<Slot, usize> = (nodes.iter().enumerate())
        .map(|(at, node)| (node.slot, at))
        .collect();
    let mut sources: Vec<Vec<Source>> = nodes.iter().map(|_| Vec::new()).collect();
    for condition in conditions {
        meter.step(1, span)?;
        match &condition.ex.op {
            E::Compare(left, rest) => {
                let [(Cmp::Eq, right)] = rest.as_slice() else {
                    continue;
                };
                for (thing, value) in [(&**left, right), (right, &**left)] {
                    let E::Prop(of, key) = &thing.op else {
                        continue;
                    };
                    let node = match &of.op {
                        E::Slot(slot) => at.get(slot).copied(),
                        _ => None,
                    };
                    let (Some(node), Some(key)) = (node, key.node) else {
                        continue;
                    };
                    let reads = value.slots();
                    if reads.contains(&nodes[node].slot) {
                        continue;
                    }
                    let size = match &value.op {
                        E::Const(value) if !graph.tells(key, value) => continue,
                        E::Const(value) => {
                            let having = lookups.nodes(graph, (key, value), meter, span)?;
                            having.nodes().len()
                        }
                        // What it is only a row tells.
                        _ => lookups.alike(graph, key, meter, span)?,
                    };
                    sources[node].push(Source {
                        size,
                        by: By::Value(key, value.clone()),
                        reads,
                    });
                }
            }
            E::In(left, right) => {
                let E::Prop(of, key) = &left.op else {
                    continue;
                };
                let node = match &of.op {
                    E::Slot(slot) => at.get(slot).copied(),
                    _ => None,
                };
                let (Some(node), Some(key)) = (node, key.node) else {
                    continue;
                };
                let reads = right.slots();
                if reads.contains(&nodes[node].slot) {
                    continue;
                }
                let size = match &right.op {
                    E::Const(Value::Null) => Some(0),
                    E::Const(Value::List(list)) => {
                        let mut total = 0usize;
                        let mut all_told = true;
                        for item in list.items() {
                            meter.step(1, span)?;
                            if item.is_null() {
                                continue;
                            }
                            if !graph.tells(key, item) {
                                all_told = false;
                                break;
                            }
                            let having = lookups.nodes(graph, (key, item), meter, span)?;
                            total = total.saturating_add(having.nodes().len());
                        }
                        all_told.then_some(total)
                    }
                    E::Const(_) => None,
                    E::List(items) => Some(
                        lookups
                            .alike(graph, key, meter, span)?
                            .saturating_mul(items.len()),
                    ),
                    _ => Some(lookups.alike(graph, key, meter, span)?.saturating_mul(8)),
                };
                if let Some(size) = size {
                    sources[node].push(Source {
                        size,
                        by: By::In(key, (**right).clone()),
                        reads,
                    });
                }
            }
            _ => {}
        }
    }
    for (node, sources) in nodes.iter().zip(&mut sources) {
        let (size, by) = match &node.kinds {
            None => (graph.len(), By::All),
            Some(kinds) => {
                meter.step(kinds.len() / 16, span)?;
                let kinds: Vec<u32> = (0u32..)
                    .zip(kinds.iter())
                    .filter(|(_, wanted)| **wanted)
                    .map(|(id, _)| id)
                    .collect();
                let size = kinds.iter().map(|id| graph.of_kind(*id).len()).sum();
                (size, By::Kinds(kinds))
            }
        };
        sources.push(Source {
            size,
            by,
            reads: Vec::new(),
        });
    }
    Ok(sources)
}

fn graph_count(graph: &Graph, sorts: &Option<Mask>) -> usize {
    let count = |id: usize| graph.how_many(u32::try_from(id).unwrap_or(u32::MAX));
    match sorts {
        Some(mask) => (0..mask.len()).filter(|i| mask[*i]).map(count).sum(),
        None => (0..graph.sorts.len()).map(count).sum(),
    }
}

/// `relation` as a way from its `from`, or from its `to` when `reversed`.
fn way_of(
    nodes: &[Node],
    relation: Relation,
    to_known: bool,
    backward: bool,
    reversed: bool,
) -> Way {
    let (from, to) = if reversed {
        (relation.to, relation.from)
    } else {
        (relation.from, relation.to)
    };
    Way {
        from: nodes[from].slot,
        to: nodes[to].slot,
        to_known,
        to_kinds: nodes[to].kinds.clone().filter(|_| !to_known),
        relations: relation.slot,
        dir: if reversed {
            flip(relation.dir)
        } else {
            relation.dir
        },
        sorts: relation.sorts,
        min: relation.min,
        max: relation.max,
        each: relation.each,
        backward,
        wanted: true,
        length: relation.length,
    }
}

fn flip(dir: Dir) -> Dir {
    match dir {
        Dir::Out => Dir::In,
        Dir::In => Dir::Out,
        Dir::Both => Dir::Both,
    }
}

impl Order {
    fn step(&mut self, act: Act) {
        self.steps.push(Step {
            act,
            checks: Vec::new(),
        });
        self.judge();
        let mut later = Vec::new();
        for (path, first, links) in std::mem::take(&mut self.trails) {
            let there = |slot: &Slot| self.bound.contains(slot);
            if there(&first) && links.iter().all(|(r, _, n)| there(r) && there(n)) {
                self.steps.push(Step {
                    act: Act::Path { path, first, links },
                    checks: Vec::new(),
                });
                self.bound.insert(path);
                self.judge();
            } else {
                later.push((path, first, links));
            }
        }
        self.trails = later;
    }

    /// Give the last step the conditions it makes answerable.
    fn judge(&mut self) {
        let (ready, waiting) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|c| self.readable(&c.reads));
        self.waiting = waiting;
        if let Some(step) = self.steps.last_mut() {
            let ready: Vec<Condition> = ready;
            step.checks.extend(ready.into_iter().map(|c| c.ex));
        }
    }

    fn readable(&self, reads: &[Slot]) -> bool {
        reads
            .iter()
            .all(|slot| !self.fresh.contains(slot) || self.bound.contains(slot))
    }

    fn follow(&mut self, nodes: &[Node], relation: Relation) {
        let (from, to) = (nodes[relation.from].slot, nodes[relation.to].slot);
        let reversed = !self.bound.contains(&from);
        let far = if reversed { from } else { to };
        let to_known = self.bound.contains(&far);
        self.bound.extend([far, relation.slot]);
        let act = if let Route::One { known } = relation.route {
            let way = way_of(nodes, relation, to_known, false, reversed);
            Act::Hop {
                from: way.from,
                to: way.to,
                to_known,
                to_kinds: way.to_kinds,
                relation: way.relations,
                relation_known: known,
                dir: way.dir,
                sorts: way.sorts,
            }
        } else {
            let backward = relation.turned != reversed;
            Act::Far(way_of(nodes, relation, to_known, backward, reversed))
        };
        self.step(act);
    }

    /// The conditions only the way of a shortest path can meet, taken from
    /// those waiting: on each of its relations (kept with it), on each of its
    /// nodes, and on the whole of it.
    fn on_the_way(&mut self, relation: &mut Relation, ways: &[Slot]) -> (Vec<Each>, Vec<Arc<Ex>>) {
        let Route::Shortest { path, .. } = relation.route else {
            return (Vec::new(), Vec::new());
        };
        let own = [relation.slot, path];
        let (mine, waiting): (Vec<Condition>, Vec<Condition>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|c| {
                c.reads.iter().any(|slot| own.contains(slot))
                    && !c.reads.iter().any(|s| ways.contains(s) && !own.contains(s))
            });
        self.waiting = waiting;
        let mut nodes = Vec::new();
        let mut judged = Vec::new();
        for condition in mine {
            let each = match &condition.ex.op {
                E::Quant {
                    quant,
                    slot,
                    list,
                    filter,
                } if !filter.slots().iter().any(|s| own.contains(s)) => {
                    every(*quant).map(|wants| {
                        let each = Each {
                            slot: *slot,
                            check: (**filter).clone(),
                            wants,
                        };
                        (each, &list.op)
                    })
                }
                _ => None,
            };
            let of_path = |of: &[Ex]| matches!(of, [Ex { op: E::Slot(slot), .. }] if *slot == path);
            match each {
                Some((each, E::Call(Func::Nodes, of))) if of_path(of) => nodes.push(each),
                Some((each, E::Call(Func::Relationships, of))) if of_path(of) => {
                    relation.each.push(each);
                }
                Some((each, E::Slot(slot))) if *slot == relation.slot => relation.each.push(each),
                _ => judged.push(condition.ex),
            }
        }
        (nodes, judged)
    }
}

/// What only the whole query tells: which paths nobody reads, and where it
/// is enough to know that there is a way. `whether`: the query is asked only
/// if it has a row at all.
pub(crate) fn settle(ops: &mut [Op], touched: &HashSet<Slot>, whether: bool) {
    for at in 0..ops.len() {
        let (now, after) = ops.split_at_mut(at + 1);
        let once = asks_once(after, whether);
        let Some(Op::Match { steps, .. }) = now.last_mut() else {
            continue;
        };
        steps.retain(|step| match &step.act {
            Act::Path { path, .. } => touched.contains(path) || !step.checks.is_empty(),
            _ => true,
        });
        let in_paths: HashSet<Slot> = steps
            .iter()
            .flat_map(|step| match &step.act {
                Act::Path { links, .. } => links.iter().map(|(slot, _, _)| *slot).collect(),
                _ => vec![],
            })
            .collect();
        let sorts: Vec<Option<Mask>> = steps
            .iter()
            .filter_map(|step| match &step.act {
                Act::Hop { sorts, .. } | Act::Far(Way { sorts, .. }) => Some(sorts.clone()),
                _ => None,
            })
            .collect();
        for step in steps.iter_mut() {
            if let Act::Shortest { way, .. } | Act::Far(way) = &mut step.act {
                way.wanted = touched.contains(&way.relations) || in_paths.contains(&way.relations);
            }
            if let Act::Far(way) = &step.act {
                let sharing = sorts
                    .iter()
                    .filter(|other| share(other, &way.sorts))
                    .count();
                if once && !way.wanted && way.min <= 1 && sharing == 1 {
                    step.act = Act::Reach(way.clone());
                }
            }
        }
    }
}

/// Whether a relation can be of both.
fn share(a: &Option<Mask>, b: &Option<Mask>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.iter().zip(b.iter()).any(|(a, b)| *a && *b),
        _ => true,
    }
}

/// Whether what follows says the same however often a row comes.
fn asks_once(after: &[Op], whether: bool) -> bool {
    for op in after {
        match op {
            Op::Match { .. }
            | Op::Unwind { .. }
            | Op::Filter(_)
            | Op::Project(_)
            | Op::Sort { .. }
            | Op::Call { .. } => {}
            Op::Distinct(..) => return true,
            Op::Group { sums, .. } => {
                return sums
                    .iter()
                    .all(|(_, s)| s.distinct || matches!(s.agg, Agg::Min | Agg::Max))
            }
            Op::Skip(_) | Op::Limit(_) | Op::Sub { .. } => return false,
        }
    }
    whether
}
