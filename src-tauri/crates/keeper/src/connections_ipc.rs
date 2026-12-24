//! What the drives of this device follow outside keeper (D-88), for Settings and
//! for Sync on the map: the stream both read and the two commands keeper's app
//! window asks. What is shown, what is written and every sentence is
//! `keeper_core::hq::connections`'s; this calls it here or, in daemon mode, in
//! `keeperd`, which holds the drives.
//!
//! These and `keeperd`'s window stream and calls of the same names are the one
//! way in: no operation of the catalogue changes a connection or runs one.

use keeper_core::hq::connections::follow;
use keeper_core::vm::IpcError;
use keeper_settings::connections::{ConnectionChange, ConnectionRefusedVm, ConnectionsVm};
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
