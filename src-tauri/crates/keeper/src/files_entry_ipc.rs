//! File-entry commands over `keeper-files` drives.
//!
//! Keeps the nine `sync_*` Tauri command names so the frontend IPC surface
//! does not change, serving each request from [`crate::files_drives`],
//! `keeper-paths`, and `keeper-folder`.

use std::path::{Path, PathBuf};

use keeper_core::vm::{
    ExportReceiptVm, FilesEntryFacts, FilesEntrySyncVm, FilesEntryVm, FilesFolderRoles,
    FilesListingState, FilesListingVm, FilesSyncStatusVm, FilesWriteVm, IpcError, IpcErrorCode,
};
use keeper_folder::exclude::ExcludeSet;
use keeper_folder::export::{self, ExportRefusal};
use keeper_folder::{files_write, listing};
use keeper_paths::{WriteRefusal, WriteRoute, WriteScope};

use crate::files_drives::{DriveEntryStatus, DriveReplica, HeldDrive};
use crate::ipc::AppState;

/// Build a non-retriable internal IPC error for file-open and drive failures.
pub(crate) fn open_failure(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: false,
    }
}

/// Explain why a drive root or a path inside it is no longer on disk.
pub(crate) fn missing_sentence(held: &HeldDrive, subpath: &str) -> String {
    if subpath.is_empty() {
        return format!(
            "{} is not there. It was moved, renamed or deleted outside keeper.",
            held.folder.display()
        );
    }
    format!(
        "{subpath} is no longer in {}. It was moved, renamed or deleted outside keeper.",
        held.drive
    )
}

/// Why a file under a session's `workspace/` or the drive's `temp` has no sync
/// mark to wait for (CO/AD-12, E01-REQ-21).
pub(crate) const SCRATCH_SENTENCE: &str =
    "This file stays on this computer: it is a session's scratch, or in the drive's temp folder. \
     keeper does not send it to the drive.";

/// Word one entry's sync mark on a `keeper-files` drive.
pub(crate) fn entry_mark(status: DriveEntryStatus, failure: Option<&str>) -> FilesEntrySyncVm {
    match status {
        DriveEntryStatus::Synced => FilesEntrySyncVm::plain(FilesSyncStatusVm::Synced),
        DriveEntryStatus::Waiting => FilesEntrySyncVm::explained(
            FilesSyncStatusVm::Waiting,
            "Something in this folder is waiting to sync.",
        ),
        DriveEntryStatus::Virtual => FilesEntrySyncVm::explained(
            FilesSyncStatusVm::Virtual,
            "This file's content is not stored on this computer — only a placeholder is, \
             so it takes up almost no space. The size shown is the content's.",
        ),
        DriveEntryStatus::Scratch => {
            FilesEntrySyncVm::explained(FilesSyncStatusVm::Excluded, SCRATCH_SENTENCE)
        }
        DriveEntryStatus::Unknown => FilesEntrySyncVm::explained(
            FilesSyncStatusVm::Unknown,
            match failure {
                Some(reason) => {
                    format!("keeper could not read this folder's sync state: {reason}")
                }
                None => "keeper could not read this folder's sync state.".to_owned(),
            },
        ),
    }
}

/// Look up the held drive for `id`, or return the standard missing-drive error.
fn held_drive(id: &str) -> Result<HeldDrive, IpcError> {
    crate::files_drives::by_id(id)
        .ok_or_else(|| open_failure(format!("This device holds no drive {id}.")))
}

/// The drive of a domain that a profile or notes vault id is here, as the
/// `files.*` operations name it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DriveOfVm {
    pub domain: String,
    pub drive: String,
}

/// Which drive `profile_id` is; `null` for a folder that is none. A path under
/// that profile is the same path in the drive.
#[tauri::command]
pub async fn files_drive_of(profile_id: String) -> Option<DriveOfVm> {
    tokio::task::spawn_blocking(move || crate::files_drives::by_id(&profile_id))
        .await
        .ok()
        .flatten()
        .map(|held| DriveOfVm {
            domain: held.domain,
            drive: held.drive,
        })
}

