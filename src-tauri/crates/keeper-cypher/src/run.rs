//! A plan's clauses at work. Each takes a row, changes it in place and hands
//! it to the next; the next answers whether it wants another. Only sorting,
//! grouping and `DISTINCT` keep rows, and each one kept is counted, with the
//! memory it takes, before it is kept.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::budget::{Filling, Weight, LOOK};
use crate::check::Checked;
use crate::eval::Run;
use crate::functions::Agg;
use crate::plan::{Branch, Ex, Op, Plan, Slot, Sum};
use crate::problem::{Fallible, Problem, Span};
use crate::procedures::{database, Room, Unanswered};
use crate::value::{order, Key, Value, VALUE};

/// Where a finished row goes; `false` when no more are wanted.
pub(crate) type Sink<'s> = dyn FnMut(&mut Run<'_>, &mut [Value]) -> Fallible<bool> + 's;
/// Where a query's answer goes, a row at a time.
pub(crate) type Answers<'s> =
    dyn FnMut(&mut Run<'_>, &mut [Value], Vec<Value>) -> Fallible<bool> + 's;

/// About what a kept row takes beside its values: its place in a table that
/// is never full, and the list of them.
const ROW: usize = 160;
/// About what an aggregate takes in each group: a list of them is never
/// full either, and one that counts each value once holds another.
const TOTAL: usize = 2 * size_of::<Total>();

/// What a clause keeps between rows, and what that takes.
struct Held {
    kept: Kept,
    weight: Weight,
}

enum Kept {
    Nothing,
    Seen(HashSet<Key>),
    Groups(HashMap<Key, usize>, Vec<(Vec<Value>, Vec<Total>)>),
    Rows(Vec<Sorted>, Option<usize>),
    /// Rows still to pass over or to take.
    Left(Option<u64>),
}

/// A row waiting for its place: what it is sorted by, and what is kept.
struct Sorted {
    by: Vec<Value>,
    kept: Vec<Value>,
}

/// One branch of a plan at work.
pub(crate) struct Pipe<'p, 's> {
    pub ops: &'p [Op],
    held: Vec<Held>,
    sink: &'s mut Sink<'s>,
}

/// An answer: its columns and rows.
#[derive(Clone, Debug)]
pub struct Table {
    pub columns: Vec<String>,
    /// One value a column in every row.
    pub rows: Vec<Vec<Value>>,
    /// There are more rows than the budget lets out, or larger ones.
    pub truncated: bool,
}

/// Run a checked query.
pub(crate) fn answer(run: &mut Run<'_>, checked: &Checked) -> Fallible<Table> {
    let mut row = vec![Value::Null; checked.width];
    let mut rows = Vec::new();
    let mut truncated = false;
    let most = run.meter.budget.answers;
    let last = checked.last;
    // An answer is printed, so what is shared in it counts every time.
    let mut printed = 0_usize;
    run.rows_of(&checked.plan, &mut row, last, &mut |run, _, out| {
        if rows.len() >= most {
            truncated = true;
            return Ok(false);
        }
        let size = out.iter().map(Value::size).fold(ROW, usize::saturating_add);
        printed = printed.saturating_add(size);
        if printed > run.meter.budget.printed {
            if rows.is_empty() {
                return Err(run.meter.too_large(last));
            }
            truncated = true;
            return Ok(false);
        }
        rows.push(out);
        Ok(true)
    })
    .map_err(|problem| problem.met_at(last))?;
    Ok(Table {
        columns: checked.plan.columns.clone(),
        rows,
        truncated,
    })
}

impl Run<'_> {
    /// Hand every row `plan` answers over `row` to `to`, until it wants no
    /// more.
    pub(crate) fn rows_of(
        &mut self,
        plan: &Plan,
        row: &mut [Value],
        span: Span,
        to: &mut Answers<'_>,
    ) -> Fallible<()> {
        let mut seen: HashSet<Key> = HashSet::new();
        let mut weight = Weight::default();
        let mut more = true;
        for branch in &plan.branches {
            if !more {
                break;
            }
            let distinct = plan.distinct;
            let (seen, weight, more) = (&mut seen, &mut weight, &mut more);
            let to = &mut *to;
            self.branch(branch, row, &mut |run, row| {
                let out: Vec<Value> = branch.out.iter().map(|slot| row[*slot].clone()).collect();
                if distinct {
                    let key = Key(out.clone());
                    if !run.is_new(seen, weight, key, span)? {
                        return Ok(true);
                    }
                }
                *more = to(run, row, out)?;
                Ok(*more)
            })?;
        }
        Ok(())
    }

    fn branch<'s>(
        &mut self,
        branch: &Branch,
        row: &mut [Value],
        sink: &'s mut Sink<'s>,
    ) -> Fallible<()> {
        let held = branch
            .ops
            .iter()
            .map(|op| match op {
                Op::Distinct(..) => Kept::Seen(HashSet::new()),
                Op::Group { .. } => Kept::Groups(HashMap::new(), Vec::new()),
                Op::Sort { .. } => Kept::Rows(Vec::new(), None),
                Op::Skip(_) | Op::Limit(_) => Kept::Left(None),
                _ => Kept::Nothing,
            })
            .map(|kept| Held {
                kept,
                weight: Weight::default(),
            })
            .collect();
        let mut pipe = Pipe {
            ops: &branch.ops,
            held,
            sink,
        };
        self.push(&mut pipe, 0, row)?;
        for at in 0..branch.ops.len() {
            self.finish(&mut pipe, at, row)?;
        }
        Ok(())
    }

    /// Give clause `at` a row. `false` when nothing after it wants more.
    pub(crate) fn push(
        &mut self,
        pipe: &mut Pipe<'_, '_>,
        at: usize,
        row: &mut [Value],
    ) -> Fallible<bool> {
        let ops = pipe.ops;
        let Some(op) = ops.get(at) else {
            return (pipe.sink)(self, row);
        };
        match op {
            Op::Match { span, .. } => self
                .find(pipe, at, row)
                .map_err(|problem| problem.met_at(*span)),
            Op::Unwind { list, slot } => {
                let value = self.eval(list, row)?;
                let items = match &value {
                    Value::Null => return Ok(true),
                    Value::List(list) => list.items(),
                    one => std::slice::from_ref(one),
                };
                for item in items {
                    self.meter.step(1, list.span)?;
                    row[*slot] = item.clone();
                    let more = self.push(pipe, at + 1, row);
                    if !more.map_err(|problem| problem.met_at(list.span))? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Op::Filter(ex) => {
                if self.truth(ex, row)? == Some(true) {
                    self.push(pipe, at + 1, row)
                } else {
                    Ok(true)
                }
            }
            Op::Project(items) => {
                self.project(items, row)?;
                self.push(pipe, at + 1, row)
            }
            Op::Distinct(slots, span) => {
                let key = Key(slots.iter().map(|slot| row[*slot].clone()).collect());
                let held = &mut pipe.held[at];
                if let Kept::Seen(seen) = &mut held.kept {
                    if !self.is_new(seen, &mut held.weight, key, *span)? {
                        return Ok(true);
                    }
                }
                self.push(pipe, at + 1, row)
            }
            Op::Group { keys, sums, span } => {
                self.group(&mut pipe.held[at], keys, sums, *span, row)?;
                Ok(true)
            }
            Op::Sort { .. } => {
                self.sort(&mut pipe.held[at], op, row)?;
                Ok(true)
            }
            Op::Skip(ex) => {
                let left = self.left(&mut pipe.held[at].kept, ex, row)?;
                if *left > 0 {
                    *left -= 1;
                    return Ok(true);
                }
                self.push(pipe, at + 1, row)
            }
            Op::Limit(ex) => {
                let left = self.left(&mut pipe.held[at].kept, ex, row)?;
                if *left == 0 {
                    return Ok(false);
                }
                *left -= 1;
                let more = *left > 0;
                Ok(self.push(pipe, at + 1, row)? && more)
            }
            Op::Call {
                name,
                values,
                yields,
                named,
                span,
            } => {
                let mut given = Vec::new();
                for value in values {
                    given.push(self.eval(value, row)?);
                }
                // The clock is read before each, and after one that is not
                // the crate's: what it does is its own.
                self.meter.step(LOOK, *span)?;
                let (rows, ours) = match database(name, self.graph) {
                    Some(rows) => {
                        // The graph's names are looked for in all of it.
                        self.meter.step(self.graph.len(), *span)?;
                        (rows, true)
                    }
                    None => {
                        let room = Room::of(&self.meter);
                        let rows = self.procedures.call(name, &given, self.graph, &room);
                        // Out of time, whatever it answers.
                        self.meter.look(*span)?;
                        let rows = rows.map_err(|why| match why {
                            Unanswered::Refused(refusal) => refusal.placed(*named, values),
                            Unanswered::NoRoom => self.meter.too_much(*span),
                        })?;
                        (rows, false)
                    }
                };
                let size = ROW + yields.len() * VALUE;
                let texts: usize = match ours {
                    true => 0,
                    false => rows.iter().flatten().map(Value::weight).sum(),
                };
                let held = rows.len().saturating_mul(size).saturating_add(texts);
                let _weight = self.meter.take(held, *span)?;
                for found in rows {
                    self.meter.step(1, *span)?;
                    for (column, slot) in yields {
                        row[*slot] = match found.get(*column) {
                            // A name of the graph's is there before the query
                            // is; another text is the query's to hold.
                            Some(Value::Text(text)) if !ours => {
                                self.text(text.len(), *span, || String::from(&**text))?
                            }
                            value => value.cloned().unwrap_or(Value::Null),
                        };
                    }
                    if !self.push(pipe, at + 1, row)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Op::Sub { plan, into, span } => {
                let mut more = true;
                self.rows_of(plan, row, *span, &mut |run, row, out| {
                    run.meter.step(1, *span)?;
                    for (slot, value) in into.iter().zip(out) {
                        row[*slot] = value;
                    }
                    more = run.push(pipe, at + 1, row)?;
                    Ok(more)
                })?;
                Ok(more)
            }
        }
    }

    /// No more rows come to clause `at`: hand on what it kept.
    fn finish(&mut self, pipe: &mut Pipe<'_, '_>, at: usize, row: &mut [Value]) -> Fallible<()> {
        let ops = pipe.ops;
        let kept = std::mem::replace(&mut pipe.held[at].kept, Kept::Nothing);
        // Given back when all of it is handed on.
        let _weight = std::mem::take(&mut pipe.held[at].weight);
        match (&ops[at], kept) {
            (Op::Group { keys, sums, span }, Kept::Groups(_, mut groups)) => {
                // Without keys everything is one group, even nothing.
                if keys.is_empty() && groups.is_empty() {
                    groups.push((
                        Vec::new(),
                        sums.iter().map(|(_, s)| Total::new(s)).collect(),
                    ));
                }
                for (values, totals) in groups {
                    self.meter.step(1, *span)?;
                    for ((slot, _), value) in keys.iter().zip(values) {
                        row[*slot] = value;
                    }
                    for ((slot, sum), total) in sums.iter().zip(totals) {
                        row[*slot] = self.total(total, sum)?;
                    }
                    if !self.push(pipe, at + 1, row)? {
                        break;
                    }
                }
            }
            (Op::Sort { by, keep, span, .. }, Kept::Rows(rows, most)) => {
                for sorted in self.in_order(rows, by, most, *span)? {
                    self.meter.step(1, *span)?;
                    for (slot, value) in keep.iter().zip(sorted.kept) {
                        row[*slot] = value;
                    }
                    if !self.push(pipe, at + 1, row)? {
                        break;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn project(&mut self, items: &[(Slot, Ex)], row: &mut [Value]) -> Fallible<()> {
        for (slot, ex) in items {
            row[*slot] = self.eval(ex, row)?;
        }
        Ok(())
    }

    /// The rows a `SKIP` or `LIMIT` still counts; its number is read once.
    fn left<'k>(
        &mut self,
        kept: &'k mut Kept,
        ex: &Ex,
        row: &mut [Value],
    ) -> Fallible<&'k mut u64> {
        if !matches!(kept, Kept::Left(Some(_))) {
            *kept = Kept::Left(Some(self.number(ex, row)?));
        }
        match kept {
            Kept::Left(Some(left)) => Ok(left),
            _ => Err(Problem::mistake(
                ex.span,
                "This takes a whole number from 0.",
            )),
        }
    }

    fn number(&mut self, ex: &Ex, row: &mut [Value]) -> Fallible<u64> {
        match self.eval(ex, row)? {
            Value::Int(n) => u64::try_from(n).ok(),
            _ => None,
        }
        .ok_or_else(|| Problem::mistake(ex.span, "This takes a whole number from 0."))
    }

    /// Whether `key` is seen for the first time; it is then kept.
    fn is_new(
        &mut self,
        seen: &mut HashSet<Key>,
        weight: &mut Weight,
        key: Key,
        span: Span,
    ) -> Fallible<bool> {
        self.read_whole(&key.0)?;
        if seen.contains(&key) {
            return Ok(false);
        }
        self.meter.keep(weight, ROW + key.0.len() * VALUE, span)?;
        Ok(seen.insert(key))
    }

    /// Everything in `values` is about to be read, to be put in order or
    /// told apart.
    fn read_whole(&mut self, values: &[Value]) -> Fallible<()> {
        let reading = values.iter().map(Value::reading);
        // Not this clause's doing, but that of the one the rows come from.
        self.meter.step(1, Span::default())?;
        self.meter
            .walk(reading.fold(0, usize::saturating_add), Span::default())
    }

    /// The rows by their place in the order `by` asks for, the first `most`
    /// of them; those that stand alike stay as they came. The sort is the
    /// crate's own (by merging) because every look at two rows is charged,
    /// and one of the library's cannot be stopped.
    fn in_order(
        &mut self,
        rows: Vec<Sorted>,
        by: &[(Ex, bool)],
        most: Option<usize>,
        span: Span,
    ) -> Fallible<Vec<Sorted>> {
        // Two lists of places, and the rows are moved to a new one.
        let room = 2 * size_of::<usize>() + size_of::<Sorted>();
        let _room = self.meter.take(rows.len() * room, span)?;
        let mut places: Vec<usize> = (0..rows.len()).collect();
        let mut merged: Vec<usize> = Vec::with_capacity(rows.len());
        let mut run = 1;
        while run < rows.len() {
            merged.clear();
            for two in places.chunks(2 * run) {
                let (mut left, mut right) = two.split_at(run.min(two.len()));
                while let ([a, after_a @ ..], [b, after_b @ ..]) = (left, right) {
                    if self.before(&rows[*b], &rows[*a], by, span)? {
                        merged.push(*b);
                        right = after_b;
                    } else {
                        merged.push(*a);
                        left = after_a;
                    }
                }
                merged.extend(left);
                merged.extend(right);
            }
            std::mem::swap(&mut places, &mut merged);
            run *= 2;
        }
        places.truncate(most.unwrap_or(usize::MAX));
        let mut rows: Vec<Option<Sorted>> = rows.into_iter().map(Some).collect();
        Ok(places.iter().filter_map(|at| rows[*at].take()).collect())
    }

    /// Whether row `a` stands before row `b`.
    fn before(&mut self, a: &Sorted, b: &Sorted, by: &[(Ex, bool)], span: Span) -> Fallible<bool> {
        for ((x, y), (_, down)) in a.by.iter().zip(&b.by).zip(by) {
            // Sixteen looks at two numbers are a step.
            self.meter.walk(16, span)?;
            self.compared(x, y, span)?;
            match order(x, y) {
                Ordering::Equal => {}
                turn => return Ok((turn == Ordering::Less) != *down),
            }
        }
        Ok(false)
    }

    fn group(
        &mut self,
        held: &mut Held,
        keys: &[(Slot, Ex)],
        sums: &[(Slot, Sum)],
        span: Span,
        row: &mut [Value],
    ) -> Fallible<()> {
        let mut values = Vec::with_capacity(keys.len());
        for (_, ex) in keys {
            values.push(self.eval(ex, row)?);
        }
        let Kept::Groups(places, groups) = &mut held.kept else {
            return Ok(());
        };
        self.read_whole(&values)?;
        let key = Key(values);
        let place = match places.get(&key) {
            Some(place) => *place,
            None => {
                let size = 2 * (ROW + keys.len() * VALUE) + sums.len() * TOTAL;
                self.meter.keep(&mut held.weight, size, span)?;
                groups.push((
                    key.0.clone(),
                    sums.iter().map(|(_, s)| Total::new(s)).collect(),
                ));
                places.insert(key, groups.len() - 1);
                groups.len() - 1
            }
        };
        for ((_, sum), total) in sums.iter().zip(&mut groups[place].1) {
            self.add(sum, total, &mut held.weight, row)?;
        }
        Ok(())
    }

    /// One more row of a group in one of its aggregates; `weight` is the
    /// clause's, for the values an aggregate keeps.
    fn add(
        &mut self,
        sum: &Sum,
        total: &mut Total,
        weight: &mut Weight,
        row: &mut [Value],
    ) -> Fallible<()> {
        let span = sum.span.0;
        let Some(value) = &sum.value else {
            if let Total::Count(n) = total {
                *n += 1;
            }
            return Ok(());
        };
        let value = self.eval(value, row)?;
        if value.is_null() {
            return Ok(());
        }
        if let Total::Distinct(seen, own, inner) = total {
            if !self.is_new(seen, own, Key(vec![value.clone()]), span)? {
                return Ok(());
            }
            return self.count_in(sum, inner, weight, value, row);
        }
        self.count_in(sum, total, weight, value, row)
    }

    fn count_in(
        &mut self,
        sum: &Sum,
        total: &mut Total,
        weight: &mut Weight,
        value: Value,
        row: &mut [Value],
    ) -> Fallible<()> {
        let span = sum.span.0;
        match total {
            Total::Count(n) => *n += 1,
            Total::Collect(all) => {
                self.meter.keep(weight, 0, span)?;
                self.meter.step(1, span)?;
                all.push(&self.meter, value, span)?;
            }
            Total::Whole(sum) => match value {
                Value::Int(n) => {
                    *sum = sum
                        .checked_add(n)
                        .ok_or_else(|| Problem::mistake(span, "This sum is too large."))?;
                }
                #[allow(clippy::cast_precision_loss)]
                other => *total = Total::Real(*sum as f64 + real(&other, span)?),
            },
            Total::Real(sum) => *sum += real(&value, span)?,
            Total::Mean {
                count,
                sum,
                mean,
                squares,
            } => {
                // The spread by Welford: exact enough however many there are.
                let n = real(&value, span)?;
                *count += 1.0;
                *sum += n;
                let away = n - *mean;
                *mean += away / *count;
                *squares += away * (n - *mean);
            }
            Total::Best(best) => {
                let better = if sum.agg == Agg::Min {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
                if let Some(best) = best {
                    self.compared(&value, best, span)?;
                }
                if best.as_ref().is_none_or(|b| order(&value, b) == better) {
                    *best = Some(value);
                }
            }
            Total::Share(all, share) => {
                real(&value, span)?;
                if share.is_none() {
                    let asked = match &sum.share {
                        Some(ex) => self.eval(ex, row)?,
                        None => Value::Null,
                    };
                    let asked = real(&asked, span)?;
                    if !(0.0..=1.0).contains(&asked) {
                        return Err(Problem::mistake(span, "The share is a number from 0 to 1."));
                    }
                    *share = Some(asked);
                }
                self.meter.keep(weight, 0, span)?;
                all.push(&self.meter, value, span)?;
            }
            Total::Distinct(..) => {}
        }
        Ok(())
    }

    /// What a group comes to.
    fn total(&mut self, total: Total, sum: &Sum) -> Fallible<Value> {
        Ok(match total {
            Total::Count(n) | Total::Whole(n) => Value::Int(n),
            Total::Collect(all) => self.filled(all, sum.span.0)?,
            Total::Real(n) => Value::Float(n),
            Total::Mean {
                count,
                sum: added,
                squares,
                ..
            } => match sum.agg {
                Agg::Avg if count == 0.0 => Value::Null,
                Agg::Avg => Value::Float(added / count),
                Agg::StDevP if count > 0.0 => Value::Float((squares / count).sqrt()),
                Agg::StDev if count > 1.0 => Value::Float((squares / (count - 1.0)).sqrt()),
                _ => Value::Float(0.0),
            },
            Total::Best(best) => best.unwrap_or(Value::Null),
            Total::Share(mut all, share) => {
                // Numbers alone, and no more of them than rows may be kept.
                let looks = all.items.len() * (all.items.len().max(1).ilog2() as usize + 1);
                self.meter.step(looks / 16, sum.span.0)?;
                all.items.sort_by(order);
                share_of(&all.items, share.unwrap_or(0.0), sum)?
            }
            Total::Distinct(_, _, inner) => self.total(*inner, sum)?,
        })
    }

    fn sort(&mut self, held: &mut Held, op: &Op, row: &mut [Value]) -> Fallible<()> {
        let Op::Sort {
            by,
            keep,
            most,
            last,
            span,
        } = op
        else {
            return Ok(());
        };
        let span = *span;
        let Kept::Rows(rows, need) = &mut held.kept else {
            return Ok(());
        };
        if rows.is_empty() && need.is_none() {
            *need = match most {
                Some((skip, limit)) => {
                    let skip = match skip {
                        Some(skip) => self.number(skip, row)?,
                        None => 0,
                    };
                    let limit = self.number(limit, row)?;
                    usize::try_from(skip.saturating_add(limit)).ok()
                }
                None if *last => Some(self.meter.budget.answers.saturating_add(1)),
                None => None,
            };
        }
        let mut values = Vec::with_capacity(by.len());
        for (ex, _) in by {
            values.push(self.eval(ex, row)?);
        }
        let size = ROW + (by.len() + keep.len()) * VALUE;
        self.meter.keep(&mut held.weight, size, span)?;
        rows.push(Sorted {
            by: values,
            kept: keep.iter().map(|slot| row[*slot].clone()).collect(),
        });
        if let Some(need) = *need {
            // Twice what is needed and some, so sorting is rare.
            if rows.len() > need.saturating_mul(2).saturating_add(256) {
                *rows = self.in_order(std::mem::take(rows), by, Some(need), span)?;
                self.meter.less(&mut held.weight, need * size);
                self.meter.fewer(&mut held.weight, need);
            }
        }
        Ok(())
    }
}

#[allow(clippy::cast_precision_loss)]
fn real(value: &Value, span: Span) -> Fallible<f64> {
    match value {
        Value::Int(n) => Ok(*n as f64),
        Value::Float(n) => Ok(*n),
        other => Err(Problem::mistake(
            span,
            format!(
                "This adds up numbers, and one of the values is {}.",
                other.sort()
            ),
        )),
    }
}

/// What an aggregate has so far.
enum Total {
    Count(i64),
    Collect(Filling),
    Whole(i64),
    Real(f64),
    Mean {
        count: f64,
        sum: f64,
        mean: f64,
        squares: f64,
    },
    Best(Option<Value>),
    Share(Filling, Option<f64>),
    Distinct(HashSet<Key>, Weight, Box<Total>),
}

impl Total {
    fn new(sum: &Sum) -> Self {
        let empty = match sum.agg {
            Agg::Count => Self::Count(0),
            Agg::Collect => Self::Collect(Filling::default()),
            Agg::Sum => Self::Whole(0),
            Agg::Avg | Agg::StDev | Agg::StDevP => Self::Mean {
                count: 0.0,
                sum: 0.0,
                mean: 0.0,
                squares: 0.0,
            },
            Agg::Min | Agg::Max => Self::Best(None),
            Agg::PercentileCont | Agg::PercentileDisc => Self::Share(Filling::default(), None),
        };
        if sum.distinct {
            Self::Distinct(HashSet::new(), Weight::default(), Box::new(empty))
        } else {
            empty
        }
    }
}

/// The number `share` of the way through `all`, which is in order.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn share_of(all: &[Value], share: f64, sum: &Sum) -> Fallible<Value> {
    let Some(last) = all.len().checked_sub(1) else {
        return Ok(Value::Null);
    };
    if sum.agg == Agg::PercentileDisc {
        let at = (share * all.len() as f64).ceil() as usize;
        return Ok(all[at.saturating_sub(1).min(last)].clone());
    }
    let at = share * last as f64;
    let (low, high) = (at.floor() as usize, at.ceil() as usize);
    let span = sum.span.0;
    let (low, high) = (real(&all[low], span)?, real(&all[high.min(last)], span)?);
    Ok(Value::Float(low + (high - low) * at.fract()))
}
