//! A query against the graph it asks: every variable is somewhere, every
//! name is a name the graph uses, every group is whole. What passes is a
//! [`Plan`]; what does not is the first mistake with its exact words.

mod expressions;
mod patterns;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::ast::{Call, Clause, Expr, Item, Kind, Label, Name, Projection, Quant, Query};
use crate::budget::Meter;
use crate::functions;
use crate::graph::{Graph, Lookups};
use crate::lexer::name_literal;
use crate::names::{closest, fold, Found, Names};
use crate::plan::{Branch, Ex, Mask, Naming, Op, Plan, Slot, Sum, E};
use crate::problem::{Cause, Fallible, Problem, Span};
use crate::procedures::{Procedure, Procedures, DATABASE};
use crate::value::Value;

/// The most steps and clauses in one query: each runs inside the one before.
const PARTS: usize = 200;
/// The most columns of an answer.
const COLUMNS: usize = 64;

/// How the text of a query ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Last {
    Whole,
    /// With a word that may still become a word of the language.
    Half,
    /// Too early: what is missing is no mistake.
    Missing,
}

/// What is known of a value before the query runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Type {
    Any,
    Bool,
    Number,
    /// A text; whose name it is where it can only be one of the graph's.
    Text(Option<Naming>),
    List(Box<Type>),
    Map,
    Node,
    Relation,
    Path,
    Time,
}

impl Type {
    fn list(of: Type) -> Self {
        Self::List(Box::new(of))
    }

    /// The type of what is one or the other.
    fn or(self, other: Self) -> Self {
        match (self, other) {
            (one, other) if one == other => one,
            (Self::Text(_), Self::Text(_)) => Self::Text(None),
            (Self::List(one), Self::List(other)) => Self::list(one.or(*other)),
            _ => Self::Any,
        }
    }

    /// Whose name this always is, or each thing of the list it is.
    fn naming(&self) -> Option<Naming> {
        match self {
            Self::Text(naming) => *naming,
            Self::List(of) => of.naming(),
            _ => None,
        }
    }

    fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Any,
            Value::Bool(_) => Self::Bool,
            Value::Int(_) | Value::Float(_) => Self::Number,
            Value::Text(_) => Self::Text(None),
            Value::List(list) => Self::list(
                list.items()
                    .iter()
                    .map(Self::of)
                    .reduce(Self::or)
                    .unwrap_or(Self::Any),
            ),
            Value::Map(_) => Self::Map,
            Value::Node(_) => Self::Node,
            Value::Relation(_) => Self::Relation,
            Value::Path(_) => Self::Path,
            Value::Duration(_) => Self::Time,
        }
    }

    fn words(&self) -> &'static str {
        match self {
            Self::Any => "a value",
            Self::Bool => "a yes or no",
            Self::Number => "a number",
            Self::Text(_) => "a text",
            Self::List(_) => "a list",
            Self::Map => "a map",
            Self::Node => "a node",
            Self::Relation => "a relation",
            Self::Path => "a path",
            Self::Time => "a length of time",
        }
    }

    fn item(&self) -> Self {
        match self {
            Self::List(of) => (**of).clone(),
            _ => Self::Any,
        }
    }
}

#[derive(Clone, Debug)]
struct Var {
    name: String,
    slot: Slot,
    ty: Type,
}

/// Why an aggregate cannot stand where it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoSums {
    Clause,
    Order,
    Inside,
    Each,
}

/// A checked query and how much room it runs in.
#[derive(Debug)]
pub(crate) struct Checked {
    pub plan: Plan,
    /// Slots in the row.
    pub width: usize,
    /// The clause that says what is answered.
    pub last: Span,
}

struct Checker<'a, 'm> {
    /// What the check uses is the query's own: its steps, its room and its
    /// time.
    meter: &'m mut Meter<'a>,
    lookups: &'m mut Lookups,
    text: &'a str,
    graph: &'a Graph,
    params: &'a BTreeMap<String, Value>,
    /// What is known of each parameter asked for so far, and each list of
    /// texts read as names: both are as long as whoever asks made them, and
    /// a query may name them a thousand times.
    given: BTreeMap<String, Type>,
    renamed: Vec<(Naming, Value, Value)>,
    procedures: &'a dyn Procedures,
    last: Last,
    vars: Vec<Var>,
    width: usize,
    /// Every slot read by name, in order.
    touched: Vec<Slot>,
    sums: Result<Vec<Sum>, NoSums>,
    /// A pattern that only asks brings no new names.
    asks_only: bool,
    parts: usize,
    searches: usize,
    /// Names a `CALL { … }` hides from the query inside.
    hidden: Vec<String>,
    /// The query being checked is asked only whether it has a row.
    whether: bool,
}

