//! One page of a shelf, read from the listing, and what of the server a page
//! asks for: the archive, and settled conversations older than the
//! snapshot's.

use std::cmp::Reverse;

use keeper_companion_api::{
    CompanionReason, OtherMachinesVm, Shelf, ShelfCountsVm, ThreadMachineVm, ThreadsPageVm,
};
use keeper_ports::companion::{ProjectRecord, ThreadRecord};

use super::linked::{LinkedRow, Named};
use super::place::{Mark, PinKey, Place};
use super::state::{rank, row_vm, shelf_of, state, subagent_counts};
use super::{ArchiveSet, More, Slot};
use crate::{Companion, Fault, Listing};

/// The most older settled conversations the server gives in one page.
const OLDER_PAGE: usize = 50;
/// Maximum epoch-change retries while reading the archive before giving up.
const MAX_ARCHIVE_RETRIES: usize = 8;

/// The settled shelf's groups: pinned first (CO/AD-7), then what the server
/// lists, then what is older than its list.
const SETTLED_PINNED: u8 = 0;
const LISTED: u8 = 1;
const OLDER: u8 = 2;

/// The machine of a row of this device's, in its [`Place`].
const HERE: &str = "";

fn pin_key(row: &ThreadRecord) -> PinKey<'_> {
    match (row.pinned_at_ms, row.pin_order_key.as_deref()) {
        (Some(_), Some(key)) => PinKey::Key(key),
        _ => PinKey::None,
    }
}

/// One row taken out of the listing, with what it shows beside it.
struct Taken {
    row: ThreadRecord,
    project: Option<ProjectRecord>,
    subagents: u32,
    /// The linked machine it is on, by its environment; `None` for this device.
    machine: Option<(String, Named)>,
}

/// A page taken out of the listing, before its texts are cleaned.
struct Page {
    /// The home the list is of.
    environment: String,
    rows: Vec<Taken>,
    next: Option<Mark>,
    counts: ShelfCountsVm,
    as_of_ms: u64,
    live: bool,
}

/// What a page is, or what it needs first.
enum Read {
    Page(Page),
    /// So many older settled conversations, asked for from here on.
    Older {
        epoch: u64,
        more: More,
        missing: usize,
    },
}

/// Which page of a shelf.
struct Asked<'a> {
    shelf: Shelf,
    after: Option<&'a Mark>,
    limit: usize,
    /// The linked machines' rows among them.
    machines: bool,
}

/// The fault of a page asked for before any list: why there is none.
fn unlisted(slot: &Slot) -> Fault {
    Fault::Unavailable(slot.reason().unwrap_or(CompanionReason::NotConnected))
}

/// `limit` rows of `shelf` after the row `after` names, or its first.
pub(super) async fn page(
    companion: &Companion,
    shelf: Shelf,
    after: Option<&Mark>,
    limit: usize,
    machines: bool,
) -> Result<ThreadsPageVm, Fault> {
    let revision = companion.notices().revision();
    let drives_revision = companion.notices().drives_revision();
    let slot = companion.index();
    if companion.listing(|listing| listing.as_of_ms()).is_none() {
        return Err(unlisted(slot));
    }
    if shelf == Shelf::Archived {
        archive_for(companion, after.is_none()).await?;
    }
    let asked = Asked {
        shelf,
        after,
        limit,
        machines,
    };
    let now_ms = companion.now_ms();
    let mut unanswered = None;
    let page = loop {
        let read = companion
            .listing(|listing| take(slot, listing, &asked, now_ms, unanswered.is_some()))
            .ok_or_else(|| unlisted(slot))?;
        match (read, unanswered.take()) {
            // While the server cannot answer, the rows read before.
            (Read::Page(page), Some(fault)) if page.rows.is_empty() => return Err(fault),
            (Read::Page(page), _) => break page,
            (
                Read::Older {
                    epoch,
                    more,
                    missing,
                },
                _,
            ) => {
                if let Err(fault) = read_older(companion, epoch, more, missing).await {
                    if !unreachable(&fault) {
                        return Err(fault);
                    }
                    unanswered = Some(fault);
                }
            }
        }
    };
    let archived = shelf == Shelf::Archived;
    let here = ThreadMachineVm {
        environment_id: page.environment.clone(),
        label: String::new(),
        here: true,
        old_ms: None,
    };
    let rows = page
        .rows
        .iter()
        .map(|taken| {
            let there = taken
                .machine
                .as_ref()
                .map(|(environment, named)| ThreadMachineVm {
                    environment_id: environment.clone(),
                    label: companion.clean(&named.label),
                    here: false,
                    old_ms: named.old_ms,
                });
            row_vm(
                companion,
                there.as_ref().unwrap_or(&here),
                &taken.row,
                taken.project.as_ref(),
                taken.subagents,
                now_ms,
                archived,
            )
        })
        .collect();
    let (others, machines) = if machines {
        slot.linked().vm(companion)
    } else {
        (OtherMachinesVm::default(), Vec::new())
    };
    Ok(ThreadsPageVm {
        revision,
        drives_revision,
        machines,
        others,
        environment_id: Some(page.environment),
        counts: page.counts,
        rows,
        next_cursor: page.next.map(|mark| mark.cursor(shelf)),
        as_of_ms: page.as_of_ms,
        live: page.live,
    })
}

