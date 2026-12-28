//! The thread index (CO/AD-7): `companion.threads`, `companion.next` and the
//! task that keeps [`crate::Listing`] the server's.
//!
//! The run ([`run`]) takes the server's list, applies each change, says what
//! history waits for and raises the revision. A page ([`threads`]) is read
//! from the listing; settled conversations older than the snapshot's, and the
//! archive, are read from the server only when a page asks for them, and kept
//! in the [`Slot`] until the run stops. No conversation's text is held here.
//!
//! The conversations of linked machines stand beside all that ([`linked`]), and
//! are in a page only where it is asked for them.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use keeper_companion_api::{CompanionReason, NextInput, Shelf, ThreadsInput, ThreadsPageVm};
use keeper_ports::companion::{Cursor, ProjectRecord, ThreadRecord};

use crate::{lock, Companion, Fault};

pub mod linked;
mod needs;
mod place;
mod run;
mod shelf;
pub mod state;

pub use needs::needs;
use place::Mark;
pub use run::run;

/// How long `companion.next` waits for a change before it answers the page
/// as it is.
pub const NEXT_WAIT: Duration = Duration::from_secs(25);
/// A page's rows when the input names no limit.
pub const DEFAULT_LIMIT: u32 = 50;
/// The most rows of one page.
pub const MAX_LIMIT: u32 = 200;

/// How far the settled conversations older than the snapshot's were read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum More {
    /// Not yet: the snapshot's count says whether there are any.
    #[default]
    Unasked,
    /// From this cursor on.
    From(Cursor),
    /// Every one was read.
    End,
}

/// The archive as last read.
struct Archive {
    rows: Vec<ThreadRecord>,
    /// The server's sequence it was read at.
    sequence: u64,
    /// Whether it may have changed since: a page reads it again first.
    behind: bool,
}

/// Outcome of attempting to store an archive response in [`Slot`] (B4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveSet {
    /// Stored as the current archive (at or after this epoch's `archive_floor`).
    Kept,
    /// Discarded because the listing epoch advanced since the RPC began.
    EpochChanged,
    /// Discarded because `sequence` is older than this epoch's monotonic
    /// `archive_floor` (or a non-behind cached archive at a higher sequence);
    /// cached rows, project metadata, and `behind` remain untouched.
    Stale,
}

/// What was read of the server beside the listing, for a page that asked.
#[derive(Default)]
struct Cached {
    /// Rises with each whole list taken: what was asked for before one is not
    /// kept beside it.
    epoch: u64,
    archive: Option<Archive>,
    /// Highest archive or removal sequence observed in this listing epoch,
    /// independent of [`Archive::behind`] (B4). Reset to `0` only in
    /// [`Cached::renew`] when `epoch` increments.
    archive_floor: u64,
    /// The settled conversations older than the snapshot's, as far as read.
    older: Vec<ThreadRecord>,
    more: More,
    /// The cursors [`Cached::older`] was read from: one given twice is the end.
    from: HashSet<Cursor>,
    /// The conversations that left the list since it was taken: a page asked
    /// for before one left may still name it.
    gone: HashSet<String>,
    /// Conversations removed at `sequence` whose cached archive copy was
    /// evicted synchronously; an archive response older than `sequence`
    /// cannot resurrect them (B4).
    archive_fenced: HashMap<String, u64>,
}

impl Cached {
    fn archived(&self) -> &[ThreadRecord] {
        self.archive.as_ref().map_or(&[], |archive| &archive.rows)
    }

    /// A new whole list: what is older than it is read again, and the archive
    /// before a page shows it.
    fn renew(&mut self) {
        let archive = self.archive.take().map(|archive| Archive {
            behind: true,
            ..archive
        });
        *self = Self {
            epoch: self.epoch + 1,
            archive,
            ..Self::default()
        };
    }
}

/// The index's own state, beside [`crate::Listing`]: it outlives a new
/// composition of the module. Where both are held, the listing is first.
#[derive(Default)]
pub struct Slot {
    cached: Mutex<Cached>,
    /// Why the run has no list, or lost the server, last.
    reason: Mutex<Option<CompanionReason>>,
    /// The requests that wait, for `companion.needs`.
    asks: Mutex<needs::Asks>,
    linked: linked::Linked,
}

impl Slot {
    /// The linked machines and their rows.
    #[must_use]
    pub fn linked(&self) -> &linked::Linked {
        &self.linked
    }

