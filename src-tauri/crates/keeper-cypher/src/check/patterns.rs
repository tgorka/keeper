//! `MATCH`: what a pattern looks for, its names found and its conditions
//! apart from one another.

use std::collections::HashSet;
use std::sync::Arc;

use super::{Checker, NoSums, Type, Var};
use crate::ast::{Cmp, Dir, Expr, Kind, Name, NodePattern, Pattern, RelPattern, Shortest};
use crate::order::{arrange, Condition, Node, Relation, Route, Search, Trail};
use crate::plan::{Each, Ex, Op, Slot, E};
use crate::problem::{Fallible, Problem, Span};

impl Checker<'_, '_> {
    pub(super) fn matching(
        &mut self,
        optional: bool,
        patterns: &[Pattern],
        filter: Option<&Expr>,
        span: Span,
    ) -> Fallible<Op> {
        self.sums = Err(NoSums::Clause);
        let before: HashSet<Slot> = self.vars.iter().map(|v| v.slot).collect();
        let mut search = Search::default();
        let mut nodes: Vec<(Slot, &NodePattern)> = Vec::new();
        let mut relations: Vec<(usize, &RelPattern)> = Vec::new();
        let mut counted = 0;
        for pattern in patterns {
            let first = self.node(&pattern.first, &before, &mut search)?;
            nodes.push((search.nodes[first].slot, &pattern.first));
            let mut from = first;
            let mut links = Vec::new();
            let shortest = pattern.shortest.filter(|_| pattern.rest.len() == 1);
            for (relation, node) in &pattern.rest {
                let to = self.node(node, &before, &mut search)?;
                nodes.push((search.nodes[to].slot, node));
                let at = self.relation(relation, (from, to), shortest, &before, &mut search)?;
                relations.push((at, relation));
                links.push(at);
                from = to;
            }
            // More than may be is said before any of it is put in order: each
            // node or relation is a part at least.
            let parts = search.nodes.len().max(search.relations.len()) + search.trails.len();
            self.part(parts - counted, span)?;
            counted = parts;
            let path = match &pattern.name {
                Some(name) => Some(self.declare(name, Type::Path)?),
                None if shortest.is_some() => Some(self.slot()),
                None => None,
            };
            if let Some(slot) = path {
                match links.first().map(|at| &mut search.relations[*at].route) {
                    Some(Route::Shortest { path, .. }) => *path = slot,
                    _ => search.trails.push(Trail { slot, first, links }),
                }
            }
        }
        // Every name stands: now what is said of them.
        for (slot, node) in nodes {
            for (key, value) in &node.props {
                let is = self.has(slot, &Type::Node, key, value)?;
                search.conditions.push(Condition::new(is));
            }
            if let Some(filter) = &node.filter {
                self.conjuncts(filter, &mut search)?;
            }
        }
        for (at, relation) in relations {
            let slot = search.relations[at].slot;
            if matches!(search.relations[at].route, Route::One { .. }) {
                for (key, value) in &relation.props {
                    let is = self.has(slot, &Type::Relation, key, value)?;
                    search.conditions.push(Condition::new(is));
                }
                if let Some(filter) = &relation.filter {
                    self.conjuncts(filter, &mut search)?;
                }
                continue;
            }
            // Along a way each relation meets the condition by itself.
            for (key, value) in &relation.props {
                let slot = self.slot();
                let check = self.has(slot, &Type::Relation, key, value)?;
                search.relations[at].each.push(Each {
                    slot,
                    check,
                    wants: true,
                });
            }
            if let Some(filter) = &relation.filter {
                let slot = self.slot();
                let name = relation.name.as_ref().map_or("", |n| n.text.as_str());
                self.vars.push(Var {
                    name: name.to_owned(),
                    slot,
                    ty: Type::Relation,
                });
                let check = self.condition(filter)?;
                self.vars.pop();
                search.relations[at].each.push(Each {
                    slot,
                    check,
                    wants: true,
                });
            }
        }
        if let Some(filter) = filter {
            self.conjuncts(filter, &mut search)?;
        }
        let empties = search.fresh();
        let all = search
            .conditions
            .iter()
            .map(|c| Arc::clone(&c.ex))
            .collect();
        let used = (&mut *self.lookups, &mut *self.meter);
        let steps = arrange(self.graph, search, &mut self.searches, used, span)?;
        let steps = steps.ok_or_else(|| {
            Problem::mistake(
                span,
                "The conditions inside these relations wait for each other: put them after `WHERE`.",
            )
        })?;
        self.part(steps.len().saturating_sub(counted), span)?;
        Ok(Op::Match {
            steps,
            all,
            optional,
            empties,
            span,
        })
    }

    fn conjuncts(&mut self, filter: &Expr, search: &mut Search) -> Fallible<()> {
        if let Kind::And(all) = &filter.kind {
            for part in all {
                self.conjuncts(part, search)?;
            }
            return Ok(());
        }
        let ex = self.condition(filter)?;
        search.conditions.push(Condition::new(ex));
        Ok(())
    }

