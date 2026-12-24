//! How often a listener lets `open_window` bring keeper's window forward
//! (companion E04 S4), whoever asks and over however many connections:
//! [`Limits::window_opens`] at once, then one each [`Limits::window_every`].
//!
//! One place more is kept for a program that has not opened the window in the
//! last minute, told by the process the kernel names at the socket. So a
//! program that asks without end does not keep the person's own launch of
//! keeper, a new process each time, from being heard. One that asks from ever
//! new processes competes for that place, as one that keeps starting keeper
//! itself does already.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::Limits;

/// Shared foreground-rate bucket for bringing keeper's window forward
/// (`open_window` and `window.show`, CV/AD-7): both share one budget
/// (`Limits::window_opens` at once, then one each `Limits::window_every`).
#[derive(Clone, Debug)]
pub struct WindowOpens {
    inner: Arc<Mutex<Opens>>,
    limits: Limits,
}

impl WindowOpens {
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Opens::default())),
            limits,
        }
    }

    /// Whether the window may come forward at `now`; takes a slot when `true`.
    #[must_use]
    pub fn take(&self, peer: Option<i32>, now: Instant) -> bool {
        let mut opens = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        opens.take(peer, now, &self.limits)
    }
}

impl Default for WindowOpens {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

/// How long a program that opened the window has no claim to the kept place.
const LATELY: Duration = Duration::from_secs(60);

/// The places free now, and who took one lately.
#[derive(Debug, Default)]
pub(crate) struct Opens {
    /// The places taken and not yet given back.
    taken: u32,
    /// When the oldest of them began its way back.
    since: Option<Instant>,
    lately: Vec<(i32, Instant)>,
}

impl Opens {
    /// Whether the process `peer` may bring the window forward at `now`; a
    /// place is then taken. A peer nobody named has no claim to the kept one.
    pub(crate) fn take(&mut self, peer: Option<i32>, now: Instant, limits: &Limits) -> bool {
        while let Some(since) = self.since {
            if now.saturating_duration_since(since) < limits.window_every {
                break;
            }
            self.taken = self.taken.saturating_sub(1);
            self.since = (self.taken > 0).then(|| since + limits.window_every);
        }
        self.lately
            .retain(|(_, at)| now.saturating_duration_since(*at) < LATELY);
        let new = peer.is_some_and(|peer| self.lately.iter().all(|(pid, _)| *pid != peer));
        if self.taken >= limits.window_opens + u32::from(new) {
            return false;
        }
        self.taken += 1;
        self.since.get_or_insert(now);
        if let Some(peer) = peer {
            self.lately.retain(|(pid, _)| *pid != peer);
            self.lately.push((peer, now));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOUD: Option<i32> = Some(7);

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    /// Three at once, then one a second, however often it is asked for.
    #[test]
    fn a_program_gets_three_at_once_and_then_one_a_second() {
        let (limits, start) = (Limits::default(), Instant::now());
        let mut opens = Opens::default();
        let times: Vec<u64> = (0..5_000)
            .step_by(10)
            .filter(|ms| opens.take(LOUD, after(start, *ms), &limits))
            .collect();
        assert_eq!(times, [0, 10, 20, 1_000, 2_000, 3_000, 4_000]);
        // A quiet while gives the three back, and no more.
        let later = after(start, 60_000);
        let burst = (0..10).filter(|_| opens.take(LOUD, later, &limits));
        assert_eq!(burst.count(), 3);
    }

    /// The person's launch, a process of its own, is heard at once in the
    /// middle of another program's flood, and so is the next, a second later.
    #[test]
    fn a_new_program_is_heard_through_another_ones_flood() {
        let (limits, start) = (Limits::default(), Instant::now());
        let mut opens = Opens::default();
        let mut heard = Vec::new();
        for (step, pid) in (0..900_u64).zip(100_i32..) {
            let now = after(start, step * 10);
            opens.take(LOUD, now, &limits);
            if step % 300 == 50 {
                heard.push(opens.take(Some(pid), now, &limits));
            }
        }
        assert_eq!(heard, [true, true, true]);
    }

    /// The kept place is for one new program at a time, and never for a peer
    /// the kernel did not name.
    #[test]
    fn the_kept_place_is_one() {
        let (limits, now) = (Limits::default(), Instant::now());
        let mut opens = Opens::default();
        assert_eq!((0..9).filter(|_| opens.take(LOUD, now, &limits)).count(), 3);
        assert!(!opens.take(None, now, &limits));
        assert!(opens.take(Some(8), now, &limits));
        assert!(!opens.take(Some(9), now, &limits));
        assert!(!opens.take(LOUD, after(now, 1_000), &limits));
        assert!(opens.take(Some(9), after(now, 1_000), &limits));
    }
}
