//! What each function makes of its values. Nothing in gives nothing back;
//! a value a function cannot work with is a mistake with its range.
//!
//! **What each is charged.** A function that walks a text says how long it is
//! before it does ([`Meter::walk`](crate::budget::Meter::walk)), one that goes
//! through a list or a map takes a step for each thing in it
//! ([`Run::gathered`], [`Run::mapped`]), and the others look at one value
//! whatever its size.

use crate::budget::{heap, Filling};
use crate::eval::Run;
use crate::functions::Func;
use crate::plan::Ex;
use crate::problem::{Fallible, Problem, Span};
use crate::time::{zone_minutes, Duration, Moment};
use crate::value::{map_weight, Text, Value, LASTING, LIST, TEXT, VALUE};

/// The longest a date is written here, its clock's offset included.
pub(crate) const LONGEST_DATE: usize = 32;

/// What a date can be made from.
const DATE_PARTS: [&str; 10] = [
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "millisecond",
    "timezone",
    "epochSeconds",
    "epochMillis",
];

/// A function's values, with where each is written.
struct Given<'v> {
    args: &'v [Ex],
    values: &'v [Value],
}

impl<'v> Given<'v> {
    fn get(&self, at: usize) -> &'v Value {
        self.values.get(at).unwrap_or(&Value::Null)
    }

    fn span(&self, at: usize) -> Span {
        self.args.get(at).map_or(Span::default(), |a| a.span)
    }

    fn wrong(&self, at: usize, says: &str) -> Box<Problem> {
        let sort = self.get(at).sort();
        Problem::mistake(self.span(at), format!("{says}, and this is {sort}."))
    }

    fn text(&self, at: usize) -> Fallible<&'v str> {
        match self.get(at) {
            Value::Text(text) => Ok(text),
            _ => Err(self.wrong(at, "This takes a text")),
        }
    }

    #[allow(clippy::cast_precision_loss)] // What Cypher does with a large whole number too.
    fn number(&self, at: usize) -> Fallible<f64> {
        match self.get(at) {
            Value::Int(n) => Ok(*n as f64),
            Value::Float(n) => Ok(*n),
            _ => Err(self.wrong(at, "This takes a number")),
        }
    }

    fn whole(&self, at: usize) -> Fallible<i64> {
        match self.get(at) {
            Value::Int(n) => Ok(*n),
            _ => Err(self.wrong(at, "This takes a whole number")),
        }
    }

    /// A count of letters: whole and not below 0.
    fn letters(&self, at: usize) -> Fallible<usize> {
        usize::try_from(self.whole(at)?)
            .map_err(|_| Problem::mistake(self.span(at), "This cannot be less than 0."))
    }

    fn list(&self) -> Fallible<&'v [Value]> {
        match self.get(0) {
            Value::List(list) => Ok(list.items()),
            _ => Err(self.wrong(0, "This takes a list")),
        }
    }
}

/// The nearest whole number within an `i64`; nothing for one past it.
#[allow(clippy::cast_possible_truncation)]
fn to_whole(n: f64) -> Value {
    if n.is_finite() && n.abs() < 9_223_372_036_854_775_808.0 {
        Value::Int(n as i64)
    } else {
        Value::Null
    }
}