    fn cached(&self) -> MutexGuard<'_, Cached> {
        lock(&self.cached)
    }

    /// Remember why there is no list, or none that is live; whether it is news.
    fn set_reason(&self, reason: Option<CompanionReason>) -> bool {
        std::mem::replace(&mut *lock(&self.reason), reason) != reason
    }

    pub(crate) fn reason(&self) -> Option<CompanionReason> {
        *lock(&self.reason)
    }

    /// Read-only lookup of a local conversation across the active listing,
    /// cached older settled pages (excluding removed rows), and the current
    /// archive (when not behind). Subagents (`subagent_of.is_some()`) are
    /// never returned.
    ///
    /// Lock order: caller holds `listing` first; this locks `self.cached`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn lookup_local(
        &self,
        listing: &crate::Listing,
        thread_id: &str,
    ) -> Option<(ThreadRecord, Option<ProjectRecord>)> {
        self.lookup_local_state(listing, thread_id)
            .map(|(row, project, _)| (row, project))
    }

    /// [`Slot::lookup_local`], also returning whether the row was read from
    /// the current archive (`true`) rather than the active listing or older
    /// settled pages (`false`). Strictly read-only: never calls `listed()`.
    ///
    /// Lock order: caller holds `listing` first; this locks `self.cached`.
    #[must_use]
    pub(crate) fn lookup_local_state(
        &self,
        listing: &crate::Listing,
        thread_id: &str,
    ) -> Option<(ThreadRecord, Option<ProjectRecord>, bool)> {
        if let Some(row) = listing.thread(thread_id) {
            if row.subagent_of.is_some() {
                return None;
            }
            return Some((
                row.clone(),
                listing.project(&row.project_id).cloned(),
                false,
            ));
        }
        let cached = self.cached();
        if !cached.gone.contains(thread_id) {
            if let Some(row) = cached.older.iter().find(|row| row.id == thread_id) {
                if row.subagent_of.is_some() {
                    return None;
                }
                return Some((
                    row.clone(),
                    listing.project(&row.project_id).cloned(),
                    false,
                ));
            }
        }
        if !cached.archive_fenced.contains_key(thread_id) {
            if let Some(row) = cached
                .archive
                .as_ref()
                .filter(|archive| !archive.behind)
                .and_then(|archive| archive.rows.iter().find(|row| row.id == thread_id))
            {
                if row.subagent_of.is_some() {
                    return None;
                }
                return Some((row.clone(), listing.project(&row.project_id).cloned(), true));
            }
        }
        None
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.cached().epoch
    }

    /// Whether the archive was read, and whether it may have changed since.
    pub(crate) fn archive_read(&self) -> (bool, bool) {
        let cached = self.cached();
        let archive = cached.archive.as_ref();
        (archive.is_some(), archive.is_some_and(|had| had.behind))
    }

    /// Keep the archive as read at `sequence`, discarding responses from an
    /// earlier epoch or below this epoch's monotonic `archive_floor` without
    /// clearing `behind` (B4).
    pub(crate) fn set_archive_checked(
        &self,
        epoch: u64,
        sequence: u64,
        mut rows: Vec<ThreadRecord>,
    ) -> ArchiveSet {
        let mut cached = self.cached();
        if cached.epoch != epoch {
            return ArchiveSet::EpochChanged;
        }
        if sequence < cached.archive_floor {
            return ArchiveSet::Stale;
        }
        let later = |had: &Archive| !had.behind && had.sequence > sequence;
        if cached.archive.as_ref().is_some_and(later) {
            return ArchiveSet::Stale;
        }
        cached.archive_floor = cached.archive_floor.max(sequence);
        rows.retain(|row| {
            cached
                .archive_fenced
                .get(&row.id)
                .is_none_or(|&fenced_seq| fenced_seq <= sequence)
        });
        cached
            .archive_fenced
            .retain(|_, fenced_seq| *fenced_seq > sequence);
        cached.archive = Some(Archive {
            rows,
            sequence,
            behind: false,
        });
        ArchiveSet::Kept
    }

    /// Keep the archive as read at `sequence`, unless a later one is kept;
    /// `false` when it was asked for before the list there is now.
    #[cfg(test)]
    pub(crate) fn set_archive(&self, epoch: u64, sequence: u64, rows: Vec<ThreadRecord>) -> bool {
        self.set_archive_checked(epoch, sequence, rows) != ArchiveSet::EpochChanged
    }

    /// The archive changed and could not be read again.
    fn archive_behind(&self) {
        if let Some(archive) = self.cached().archive.as_mut() {
            archive.behind = true;
        }
    }

    /// The row `id` as the archive was last read, when it is there and the
    /// archive is not known to have changed since.
    #[must_use]
    pub fn archived(&self, id: &str) -> Option<ThreadRecord> {
        let cached = self.cached();
        if cached.archive_fenced.contains_key(id) {
            return None;
        }
        let archive = cached.archive.as_ref().filter(|archive| !archive.behind)?;
        archive.rows.iter().find(|row| row.id == id).cloned()
    }

    /// Keep a page of the settled conversations older than the list, asked for
    /// at `more`; `false`, and nothing kept, when it is of a list since
    /// replaced or another page read the same meanwhile.
    fn add_older(
        &self,
        epoch: u64,
        more: &More,
        rows: Vec<ThreadRecord>,
        next: Option<Cursor>,
    ) -> bool {
        let mut cached = self.cached();
        if cached.epoch != epoch || cached.more != *more {
            return false;
        }
        for row in rows {
            let known = cached.older.iter().any(|had| had.id == row.id);
            if row.subagent_of.is_none() && !known && !cached.gone.contains(&row.id) {
                cached.older.push(row);
            }
        }
        cached.more = match next {
            // A cursor given before would only give the same again.
            Some(next) if cached.from.insert(next.clone()) => More::From(next),
            _ => More::End,
        };
        true
    }

    /// The row `id` is listed again: it is in neither cache. What was known of
    /// it there.
    fn listed(&self, id: &str) -> Option<ThreadRecord> {
        let mut cached = self.cached();
        cached.gone.remove(id);
        cached.archive_fenced.remove(id);
        let archived = cached
            .archive
            .as_mut()
            .and_then(|archive| take_out(&mut archive.rows, id));
        take_out(&mut cached.older, id).or(archived)
    }

    /// The row `id` left the server's list at `sequence`. Advances this
    /// epoch's monotonic `archive_floor`, evicts any cached older-page or
    /// archive copy synchronously, and fences `id` against archive responses
    /// older than `sequence`.
    pub(crate) fn gone(&self, id: &str, sequence: u64) -> Option<ThreadRecord> {
        let mut cached = self.cached();
        cached.archive_floor = cached.archive_floor.max(sequence);
        cached.gone.insert(id.to_owned());
        cached
            .archive_fenced
            .entry(id.to_owned())
            .and_modify(|seq| *seq = (*seq).max(sequence))
            .or_insert(sequence);
        let archived = cached
            .archive
            .as_mut()
            .and_then(|archive| take_out(&mut archive.rows, id));
        take_out(&mut cached.older, id).or(archived)
    }

    fn renew(&self) {
        self.cached().renew();
    }

    fn clear(&self) {
        let mut cached = self.cached();
        cached.renew();
        cached.archive = None;
        drop(cached);
        *lock(&self.asks) = needs::Asks::default();
        self.linked.forget();
        self.set_reason(None);
    }
}