/// A call the server did not answer, the switch still on: a page then shows
/// what was read before.
fn unreachable(fault: &Fault) -> bool {
    matches!(fault, Fault::Unavailable(reason) if *reason != CompanionReason::Off)
}

/// Have the archive a page shows: read for its `first` page and whenever what
/// was read may be behind. While the server cannot answer it is the archive as
/// last read, which one from before the list shown is only while that is not
/// live either.
async fn archive_for(companion: &Companion, first: bool) -> Result<(), Fault> {
    let slot = companion.index();
    let (read, behind) = slot.archive_read();
    if !first && read && !behind {
        return Ok(());
    }
    match read_archive(companion).await {
        Err(fault) if unreachable(&fault) => {
            let (read_now, behind_now) = slot.archive_read();
            let live = companion.listing(|listing| listing.live());
            if read_now && !(behind_now && live) {
                Ok(())
            } else {
                Err(fault)
            }
        }
        answer => answer,
    }
}

/// Read the archive, whole, into the slot.
pub(super) async fn read_archive(companion: &Companion) -> Result<(), Fault> {
    let slot = companion.index();
    for _ in 0..MAX_ARCHIVE_RETRIES {
        let epoch = slot.epoch();
        let archived = companion.ask(|server| server.archived()).await?;
        let freshness: std::collections::HashMap<
            String,
            crate::neighbours::SubjectThreadFreshness,
        > = archived
            .threads
            .iter()
            .filter(|row| row.subagent_of.is_none())
            .map(|row| {
                (
                    row.id.clone(),
                    crate::neighbours::SubjectThreadFreshness::from_record(row, true),
                )
            })
            .collect();
        let outcome = companion.listing(|listing| {
            let outcome = slot.set_archive_checked(epoch, archived.sequence, archived.threads);
            if outcome == ArchiveSet::Kept {
                add_unknown(listing, archived.projects);
            }
            outcome
        });
        match outcome {
            ArchiveSet::Kept => {
                companion.neighbours().reconcile_archive(&freshness);
                return Ok(());
            }
            // A whole list came meanwhile, so this reply is of the epoch before.
            ArchiveSet::EpochChanged => {}
            // Older than this epoch's monotonic `archive_floor`: rows and
            // project metadata were discarded without clearing `behind`.
            ArchiveSet::Stale => {
                return Err(Fault::Unavailable(CompanionReason::NotRunning));
            }
        }
    }
    Err(Fault::Unavailable(CompanionReason::NotRunning))
}

/// Read a page of the older settled conversations into the slot, `missing` of
/// them or as many as the server gives at once. One of a list since replaced,
/// or that another page read meanwhile, is dropped.
async fn read_older(
    companion: &Companion,
    epoch: u64,
    more: More,
    missing: usize,
) -> Result<(), Fault> {
    let from = match &more {
        More::From(cursor) => Some(cursor.clone()),
        More::Unasked | More::End => None,
    };
    let limit = u32::try_from(missing.min(OLDER_PAGE)).unwrap_or(1);
    let page = companion
        .ask(|server| server.older_settled(from, limit))
        .await?;
    companion.listing(|listing| {
        if companion
            .index()
            .add_older(epoch, &more, page.threads, page.next)
        {
            add_unknown(listing, page.projects);
        }
    });
    Ok(())
}

/// Know the projects of `projects` no list or change named: of those it did,
/// it has the newer.
fn add_unknown(listing: &mut Listing, mut projects: Vec<ProjectRecord>) {
    projects.retain(|project| listing.project(&project.id).is_none());
    listing.add_projects(projects);
}

