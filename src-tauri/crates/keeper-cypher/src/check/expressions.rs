//! Expressions: what each says, what is known of its type, and whether it can
//! stand where it does.

use std::sync::Arc;

use super::{begun_values, capital, Checker, Last, NoSums, Type};
use crate::ast::{Ask, Cmp, Expr, Kind, Name, Op as Sign, Projected, Query};
use crate::functions::{self, Agg, Func};
use crate::graph::{KIND, TYPE};
use crate::names::{closest, fold, Found, Names};
use crate::plan::{Ex, Naming, NoSpan, PropKey, Same, Slot, Sub, Sum, Taken, E};
use crate::problem::{Fallible, Problem, Span};
use crate::time::{Duration, Moment};
use crate::value::{Text, Value};

/// Words of other languages for a function.
const SYNONYMS: [(&str, &str); 16] = [
    ("upper", "toUpper"),
    ("lower", "toLower"),
    ("len", "size"),
    ("substr", "substring"),
    ("ifnull", "coalesce"),
    ("nvl", "coalesce"),
    ("now", "datetime"),
    ("today", "date"),
    ("time", "datetime"),
    ("localdatetime", "datetime"),
    ("str", "toString"),
    ("int", "toInteger"),
    ("average", "avg"),
    ("mean", "avg"),
    ("rels", "relationships"),
    ("list", "collect"),
];

impl Checker<'_, '_> {
    /// The property `name` of a thing of type `ty`.
    pub(super) fn key(&self, ty: &Type, name: &Name) -> Fallible<PropKey> {
        let graph = self.graph;
        let mut key = PropKey {
            name: Text::from(name.text.as_str()),
            node: None,
            relation: None,
        };
        let one = |names: &Names| match names.find(&name.text) {
            Found::One(id) => Some(id),
            _ => None,
        };
        match ty {
            _ if name.text.is_empty() => {}
            Type::Node => key.node = self.named(&graph.node_keys, "property of a node", name)?,
            Type::Relation => {
                key.relation = self.named(&graph.relation_keys, "property of a relation", name)?;
            }
            Type::Any | Type::Map | Type::Text(_) | Type::Time => {
                key.node = one(&graph.node_keys);
                key.relation = one(&graph.relation_keys);
            }
            Type::List(_) => {
                return Err(Problem::mistake(
                    name.span,
                    format!(
                        "This is a list, and `{0}` belongs to each thing in it: write `[x IN … | x.{0}]`.",
                        name.text
                    ),
                ))
            }
            Type::Bool | Type::Number | Type::Path => {
                return Err(Problem::mistake(
                    name.span,
                    format!("{} has no properties.", capital(ty.words())),
                ))
            }
        }
        if let Some(id) = key.node.filter(|_| *ty == Type::Node) {
            key.name = graph.node_keys.get(id);
        }
        Ok(key)
    }

    /// Without aggregates: what one row says.
    pub(super) fn alone<T>(
        &mut self,
        why: NoSums,
        read: impl FnOnce(&mut Self) -> Fallible<T>,
    ) -> Fallible<T> {
        let sums = std::mem::replace(&mut self.sums, Err(why));
        let out = read(self);
        self.sums = sums;
        out
    }

    fn boxed(&mut self, e: &Expr) -> Fallible<Box<Ex>> {
        Ok(Box::new(self.expr(e)?.0))
    }

    fn maybe(&mut self, e: Option<&Expr>) -> Fallible<Option<(Box<Ex>, Type)>> {
        e.map(|e| self.expr(e).map(|(ex, ty)| (Box::new(ex), ty)))
            .transpose()
    }

