//! A drive's files and its live files, brought together (story keeperbook 4.1).
//!
//! The same page reaches the server by two ways: as a live file, and as a put (a file saved in
//! the drive's folder, or `files.put` made offline). The server merges a put into the live file
//! while the put is based on the revision the file has. A live file is saved every thirty
//! seconds, so a put that waited is soon based on an older one, and used to become a conflict
//! copy of a page somebody is editing. Here such a put is merged into the live file instead:
//! three ways, from the text it was made from.
//!
//! A file nobody edits live keeps its rule: a conflict copy, and no merge.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use keeper_files_api::live_file::{
    live_key_for, LiveJoinAnswer, LiveJoinStatus, LiveUnsavedDraft, FILES_LIVE_LIMITS,
    SERVER_QUERY_LIVE_STATUS,
};
use keeper_ports::{Delivery, Source};
use serde_json::{json, Value};

use crate::live_draft::LiveDrafts;
use crate::live_editor::{less_what_arrived, LiveSession, LEAVE_WAIT};
use crate::queue::{Pending, PendingOp};
use crate::{Files, FilesError, Target};

/// A session as its page, the folder rounds and a rebinding share it.
pub type SharedSession = Arc<Mutex<LiveSession>>;

/// The bringing home of one file's draft: whoever has the lock does it.
#[derive(Default)]
pub(crate) struct Bringing {
    /// What the last one left to whoever waited.
    left: Mutex<Option<HandedOver>>,
    /// How many pages wait to open the file.
    waiting: AtomicUsize,
}

/// What a page gets that opened its file while its draft was brought home in the background.
enum HandedOver {
    /// The session, with the draft in it.
    Session(SharedSession),
    /// There is none to be had: what the server, or its silence, said a moment ago.
    Answer(Box<LiveJoinAnswer>),
}

/// How long a page waits for another keeper on the same folder to have brought its draft home.
const ANOTHER_PROCESS_WAIT: Duration = Duration::from_secs(10);

fn text_of(path: &std::path::Path) -> Option<String> {
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    (!text.contains('\0') && text.len() <= FILES_LIVE_LIMITS.max_bytes).then_some(text)
}

/// Write down which edits of the draft have arrived, as far as this device's disk knows it now.
/// Later it may not: once the file is opened anew only the texts are left to compare. Only
/// unlocked drafts are touched; drafts held by an active live session are skipped.
pub(crate) fn note_arrivals(source: &Source, drafts: &LiveDrafts, entry_id: &str) {
    if drafts.left() {
        return;
    }
    let claimed = drafts.of_actor_claimed(entry_id, &source.actor);
    if claimed.unreadable > 0 {
        tracing::warn!(
            unreadable = claimed.unreadable,
            entry_id,
            "files: unreadable live draft kept untouched on this device"
        );
    }
    let mut iter = claimed.drafts.into_iter();
    while let Some((mut owned, draft)) = iter.next() {
        if drafts.left() {
            owned.release_lock_only();
            for (rest, _) in iter {
                rest.release_lock_only();
            }
            return;
        }
        match less_what_arrived(source.replica.as_ref(), &draft) {
            Some(None) => {
                if drafts.left() {
                    owned.release_lock_only();
                    for (rest, _) in iter {
                        rest.release_lock_only();
                    }
                    return;
                }
                owned.remove();
            }
            Some(Some(left)) => {
                if let Err(error) = drafts.save(&mut owned, &left) {
                    if drafts.left() {
                        owned.release_lock_only();
                        for (rest, _) in iter {
                            rest.release_lock_only();
                        }
                        return;
                    }
                    tracing::warn!(%error, "files: a live draft was not brought up to date");
                }
            }
            None => {}
        }
    }
}

