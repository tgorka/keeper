//! The recording device another program serves on this computer
//! (`docs/device-source.md`), for its row on the map: what it is and how its last
//! run went, a run now, and the switch for runs by itself. All of it is
//! `keeper_daemon::device_source`'s, asked here or, in daemon mode, in `keeperd`.
//! keeper's app window's alone (`window_gate`).

use keeper_core::vm::IpcError;
use keeper_daemon::device_source::{self, DeviceSourceAnswerVm};

use crate::hq_ipc::Relayed;

/// The device, or none.
#[tauri::command]
pub async fn device_source() -> Result<Relayed<DeviceSourceAnswerVm>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        return crate::left_out_ipc::pair::ask("device_source", serde_json::json!({})).await;
    }
    Ok(Relayed::Here(device_source::answer().await))
}

/// Run it now: why it does not, or `null` once it goes.
#[tauri::command]
pub async fn device_source_sync() -> Result<Relayed<Option<String>>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        return crate::left_out_ipc::pair::ask("device_source_sync", serde_json::json!({})).await;
    }
    Ok(Relayed::Here(device_source::sync_now().await))
}

/// Whether it runs by itself: why that was not kept, or `null`.
#[tauri::command]
pub async fn device_source_automatic(on: bool) -> Result<Relayed<Option<String>>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "on": on });
        return crate::left_out_ipc::pair::ask("device_source_automatic", args).await;
    }
    Ok(Relayed::Here(device_source::set_automatic(on).await))
}
