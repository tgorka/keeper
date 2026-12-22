//! The value of an expression in one row.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use regex::{Regex, RegexBuilder};

use crate::ast::{Ask, Cmp, Op as Sign, Quant, TextOp};
use crate::budget::{Budget, Filling, Meter, Weight};
use crate::calls::too_large;
use crate::check::capital;
use crate::graph::Graph;
use crate::names::Found;
use crate::plan::{passes, Ex, PropKey, Taken, E};
use crate::problem::{Fallible, Problem, Span};
use crate::procedures::Procedures;
use crate::search::Reached;
use crate::time::{Duration, Moment};
use crate::value::{compare, equals, Text, Value};

/// Compiled patterns kept.
const PATTERNS: usize = 16;
/// How large a pattern may become, the first that is enough, in KiB.
const PATTERN_SIZES: [usize; 4] = [16, 64, 128, 256];
/// The most `=~` may have to do at once, in letters times KiB of pattern: at
/// worst every part of a pattern is tried at every letter, and nothing can
/// stop it before its end. This much is under half a second.
const PATTERN_WORK: usize = 64 * 1024 * 64;

/// A compiled pattern, its size in KiB, and what it takes.
struct Pattern {
    regex: Regex,
    size: usize,
    _weight: Weight,
}

/// One run of a query.
pub(crate) struct Run<'a> {
    pub graph: &'a Graph,
    pub procedures: &'a dyn Procedures,
    pub meter: Meter<'a>,
    patterns: HashMap<Text, Pattern>,
    seed: u64,
    /// The shortest paths being looked for, by their place in the query:
    /// the next end asked for goes on from where the last one was found.
    pub reached: HashMap<usize, Reached>,
}

impl<'a> Run<'a> {
    pub fn new(graph: &'a Graph, procedures: &'a dyn Procedures, budget: &'a Budget<'a>) -> Self {
        Self {
            graph,
            procedures,
            meter: Meter::new(budget),
            patterns: HashMap::new(),
            seed: budget.seed,
            reached: HashMap::new(),
        }
    }

