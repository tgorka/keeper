//! Shell call sites of `keeper_files::organise`: the Files pane's writes on
//! a drive of an open domain — an upload planned, then run with its progress
//! over a channel and a cancel between files; rename; delete (planned in
//! words, then done); a new folder; a file brought into the drive's folder
//! and opened in its default application or shown in the file manager.
//!
//! Every verdict and sentence is `keeper-files`'. This opens the domain as
//! [`crate::files_readonly_ipc::open`] does (with the transfer), passes the
//! domain's `files_writes` as discovery said it, and answers what the crate
//! says. Each call is addressed `(domain, drive, drive-relative path)`; the
//! only absolute paths that cross in are the ones the person picked or
//! dropped for an upload (AD-65).

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use keeper_core::hq::Hq;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::organise::{
    Collide, DeletePlanVm, OrganiseError, UploadPlanVm, UploadProgressVm, UploadRunVm,
};
use keeper_files::Files;
use tauri::ipc::Channel;

/// The uploads asked to stop, by the run id the pane gave them.
static CANCELLED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn cancelled() -> std::sync::MutexGuard<'static, HashSet<String>> {
    CANCELLED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refusal(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: false,
    }
}

fn hq() -> Result<Arc<Hq>, IpcError> {
    crate::hq_ipc::service()
        .ok_or_else(|| refusal("the agents server is not started yet".to_owned()))
}

/// Run `call` on `domain` opened with a transfer and its `files_writes`,
/// off the async runtime.
async fn with_domain<T, F>(domain: String, call: F) -> Result<T, IpcError>
where
    T: Send + 'static,
    F: FnOnce(&Files, Option<keeper_files::readonly::Writes>) -> Result<T, OrganiseError>
        + Send
        + 'static,
{
    let hq = hq()?;
    tauri::async_runtime::spawn_blocking(move || {
        let writes = crate::files_readonly_ipc::writes(&hq, &domain);
        let files = crate::files_readonly_ipc::open(&hq, &domain, true)?;
        call(&files, writes).map_err(|error| {
            tracing::info!(%domain, %error, "files: an organise call was refused");
            error.to_string()
        })
    })
    .await
    .map_err(|error| refusal(error.to_string()))?
    .map_err(refusal)
}

/// Plan an upload of `sources` (picked or dropped paths, or a phone
/// picker's `file://` URIs) into `folder` of `drive`: targets, collisions,
/// refusals and the one question to ask. Nothing is sent.
#[tauri::command]
pub async fn files_upload_plan(
    domain: String,
    drive: String,
    folder: String,
    sources: Vec<String>,
) -> Result<UploadPlanVm, IpcError> {
    with_domain(domain, move |files, writes| {
        files
            .upload_plan(writes, &drive, &folder, &sources)
            .map(|plan| plan.vm().clone())
    })
    .await
}

/// Plan the upload again here (nothing the pane holds is trusted), then run
/// it, answering `collide` for a taken name; `on_progress` hears each file's
/// bytes. `run_id` names it for [`files_upload_cancel`].
#[tauri::command]
pub async fn files_upload_run(
    domain: String,
    drive: String,
    folder: String,
    sources: Vec<String>,
    collide: Collide,
    run_id: String,
    on_progress: Channel<UploadProgressVm>,
) -> Result<UploadRunVm, IpcError> {
    let id = run_id.clone();
    let ran = with_domain(domain, move |files, writes| {
        let plan = files.upload_plan(writes, &drive, &folder, &sources)?;
        files.upload_run(
            plan,
            collide,
            &mut |step| {
                // A pane that went away stops listening; the upload goes on.
                let _ = on_progress.send(step);
            },
            &|| cancelled().contains(&run_id),
        )
    })
    .await;
    cancelled().remove(&id);
    ran
}

/// Stop the upload `run_id` before its next file; the file being sent
/// finishes.
#[tauri::command]
pub fn files_upload_cancel(run_id: String) {
    cancelled().insert(run_id);
}

/// Rename the entry at `path` of `drive` to `name` in its folder; its new
/// drive-relative path.
#[tauri::command]
pub async fn files_rename(
    domain: String,
    drive: String,
    path: String,
    name: String,
) -> Result<String, IpcError> {
    with_domain(domain, move |files, writes| {
        files.rename(writes, &drive, &path, &name)
    })
    .await
}

/// What deleting `path` of `drive` would do, in words.
#[tauri::command]
pub async fn files_delete_plan(
    domain: String,
    drive: String,
    path: String,
) -> Result<DeletePlanVm, IpcError> {
    with_domain(domain, move |files, writes| {
        files.delete_plan(writes, &drive, &path)
    })
    .await
}

/// Delete `path` of `drive`, and everything in it when it is a folder.
#[tauri::command]
pub async fn files_delete(domain: String, drive: String, path: String) -> Result<(), IpcError> {
    with_domain(domain, move |files, writes| {
        files.delete_entry(writes, &drive, &path)
    })
    .await
}

/// Make an empty folder `name` in `parent` of `drive`; its path.
#[tauri::command]
pub async fn files_make_folder(
    domain: String,
    drive: String,
    parent: String,
    name: String,
) -> Result<String, IpcError> {
    with_domain(domain, move |files, writes| {
        files.make_folder(writes, &drive, &parent, &name)
    })
    .await
}

#[cfg(desktop)]
async fn brought_here(
    domain: String,
    drive: String,
    path: String,
) -> Result<std::path::PathBuf, IpcError> {
    with_domain(domain, move |files, writes| {
        files.bring_here(writes, &drive, &path)
    })
    .await
}

/// Open `path` of `drive` in its default application, brought into the
/// drive's folder first; what is saved there is sent by write-back.
#[tauri::command]
pub async fn files_open_here(domain: String, drive: String, path: String) -> Result<(), IpcError> {
    #[cfg(not(desktop))]
    {
        let _ = (&domain, &drive);
        Err(refusal(format!(
            "this is a phone: there is no application to hand {path} to — share it out instead"
        )))
    }
    #[cfg(desktop)]
    {
        let file = brought_here(domain, drive, path.clone()).await?;
        tauri_plugin_opener::open_path(&file, None::<&str>).map_err(|error| {
            refusal(format!(
                "could not open {path} with the system's default application: {error}"
            ))
        })
    }
}

/// Show `path` of `drive` in the file manager, brought into the drive's
/// folder first.
#[tauri::command]
pub async fn files_reveal_here(
    domain: String,
    drive: String,
    path: String,
) -> Result<(), IpcError> {
    #[cfg(not(desktop))]
    {
        let _ = (&domain, &drive);
        Err(refusal(format!(
            "this is a phone: {path} has no file manager to be shown in"
        )))
    }
    #[cfg(desktop)]
    {
        let file = brought_here(domain, drive, path).await?;
        tauri_plugin_opener::reveal_item_in_dir(&file)
            .map_err(|error| refusal(format!("could not show the file: {error}")))
    }
}
