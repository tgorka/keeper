//! One room for a window that holds no inbox (D-52): Rust keeps one inbox
//! subscription, and a second window's would stop the main window's, so the
//! messages window asks for its one row here and again when the room's timeline
//! moves. What it hears of the person's drafts is that room's too
//! ([`AccountManager::subscribe_room_drafts`]): every account's are the main
//! window's.
//!
//! The row is not built yet: the messages window's story (Companion E05 S2)
//! builds it here.

use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tracing::Instrument;
use ts_rs::TS;

use super::{open_views, AccountManager, DraftMirrorSink};
use crate::error::{CoreError, TimelineError};
use crate::vm::InboxRoomVm;

/// One room and the account it is on, as a window's head names them without a
/// list of rooms or of accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConversationRoomVm {
    /// The Matrix user id of the person's account in the room: its hue is the
    /// row's.
    pub account_user_id: String,
    /// The room's row as the inbox would show it.
    pub room: InboxRoomVm,
}

impl AccountManager {
    /// `room_id` as `account_id`'s inbox would show it, or `None` when the
    /// account is not in it.
    pub async fn conversation_room(
        &self,
        _account_id: &str,
        _room_id: &str,
    ) -> Result<Option<ConversationRoomVm>, CoreError> {
        Err(CoreError::NotBuilt(
            "A room's own window is not available in this version of keeper.",
        ))
    }

    /// The person's edits of `room_id`'s draft on other devices, as
    /// [`Self::subscribe_draft_mirror`] sends every room's, into `sink`: of the
    /// room open view `view` shows, and only while it shows it. The stream ends
    /// with the view, so nobody stops it.
    ///
    /// Errors: an unparsable room id, no live account, or a view that is closed or
    /// shows another room → [`TimelineError::RoomNotFound`].
    pub async fn subscribe_room_drafts(
        &self,
        account_id: &str,
        room_id: &str,
        view: u64,
        sink: DraftMirrorSink,
    ) -> Result<(), CoreError> {
        let room: OwnedRoomId = RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        let mut closed = {
            let accounts = self.accounts.lock().await;
            let handle = accounts
                .get(account_id)
                .ok_or(TimelineError::RoomNotFound)?;
            let views = handle.timelines.lock().await;
            open_views::named(&views, view, &room)
                .ok_or(TimelineError::RoomNotFound)?
                .closed
                .subscribe()
        };
        let mut edits = self.draft_mirror_tx.subscribe();
        let span = tracing::info_span!("room_drafts_relay", account_id = %account_id, view);
        let account = account_id.to_owned();
        tokio::spawn(
            async move {
                loop {
                    let edit = tokio::select! {
                        biased;
                        // Nothing is ever sent: this answers once the view is gone.
                        _ = closed.changed() => return,
                        edit = edits.recv() => edit,
                    };
                    match edit {
                        Ok(edit) if edit.account_id == account && room == edit.room_id => {
                            if !sink(edit) {
                                return;
                            }
                        }
                        // Lagged: the newest edit is the one that counts.
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => return,
                    }
                }
            }
            .instrument(span),
        );
        Ok(())
    }
}