impl Files {
    /// The live files this process has open in the domain, less those that ended.
    fn open_live(&self) -> std::sync::MutexGuard<'_, HashMap<String, Weak<Mutex<LiveSession>>>> {
        let mut open = self
            .locks
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // A session at work is not waited for: it has not ended.
        open.retain(|_, session| {
            session.upgrade().is_some_and(|session| {
                session
                    .try_lock()
                    .map_or(true, |session| !session.is_closed())
            })
        });
        open
    }

    /// The live session on `entry_id` in this process.
    fn live_here(&self, entry_id: &str) -> Option<SharedSession> {
        self.open_live().get(entry_id).and_then(Weak::upgrade)
    }

    /// The live keys this process has open in the domain.
    fn live_keys(&self) -> Vec<String> {
        self.open_live()
            .keys()
            .map(|entry| live_key_for(&self.source.database, entry))
            .collect()
    }

    /// The lock of whoever brings the draft of `entry_id` home. A draft has one bringer: two that
    /// read the same one would each write its words into the file as their own. The process that
    /// has it may be killed; the draft is on the disk until its words are, so the next one finds
    /// all there is. Whoever holds it does not take the queue's lock: a put that is merged takes
    /// the two the other way round.
    fn bringing(&self, entry_id: &str) -> Arc<Bringing> {
        let mut bringing = self
            .locks
            .bringing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        bringing.retain(|_, one| Arc::strong_count(one) > 1);
        Arc::clone(bringing.entry(entry_id.to_owned()).or_default())
    }

    /// [`LiveSession::join`], with what this device still owes the file: the draft an earlier
    /// session left, and the puts of it that wait in the queue. Both are in the text answered,
    /// or on their way into it, once.
    pub fn join_live(
        &self,
        entry_id: &str,
        unsaved: Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
    ) -> (LiveJoinAnswer, Option<SharedSession>) {
        let bringing = self.bringing(entry_id);
        bringing.waiting.fetch_add(1, Ordering::SeqCst);
        let mut held = bringing.left.lock().unwrap_or_else(PoisonError::into_inner);
        bringing.waiting.fetch_sub(1, Ordering::SeqCst);
        match held.take() {
            Some(HandedOver::Session(session)) => {
                let taken =
                    self.take_from_background(entry_id, &session, &unsaved, coalesce_window);
                if let Some(answer) = taken {
                    drop(held);
                    self.flush_into(entry_id);
                    // Whoever has the file before them sees what is in it.
                    self.seen(entry_id);
                    return (answer, Some(session));
                }
                self.leave_live(entry_id, &session, Duration::ZERO);
            }
            // Asked just now for this very file: asked again it would keep the person waiting
            // for as long once more.
            Some(HandedOver::Answer(answer)) => return (*answer, None),
            None => {}
        }
        let alone = LiveDrafts::of(self).alone(entry_id, &self.source.actor, ANOTHER_PROCESS_WAIT);
        let (answer, session) = self.join_held(entry_id, unsaved, coalesce_window, alone.is_ok());
        drop((alone, held));
        self.copies_beside();
        let Some(session) = session else {
            return (answer, None);
        };
        self.flush_into(entry_id);
        // Whoever has the file before them sees what is in it.
        self.seen(entry_id);
        let answer = session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .join_answer();
        (answer, Some(session))
    }

    /// With no lock held that somebody has who holds the queue's.
    fn copies_beside(&self) -> usize {
        self.place_copies().unwrap_or_else(|error| {
            tracing::warn!(%error, "files: words that were set aside still wait");
            0
        })
    }

    /// After a session is there for them, and with its lock free: a waiting put whose base went by
    /// is merged into it.
    fn flush_into(&self, entry_id: &str) {
        if let Err(error) = self.flush_entry(entry_id) {
            tracing::warn!(%error, "files: what waited for a live page was not sent");
        }
    }

    /// A page goes on with the session that brought its draft home. `None`: it is of no use to it,
    /// closed meanwhile, or over a replica that is not this page's.
    fn take_from_background(
        &self,
        entry_id: &str,
        session: &SharedSession,
        unsaved: &Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
    ) -> Option<LiveJoinAnswer> {
        let mut open = session.lock().unwrap_or_else(PoisonError::into_inner);
        if !Arc::ptr_eq(&open.source().replica, &self.source.replica) {
            return None;
        }
        let answer = open
            .join_again(unsaved.clone())
            .filter(|answer| answer.status != LiveJoinStatus::TooLarge)?;
        open.coalesce_for(coalesce_window);
        drop(open);
        self.open_live()
            .insert(entry_id.to_owned(), Arc::downgrade(session));
        Some(answer)
    }

    /// Join, always enabling this session's own draft persistence, and bring prior drafts home
    /// when `recover_prior` is true (this process holds the entry lock).
    fn join_held(
        &self,
        entry_id: &str,
        unsaved: Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
        recover_prior: bool,
    ) -> (LiveJoinAnswer, Option<SharedSession>) {
        if recover_prior {
            // Before the server is asked, which may have closed the draft's opening by now.
            note_arrivals(&self.source, &LiveDrafts::of(self), entry_id);
        }
        let (answer, session) = LiveSession::join(
            self.source.clone(),
            entry_id,
            unsaved,
            coalesce_window,
            &self.live_keys(),
        );
        let Some(mut session) = session else {
            return (answer, None);
        };
        session.keep_drafts_in(LiveDrafts::of(self), recover_prior);
        let session = Arc::new(Mutex::new(session));
        self.open_live()
            .insert(entry_id.to_owned(), Arc::downgrade(&session));
        (answer, Some(session))
    }

    /// Bring the drafts home whose page nobody opened again: the process was killed, and the
    /// server had closed the file before it heard of them. Answers how many still wait. A draft
    /// whose commits are still on their way is left to them.
    pub fn settle_live_drafts(&self) -> Result<usize, FilesError> {
        self.guard_left()?;
        let drafts = LiveDrafts::of(self);
        self.leaves_drafts_alone(&drafts);
        let mut waiting = 0;
        let actor = &self.source.actor;
        let owed = |entry_id: &str| usize::from(drafts.has_actor_draft(entry_id, actor));
        let mut seen_entries = std::collections::HashSet::new();
        for found in drafts.all() {
            if found.actor != *actor || !seen_entries.insert(found.entry_id.clone()) {
                continue;
            }
            // A save of the file that is on its way goes first. It was made over the version the
            // file still has; behind what this brings it would become a copy beside the file.
            if self.has_put_under_way(&found.entry_id)? {
                waiting += 1;
                continue;
            }
            // Held until this has left: a page that opens meanwhile waits for it, and finds the
            // draft and the file's rows as this leaves them.
            let bringing = self.bringing(&found.entry_id);
            let Ok(mut held) = bringing.left.try_lock() else {
                waiting += 1;
                continue;
            };
            let Ok(_alone) = drafts.alone(&found.entry_id, actor, Duration::ZERO) else {
                waiting += 1;
                continue;
            };
            if self.live_here(&found.entry_id).is_some() {
                continue;
            }
            note_arrivals(&self.source, &drafts, &found.entry_id);
            // As it is now that nobody else has it; drafts locked by an active session are skipped.
            let claimed = drafts.of_actor_claimed(&found.entry_id, actor);
            if claimed.unreadable > 0 {
                tracing::warn!(
                    unreadable = claimed.unreadable,
                    entry_id = %found.entry_id,
                    "files: unreadable live draft kept untouched on this device"
                );
            }
            let left = claimed.drafts;
            if left.is_empty() {
                if drafts.has_actor_draft(&found.entry_id, actor) {
                    waiting += 1;
                }
                continue;
            }
            // The file is gone, and nobody opens it any more: its words come back beside it.
            let gone = |entry: keeper_files_api::rows::Entry| {
                entry.lifecycle != keeper_files_api::rows::Lifecycle::Live
            };
            if self.entry(&found.entry_id)?.is_some_and(gone) {
                for (owned, draft) in left {
                    if draft.changes_nothing() {
                        owned.remove();
                    } else {
                        match drafts.set_aside_owned(owned, &draft) {
                            Ok(crate::live_draft::SetAside::Moved) => {}
                            Ok(crate::live_draft::SetAside::DestinationOccupied) => {
                                tracing::warn!(
                                    entry_id = %found.entry_id,
                                    "files: conflict copy destination already occupied; preserving draft"
                                );
                                waiting += 1;
                            }
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    entry_id = %found.entry_id,
                                    "files: a live draft could not be set aside"
                                );
                                waiting += 1;
                            }
                        }
                    }
                }
                continue;
            }
            let mut on_the_way = false;
            for commit in left.iter().flat_map(|(_, draft)| &draft.commits) {
                on_the_way |= self.source.replica.delivery(commit)? == Delivery::Pending;
            }
            if on_the_way {
                waiting += 1;
                continue;
            }
            let entry_id = left[0].1.entry_id.clone();
            // Release per-draft locks before `join_held` claims them (we still hold `bringing`
            // and `_alone`, so no other recoverer can race in between).
            drop(left);
            // Also what the server took: another opening of the file may have, and then it is not
            // in it. In its own opening a draft that arrived changes nothing, and goes.
            let (answer, session) = self.join_held(&entry_id, None, Duration::ZERO, true);
            // A page that waits goes on from here: with the session as it is, its edits on their
            // way, or with the answer there was.
            let awaited = || bringing.waiting.load(Ordering::SeqCst) > 0;
            let Some(session) = session else {
                if awaited() {
                    *held = Some(HandedOver::Answer(Box::new(answer)));
                }
                waiting += owed(&entry_id);
                continue;
            };
            let start = Instant::now();
            while !awaited() && start.elapsed() < LEAVE_WAIT {
                if session
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .all_arrived()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if awaited() {
                *held = Some(HandedOver::Session(session));
                continue;
            }
            self.leave_live(&entry_id, &session, Duration::ZERO);
            waiting += owed(&entry_id);
        }
        Ok(waiting + self.copies_beside())
    }

    /// Leave a session nobody looks at. The file is not closed for it: the person may be opening
    /// the page at this moment, on this very device, and the server closes and saves a file
    /// nobody is present on by itself.
    fn leave_live(&self, entry_id: &str, session: &SharedSession, wait: Duration) {
        {
            let mut open = self.open_live();
            let ours = open
                .get(entry_id)
                .is_some_and(|there| std::ptr::eq(there.as_ptr(), Arc::as_ptr(session)));
            if ours {
                open.remove(entry_id);
            }
        }
        let remaining = self.live_keys();
        session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .leave_within(wait, false, &remaining);
    }

    /// Whether the bytes of `pending`, which the server answered with a conflict, are in the
    /// live file now. `false`: nobody edits it live, it is no text, or what it was made from is
    /// not to be had; then the conflict copy keeps them. Called with the queue's lock held, so
    /// nothing here may flush.
    pub(crate) fn merged_live(&self, pending: &Pending) -> bool {
        let PendingOp::Replace {
            entry_id,
            expected_revision,
            ..
        } = &pending.op
        else {
            return false;
        };
        if usize::try_from(pending.size).map_or(true, |size| size > FILES_LIVE_LIMITS.max_bytes) {
            return false;
        }
        let here = self.live_here(entry_id);
        if here.is_none() && !self.live_elsewhere(entry_id) {
            return false;
        }
        let Some(mine) = self.waiting_text(pending) else {
            return false;
        };
        let base = self
            .get_at(
                &Target::Entry(entry_id.clone()),
                Some(expected_revision),
                &mut |_| {},
            )
            .ok()
            .and_then(|(fetched, _)| text_of(&fetched.file));
        let Some(base) = base else {
            return false;
        };
        // Without a session here one is made for this alone, and it brings the draft home too. A
        // page may have opened while this waited.
        let bringing = self.bringing(entry_id);
        let _held = here
            .is_none()
            .then(|| bringing.left.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some(session) = here.or_else(|| self.live_here(entry_id)) {
            return session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take_in(&base, &mine);
        }
        let drafts = LiveDrafts::of(self);
        let Ok(_alone) = drafts.alone(entry_id, &self.source.actor, ANOTHER_PROCESS_WAIT) else {
            return false;
        };
        let (_, session) = self.join_held(entry_id, None, Duration::ZERO, true);
        let Some(session) = session else {
            return false;
        };
        let taken = session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_in(&base, &mine);
        self.leave_live(entry_id, &session, LEAVE_WAIT);
        taken
    }

    /// Whether a save of `entry_id` is on its way: whoever opens the file is shown it meanwhile, and
    /// no live edit joins ([`crate::unsent`]). One that the server refused, or that is never sent
    /// any more, is no reason to wait: it may stand here for good.
    fn has_put_under_way(&self, entry_id: &str) -> Result<bool, FilesError> {
        let waiting = self.queue.load()?;
        let Some(put) = self.newest_left(&waiting, entry_id)? else {
            return Ok(false);
        };
        let is_refused = put.refused.is_some() || put.is_refused_for_good();
        Ok(!is_refused)
    }

    fn live_elsewhere(&self, entry_id: &str) -> bool {
        self.source
            .replica
            .remote_query(
                SERVER_QUERY_LIVE_STATUS,
                json!({ "version": 1, "entry_id": entry_id }),
            )
            .ok()
            .and_then(|rows| rows.first()?.get("live").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    /// The bytes of a put as text: from the cache, or from the drive's folder.
    fn waiting_text(&self, pending: &Pending) -> Option<String> {
        if let Ok(Some(path)) = self.cache.valid(&pending.content_id, pending.size) {
            return text_of(&path);
        }
        let (_, path) = self.here_of(&pending.drive, &pending.op)?;
        let (hex, _) = crate::cache::digest_file(&path).ok()?;
        (format!("sha256:{hex}") == pending.content_id)
            .then(|| text_of(&path))
            .flatten()
    }
}
