//! One room for a window that holds no inbox (D-53): Rust keeps one inbox
//! subscription, and a second window's would stop the main window's, so the
//! messages window asks for its one row here and again when the room's timeline
//! moves. What it hears of the person's drafts is that room's too
//! ([`AccountManager::subscribe_room_drafts`]): every account's are the main
//! window's.

use std::sync::Arc;

use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::RoomState;
use matrix_sdk_ui::room_list_service::RoomListItem;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tracing::Instrument;
use ts_rs::TS;

use super::{open_views, room_item_to_vm, AccountManager, DraftMirrorSink};
use keeper_core::error::{CoreError, TimelineError};
use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_core::vm::{InboxRoomVm, RoomVm};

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

/// `room` as the inbox shows it on `account_id`: what the merge adds to a room is
/// its account, that account's hue and the pin, which are in keeper's own store.
fn as_listed(
    data_dir: &std::path::Path,
    account_id: &str,
    room: RoomVm,
) -> Result<InboxRoomVm, CoreError> {
    let account = registry::list_accounts(data_dir)?
        .into_iter()
        .find(|row| row.account_id == account_id);
    let is_pinned = registry::get_pins(data_dir)?
        .iter()
        .any(|(account, pinned, _)| account == account_id && *pinned == room.room_id);
    Ok(InboxRoomVm {
        account_id: account_id.to_owned(),
        hue_index: account.and_then(|row| row.hue_index).unwrap_or(0),
        is_pinned,
        room_id: room.room_id,
        display_name: room.display_name,
        last_message: room.last_message,
        timestamp: room.timestamp,
        avatar_url: room.avatar_url,
        is_unread: room.is_unread,
        mention_count: room.mention_count,
        is_archived: room.is_archived,
        is_favourite: room.is_favourite,
        network: room.network,
        network_id: room.network_id,
        mute_state: room.mute_state,
    })
}

impl AccountManager {
    /// `room_id` as `account_id`'s inbox would show it, or `None` when the
    /// account is not in it: it left, it never was, or it is signed out. It reads
    /// what this device holds and asks no server.
    pub async fn conversation_room(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
    ) -> Result<Option<ConversationRoomVm>, CoreError> {
        let Ok(room_id) = RoomId::parse(room_id) else {
            return Ok(None);
        };
        let client = {
            let accounts = self.accounts.lock().await;
            accounts.get(account_id).map(|handle| handle.client.clone())
        };
        let Some((client, account)) = client.and_then(|client| {
            let account = client.user_id()?.to_string();
            Some((client, account))
        }) else {
            return Ok(None);
        };
        let room = client.get_room(&room_id);
        let Some(room) = room.filter(|room| room.state() == RoomState::Joined) else {
            return Ok(None);
        };
        let row = room_item_to_vm(&RoomListItem::from(room), &self.notify).await;
        Ok(Some(ConversationRoomVm {
            account_user_id: account,
            room: as_listed(&platform.data_dir()?, account_id, row)?,
        }))
    }

    /// The person's edits of `room_id`'s draft on other devices, as
    /// [`Self::subscribe_draft_mirror`] sends every room's, into `sink`: of the
    /// room open view `view` shows, and only while it shows it. The stream ends
    /// with the view, so nobody stops it, and as soon as the person is not in the
    /// room: `sink` is dropped then, and [`Self::conversation_room`] has no row.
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
        let (mut closed, mut moves) = {
            let accounts = self.accounts.lock().await;
            let handle = accounts
                .get(account_id)
                .ok_or(TimelineError::RoomNotFound)?;
            let views = handle.timelines.lock().await;
            let open = open_views::named(&views, view, &room).ok_or(TimelineError::RoomNotFound)?;
            let info = open.timeline.room().subscribe_info();
            (open.closed.subscribe(), info)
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
                        info = moves.next() => match info {
                            Some(info) if info.state() == RoomState::Joined => continue,
                            _ => return,
                        },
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

#[cfg(test)]
#[path = "tests/one_room.rs"]
mod tests;
