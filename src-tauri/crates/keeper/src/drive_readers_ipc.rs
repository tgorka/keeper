//! Who reads a drive, and the person's yes to them (D-53, CO/AD-13), for keeper's
//! main window alone: asked before a room or a person is written into a session's
//! README. `keeper_daemon::drive_readers` decides, here or in keeperd; this file is
//! the call site.

use keeper_core::vm::{IpcError, IpcErrorCode};

fn refusal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: true,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod here {
    use keeper_companion_api::DriveReadersVm;
    use keeper_daemon::drive_readers::{self, DriveAt};
    use keeper_hq_client::Hq;

    use super::{refusal, IpcError};
    use crate::hq_ipc::Relayed;

    /// Run `ask` off the async workers.
    async fn answered<T: Send + 'static>(
        ask: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<Relayed<T>, IpcError> {
        tauri::async_runtime::spawn_blocking(ask)
            .await
            .map_err(|error| refusal(error.to_string()))?
            .map(Relayed::Here)
            .map_err(refusal)
    }

    /// What embedded mode answers: this process's agents server, and the yes in the
    /// `wire/state.db` it opened as the core's host, which keeperd opens in daemon mode.
    pub(crate) fn readers_here(hq: &Hq, at: &DriveAt) -> Result<DriveReadersVm, String> {
        drive_readers::drive_readers(hq, crate::wire::state().as_deref(), at)
    }

    /// Who reads `drive` of `domain` on `server` now, and whether this person said
    /// yes to them.
    #[tauri::command]
    pub async fn drive_readers(
        server: String,
        domain: String,
        drive: String,
    ) -> Result<Relayed<DriveReadersVm>, IpcError> {
        relayed!(
            "drive_readers",
            serde_json::json!({"server": server, "domain": domain, "drive": drive})
        );
        let hq = crate::hq_ipc::require()?;
        let at = DriveAt {
            server,
            domain,
            drive,
        };
        answered(move || readers_here(&hq, &at)).await
    }

    /// The person said yes to `readers_seen`, the ids they were shown: `true` when
    /// those are who reads the drive now.
    #[tauri::command]
    pub async fn drive_readers_agree(
        server: String,
        domain: String,
        drive: String,
        readers_seen: Vec<String>,
    ) -> Result<Relayed<bool>, IpcError> {
        relayed!(
            "drive_readers_agree",
            serde_json::json!({
                "at": {"server": server, "domain": domain, "drive": drive},
                "readers_seen": readers_seen,
            })
        );
        let hq = crate::hq_ipc::require()?;
        let at = DriveAt {
            server,
            domain,
            drive,
        };
        answered(move || {
            drive_readers::agree(&hq, crate::wire::state().as_deref(), &at, &readers_seen)
        })
        .await
    }
}

/// Where keeper hosts no service that knows a drive's readers: the page says so, and
/// asks the person all the same.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod here {
    use super::{IpcError, IpcErrorCode};

    fn unsupported() -> IpcError {
        IpcError {
            code: IpcErrorCode::Unsupported,
            message: "keeper does not know who reads a drive on this device.".to_owned(),
            account_id: None,
            retriable: false,
        }
    }

    #[tauri::command]
    pub async fn drive_readers(
        server: String,
        domain: String,
        drive: String,
    ) -> Result<(), IpcError> {
        let _ = (server, domain, drive);
        Err(unsupported())
    }

    #[tauri::command]
    pub async fn drive_readers_agree(
        server: String,
        domain: String,
        drive: String,
        readers_seen: Vec<String>,
    ) -> Result<bool, IpcError> {
        let _ = (server, domain, drive, readers_seen);
        Err(unsupported())
    }
}

pub use here::*;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "drive_readers_daemon_tests.rs"]
mod daemon_tests;
