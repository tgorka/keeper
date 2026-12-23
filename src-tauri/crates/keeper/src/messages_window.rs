//! keeper's messenger in a window of its own, beside the companion (D-52): one
//! window, labelled [`LABEL`], on its own document, that shows one room. What its
//! page may invoke and dispatch is `window_gate`'s list, by this label.
//!
//! Not built yet: no window has this label. The messages window's story
//! (Companion E05 S2) builds it here.

use keeper_core::account::one_room::ConversationRoomVm;
use keeper_core::error::CoreError;
use keeper_core::vm::{DraftMirrorBatch, IpcError};
use tauri::ipc::Channel;
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

/// The messages window's label; there is one such window.
pub(crate) const LABEL: &str = "messages";

/// Open the messages window at a room, or bring it forward and go there:
/// answers whether it is open. keeper's main window alone may ask.
#[tauri::command]
pub async fn messages_open(account_id: String, room_id: String) -> Result<bool, IpcError> {
    let _ = (account_id, room_id);
    Err(to_ipc_error(CoreError::NotBuilt(
        "The messages window is not available in this version of keeper.",
    )))
}

/// One room and its account, for the head of a window that holds no inbox and no
/// list of accounts; `null` when the account is not in the room.
#[tauri::command]
pub async fn conversation_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<Option<ConversationRoomVm>, IpcError> {
    state
        .accounts
        .conversation_room(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// The person's edits of one room's draft on other devices, over `channel`: of the
/// room open view `view` shows, and only while it shows it. `draft_mirror_subscribe`,
/// which streams every account's, is keeper's main window's alone; this ends with
/// the view, so there is no unsubscribing.
#[tauri::command]
pub async fn room_drafts_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    channel: Channel<DraftMirrorBatch>,
) -> Result<(), IpcError> {
    let sink = Box::new(move |edit: DraftMirrorBatch| channel.send(edit).is_ok());
    state
        .accounts
        .subscribe_room_drafts(&account_id, &room_id, view, sink)
        .await
        .map_err(to_ipc_error)
}