    pub(super) fn expr(&mut self, e: &Expr) -> Fallible<(Ex, Type)> {
        let span = e.span;
        self.meter.step(1, span)?;
        let (op, ty) = match &e.kind {
            Kind::Missing | Kind::Null => (E::Const(Value::Null), Type::Any),
            Kind::Bool(b) => (E::Const(Value::Bool(*b)), Type::Bool),
            Kind::Int(n) => (E::Const(Value::Int(*n)), Type::Number),
            Kind::Float(n) => (E::Const(Value::Float(*n)), Type::Number),
            Kind::Text(text) => (E::Const(Value::from(text.as_str())), Type::Text(None)),
            Kind::Param(name) => {
                let Some(value) = self.params.get(name) else {
                    if self.typing(span) && self.params.keys().any(|k| k.starts_with(name)) {
                        return Err(self.unfinished());
                    }
                    return Err(Problem::mistake(
                        span,
                        format!("No value was given for `${name}`."),
                    ));
                };
                let ty = match self.given.get(name) {
                    Some(ty) => ty.clone(),
                    None => {
                        self.meter.walk(value.reading(), span)?;
                        let ty = Type::of(value);
                        self.given.insert(name.clone(), ty.clone());
                        ty
                    }
                };
                (E::Const(value.clone()), ty)
            }
            Kind::Var(name) => {
                let (slot, ty) = self.variable(&name.text, name.span)?;
                (E::Slot(slot), ty)
            }
            Kind::List(items) => {
                let mut out = Vec::new();
                let mut of: Option<Type> = None;
                for item in items {
                    let (ex, ty) = self.expr(item)?;
                    out.push(ex);
                    of = Some(of.map_or(ty.clone(), |of| of.or(ty)));
                }
                let constants: Option<Vec<Value>> = out
                    .iter()
                    .map(|e| match &e.op {
                        E::Const(value) => Some(value.clone()),
                        _ => None,
                    })
                    .collect();
                let op = constants.map_or(E::List(out), |all| E::Const(Value::from(all)));
                (op, Type::list(of.unwrap_or(Type::Any)))
            }
            Kind::Map(members) => {
                let mut out: Vec<(Text, Ex)> = Vec::new();
                for (key, value) in members {
                    let value = self.expr(value)?.0;
                    out.push((Text::from(key.text.as_str()), value));
                }
                (E::Map(out), Type::Map)
            }
            Kind::Prop(of, name) => {
                self.half_a_function(of, name, span)?;
                let (of, ty) = self.expr(of)?;
                let key = self.key(&ty, name)?;
                let ty = self.kept_in(&ty, &key);
                (E::Prop(Box::new(of), key), ty)
            }
            Kind::Index(of, at) => {
                let (of, ty) = self.expr(of)?;
                let at = self.boxed(at)?;
                (E::Index(Box::new(of), at), ty.item())
            }
            Kind::Slice(of, from, to) => {
                let (of, ty) = self.expr(of)?;
                let from = self.maybe(from.as_deref())?.map(|(e, _)| e);
                let to = self.maybe(to.as_deref())?.map(|(e, _)| e);
                (E::Slice(Box::new(of), from, to), ty)
            }
            Kind::Is(of, label) => {
                let (of, ty) = self.expr(of)?;
                match ty {
                    Type::Node | Type::Any => (
                        E::IsKind(Box::new(of), self.mask(label, false)?),
                        Type::Bool,
                    ),
                    Type::Relation => {
                        (E::IsSort(Box::new(of), self.mask(label, true)?), Type::Bool)
                    }
                    _ => {
                        return Err(self.open(
                            of.span,
                            Problem::mistake(
                                of.span,
                                format!("Only a node has a kind, and this is {}.", ty.words()),
                            ),
                        ))
                    }
                }
            }
            Kind::Not(of) => (E::Not(Box::new(self.condition(of)?)), Type::Bool),
            Kind::Neg(of) => {
                let (of, ty) = self.expr(of)?;
                (E::Neg(Box::new(of)), ty)
            }
            Kind::And(all) => (E::And(self.conditions(all)?), Type::Bool),
            Kind::Or(all) => (E::Or(self.conditions(all)?), Type::Bool),
            Kind::Xor(all) => (E::Xor(self.conditions(all)?), Type::Bool),
            Kind::Compare(first, rest) => {
                let (mut first, mut of_left) = self.expr(first)?;
                let mut out: Vec<(Cmp, Ex)> = Vec::new();
                for (cmp, right) in rest {
                    let (mut right, of_right) = self.expr(right)?;
                    let left = out.last_mut().map_or(&mut first, |(_, e)| e);
                    self.same_names((left, &of_left), (&mut right, &of_right))?;
                    out.push((*cmp, right));
                    of_left = of_right;
                }
                (E::Compare(Box::new(first), out), Type::Bool)
            }
            Kind::TextOp(op, a, b) => {
                let (a, b) = (self.boxed(a)?, self.boxed(b)?);
                (E::TextOp(*op, a, b), Type::Bool)
            }
            Kind::In(a, b) => {
                let (mut a, of_a) = self.expr(a)?;
                let (mut b, ty) = self.expr(b)?;
                if !matches!(ty, Type::List(_) | Type::Any) {
                    return Err(self.open(
                        b.span,
                        Problem::mistake(
                            b.span,
                            format!("`IN` looks in a list, and this is {}.", ty.words()),
                        ),
                    ));
                }
                self.same_names((&mut a, &of_a), (&mut b, &ty))?;
                (E::In(Box::new(a), Box::new(b)), Type::Bool)
            }
            Kind::IsNull(of, not) => (E::IsNull(self.boxed(of)?, *not), Type::Bool),
            Kind::Arith(first, rest) => {
                let (first, mut ty) = self.expr(first)?;
                let mut out = Vec::new();
                for (sign, right) in rest {
                    let (right, other) = self.expr(right)?;
                    ty = sum_type(*sign, &ty, &other);
                    out.push((*sign, right));
                }
                (E::Arith(Box::new(first), out), ty)
            }
            Kind::CountStar => (self.sum(Agg::Count, None, false, None, span)?, Type::Number),
            Kind::Call {
                name,
                distinct,
                args,
            } => self.function(name, *distinct, args, span)?,
            Kind::Pattern(query) => self.inside(Ask::Exists, query, true, span)?,
            Kind::Sub(ask, query) => self.inside(*ask, query, false, span)?,
            Kind::Case { of, arms, other } => self.case(of.as_deref(), arms, other.as_deref())?,
            Kind::ListOf { .. } | Kind::Quant { .. } | Kind::Reduce { .. } => self.each(&e.kind)?,
            Kind::Projected { of, items } => self.projected(of, items)?,
        };
        Ok((Ex::new(op, span), ty))
    }