    /// A number from 0 up to 1 (SplitMix64).
    #[allow(clippy::cast_precision_loss)]
    pub fn chance(&mut self) -> f64 {
        self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// A condition: yes, no, or unknown.
    pub fn truth(&mut self, ex: &Ex, row: &mut [Value]) -> Fallible<Option<bool>> {
        match self.eval(ex, row)? {
            Value::Bool(b) => Ok(Some(b)),
            Value::Null => Ok(None),
            other => Err(Problem::mistake(
                ex.span,
                format!("A condition is a yes or no, and this is {}.", other.sort()),
            )),
        }
    }

    fn all(&mut self, all: &[Ex], row: &mut [Value]) -> Fallible<Vec<Value>> {
        all.iter().map(|e| self.eval(e, row)).collect()
    }

    fn list(&mut self, ex: &Ex, row: &mut [Value]) -> Fallible<Value> {
        let list = self.eval(ex, row)?;
        match list {
            Value::List(_) | Value::Null => Ok(list),
            other => Err(Problem::mistake(
                ex.span,
                format!("This goes through a list, and this is {}.", other.sort()),
            )),
        }
    }

    pub fn eval(&mut self, ex: &Ex, row: &mut [Value]) -> Fallible<Value> {
        let span = ex.span;
        Ok(match &ex.op {
            E::Const(value) => value.clone(),
            E::Slot(slot) => row[*slot].clone(),
            // Every one has its slot by now.
            E::Agg(_) => Value::Null,
            E::List(all) => {
                let mut items = Filling::default();
                for e in all {
                    let item = self.eval(e, row)?;
                    items.push(&self.meter, item, span)?;
                }
                self.filled(items, span)?
            }
            E::Map(all) => {
                let mut map = BTreeMap::new();
                for (key, e) in all {
                    map.insert(key.clone(), self.eval(e, row)?);
                }
                self.mapped(map, span)?
            }
            E::Prop(of, key) => {
                let of = match &of.op {
                    E::Slot(slot) => self.prop(&row[*slot], key, span),
                    _ => {
                        let of = self.eval(of, row)?;
                        self.prop(&of, key, span)
                    }
                };
                of?
            }
            E::Index(of, at) => {
                let (of, at_value) = (self.eval(of, row)?, self.eval(at, row)?);
                self.index(&of, &at_value, at.span)?
            }
            E::Slice(of, from, to) => self.slice(of, from.as_deref(), to.as_deref(), row, span)?,
            E::IsKind(of, mask) => match self.eval(of, row)? {
                Value::Node(id) => {
                    Value::Bool(passes(&Some(Arc::clone(mask)), self.graph.kind(id)))
                }
                Value::Null => Value::Null,
                other => return Err(not_a_node(of.span, &other)),
            },
            E::IsSort(of, mask) => match self.eval(of, row)? {
                Value::Relation(id) => {
                    Value::Bool(passes(&Some(Arc::clone(mask)), self.graph.sort(id)))
                }
                _ => Value::Null,
            },
            E::Not(of) => maybe(self.truth(of, row)?.map(|b| !b)),
            E::Neg(of) => match self.eval(of, row)? {
                Value::Null => Value::Null,
                Value::Int(n) => Value::Int(n.checked_neg().ok_or_else(|| too_large(span))?),
                Value::Float(n) => Value::Float(0.0 - n),
                Value::Duration(d) => {
                    Value::Duration(Arc::new(d.times(-1).ok_or_else(|| too_large(span))?))
                }
                other => {
                    return Err(Problem::mistake(
                        of.span,
                        format!("Only a number has a minus, and this is {}.", other.sort()),
                    ))
                }
            },
            E::And(all) => {
                let mut known = Some(true);
                for e in all {
                    match self.truth(e, row)? {
                        Some(false) => return Ok(Value::Bool(false)),
                        Some(true) => {}
                        None => known = None,
                    }
                }
                maybe(known)
            }
            E::Or(all) => {
                let mut known = Some(false);
                for e in all {
                    match self.truth(e, row)? {
                        Some(true) => return Ok(Value::Bool(true)),
                        Some(false) => {}
                        None => known = None,
                    }
                }
                maybe(known)
            }
            E::Xor(all) => {
                let mut known = Some(false);
                for e in all {
                    let this = self.truth(e, row)?;
                    known = known.zip(this).map(|(a, b)| a != b);
                }
                maybe(known)
            }
            E::Compare(first, rest) => {
                let mut left = self.eval(first, row)?;
                let mut known = Some(true);
                for (cmp, right) in rest {
                    let right = self.eval(right, row)?;
                    self.compared(&left, &right, span)?;
                    match holds(*cmp, &left, &right) {
                        Some(false) => return Ok(Value::Bool(false)),
                        Some(true) => {}
                        None => known = None,
                    }
                    left = right;
                }
                maybe(known)
            }
            E::TextOp(op, a, b) => {
                let (left, right) = (self.eval(a, row)?, self.eval(b, row)?);
                let (Value::Text(left), Value::Text(right)) = (&left, &right) else {
                    return Ok(Value::Null);
                };
                self.meter.step(left.len() / 256, span)?;
                Value::Bool(match op {
                    TextOp::StartsWith => left.starts_with(&**right),
                    TextOp::EndsWith => left.ends_with(&**right),
                    TextOp::Contains => left.contains(&**right),
                    TextOp::Matches => return self.matches(left, right, span, b.span),
                })
            }
            E::In(a, b) => {
                let value = self.eval(a, row)?;
                let Value::List(list) = self.list(b, row)? else {
                    return Ok(Value::Null);
                };
                self.compared(&value, &Value::List(Arc::clone(&list)), span)?;
                let mut known = Some(false);
                for item in list.items() {
                    match equals(&value, item) {
                        Some(true) => return Ok(Value::Bool(true)),
                        Some(false) => {}
                        None => known = None,
                    }
                }
                maybe(known)
            }
            E::IsNull(of, not) => Value::Bool(self.eval(of, row)?.is_null() != *not),
            E::Arith(first, rest) => {
                let mut left = self.eval(first, row)?;
                for (sign, right) in rest {
                    let value = self.eval(right, row)?;
                    left =
                        self.arith(*sign, &left, &value, Span::new(span.start, right.span.end))?;
                }
                left
            }
            E::Call(func, args) => {
                let values = self.all(args, row)?;
                self.call(*func, args, &values, span)?
            }
            E::Sub(sub) => self.ask(sub.0.ask, &sub.0.plan, row, span)?,
            E::Case { .. } => self.case(ex, row)?,
            E::ListOf { .. } | E::Quant { .. } | E::Reduce { .. } => self.each(ex, row)?,
            E::Projected(of, items) => self.projected(of, items, row, span)?,
        })
    }

    fn case(&mut self, ex: &Ex, row: &mut [Value]) -> Fallible<Value> {
        let E::Case { of, arms, other } = &ex.op else {
            return Ok(Value::Null);
        };
        let span = ex.span;
        let of = match of {
            Some(of) => Some(self.eval(of, row)?),
            None => None,
        };
        for (when, then) in arms {
            let yes = match &of {
                Some(of) => {
                    let when = self.eval(when, row)?;
                    self.compared(of, &when, span)?;
                    equals(of, &when)
                }
                None => self.truth(when, row)?,
            };
            if yes == Some(true) {
                return self.eval(then, row);
            }
        }
        match other {
            Some(other) => self.eval(other, row),
            None => Ok(Value::Null),
        }
    }

    /// What goes through a list, a thing at a time.
    fn each(&mut self, ex: &Ex, row: &mut [Value]) -> Fallible<Value> {
        let span = ex.span;
        Ok(match &ex.op {
            E::ListOf {
                slot,
                list,
                filter,
                map,
            } => {
                let Value::List(list) = self.list(list, row)? else {
                    return Ok(Value::Null);
                };
                let mut out = Filling::default();
                for item in list.items() {
                    self.meter.step(1, span)?;
                    row[*slot] = item.clone();
                    if let Some(filter) = filter {
                        if self.truth(filter, row)? != Some(true) {
                            continue;
                        }
                    }
                    let item = match map {
                        Some(map) => self.eval(map, row)?,
                        None => item.clone(),
                    };
                    out.push(&self.meter, item, span)?;
                }
                self.filled(out, span)?
            }
            E::Quant {
                quant,
                slot,
                list,
                filter,
            } => {
                let Value::List(list) = self.list(list, row)? else {
                    return Ok(Value::Null);
                };
                let (mut yes, mut no, mut unknown) = (0u32, false, false);
                for item in list.items() {
                    self.meter.step(1, span)?;
                    row[*slot] = item.clone();
                    match self.truth(filter, row)? {
                        Some(true) => yes += 1,
                        Some(false) => no = true,
                        None => unknown = true,
                    }
                    let known = match quant {
                        Quant::All => no.then_some(false),
                        Quant::Any => (yes > 0).then_some(true),
                        Quant::None => (yes > 0).then_some(false),
                        Quant::Single => (yes > 1).then_some(false),
                    };
                    if let Some(known) = known {
                        return Ok(Value::Bool(known));
                    }
                }
                if unknown {
                    Value::Null
                } else {
                    Value::Bool(match quant {
                        Quant::All | Quant::None => true,
                        Quant::Any => false,
                        Quant::Single => yes == 1,
                    })
                }
            }
            E::Reduce {
                sum,
                init,
                slot,
                list,
                step,
            } => {
                let mut total = self.eval(init, row)?;
                let Value::List(list) = self.list(list, row)? else {
                    return Ok(Value::Null);
                };
                for item in list.items() {
                    self.meter.step(1, span)?;
                    row[*sum] = total;
                    row[*slot] = item.clone();
                    total = self.eval(step, row)?;
                }
                total
            }
            _ => Value::Null,
        })
    }

    fn projected(
        &mut self,
        of: &Ex,
        items: &[Taken],
        row: &mut [Value],
        span: Span,
    ) -> Fallible<Value> {
        let of = self.eval(of, row)?;
        if of.is_null() {
            return Ok(Value::Null);
        }
        let mut map = BTreeMap::new();
        for item in items {
            match item {
                Taken::All => map.extend(self.props(&of)),
                Taken::Key(key) => {
                    map.insert(key.name.clone(), self.prop(&of, key, span)?);
                }
                Taken::Value(name, e) => {
                    map.insert(name.clone(), self.eval(e, row)?);
                }
            }
        }
        self.mapped(map, span)
    }

    /// Two values are about to be compared, with everything in them.
    fn compared(&mut self, a: &Value, b: &Value, span: Span) -> Fallible<()> {
        self.meter
            .step(a.reading().saturating_add(b.reading()), span)
    }

    /// `EXISTS { … }` and its like: a query of its own over this row.
    fn ask(
        &mut self,
        ask: Ask,
        plan: &crate::plan::Plan,
        row: &mut [Value],
        span: Span,
    ) -> Fallible<Value> {
        let mut found = 0_i64;
        let mut all = Filling::default();
        self.rows_of(plan, row, span, &mut |run, _, out| {
            found += 1;
            if ask == Ask::Collect {
                run.meter.step(1, span)?;
                for value in out {
                    all.push(&run.meter, value, span)?;
                }
            }
            Ok(ask != Ask::Exists)
        })?;
        match ask {
            Ask::Exists => Ok(Value::Bool(found > 0)),
            Ask::Count => Ok(Value::Int(found)),
            Ask::Collect => self.filled(all, span),
        }
    }

    fn prop(&self, of: &Value, key: &PropKey, span: Span) -> Fallible<Value> {
        let value = match of {
            Value::Null => None,
            Value::Node(id) => key.node.and_then(|key| self.graph.node_value(*id, key)),
            Value::Relation(id) => key
                .relation
                .and_then(|key| self.graph.relation_value(*id, key)),
            Value::Map(map) => map.get(&key.name),
            // A date is text; its parts have names.
            Value::Text(text) => {
                let part = key.name.to_ascii_lowercase();
                if Moment::at(0).part(&part).is_none() {
                    return Err(Problem::mistake(
                        span,
                        format!("A text has no property `{}`.", key.name),
                    ));
                }
                let part = Moment::parse(text).and_then(|m| m.part(&part));
                return Ok(part.map_or(Value::Null, Value::Int));
            }
            Value::Duration(duration) => {
                let Some(part) = duration.part(&key.name.to_ascii_lowercase()) else {
                    return Err(Problem::mistake(
                        span,
                        format!("A length of time has no `{}`.", key.name),
                    ));
                };
                return Ok(Value::Int(part));
            }
            other => {
                return Err(Problem::mistake(
                    span,
                    format!(
                        "Only a node, a relation or a map has properties, and this is {}.",
                        other.sort()
                    ),
                ))
            }
        };
        Ok(value.cloned().unwrap_or(Value::Null))
    }

    fn index(&self, of: &Value, at: &Value, span: Span) -> Fallible<Value> {
        let wrong = |says: &str| {
            Err(Problem::mistake(
                span,
                format!("{says}, and this is {}.", at.sort()),
            ))
        };
        Ok(match (of, at) {
            (Value::Null, _) | (_, Value::Null) => Value::Null,
            (Value::List(list), Value::Int(at)) => {
                let items = list.items();
                place(*at, items.len())
                    .and_then(|at| items.get(at))
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            (Value::List(_), _) => return wrong("A place in a list is a whole number"),
            (Value::Map(map), Value::Text(key)) => map.get(key).cloned().unwrap_or(Value::Null),
            (Value::Node(id), Value::Text(key)) => match self.graph.node_keys.find(key) {
                Found::One(key) => self
                    .graph
                    .node_value(*id, key)
                    .cloned()
                    .unwrap_or(Value::Null),
                _ => Value::Null,
            },
            (Value::Relation(id), Value::Text(key)) => match self.graph.relation_keys.find(key) {
                Found::One(key) => self
                    .graph
                    .relation_value(*id, key)
                    .cloned()
                    .unwrap_or(Value::Null),
                _ => Value::Null,
            },
            (Value::Map(_) | Value::Node(_) | Value::Relation(_), _) => {
                return wrong("A property is named by a text")
            }
            (other, _) => {
                return Err(Problem::mistake(
                    span,
                    format!(
                        "Only a list has places, and this is one of {}.",
                        other.sort()
                    ),
                ))
            }
        })
    }

    fn slice(
        &mut self,
        of: &Ex,
        from: Option<&Ex>,
        to: Option<&Ex>,
        row: &mut [Value],
        span: Span,
    ) -> Fallible<Value> {
        let list = self.list(of, row)?;
        let mut end = |ex: Option<&Ex>, default: i64| -> Fallible<Option<i64>> {
            let Some(ex) = ex else {
                return Ok(Some(default));
            };
            match self.eval(ex, row)? {
                Value::Null => Ok(None),
                Value::Int(n) => Ok(Some(n)),
                other => Err(Problem::mistake(
                    ex.span,
                    format!(
                        "A place in a list is a whole number, and this is {}.",
                        other.sort()
                    ),
                )),
            }
        };
        let (from, to) = (end(from, 0)?, end(to, i64::MAX)?);
        let (Value::List(list), Some(from), Some(to)) = (list, from, to) else {
            return Ok(Value::Null);
        };
        let items = list.items();
        let size = i64::try_from(items.len()).unwrap_or(i64::MAX);
        let within = |n: i64| {
            let n = if n < 0 { size.saturating_add(n) } else { n };
            usize::try_from(n.clamp(0, size)).unwrap_or(0)
        };
        let taken = items.get(within(from)..within(to)).unwrap_or_default();
        self.gathered(taken.len(), span, taken.iter().cloned())
    }

    /// `text =~ pattern`, which holds for the whole text, as in Neo4j.
    fn matches(&mut self, text: &Text, pattern: &Text, span: Span, at: Span) -> Fallible<Value> {
        if !self.patterns.contains_key(pattern) {
            self.meter.step(1000, span)?;
            if self.patterns.len() >= PATTERNS {
                self.patterns.clear();
            }
            let compiled = self.compiled(pattern, at)?;
            self.patterns.insert(pattern.clone(), compiled);
        }
        let Some(Pattern { regex, size, .. }) = self.patterns.get(pattern) else {
            return Ok(Value::Null);
        };
        let work = text.len().saturating_mul(*size);
        if work > PATTERN_WORK {
            return Err(Problem::limit(
                span,
                format!(
                    "This text is too long for this pattern: `=~` looks at {} KB of it at most. `CONTAINS` has no such limit.",
                    PATTERN_WORK / size / 1024
                ),
            ));
        }
        self.meter.step(1 + work / 256, span)?;
        Ok(Value::Bool(regex.is_match(text)))
    }

    fn compiled(&self, pattern: &Text, at: Span) -> Fallible<Pattern> {
        for size in PATTERN_SIZES {
            let bytes = size * 1024;
            let _weight = self.meter.take(2 * bytes, at)?;
            let regex = RegexBuilder::new(&format!("^(?:{pattern})$"))
                .size_limit(bytes)
                .dfa_size_limit(bytes)
                .build();
            match regex {
                Ok(regex) => {
                    return Ok(Pattern {
                        regex,
                        size,
                        _weight,
                    })
                }
                Err(regex::Error::CompiledTooBig(_)) => {}
                Err(_) => {
                    return Err(Problem::mistake(at, "This is not a pattern `=~` can read."));
                }
            }
        }
        Err(Problem::limit(at, "This pattern is too large for `=~`."))
    }

    fn arith(&mut self, sign: Sign, a: &Value, b: &Value, span: Span) -> Fallible<Value> {
        if a.is_null() || b.is_null() {
            return Ok(Value::Null);
        }
        let whole = |n: Option<i64>| n.map(Value::Int).ok_or_else(|| too_large(span));
        let zero = || Problem::mistake(span, "This divides by 0.");
        let made = match (sign, a, b) {
            (Sign::Add | Sign::Join, Value::List(a), Value::List(b)) => {
                let (a, b) = (a.items(), b.items());
                self.gathered(a.len() + b.len(), span, a.iter().chain(b).cloned())?
            }
            (Sign::Add, Value::List(list), other) => {
                let (items, one) = (list.items(), std::iter::once(other));
                self.gathered(items.len() + 1, span, items.iter().chain(one).cloned())?
            }
            (Sign::Add, other, Value::List(list)) => {
                let (items, one) = (list.items(), std::iter::once(other));
                self.gathered(items.len() + 1, span, one.chain(items).cloned())?
            }
            (Sign::Add | Sign::Sub, Value::Text(text), Value::Duration(by)) => {
                self.moved(text, by, sign, span)?
            }
            (Sign::Add, Value::Duration(by), Value::Text(text)) => {
                self.moved(text, by, sign, span)?
            }
            (
                Sign::Add,
                Value::Text(_),
                Value::Text(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_),
            )
            | (Sign::Add, Value::Int(_) | Value::Float(_) | Value::Bool(_), Value::Text(_))
            | (Sign::Join, Value::Text(_), Value::Text(_)) => {
                let words = |value: &Value| match value {
                    Value::Text(_) => None,
                    // A number or a yes or no: a few letters.
                    other => Some(other.to_text(self.graph)),
                };
                let (one, two) = (words(a), words(b));
                let one = one.as_deref().unwrap_or_else(|| a.as_text());
                let two = two.as_deref().unwrap_or_else(|| b.as_text());
                self.text(one.len() + two.len(), span, || [one, two].concat())?
            }
            (Sign::Add | Sign::Sub, Value::Duration(a), Value::Duration(b)) => {
                let b = if sign == Sign::Sub {
                    b.times(-1)
                } else {
                    Some(**b)
                };
                let sum = b.and_then(|b| a.plus(b)).ok_or_else(|| too_large(span))?;
                Value::Duration(Arc::new(sum))
            }
            (Sign::Mul, Value::Duration(d), Value::Int(n))
            | (Sign::Mul, Value::Int(n), Value::Duration(d)) => {
                Value::Duration(Arc::new(d.times(*n).ok_or_else(|| too_large(span))?))
            }
            (Sign::Add, Value::Int(a), Value::Int(b)) => whole(a.checked_add(*b))?,
            (Sign::Sub, Value::Int(a), Value::Int(b)) => whole(a.checked_sub(*b))?,
            (Sign::Mul, Value::Int(a), Value::Int(b)) => whole(a.checked_mul(*b))?,
            (Sign::Div | Sign::Mod, Value::Int(_), Value::Int(0)) => return Err(zero()),
            (Sign::Div, Value::Int(a), Value::Int(b)) => whole(a.checked_div(*b))?,
            (Sign::Mod, Value::Int(a), Value::Int(b)) => whole(a.checked_rem(*b))?,
            _ => {
                let (Some(x), Some(y)) = (real(a), real(b)) else {
                    let words = match sign {
                        Sign::Add => "cannot be added up",
                        Sign::Join => "cannot be joined",
                        _ => "cannot be reckoned with",
                    };
                    return Err(Problem::mistake(
                        span,
                        format!("{} and {} {words}.", capital(a.sort()), b.sort()),
                    ));
                };
                Value::Float(match sign {
                    Sign::Add => x + y,
                    Sign::Sub => x - y,
                    Sign::Mul => x * y,
                    Sign::Div => x / y,
                    Sign::Mod => x % y,
                    Sign::Pow => x.powf(y),
                    Sign::Join => {
                        return Err(Problem::mistake(span, "`||` joins texts or lists."));
                    }
                })
            }
        };
        self.made(made, span)
    }

    /// A date moved by a length of time; a text that is no date moves
    /// nowhere.
    fn moved(&mut self, text: &str, by: &Duration, sign: Sign, span: Span) -> Fallible<Value> {
        let times = if sign == Sign::Sub { -1 } else { 1 };
        let Some(moment) = Moment::parse(text) else {
            return Ok(Value::Null);
        };
        let moved = moment
            .shift(*by, times)
            .ok_or_else(|| Problem::mistake(span, "This date is past the years 0 to 9999."))?;
        self.text(24, span, || moved.text())
    }
}

fn maybe(known: Option<bool>) -> Value {
    known.map_or(Value::Null, Value::Bool)
}

#[allow(clippy::cast_precision_loss)]
fn real(value: &Value) -> Option<f64> {
    match value {
        Value::Int(n) => Some(*n as f64),
        Value::Float(n) => Some(*n),
        _ => None,
    }
}

/// Where place `at` of a list of `size` is, counted from its end when below
/// 0.
fn place(at: i64, size: usize) -> Option<usize> {
    if at < 0 {
        size.checked_sub(usize::try_from(at.unsigned_abs()).ok()?)
    } else {
        usize::try_from(at).ok()
    }
}

fn holds(cmp: Cmp, a: &Value, b: &Value) -> Option<bool> {
    let ordered = |wants: fn(Ordering) -> bool| compare(a, b).map(|o| o.is_some_and(wants));
    match cmp {
        Cmp::Eq => equals(a, b),
        Cmp::Ne => equals(a, b).map(|same| !same),
        Cmp::Lt => ordered(Ordering::is_lt),
        Cmp::Le => ordered(Ordering::is_le),
        Cmp::Gt => ordered(Ordering::is_gt),
        Cmp::Ge => ordered(Ordering::is_ge),
    }
}

pub(crate) fn not_a_node(span: Span, value: &Value) -> Box<Problem> {
    Problem::mistake(
        span,
        format!("A node is needed here, and this is {}.", value.sort()),
    )
}
