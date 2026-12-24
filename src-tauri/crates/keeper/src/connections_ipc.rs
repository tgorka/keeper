//! What the drives of this device follow outside keeper (D-88), for Settings and
//! for Sync on the map: the stream both read and the commands keeper's windows
//! ask. What is shown, what is written and every sentence is
//! `keeper_hq_client::connections`'s; this calls it here or, in daemon mode, in
//! `keeperd`, which holds the drives.
//!
//! These and `keeperd`'s window stream and calls of the same names are the one
//! way in: no operation of the catalogue changes a connection or runs one.

use keeper_core::vm::IpcError;
use keeper_hq_client::connections::follow;
use keeper_settings::connections::{
    ConnectionChange, ConnectionOriginVm, ConnectionRefusedVm, ConnectionsVm,
};
use keeper_settings_api::connections::Keep;
use tauri::ipc::Channel;

use crate::files_entry_ipc::open_failure;
use crate::hq_ipc::Relayed;

/// Stream what every drive follows and how its runs go: at once, then whenever
/// it changes, by a row or by the clock.
#[tauri::command]
pub async fn connections_subscribe(
    channel: Channel<Relayed<ConnectionsVm>>,
) -> Result<String, IpcError> {
    relayed_stream!("connections", serde_json::json!({}), channel);
    let hq = crate::hq_ipc::require()?;
    let start = move |id: String| {
        tauri::async_runtime::spawn(async move {
            follow(hq, |vm| channel.send(Relayed::Here(vm.clone())).is_ok()).await;
            crate::hq_ipc::end(&id);
        })
    };
    Ok(crate::hq_ipc::keep(None, start))
}

/// End a [`connections_subscribe`] stream. An unknown id is a no-op.
#[tauri::command]
pub fn connections_unsubscribe(subscription_id: String) {
    crate::hq_ipc::end(&subscription_id);
}

/// The person makes `change` of what `domain` follows: why it was not made;
/// `null` where it was, or waits for the link.
#[tauri::command]
pub async fn connection_change(
    domain: String,
    change: ConnectionChange,
) -> Result<Relayed<Option<ConnectionRefusedVm>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "change": change});
        return crate::left_out_ipc::pair::ask("connection_change", args).await;
    }
    let hq = crate::hq_ipc::require()?;
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.change_connection(&domain, &change))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}

/// The person asks for a run of the connection `name` of `domain` now: why there
/// is none; `null` once it is asked for, or waits to be.
#[tauri::command]
pub async fn connection_sync_now(
    domain: String,
    name: String,
) -> Result<Relayed<Option<String>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "name": name});
        return crate::left_out_ipc::pair::ask("connection_sync_now", args).await;
    }
    let hq = crate::hq_ipc::require()?;
    tauri::async_runtime::spawn_blocking(move || Relayed::Here(hq.sync_connection(&domain, &name)))
        .await
        .map_err(|error| open_failure(error.to_string()))
}

/// The person keeps one text of the conflict of the file `entry_id`, by a run of
/// the connection `name` of `domain` (D-95): why none was asked for; `null` once
/// one is, or waits to be. Neither text is written here.
#[tauri::command]
pub async fn connection_keep(
    domain: String,
    name: String,
    entry_id: String,
    keep: Keep,
) -> Result<Relayed<Option<String>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({
            "domain": domain, "name": name, "entry_id": entry_id, "keep": keep,
        });
        return crate::left_out_ipc::pair::ask("connection_keep", args).await;
    }
    let hq = crate::hq_ipc::require()?;
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.keep_side(&domain, &name, &entry_id, keep))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}

/// Where the file `entry_id` of `domain` is from, and the conflict it is in;
/// `null` where it is of its drive alone. `text` is what the window shows of it.
#[tauri::command]
pub async fn connection_origin(
    domain: String,
    entry_id: String,
    text: Option<String>,
) -> Result<Relayed<Option<ConnectionOriginVm>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "entry_id": entry_id, "text": text});
        return crate::left_out_ipc::pair::ask("connection_origin", args).await;
    }
    let hq = crate::hq_ipc::require()?;
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.connection_origin(&domain, &entry_id, text.as_deref()))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}