/// `held` for a save: refused, with the shadow reason, unless its domain's
/// discovery entry says `files_writes: open` now. The Files pane hands no
/// fenced drive an edit id; this holds even if one reaches here another way.
/// Embedded mode; daemon mode asks keeperd ([`writable`]).
pub(crate) fn writable_drive(id: &str) -> Result<HeldDrive, IpcError> {
    let held = held_drive(id)?;
    let writes = domain_writes(&held.domain);
    writes_allow(held, writes)
}

/// `held` if its domain's `writes` let a save in, else the refusal.
fn writes_allow(
    held: HeldDrive,
    writes: Option<keeper_files::readonly::Writes>,
) -> Result<HeldDrive, IpcError> {
    let verdict = keeper_files::readonly::write_verdict(writes);
    if verdict.writable {
        return Ok(held);
    }
    tracing::info!(domain = %held.domain, "files: a save into a read-only drive was refused");
    Err(open_failure(verdict.reason.unwrap_or_else(|| {
        keeper_files::readonly::SHADOW_REASON.to_owned()
    })))
}

/// How long a save waits for keeperd to confirm its drives.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) const CONFIRM_WITHIN: std::time::Duration = std::time::Duration::from_secs(8);

/// The drive `id` a save may write into now ([`writable_drive`]'s rule).
/// In daemon mode keeperd's held drives are asked for first, over the pair,
/// within [`CONFIRM_WITHIN`] (the window's own list follows them a moment
/// late): the drive and its writes come from that answer, so a drive moved,
/// forgotten or fenced since is never written to, and when keeperd does
/// not answer in time nothing is written.
pub(crate) async fn writable(id: &str) -> Result<HeldDrive, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return confirm_writable(
            id,
            CONFIRM_WITHIN,
            crate::relay::call_as("files_held", serde_json::json!({})),
        )
        .await;
    }
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || writable_drive(&id))
        .await
        .map_err(|err| open_failure(format!("could not check the drive: {err}")))?
}

/// [`writable`] in daemon mode over `asked` (keeperd's `files_held`),
/// bounded by `within`: the list answered is kept (rescanning what reads
/// it, when it changed) and the drive is resolved from it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn confirm_writable(
    id: &str,
    within: std::time::Duration,
    asked: impl std::future::Future<
        Output = Result<Vec<keeper_daemon_api::window::HeldDriveVm>, IpcError>,
    >,
) -> Result<HeldDrive, IpcError> {
    let refused = |why: String| {
        tracing::warn!(%why, "files: a save was refused; keeperd did not confirm its drives");
        open_failure(format!(
            "keeper could not confirm this drive with its background service, so nothing was \
             saved: {why}"
        ))
    };
    let list = match tokio::time::timeout(within, asked).await {
        Ok(Ok(list)) => list,
        Ok(Err(error)) => return Err(refused(error.message)),
        Err(_) => {
            return Err(refused(format!(
                "it did not answer within {} s",
                within.as_secs()
            )))
        }
    };
    let found = crate::files_drives::daemon::keeperds::find(&list, id);
    crate::files_drives::daemon::keeperds::keep(&list);
    let (held, writes) =
        found.ok_or_else(|| open_failure(format!("This device holds no drive {id}.")))?;
    writes_allow(held, writes)
}

/// `vault` for a save into `held`: refused (retriable) when its folder is
/// not the drive's folder now (the drive moved and the vault registry has
/// not followed yet), so a note is never written into the old folder.
pub(crate) fn vault_at(
    held: &HeldDrive,
    vault: Option<crate::notes_vault::Vault>,
) -> Result<Option<crate::notes_vault::Vault>, IpcError> {
    match vault {
        Some(vault) if vault.local_path != held.folder => {
            tracing::info!(drive = %held.drive, "files: a save waits for the notes vault to follow its drive's move");
            Err(IpcError {
                retriable: true,
                ..open_failure(
                    "This drive's notes are moving to its new folder; save again in a moment."
                        .to_owned(),
                )
            })
        }
        vault => Ok(vault),
    }
}

