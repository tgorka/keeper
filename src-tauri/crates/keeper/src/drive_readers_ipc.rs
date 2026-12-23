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

    use super::{refusal, IpcError};
    use crate::hq_ipc::Relayed;

    /// Run `ask` over this process's own agents server. A yes is kept by the core
    /// this process hosts (`wire::state`), and nowhere else.
    async fn asked<T: Send + 'static>(
        ask: impl FnOnce(&keeper_core::hq::Hq) -> Result<T, String> + Send + 'static,
    ) -> Result<Relayed<T>, IpcError> {
        let hq = crate::hq_ipc::require()?;
        tauri::async_runtime::spawn_blocking(move || ask(&hq).map(Relayed::Here))
            .await
            .map_err(|error| refusal(error.to_string()))?
            .map_err(refusal)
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
        let at = DriveAt {
            server,
            domain,
            drive,
        };
        asked(move |hq| drive_readers::drive_readers(hq, crate::wire::state().as_deref(), &at))
            .await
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
        let at = DriveAt {
            server,
            domain,
            drive,
        };
        asked(move |hq| {
            drive_readers::agree(hq, crate::wire::state().as_deref(), &at, &readers_seen)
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
