//! The last words of a live file, where only the outbox has them.
//!
//! While the connection stands an edit gets no draft for its first second: it is with the server in
//! moments ([`crate::live_editor`], `OWED_GRACE`). A process killed in that second leaves it in the
//! replica's outbox alone. The next one would send it as soon as it is linked, and by then the
//! server may have closed the file and somebody opened it anew. That opening takes the commit, has
//! no place for it, and with its row the last copy of the words is gone from here.
//!
//! So before a replica is linked ([`keeper_ports::BeforeLink`]) such words get the draft their
//! session had no time to write, from what is on this disk: the document as the server sent it last,
//! and the outbox over it. From there on it is a draft like any other ([`crate::live_draft`]).
//!
//! It is also the last moment for the drafts that are there already. An edit may have arrived after
//! its draft was written, with the process killed before the page looked. The row of its opening
//! says so, and the next one, which the first round may bring, does not.
//!
//! # Once or twice, never gone
//!
//! The server may have taken the edit before the process was killed, and only its answer was lost.
//! The edit waits here all the same, and gets its draft. While its opening stands that is seen, and
//! it stands once. If the file was closed and opened anew meanwhile, nobody here can tell, and the
//! edit is brought a second time. Without this look it stood once in that case, and was gone in the
//! other. That is the choice made here (2026-12-28): a line that is gone nobody gets back, and one
//! that stands twice is seen and can be deleted.

use std::collections::BTreeSet;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use keeper_files_api::live_file::LIVE_TABLE;
use keeper_ports::Source;
use serde_json::Value;

use crate::live_draft::{any_kept, LiveDrafts, SavedDraft};
use crate::live_editor::{draft_of_what_waits, Waits};
use crate::live_join::note_arrivals;
use crate::local::LocalStore;
use crate::{Files, FilesError, Layout, LayoutLocks, Membership};

/// How many files the sentence names.
const NAMED: usize = 3;