/// `domain`'s `files_writes` as discovery last said it: this window's
/// agents server's, or keeperd's in daemon mode.
fn domain_writes(domain: &str) -> Option<keeper_files::readonly::Writes> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return crate::files_drives::daemon::keeperds::writes(domain);
    }
    crate::hq_ipc::service().and_then(|hq| crate::files_readonly_ipc::writes(&hq, domain))
}

/// Resolve `subpath` inside `held`, fetching it first when the drive holds the
/// file and this device has not materialized it yet.
fn resolve_in<F: DriveReplica>(
    open: impl FnOnce() -> Result<F, String>,
    held: &HeldDrive,
    subpath: &str,
) -> Result<PathBuf, IpcError> {
    let joined = keeper_paths::lexical_join(&held.folder, subpath)
        .map_err(|refusal| open_failure(refusal.to_string()))?;
    if !joined.exists() {
        let files = open().map_err(open_failure)?;
        if files.in_drive(&held.drive, subpath).map_err(open_failure)? {
            files
                .fetch(&held.drive, &[subpath.to_owned()])
                .map_err(open_failure)?;
        }
    }
    keeper_paths::resolve(&held.folder, subpath)
        .map_err(|refusal| open_failure(refusal.to_string()))?
        .ok_or_else(|| open_failure(missing_sentence(held, subpath)))
}

#[cfg(any(desktop, target_os = "macos"))]
fn resolve_drive_file(held: &HeldDrive, subpath: &str) -> Result<PathBuf, IpcError> {
    resolve_in(|| crate::files_drives::replica(held), held, subpath)
}

/// Project one [`listing::BrowseListing`] into the VM the Files tab renders.
fn files_listing_vm(
    held: &HeldDrive,
    subpath: String,
    listing: listing::BrowseListing,
    files: Option<&dyn DriveReplica>,
    files_failure: Option<&str>,
    scope: &WriteScope<'_>,
) -> FilesListingVm {
    let roles = FilesFolderRoles {
        notes_subfolder: held.roles.get(keeper_files_api::roles::NOTES),
        recordings_subfolder: held.roles.get(keeper_files_api::roles::RECORDINGS),
        tasks_subfolder: None,
        voices_subfolder: held.roles.get(keeper_files_api::roles::VOICES),
        agents_subfolder: None,
    };
    let (state, entries, detail, truncated) = match listing {
        listing::BrowseListing::Listed(dir) => {
            let asked: Vec<(String, bool)> = dir
                .entries
                .iter()
                .map(|entry| (entry.relative_path.clone(), entry.is_dir))
                .collect();
            let (statuses, marks_failure) =
                match files.map(|f| f.entry_statuses(&held.drive, &asked)) {
                    Some(Ok(statuses)) => (statuses, None),
                    Some(Err(error)) => (Vec::new(), Some(error)),
                    None => (Vec::new(), None),
                };
            let files_failure = files_failure.or(marks_failure.as_deref());
            let entries = dir
                .entries
                .into_iter()
                .enumerate()
                .map(|(at, entry)| {
                    let status = statuses
                        .get(at)
                        .copied()
                        .unwrap_or(DriveEntryStatus::Unknown);
                    let sync = entry_mark(status, files_failure);
                    let write = match scope.owner(&entry.relative_path, entry.is_dir) {
                        Ok(keeper_paths::WriteOwner::Vault) => FilesWriteVm::allowed(),
                        Ok(keeper_paths::WriteOwner::Unmanaged) => FilesWriteVm::unmanaged(
                            scope.unmanaged_caveat(&entry.name),
                            scope.unmanaged_caveat_short(&entry.name),
                        ),
                        Err(refusal) => FilesWriteVm::refused(refusal.to_string()),
                    };
                    let (session_folder, media_here, transcript) =
                        transcription_facts(&entry.absolute_path, &entry.name, entry.is_dir);
                    FilesEntryVm::new(FilesEntryFacts {
                        name: entry.name,
                        relative_path: entry.relative_path,
                        absolute_path: entry.absolute_path.to_string_lossy().into_owned(),
                        is_dir: entry.is_dir,
                        sync,
                        size_bytes: entry.size_bytes,
                        mtime_ms: entry.mtime_ms,
                        roles,
                        write,
                        session_folder,
                        media_here,
                        transcript,
                    })
                })
                .collect::<Vec<_>>();
            let detail = dir.truncated.then(|| {
                format!(
                    "This folder holds more than {cap} items — showing the first \
                     {cap}. Open it in Finder to see the rest.",
                    cap = listing::LISTING_CAP,
                )
            });
            (
                FilesListingState::Listed,
                Some(entries),
                detail,
                dir.truncated,
            )
        }
        listing::BrowseListing::Missing => (
            FilesListingState::Missing,
            None,
            Some(missing_sentence(held, &subpath)),
            false,
        ),
    };
    let write = if state == FilesListingState::Listed {
        FilesWriteVm::from_verdict(&scope.directory(&subpath))
    } else {
        FilesWriteVm::refused(detail.clone().unwrap_or_else(|| {
            "keeper could not read this folder, so it will not write in it.".to_owned()
        }))
    };
    FilesListingVm {
        profile_id: held.id(),
        subpath,
        state,
        entries,
        detail,
        truncated,
        stale: false,
        write,
    }
}

