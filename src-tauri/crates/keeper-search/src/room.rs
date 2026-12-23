//! How much source code the indexes of this computer hold together (D-68). A
//! drive's index gives its own the room the others leave, the last changed
//! first; what there is no room for is found by its name and not fetched.
//! Another drive's index says how many bytes it holds, and nothing of them.

use std::sync::Mutex;

use tokio::sync::watch;

use crate::drive::lock;

/// The bytes of source code that are held at most, as their files have them.
pub const MOST: u64 = 1_000_000_000;

pub struct Room {
    most: u64,
    /// The bytes each drive holds, by its place among them.
    held: Mutex<Vec<u64>>,
    /// Told when one of them holds less.
    freed: watch::Sender<()>,
}

impl Room {
    pub fn new(most: u64, drives: usize) -> Self {
        Self {
            most,
            held: Mutex::new(vec![0; drives]),
            freed: watch::Sender::new(()),
        }
    }

    /// The drive at `at` holds from now on what `fits` makes of the bytes that
    /// are left to it. No other drive asks meanwhile.
    pub fn share<E>(&self, at: usize, fits: impl FnOnce(u64) -> Result<u64, E>) -> Result<(), E> {
        let less = {
            let mut held = lock(&self.held);
            let others: u64 = held.iter().sum::<u64>() - held.get(at).copied().unwrap_or_default();
            let now = fits(self.most.saturating_sub(others))?;
            held.get_mut(at)
                .is_some_and(|held| std::mem::replace(held, now) > now)
        };
        if less {
            self.freed.send_replace(());
        }
        Ok(())
    }

    pub fn freed(&self) -> watch::Receiver<()> {
        self.freed.subscribe()
    }
}
