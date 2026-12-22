//! What a query may use before it is stopped (E05-REQ-10): steps, rows,
//! memory and time. The clock, the flag that calls it off and the chance it
//! draws from are the caller's.
//!
//! **Memory is counted as it is taken.** Whatever a query makes that can
//! grow with what it finds (a text, a list, a path, a kept row, the marks of
//! a search) is asked for before it is made, by [`Meter::take`], and carries
//! its [`Weight`]: when it goes, its bytes are given back. So the count is
//! what the query holds now, however much it has made and let go, and a
//! query that would hold too much is stopped before it does. The bytes are
//! what the allocator hands out, its own share included (`weighed.rs`
//! measures them).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::problem::{Fallible, Problem, Span};
use crate::value::{Value, VALUE};

/// The longest query, in bytes.
pub const LONGEST: usize = 16 * 1024;
/// How many steps pass between two looks at the clock.
pub(crate) const LOOK: usize = 256;
/// How many bytes of text are walked for one step.
const WALKED: usize = 256;

/// What is charged for `bytes` of memory. The crate's own tests hold it
/// against the bytes asked for (`weighed.rs`), so there the allocator's share
/// is left out.
pub(crate) const fn heap(bytes: usize) -> usize {
    if cfg!(test) {
        bytes
    } else {
        handed_out(bytes)
    }
}

/// What the allocator hands out for `bytes`: its own eight beside them,
/// rounded up to sixteen, and no less than thirty-two.
const fn handed_out(bytes: usize) -> usize {
    match bytes {
        0 => 0,
        1..=24 => 32,
        _ => bytes.saturating_add(23) & !15,
    }
}

/// The same for a `T` that is shared: its two counts stand before it.
pub(crate) const fn shared<T>() -> usize {
    heap(size_of::<T>() + 2 * size_of::<usize>())
}

/// The limits of one run.
pub struct Budget<'a> {
    /// Nodes and relations looked at, rows handed on, things put in lists.
    pub steps: u64,
    /// Rows kept at once to be sorted, grouped or compared, wherever in the
    /// query they are.
    pub rows: usize,
    /// Bytes held at once, whatever holds them.
    pub bytes: usize,
    /// The most rows answered; one more makes the answer `truncated`.
    pub answers: usize,
    /// Bytes of the answer, with everything in it written out: the rows past
    /// them are left out like those past `answers`.
    pub printed: usize,
    /// How far a pattern without an end is followed.
    pub hops: u32,
    pub deadline: Duration,
    /// How long the query has been running.
    pub clock: &'a dyn Fn() -> Duration,
    /// Set by whoever no longer wants the answer.
    pub cancelled: Option<&'a AtomicBool>,
    /// What `date()` and `timestamp()` say: milliseconds since 1970, UTC.
    pub now_ms: i64,
    /// Where `rand()` begins.
    pub seed: u64,
}

/// What a query holds now.
#[derive(Debug, Default)]
struct Load {
    bytes: AtomicUsize,
    rows: AtomicUsize,
    /// The most bytes there have been.
    #[cfg(test)]
    most: AtomicUsize,
}

/// Bytes and rows taken of a query's budget, given back when this goes.
#[derive(Debug, Default)]
pub(crate) struct Weight {
    /// `None`: taken of nobody's.
    of: Option<Arc<Load>>,
    bytes: usize,
    rows: usize,
}

impl Drop for Weight {
    fn drop(&mut self) {
        if let Some(of) = &self.of {
            of.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
            of.rows.fetch_sub(self.rows, Ordering::Relaxed);
        }
    }
}

/// What of a [`Budget`] is used up.
pub(crate) struct Meter<'a> {
    pub budget: &'a Budget<'a>,
    steps: u64,
    look: u64,
    /// Bytes walked that are not a whole step yet.
    walked: usize,
    load: Arc<Load>,
}

impl<'a> Meter<'a> {
    pub fn new(budget: &'a Budget<'a>) -> Self {
        Self {
            budget,
            steps: 0,
            look: 0,
            walked: 0,
            load: Arc::default(),
        }
    }

    /// Look at the clock now, however little was used since the last look.
    pub fn look(&mut self, span: Span) -> Fallible<()> {
        self.look = self.steps;
        self.step(0, span)
    }

