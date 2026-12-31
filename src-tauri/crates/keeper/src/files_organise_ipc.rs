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

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::organise::{
    Collide, DeletePlanVm, OrganiseError, UploadPlanVm, UploadProgressVm, UploadRunVm,
};
use keeper_files::Files;
use keeper_hq_client::Hq;
use tauri::ipc::Channel;

use crate::hq_ipc::Relayed;

/// The uploads asked to stop, by the run id the pane gave them.
static CANCELLED: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// How many of them are kept, the newest.
const STOPS_KEPT: usize = 32;

fn cancelled() -> std::sync::MutexGuard<'static, VecDeque<String>> {
    CANCELLED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The uploads this process runs itself: in daemon mode keeperd runs them, and counts them.
static HERE: AtomicU32 = AtomicU32::new(0);

struct RunsHere;

impl RunsHere {
    fn begin() -> Self {
        HERE.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for RunsHere {
    fn drop(&mut self) {
        HERE.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn uploads_here() -> u32 {
    HERE.load(Ordering::SeqCst)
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
    crate::hq_ipc::require()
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
) -> Result<Relayed<UploadPlanVm>, IpcError> {
    relayed!(
        "files_upload_plan",
        serde_json::json!({"domain": domain, "drive": drive, "folder": folder, "sources": sources})
    );
    with_domain(domain, move |files, writes| {
        files
            .upload_plan(writes, &drive, &folder, &sources)
            .map(|plan| plan.vm().clone())
    })
    .await
    .map(Relayed::Here)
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
    on_progress: Channel<Relayed<UploadProgressVm>>,
) -> Result<Relayed<UploadRunVm>, IpcError> {
    // Daemon mode: keeperd plans and runs it (`files_upload`), its progress
    // and answer streamed back; `files_upload_cancel` names the run there.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return upload_relayed(domain, drive, folder, sources, collide, run_id, on_progress).await;
    }
    let id = run_id.clone();
    let runs = RunsHere::begin();
    let ran = with_domain(domain, move |files, writes| {
        let _runs = runs;
        let plan = files.upload_plan(writes, &drive, &folder, &sources)?;
        let ran = files.upload_run(
            plan,
            collide,
            &mut |step| {
                // A pane that went away stops listening; the upload goes on.
                let _ = on_progress.send(Relayed::Here(step));
            },
            &|| cancelled().iter().any(|asked| *asked == run_id),
        )?;
        crate::picked_ipc::uploaded(files, &sources, &ran);
        Ok(ran)
    })
    .await;
    cancelled().retain(|asked| *asked != id);
    ran.map(Relayed::Here)
}

/// [`files_upload_run`] in daemon mode: the `files_upload` stream on
/// keeperd, each progress item sent on `on_progress`, its last item the
/// run's answer.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn upload_relayed(
    domain: String,
    drive: String,
    folder: String,
    sources: Vec<String>,
    collide: Collide,
    run_id: String,
    on_progress: Channel<Relayed<UploadProgressVm>>,
) -> Result<Relayed<UploadRunVm>, IpcError> {
    use keeper_daemon::window::UploadItem;
    let done: std::sync::Arc<Mutex<Option<serde_json::Value>>> = std::sync::Arc::default();
    let answer = std::sync::Arc::clone(&done);
    crate::relay::run(
        "files_upload",
        serde_json::json!({"domain": domain, "drive": drive, "folder": folder,
                           "sources": sources, "collide": collide, "run_id": run_id}),
        move |item| match serde_json::from_value::<UploadItem>(item) {
            Ok(UploadItem::Progress { step }) => {
                let _ = on_progress.send(Relayed::Pair(step));
                true
            }
            Ok(UploadItem::Done { run }) => {
                *answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(run);
                false
            }
            Err(_) => true,
        },
    )
    .await?;
    let run = done.lock().unwrap_or_else(PoisonError::into_inner).take();
    run.map(Relayed::Pair).ok_or_else(|| {
        refusal("the upload did not finish in keeper's background service".to_owned())
    })
}

/// Stop the upload `run_id` before its next file; the file being sent
/// finishes.
///
/// # Errors
/// keeper's background service did not hear of it: the upload goes on.
#[tauri::command]
pub async fn files_upload_cancel(run_id: String) -> Result<(), IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let args = serde_json::json!({ "run_id": run_id });
        return crate::relay::call("files_upload_cancel", args)
            .await
            .map(|_| ());
    }
    keep_stop(&mut cancelled(), run_id);
    Ok(())
}