    fn case(
        &mut self,
        of: Option<&Expr>,
        arms: &[(Expr, Expr)],
        other: Option<&Expr>,
    ) -> Fallible<(E, Type)> {
        let mut of = self.maybe(of)?;
        let mut out = Vec::new();
        let mut ty: Option<Type> = None;
        for (when, then) in arms {
            let when = match &mut of {
                Some((of, of_ty)) => {
                    let (mut when, ty) = self.expr(when)?;
                    self.same_names((of, of_ty), (&mut when, &ty))?;
                    when
                }
                None => self.condition(when)?,
            };
            let (then, this) = self.expr(then)?;
            ty = Some(ty.map_or(this.clone(), |ty| ty.or(this)));
            out.push((when, then));
        }
        let other = self.maybe(other)?;
        let ty = ty.unwrap_or(Type::Any);
        let ty = other.as_ref().map_or(ty.clone(), |(_, o)| ty.or(o.clone()));
        Ok((
            E::Case {
                of: of.map(|(of, _)| of),
                arms: out,
                other: other.map(|(e, _)| e),
            },
            ty,
        ))
    }

    /// What goes through a list a thing at a time, each under a name of its
    /// own.
    fn each(&mut self, kind: &Kind) -> Fallible<(E, Type)> {
        Ok(match kind {
            Kind::ListOf {
                name,
                list,
                filter,
                map,
            } => {
                let (list, ty) = self.expr(list)?;
                let vars = self.vars.len();
                let slot = self.push(&name.text, ty.item());
                let (filter, map) = self.alone(NoSums::Each, |c| {
                    let filter = filter.as_ref().map(|f| c.condition(f)).transpose()?;
                    Ok((filter, c.maybe(map.as_deref())?))
                })?;
                self.vars.truncate(vars);
                let (map, of) = match map {
                    Some((map, of)) => (Some(map), of),
                    None => (None, ty.item()),
                };
                (
                    E::ListOf {
                        slot,
                        list: Box::new(list),
                        filter: filter.map(Box::new),
                        map,
                    },
                    Type::list(of),
                )
            }
            Kind::Quant {
                quant,
                name,
                list,
                filter,
            } => {
                let (list, ty) = self.expr(list)?;
                let vars = self.vars.len();
                let slot = self.push(&name.text, ty.item());
                let filter = self.alone(NoSums::Each, |c| c.condition(filter))?;
                self.vars.truncate(vars);
                (
                    E::Quant {
                        quant: *quant,
                        slot,
                        list: Box::new(list),
                        filter: Box::new(filter),
                    },
                    Type::Bool,
                )
            }
            Kind::Reduce {
                sum,
                init,
                name,
                list,
                step,
            } => {
                let (init, _) = self.expr(init)?;
                let (list, ty) = self.expr(list)?;
                let vars = self.vars.len();
                let total = self.push(&sum.text, Type::Any);
                let slot = self.push(&name.text, ty.item());
                let step = self.alone(NoSums::Each, |c| c.boxed(step))?;
                self.vars.truncate(vars);
                (
                    E::Reduce {
                        sum: total,
                        init: Box::new(init),
                        slot,
                        list: Box::new(list),
                        step,
                    },
                    Type::Any,
                )
            }
            _ => (E::Const(Value::Null), Type::Any),
        })
    }

