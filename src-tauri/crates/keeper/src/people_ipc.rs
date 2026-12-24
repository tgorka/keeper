//! The rooms a person's addresses lead to, for the People place (D-53):
//! `keeper_matrix::account::people` reads the addresses, this file is the call site.

use keeper_core::vm::IpcError;
use keeper_matrix::account::people::HandleRoomsVm;
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

/// What each handle of a person's note is, and the rooms it leads to, in the
/// order given.
#[tauri::command]
pub async fn people_rooms(
    state: State<'_, AppState>,
    handles: Vec<String>,
) -> Result<Vec<HandleRoomsVm>, IpcError> {
    state
        .accounts
        .people_rooms(&state.platform, &handles)
        .await
        .map_err(to_ipc_error)
}