/// The page `asked` for out of the listing, or what it needs of the server
/// first; `None` while nothing is listed. `unanswered`: the server was asked
/// and did not answer, so the page is of what there is.
///
/// A settled page is filled from the server until it is whole or there is no
/// more, but for a first page the listing has any row for: that asks nothing.
fn take(
    slot: &Slot,
    listing: &Listing,
    asked: &Asked<'_>,
    now_ms: u64,
    unanswered: bool,
) -> Option<Read> {
    let as_of_ms = listing.as_of_ms()?;
    let linked = if asked.machines {
        slot.linked().rows(now_ms)
    } else {
        Vec::new()
    };
    let cached = slot.cached();
    let mut active: Vec<(Place<'_>, &ThreadRecord)> = Vec::new();
    let mut settled: Vec<(Place<'_>, &ThreadRecord)> = Vec::new();
    for row in listing.threads().filter(|row| row.subagent_of.is_none()) {
        let state = state(row, now_ms, false);
        match shelf_of(state) {
            Shelf::Active => {
                let place = (
                    rank(row, state),
                    pin_key(row),
                    Reverse(Some(row.updated_at_ms)),
                    HERE,
                    &*row.id,
                );
                active.push((place, row));
            }
            Shelf::Settled => {
                let group = if row.pinned_at_ms.is_some() {
                    SETTLED_PINNED
                } else {
                    LISTED
                };
                settled.push((
                    (
                        group,
                        pin_key(row),
                        Reverse(row.settled_at_ms),
                        HERE,
                        &*row.id,
                    ),
                    row,
                ));
            }
            Shelf::Archived => {}
        }
    }
    for (environment, _, rows) in &linked {
        for LinkedRow { row, .. } in rows {
            let state = state(row, now_ms, false);
            // Only the active ones: the other shelves are this device's.
            if shelf_of(state) == Shelf::Active {
                let at = Reverse(Some(row.updated_at_ms));
                let place = (
                    rank(row, state),
                    pin_key(row),
                    at,
                    environment.as_str(),
                    &*row.id,
                );
                active.push((place, row));
            }
        }
    }
    // What is listed is in no other place, whatever was read of it before.
    let unlisted = |row: &&ThreadRecord| listing.thread(&row.id).is_none();
    let archive_rows = || cached.archived().iter().filter(unlisted);
    let archived: Vec<(Place<'_>, &ThreadRecord)> = archive_rows()
        .filter(|row| row.subagent_of.is_none())
        .map(|row| {
            let group = u8::from(row.pinned_at_ms.is_none());
            (
                (
                    group,
                    pin_key(row),
                    Reverse(row.archived_at_ms),
                    HERE,
                    &*row.id,
                ),
                row,
            )
        })
        .collect();
    let more_on_server = match &cached.more {
        More::Unasked => listing.older_settled() > 0,
        More::From(_) => true,
        More::End => false,
    };
    let any_settled = !settled.is_empty();
    let listed = settled.len();
    let older = cached.older.iter().filter(unlisted);
    settled.extend(older.map(|row| {
        (
            (
                OLDER,
                PinKey::None,
                Reverse(row.settled_at_ms),
                HERE,
                &*row.id,
            ),
            row,
        )
    }));
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let counts = ShelfCountsVm {
        active: count(active.len()),
        settled: if more_on_server {
            count(listed).saturating_add(listing.older_settled())
        } else {
            count(settled.len())
        },
        archived: count(archived.len()),
    };
    let mut rows = match asked.shelf {
        Shelf::Active => active,
        Shelf::Settled => settled,
        Shelf::Archived => archived,
    };
    if let Some(after) = asked.after {
        rows.retain(|(place, _)| *place > after.place());
    }
    rows.sort_unstable_by_key(|(place, _)| *place);
    let more_on_server = more_on_server && asked.shelf == Shelf::Settled;
    let whole = rows.len() >= asked.limit || (asked.after.is_none() && any_settled);
    if more_on_server && !whole && !unanswered {
        return Some(Read::Older {
            epoch: cached.epoch,
            more: cached.more.clone(),
            missing: asked.limit - rows.len(),
        });
    }
    let more = rows.len() > asked.limit || more_on_server;
    rows.truncate(asked.limit);
    let next = rows
        .last()
        .filter(|_| more)
        .map(|(place, _)| Mark::of(*place));
    let subagents = if asked.shelf == Shelf::Archived {
        subagent_counts(listing.threads().chain(archive_rows()))
    } else {
        subagent_counts(listing.threads())
    };
    let rows =
        rows.into_iter()
            .map(|((_, _, _, environment, _), row)| {
                let there = linked.iter().find(|(id, ..)| id == environment).and_then(
                    |(id, named, rows)| {
                        let taken = rows.iter().find(|one| one.row.id == row.id)?;
                        Some((id, named, taken))
                    },
                );
                match there {
                    Some((id, named, taken)) => Taken {
                        row: row.clone(),
                        project: taken.project.clone(),
                        subagents: taken.subagents,
                        machine: Some((id.clone(), named.clone())),
                    },
                    None => Taken {
                        row: row.clone(),
                        project: listing.project(&row.project_id).cloned(),
                        subagents: subagents.get(&row.id).copied().unwrap_or(0),
                        machine: None,
                    },
                }
            })
            .collect();
    Some(Read::Page(Page {
        environment: listing.environment().to_owned(),
        rows,
        next,
        counts,
        as_of_ms,
        live: listing.live(),
    }))
}