    /// `n {.title, folder: f.title}`.
    fn projected(&mut self, of: &Name, items: &[Projected]) -> Fallible<(E, Type)> {
        let (slot, ty) = self.variable(&of.text, of.span)?;
        if !matches!(ty, Type::Node | Type::Relation | Type::Map | Type::Any) {
            return Err(self.open(
                of.span,
                Problem::mistake(
                    of.span,
                    format!(
                        "`{}` is {}, which has no properties to take.",
                        of.text,
                        ty.words()
                    ),
                ),
            ));
        }
        let mut taken = Vec::new();
        for item in items {
            taken.push(match item {
                Projected::All => Taken::All,
                Projected::Key(name) => {
                    let mut key = self.key(&ty, name)?;
                    // The map's key is the word the query uses.
                    key.name = Text::from(name.text.as_str());
                    Taken::Key(key)
                }
                Projected::Value(name, value) => {
                    Taken::Value(Text::from(name.text.as_str()), self.expr(value)?.0)
                }
            });
        }
        Ok((
            E::Projected(Box::new(Ex::new(E::Slot(slot), of.span)), taken),
            Type::Map,
        ))
    }

    /// `duration.be` at the end of the text may still become
    /// `duration.between(…)`.
    fn half_a_function(&self, of: &Expr, name: &Name, span: Span) -> Fallible<()> {
        let Kind::Var(first) = &of.kind else {
            return Ok(());
        };
        if !self.ends(span) || self.known(&first.text).is_some() {
            return Ok(());
        }
        let typed = fold(&format!("{}.{}", first.text, name.text));
        if functions::functions().any(|f| fold(f.name).starts_with(&typed)) {
            return Err(self.unfinished());
        }
        Ok(())
    }

    fn conditions(&mut self, all: &[Expr]) -> Fallible<Vec<Ex>> {
        all.iter().map(|e| self.condition(e)).collect()
    }

