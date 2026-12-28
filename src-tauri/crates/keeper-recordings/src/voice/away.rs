//! How long a phone listens for its phrase without keeper on the screen.
//!
//! An armed phrase works with the screen locked, and so does the answer. Left alone it would do so for
//! as long as the battery lasts, for whoever is near the phone. So it ends [`LISTENS_AWAY`] after keeper
//! left the screen, and comes back when keeper does: the switch itself is not touched.
//!
//! The rule is here, and what it does to a turn is [`super::Turn::shut`]; where keeper is, and both
//! clocks, are the shell's.

use std::time::{Duration, SystemTime};

/// How long the phrase is listened for once keeper is off the screen.
pub const LISTENS_AWAY: Duration = Duration::from_secs(15 * 60);

/// Why a question that comes after that is not sent: for the lock screen, and for the pane.
pub const AWAY_TOO_LONG: &str =
    "keeper was off the screen for 15 minutes, so it stopped listening. Open keeper to ask again.";

/// Where keeper is, as the system says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The person is in keeper.
    Front,
    /// Something lies over it, such as a question of the system's: nobody left, and nobody came back.
    Between,
    /// Another app, the home screen, or a locked one.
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

/// Since when keeper is off the screen.
#[derive(Debug, Clone, Copy, Default)]
pub struct Away {
    since: Option<Moment>,
}

impl Away {
    /// keeper is there `now`. Told twice that it is away, the first one counts.
    pub fn seen(&mut self, screen: Screen, now: Moment) {
        match screen {
            Screen::Front => self.since = None,
            Screen::Between => {}
            Screen::Away => {
                self.since.get_or_insert(now);
            }
        }
    }

    /// Whether keeper is off the screen.
    pub fn is_away(&self) -> bool {
        self.since.is_some()
    }

    /// Whether listening is over by `now`: by the clock that went further.
    pub fn over(&self, now: impl FnOnce() -> Moment) -> bool {
        self.since.is_some_and(|since| {
            let now = now();
            let wall = now.wall.duration_since(since.wall).unwrap_or_default();
            wall.max(now.ticks.saturating_sub(since.ticks)) >= LISTENS_AWAY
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
        assert!(!away.over(|| at(limit * 9, limit * 9)), "it never left");
        away.seen(Screen::Away, at(0, 0));
        // Told again, and with a question of the system's over it: neither begins it anew.
        away.seen(Screen::Between, at(5 * MINUTE, 5 * MINUTE));
        away.seen(Screen::Away, at(10 * MINUTE, 10 * MINUTE));
        assert!(!away.over(|| at(limit - 1, limit - 1)));
        assert!(away.over(|| at(limit, limit)));
        away.seen(Screen::Front, at(limit, limit));
        assert!(!away.over(|| at(limit * 9, limit * 9)));
        // In front with something over it, nobody left.
        away.seen(Screen::Between, at(0, 0));
        assert!(!away.over(|| at(limit * 9, limit * 9)));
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
            assert_eq!(away.over(|| now), over, "{why}");
        }
    }
}