/// Whether a listed entry is a recording session folder, whether its audio is
/// present, and any existing transcript path.
fn transcription_facts(absolute: &Path, name: &str, is_dir: bool) -> (bool, bool, Option<String>) {
    use keeper_core::transcription::plan;
    let session_folder = is_dir && plan::is_session_folder(absolute);
    if session_folder {
        let (media_here, transcript) = plan::session_facts(absolute);
        let transcript = transcript.map(|json| json.to_string_lossy().into_owned());
        return (true, media_here, transcript);
    }
    if is_dir || !plan::is_media_file(name) {
        return (false, true, None);
    }
    let (json, _) = plan::transcript_paths_for(absolute, false);
    let transcript = json.is_file().then(|| json.to_string_lossy().into_owned());
    (false, true, transcript)
}

/// A label-safe token for one subpath, used for off-screen PDF print windows.
#[cfg(target_os = "macos")]
fn uuid_like(subpath: &str) -> String {
    subpath
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Map an [`ExportRefusal`] to an [`IpcError`] and log it at `warn!`.
pub(crate) fn export_refused(refusal: &ExportRefusal) -> IpcError {
    tracing::warn!(%refusal, "export: refused");
    IpcError {
        code: IpcErrorCode::Internal,
        message: refusal.to_string(),
        account_id: None,
        retriable: false,
    }
}

/// Build the write scope for `held` and its optional live vault.
fn scope_for<'a>(held: &'a HeldDrive, vault: Option<&crate::notes_vault::Vault>) -> WriteScope<'a> {
    WriteScope::new(
        &held.drive,
        vault.map(|vault| vault.config.subfolder.as_str()),
    )
    .with_sessions(held.roles.get(keeper_files_api::roles::SESSIONS))
}

/// Map a [`WriteRefusal`] to an [`IpcError`] and log it at `warn!`.
fn write_refused(refusal: &WriteRefusal) -> IpcError {
    tracing::warn!(%refusal, "files: write refused");
    IpcError {
        code: IpcErrorCode::Internal,
        message: refusal.to_string(),
        account_id: None,
        retriable: false,
    }
}

/// Extract editable text from a [`keeper_core::text_file::TextFileVm`], refusing
/// oversize or non-text files so a partial prefix is never written back.
fn editable_source(
    file: keeper_core::text_file::TextFileVm,
    subpath: &str,
) -> Result<String, IpcError> {
    match file.text {
        Some(text) if !file.oversize => Ok(text),
        _ => Err(open_failure(file.detail.unwrap_or_else(|| {
            format!("keeper cannot read {subpath} as text, so it has no properties to show")
        }))),
    }
}

/// Map a [`keeper_core::notes::NotesError`] from the vault writer to an [`IpcError`].
fn notes_write_error(error: keeper_core::notes::NotesError) -> IpcError {
    tracing::warn!(%error, "files: a vault write failed");
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable: false,
    }
}