    /// A query inside an expression, run for each row.
    fn inside(
        &mut self,
        ask: Ask,
        query: &Query,
        asks_only: bool,
        span: Span,
    ) -> Fallible<(E, Type)> {
        let mark = self.width;
        let seen = self.touched.len();
        self.meter.step(self.vars.len() / 4, span)?;
        let vars = self.vars.clone();
        let sums = std::mem::replace(&mut self.sums, Err(NoSums::Clause));
        let only = std::mem::replace(&mut self.asks_only, asks_only);
        let whether = std::mem::replace(&mut self.whether, ask == Ask::Exists);
        let (plan, types) = self.query(query, false)?;
        self.asks_only = only;
        self.whether = whether;
        self.sums = sums;
        self.vars = vars;
        let mut reads: Vec<Slot> = self.touched[seen..]
            .iter()
            .copied()
            .filter(|slot| *slot < mark)
            .collect();
        reads.sort_unstable();
        reads.dedup();
        let ty = match ask {
            Ask::Exists => Type::Bool,
            Ask::Count => Type::Number,
            Ask::Collect => {
                let [ty] = types.as_slice() else {
                    if self.last == Last::Missing {
                        return Err(self.unfinished());
                    }
                    return Err(Problem::mistake(
                        span,
                        "`COLLECT { … }` returns one column.",
                    ));
                };
                Type::list(ty.clone())
            }
        };
        Ok((E::Sub(Same(Arc::new(Sub { ask, plan, reads }))), ty))
    }

    fn sum(
        &mut self,
        agg: Agg,
        value: Option<Ex>,
        distinct: bool,
        share: Option<Ex>,
        span: Span,
    ) -> Fallible<E> {
        let sum = Sum {
            agg,
            distinct,
            value,
            share,
            span: NoSpan(span),
        };
        match &mut self.sums {
            Ok(sums) => {
                let at = sums.iter().position(|s| *s == sum).unwrap_or_else(|| {
                    sums.push(sum);
                    sums.len() - 1
                });
                Ok(E::Agg(at))
            }
            Err(why) => Err(Problem::mistake(
                span,
                match why {
                    NoSums::Clause => {
                        "This looks at a whole group, so it stands in `RETURN` or `WITH`: write `WITH …, count(*) AS many WHERE many > 1`."
                    }
                    NoSums::Order => "`ORDER BY` can count only what `RETURN` or `WITH` groups: count it there first.",
                    NoSums::Inside => "This looks at a whole group and cannot stand inside another such function.",
                    NoSums::Each => "This looks at a whole group, not at the things of one list.",
                },
            )),
        }
    }