    /// Use `n` steps for what stands at `span`.
    pub fn step(&mut self, n: usize, span: Span) -> Fallible<()> {
        self.steps = self.steps.saturating_add(n as u64);
        if self.steps < self.look {
            return Ok(());
        }
        self.look = self.steps + LOOK as u64;
        if self
            .budget
            .cancelled
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Err(Problem::limit(span, "The query was called off."));
        }
        if self.steps > self.budget.steps {
            return Err(Problem::limit(
                span,
                format!(
                    "This looks at too much: the query was stopped after {} steps. Say more about what you look for.",
                    grouped(self.budget.steps)
                ),
            ));
        }
        if (self.budget.clock)() > self.budget.deadline {
            return Err(Problem::limit(
                span,
                format!(
                    "This takes too long: the query was stopped after {} seconds. Say more about what you look for.",
                    self.budget.deadline.as_secs()
                ),
            ));
        }
        Ok(())
    }

    /// `bytes` of text are about to be walked: counted, looked through, read
    /// as a number or a date, compared or written anew. Every function that
    /// does so says it here first, so the clock is read however few rows
    /// there are.
    pub fn walk(&mut self, bytes: usize, span: Span) -> Fallible<()> {
        self.walked = self.walked.saturating_add(bytes);
        if self.walked < WALKED {
            return Ok(());
        }
        let steps = self.walked / WALKED;
        self.walked %= WALKED;
        self.step(steps, span)
    }

    /// Ask for `bytes` before they are used.
    pub fn take(&self, bytes: usize, span: Span) -> Fallible<Weight> {
        let mut weight = Weight {
            of: Some(Arc::clone(&self.load)),
            ..Weight::default()
        };
        self.more(&mut weight, bytes, span)?;
        Ok(weight)
    }

    /// Ask for `bytes` more for what `weight` stands for.
    pub fn more(&self, weight: &mut Weight, bytes: usize, span: Span) -> Fallible<()> {
        let held = &self.load.bytes;
        let now = held.load(Ordering::Relaxed).saturating_add(bytes);
        if now > self.budget.bytes {
            return Err(self.too_much(span));
        }
        held.store(now, Ordering::Relaxed);
        #[cfg(test)]
        self.load.most.fetch_max(now, Ordering::Relaxed);
        weight.of.get_or_insert_with(|| Arc::clone(&self.load));
        weight.bytes += bytes;
        Ok(())
    }

    /// The bytes held now, and the most there have been.
    #[cfg(test)]
    pub fn held(&self) -> (usize, usize) {
        let load = |of: &AtomicUsize| of.load(Ordering::Relaxed);
        (load(&self.load.bytes), load(&self.load.most))
    }

    pub fn too_much(&self, span: Span) -> Box<Problem> {
        Problem::limit(
            span,
            format!(
                "This needs too much memory: the query was stopped at {} MB. Ask for fewer rows, or for less in each.",
                self.budget.bytes / (1024 * 1024)
            ),
        )
    }

    pub fn too_large(&self, span: Span) -> Box<Problem> {
        Problem::limit(
            span,
            format!(
                "One row of the answer is larger than {} MB: return less in it, or count it.",
                self.budget.printed / (1024 * 1024)
            ),
        )
    }

    /// Give back all of `weight` but `bytes`.
    pub fn less(&self, weight: &mut Weight, bytes: usize) {
        let given = weight.bytes.saturating_sub(bytes);
        self.load.bytes.fetch_sub(given, Ordering::Relaxed);
        weight.bytes -= given;
    }

    /// Give back all rows of `weight` but `rows`.
    pub fn fewer(&self, weight: &mut Weight, rows: usize) {
        let given = weight.rows.saturating_sub(rows);
        self.load.rows.fetch_sub(given, Ordering::Relaxed);
        weight.rows -= given;
    }

    /// Ask to keep one more row, of `bytes`, with what `weight` stands for.
    pub fn keep(&self, weight: &mut Weight, bytes: usize, span: Span) -> Fallible<()> {
        if self.load.rows.load(Ordering::Relaxed) >= self.budget.rows {
            return Err(Problem::limit(
                span,
                format!(
                    "This keeps too many rows at once: the query was stopped at {}. Ask for fewer, or count them.",
                    grouped(self.budget.rows as u64)
                ),
            ));
        }
        self.more(weight, bytes, span)?;
        self.load.rows.fetch_add(1, Ordering::Relaxed);
        weight.rows += 1;
        Ok(())
    }
}

/// A list being filled, its bytes asked for before it grows.
#[derive(Debug, Default)]
pub(crate) struct Filling {
    pub items: Vec<Value>,
    pub weight: Weight,
}

impl Filling {
    pub fn push(&mut self, meter: &Meter<'_>, value: Value, span: Span) -> Fallible<()> {
        if self.items.len() == self.items.capacity() {
            // Both the old and the new room are there while it moves.
            let room = (self.items.capacity() * 2).max(4);
            let next = meter.take(heap(room * VALUE), span)?;
            self.items.reserve_exact(room - self.items.len());
            self.weight = next;
        }
        self.items.push(value);
        Ok(())
    }
}

/// 5000000 as `5 000 000`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_given_back_when_what_took_them_goes() {
        let clock = || Duration::ZERO;
        let budget = Budget {
            steps: 1,
            rows: 1,
            bytes: 100,
            answers: 1,
            printed: 100,
            hops: 1,
            deadline: Duration::ZERO,
            clock: &clock,
            cancelled: None,
            now_ms: 0,
            seed: 0,
        };
        let meter = Meter::new(&budget);
        let span = Span::default();
        let mut first = meter.take(60, span).expect("room");
        assert!(meter.take(41, span).is_err());
        meter.more(&mut first, 40, span).expect("room");
        assert!(meter.take(1, span).is_err());
        meter.less(&mut first, 10);
        let second = meter.take(90, span).expect("room");
        drop((first, second));
        assert!(meter.take(100, span).is_ok());
        // So are rows, by what kept them alone.
        let mut one = Weight::default();
        meter.keep(&mut one, 10, span).expect("a row");
        let mut other = Weight::default();
        assert!(meter.keep(&mut other, 0, span).is_err());
        drop(other);
        assert!(meter.keep(&mut one, 0, span).is_err());
        meter.fewer(&mut one, 0);
        meter.keep(&mut one, 0, span).expect("a row");
    }

    #[test]
    fn the_allocator_has_its_share() {
        for (bytes, handed) in [(0, 0), (1, 32), (24, 32), (25, 48), (40, 48), (41, 64)] {
            assert_eq!(handed_out(bytes), handed, "{bytes}");
        }
        assert!(handed_out(usize::MAX) >= usize::MAX - 15);
    }

    #[test]
    fn a_large_number_is_read_in_threes() {
        assert_eq!(grouped(5_000_000), "5 000 000");
        assert_eq!(grouped(50), "50");
    }
}
