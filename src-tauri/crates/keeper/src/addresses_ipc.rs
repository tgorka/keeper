//! The rooms an address leads to, for whatever holds one: another program's
//! draft and a session's README (D-53). `keeper_core::account::addresses` reads
//! it, this file is the call site.

use keeper_core::account::addresses::AddressVm;
use keeper_core::vm::IpcError;
use tauri::State;

use crate::ipc::AppState;

/// What each address (`matrix:roomid/…`, or a bare room id) is, in the order
/// given: the room's address as keeper writes it, and each account that is in it.
#[tauri::command]
pub async fn rooms_at(
    state: State<'_, AppState>,
    addresses: Vec<String>,
) -> Result<Vec<AddressVm>, IpcError> {
    Ok(state.accounts.rooms_at(&addresses).await)
}
