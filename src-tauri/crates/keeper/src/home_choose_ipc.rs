//! Choosing channel and features from Home (story home-2.1): the one command
//! keeper's app window asks. What is written, every refusal and P1-REQ-08 file
//! synchronisation are `keeper_hq_client::home_choose`'s; this calls it here
//! or, in daemon mode, in `keeperd`, which holds the drives.
//!
//! This command and `keeperd`'s window call of the same name are the one way
//! in: no operation of the catalogue changes a person's channel or features.

use keeper_core::vm::IpcError;
use keeper_settings::home::{HomeChoice, HomeChoiceOutcomeVm};

use crate::files_entry_ipc::open_failure;
use crate::hq_ipc::Relayed;

/// Apply a person's channel or feature choice in Home to their own personal
/// document, for all devices or this device, or taking a choice back.
#[tauri::command]
pub async fn home_choose(choice: HomeChoice) -> Result<Relayed<HomeChoiceOutcomeVm>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "choice": choice });
        return crate::left_out_ipc::pair::ask("home_choose", args).await;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(HomeChoiceOutcomeVm {
            accepted: false,
            sentence: Some("No agents server is connected on this device.".to_owned()),
            file: None,
        }));
    };
    let class = crate::account_ipc::device_class();
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.home_choose(class, &choice, |domain| {
            crate::files_readonly_ipc::open(&hq, domain, true)
                .ok()
                .or_else(|| crate::files_readonly_ipc::read_here(&hq, domain).ok())
        }))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}