/// One that came after its run's end finds nobody to take it away: the oldest goes.
fn keep_stop(asked: &mut VecDeque<String>, run_id: String) {
    if asked.len() >= STOPS_KEPT {
        asked.pop_front();
    }
    asked.push_back(run_id);
}

/// Rename the entry at `path` of `drive` to `name` in its folder; its new
/// drive-relative path.
#[tauri::command]
pub async fn files_rename(
    domain: String,
    drive: String,
    path: String,
    name: String,
) -> Result<Relayed<String>, IpcError> {
    relayed!(
        "files_rename",
        serde_json::json!({"domain": domain, "drive": drive, "path": path, "name": name})
    );
    with_domain(domain, move |files, writes| {
        files.rename(writes, &drive, &path, &name)
    })
    .await
    .map(Relayed::Here)
}

/// What deleting `path` of `drive` would do, in words.
#[tauri::command]
pub async fn files_delete_plan(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<DeletePlanVm>, IpcError> {
    relayed!(
        "files_delete_plan",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_domain(domain, move |files, writes| {
        files.delete_plan(writes, &drive, &path)
    })
    .await
    .map(Relayed::Here)
}

/// Delete `path` of `drive`, and everything in it when it is a folder.
#[tauri::command]
pub async fn files_delete(
    domain: String,
    drive: String,
    path: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "files_delete",
        serde_json::json!({"domain": domain, "drive": drive, "path": path})
    );
    with_domain(domain, move |files, writes| {
        files.delete_entry(writes, &drive, &path)
    })
    .await
    .map(Relayed::Here)
}

/// Make an empty folder `name` in `parent` of `drive`; its path.
#[tauri::command]
pub async fn files_make_folder(
    domain: String,
    drive: String,
    parent: String,
    name: String,
) -> Result<Relayed<String>, IpcError> {
    relayed!(
        "files_make_folder",
        serde_json::json!({"domain": domain, "drive": drive, "parent": parent, "name": name})
    );
    with_domain(domain, move |files, writes| {
        files.make_folder(writes, &drive, &parent, &name)
    })
    .await
    .map(Relayed::Here)
}

#[cfg(desktop)]
async fn brought_here(
    domain: String,
    drive: String,
    path: String,
) -> Result<std::path::PathBuf, IpcError> {
    // Daemon mode: keeperd brings the file into its drive's folder and names
    // it; the window opens or shows it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return crate::relay::call_as(
            "files_path",
            serde_json::json!({"domain": domain, "drive": drive, "path": path}),
        )
        .await;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// An upload counts until its own thread is done with it, however that ends.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn safe_to_close_counts_the_uploads_that_run_here() {
        assert_eq!(uploads_here(), 0);
        let (one, other) = (RunsHere::begin(), RunsHere::begin());
        assert_eq!(uploads_here(), 2);
        drop(one);
        let broke_off = std::thread::spawn(move || {
            let _other = other;
            panic!("an upload that breaks off");
        });
        assert!(broke_off.join().is_err());
        assert_eq!(uploads_here(), 0);
    }

    #[test]
    fn stops_that_find_no_upload_do_not_pile_up() {
        let mut asked = VecDeque::new();
        for late in 0..1_000 {
            keep_stop(&mut asked, late.to_string());
        }
        assert_eq!(asked.len(), STOPS_KEPT);
        assert_eq!(asked.back().map(String::as_str), Some("999"));
    }
}
