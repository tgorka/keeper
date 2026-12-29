//! Whether the rows here are all that the server has told of.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_ports::Arrears;

/// What the owner and its socket's reader say of it, and every reader asks.
pub(crate) struct Behind(Mutex<Told>);

struct Told {
    /// The server has more than is here, or rows of one change are here and not those of the next.
    lacks: bool,
    asking: bool,
    turn: u64,
    /// How many frames that tell of rows came, and how many of them the owner has worked off.
    came: u64,
    done: u64,
    /// Another replica has the file by now.
    is_closed: bool,
    /// Since when it is behind.
    since: Option<Instant>,
}

/// What the owner knows once it has worked something off.
#[derive(Clone, Copy, Default)]
pub(crate) struct Owes {
    /// The server has more than is here.
    pub(crate) more: bool,
    /// No round has ended yet, one way or the other.
    pub(crate) asking: bool,
}

impl Behind {
    pub(crate) fn new(owes: Owes) -> Self {
        Self(Mutex::new(Told {
            lacks: owes.more,
            asking: owes.asking,
            turn: 0,
            came: 0,
            done: 0,
            is_closed: false,
            since: owes.more.then(Instant::now),
        }))
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn now(&self) -> Arrears {
        let told = self.told();
        Arrears {
            behind: told.is_behind(),
            asking: told.asking,
            turn: told.turn,
        }
    }

    /// A frame that tells of rows came and waits for the owner.
    pub(crate) fn came(&self) {
        let mut told = self.told();
        told.came += 1;
        told.see();
    }

    /// How many of those wait that the owner has not taken, of whom it took `taken` in all.
    pub(crate) fn waits(&self, taken: u64) -> bool {
        self.told().came != taken
    }

    /// The owner is about to write rows of the server, or has let go of some.
    pub(crate) fn begins(&self) {
        let mut told = self.told();
        told.lacks = true;
        told.turn += 1;
        told.see();
    }

    /// The owner has worked off the first `taken` of what came, and everybody can read it. Where
    /// that ends it, how long it was behind.
    pub(crate) fn worked_off(&self, taken: u64, owes: Owes) -> Option<Duration> {
        let mut told = self.told();
        if told.lacks != owes.more {
            told.lacks = owes.more;
            told.turn += 1;
        }
        told.done = taken;
        told.asking = owes.asking;
        told.see()
    }

    /// It is closed: from here on nobody is told anything from it.
    pub(crate) fn closes(&self) {
        let mut told = self.told();
        told.is_closed = true;
        told.turn += 1;
        told.see();
    }
}

impl Told {
    fn is_behind(&self) -> bool {
        self.lacks || self.is_closed || self.came != self.done
    }

    fn see(&mut self) -> Option<Duration> {
        if self.is_behind() {
            self.since.get_or_insert_with(Instant::now);
            return None;
        }
        self.since.take().map(|since| since.elapsed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MORE: Owes = Owes {
        more: true,
        asking: false,
    };

    #[test]
    fn what_comes_meanwhile_is_not_worked_off_with_what_was_there() {
        let behind = Behind::new(Owes::default());
        behind.worked_off(0, Owes::default());
        assert_eq!(behind.now(), Arrears::default(), "nothing came");
        behind.came();
        behind.came();
        assert!(behind.now().behind && behind.waits(1));
        behind.worked_off(1, Owes::default());
        assert!(behind.now().behind, "the other one waits");
        assert!(behind.worked_off(2, Owes::default()).is_some());
        assert_eq!(behind.now(), Arrears::default(), "each was one change");

        behind.begins();
        behind.worked_off(2, MORE);
        assert!(behind.now().behind, "the server has more");
        let turn = behind.now().turn;
        behind.worked_off(2, Owes::default());
        assert!(!behind.now().behind && behind.now().turn > turn);
        behind.closes();
        behind.worked_off(2, Owes::default());
        assert!(behind.now().behind, "for good");
    }
}