/// What a query is checked against.
#[derive(Clone, Copy)]
pub(crate) struct Against<'a> {
    pub graph: &'a Graph,
    pub params: &'a BTreeMap<String, Value>,
    pub procedures: &'a dyn Procedures,
}

/// `query`, written as `text`, against what is there.
pub(crate) fn check<'a>(
    text: &'a str,
    query: &Query,
    against: Against<'a>,
    (meter, lookups): (&mut Meter<'a>, &mut Lookups),
    last: Last,
) -> Fallible<Checked> {
    let Against {
        graph,
        params,
        procedures,
    } = against;
    let mut checker = Checker {
        meter,
        lookups,
        text,
        graph,
        params,
        given: BTreeMap::new(),
        renamed: Vec::new(),
        procedures,
        last,
        vars: Vec::new(),
        width: 0,
        touched: Vec::new(),
        sums: Err(NoSums::Clause),
        asks_only: false,
        parts: 0,
        searches: 0,
        hidden: Vec::new(),
        whether: false,
    };
    let (plan, _) = checker.query(query, true)?;
    let width = checker.width;
    let last = match query.parts.last().and_then(|part| part.last()) {
        Some(Clause::Project(p)) => p.span,
        Some(Clause::Call(call)) => call.span,
        _ => Span::default(),
    };
    Ok(Checked { plan, width, last })
}

impl Checker<'_, '_> {
    // ── slots and names ────────────────────────────────────────────────

    fn slot(&mut self) -> Slot {
        self.width += 1;
        self.width - 1
    }

    fn known(&self, name: &str) -> Option<&Var> {
        self.vars.iter().rev().find(|v| v.name == name)
    }

    fn push(&mut self, name: &str, ty: Type) -> Slot {
        let slot = self.slot();
        self.vars.push(Var {
            name: name.to_owned(),
            slot,
            ty,
        });
        slot
    }

    /// The text ends with the word at `span`, which may still go on.
    fn typing(&self, span: Span) -> bool {
        span.end == self.text.len() && !self.text.ends_with('`')
    }

    /// Nothing but blanks follows `span`.
    fn ends(&self, span: Span) -> bool {
        span.end >= self.text.trim_end().len()
    }

    fn unfinished(&self) -> Box<Problem> {
        Problem::unfinished(self.text.len(), "The query is not finished.")
    }

    /// A mistake that more text can still put right.
    fn open(&self, last: Span, problem: Box<Problem>) -> Box<Problem> {
        let mut problem = problem;
        if self.ends(last) {
            problem.cause = Cause::Unfinished;
        }
        problem
    }

    /// Give `name` to something new.
    fn declare(&mut self, name: &Name, ty: Type) -> Fallible<Slot> {
        if let Some(var) = self.known(&name.text).filter(|_| !name.text.is_empty()) {
            let problem = Problem::mistake(
                name.span,
                format!(
                    "`{}` is already {} here: choose another name.",
                    name.text,
                    var.ty.words()
                ),
            );
            return Err(self.renamed(name, problem));
        }
        Ok(self.push(&name.text, ty))
    }

    /// `problem` with a name something else has: one still being typed may
    /// become another.
    fn renamed(&self, name: &Name, problem: Box<Problem>) -> Box<Problem> {
        if self.typing(name.span) {
            self.open(name.span, problem)
        } else {
            problem
        }
    }

    fn variable(&mut self, name: &str, span: Span) -> Fallible<(Slot, Type)> {
        self.meter.step(self.vars.len() / 64, span)?;
        if let Some(var) = self.known(name) {
            let found = (var.slot, var.ty.clone());
            self.touched.push(found.0);
            return Ok(found);
        }
        let begins = |other: &str| {
            other
                .get(..name.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(name))
        };
        let typed = self.typing(span)
            && (self.last == Last::Half
                || self.vars.iter().any(|v| begins(&v.name))
                || (name.chars().count() > 1 && functions::functions().any(|w| begins(w.name))));
        // `count` with nothing after it still waits for its bracket.
        let called = functions::find(name).is_some() || name.eq_ignore_ascii_case("COLLECT");
        if typed || (called && self.ends(span)) {
            return Err(self.unfinished());
        }
        if self.hidden.iter().any(|h| h == name) {
            return Err(Problem::mistake(
                span,
                format!("The query inside does not see `{name}`: write `CALL ({name}) {{ … }}`."),
            ));
        }
        if let Some(near) = closest(name, self.vars.iter().map(|v| v.name.as_str())) {
            return Err(Problem::mistake(
                span,
                format!("Nothing is called `{name}` here; did you mean `{near}`?"),
            )
            .instead(name_literal(near)));
        }
        if functions::find(name).is_some_and(|f| f.least == 0) {
            return Err(Problem::mistake(
                span,
                format!("`{name}` is a function: write `{name}()`."),
            )
            .instead(format!("{name}()")));
        }
        let known: Vec<String> = self.vars.iter().map(|v| format!("`{}`", v.name)).collect();
        let says = match known.len() {
            0 => String::new(),
            1..=6 => format!(" The query has {} so far.", listed(&known)),
            _ => String::new(),
        };
        Err(Problem::mistake(
            span,
            format!(
                "Nothing is called `{name}` here: a text stands in quotes, as in `'{name}'`.{says}"
            ),
        ))
    }