    fn function(
        &mut self,
        name: &Name,
        distinct: bool,
        args: &[Expr],
        span: Span,
    ) -> Fallible<(E, Type)> {
        let word = &name.text;
        let Some(entry) = functions::find(word) else {
            let synonym = SYNONYMS
                .iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(word))
                .map(|(_, name)| *name);
            let near =
                synonym.or_else(|| closest(word, functions::TABLE.iter().map(|f| f.word.name)));
            return Err(match near {
                Some(near) => Problem::mistake(
                    name.span,
                    format!("No function is called `{word}`; did you mean `{near}`?"),
                )
                .instead(near),
                None => Problem::mistake(name.span, format!("No function is called `{word}`.")),
            });
        };
        let args = begun_values(args, entry.most);
        if args.len() < entry.least || args.len() > entry.most {
            let problem = Problem::mistake(
                span,
                format!(
                    "`{}` is called as `{}`.",
                    entry.word.name, entry.word.signature
                ),
            );
            let may_go_on = self.last == Last::Missing && args.len() < entry.least;
            return Err(if may_go_on {
                self.open(span, problem)
            } else {
                problem
            });
        }
        if let (
            Func::Size | Func::Exists,
            [Expr {
                kind: Kind::Pattern(query),
                ..
            }],
        ) = (entry.func, args)
        {
            let ask = if entry.func == Func::Size {
                Ask::Count
            } else {
                Ask::Exists
            };
            return self.inside(ask, query, true, span);
        }
        if let Func::Aggregate(agg) = entry.func {
            let mut values = self.alone(NoSums::Inside, |c| {
                args.iter().map(|e| c.expr(e)).collect::<Fallible<Vec<_>>>()
            })?;
            let share = (values.len() > 1).then(|| values.remove(1).0);
            let value = values.pop();
            let of = value.as_ref().map_or(Type::Any, |(_, ty)| ty.clone());
            let ty = match agg {
                Agg::Collect => Type::list(of),
                Agg::Min | Agg::Max => of,
                Agg::Sum => Type::Any,
                _ => Type::Number,
            };
            let op = self.sum(agg, value.map(|(e, _)| e), distinct, share, span)?;
            return Ok((op, ty));
        }
        if distinct {
            return Err(Problem::mistake(
                span,
                format!("`DISTINCT` counts groups, and `{word}` looks at one value."),
            ));
        }
        let mut values = Vec::new();
        let mut types = Vec::new();
        for arg in args {
            let (ex, ty) = self.expr(arg)?;
            values.push(ex);
            types.push(ty);
        }
        self.takes(entry.func, word, name.span, args, &types)?;
        dated(entry.func, &values)?;
        let first = types.first().cloned().unwrap_or(Type::Any);
        let ty = match entry.func {
            Func::Labels => Type::list(Type::Text(Some(Naming::Kind))),
            Func::Keys | Func::Split => Type::list(Type::Text(None)),
            Func::Type => Type::Text(Some(Naming::Relation)),
            Func::ToLower
            | Func::ToUpper
            | Func::Trim
            | Func::LTrim
            | Func::RTrim
            | Func::Replace
            | Func::Substring
            | Func::Left
            | Func::Right
            | Func::ToText
            | Func::Id
            | Func::Date
            | Func::DateTime => Type::Text(None),
            Func::Properties => Type::Map,
            Func::StartNode | Func::EndNode => Type::Node,
            Func::Nodes => Type::list(Type::Node),
            Func::Relationships => Type::list(Type::Relation),
            Func::Head | Func::Last => first.item(),
            Func::Tail => first,
            // A name read backwards is none.
            Func::Reverse => match first {
                Type::Text(_) => Type::Text(None),
                list => list,
            },
            Func::Range => Type::list(Type::Number),
            Func::Exists | Func::IsEmpty | Func::ToBoolean => Type::Bool,
            Func::Coalesce => types.into_iter().reduce(Type::or).unwrap_or(Type::Any),
            Func::Duration | Func::Between | Func::InDays => Type::Time,
            _ => Type::Number,
        };
        // `id(n)` is a property like the others, found by the same index.
        if entry.func == Func::Id {
            if let Some(of) = values.pop() {
                let key = self.key(
                    &Type::Any,
                    &Name {
                        text: crate::graph::ID.to_owned(),
                        span,
                    },
                )?;
                return Ok((E::Prop(Box::new(of), key), ty));
            }
        }
        Ok((E::Call(entry.func, values), ty))
    }

    /// Whether a function can work on what is known of its first value.
    fn takes(
        &self,
        func: Func,
        word: &str,
        at: Span,
        args: &[Expr],
        types: &[Type],
    ) -> Fallible<()> {
        let (Some(arg), Some(ty)) = (args.first(), types.first()) else {
            return Ok(());
        };
        let fits = match func {
            Func::Labels => matches!(ty, Type::Node),
            Func::Type | Func::StartNode | Func::EndNode => matches!(ty, Type::Relation),
            Func::Id => matches!(ty, Type::Node | Type::Relation),
            Func::Length | Func::Nodes | Func::Relationships => matches!(ty, Type::Path),
            Func::Properties | Func::Keys => matches!(ty, Type::Node | Type::Relation | Type::Map),
            Func::Head | Func::Last | Func::Tail => matches!(ty, Type::List(_)),
            Func::Size => matches!(ty, Type::List(_) | Type::Text(_)),
            _ => true,
        };
        if fits || *ty == Type::Any {
            return Ok(());
        }
        let other = match (func, ty) {
            (Func::Labels, Type::Relation) => Some("type"),
            (Func::Type, Type::Node) => Some("labels"),
            (Func::Length, Type::List(_) | Type::Text(_)) => Some("size"),
            (Func::Size, Type::Path) => Some("length"),
            _ => None,
        };
        Err(match other {
            Some(other) => self.open(
                arg.span,
                Problem::mistake(
                    at,
                    format!(
                        "For {} the function is `{other}`, not `{word}`.",
                        ty.words()
                    ),
                )
                .instead(other),
            ),
            None => self.open(
                arg.span,
                Problem::mistake(
                    arg.span,
                    format!("`{word}` does not work on {}.", ty.words()),
                ),
            ),
        })
    }

    /// What is known of a value kept as `key` in a thing of type `ty`: only
    /// where a kind and a relation's type are kept too.
    pub(super) fn kept_in(&self, ty: &Type, key: &PropKey) -> Type {
        let is = |names: &Names, id: Option<u32>, field: &str| {
            id.is_some_and(|id| &*names.get(id) == field)
        };
        let graph = self.graph;
        match ty {
            Type::Node if is(&graph.node_keys, key.node, KIND) => Type::Text(Some(Naming::Kind)),
            Type::Relation if is(&graph.relation_keys, key.relation, TYPE) => {
                Type::Text(Some(Naming::Relation))
            }
            _ => Type::Any,
        }
    }

    /// Names a graph uses are compared as a query writes them: beside
    /// `type(r)`, `'links_to'` is `okf:links_to`, and beside `labels(n)`,
    /// `'Folder'` is `Collection`. The value itself knows that it is such a
    /// name, whatever the query has put it in; what the query writes out is
    /// read as one here, once, and a node can then be found by it.
    pub(super) fn same_names(&mut self, a: (&mut Ex, &Type), b: (&mut Ex, &Type)) -> Fallible<()> {
        match (a.1.naming(), b.1.naming()) {
            (Some(naming), None) => self.canonical(naming, b.0),
            (None, Some(naming)) => self.canonical(naming, a.0),
            _ => Ok(()),
        }
    }

    fn canonical(&mut self, naming: Naming, ex: &mut Ex) -> Fallible<()> {
        let E::Const(value) = &mut ex.op else {
            return Ok(());
        };
        let names = self.graph.names(naming);
        let full = |value: &Value| match value {
            Value::Text(text) => Value::Text(names.full(text)),
            _ => value.clone(),
        };
        let list = match &*value {
            Value::List(list) => list,
            _ => {
                *value = full(value);
                return Ok(());
            }
        };
        self.meter.step(self.renamed.len() / 16, ex.span)?;
        let before = (self.renamed.iter()).find(|(of, list, _)| *of == naming && list.is(value));
        let whole = match before {
            Some((_, _, whole)) => whole.clone(),
            None => {
                self.meter.step(list.items().len(), ex.span)?;
                let whole = Value::from(list.items().iter().map(full).collect::<Vec<_>>());
                self.renamed.push((naming, value.clone(), whole.clone()));
                whole
            }
        };
        *value = whole;
        Ok(())
    }
}