impl Run<'_> {
    // ── what takes memory ──────────────────────────────────────────────

    /// The text `make` makes, of at most `room` bytes.
    pub(crate) fn text(
        &mut self,
        room: usize,
        span: Span,
        make: impl FnOnce() -> String,
    ) -> Fallible<Value> {
        let mut weight = self.meter.take(TEXT.saturating_add(heap(room)), span)?;
        self.meter.walk(room, span)?;
        let text = make().into_boxed_str();
        self.meter.less(&mut weight, TEXT + heap(text.len()));
        Ok(Value::Text(Text::new(text, weight)))
    }

    /// A length of time.
    pub(crate) fn lasting(&self, duration: Duration, span: Span) -> Fallible<Value> {
        Ok(Value::duration(duration, self.meter.take(LASTING, span)?))
    }

    /// `size` things in a list.
    pub(crate) fn gathered(
        &mut self,
        size: usize,
        span: Span,
        items: impl Iterator<Item = Value>,
    ) -> Fallible<Value> {
        let room = heap(size.saturating_mul(VALUE)).saturating_add(LIST);
        let weight = self.meter.take(room, span)?;
        self.meter.step(size, span)?;
        let mut all = Vec::with_capacity(size);
        all.extend(items.take(size));
        self.made(Value::list(all, weight), span)
    }

    /// A list filled a thing at a time.
    pub(crate) fn filled(&mut self, filling: Filling, span: Span) -> Fallible<Value> {
        let Filling { items, mut weight } = filling;
        self.meter.more(&mut weight, LIST, span)?;
        self.made(Value::list(items, weight), span)
    }

    /// A map of `size` entries at most.
    pub(crate) fn mapped(
        &mut self,
        size: usize,
        span: Span,
        entries: impl Iterator<Item = (Text, Value)>,
    ) -> Fallible<Value> {
        let weight = self.meter.take(map_weight(size), span)?;
        self.meter.step(size, span)?;
        let mut all = Vec::with_capacity(size);
        all.extend(entries.take(size));
        self.made(Value::map(all, weight), span)
    }

    /// `value`, unless it goes too deep to be taken apart again, or would be
    /// more than the query may hold were everything in it written out.
    pub(crate) fn made(&self, value: Value, span: Span) -> Fallible<Value> {
        if value.size() > self.meter.budget.bytes {
            return Err(self.meter.too_much(span));
        }
        if value.too_deep() {
            return Err(Problem::mistake(
                span,
                "Lists and maps cannot go that deep.",
            ));
        }
        Ok(value)
    }

    // ── functions ──────────────────────────────────────────────────────

    pub(crate) fn call(
        &mut self,
        func: Func,
        args: &[Ex],
        values: &[Value],
        span: Span,
    ) -> Fallible<Value> {
        let given = Given { args, values };
        match func {
            Func::Coalesce => {
                let first = values.iter().find(|v| !v.is_null());
                return Ok(first.cloned().unwrap_or(Value::Null));
            }
            Func::Exists => return Ok(Value::Bool(!given.get(0).is_null())),
            _ if values.iter().any(Value::is_null) => return Ok(Value::Null),
            _ => {}
        }
        match func {
            Func::Id
            | Func::Labels
            | Func::Type
            | Func::StartNode
            | Func::EndNode
            | Func::Properties
            | Func::Keys
            | Func::Nodes
            | Func::Relationships
            | Func::Length => self.of_things(func, &given, span),
            Func::Size
            | Func::IsEmpty
            | Func::Head
            | Func::Last
            | Func::Tail
            | Func::Reverse
            | Func::Range
            | Func::Split => self.of_lists(func, &given, span),
            Func::ToLower
            | Func::ToUpper
            | Func::Trim
            | Func::LTrim
            | Func::RTrim
            | Func::Replace
            | Func::Substring
            | Func::Left
            | Func::Right
            | Func::ToText => self.of_texts(func, &given, span),
            Func::Date
            | Func::DateTime
            | Func::Timestamp
            | Func::Duration
            | Func::Between
            | Func::InDays => self.of_times(func, &given, span),
            Func::Rand => Ok(Value::Float(self.chance())),
            _ => {
                // A number or a yes or no may be written in a text.
                self.meter.walk(given.get(0).as_text().len(), span)?;
                of_numbers(func, &given, span)
            }
        }
    }

    #[inline(never)] // Kept off the stack of the evaluator, which calls itself.
    fn of_things(&mut self, func: Func, given: &Given<'_>, span: Span) -> Fallible<Value> {
        let graph = self.graph;
        let first = given.get(0);
        Ok(match (func, first) {
            (Func::Id, Value::Node(id)) => Value::Text(graph.node_key(*id)),
            (Func::Id, Value::Relation(id)) => Value::Text(graph.relation_key(*id)),
            (Func::Id, _) => {
                return Err(given.wrong(0, "Only a node or a relation has an id"));
            }
            (Func::Labels, Value::Node(id)) => {
                let kind = Value::Text(graph.kind_name(*id));
                self.gathered(1, span, std::iter::once(kind))?
            }
            (Func::Labels, _) => return Err(given.wrong(0, "Only a node has a kind")),
            (Func::Type, Value::Relation(id)) => Value::Text(graph.relation_name(*id)),
            (Func::Type, _) => return Err(given.wrong(0, "Only a relation has a type")),
            (Func::StartNode, Value::Relation(id)) => Value::Node(graph.ends(*id).0),
            (Func::EndNode, Value::Relation(id)) => Value::Node(graph.ends(*id).1),
            (Func::StartNode | Func::EndNode, _) => {
                return Err(given.wrong(0, "Only a relation has two ends"));
            }
            (Func::Properties, Value::Map(_)) => first.clone(),
            (Func::Properties, Value::Node(_) | Value::Relation(_)) => {
                let (size, props) = graph.props(first);
                self.mapped(size, span, props)?
            }
            (Func::Keys, Value::Node(_) | Value::Relation(_) | Value::Map(_)) => {
                let (size, props) = graph.props(first);
                let _room = self.meter.take(heap(size * size_of::<Text>()), span)?;
                self.meter.step(size, span)?;
                let mut keys: Vec<Text> = props.map(|(key, _)| key).collect();
                keys.sort();
                self.gathered(keys.len(), span, keys.into_iter().map(Value::Text))?
            }
            (Func::Properties | Func::Keys, _) => {
                return Err(given.wrong(0, "Only a node, a relation or a map has properties"));
            }
            (Func::Nodes, Value::Path(path)) => {
                let nodes = path.nodes.iter().map(|n| Value::Node(*n));
                self.gathered(path.nodes.len(), span, nodes)?
            }
            (Func::Relationships, Value::Path(path)) => {
                let relations = path.relations.iter().map(|r| Value::Relation(*r));
                self.gathered(path.relations.len(), span, relations)?
            }
            (Func::Length, Value::Path(path)) => count(path.relations.len()),
            (Func::Length, Value::List(_) | Value::Text(_)) => {
                return Err(given.wrong(0, "`length` counts a path's relations; use `size`"));
            }
            _ => return Err(given.wrong(0, "This takes a path")),
        })
    }

    #[inline(never)]
    fn of_lists(&mut self, func: Func, given: &Given<'_>, span: Span) -> Fallible<Value> {
        let first = given.get(0);
        Ok(match func {
            Func::Size => match first {
                Value::List(list) => count(list.items().len()),
                Value::Text(text) => {
                    self.meter.walk(text.len(), span)?;
                    count(text.chars().count())
                }
                Value::Map(map) => count(map.len()),
                _ => return Err(given.wrong(0, "This counts a list or a text")),
            },
            Func::IsEmpty => Value::Bool(match first {
                Value::List(list) => list.items().is_empty(),
                Value::Text(text) => text.is_empty(),
                Value::Map(map) => map.len() == 0,
                _ => return Err(given.wrong(0, "This counts a list or a text")),
            }),
            Func::Head => given.list()?.first().cloned().unwrap_or(Value::Null),
            Func::Last => given.list()?.last().cloned().unwrap_or(Value::Null),
            Func::Tail => {
                let tail = given.list()?.get(1..).unwrap_or_default();
                self.gathered(tail.len(), span, tail.iter().cloned())?
            }
            Func::Reverse => match first {
                Value::List(list) => {
                    let items = list.items();
                    self.gathered(items.len(), span, items.iter().rev().cloned())?
                }
                Value::Text(text) => self.text(text.len(), span, || {
                    let mut back = String::with_capacity(text.len());
                    back.extend(text.chars().rev());
                    back
                })?,
                _ => return Err(given.wrong(0, "This takes a list or a text")),
            },
            Func::Range => self.range(given, span)?,
            _ => {
                let (of, by) = (given.text(0)?, given.text(1)?);
                self.meter.walk(of.len().saturating_add(by.len()), span)?;
                let mut parts = Filling::default();
                let mut piece = [0; 4];
                if by.is_empty() {
                    for c in of.chars() {
                        let part = c.encode_utf8(&mut piece);
                        let part = self.text(part.len(), span, || part.to_owned())?;
                        parts.push(&self.meter, part, span)?;
                    }
                } else {
                    for part in of.split(by) {
                        self.meter.step(1, span)?;
                        let part = self.text(part.len(), span, || part.to_owned())?;
                        parts.push(&self.meter, part, span)?;
                    }
                }
                self.filled(parts, span)?
            }
        })
    }

    #[inline(never)]
    fn of_texts(&mut self, func: Func, given: &Given<'_>, span: Span) -> Fallible<Value> {
        if func == Func::ToText {
            return match given.get(0) {
                Value::Text(_) => Ok(given.get(0).clone()),
                Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Duration(_) => {
                    let words = given.get(0).to_text(self.graph);
                    self.text(words.len(), span, || words)
                }
                _ => Err(given.wrong(0, "This takes a number, a date or a yes or no")),
            };
        }
        let of = given.text(0)?;
        // What it makes may be nothing, but all of it is walked.
        self.meter.walk(of.len(), span)?;
        // The bytes `skip` letters come to, and those after them.
        let from = |skip: usize| of.char_indices().nth(skip).map_or(of.len(), |(at, _)| at);
        match func {
            // A letter in another case may take up to three times its bytes,
            // and a text grows by doubling.
            Func::ToLower => self.text(of.len() * 4, span, || of.to_lowercase()),
            Func::ToUpper => self.text(of.len() * 4, span, || of.to_uppercase()),
            Func::Trim => self.text(of.len(), span, || of.trim().to_owned()),
            Func::LTrim => self.text(of.len(), span, || of.trim_start().to_owned()),
            Func::RTrim => self.text(of.len(), span, || of.trim_end().to_owned()),
            Func::Replace => {
                let (search, with) = (given.text(1)?, given.text(2)?);
                if search.is_empty() {
                    return Ok(given.get(0).clone());
                }
                self.meter.walk(search.len(), span)?;
                let times = of.matches(search).count();
                let room = times.saturating_mul(with.len()).saturating_add(of.len());
                self.text(room, span, || of.replace(search, with))
            }
            Func::Substring => {
                let start = from(given.letters(1)?);
                let end = if given.values.len() > 2 {
                    from(given.letters(1)?.saturating_add(given.letters(2)?))
                } else {
                    of.len()
                };
                self.text(end - start, span, || of[start..end].to_owned())
            }
            Func::Left => {
                let end = from(given.letters(1)?);
                self.text(end, span, || of[..end].to_owned())
            }
            _ => {
                let start = match given.letters(1)? {
                    0 => of.len(),
                    take => (of.char_indices().rev())
                        .nth(take - 1)
                        .map_or(0, |(at, _)| at),
                };
                self.text(of.len() - start, span, || of[start..].to_owned())
            }
        }
    }

    #[inline(never)]
    fn of_times(&mut self, func: Func, given: &Given<'_>, span: Span) -> Fallible<Value> {
        let first = given.get(0);
        for value in given.values {
            self.meter.walk(value.as_text().len(), span)?;
        }
        let length = match func {
            Func::Timestamp => return Ok(Value::Int(self.meter.budget.now_ms)),
            Func::Date | Func::DateTime => {
                let Some(moment) = self.moment(given)? else {
                    return Ok(Value::Null);
                };
                return self.text(LONGEST_DATE, span, || {
                    if func == Func::Date {
                        moment.date_text()
                    } else {
                        let ms = moment.ms.or(Some(0));
                        Moment { ms, ..moment }.text()
                    }
                });
            }
            Func::Duration => match first {
                Value::Duration(_) => return Ok(first.clone()),
                Value::Text(text) => match Duration::parse(text) {
                    Some(duration) => duration,
                    None => return Ok(Value::Null),
                },
                Value::Map(map) => {
                    let mut sum = Duration::default();
                    for (unit, value) in map.iter().filter(|(_, v)| !v.is_null()) {
                        let n = match value {
                            Value::Int(n) => *n,
                            _ => {
                                let says = "The units of a length of time are whole numbers.";
                                return Err(Problem::mistake(given.span(0), says));
                            }
                        };
                        let more = Duration::of(unit, n).and_then(|d| sum.plus(d));
                        sum = more.ok_or_else(|| {
                            Problem::mistake(
                                given.span(0),
                                format!("`{}` is not a unit of time: use `years`, `months`, `weeks`, `days`, `hours`, `minutes` or `seconds`.", &**unit),
                            )
                        })?;
                    }
                    sum
                }
                _ => return Err(given.wrong(0, "This takes a text such as `'P30D'` or a map")),
            },
            _ => {
                let ends = (Moment::parse(given.text(0)?), Moment::parse(given.text(1)?));
                let (Some(from), Some(to)) = ends else {
                    return Ok(Value::Null);
                };
                if func == Func::Between {
                    from.until(to)
                } else {
                    from.days_until(to)
                }
            }
        };
        self.lasting(length, span)
    }

    fn range(&mut self, given: &Given<'_>, span: Span) -> Fallible<Value> {
        let (from, to) = (given.whole(0)?, given.whole(1)?);
        let step = if given.values.len() > 2 {
            given.whole(2)?
        } else {
            1
        };
        if step == 0 {
            return Err(Problem::mistake(
                given.span(2),
                "A step of 0 never arrives.",
            ));
        }
        let (from, to, by) = (i128::from(from), i128::from(to), i128::from(step));
        let many = if (to - from) * by.signum() < 0 {
            0
        } else {
            (to - from) / by + 1
        };
        // Counted before it is made, so a range without end is never begun.
        let items = (0..many)
            .filter_map(|i| i64::try_from(from + i * by).ok())
            .map(Value::Int);
        self.gathered(usize::try_from(many).unwrap_or(usize::MAX), span, items)
    }

    /// The moment `date` and `datetime` are given: now, a text, or a map of
    /// its parts.
    fn moment(&self, given: &Given<'_>) -> Fallible<Option<Moment>> {
        let map = match given.values.first() {
            None => return Ok(Some(Moment::at(self.meter.budget.now_ms))),
            Some(Value::Text(text)) => return Ok(Moment::parse(text)),
            Some(Value::Map(map)) => map,
            Some(_) => {
                return Err(given.wrong(0, "This takes a text such as `'2026-12-22'` or a map"));
            }
        };
        // A part left unread would answer another day than was asked for.
        let known = |name: &Text| DATE_PARTS.contains(&&**name);
        if let Some((name, _)) = map.iter().find(|(name, _)| !known(name)) {
            return Err(Problem::mistake(
                given.span(0),
                format!(
                    "A date is not made from its `{name}` here: {} are known.",
                    DATE_PARTS.join(", ")
                ),
            ));
        }
        let part = |name: &str| match map.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Int(n)) => Ok(Some(*n)),
            Some(_) => Err(Problem::mistake(
                given.span(0),
                "The parts of a date are whole numbers.",
            )),
        };
        if let Some(ms) = part("epochMillis")? {
            return Ok(Some(Moment::at(ms)));
        }
        if let Some(seconds) = part("epochSeconds")? {
            return Ok(Some(Moment::at(seconds.saturating_mul(1000))));
        }
        let Some(year) = part("year")? else {
            return Err(Problem::mistake(given.span(0), "A date needs its `year`."));
        };
        let mut seconds = 0;
        for (name, most) in [("hour", 24), ("minute", 60), ("second", 60)] {
            let n = part(name)?.unwrap_or(0);
            if !(0..most).contains(&n) {
                return Ok(None);
            }
            seconds = seconds * 60 + n;
        }
        let zone = match map.get("timezone") {
            None | Some(Value::Null) => 0,
            Some(zone) => zone_minutes(zone.as_text())
                .filter(|_| matches!(zone, Value::Text(_)))
                .ok_or_else(|| {
                    let says = "A time zone is written as its distance from UTC, as in `'+02:00'`.";
                    Problem::mistake(given.span(0), says)
                })?,
        };
        let ms = seconds * 1000 + part("millisecond")?.unwrap_or(0).clamp(0, 999);
        let (month, day) = (part("month")?.unwrap_or(1), part("day")?.unwrap_or(1));
        let moment = Moment::new(year, month, day, Some(ms));
        Ok(moment.map(|moment| Moment { zone, ..moment }))
    }
}