    /// One of the graph's names, or the mistake in it.
    fn named(&self, names: &Names, what: &str, name: &Name) -> Fallible<Option<u32>> {
        if name.text.is_empty() {
            return Ok(None);
        }
        match names.find(&name.text) {
            Found::One(id) => Ok(Some(id)),
            Found::Many(ids) => {
                let all: Vec<String> = ids
                    .iter()
                    .map(|id| format!("`{}`", names.get(*id)))
                    .collect();
                Err(Problem::mistake(
                    name.span,
                    format!(
                        "`{}` could be {}: write the one you mean in backticks.",
                        name.text,
                        joined(&all, "or")
                    ),
                ))
            }
            Found::None if self.typing(name.span) && names.begins(&name.text) => {
                Err(self.unfinished())
            }
            Found::None => {
                let problem = match names.nearest(&name.text) {
                    Some(near) => Problem::mistake(
                        name.span,
                        format!(
                            "No {what} is called `{}` here; did you mean `{}`?",
                            name.text,
                            near.trim_matches('`')
                        ),
                    )
                    .instead(near),
                    None => self.stranger(what, name),
                };
                Err(problem)
            }
        }
    }

    /// A name nothing is near: what there is instead.
    fn stranger(&self, what: &str, name: &Name) -> Box<Problem> {
        let word = &name.text;
        let short = |names: &Names, here: Vec<(u32, usize)>| {
            let all: Vec<String> = (here.iter().take(6))
                .map(|(id, _)| names.written(*id).trim_matches('`').to_owned())
                .collect();
            all
        };
        let graph = self.graph;
        let (here, other, hint) = match what {
            "kind" => (
                short(&graph.kinds, graph.kinds_here()),
                graph.sorts.find(word),
                format!("`{word}` is a relation, not a kind: write it as `-[:{word}]->`."),
            ),
            "relation" => (
                short(&graph.sorts, graph.sorts_here()),
                graph.kinds.find(word),
                format!("`{word}` is a kind, not a relation: write it as `(:{word})`."),
            ),
            _ => {
                if let Some(way) = graph.inside(word) {
                    return Problem::mistake(
                        name.span,
                        format!("`{word}` stands inside another property: write `{way}`."),
                    )
                    .instead(way);
                }
                return Problem::mistake(name.span, format!("No {what} is called `{word}` here."));
            }
        };
        if other != Found::None {
            return Problem::mistake(name.span, hint);
        }
        let mut message = format!("No {what} is called `{word}` here.");
        if !here.is_empty() {
            message = format!(
                "No {what} is called `{word}` here: there {} {}.",
                if here.len() == 1 { "is only" } else { "are" },
                listed(&here)
            );
        }
        Problem::mistake(name.span, message)
    }

    fn mask(&mut self, label: &Label, relation: bool) -> Fallible<Mask> {
        let names = if relation {
            &self.graph.sorts
        } else {
            &self.graph.kinds
        };
        self.meter.step(1 + names.len() / 16, Span::default())?;
        Ok(match label {
            Label::Any => vec![true; names.len()].into(),
            Label::Name(name) => {
                let what = if relation { "relation" } else { "kind" };
                match self.named(names, what, name)? {
                    Some(id) => (0..names.len()).map(|i| i == id as usize).collect(),
                    None => vec![true; names.len()].into(),
                }
            }
            Label::Not(inner) => self.mask(inner, relation)?.iter().map(|b| !b).collect(),
            Label::And(all) => self.folded(all, relation, |a, b| a && b)?,
            Label::Or(all) => self.folded(all, relation, |a, b| a || b)?,
        })
    }

    fn folded(
        &mut self,
        all: &[Label],
        relation: bool,
        with: fn(bool, bool) -> bool,
    ) -> Fallible<Mask> {
        let mut out: Option<Mask> = None;
        for label in all {
            let next = self.mask(label, relation)?;
            out = Some(match out {
                None => next,
                Some(out) => out
                    .iter()
                    .zip(next.iter())
                    .map(|(a, b)| with(*a, *b))
                    .collect(),
            });
        }
        Ok(out.unwrap_or_else(|| Arc::from([])))
    }

