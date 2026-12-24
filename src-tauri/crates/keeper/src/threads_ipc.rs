//! A room's threads for the page (D-53): `keeper_matrix::account::threads` decides,
//! this file is the call site.

use std::path::PathBuf;

use keeper_core::vm::{IpcError, TimelineBatch};
use tauri::ipc::Channel;
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

/// Open a view of the thread of the message view `view` draws under `rootKey` — or
/// of the thread keeper calls `rootKey` — streamed over `channel` as a room's
/// timeline is, and answer the new view's id. `timeline_unsubscribe` closes it.
#[tauri::command]
pub async fn thread_subscribe(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    root_key: String,
    channel: Channel<TimelineBatch>,
) -> Result<u64, IpcError> {
    let label = webview.label().to_owned();
    let sink = Box::new(move |batch: TimelineBatch| {
        // A staged copy that goes back into this window's tray may be sent from it.
        let files = batch
            .given_back
            .iter()
            .filter_map(|back| back.attachment.as_ref());
        crate::attach_files::give(&label, files.map(|file| PathBuf::from(&file.path)));
        channel.send(batch).is_ok()
    });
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
