//! Shell call sites of `keeper-files`' device-local state (story 119.1): a
//! drive's folder on this device, pins, materialize and release of one
//! file, *Release now*, a drive's release mode, and the success edge that
//! drives pins and release. Each call is addressed `(domain, drive, path)`,
//! the path drive-relative and resolved by `keeper-files` through
//! `keeper-paths`; every decision is `keeper-files`'. Opens the domain as
//! [`crate::files_readonly_ipc::open`] does.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keeper_core::hq::Hq;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::local::{DriveRelease, Materialized, Pinned};
use keeper_files::{Files, Listed, Target};
use keeper_files_api::local::{ReleaseMode, Trigger};
use keeper_ports::LinkState;

/// How often the success edge is looked for.
const ROUND_POLL: Duration = Duration::from_secs(30);

fn refusal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: true,
    }
}

fn hq() -> Result<Arc<Hq>, IpcError> {
    crate::hq_ipc::service()
        .ok_or_else(|| refusal("the agents server is not started yet".to_owned()))
}

fn at(drive: String, path: String) -> Target {
    Target::Path { drive, path }
}

/// Run `call` on `domain` opened with a transfer, off the async runtime.
async fn with_files<T, F>(domain: String, call: F) -> Result<T, IpcError>
where
    T: Send + 'static,
    F: FnOnce(&Files) -> Result<T, keeper_files::FilesError> + Send + 'static,
{
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
        call(&files).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// Choose `folder` (absolute) as `drive`'s folder on this device.
#[tauri::command]
pub async fn files_set_folder(
    domain: String,
    drive: String,
    folder: PathBuf,
) -> Result<(), IpcError> {
    with_files(domain, move |files| files.set_folder(&drive, &folder)).await
}

/// Pin a file or folder: kept here and fetched as it arrives.
#[tauri::command]
pub async fn files_pin(domain: String, drive: String, path: String) -> Result<Pinned, IpcError> {
    with_files(domain, move |files| {
        files.pin(&at(drive, path), &mut |_| {})
    })
    .await
}

/// Remove a pin; whether there was one.
#[tauri::command]
pub async fn files_unpin(domain: String, drive: String, path: String) -> Result<bool, IpcError> {
    with_files(domain, move |files| files.unpin(&at(drive, path))).await
}

/// Fetch one file into its drive's folder.
#[tauri::command]
pub async fn files_materialize(
    domain: String,
    drive: String,
    path: String,
) -> Result<Materialized, IpcError> {
    with_files(domain, move |files| {
        files.materialize(&at(drive, path), &mut |_| {})
    })
    .await
}

/// Let one file go from this device now (*Release*).
#[tauri::command]
pub async fn files_dehydrate(
    domain: String,
    drive: String,
    path: String,
) -> Result<Listed, IpcError> {
    with_files(domain, move |files| files.dehydrate(&at(drive, path))).await
}

/// *Release now*: one pass over every drive of `domain` with a folder.
#[tauri::command]
pub async fn files_release_now(domain: String) -> Result<Vec<DriveRelease>, IpcError> {
    with_files(domain, move |files| files.release(Trigger::Request)).await
}

/// Set `drive`'s release mode (`None` removes it).
#[tauri::command]
pub async fn files_set_release_mode(
    domain: String,
    drive: String,
    mode: Option<ReleaseMode>,
) -> Result<(), IpcError> {
    with_files(domain, move |files| {
        files.set_release_mode(&drive, mode.as_ref())
    })
    .await
}

/// The success edge: every held domain whose replica is connected with
/// nothing waiting in its outbox has completed a round, and `keeper-files`
/// runs what follows it ([`Files::on_round`]): pins, the release pass under
/// each drive's mode, and a scheduled drive's slot.
pub fn spawn_round_driver() {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(ROUND_POLL).await;
            let Some(hq) = crate::hq_ipc::service() else {
                continue;
            };
            let names: Vec<String> = hq
                .domains()
                .borrow()
                .domains
                .iter()
                .map(|entry| entry.name.clone())
                .collect();
            for domain in names {
                let Some(link) = hq.domain_link(&domain) else {
                    continue;
                };
                let state = link.source.replica.state();
                if state.link != LinkState::Connected || state.outbox != 0 {
                    continue;
                }
                let hq = Arc::clone(&hq);
                let ran = tauri::async_runtime::spawn_blocking(move || {
                    let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
                    files
                        .on_round()
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                })
                .await;
                if let Ok(Err(error)) = ran {
                    tracing::debug!(%error, "files: a round's pins and release did not run");
                }
            }
        }
    });
}