    // ── clauses ────────────────────────────────────────────────────────

    fn query(&mut self, query: &Query, top: bool) -> Fallible<(Plan, Vec<Type>)> {
        let mut branches = Vec::new();
        let mut columns: Option<Vec<(String, Type)>> = None;
        let alone = query.parts.len() == 1;
        for part in &query.parts {
            self.meter.step(1 + self.vars.len() / 4, Span::default())?;
            let vars = self.vars.clone();
            let (mut branch, found) = self.single(part, top && alone)?;
            self.vars = vars;
            let Some(columns) = &mut columns else {
                columns = Some(found);
                branches.push(branch);
                continue;
            };
            let same: Option<Vec<usize>> = (columns.len() == found.len())
                .then(|| {
                    columns
                        .iter()
                        .map(|(name, _)| found.iter().position(|(n, _)| n == name))
                        .collect()
                })
                .flatten();
            let Some(same) = same else {
                let names: Vec<String> = columns.iter().map(|(n, _)| format!("`{n}`")).collect();
                let span = match part.last() {
                    Some(Clause::Project(p)) if p.last => p.span,
                    _ => return Err(self.unfinished()),
                };
                let problem = Problem::mistake(
                    span,
                    format!(
                        "The parts of a `UNION` answer the same columns: this one needs {}.",
                        listed(&names)
                    ),
                );
                return Err(if self.may_answer(part, columns, &found) {
                    self.open(span, problem)
                } else {
                    problem
                });
            };
            branch.out = same.iter().map(|at| branch.out[*at]).collect();
            for ((_, ty), at) in columns.iter_mut().zip(&same) {
                *ty = std::mem::replace(ty, Type::Any).or(found[*at].1.clone());
            }
            branches.push(branch);
        }
        let (names, types) = columns.unwrap_or_default().into_iter().unzip();
        Ok((
            Plan {
                branches,
                distinct: !query.all && !alone,
                columns: names,
            },
            types,
        ))
    }

    /// Whether the last part of a `UNION`, whose columns are not yet the
    /// others', may still answer the same: with more columns, or with
    /// another name for its last.
    fn may_answer(
        &self,
        part: &[Clause],
        columns: &[(String, Type)],
        found: &[(String, Type)],
    ) -> bool {
        let Some(Clause::Project(p)) = part.last() else {
            return true;
        };
        let (Some(item), Some(((last, _), before))) = (p.items.last(), found.split_last()) else {
            return true;
        };
        let there = |name: &String| columns.iter().any(|(column, _)| column == name);
        let begins = |(column, _): &(String, Type)| column.starts_with(last.as_str());
        found.len() <= columns.len()
            && before.iter().all(|(name, _)| there(name))
            && ((there(last) && found.len() < columns.len())
                || !item.named
                || (self.typing(item.name.span) && columns.iter().any(begins)))
    }

    fn single(
        &mut self,
        clauses: &[Clause],
        last: bool,
    ) -> Fallible<(Branch, Vec<(String, Type)>)> {
        let mut ops = Vec::new();
        let mut out = Vec::new();
        let mut columns = Vec::new();
        for clause in clauses {
            let span = match clause {
                Clause::Match {
                    optional,
                    patterns,
                    filter,
                    span,
                } => {
                    ops.push(self.matching(*optional, patterns, filter.as_ref(), *span)?);
                    *span
                }
                Clause::Unwind { list, name } => {
                    self.sums = Err(NoSums::Clause);
                    let (list, ty) = self.expr(list)?;
                    let slot = self.declare(name, ty.item())?;
                    let span = list.span;
                    ops.push(Op::Unwind { list, slot });
                    span
                }
                Clause::Project(p) => {
                    let found = self.projection(p, last, &mut ops)?;
                    if p.last {
                        out = found.iter().map(|v| v.slot).collect();
                        columns = found
                            .iter()
                            .map(|v| (v.name.clone(), v.ty.clone()))
                            .collect();
                    }
                    self.vars = found;
                    p.span
                }
                Clause::Call(call) => {
                    let found = self.call(call, &mut ops)?;
                    if clauses.len() == 1 {
                        out = found.iter().map(|v| v.slot).collect();
                        columns = found.into_iter().map(|v| (v.name, v.ty)).collect();
                    }
                    call.span
                }
                Clause::Sub {
                    imports,
                    query,
                    span,
                } => {
                    ops.push(self.calling(imports.as_deref(), query, *span)?);
                    *span
                }
            };
            self.part(1, span)?;
        }
        // What was read by name is known only now.
        self.meter.step(self.touched.len() / 8, Span::default())?;
        let touched: HashSet<Slot> = self.touched.iter().copied().collect();
        crate::order::settle(&mut ops, &touched, self.whether);
        Ok((Branch { ops, out }, columns))
    }