pub(crate) fn browse_in<R: DriveReplica>(
    held: &HeldDrive,
    vault: Option<&crate::notes_vault::Vault>,
    subpath: String,
    files: Result<&R, &str>,
) -> Result<FilesListingVm, IpcError> {
    let files = files.map(|files| files as &dyn DriveReplica);
    let excludes = ExcludeSet::new(&[]).map_err(|err| open_failure(err.to_string()))?;
    let listing = listing::browse_root(&held.folder, &subpath, &excludes)
        .map_err(|refusal| open_failure(refusal.to_string()))?;
    let (files, files_failure) = match files {
        Ok(files) => (Some(files), None),
        Err(error) => {
            tracing::warn!(
                drive = %held.drive,
                %error,
                "files: could not open drive for browse marks"
            );
            (None, Some(error))
        }
    };
    let scope = scope_for(held, vault);
    Ok(files_listing_vm(
        held,
        subpath,
        listing,
        files,
        files_failure,
        &scope,
    ))
}

/// List one directory inside a `keeper-files` drive.
#[tauri::command]
pub async fn sync_browse(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<FilesListingVm, IpcError> {
    let _ = (&app, &state);
    tokio::task::spawn_blocking(move || {
        let held = held_drive(&id)?;
        let vault = crate::notes_vault::vault(&held.id());
        let files = crate::files_drives::replica(&held);
        browse_in(
            &held,
            vault.as_ref(),
            subpath,
            files.as_ref().map_err(String::as_str),
        )
    })
    .await
    .map_err(|err| open_failure(format!("could not read the folder: {err}")))?
}

/// Open one entry inside a `keeper-files` drive with the system's default application.
#[tauri::command]
pub async fn sync_open_entry(
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<(), IpcError> {
    #[cfg(not(desktop))]
    {
        let _ = (&state, &id);
        return Err(open_failure(format!(
            "this is a phone: there is no application to hand {subpath} to — share it out instead"
        )));
    }
    #[cfg(desktop)]
    {
        let _ = &state;
        let named = subpath.clone();
        let resolved = tokio::task::spawn_blocking(move || {
            let held = held_drive(&id)?;
            resolve_drive_file(&held, &subpath)
        })
        .await
        .map_err(|err| open_failure(format!("could not open {named}: {err}")))??;
        tauri_plugin_opener::open_path(&resolved, None::<&str>).map_err(|error| {
            open_failure(format!(
                "could not open {named} with the system's default application: {error}"
            ))
        })
    }
}

pub(crate) fn read_text_in<F: DriveReplica>(
    open: impl FnOnce() -> Result<F, String>,
    held: &HeldDrive,
    subpath: &str,
) -> Result<keeper_core::text_file::TextFileVm, IpcError> {
    let resolved = resolve_in(open, held, subpath)?;
    keeper_core::text_file::open_text_file(&resolved)
        .map_err(|err| open_failure(format!("could not read {subpath}: {err}")))
}

/// Read one file inside a `keeper-files` drive as text.
#[tauri::command]
pub async fn sync_read_text(
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<keeper_core::text_file::TextFileVm, IpcError> {
    let _ = &state;
    let named = subpath.clone();
    tokio::task::spawn_blocking(move || {
        let held = held_drive(&id)?;
        read_text_in(|| crate::files_drives::replica(&held), &held, &subpath)
    })
    .await
    .map_err(|err| open_failure(format!("could not read {named}: {err}")))?
}

/// Render `subpath` to a PDF beside it using an off-screen webview (macOS).
#[tauri::command]
pub async fn sync_export_pdf(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<String, IpcError> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (&app, &state, &id, &subpath);
        Err(open_failure(
            "exporting a PDF is macOS-only for now: it renders through the webview".to_owned(),
        ))
    }
    #[cfg(target_os = "macos")]
    {
        use tauri::{Listener, Manager, WebviewUrl, WebviewWindowBuilder};

        let _ = &state;
        let lookup_id = id.clone();
        let lookup_subpath = subpath.clone();
        let named = subpath.clone();
        // Daemon mode: the PDF is written into the drive's folder, so the
        // drive is confirmed with keeperd first, as a save's is.
        let confirmed = if crate::hq_ipc::in_daemon_mode() {
            Some(writable(&id).await?)
        } else {
            None
        };
        let source = tokio::task::spawn_blocking(move || {
            let held = match confirmed {
                Some(held) => held,
                None => held_drive(&lookup_id)?,
            };
            resolve_drive_file(&held, &lookup_subpath)
        })
        .await
        .map_err(|err| open_failure(format!("could not read {named}: {err}")))??;
        let out = crate::pdf_export::pdf_beside(&source);

        let label = format!("print-{}", uuid_like(&subpath));
        if let Some(stale) = app.get_webview_window(&label) {
            let _ = stale.destroy();
        }
        let url = format!(
            "print.html?profile={}&subpath={}",
            keeper_core::capture::query_encode(&id),
            keeper_core::capture::query_encode(&subpath)
        );

        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let ready = tx.clone();
        let failed = tx;
        let window = WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(url.into()))
            .title("keeper — printing")
            .inner_size(
                crate::pdf_export::PAGE_SIZE.0,
                crate::pdf_export::PAGE_SIZE.1,
            )
            .position(
                crate::pdf_export::OFFSCREEN.0,
                crate::pdf_export::OFFSCREEN.1,
            )
            .visible(true)
            .decorations(false)
            .skip_taskbar(true)
            .build()
            .map_err(|err| open_failure(format!("could not open a window to render in: {err}")))?;

        tracing::info!(
            profile = %id,
            subpath = %subpath,
            label = %label,
            out = %out.display(),
            "pdf export: window opened"
        );
        window.listen(crate::pdf_export::READY_EVENT, move |_| {
            tracing::info!("pdf export: the page reported it is laid out");
            let _ = ready.try_send(Ok(()));
        });
        window.listen(crate::pdf_export::FAILED_EVENT, move |event| {
            let said = event.payload().trim_matches('"').to_owned();
            tracing::warn!(said = %said, "pdf export: the page refused");
            let _ = failed.try_send(Err(said));
        });

        let rendered = tokio::task::spawn_blocking(move || {
            match rx.recv_timeout(crate::pdf_export::RENDER_LIMIT) {
                Ok(answer) => answer,
                Err(_) => Err("the page never reported that it was ready".to_owned()),
            }
        })
        .await
        .map_err(|err| open_failure(format!("waiting for the page failed: {err}")))?;

        let captured = match rendered {
            Ok(()) => {
                let window = window.clone();
                tokio::task::spawn_blocking(move || crate::pdf_export::capture(&window))
                    .await
                    .map_err(|err| open_failure(format!("rendering failed: {err}")))?
            }
            Err(said) => Err(said),
        };

        let _ = window.destroy();

        let bytes = match captured {
            Ok(bytes) => {
                tracing::info!(bytes = bytes.len(), "pdf export: rendered");
                bytes
            }
            Err(said) => {
                tracing::error!(said = %said, "pdf export: failed");
                return Err(open_failure(said));
            }
        };
        // Daemon mode: confirmed again after the render, before the write.
        if crate::hq_ipc::in_daemon_mode() {
            let held = writable(&id).await?;
            if !out.starts_with(&held.folder) {
                tracing::info!(drive = %held.drive, "pdf export: the drive moved while rendering; nothing written");
                return Err(open_failure(
                    "This drive moved while the PDF was made, so nothing was written; export \
                     it again."
                        .to_owned(),
                ));
            }
        }
        std::fs::write(&out, &bytes)
            .map_err(|err| open_failure(format!("could not write {}: {err}", out.display())))?;
        Ok(out
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| subpath.clone()))
    }
}

