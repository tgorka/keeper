//! How long a device listens for its phrase without its person.
//!
//! An armed phrase works behind another app and behind a locked screen, and so does the answer. Left alone
//! it would do so for as long as there is power, for whoever is near. So it ends: on a phone
//! [`LISTENS_AWAY`] after keeper left the screen, on a Mac as soon as the screen is locked or another
//! person's. It comes back when the person does: the switch itself is not touched.
//!
//! The rule is here, and what it does to a turn is [`super::Turn::shut`]; where the person is, and both
//! clocks, are the shell's.

use std::time::{Duration, SystemTime};

/// How long a phone listens for the phrase once keeper is off the screen.
pub const LISTENS_AWAY: Duration = Duration::from_secs(15 * 60);

/// When listening ends without the person, and what is said of a question that comes after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    /// How long after they were first seen to be away.
    pub after: Duration,
    /// Why the question is not sent: for the lock screen, and for the pane.
    pub says: &'static str,
}

/// An iPhone's and an iPad's: away is another app, the home screen or a locked one.
pub const PHONE: Limit = Limit {
    after: LISTENS_AWAY,
    says: "keeper was off the screen for 15 minutes, so it stopped listening. Open keeper to ask again.",
};

/// A Mac's: away is a locked screen, or another person's session on it. Behind another app it is the
/// person's own all the same.
pub const MAC: Limit = Limit {
    after: Duration::ZERO,
    says: "The screen was locked or somebody else's, so keeper stopped listening. Ask again.",
};

/// Where the person is, as the system says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// In keeper; on a Mac, in their own session with the screen unlocked.
    Front,
    /// Something lies over it, such as a question of the system's: nobody left, and nobody came back.
    Between,
    /// Not there: see [`PHONE`] and [`MAC`].
    Away,
}

/// One reading of the two clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    /// The clock on the wall, which can be set back.
    pub wall: SystemTime,
    /// The clock since the start, which goes on while the device sleeps.
    pub ticks: Duration,
}

/// Since when the person is away.
#[derive(Debug, Clone, Copy, Default)]
pub struct Away {
    since: Option<Moment>,
    /// What `since` was before somebody but the system said that keeper is back ([`Away::back`]).
    before: Option<Moment>,
}

impl Away {
    /// keeper is there `now`. Told twice that it is away, the first one counts.
    pub fn seen(&mut self, screen: Screen, now: Moment) {
        match screen {
            Screen::Front => *self = Self::default(),
            Screen::Between => {}
            Screen::Away => {
                let began = self.before.take().unwrap_or(now);
                self.since.get_or_insert(began);
            }
        }
    }

    /// The page says that keeper is back, a moment before the system does. That counts at once, and for good
    /// when keeper is next [`seen`](Self::seen) in front; seen away, the time goes on from where it began.
    pub fn back(&mut self) {
        self.before = self.since.take().or(self.before);
    }

    /// Whether it is still to be seen that keeper is in front.
    pub fn is_open(&self) -> bool {
        self.since.is_some() || self.before.is_some()
    }

    /// Whether keeper is off the screen.
    pub fn is_away(&self) -> bool {
        self.since.is_some()
    }

    /// Whether the person is away for `limit` by `now`: by the clock that went further.
    pub fn over(&self, limit: Duration, now: impl FnOnce() -> Moment) -> bool {
        self.since.is_some_and(|since| {
            let now = now();
            let wall = now.wall.duration_since(since.wall).unwrap_or_default();
            wall.max(now.ticks.saturating_sub(since.ticks)) >= limit
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60;

    /// `wall` and `ticks` seconds after a start.
    fn at(wall: u64, ticks: u64) -> Moment {
        Moment {
            wall: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + wall),
            ticks: Duration::from_secs(ticks),
        }
    }

    #[test]
    fn it_ends_fifteen_minutes_after_the_first_time_away() {
        let mut away = Away::default();
        let limit = 15 * MINUTE;
        assert!(
            !away.over(LISTENS_AWAY, || at(limit * 9, limit * 9)),
            "it never left"
        );
        away.seen(Screen::Away, at(0, 0));
        // Told again, and with a question of the system's over it: neither begins it anew.
        away.seen(Screen::Between, at(5 * MINUTE, 5 * MINUTE));
        away.seen(Screen::Away, at(10 * MINUTE, 10 * MINUTE));
        assert!(!away.over(LISTENS_AWAY, || at(limit - 1, limit - 1)));
        assert!(away.over(LISTENS_AWAY, || at(limit, limit)));
        away.seen(Screen::Front, at(limit, limit));
        assert!(!away.over(LISTENS_AWAY, || at(limit * 9, limit * 9)));
        // In front with something over it, nobody left.
        away.seen(Screen::Between, at(0, 0));
        assert!(!away.over(LISTENS_AWAY, || at(limit * 9, limit * 9)));
    }

    #[test]
    fn the_pages_word_counts_until_the_system_is_asked() {
        let limit = 15 * MINUTE;
        let left = || {
            let mut away = Away::default();
            away.seen(Screen::Away, at(0, 0));
            away.back();
            // Said twice, and something over keeper: still nobody has seen it.
            away.back();
            away.seen(Screen::Between, at(1, 1));
            assert!(!away.over(LISTENS_AWAY, || at(limit * 9, limit * 9)));
            assert!(!away.is_away() && away.is_open());
            away
        };
        // It was not so: the time goes on as if nothing was said.
        let mut away = left();
        away.seen(Screen::Away, at(2, 2));
        assert!(!away.over(LISTENS_AWAY, || at(limit - 1, limit - 1)));
        assert!(away.over(LISTENS_AWAY, || at(limit, limit)));
        // It was: the next time begins anew.
        let mut away = left();
        away.seen(Screen::Front, at(2, 2));
        assert!(!away.is_open());
        away.seen(Screen::Away, at(limit, limit));
        assert!(!away.over(LISTENS_AWAY, || at(limit * 2 - 1, limit * 2 - 1)));
        assert!(away.over(LISTENS_AWAY, || at(limit * 2, limit * 2)));
    }

    #[test]
    fn a_macs_ends_with_the_lock_and_comes_back_with_the_person() {
        let mut away = Away::default();
        away.seen(Screen::Front, at(0, 0));
        assert!(!away.over(MAC.after, || at(9, 9)));
        away.seen(Screen::Away, at(10, 10));
        assert!(away.over(MAC.after, || at(10, 10)));
        // Neither clock has to go on for it, nor to go the right way.
        assert!(away.over(MAC.after, || at(0, 0)));
        away.seen(Screen::Front, at(11, 11));
        assert!(!away.over(MAC.after, || at(99, 99)));
    }

    #[test]
    fn the_clock_that_went_further_counts() {
        let mut away = Away::default();
        away.seen(Screen::Away, at(1_000, 1_000));
        let limit = 15 * MINUTE;
        for (now, over, why) in [
            (at(0, 1_000 + limit), true, "the wall clock was set back"),
            (at(1_000 + limit, 0), true, "the other one stood still"),
            (at(0, 0), false, "neither went on"),
        ] {
            assert_eq!(away.over(LISTENS_AWAY, || now), over, "{why}");
        }
    }
}
