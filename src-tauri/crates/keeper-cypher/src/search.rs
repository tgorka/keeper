//! Finding a pattern in the graph: each step takes what can stand in one
//! place, judges it and goes on to the next, back and forth, so a match is
//! handed on the moment it is whole and nothing is kept.

use std::sync::Arc;

use crate::ast::Dir;
use crate::budget::Weight;
use crate::eval::{not_a_node, Run};
use crate::plan::{passes, Act, By, Each, Ex, Mask, Op, Slot, Step, Way};
use crate::problem::{Cause, Fallible, Problem, Span};
use crate::run::Pipe;
use crate::value::{path_weight, NodeId, Path, RelId, Value};

/// Farther than any node is, and the farthest a way without an end goes.
const FAR: u32 = u32::MAX;
const ANY: u32 = FAR - 1;

/// One `MATCH` being looked for.
struct Hunt<'h, 'p, 's> {
    pipe: &'h mut Pipe<'p, 's>,
    steps: &'p [Step],
    all: &'p [Arc<Ex>],
    /// This clause's place in its pipe.
    at: usize,
    span: Span,
    found: bool,
    /// The relations in place: one match takes none twice.
    used: Vec<RelId>,
}

/// How far a breadth-first search from one node has come.
#[derive(Debug)]
pub(crate) struct Reached {
    from: NodeId,
    away: Vec<u32>,
    /// The relation each node was first reached by, and from where.
    by: Vec<Option<(RelId, NodeId)>>,
    queue: Vec<NodeId>,
    next: usize,
    _weight: Weight,
}

/// About what a search keeps of each node.
const MARKS: usize = 24;

impl Reached {
    fn new(from: NodeId, nodes: usize, weight: Weight) -> Self {
        let mut away = vec![FAR; nodes];
        away[from.0 as usize] = 0;
        Self {
            from,
            away,
            by: vec![None; nodes],
            queue: vec![from],
            next: 0,
            _weight: weight,
        }
    }

    fn away(&self, node: NodeId) -> u32 {
        self.away[node.0 as usize]
    }

    /// The relations from the start to `to`.
    fn trail(&self, to: NodeId) -> Vec<RelId> {
        let mut trail = Vec::new();
        let mut at = to;
        while let Some((relation, before)) = self.by[at.0 as usize] {
            trail.push(relation);
            at = before;
        }
        trail.reverse();
        trail
    }
}

/// Which ways a walk takes.
struct Walk<'w> {
    way: &'w Way,
    min: u32,
    most: u32,
    /// How far each node is from the goal: a way too far from it is left.
    near: Option<&'w [u32]>,
    /// A way that could go on past `most` ends the query. Where it does not,
    /// it is asked whether there was one.
    stops: bool,
}

/// What a walk does at the end of each way it goes; `false` to stop.
type Gone<'g, 'a> =
    dyn FnMut(&mut Run<'a>, &mut Hunt<'_, '_, '_>, &mut [Value], NodeId) -> Fallible<bool> + 'g;

fn node_at(row: &[Value], slot: Slot) -> Option<NodeId> {
    match row[slot] {
        Value::Node(id) => Some(id),
        _ => None,
    }
}

/// Where a way must end when that is known: `Err` when it is nowhere.
fn goal(row: &[Value], known: bool, slot: Slot) -> Result<Option<NodeId>, ()> {
    match (known, node_at(row, slot)) {
        (false, _) => Ok(None),
        (true, Some(id)) => Ok(Some(id)),
        (true, None) => Err(()),
    }
}

impl<'a> Run<'a> {
    /// The matches of clause `at` for one row.
    pub(crate) fn find(
        &mut self,
        pipe: &mut Pipe<'_, '_>,
        at: usize,
        row: &mut [Value],
    ) -> Fallible<bool> {
        let ops = pipe.ops;
        let Op::Match {
            steps,
            all,
            optional,
            empties,
            span,
        } = &ops[at]
        else {
            return Ok(true);
        };
        let mut hunt = Hunt {
            pipe,
            steps,
            all,
            at,
            span: *span,
            found: false,
            used: Vec::new(),
        };
        let more = self.step(&mut hunt, 0, row, false)?;
        if more && *optional && !hunt.found {
            for slot in empties {
                row[*slot] = Value::Null;
            }
            return self.push(hunt.pipe, at + 1, row);
        }
        Ok(more)
    }

