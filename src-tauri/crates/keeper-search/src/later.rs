//! Times that come later and later: what failed is tried again soon, then
//! less and less often.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// One such time.
pub struct Later {
    pub at: Option<Instant>,
    wait: Duration,
    first: Duration,
    last: Duration,
}

impl Later {
    pub fn new(first: Duration, last: Duration) -> Self {
        Self {
            at: None,
            wait: first,
            first,
            last,
        }
    }

    /// Set, and its time not come.
    pub fn ahead(&self) -> bool {
        self.at.is_some_and(|at| at > Instant::now())
    }

    pub fn come(&self) -> bool {
        self.at.is_some_and(|at| at <= Instant::now())
    }

    pub fn again(&mut self) {
        self.at = Some(Instant::now() + self.wait);
        self.wait = (self.wait * 2).min(self.last);
    }

    pub fn never(&mut self) {
        self.at = None;
        self.wait = self.first;
    }
}

/// Such a time for each of many things: a few soon after something said that it
/// may come, and then once in a long while.
pub struct Waiting {
    /// When each is asked for next, and how long it waits after that.
    each: HashMap<i64, (Instant, Duration)>,
    line: BTreeSet<(Instant, i64)>,
    first: Duration,
    /// The longest wait between two of those few.
    few: Duration,
    last: Duration,
}

impl Waiting {
    pub fn new(first: Duration, few: Duration, last: Duration) -> Self {
        Self {
            each: HashMap::new(),
            line: BTreeSet::new(),
            first,
            few,
            last,
        }
    }

    /// Something says that `thing` is to come, whatever was known of it.
    pub fn soon(&mut self, thing: i64) {
        self.set(thing, Instant::now() + self.first, self.first * 2);
    }

    /// Nothing says so, and nobody asked for a while.
    pub fn once(&mut self, thing: i64) {
        self.set(thing, Instant::now() + self.first, self.last);
    }

    /// Nothing says so, and it was asked for just now.
    pub fn late(&mut self, thing: i64) {
        self.set(thing, Instant::now() + self.last, self.last);
    }

    /// `thing` was asked for in vain.
    pub fn again(&mut self, thing: i64, wait: Duration) {
        let next = if wait * 2 > self.few {
            self.last
        } else {
            wait * 2
        };
        self.set(thing, Instant::now() + wait, next);
    }

    /// `thing` was not asked for after all: its turn is now, as it was.
    pub fn still(&mut self, thing: i64, wait: Duration) {
        self.set(thing, Instant::now(), wait);
    }

    fn set(&mut self, thing: i64, at: Instant, wait: Duration) {
        if let Some((was, _)) = self.each.insert(thing, (at, wait)) {
            self.line.remove(&(was, thing));
        }
        self.line.insert((at, thing));
    }

    /// Takes out up to `most` whose time has come, and how long each waits
    /// if it is in vain again.
    pub fn come(&mut self, most: usize) -> Vec<(i64, Duration)> {
        let now = Instant::now();
        let mut come = Vec::new();
        while come.len() < most && self.line.first().is_some_and(|(at, _)| *at <= now) {
            if let Some((_, thing)) = self.line.pop_first() {
                come.extend(self.each.remove(&thing).map(|(_, wait)| (thing, wait)));
            }
        }
        come
    }

    pub fn next(&self) -> Option<Instant> {
        self.line.first().map(|(at, _)| *at)
    }

    pub fn clear(&mut self) {
        self.each.clear();
        self.line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `time` goes by for `waiting`: each of its times is that much nearer.
    /// Nothing sleeps, so a busy machine that wakes late changes nothing.
    fn go_by(waiting: &mut Waiting, time: Duration) {
        waiting.line.clear();
        for (thing, (at, wait)) in std::mem::take(&mut waiting.each) {
            waiting.set(thing, at - time, wait);
        }
    }

    #[test]
    fn each_thing_waits_by_itself() {
        let unit = Duration::from_secs(60);
        let mut waiting = Waiting::new(unit, unit * 2, unit * 4);
        waiting.soon(1);
        waiting.soon(2);
        assert!(waiting.come(9).is_empty(), "not yet");
        go_by(&mut waiting, unit * 2);
        assert_eq!(waiting.come(1), [(1, unit * 2)], "one at a time");
        // One in vain waits longer, the other is untouched by it.
        waiting.again(1, unit * 2);
        assert_eq!(waiting.come(9), [(2, unit * 2)]);
        assert!(waiting.next().is_some_and(|at| at > Instant::now()));
        go_by(&mut waiting, unit * 3);
        assert_eq!(waiting.come(9), [(1, unit * 4)]);
        waiting.again(1, unit * 4);
        // Told anew, it is soon again and there once.
        waiting.soon(1);
        go_by(&mut waiting, unit * 5);
        assert_eq!(waiting.come(9), [(1, unit * 2)]);
        assert_eq!(waiting.next(), None);
        // Put back, its turn is at once and its wait what it was.
        waiting.still(1, unit * 2);
        assert_eq!(waiting.come(9), [(1, unit * 2)]);
        // Not expected, it is asked for once and then rarely, or rarely.
        waiting.once(1);
        waiting.late(2);
        go_by(&mut waiting, unit * 2);
        assert_eq!(waiting.come(9), [(1, unit * 4)]);
        go_by(&mut waiting, unit * 3);
        assert_eq!(waiting.come(9), [(2, unit * 4)]);
    }
}
