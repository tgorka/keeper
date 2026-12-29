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
        for (entry_id, _) in &waiting {
            not_kept(&locks).remove(entry_id);
        }
        return Ok(0);
    }
    let drafts = LiveDrafts::new(layout, &store, membership);
    let of_theirs = drafts.all().into_iter();
    let of_theirs = of_theirs.filter(|draft| draft.actor == source.actor);
    for entry_id in of_theirs
        .map(|draft| draft.entry_id)
        .collect::<BTreeSet<_>>()
    {
        if drafts.left() {
            for (remaining, _) in &waiting {
                not_kept(&locks).remove(remaining);
            }
            return Ok(0);
        }
        if !still() {
            return Ok(0);
        }
        // A page open here or another keeper bringing it home looks at the row itself.
        if is_open_here(&locks, &entry_id) {
            continue;
        }
        if let Ok(_alone) = drafts.alone(&entry_id, &source.actor, Duration::ZERO) {
            note_arrivals(source, &drafts, &entry_id);
        }
    }
    let mut kept = 0;
    for (entry_id, commits) in &waiting {
        if drafts.left() {
            for (remaining, _) in &waiting {
                not_kept(&locks).remove(remaining);
            }
            break;
        }
        if !still() {
            break;
        }
        match keep(source, &drafts, &locks, entry_id, commits) {
            Ok(written) => {
                not_kept(&locks).remove(entry_id);
                kept += usize::from(written);
                if drafts.left() {
                    for (remaining, _) in &waiting {
                        not_kept(&locks).remove(remaining);
                    }
                    break;
                }
            }
            Err(error) => {
                tracing::warn!(domain = %source.database, %entry_id, %error, "files: the last words of a live file got no draft");
            }
        }
    }
    Ok(kept)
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
    let claimed = drafts.of_actor_claimed(entry_id, &source.actor).drafts;
    if claimed.is_empty() && drafts.has_actor_draft(entry_id, &source.actor) {
        // It is locked by a session that lives.
        return Ok(false);
    }
    // A draft is written after the commits it names.
    let names_all = |named: &Vec<String>| commits.iter().all(|commit| named.contains(commit));
    if claimed.iter().any(|(_, draft)| names_all(&draft.commits)) {
        return Ok(false);
    }
    let before = claimed.first().map(|(_, draft)| draft);
    let made = draft_of_what_waits(source.replica.as_ref(), entry_id, &source.actor, before)?;
    let made = match made {
        Waits::Nothing => return Ok(false),
        Waits::NoPlace => {
            return Err(FilesError::Row(
                "what waits of it was made for another opening".to_owned(),
            ))
        }
        Waits::Draft(made) => made,
    };
    if drafts.left() {
        return Ok(false);
    }
    let mut place = drafts.claim_new_place(entry_id)?;
    match drafts.save(&mut place, &made) {
        Ok(SavedDraft::Verified) => {}
        // Written, and good for nothing before somebody can say whose it is.
        Ok(SavedDraft::Unverified) => {
            return Err(FilesError::Storage("live draft: not verified".to_owned()))
        }
        Err(error) => {
            if drafts.left() {
                place.release_lock_only();
                return Ok(false);
            }
            place.remove();
            return Err(error);
        }
    }
    // One draft for one file, and the new one is on the disk.
    for (owned, draft) in claimed {
        if made.has_all_of(&draft) {
            owned.remove();
        }
    }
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
        if self.local.left().ok().flatten().is_some() {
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
