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
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use keeper_files_api::live_file::{
    live_key_for, LiveJoinAnswer, LiveUnsavedDraft, FILES_LIVE_LIMITS, SERVER_QUERY_LIVE_STATUS,
};
use keeper_ports::Delivery;
use serde_json::{json, Value};

use crate::live_draft::LiveDrafts;
use crate::live_editor::LiveSession;
use crate::queue::{Pending, PendingOp};
use crate::{Files, FilesError, Target};

/// A session as its page, the folder rounds and a rebinding share it.
pub type SharedSession = Arc<Mutex<LiveSession>>;

fn text_of(path: &std::path::Path) -> Option<String> {
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    (!text.contains('\0') && text.len() <= FILES_LIVE_LIMITS.max_bytes).then_some(text)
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

    /// [`LiveSession::join`], with what this device still owes the file: the draft an earlier
    /// session left, and the puts of it that wait in the queue. Both are in the text answered,
    /// or on their way into it, once.
    pub fn join_live(
        &self,
        entry_id: &str,
        unsaved: Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
    ) -> (LiveJoinAnswer, Option<SharedSession>) {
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
        session.keep_drafts_in(LiveDrafts::of(&self.layout));
        let session = Arc::new(Mutex::new(session));
        self.open_live()
            .insert(entry_id.to_owned(), Arc::downgrade(&session));
        // After the session is there for them, and with its lock free: a waiting put whose base
        // went by is merged into it.
        if let Err(error) = self.flush_entry(entry_id) {
            tracing::warn!(%error, "files: what waited for a live page was not sent");
        }
        let answer = session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .join_answer();
        (answer, Some(session))
    }

    /// Bring the drafts home whose page nobody opened again: the process was killed, and the
    /// server had closed the file before it heard of them. Answers how many still wait. A draft
    /// whose commits are still on their way is left to them.
    pub fn settle_live_drafts(&self) -> Result<usize, FilesError> {
        self.guard_left()?;
        let drafts = LiveDrafts::of(&self.layout);
        let mut waiting = 0;
        for draft in drafts.all() {
            if draft.actor != self.source.actor || self.live_here(&draft.entry_id).is_some() {
                continue;
            }
            let mut arrived = !draft.commits.is_empty();
            let mut on_the_way = false;
            for commit in &draft.commits {
                match self.source.replica.delivery(commit)? {
                    Delivery::Applied => {}
                    Delivery::Pending => on_the_way = true,
                    Delivery::Refused(_) | Delivery::Unknown => arrived = false,
                }
            }
            if on_the_way {
                waiting += 1;
                continue;
            }
            if arrived {
                drafts.remove(&draft.entry_id);
                continue;
            }
            let (_, session) = self.join_live(&draft.entry_id, None, Duration::ZERO);
            if let Some(session) = session {
                self.leave_live(&draft.entry_id, &session);
            }
            waiting += usize::from(drafts.load(&draft.entry_id).is_some());
        }
        Ok(waiting)
    }

    /// Leave a session nobody looks at. The file is not closed for it: the person may be opening
    /// the page at this moment, on this very device, and the server closes and saves a file
    /// nobody is present on by itself.
    fn leave_live(&self, entry_id: &str, session: &SharedSession) {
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
            .leave(false, &remaining);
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
        if let Some(session) = here {
            return session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take_in(&base, &mine);
        }
        let (_, session) = LiveSession::join(
            self.source.clone(),
            entry_id,
            None,
            Duration::ZERO,
            &self.live_keys(),
        );
        let Some(mut session) = session else {
            return false;
        };
        session.keep_drafts_in(LiveDrafts::of(&self.layout));
        let taken = session.take_in(&base, &mine);
        session.leave(false, &self.live_keys());
        taken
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
