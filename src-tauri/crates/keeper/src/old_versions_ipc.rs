//! How long a drive keeps old versions (D-97), for its page over the map and the
//! stones of `media` and `recordings`: the two commands keeper's app window asks.
//! What is written and every sentence is `keeper_hq_client::old_versions`'s; this
//! calls it here or, in daemon mode, in `keeperd`, which holds the drives.
//!
//! These commands and `keeperd`'s window calls of the same names are the one way
//! in: no operation of the catalogue changes the setting. They remove nothing.
//! What may go, and the owner's start of that, are the operations
//! `files.old_versions` and `files.start_removal`.

use keeper_core::vm::IpcError;
use keeper_settings::old_versions::{OldVersionsKeepVm, OldVersionsSettingVm};

use crate::files_entry_ipc::open_failure;
use crate::hq_ipc::Relayed;

/// How long each drive keeps old versions, or `domain` alone.
#[tauri::command]
pub async fn old_versions_setting(
    domain: Option<String>,
) -> Result<Relayed<Vec<OldVersionsSettingVm>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain});
        return crate::left_out_ipc::pair::ask("old_versions_setting", args).await;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(Vec::new()));
    };
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.old_versions_setting(domain.as_deref()))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}

/// The person has `domain` keep old versions as `keep` says, where it still keeps
/// them as `was`: how it stands then; `null` for a drive this device does not hold.
#[tauri::command]
pub async fn old_versions_keep(
    domain: String,
    was: Option<OldVersionsKeepVm>,
    keep: OldVersionsKeepVm,
) -> Result<Relayed<Option<OldVersionsSettingVm>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "was": was, "keep": keep});
        return crate::left_out_ipc::pair::ask("old_versions_keep", args).await;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(None));
    };
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.old_versions_keep(&domain, was, keep))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}