    /// `{key: value}` as a condition on the thing in `slot`.
    fn has(&mut self, slot: Slot, ty: &Type, key: &Name, value: &Expr) -> Fallible<Ex> {
        let prop = self.key(ty, key)?;
        let of_prop = self.kept_in(ty, &prop);
        let (mut right, of_value) = self.expr(value)?;
        let of = Ex::new(E::Slot(slot), key.span);
        let mut left = Ex::new(E::Prop(Box::new(of), prop), key.span);
        self.same_names((&mut left, &of_prop), (&mut right, &of_value))?;
        let span = key.span.to(right.span);
        Ok(Ex::new(
            E::Compare(Box::new(left), vec![(Cmp::Eq, right)]),
            span,
        ))
    }

    fn node(
        &mut self,
        node: &NodePattern,
        before: &HashSet<Slot>,
        search: &mut Search,
    ) -> Fallible<usize> {
        let kinds = match &node.label {
            Some(label) => Some(self.mask(label, false)?),
            None => None,
        };
        let slot = match &node.name {
            Some(name) if !name.text.is_empty() => match self.known(&name.text).cloned() {
                Some(var) if matches!(var.ty, Type::Node | Type::Any) => {
                    self.touched.push(var.slot);
                    var.slot
                }
                Some(var) => {
                    return Err(self.renamed(
                        name,
                        Problem::mistake(
                            name.span,
                            format!("`{}` is {}, not a node.", name.text, var.ty.words()),
                        ),
                    ))
                }
                None if self.asks_only => self.variable(&name.text, name.span)?.0,
                None => self.push(&name.text, Type::Node),
            },
            _ => self.slot(),
        };
        if let Some(at) = search.nodes.iter().position(|n| n.slot == slot) {
            let node = &mut search.nodes[at];
            node.kinds = match (node.kinds.take(), kinds) {
                (Some(a), Some(b)) => Some(a.iter().zip(b.iter()).map(|(a, b)| *a && *b).collect()),
                (a, b) => a.or(b),
            };
            return Ok(at);
        }
        search.nodes.push(Node {
            slot,
            known: before.contains(&slot),
            kinds,
        });
        Ok(search.nodes.len() - 1)
    }

    fn relation(
        &mut self,
        relation: &RelPattern,
        ends: (usize, usize),
        shortest: Option<Shortest>,
        before: &HashSet<Slot>,
        search: &mut Search,
    ) -> Fallible<usize> {
        let sorts = match &relation.types {
            Some(types) => Some(self.mask(types, true)?),
            None => None,
        };
        let far = relation.length.is_some() || shortest.is_some();
        let ty = if far {
            Type::list(Type::Relation)
        } else {
            Type::Relation
        };
        let slot = match relation.name.as_ref().filter(|n| !n.text.is_empty()) {
            None => self.slot(),
            Some(name) => match self.known(&name.text).cloned() {
                None if self.asks_only => self.variable(&name.text, name.span)?.0,
                None => self.push(&name.text, ty),
                Some(var) if far => {
                    return Err(self.renamed(
                        name,
                        Problem::mistake(
                            name.span,
                            format!(
                                "`{}` is already {}: choose another name.",
                                name.text,
                                var.ty.words()
                            ),
                        ),
                    ))
                }
                Some(var) if !matches!(var.ty, Type::Relation | Type::Any) => {
                    return Err(self.renamed(
                        name,
                        Problem::mistake(
                            name.span,
                            format!("`{}` is {}, not a relation.", name.text, var.ty.words()),
                        ),
                    ))
                }
                Some(var) if !before.contains(&var.slot) => {
                    return Err(self.renamed(
                        name,
                        Problem::mistake(
                            name.span,
                            format!(
                                "`{}` stands for one relation: choose another name for this one.",
                                name.text
                            ),
                        ),
                    ))
                }
                Some(var) => {
                    self.touched.push(var.slot);
                    var.slot
                }
            },
        };
        let (min, max, length) = match relation.length {
            Some(length) => (length.min, length.max, length.span),
            None => (1, Some(1), relation.span),
        };
        let route = match shortest {
            Some(which) => Route::Shortest {
                all: which == Shortest::All,
                path: usize::MAX,
            },
            None if far => Route::Far,
            None => Route::One {
                known: before.contains(&slot),
            },
        };
        let (from, to, dir) = match relation.dir {
            Dir::In => (ends.1, ends.0, Dir::Out),
            dir => (ends.0, ends.1, dir),
        };
        search.relations.push(Relation {
            slot,
            from,
            to,
            turned: relation.dir == Dir::In,
            dir,
            sorts,
            min,
            max,
            length,
            each: Vec::new(),
            route,
        });
        Ok(search.relations.len() - 1)
    }
}