    /// Something was put in place at step `k`: judge it and go on. A
    /// condition that meets a mistake is left for the end, where another may
    /// already have settled the match: conditions are judged as early as
    /// they can be, not in the order they are written.
    fn go_on(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
    ) -> Fallible<bool> {
        let steps = hunt.steps;
        let mut unsure = unsure;
        for check in &steps[k].checks {
            match self.truth(check, row) {
                Ok(Some(true)) => {}
                Ok(_) => return Ok(true),
                Err(problem) if k + 1 < steps.len() && problem.cause == Cause::Mistake => {
                    unsure = true;
                }
                Err(problem) => return Err(problem),
            }
        }
        self.step(hunt, k + 1, row, unsure)
    }

    /// Everything that can stand at step `k`; `false` when the clauses after
    /// this one want no more.
    fn step(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
    ) -> Fallible<bool> {
        let steps = hunt.steps;
        let Some(step) = steps.get(k) else {
            if unsure {
                for check in hunt.all {
                    if self.truth(check, row)? != Some(true) {
                        return Ok(true);
                    }
                }
            }
            hunt.found = true;
            self.meter.step(1, hunt.span)?;
            return self.push(hunt.pipe, hunt.at + 1, row);
        };
        match &step.act {
            Act::Known { node, kinds } => match &row[*node] {
                Value::Node(id) if passes(kinds, self.graph.kind(*id)) => {
                    self.go_on(hunt, k, row, unsure)
                }
                Value::Node(_) | Value::Null => Ok(true),
                other => Err(not_a_node(hunt.span, other)),
            },
            Act::Scan { node, kinds, by } => match by {
                By::All => {
                    let all = self.graph.all();
                    self.scan(hunt, k, row, unsure, (*node, kinds), all)
                }
                By::Kinds(some) => {
                    let graph = self.graph;
                    let all = some.iter().flat_map(|kind| graph.of_kind(*kind)).copied();
                    self.scan(hunt, k, row, unsure, (*node, kinds), all)
                }
                By::Value(key, value) => {
                    let value = self.eval(value, row)?;
                    if value.is_null() {
                        return Ok(true);
                    }
                    self.meter.walk(value.reading(), hunt.span)?;
                    if !self.graph.tells(*key, &value) {
                        let graph = self.graph;
                        let Some(mask) = kinds else {
                            return self.scan(hunt, k, row, unsure, (*node, kinds), graph.all());
                        };
                        let some = (0..).zip(mask.iter()).filter(|(_, wanted)| **wanted);
                        let all = some.flat_map(|(kind, _)| graph.of_kind(kind)).copied();
                        return self.scan(hunt, k, row, unsure, (*node, kinds), all);
                    }
                    let having = self.lookups.nodes(
                        self.graph,
                        (*key, &value),
                        &mut self.meter,
                        hunt.span,
                    )?;
                    let all = having.nodes().iter().copied();
                    self.scan(hunt, k, row, unsure, (*node, kinds), all)
                }
                By::In(key, list_expr) => {
                    let list_val = self.eval(list_expr, row)?;
                    match list_val {
                        Value::Null => Ok(true),
                        Value::List(list) => {
                            self.meter.walk(list.items().len(), hunt.span)?;
                            let all_told = list
                                .items()
                                .iter()
                                .all(|item| item.is_null() || self.graph.tells(*key, item));
                            if !all_told {
                                let graph = self.graph;
                                let Some(mask) = kinds else {
                                    return self.scan(
                                        hunt,
                                        k,
                                        row,
                                        unsure,
                                        (*node, kinds),
                                        graph.all(),
                                    );
                                };
                                let some = (0..).zip(mask.iter()).filter(|(_, wanted)| **wanted);
                                let all = some.flat_map(|(kind, _)| graph.of_kind(kind)).copied();
                                return self.scan(hunt, k, row, unsure, (*node, kinds), all);
                            }
                            let mut matched: Vec<NodeId> = Vec::new();
                            for item in list.items() {
                                if item.is_null() {
                                    continue;
                                }
                                self.meter.walk(item.reading(), hunt.span)?;
                                let having = self.lookups.nodes(
                                    self.graph,
                                    (*key, item),
                                    &mut self.meter,
                                    hunt.span,
                                )?;
                                matched.extend_from_slice(having.nodes());
                            }
                            matched.sort_unstable();
                            matched.dedup();
                            self.scan(hunt, k, row, unsure, (*node, kinds), matched.into_iter())
                        }
                        _ => {
                            let graph = self.graph;
                            let Some(mask) = kinds else {
                                return self.scan(
                                    hunt,
                                    k,
                                    row,
                                    unsure,
                                    (*node, kinds),
                                    graph.all(),
                                );
                            };
                            let some = (0..).zip(mask.iter()).filter(|(_, wanted)| **wanted);
                            let all = some.flat_map(|(kind, _)| graph.of_kind(kind)).copied();
                            self.scan(hunt, k, row, unsure, (*node, kinds), all)
                        }
                    }
                }
            },
            Act::Hop { .. } => self.hop(hunt, k, row, unsure),
            Act::Far(way) => {
                let (Some(from), Ok(goal)) =
                    (node_at(row, way.from), goal(row, way.to_known, way.to))
                else {
                    return Ok(true);
                };
                let base = hunt.used.len();
                let walk = Walk {
                    way,
                    min: way.min,
                    most: way.max.unwrap_or(self.meter.budget.hops),
                    near: None,
                    stops: true,
                };
                let (more, _) = self.walk(hunt, &walk, from, row, &mut |run, hunt, row, end| {
                    if !run.arrives(way, goal, end, row) {
                        return Ok(true);
                    }
                    if way.wanted {
                        let gone = hunt.used[base..].iter().map(|id| Value::Relation(*id));
                        let size = hunt.used.len() - base;
                        row[way.relations] = if way.backward {
                            run.gathered(size, hunt.span, gone.rev())?
                        } else {
                            run.gathered(size, hunt.span, gone)?
                        };
                    }
                    run.go_on(hunt, k, row, unsure)
                })?;
                Ok(more)
            }
            Act::Reach(way) => self.reach(hunt, k, row, unsure, way),
            Act::Shortest { .. } => self.shortest(hunt, k, row, unsure),
            Act::Path { path, first, links } => {
                let Some(first) = node_at(row, *first) else {
                    return Ok(true);
                };
                let long = links.iter().map(|(relation, _, _)| match &row[*relation] {
                    Value::List(list) => list.items().len(),
                    _ => 1,
                });
                let mut whole = self.path(first, long.sum(), hunt.span)?;
                for (relation, _, _) in links {
                    match &row[*relation] {
                        Value::Relation(id) => self.graph.append(&mut whole, *id),
                        Value::List(list) => {
                            for item in list.items() {
                                if let Value::Relation(id) = item {
                                    self.graph.append(&mut whole, *id);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                row[*path] = Value::Path(Arc::new(whole));
                self.go_on(hunt, k, row, unsure)
            }
        }
    }

    fn scan(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
        (node, kinds): (Slot, &Option<Mask>),
        all: impl Iterator<Item = NodeId>,
    ) -> Fallible<bool> {
        for id in all {
            self.meter.step(1, hunt.span)?;
            if !passes(kinds, self.graph.kind(id)) {
                continue;
            }
            row[node] = Value::Node(id);
            if !self.go_on(hunt, k, row, unsure)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn hop(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
    ) -> Fallible<bool> {
        let steps = hunt.steps;
        let Act::Hop {
            from,
            to,
            to_known,
            to_kinds,
            relation,
            relation_known,
            dir,
            sorts,
        } = &steps[k].act
        else {
            return Ok(true);
        };
        let (Some(start), Ok(goal)) = (node_at(row, *from), goal(row, *to_known, *to)) else {
            return Ok(true);
        };
        let only = match (relation_known, &row[*relation]) {
            (false, _) => None,
            (true, Value::Relation(id)) => Some(*id),
            (true, _) => return Ok(true),
        };
        let mut at = 0;
        while let Some((id, end)) = self.graph.next_at(start, *dir, &mut at) {
            self.meter.step(1, hunt.span)?;
            if only.is_some_and(|only| only != id)
                || goal.is_some_and(|goal| goal != end)
                || !passes(sorts, self.graph.sort(id))
                || !passes(to_kinds, self.graph.kind(end))
                || hunt.used.contains(&id)
            {
                continue;
            }
            row[*relation] = Value::Relation(id);
            row[*to] = Value::Node(end);
            hunt.used.push(id);
            let more = self.go_on(hunt, k, row, unsure)?;
            hunt.used.pop();
            if !more {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a way may end on `end`, which then stands in its place.
    fn arrives(&self, way: &Way, goal: Option<NodeId>, end: NodeId, row: &mut [Value]) -> bool {
        if let Some(goal) = goal {
            return goal == end;
        }
        let fits = passes(&way.to_kinds, self.graph.kind(end));
        if fits {
            row[way.to] = Value::Node(end);
        }
        fits
    }

    /// Room for what a search marks on every node.
    fn marks(&mut self, span: Span) -> Fallible<Weight> {
        let nodes = self.graph.len();
        self.meter.step(nodes / 64, span)?;
        self.meter.take(nodes * MARKS, span)
    }

    /// A path of `long` relations to come, at its first node.
    fn path(&mut self, first: NodeId, long: usize, span: Span) -> Fallible<Path> {
        self.meter.step(1 + long / 64, span)?;
        let weight = self.meter.take(path_weight(long), span)?;
        let mut nodes = Vec::with_capacity(long + 1);
        nodes.push(first);
        Ok(Path {
            nodes,
            relations: Vec::with_capacity(long),
            _weight: weight,
        })
    }

    fn meets(&mut self, each: &[Each], value: &Value, row: &mut [Value]) -> Fallible<bool> {
        for each in each {
            row[each.slot] = value.clone();
            if self.truth(&each.check, row)? != Some(each.wants) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a way may go along `id`.
    fn follows(&mut self, way: &Way, id: RelId, row: &mut [Value]) -> Fallible<bool> {
        self.meter.step(1, way.length)?;
        if !passes(&way.sorts, self.graph.sort(id)) {
            return Ok(false);
        }
        self.meets(&way.each, &Value::Relation(id), row)
    }

    /// Every way from `start` the walk takes, no relation in it twice; the
    /// relations gone stand last in `used`. Answers whether more is wanted,
    /// and whether a way was left that could have gone on.
    fn walk(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        walk: &Walk<'_>,
        start: NodeId,
        row: &mut [Value],
        gone: &mut Gone<'_, 'a>,
    ) -> Fallible<(bool, bool)> {
        let (way, base) = (walk.way, hunt.used.len());
        let mut left = false;
        if walk.min == 0 && !gone(self, hunt, row, start)? {
            return Ok((false, left));
        }
        if walk.most == 0 {
            return Ok((true, left));
        }
        // Where the walk stands: each node on it with the relations tried.
        let mut stack = vec![(start, 0usize)];
        let mut weight = Weight::default();
        while let Some((node, at)) = stack.last_mut() {
            let Some((id, end)) = self.graph.next_at(*node, way.dir, at) else {
                stack.pop();
                if !stack.is_empty() {
                    hunt.used.pop();
                }
                continue;
            };
            if hunt.used.contains(&id) || !self.follows(way, id, row)? {
                continue;
            }
            let hops = u32::try_from(hunt.used.len() - base + 1).unwrap_or(FAR);
            if let Some(near) = walk.near.map(|near| near[end.0 as usize]) {
                if near.saturating_add(hops) > walk.most {
                    left |= near != FAR;
                    continue;
                }
            }
            hunt.used.push(id);
            if hops >= walk.min && !gone(self, hunt, row, end)? {
                hunt.used.truncate(base);
                return Ok((false, left));
            }
            if hops < walk.most {
                if hops % 1024 == 0 {
                    self.meter.more(&mut weight, 2048 * MARKS, way.length)?;
                }
                stack.push((end, 0));
                continue;
            }
            // Past the length a query gives itself there is nothing to miss.
            let asked = way.max.is_none() || !walk.stops;
            if asked && !left && self.goes_on(hunt, way, end, row)? {
                left = true;
                if walk.stops {
                    return Err(self.too_far(way));
                }
            }
            hunt.used.pop();
        }
        Ok((true, left))
    }

    /// Whether a way at `end` could take one more relation.
    fn goes_on(
        &mut self,
        hunt: &Hunt<'_, '_, '_>,
        way: &Way,
        end: NodeId,
        row: &mut [Value],
    ) -> Fallible<bool> {
        let mut at = 0;
        while let Some((id, _)) = self.graph.next_at(end, way.dir, &mut at) {
            if !hunt.used.contains(&id) && self.follows(way, id, row)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn too_far(&self, way: &Way) -> Box<Problem> {
        let hops = self.meter.budget.hops;
        Problem::limit(
            way.length,
            format!(
                "This goes on past {hops} relations: say how far, as in `*1..5`, or ask only what it reaches with `RETURN DISTINCT`."
            ),
        )
    }

    /// Every node there is a way to, each once, the nearest first.
    fn reach(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
        way: &Way,
    ) -> Fallible<bool> {
        let (Some(from), Ok(goal)) = (node_at(row, way.from), goal(row, way.to_known, way.to))
        else {
            return Ok(true);
        };
        let most = way.max.unwrap_or(ANY);
        let graph = self.graph;
        if way.min == 0
            && self.arrives(way, goal, from, row)
            && !self.go_on(hunt, k, row, unsure)?
        {
            return Ok(false);
        }
        let _weight = self.marks(hunt.span)?;
        let mut home = way.min > 0 && way.dir != Dir::Both;
        let mut away = vec![FAR; graph.len()];
        away[from.0 as usize] = 0;
        let mut queue = vec![from];
        let mut next = 0;
        while let Some(node) = queue.get(next).copied() {
            next += 1;
            let hops = away[node.0 as usize].saturating_add(1);
            if hops > most {
                break;
            }
            let mut at = 0;
            while let Some((id, end)) = graph.next_at(node, way.dir, &mut at) {
                let first = away[end.0 as usize] == FAR;
                if !(first || (home && end == from)) || !self.follows(way, id, row)? {
                    continue;
                }
                if first {
                    away[end.0 as usize] = hops;
                    queue.push(end);
                } else {
                    home = false;
                }
                if !self.arrives(way, goal, end, row) {
                    continue;
                }
                if !self.go_on(hunt, k, row, unsure)? {
                    return Ok(false);
                }
                if goal.is_some() {
                    return Ok(true);
                }
            }
        }
        // A way back to its own start counts only when it takes no relation
        // twice, which in both directions the search above cannot tell.
        if way.min > 0
            && way.dir == Dir::Both
            && goal.is_none_or(|goal| goal == from)
            && passes(&way.to_kinds, graph.kind(from))
            && self.round_trip(way, from, row)? <= most
            && self.arrives(way, goal, from, row)
        {
            return self.go_on(hunt, k, row, unsure);
        }
        Ok(true)
    }

    /// The length of the shortest round trip from `from` that takes no
    /// relation twice, in either direction: two branches of a breadth-first
    /// search that touch close one.
    fn round_trip(&mut self, way: &Way, from: NodeId, row: &mut [Value]) -> Fallible<u32> {
        let graph = self.graph;
        let _weight = self.marks(way.length)?;
        let mut away = vec![0u32; graph.len()];
        let mut branch = vec![FAR; graph.len()];
        let mut queue = Vec::new();
        let mut best = FAR;
        let mut at = 0;
        while let Some((id, end)) = graph.next_at(from, way.dir, &mut at) {
            if !self.follows(way, id, row)? {
                continue;
            }
            if end == from {
                return Ok(1);
            }
            let there = end.0 as usize;
            if branch[there] != FAR {
                best = 2;
                continue;
            }
            branch[there] = id.0;
            away[there] = 1;
            queue.push(end);
        }
        let mut next = 0;
        while let Some(node) = queue.get(next).copied() {
            next += 1;
            let here = node.0 as usize;
            if best != FAR && away[here] * 2 >= best {
                break;
            }
            let mut at = 0;
            while let Some((id, end)) = graph.next_at(node, way.dir, &mut at) {
                if end == from || end == node || !self.follows(way, id, row)? {
                    continue;
                }
                let there = end.0 as usize;
                if branch[there] == FAR {
                    branch[there] = branch[here];
                    away[there] = away[here] + 1;
                    queue.push(end);
                } else if branch[there] != branch[here] {
                    best = best.min(away[here] + away[there] + 1);
                }
            }
        }
        Ok(best)
    }

    fn shortest(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
    ) -> Fallible<bool> {
        let steps = hunt.steps;
        let Act::Shortest {
            way,
            all,
            nodes,
            judged,
            id,
            ..
        } = &steps[k].act
        else {
            return Ok(true);
        };
        let (Some(from), Some(to)) = (node_at(row, way.from), node_at(row, way.to)) else {
            return Ok(true);
        };
        for end in [from, to] {
            if !self.meets(nodes, &Value::Node(end), row)? {
                return Ok(true);
            }
        }
        if from == to {
            // The shortest way from a node to itself is to stay.
            return if way.min == 0 {
                Ok(self.gone(hunt, k, row, unsure, (from, to), &[])?.1)
            } else {
                Ok(true)
            };
        }
        if !judged.is_empty() || way.min > 1 {
            return self.by_length(hunt, k, row, unsure, (from, to));
        }
        // A search whose conditions read nothing of the row goes on for the
        // next end from where it was left.
        let keeps = way.each.is_empty() && nodes.is_empty();
        let before = self.reached.remove(id);
        let mut reached = match before.filter(|r| keeps && r.from == from) {
            Some(reached) => reached,
            None => {
                let weight = self.marks(hunt.span)?;
                Reached::new(from, self.graph.len(), weight)
            }
        };
        self.widen(&mut reached, way, nodes, Some(to), row)?;
        let more = if reached.away(to) > way.max.unwrap_or(ANY) {
            true
        } else if *all {
            self.all_shortest(hunt, k, row, unsure, (from, to), &reached)?
        } else {
            let trail = reached.trail(to);
            self.gone(hunt, k, row, unsure, (from, to), &trail)?.1
        };
        self.reached.insert(*id, reached);
        Ok(more)
    }

    /// Go on with a breadth-first search until `to` is reached, or to its
    /// end.
    fn widen(
        &mut self,
        reached: &mut Reached,
        way: &Way,
        nodes: &[Each],
        to: Option<NodeId>,
        row: &mut [Value],
    ) -> Fallible<()> {
        while to.is_none_or(|to| reached.away(to) == FAR) {
            let Some(node) = reached.queue.get(reached.next).copied() else {
                break;
            };
            let hops = reached.away(node) + 1;
            if hops > way.max.unwrap_or(ANY) {
                break;
            }
            reached.next += 1;
            let mut at = 0;
            while let Some((id, end)) = self.graph.next_at(node, way.dir, &mut at) {
                if reached.away(end) != FAR
                    || !self.follows(way, id, row)?
                    || !self.meets(nodes, &Value::Node(end), row)?
                {
                    continue;
                }
                reached.away[end.0 as usize] = hops;
                reached.by[end.0 as usize] = Some((id, node));
                reached.queue.push(end);
            }
        }
        Ok(())
    }

    /// A whole way from one end to the other: put it in its place, judge it
    /// and go on. Answers whether it was right, and whether more is wanted.
    fn gone(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
        (from, to): (NodeId, NodeId),
        trail: &[RelId],
    ) -> Fallible<(bool, bool)> {
        let steps = hunt.steps;
        let Act::Shortest {
            way, path, judged, ..
        } = &steps[k].act
        else {
            return Ok((false, true));
        };
        let first = if way.backward { to } else { from };
        let mut whole = self.path(first, trail.len(), hunt.span)?;
        for i in 0..trail.len() {
            let id = trail[if way.backward { trail.len() - 1 - i } else { i }];
            self.graph.append(&mut whole, id);
        }
        if way.wanted {
            let gone = whole.relations.iter().map(|id| Value::Relation(*id));
            row[way.relations] = self.gathered(trail.len(), hunt.span, gone)?;
        }
        row[*path] = Value::Path(Arc::new(whole));
        for check in judged {
            if self.truth(check, row)? != Some(true) {
                return Ok((false, true));
            }
        }
        Ok((true, self.go_on(hunt, k, row, unsure)?))
    }

    /// Every way as short as the shortest, from the end back to the start.
    fn all_shortest(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
        (from, to): (NodeId, NodeId),
        reached: &Reached,
    ) -> Fallible<bool> {
        let steps = hunt.steps;
        let Act::Shortest { way, .. } = &steps[k].act else {
            return Ok(true);
        };
        let back = match way.dir {
            Dir::Out => Dir::In,
            Dir::In => Dir::Out,
            Dir::Both => Dir::Both,
        };
        let mut stack = vec![(to, 0usize)];
        let mut trail: Vec<RelId> = Vec::new();
        while let Some((node, at)) = stack.last_mut() {
            let node = *node;
            let Some((id, before)) = self.graph.next_at(node, back, at) else {
                stack.pop();
                trail.pop();
                continue;
            };
            if reached.away(before) == FAR
                || reached.away(before) + 1 != reached.away(node)
                || !self.follows(way, id, row)?
            {
                continue;
            }
            trail.push(id);
            if before != from {
                stack.push((before, 0));
                continue;
            }
            let forward: Vec<RelId> = trail.iter().rev().copied().collect();
            let (_, more) = self.gone(hunt, k, row, unsure, (from, to), &forward)?;
            if !more {
                return Ok(false);
            }
            trail.pop();
        }
        Ok(true)
    }

    /// The shortest ways that meet a condition only a whole way can: ways
    /// are tried by their length, the first length with one ends it.
    fn by_length(
        &mut self,
        hunt: &mut Hunt<'_, '_, '_>,
        k: usize,
        row: &mut [Value],
        unsure: bool,
        (from, to): (NodeId, NodeId),
    ) -> Fallible<bool> {
        let steps = hunt.steps;
        let Act::Shortest {
            way, all, nodes, ..
        } = &steps[k].act
        else {
            return Ok(true);
        };
        // From the goal back, so a way that cannot arrive is never gone.
        let mut back = way.clone();
        back.max = None;
        back.dir = match way.dir {
            Dir::Out => Dir::In,
            Dir::In => Dir::Out,
            Dir::Both => Dir::Both,
        };
        let weight = self.marks(hunt.span)?;
        let mut near = Reached::new(to, self.graph.len(), weight);
        self.widen(&mut near, &back, nodes, None, row)?;
        if near.away(from) == FAR {
            return Ok(true);
        }
        let most = way.max.unwrap_or(self.meter.budget.hops);
        let first = near.away(from).max(way.min);
        let mut left = first > most;
        for hops in first..=most {
            let base = hunt.used.len();
            let walk = Walk {
                way,
                min: hops,
                most: hops,
                near: Some(&near.away),
                stops: false,
            };
            let (mut found, mut more) = (false, true);
            let (_, open) = self.walk(hunt, &walk, from, row, &mut |run, hunt, row, end| {
                if end != to {
                    return Ok(true);
                }
                let trail = hunt.used[base..].to_vec();
                let (right, wants) = run.gone(hunt, k, row, unsure, (from, to), &trail)?;
                found |= right;
                more = wants;
                Ok(!right || (wants && *all))
            })?;
            if found {
                return Ok(more);
            }
            left = open;
            // No way goes on: none is as long as the next length.
            if !open {
                break;
            }
        }
        if left && way.max.is_none() {
            return Err(Problem::limit(
                way.length,
                format!("No way of up to {most} relations meets the condition: say how far to look, as in `*..20`."),
            ));
        }
        Ok(true)
    }
}
