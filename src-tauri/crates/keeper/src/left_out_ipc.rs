//! What a drive leaves out of the search (D-60), for Settings and for a stone's
//! menu on the map: the two commands keeper's app window asks. What is counted,
//! what is written and every sentence is `keeper_core::hq::left_out`'s; this
//! calls it here or, in daemon mode, in `keeperd`, which holds the drives.
//!
//! These commands and `keeperd`'s window calls of the same names are the one
//! way in: no operation of the catalogue changes what is searched.

use keeper_core::vm::IpcError;
use keeper_settings::left_out::{SearchLeftOutChange, SearchLeftOutVm};
use keeper_settings_api::search::SearchDoc;

use crate::files_entry_ipc::open_failure;
use crate::hq_ipc::Relayed;

/// What each drive leaves out, or `domain` alone; with `node` how the folder of
/// its map stands.
#[tauri::command]
pub async fn search_left_out(
    domain: Option<String>,
    node: Option<String>,
) -> Result<Relayed<Vec<SearchLeftOutVm>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "node": node});
        return pair::ask("search_left_out", args).await;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(Vec::new()));
    };
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.search_left_out(domain.as_deref(), node.as_deref()))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}

/// The person makes `change` of what `domain` leaves out: how it stands then;
/// `null` for a drive this device does not hold.
#[tauri::command]
pub async fn search_leave_out(
    domain: String,
    change: SearchLeftOutChange,
    node: Option<String>,
) -> Result<Relayed<Option<SearchLeftOutVm>>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain, "change": change, "node": node});
        return pair::ask("search_leave_out", args).await;
    }
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(Relayed::Here(None));
    };
    tauri::async_runtime::spawn_blocking(move || {
        Relayed::Here(hq.search_leave_out(&domain, &change, node.as_deref()))
    })
    .await
    .map_err(|error| open_failure(error.to_string()))
}

/// What `domain`'s drive leaves out, for the index of its notes; `None` where it
/// is not known now.
pub(crate) async fn rules(domain: String) -> Option<SearchDoc> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({"domain": domain});
        let text: Option<String> = crate::relay::call_as("search_rules", args).await.ok()?;
        return SearchDoc::parse(&text?).ok();
    }
    let hq = crate::hq_ipc::service()?;
    let text = tauri::async_runtime::spawn_blocking(move || hq.search_rules(&domain));
    SearchDoc::parse(&text.await.ok()??).ok()
}

/// Daemon mode: keeperd's answer.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod pair {
    use keeper_core::vm::IpcError;
    use serde_json::{json, Value};

    use crate::core_ipc::person_call;
    use crate::files_entry_ipc::open_failure;
    use crate::hq_ipc::Relayed;
    use crate::relay;

    pub(super) async fn ask<T>(command: &str, args: Value) -> Result<Relayed<T>, IpcError> {
        match person_call("window.call", json!({"command": command, "args": args})).await {
            Ok(answer) => relay::called(answer)?
                .map(Relayed::Pair)
                .map_err(|error| relay::from_window(&error)),
            // It still attaches: these calls are no part of the catalogue both
            // compare.
            Err(error) if error.code == "NOT_FOUND" => Err(open_failure(
                "keeper's background service is older than this window. Restart it, then try \
                 again."
                    .to_owned(),
            )),
            Err(error) => Err(relay::from_core(&error)),
        }
    }
}
