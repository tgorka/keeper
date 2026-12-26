//! What was seen on the disk and what the disk has are two things: a process
//! that ended between a rename and the sync of its folder leaves a file that
//! the next one reads, and that a power cut still takes back. Whoever does
//! something durable because of such a file has then done it for nothing.
//!
//! So a side syncs what it reads before it answers, the first time after the
//! program's start, and again after a change that did not end well. No caller
//! has to remember it.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The places of one side, folders among them, of which this process knows
/// that the disk has what it sees.
#[derive(Default)]
pub struct Settled(Mutex<Known>);

#[derive(Default)]
struct Known {
    places: HashSet<PathBuf>,
    /// Raised when a change begins and when it ends.
    changes: u64,
    changing: usize,
}

impl Settled {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The place that stands for all names in `folder`; no file has it.
    #[must_use]
    pub fn listing_of(folder: &Path) -> PathBuf {
        folder.join("..")
    }

    /// Runs `sync` unless `place` is settled already. Called after the bytes
    /// were read, never before: a change in between is seen here.
    ///
    /// # Errors
    ///
    /// What `sync` says, but where the disk knows no such step, or takes no
    /// change at all: it can promise nothing, and is not asked again.
    pub fn once(&self, place: &Path, sync: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let before = {
            let known = self.known();
            if known.places.contains(place) {
                return Ok(());
            }
            known.changes
        };
        match sync() {
            Err(error) if !knows_no_sync(&error) => return Err(error),
            _ => {}
        }
        let mut known = self.known();
        // What a change does meanwhile may have come after the sync.
        if known.changes == before && known.changing == 0 {
            known.places.insert(place.to_owned());
        }
        Ok(())
    }

    /// Say that `place` is about to change. It is settled again once
    /// [`Change::kept`] was called, or by the next reading.
    pub fn change(&self, place: PathBuf) -> Change<'_> {
        let mut known = self.known();
        known.places.remove(&place);
        if let Some(folder) = place.parent() {
            known.places.remove(&Self::listing_of(folder));
        }
        known.changes += 1;
        known.changing += 1;
        Change {
            settled: self,
            place,
            is_kept: false,
        }
    }
}

fn knows_no_sync(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::InvalidInput | ErrorKind::Unsupported | ErrorKind::ReadOnlyFilesystem
    )
}

/// A change under way ([`Settled::change`]).
pub struct Change<'a> {
    settled: &'a Settled,
    place: PathBuf,
    is_kept: bool,
}

impl Change<'_> {
    /// Its last sync succeeded: the disk has it.
    pub fn kept(mut self) {
        self.is_kept = true;
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        let mut known = self.settled.known();
        known.changes += 1;
        known.changing -= 1;
        if self.is_kept {
            known.places.insert(std::mem::take(&mut self.place));
        }
    }
}