    /// `more` parts of the query, counted before anything is made of them.
    fn part(&mut self, more: usize, span: Span) -> Fallible<()> {
        self.parts += more;
        if self.parts > PARTS {
            return Err(Problem::mistake(
                span,
                format!("This query has more than {PARTS} parts: ask in smaller ones."),
            ));
        }
        Ok(())
    }

    /// `CALL { … }`: a query for each row, seeing only what it takes in.
    fn calling(&mut self, imports: Option<&[Name]>, query: &Query, span: Span) -> Fallible<Op> {
        let outer = self.vars.clone();
        let hidden = self.hidden.clone();
        let taken = |clauses: &Vec<Clause>| match clauses.first() {
            Some(Clause::Project(p)) if !p.last && !p.items.is_empty() => p
                .items
                .iter()
                .all(|i| !i.named && matches!(i.expr.kind, Kind::Var(_))),
            _ => false,
        };
        let mut inside = Vec::new();
        for name in imports.unwrap_or_default() {
            let (slot, ty) = self.variable(&name.text, name.span)?;
            inside.push(Var {
                name: name.text.clone(),
                slot,
                ty,
            });
        }
        let mut branches = Vec::new();
        let mut columns: Vec<(String, Type)> = Vec::new();
        self.hidden = outer.iter().map(|v| v.name.clone()).collect();
        let whether = std::mem::replace(&mut self.whether, false);
        // Each part takes in its own names, so each is checked in its own
        // scope.
        for part in &query.parts {
            self.vars = if imports.is_none() && taken(part) {
                outer.clone()
            } else {
                inside.clone()
            };
            let (branch, found) = self.single(part, false)?;
            if branches.is_empty() {
                columns = found;
            } else if !found.iter().map(|c| &c.0).eq(columns.iter().map(|c| &c.0)) {
                return Err(self.open(
                    span,
                    Problem::mistake(span, "The parts of a `UNION` answer the same columns."),
                ));
            }
            branches.push(branch);
        }
        self.vars = outer;
        self.hidden = hidden;
        self.whether = whether;
        let mut into = Vec::new();
        for (name, ty) in &columns {
            let name = Name {
                text: name.clone(),
                span,
            };
            into.push(self.declare(&name, ty.clone())?);
        }
        let distinct = !query.all && branches.len() > 1;
        Ok(Op::Sub {
            plan: Box::new(Plan {
                branches,
                distinct,
                columns: columns.into_iter().map(|(n, _)| n).collect(),
            }),
            into,
            span,
        })
    }

