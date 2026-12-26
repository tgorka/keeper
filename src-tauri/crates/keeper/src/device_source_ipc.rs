//! The recording device another program serves on this computer
//! (`docs/device-source.md`), for its row on the map: what it is and how its last
//! run went, a run now, the switch for runs by itself, and a warning put away. All of it is
//! `keeper_daemon::device_source`'s, asked here or, in daemon mode, in `keeperd`.
//! keeper's app window's alone (`window_gate`).

use keeper_core::vm::IpcError;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_daemon::device_source::{self, DeviceSourceAnswerVm, DeviceWarningKind};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::hq_ipc::Relayed;

/// The device, or none.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tauri::command]
pub async fn device_source() -> Result<Relayed<DeviceSourceAnswerVm>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        return crate::left_out_ipc::pair::ask("device_source", serde_json::json!({})).await;
    }
    Ok(Relayed::Here(device_source::answer().await))
}

/// Run it now: why it does not, or `null` once it goes.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tauri::command]
pub async fn device_source_sync() -> Result<Relayed<Option<String>>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        return crate::left_out_ipc::pair::ask("device_source_sync", serde_json::json!({})).await;
    }
    Ok(Relayed::Here(device_source::sync_now().await))
}

/// Whether it runs by itself: why that was not kept, or `null`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tauri::command]
pub async fn device_source_automatic(on: bool) -> Result<Relayed<Option<String>>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "on": on });
        return crate::left_out_ipc::pair::ask("device_source_automatic", args).await;
    }
    Ok(Relayed::Here(device_source::set_automatic(on).await))
}

/// The person has seen the warning `kind` of `at_ms`: why that was not kept, or `null`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tauri::command]
pub async fn device_source_seen(
    kind: DeviceWarningKind,
    at_ms: i64,
) -> Result<Relayed<Option<String>>, IpcError> {
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "kind": kind, "at_ms": at_ms });
        return crate::left_out_ipc::pair::ask("device_source_seen", args).await;
    }
    Ok(Relayed::Here(device_source::seen(kind, at_ms).await))
}

/// No program serves a device here (`docs/device-source.md`).
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn unsupported<T>() -> Result<T, IpcError> {
    Err(IpcError {
        code: keeper_core::vm::IpcErrorCode::Unsupported,
        message: "recording devices are read on macOS and Linux".to_owned(),
        account_id: None,
        retriable: false,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[tauri::command]
pub async fn device_source() -> Result<(), IpcError> {
    unsupported()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[tauri::command]
pub async fn device_source_sync() -> Result<(), IpcError> {
    unsupported()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[tauri::command]
pub async fn device_source_automatic(on: bool) -> Result<(), IpcError> {
    let _ = on;
    unsupported()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[tauri::command]
pub async fn device_source_seen(kind: String, at_ms: i64) -> Result<(), IpcError> {
    let _ = (kind, at_ms);
    unsupported()
}
