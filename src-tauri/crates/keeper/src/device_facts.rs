//! What this device and keeper's own processes use now, for the river map's
//! *Activity* place (epic-journey-places, JP/AD-7): read by
//! `keeper_daemon::device_figures` when it is asked for and never otherwise.
//! keeper's app window's alone (`window_gate`: no other window's list has the
//! command).

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_daemon::device_figures::{read, DeviceFactsVm};

/// What this device and keeper's own processes use now. It answers after half a
/// second: a processor's use is a difference of two moments.
#[tauri::command]
pub async fn device_facts(
    state: tauri::State<'_, crate::ipc::AppState>,
) -> Result<DeviceFactsVm, IpcError> {
    let data = state.platform.data_dir().ok();
    tauri::async_runtime::spawn_blocking(move || {
        read(data.as_deref(), || chrono::Utc::now().timestamp_millis())
    })
    .await
    .map_err(|error| IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable: true,
    })
}