    fn call(&mut self, call: &Call, ops: &mut Vec<Op>) -> Fallible<Vec<Var>> {
        let known: Vec<Procedure> = self
            .procedures
            .list()
            .iter()
            .chain(DATABASE)
            .copied()
            .collect();
        let word = &call.name.text;
        let Some(procedure) = known.iter().find(|p| p.name.eq_ignore_ascii_case(word)) else {
            let begins = |p: &Procedure| fold(p.name).starts_with(&fold(word));
            if word.is_empty() || (self.typing(call.name.span) && known.iter().any(begins)) {
                return Err(self.unfinished());
            }
            let all: Vec<String> = known.iter().map(|p| format!("`{}`", p.name)).collect();
            return Err(match closest(word, known.iter().map(|p| p.name)) {
                Some(near) => Problem::mistake(
                    call.name.span,
                    format!("No procedure is called `{word}`; did you mean `{near}`?"),
                )
                .instead(near),
                None => Problem::mistake(
                    call.name.span,
                    format!(
                        "No procedure is called `{word}`: there are {}.",
                        listed(&all)
                    ),
                ),
            });
        };
        self.sums = Err(NoSums::Clause);
        let given = begun_values(
            call.args.as_deref().unwrap_or_default(),
            procedure.takes.len(),
        );
        if given.len() < procedure.least || given.len() > procedure.takes.len() {
            let problem = Problem::mistake(
                call.span,
                format!(
                    "`{}` is called as `{}`.",
                    procedure.name, procedure.signature
                ),
            );
            // The bracket is not there yet, or not closed.
            let begun = call.args.is_none() || self.last == Last::Missing;
            return Err(if begun && given.len() < procedure.least {
                self.open(call.span, problem)
            } else {
                problem
            });
        }
        let mut values = Vec::new();
        for value in given {
            values.push(self.expr(value)?.0);
        }
        // What is written out is judged now: a row's own value may be wrong,
        // but this one was meant to be right.
        let known: Vec<Option<&Value>> = (given.iter().zip(&values))
            .map(|(written, value)| match &value.op {
                E::Const(value) if !matches!(written.kind, Kind::Missing) => Some(value),
                _ => None,
            })
            .collect();
        if !DATABASE.contains(procedure) {
            if let Err(refusal) = self.procedures.check(procedure.name, &known) {
                let problem = refusal.placed(call.name.span, &values);
                return Err(self.open(problem.span, problem));
            }
        }
        let column = |name: &str| {
            procedure
                .yields
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(name))
        };
        let mut taken: Vec<(usize, Name)> = Vec::new();
        match &call.yields {
            None => {
                for (at, column) in procedure.yields.iter().enumerate() {
                    let name = Name {
                        text: column.name.to_owned(),
                        span: call.span,
                    };
                    taken.push((at, name));
                }
            }
            Some(yields) => {
                for (from, name) in yields {
                    let Some(at) = column(&from.text) else {
                        let columns = procedure.yields.iter().map(|c| c.name);
                        if from.text.is_empty()
                            || (self.typing(from.span)
                                && columns
                                    .clone()
                                    .any(|c| fold(c).starts_with(&fold(&from.text))))
                        {
                            return Err(self.unfinished());
                        }
                        let all: Vec<String> = columns.clone().map(|c| format!("`{c}`")).collect();
                        let problem = Problem::mistake(
                            from.span,
                            format!(
                                "`{}` yields {}, not `{}`.",
                                procedure.name,
                                listed(&all),
                                from.text
                            ),
                        );
                        let only = (all.len() == 1).then(|| procedure.yields[0].name);
                        return Err(match closest(&from.text, columns).or(only) {
                            Some(near) => problem.instead(near),
                            None => problem,
                        });
                    };
                    taken.push((at, name.clone()));
                }
            }
        }
        let mut yields = Vec::new();
        let first = self.vars.len();
        for (at, name) in &taken {
            let ty = match (procedure.name, procedure.yields[*at].node) {
                ("db.labels", _) => Type::Text(Some(Naming::Kind)),
                ("db.relationshipTypes", _) => Type::Text(Some(Naming::Relation)),
                (_, true) => Type::Node,
                _ => Type::Any,
            };
            yields.push((*at, self.declare(name, ty)?));
        }
        ops.push(Op::Call {
            name: Arc::from(procedure.name),
            values,
            yields,
            named: call.name.span,
            span: call.span,
        });
        if let Some(filter) = &call.filter {
            ops.push(Op::Filter(self.condition(filter)?));
        }
        Ok(self.vars[first..].to_vec())
    }

    /// An expression that must say yes or no.
    fn condition(&mut self, expr: &Expr) -> Fallible<Ex> {
        let (ex, ty) = self.expr(expr)?;
        if !matches!(ty, Type::Any | Type::Bool) {
            return Err(self.open(
                ex.span,
                Problem::mistake(
                    ex.span,
                    format!("A condition is a yes or no, and this is {}.", ty.words()),
                ),
            ));
        }
        Ok(ex)
    }

    // ── WITH and RETURN ────────────────────────────────────────────────

    fn projection(&mut self, p: &Projection, last: bool, ops: &mut Vec<Op>) -> Fallible<Vec<Var>> {
        struct Column {
            name: Name,
            ex: Ex,
            ty: Type,
            sums: bool,
        }
        let mark = self.width;
        self.meter.step(self.vars.len() / 4, p.span)?;
        let before = self.vars.clone();
        let mut columns: Vec<Column> = Vec::new();
        let answered = p.items.len() + p.star.map_or(0, |_| before.len());
        if p.last && answered > COLUMNS {
            let first = p
                .items
                .get(COLUMNS.saturating_sub(answered - p.items.len()));
            return Err(Problem::mistake(
                first.map_or(p.span, |item| item.expr.span),
                format!("`RETURN` answers at most {COLUMNS} columns: return fewer, or several in one map as in `{{a: …, b: …}}`."),
            ));
        }
        if let Some(star) = p.star {
            if before.is_empty() {
                return Err(Problem::mistake(
                    star,
                    "There is nothing for `*` to stand for yet.",
                ));
            }
            for var in &before {
                self.touched.push(var.slot);
                columns.push(Column {
                    name: Name {
                        text: var.name.clone(),
                        span: star,
                    },
                    ex: Ex::new(E::Slot(var.slot), star),
                    ty: var.ty.clone(),
                    sums: false,
                });
            }
        }
        self.sums = Ok(Vec::new());
        for Item { expr, name, named } in &p.items {
            let (ex, ty) = self.expr(expr)?;
            self.meter.step(columns.len() / 16, expr.span)?;
            if !name.text.is_empty() && columns.iter().any(|c| c.name.text == name.text) {
                let problem = Problem::mistake(
                    name.span,
                    format!(
                        "Two columns are called `{}`: give one another name with `AS`.",
                        name.text
                    ),
                );
                return Err(if *named {
                    self.open(name.span, problem)
                } else {
                    self.open(p.span, problem)
                });
            }
            columns.push(Column {
                name: name.clone(),
                sums: has_sum(&ex),
                ex,
                ty,
            });
        }
        let grouped = columns.iter().any(|c| c.sums);
        // Where each sum of the group goes; more may come from ORDER BY.
        let mut sum_slots: Vec<Slot> = Vec::new();
        let outs: Vec<Slot> = columns
            .iter()
            .map(|c| match &c.ex.op {
                E::Slot(slot) => *slot,
                E::Agg(at) => {
                    while sum_slots.len() <= *at {
                        let slot = self.slot();
                        sum_slots.push(slot);
                    }
                    sum_slots[*at]
                }
                _ => self.slot(),
            })
            .collect();
        for (column, out) in columns.iter().zip(&outs) {
            self.vars.push(Var {
                name: column.name.text.clone(),
                slot: *out,
                ty: column.ty.clone(),
            });
        }
        if !grouped {
            self.sums = Err(NoSums::Order);
        }
        let closed = grouped || p.distinct;
        let mut by = Vec::new();
        for (expr, down) in &p.order {
            by.push((self.expr(expr)?.0, *down));
        }
        if !grouped {
            self.sums = Err(NoSums::Clause);
        }
        let mut filter = match &p.filter {
            Some(filter) => Some(self.condition(filter)?),
            None => None,
        };
        let sums = std::mem::replace(&mut self.sums, Err(NoSums::Clause)).unwrap_or_default();
        while sum_slots.len() < sums.len() {
            let slot = self.slot();
            sum_slots.push(slot);
        }

        // Every part of each is held against every column.
        let mut looks = 0_usize;
        for ex in (columns.iter().map(|c| &c.ex))
            .chain(by.iter().map(|(ex, _)| ex))
            .chain(&filter)
        {
            ex.look(&mut |_| {
                looks += 1;
                true
            });
        }
        if grouped || p.distinct {
            let held = looks.saturating_mul(columns.len());
            self.meter.step(held / 16, p.span)?;
        }

        // Past a group only its own columns are left to read.
        let keys: Vec<(Ex, Slot)> = (columns.iter().zip(&outs))
            .filter(|(c, _)| !c.sums)
            .map(|(c, out)| (c.ex.clone(), *out))
            .collect();
        let everything: Vec<(Ex, Slot)> = (columns.iter().zip(&outs))
            .map(|(c, out)| (c.ex.clone(), *out))
            .collect();
        let of_keys = |ex: &Ex| settle_group(ex, &keys, &sum_slots, mark);
        let of_columns = |ex: &Ex| settle_group(ex, &everything, &sum_slots, mark);
        let stray = |text: &str, span: Span, says: &str| {
            Problem::mistake(span, format!("`{}` {says}", &text[span.start..span.end]))
        };
        let mut projected = Vec::new();
        for (column, out) in columns.iter().zip(&outs) {
            if matches!(column.ex.op, E::Slot(_) | E::Agg(_)) || (grouped && !column.sums) {
                continue;
            }
            let ex = if grouped {
                of_keys(&column.ex).map_err(|span| {
                    let problem = stray(
                        self.text,
                        span,
                        "is not one value for the whole group: give it a column of its own.",
                    );
                    self.open(p.span, problem)
                })?
            } else {
                column.ex.clone()
            };
            projected.push((*out, ex));
        }
        if closed {
            let says =
                "is gone after `DISTINCT` or a count: only the columns listed here are left.";
            // What begins a column's own words may still become them.
            let columns: Vec<String> = (p.items.iter())
                .map(|item| self.text[item.expr.span.start..item.expr.span.end].to_lowercase())
                .collect();
            let gone = |span: Span| {
                let problem = stray(self.text, span, says);
                let words = self.text[span.start..span.end].to_lowercase();
                let called = functions::find(&words).is_some();
                if called || columns.iter().any(|column| column.starts_with(&words)) {
                    self.open(span, problem)
                } else {
                    problem
                }
            };
            for (ex, _) in &mut by {
                *ex = of_columns(ex).map_err(gone)?;
            }
            if let Some(ex) = &mut filter {
                *ex = of_columns(ex).map_err(gone)?;
            }
        }

        self.vars.clear();
        let skip = p
            .skip
            .as_ref()
            .map(|e| self.count_of(e, "SKIP"))
            .transpose()?;
        let limit = p
            .limit
            .as_ref()
            .map(|e| self.count_of(e, "LIMIT"))
            .transpose()?;

        let span = p.span;
        if grouped {
            ops.push(Op::Group {
                keys: keys.iter().map(|(ex, out)| (*out, ex.clone())).collect(),
                sums: sum_slots.iter().copied().zip(sums).collect(),
                span,
            });
        }
        if !projected.is_empty() {
            ops.push(Op::Project(projected));
        }
        if p.distinct {
            ops.push(Op::Distinct(outs.clone(), span));
        }
        if !by.is_empty() {
            let mut keep = outs.clone();
            keep.extend(filter.iter().flat_map(Ex::slots));
            keep.sort_unstable();
            keep.dedup();
            ops.push(Op::Sort {
                by,
                keep,
                most: limit.clone().map(|limit| (skip.clone(), limit)),
                last: last && p.last && skip.is_none() && limit.is_none(),
                span,
            });
        }
        ops.extend(skip.map(Op::Skip));
        ops.extend(limit.map(Op::Limit));
        ops.extend(filter.map(Op::Filter));
        Ok(columns
            .into_iter()
            .zip(outs)
            .map(|(column, slot)| Var {
                name: column.name.text,
                slot,
                ty: column.ty,
            })
            .collect())
    }

    /// How many rows to pass over or to take: known before any row is.
    fn count_of(&mut self, expr: &Expr, clause: &str) -> Fallible<Ex> {
        let (ex, ty) = self.expr(expr).map_err(|problem| {
            let goes_on = problem.cause == Cause::Unfinished;
            if matches!(expr.kind, Kind::Var(_) | Kind::Prop(..)) && !goes_on {
                Problem::mistake(
                    expr.span,
                    format!("`{clause}` takes a number, not something from a row."),
                )
            } else {
                problem
            }
        })?;
        let whole = match &ex.op {
            E::Const(Value::Int(n)) => *n >= 0,
            E::Const(Value::Null) if self.last == Last::Missing => true,
            E::Const(_) => false,
            _ => matches!(ty, Type::Any | Type::Number),
        };
        if whole {
            Ok(ex)
        } else {
            Err(Problem::mistake(
                ex.span,
                format!("`{clause}` takes a whole number from 0."),
            ))
        }
    }
}

