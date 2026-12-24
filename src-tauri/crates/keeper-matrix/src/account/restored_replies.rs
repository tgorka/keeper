//! The replies Undo Send gave back to the person (D-53): the one reason a reply
//! may name a message its view does not show.
//!
//! A held reply comes back a reply to its event, loaded or not (R447), so the
//! page names that event and no render key. What the page names is not taken on
//! its word: the event is one the view shows, or one remembered here since an Undo
//! gave it back in that room, or in that thread of it, which one send uses up. Two replies to one message
//! undone in two conversations are two here. In memory only, as the composer that
//! shows the reply is.

use std::sync::{Mutex, MutexGuard, PoisonError};

use matrix_sdk::ruma::{EventId, RoomId};

use keeper_core::registry::HeldReply;

struct Restored {
    account: String,
    room: String,
    /// The root of the thread it was given back in; `None` for the room's composer.
    thread: Option<String>,
    reply: HeldReply,
}

/// What Undo gave back and no send used yet, of every account.
#[derive(Default)]
pub(super) struct RestoredReplies(Mutex<Vec<Restored>>);

impl RestoredReplies {
    fn all(&self) -> MutexGuard<'_, Vec<Restored>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Undo gave `reply` back in `room`, in the thread at `thread` when it was held
    /// for one, or the send that took it failed.
    pub(super) fn keep(&self, account: &str, room: &str, thread: Option<&str>, reply: HeldReply) {
        self.all().push(Restored {
            account: account.to_owned(),
            room: room.to_owned(),
            thread: thread.map(str::to_owned),
            reply,
        });
    }

    /// The reply to `event` given back in `room` and `thread`, for the one send that
    /// uses it.
    pub(super) fn take(
        &self,
        account: &str,
        room: &RoomId,
        thread: Option<&str>,
        event: &EventId,
    ) -> Option<HeldReply> {
        let mut all = self.all();
        let at = all.iter().rposition(|one| {
            one.account == account
                && one.room == room.as_str()
                && one.thread.as_deref() == thread
                && one.reply.event_id == event.as_str()
        })?;
        Some(all.remove(at).reply)
    }

    /// `account` went: nothing of it is remembered.
    pub(super) fn forget(&self, account: &str) {
        self.all().retain(|one| one.account != account);
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.all().len()
    }
}
