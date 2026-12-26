//! What was seen on the disk and what the disk has are two things: a process
//! that ended between a rename and the sync of its folder leaves a file that
//! the next one reads, and that a power cut still takes back. Whoever does
//! something durable because of such a file has then done it for nothing.
//!
//! So a side syncs a folder before it answers what it read there, the first
//! time after the program's start, and again after a change in it that did not
//! end well. No caller has to remember it.
//!
//! The folder alone: a write syncs the bytes before they get their name, so a
//! name that the disk has is a whole file. To sync each file as well took most
//! of a second for 200 drafts, where the folder takes a few milliseconds.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The folders of one side of which this process knows that the disk has what
/// it sees: the names in them ([`Settled::listing_of`]), and their own.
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

    /// The place that stands for all names in `folder`; its own name is the
    /// place `folder`.
    #[must_use]
    pub fn listing_of(folder: &Path) -> PathBuf {
        folder.join("..")
    }

    /// Runs `sync` unless `place` is settled already. Called after something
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

    /// Say that a name in `folder` is about to change. Until the change ended
    /// nothing is settled: `folder` may be known here by another spelling too,
    /// over a link or in another case. Once [`Change::kept`] was called all is
    /// as before; otherwise each folder is settled anew by its next reading.
    pub fn change(&self, folder: &Path) -> Change<'_> {
        let place = Self::listing_of(folder);
        let mut known = self.known();
        let before = std::mem::take(&mut known.places);
        known.changes += 1;
        known.changing += 1;
        Change {
            settled: self,
            place,
            before,
            number: known.changes,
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
    /// What was settled when it began.
    before: HashSet<PathBuf>,
    number: u64,
    is_kept: bool,
}

impl Change<'_> {
    /// Its last step, the sync of the folder, succeeded: the disk has it, and
    /// whatever else was changed there before.
    pub fn kept(mut self) {
        self.is_kept = true;
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        let mut known = self.settled.known();
        // Another one meanwhile may have failed.
        let was_alone = known.changes == self.number;
        known.changes += 1;
        known.changing -= 1;
        if self.is_kept && was_alone {
            known.places = std::mem::take(&mut self.before);
            known.places.insert(std::mem::take(&mut self.place));
        }
    }
}