/// Give every live file a draft whose edits wait in the outbox of `source` and that no draft names,
/// and take out of the drafts that are there what arrived after they were written: only as long as
/// the row of their opening is on this disk can that be told.
/// `still` is asked before each file: `false` ends it. Answers how many were written. What could
/// not be is said in the log, and on its drive's card until somebody opens the file.
///
/// # Errors
/// Nothing could be looked for: the replica or this device's files state cannot be read.
pub fn keep_what_waits(
    server: &str,
    source: &Source,
    layout: &Layout,
    still: &dyn Fn() -> bool,
) -> Result<usize, FilesError> {
    let mut waiting = Vec::new();
    for row in source
        .replica
        .query(&format!("SELECT id FROM {LIVE_TABLE} ORDER BY id"), &[])?
    {
        if !still() {
            return Ok(0);
        }
        let Some(entry_id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        let commits = source.replica.row_writes(LIVE_TABLE, entry_id, None)?;
        if !commits.pending.is_empty() {
            waiting.push((entry_id.to_owned(), commits.pending));
        }
    }
    if waiting.is_empty() && !any_kept(layout) {
        return Ok(0);
    }
    if !still() {
        return Ok(0);
    }
    let locks = crate::layout_locks(&layout.local_db);
    // Until one is kept it is not, also where this never comes to an end.
    not_kept(&locks).extend(waiting.iter().map(|(entry_id, _)| entry_id.clone()));
    let store = Arc::new(LocalStore::open(
        &layout.local_db,
        server,
        &source.database,
    )?);
    let membership = Membership::now(&store)?;
    if !membership.is_held()? {
        // Nothing is written of a domain that was left.
        clear_not_kept(&locks, &waiting);
        return Ok(0);
    }
    let drafts = LiveDrafts::new(layout, &store, membership);
    let mut kept = 0;
    let mut seen_waiting = BTreeSet::new();
    // Protect entries with edits waiting in the outbox alone first so data-loss protection always
    // precedes deduplication if the pre-link timeout ends the look early.
    for (entry_id, commits) in &waiting {
        if drafts.left() {
            clear_not_kept(&locks, &waiting);
            return Ok(0);
        }
        if !still() {
            return Ok(kept);
        }
        seen_waiting.insert(entry_id.as_str());
        if !is_open_here(&locks, entry_id) {
            if let Ok(_alone) = drafts.alone(entry_id, &source.actor, Duration::ZERO) {
                note_arrivals(source, &drafts, entry_id);
            }
        }
        if drafts.left() {
            clear_not_kept(&locks, &waiting);
            return Ok(0);
        }
        match keep(source, &drafts, &locks, entry_id, commits) {
            Ok(written) => {
                not_kept(&locks).remove(entry_id);
                kept += usize::from(written);
                if drafts.left() {
                    clear_not_kept(&locks, &waiting);
                    return Ok(0);
                }
            }
            Err(error) => {
                tracing::warn!(domain = %source.database, %entry_id, %error, "files: the last words of a live file got no draft");
            }
        }
    }
    // Then trim what already arrived out of drafts that have nothing waiting in the outbox.
    let of_theirs = drafts.all().into_iter();
    let of_theirs = of_theirs.filter(|draft| draft.actor == source.actor);
    for entry_id in of_theirs
        .map(|draft| draft.entry_id)
        .collect::<BTreeSet<_>>()
    {
        if seen_waiting.contains(entry_id.as_str()) {
            continue;
        }
        if drafts.left() || !still() {
            break;
        }
        // A page open here or another keeper bringing it home looks at the row itself.
        if is_open_here(&locks, &entry_id) {
            continue;
        }
        if let Ok(_alone) = drafts.alone(&entry_id, &source.actor, Duration::ZERO) {
            note_arrivals(source, &drafts, &entry_id);
        }
    }
    Ok(kept)
}

fn clear_not_kept(locks: &LayoutLocks, waiting: &[(String, Vec<String>)]) {
    let mut held = not_kept(locks);
    for (entry_id, _) in waiting {
        held.remove(entry_id);
    }
}

fn is_open_here(locks: &LayoutLocks, entry_id: &str) -> bool {
    let open = locks.live.lock().unwrap_or_else(PoisonError::into_inner);
    open.get(entry_id).is_some_and(|open| {
        let open = open.upgrade();
        open.is_some_and(|open| open.try_lock().map_or(true, |open| !open.is_closed()))
    })
}

/// Whether a draft was written. None is needed where one names all of `commits`, or where somebody
/// has the file in hand. An edit the server has already, without this device having heard so, gets
/// one as well (see the head of this file).
fn keep(
    source: &Source,
    drafts: &LiveDrafts,
    locks: &LayoutLocks,
    entry_id: &str,
    commits: &[String],
) -> Result<bool, FilesError> {
    // A page that is open here goes on over this replica, and has its words itself.
    if is_open_here(locks, entry_id) {
        return Ok(false);
    }
    // Another keeper on this folder brings its draft home.
    let Ok(_alone) = drafts.alone(entry_id, &source.actor, Duration::ZERO) else {
        return Ok(false);
    };
    let found = drafts.of_actor_claimed(entry_id, &source.actor);
    if found.unreadable > 0 {
        tracing::warn!(
            unreadable = found.unreadable,
            entry_id,
            "files: unreadable live draft kept untouched on this device"
        );
    }
    let claimed = found.drafts;
    if claimed.is_empty() && drafts.has_actor_draft(entry_id, &source.actor) {
        // It is locked by a session that lives.
        return Ok(false);
    }
    let release = |claimed: Vec<(crate::live_draft::OwnedDraft, crate::live_draft::LiveDraft)>| {
        for (owned, _) in claimed {
            owned.release_lock_only();
        }
    };
    // A draft is written after the commits it names.
    let names_all = |named: &Vec<String>| commits.iter().all(|commit| named.contains(commit));
    if claimed.iter().any(|(_, draft)| names_all(&draft.commits)) {
        release(claimed);
        return Ok(false);
    }
    let before = claimed.first().map(|(_, draft)| draft);
    let made = match draft_of_what_waits(source.replica.as_ref(), entry_id, &source.actor, before) {
        Ok(Waits::Nothing) => {
            release(claimed);
            return Ok(false);
        }
        Ok(Waits::NoPlace) => {
            release(claimed);
            return Err(FilesError::Row(
                "what waits of it was made for another opening".to_owned(),
            ));
        }
        Ok(Waits::Draft(made)) => made,
        Err(error) => {
            release(claimed);
            return Err(error);
        }
    };
    if drafts.left() {
        release(claimed);
        return Ok(false);
    }
    let mut place = match drafts.claim_new_place(entry_id) {
        Ok(place) => place,
        Err(error) => {
            release(claimed);
            return Err(error);
        }
    };
    match drafts.save(&mut place, &made) {
        Ok(SavedDraft::Verified) => {}
        // Written, and good for nothing before somebody can say whose it is.
        Ok(SavedDraft::Unverified) => {
            release(claimed);
            place.release_lock_only();
            return Err(FilesError::Storage("live draft: not verified".to_owned()));
        }
        Err(error) => {
            release(claimed);
            if drafts.left() {
                place.release_lock_only();
                return Ok(false);
            }
            place.remove();
            return Err(error);
        }
    }
    // One draft for one file, and the new one is on the disk.
    let mut iter = claimed.into_iter();
    while let Some((owned, draft)) = iter.next() {
        if drafts.left() {
            owned.release_lock_only();
            for (rest, _) in iter {
                rest.release_lock_only();
            }
            break;
        }
        if made.has_all_of(&draft) {
            owned.remove();
        } else {
            owned.release_lock_only();
        }
    }
    place.release_lock_only();
    Ok(true)
}

fn not_kept(locks: &LayoutLocks) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
    locks
        .not_kept
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl Files {
    /// Somebody has the file open.
    pub(crate) fn seen(&self, entry_id: &str) {
        not_kept(&self.locks).remove(entry_id);
    }

    /// What the card of `drive` says of the files in it whose last words got no draft.
    pub(crate) fn not_kept_here(&self, drive: &str) -> Option<String> {
        if self.lesser || self.local.left().ok().flatten().is_some() {
            return None;
        }
        let entries: Vec<String> = not_kept(&self.locks).iter().cloned().collect();
        let mut paths: Vec<String> = entries
            .iter()
            .filter_map(|entry_id| {
                let entry = self.entry(entry_id).ok()??;
                let (there, path) = self.path_of(&entry).ok()?;
                (there == drive).then_some(path)
            })
            .collect();
        paths.sort();
        let more = paths.len().saturating_sub(NAMED);
        paths.truncate(NAMED);
        let named = paths.join(", ");
        match (paths.len(), more) {
            (0, _) => None,
            (_, 0) => Some(format!(
                "keeper could not keep a copy of what you typed last in {named}. Open it and see whether your last words are there."
            )),
            (_, more) => Some(format!(
                "keeper could not keep a copy of what you typed last in {named} and {more} more. Open them and see whether your last words are there."
            )),
        }
    }
}
