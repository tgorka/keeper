//! The rooms an address leads to, for whatever holds one: another program's
//! draft and a session's README (D-53). `keeper_matrix::account::addresses` reads
//! it, this file is the call site.

use keeper_core::vm::IpcError;
use keeper_matrix::account::addresses::{uri_at, AddressVm};
use tauri::State;

use crate::ipc::AppState;

/// Each address as keeper writes a room's, in the order given, `null` for what names no
/// room by its id: what tells whether two are of one room. It looks no room up.
#[tauri::command]
pub fn room_uris(addresses: Vec<String>) -> Vec<Option<String>> {
    addresses.iter().map(|address| uri_at(address)).collect()
}

/// What each address (`matrix:roomid/…`, or a bare room id) is, in the order
/// given: the room's address as keeper writes it, and each account that is in it.
#[tauri::command]
pub async fn rooms_at(
    state: State<'_, AppState>,
    addresses: Vec<String>,
) -> Result<Vec<AddressVm>, IpcError> {
    Ok(state.accounts.rooms_at(&addresses).await)
}