fn read_document_in<F: DriveReplica>(
    open: impl FnOnce() -> Result<F, String>,
    held: &HeldDrive,
    subpath: &str,
) -> Result<keeper_core::document::DocumentVm, IpcError> {
    let resolved = resolve_in(open, held, subpath)?;
    keeper_core::document::open_document(&resolved)
        .map_err(|err| open_failure(format!("could not read {subpath}: {err}")))
}

/// Read one file inside a `keeper-files` drive as a document projection.
#[tauri::command]
pub async fn sync_read_document(
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<keeper_core::document::DocumentVm, IpcError> {
    let _ = &state;
    let named = subpath.clone();
    tokio::task::spawn_blocking(move || {
        let held = held_drive(&id)?;
        read_document_in(|| crate::files_drives::replica(&held), &held, &subpath)
    })
    .await
    .map_err(|err| open_failure(format!("could not read {named}: {err}")))?
}

fn export_entry_in<R: DriveReplica + ?Sized>(
    files: &R,
    held: &HeldDrive,
    subpath: &str,
    target: &Path,
) -> Result<export::Exported, IpcError> {
    files
        .fetch(&held.drive, &[subpath.to_owned()])
        .map_err(open_failure)?;
    export::export_entry(&held.folder, subpath, target).map_err(|refusal| export_refused(&refusal))
}

/// Copy one file out of a `keeper-files` drive to a user-chosen destination.
#[tauri::command]
pub async fn sync_export_entry(
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
    destination: String,
) -> Result<ExportReceiptVm, IpcError> {
    let _ = &state;
    let named = subpath.clone();
    let target = PathBuf::from(&destination);
    let done = tokio::task::spawn_blocking(move || {
        let held = held_drive(&id)?;
        let files = crate::files_drives::replica(&held).map_err(open_failure)?;
        export_entry_in(&*files, &held, &subpath, &target)
    })
    .await
    .map_err(|err| open_failure(format!("could not export {named}: {err}")))??;
    tracing::info!(rel = %named, "files: exported a drive file out of keeper");
    Ok(ExportReceiptVm::file(
        &destination,
        done.path.display().to_string(),
        export::file_name_of(&named),
    ))
}

pub(crate) fn write_entry_in(
    held: &HeldDrive,
    vault: Option<crate::notes_vault::Vault>,
    subpath: &str,
    content: &str,
) -> Result<WriteRoute<crate::notes_vault::Vault>, IpcError> {
    let scope = scope_for(held, vault.as_ref());
    let route = scope
        .route(vault, &held.folder, subpath)
        .map_err(|refusal| write_refused(&refusal))?;
    match &route {
        WriteRoute::Vault { vault, path } => {
            crate::notes_vault::write_vault_file(vault, path.as_str(), content)
                .map_err(notes_write_error)?;
        }
        WriteRoute::Unmanaged(target) => {
            files_write::write_unmanaged(target, content)
                .map_err(|refusal| write_refused(&refusal))?;
        }
    }
    Ok(route)
}

/// Write text content to an existing file inside a `keeper-files` drive.
#[tauri::command]
pub async fn sync_write_entry(
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
    content: String,
) -> Result<(), IpcError> {
    let _ = &state;
    let named = subpath.clone();
    let held = writable(&id).await?;
    let route = tokio::task::spawn_blocking(move || {
        let vault = vault_at(&held, crate::notes_vault::vault(&held.id()))?;
        write_entry_in(&held, vault, &subpath, &content)
    })
    .await
    .map_err(|err| open_failure(format!("could not save {named}: {err}")))??;

    match route {
        WriteRoute::Vault { vault, path } => {
            crate::notes_vault::touch(&vault.id, vec![path.as_str().to_owned()]);
            crate::notes_vault::mark_dirty(&vault.id);
            tracing::info!(rel = %path.as_str(), "files: wrote a vault file from the Files surface");
        }
        WriteRoute::Unmanaged(target) => tracing::info!(
            rel = %target.profile_relative(),
            "files: wrote a file no vault manages — no mark_dirty, no touch"
        ),
    }
    Ok(())
}

fn read_frontmatter_in<F: DriveReplica>(
    open: impl FnOnce() -> Result<F, String>,
    held: &HeldDrive,
    vault: Option<crate::notes_vault::Vault>,
    subpath: &str,
) -> Result<String, IpcError> {
    let resolved = resolve_in(open, held, subpath)?;
    let scope = scope_for(held, vault.as_ref());
    scope
        .route(vault, &held.folder, subpath)
        .map_err(|refusal| write_refused(&refusal))?;
    let file = keeper_core::text_file::open_text_file(&resolved)
        .map_err(|err| open_failure(format!("could not read {subpath}: {err}")))?;
    let source = editable_source(file, subpath)?;
    Ok(keeper_core::file_properties::block_of(&source).to_owned())
}

/// Read one file's frontmatter block verbatim (`""` when none is present).
#[tauri::command]
pub async fn sync_read_frontmatter(
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
) -> Result<String, IpcError> {
    let _ = &state;
    let named = subpath.clone();
    tokio::task::spawn_blocking(move || {
        let held = held_drive(&id)?;
        let vault = crate::notes_vault::vault(&held.id());
        read_frontmatter_in(
            || crate::files_drives::replica(&held),
            &held,
            vault,
            &subpath,
        )
    })
    .await
    .map_err(|err| open_failure(format!("could not read {named}: {err}")))?
}

fn write_frontmatter_in<F: DriveReplica>(
    open: impl FnOnce() -> Result<F, String>,
    held: &HeldDrive,
    vault: Option<crate::notes_vault::Vault>,
    subpath: &str,
    expect: &str,
    frontmatter: &str,
) -> Result<(WriteRoute<crate::notes_vault::Vault>, bool, String), IpcError> {
    let resolved = resolve_in(open, held, subpath)?;
    let has_sessions = held.roles.get(keeper_files_api::roles::SESSIONS).is_some();
    let scope = scope_for(held, vault.as_ref());
    let route = scope
        .route(vault, &held.folder, subpath)
        .map_err(|refusal| write_refused(&refusal))?;
    let file = keeper_core::text_file::open_text_file(&resolved)
        .map_err(|err| open_failure(format!("could not read {subpath}: {err}")))?;
    let source = editable_source(file, subpath)?;
    let next = keeper_core::file_properties::replace_block(&source, expect, frontmatter, subpath)
        .map_err(|refusal| {
        tracing::warn!(%refusal, "files: a properties write was refused");
        IpcError {
            code: IpcErrorCode::Internal,
            message: refusal.to_string(),
            account_id: None,
            retriable: false,
        }
    })?;
    match &route {
        WriteRoute::Vault { vault, path } => {
            crate::notes_vault::write_vault_file(vault, path.as_str(), &next)
                .map_err(notes_write_error)?;
        }
        WriteRoute::Unmanaged(target) => {
            files_write::write_unmanaged(target, &next)
                .map_err(|refusal| write_refused(&refusal))?;
        }
    }
    let landed = keeper_core::file_properties::block_of(&next).to_owned();
    Ok((route, has_sessions, landed))
}

/// Replace one file's frontmatter block when it still matches `expect`.
#[tauri::command]
pub async fn sync_write_frontmatter(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    subpath: String,
    expect: String,
    frontmatter: String,
) -> Result<String, IpcError> {
    use tauri::Emitter as _;

    let _ = &state;
    let named = subpath.clone();
    let (route, has_sessions, landed) = {
        let held = writable(&id).await?;
        let subpath = subpath.clone();
        tokio::task::spawn_blocking(move || {
            let vault = vault_at(&held, crate::notes_vault::vault(&held.id()))?;
            write_frontmatter_in(
                || crate::files_drives::replica(&held),
                &held,
                vault,
                &subpath,
                &expect,
                &frontmatter,
            )
        })
        .await
        .map_err(|err| open_failure(format!("could not save {named}: {err}")))??
    };

    match route {
        WriteRoute::Vault { vault, path } => {
            crate::notes_vault::touch(&vault.id, vec![path.as_str().to_owned()]);
            crate::notes_vault::mark_dirty(&vault.id);
            tracing::info!(rel = %path.as_str(), "files: wrote a vault file's properties");
        }
        WriteRoute::Unmanaged(target) => tracing::info!(
            rel = %target.profile_relative(),
            "files: wrote the properties of a file no vault manages"
        ),
    }

    if has_sessions {
        let _ = app.emit(crate::sessions_root::SESSIONS_CHANGED_EVENT, id);
    }
    Ok(landed)
}

#[cfg(test)]
#[path = "files_entry_ipc_tests.rs"]
mod tests;
