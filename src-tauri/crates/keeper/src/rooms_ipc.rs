//! A group room and its people for the page (D-53): `keeper_matrix::account::rooms`
//! decides, this file is the call site. Inviting is `room_invite`, as `/invite`.

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_matrix::account::rooms::{RoomActError, RoomCreatedVm, RoomPeopleVm};
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

/// An act's refusal is a whole sentence already: it crosses as it stands.
pub(crate) fn said(error: RoomActError) -> IpcError {
    let (code, retriable) = match &error {
        RoomActError::NotAsked(_) => (IpcErrorCode::Unsupported, false),
        RoomActError::Refused(_) => (IpcErrorCode::SendFailed, true),
        RoomActError::Core(_) => (IpcErrorCode::Internal, false),
    };
    match error {
        RoomActError::Core(error) => to_ipc_error(error),
        sentence => IpcError {
            code,
            message: sentence.to_string(),
            account_id: None,
            retriable,
        },
    }
}

/// Make a private, encrypted room on one account and invite `people` (Matrix
/// ids): answers the room and whom the server would not invite.
#[tauri::command]
pub async fn room_create(
    state: State<'_, AppState>,
    account_id: String,
    name: String,
    people: Vec<String>,
) -> Result<RoomCreatedVm, IpcError> {
    state
        .accounts
        .create_room(&account_id, &name, &people)
        .await
        .map_err(said)
}

/// Who is in a room and what this account may change there; `named` narrows the
/// people by name. `ask` asks the server for whom this device does not know.
#[tauri::command]
pub async fn room_people(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    named: Option<String>,
    ask: bool,
) -> Result<RoomPeopleVm, IpcError> {
    state
        .accounts
        .room_people(&account_id, &room_id, named.as_deref(), ask)
        .await
        .map_err(said)
}

/// Remove somebody from a room, once the person said yes to it.
#[tauri::command]
pub async fn room_person_remove(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    user_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .remove_person(&account_id, &room_id, &user_id)
        .await
        .map_err(said)
}

/// Change a room's name for everyone in it. Its topic is `room_set_topic`'s.
#[tauri::command]
pub async fn room_rename(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    name: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .rename_room(&account_id, &room_id, &name)
        .await
        .map_err(said)
}