fn take_out(rows: &mut Vec<ThreadRecord>, id: &str) -> Option<ThreadRecord> {
    let at = rows.iter().position(|row| row.id == id)?;
    Some(rows.remove(at))
}

/// The run ended: empty [`Slot`] of what was read of the server.
pub fn stopped(companion: &Companion) {
    companion.index().clear();
}

/// `companion.threads` (`secret`): one shelf's rows.
pub async fn threads(companion: &Companion, input: ThreadsInput) -> Result<ThreadsPageVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let limit = limit(input.limit)?;
    let after = mark(input.shelf, input.cursor.as_deref())?;
    let machines = input.machines == Some(true);
    shelf::page(companion, input.shelf, after.as_ref(), limit, machines).await
}

/// `companion.next` (`secret`): a shelf's first page once the index's
/// revision passes the one given, or after [`NEXT_WAIT`].
pub async fn next(companion: &Companion, input: NextInput) -> Result<ThreadsPageVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let limit = limit(input.limit)?;
    let machines = input.machines == Some(true);
    if machines {
        companion.index().linked.seen();
    }
    let passes = companion.notices().passes(input.revision);
    // A wait that ran out answers the page as it is.
    let _ = companion
        .until_off(tokio::time::timeout(NEXT_WAIT, passes))
        .await
        .map_err(Fault::Unavailable)?;
    if machines {
        companion.index().linked.seen();
    }
    shelf::page(companion, input.shelf, None, limit, machines).await
}

fn limit(limit: Option<u32>) -> Result<usize, Fault> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Fault::Invalid {
            field: "limit",
            detail: format!("must be between 1 and {MAX_LIMIT}"),
        });
    }
    Ok(limit as usize)
}

/// A cursor is a page's own `nextCursor`: the last row of it, on its shelf.
fn mark(shelf: Shelf, cursor: Option<&str>) -> Result<Option<Mark>, Fault> {
    cursor
        .map(|cursor| {
            Mark::read(shelf, cursor).ok_or_else(|| Fault::Invalid {
                field: "cursor",
                detail: "is not a cursor this shelf gave".to_owned(),
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests;