/// The values of a call that takes at most `most`: a bracket just opened
/// has none yet, and may need none.
fn begun_values(args: &[Expr], most: usize) -> &[Expr] {
    match args {
        [Expr {
            kind: Kind::Missing,
            ..
        }] => &args[..usize::from(most > 0)],
        args => args,
    }
}

fn has_sum(ex: &Ex) -> bool {
    let mut found = false;
    ex.look(&mut |e| {
        found |= matches!(e.op, E::Agg(_));
        !found
    });
    found
}

/// `ex` as it can be said once a group is closed: what equals a column reads
/// that column, an aggregate reads its slot. `Err` is the range of what
/// still reads a row of the group; slots before `mark` belong to those.
fn settle_group(ex: &Ex, columns: &[(Ex, Slot)], sums: &[Slot], mark: Slot) -> Result<Ex, Span> {
    let mut ex = ex.clone();
    ex.change(&mut |e| {
        if let Some((_, slot)) = columns.iter().find(|(column, _)| column == e) {
            e.op = E::Slot(*slot);
            return false;
        }
        true
    });
    let left = |slot: Slot| slot < mark && !columns.iter().any(|(_, out)| *out == slot);
    let mut stray = None;
    ex.look(&mut |e| {
        if stray.is_some() {
            return false;
        }
        if !e.slots().into_iter().any(left) {
            return false;
        }
        // The words themselves, not all they stand in.
        let whole = matches!(e.op, E::Prop(..) | E::Slot(_) | E::Sub(_));
        if whole && !has_sum(e) {
            stray = Some(e.span);
        }
        !whole || has_sum(e)
    });
    if let Some(span) = stray {
        return Err(span);
    }
    ex.change(&mut |e| {
        if let E::Agg(at) = e.op {
            e.op = E::Slot(sums[at]);
        }
        true
    });
    Ok(ex)
}

pub(crate) fn capital(words: &str) -> String {
    let mut chars = words.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

fn joined(all: &[String], word: &str) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} {word} {last}", first.join(", ")),
    }
}

pub(crate) fn listed(all: &[String]) -> String {
    joined(all, "and")
}

/// [`Quant`]'s two that judge every thing of a list, with the answer each
/// needs.
pub(crate) fn every(quant: Quant) -> Option<bool> {
    match quant {
        Quant::All => Some(true),
        Quant::None => Some(false),
        Quant::Any | Quant::Single => None,
    }
}
