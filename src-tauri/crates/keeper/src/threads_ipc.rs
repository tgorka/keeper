//! A room's threads for the page (D-52): `keeper_core::account::threads` decides,
//! this file is the call site.

use keeper_core::vm::{IpcError, ThreadViewVm, TimelineBatch};
use tauri::ipc::Channel;
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

/// Open a view of the thread of the message view `view` draws under `rootKey` — or
/// of the thread keeper calls `rootKey` — streamed over `channel` as a room's
/// timeline is, and answer the new view and what keeper calls the thread.
/// `timeline_unsubscribe` closes it.
#[tauri::command]
pub async fn thread_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    root_key: String,
    channel: Channel<TimelineBatch>,
) -> Result<ThreadViewVm, IpcError> {
    let sink = Box::new(move |batch: TimelineBatch| channel.send(batch).is_ok());
    state
        .accounts
        .subscribe_thread(
            &state.platform,
            &account_id,
            &room_id,
            view,
            &root_key,
            sink,
        )
        .await
        .map_err(to_ipc_error)
}