/// A date or a length of time written out is read before the query runs: a
/// row's own text may be no date, but this one was meant to be.
fn dated(func: Func, values: &[Ex]) -> Fallible<()> {
    for value in values {
        let E::Const(Value::Text(text)) = &value.op else {
            continue;
        };
        let (right, form) = match func {
            Func::Date | Func::DateTime | Func::Between | Func::InDays => (
                Moment::parse(text).is_some(),
                "a date: write it as in `'2026-12-22'`",
            ),
            Func::Duration => (
                Duration::parse(text).is_some(),
                "a length of time: write it as in `'P30D'`",
            ),
            _ => return Ok(()),
        };
        if !right {
            return Err(Problem::mistake(
                value.span,
                format!("`{text}` is not {form}."),
            ));
        }
    }
    Ok(())
}

/// What a sum of two types is.
fn sum_type(sign: Sign, a: &Type, b: &Type) -> Type {
    match (sign, a, b) {
        (_, Type::Number, Type::Number) => Type::Number,
        (Sign::Add | Sign::Join, Type::List(a), Type::List(b)) => {
            Type::list((**a).clone().or((**b).clone()))
        }
        (Sign::Add | Sign::Join, Type::Text(_), Type::Text(_) | Type::Number)
        | (Sign::Add, Type::Number, Type::Text(_)) => Type::Text(None),
        _ => Type::Any,
    }
}