#[inline(never)]
fn of_numbers(func: Func, given: &Given<'_>, span: Span) -> Fallible<Value> {
    let first = given.get(0);
    let real = |f: fn(f64) -> f64| Ok(Value::Float(f(given.number(0)?)));
    Ok(match func {
        Func::ToInteger => match first {
            Value::Int(_) => first.clone(),
            Value::Float(n) => to_whole(*n),
            Value::Bool(b) => Value::Int(i64::from(*b)),
            Value::Text(text) => {
                let text = text.trim();
                text.parse()
                    .map(Value::Int)
                    .unwrap_or_else(|_| text.parse::<f64>().map_or(Value::Null, to_whole))
            }
            _ => return Err(given.wrong(0, "This takes a number or a text")),
        },
        Func::ToFloat => match first {
            Value::Text(text) => {
                let n = text.trim().parse().ok().filter(|n: &f64| n.is_finite());
                n.map_or(Value::Null, Value::Float)
            }
            _ => Value::Float(given.number(0)?),
        },
        Func::ToBoolean => match first {
            Value::Bool(_) => first.clone(),
            Value::Int(n) => Value::Bool(*n != 0),
            Value::Text(text) if text.trim().eq_ignore_ascii_case("true") => Value::Bool(true),
            Value::Text(text) if text.trim().eq_ignore_ascii_case("false") => Value::Bool(false),
            Value::Text(_) => Value::Null,
            _ => return Err(given.wrong(0, "This takes a yes or no or a text")),
        },
        Func::Abs => match first {
            Value::Int(n) => Value::Int(n.checked_abs().ok_or_else(|| too_large(span))?),
            _ => Value::Float(given.number(0)?.abs()),
        },
        Func::Sign => {
            let n = given.number(0)?;
            Value::Int(i64::from(n > 0.0) - i64::from(n < 0.0))
        }
        Func::Round => {
            let n = given.number(0)?;
            let places = if given.values.len() > 1 {
                given.whole(1)?.clamp(0, 15)
            } else {
                0
            };
            let scale = 10_f64.powi(i32::try_from(places).unwrap_or(0));
            // A half goes up, as in Neo4j.
            let rounded = (n * scale + 0.5).floor() / scale;
            Value::Float(if rounded.is_finite() { rounded } else { n })
        }
        Func::Ceil => return real(f64::ceil),
        Func::Floor => return real(f64::floor),
        Func::Sqrt => return real(f64::sqrt),
        Func::Exp => return real(f64::exp),
        Func::Log => return real(f64::ln),
        Func::Log10 => return real(f64::log10),
        Func::Sin => return real(f64::sin),
        Func::Cos => return real(f64::cos),
        Func::Tan => return real(f64::tan),
        Func::Asin => return real(f64::asin),
        Func::Acos => return real(f64::acos),
        Func::Atan => return real(f64::atan),
        Func::Atan2 => Value::Float(given.number(0)?.atan2(given.number(1)?)),
        Func::Pi => Value::Float(std::f64::consts::PI),
        Func::E => Value::Float(std::f64::consts::E),
        // The parser and the checks leave no other function here.
        _ => Value::Null,
    })
}

fn count(n: usize) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

pub(crate) fn too_large(span: Span) -> Box<Problem> {
    Problem::mistake(span, "This number is too large.")
}
