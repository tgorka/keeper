//! The in-app viewers' entry commands for a `keeper-files` drive (id
//! `files-<hex>`): `sync_ipc`'s `sync_read_text`, `sync_read_document`,
//! `sync_open_entry`, `sync_write_entry`, `sync_read_frontmatter` and
//! `sync_write_frontmatter` branch here at their top for such an id, so a
//! writable drive's file opens and saves through the same viewers a synced
//! folder's does. The Files pane hands a file this id only for a writable
//! drive with a folder on this device (`ReadOnlyListingVm::edit_id`); a
//! read-only copy never reaches these.
//!
//! The behaviour is the one PR #731's `files_entry_ipc.rs` gives the same
//! commands once `sync_ipc` is gone, and this file goes with that rebase:
//! the path is resolved in the drive's folder through `keeper-paths`, a file
//! the drive holds but this device does not is fetched first (119.4's
//! explicit verb), and a save is routed by `WriteScope` (a vault's notes
//! through the vault writer, anything else as plain bytes) into the folder,
//! where write-back sends it.

use std::path::PathBuf;

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_paths::{WriteRefusal, WriteRoute, WriteScope};
use keeper_sync::files_write;

use crate::files_drives::HeldDrive;

fn failure(message: String) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: false,
    }
}

fn write_refused(refusal: &WriteRefusal) -> IpcError {
    tracing::warn!(%refusal, "files: write refused");
    failure(refusal.to_string())
}

fn notes_write_error(error: keeper_core::notes::NotesError) -> IpcError {
    tracing::warn!(%error, "files: a vault write failed");
    failure(error.to_string())
}

fn held_drive(id: &str) -> Result<HeldDrive, IpcError> {
    crate::files_drives::by_id(id)
        .ok_or_else(|| failure(format!("This device holds no drive {id}.")))
}

/// `held` for a save: refused, with the shadow reason, unless its domain's
/// discovery entry says `files_writes: open` now. The pane hands no fenced
/// drive an edit id; this holds even if one reaches here another way.
fn writable_drive(id: &str) -> Result<HeldDrive, IpcError> {
    let held = held_drive(id)?;
    let writes = crate::hq_ipc::service()
        .and_then(|hq| crate::files_readonly_ipc::writes(&hq, &held.domain));
    let verdict = keeper_files::readonly::write_verdict(writes);
    if verdict.writable {
        return Ok(held);
    }
    tracing::info!(domain = %held.domain, "files: a save into a read-only drive was refused");
    Err(failure(verdict.reason.unwrap_or_else(|| {
        keeper_files::readonly::SHADOW_REASON.to_owned()
    })))
}

fn missing_sentence(held: &HeldDrive, subpath: &str) -> String {
    format!(
        "{subpath} is no longer in {}. It was moved, renamed or deleted outside keeper.",
        held.drive
    )
}

/// `subpath` in `held`'s folder, fetched there first when the drive holds
/// it and this device does not.
fn resolve(held: &HeldDrive, subpath: &str) -> Result<PathBuf, IpcError> {
    let joined = keeper_paths::lexical_join(&held.folder, subpath)
        .map_err(|refusal| failure(refusal.to_string()))?;
    if !joined.exists() {
        let files = crate::files_drives::open(&held.domain).map_err(failure)?;
        if files
            .in_drive(&held.drive, subpath)
            .map_err(|error| failure(error.to_string()))?
        {
            files
                .fetch_for_job(&held.drive, &[subpath.to_owned()])
                .map_err(|error| failure(error.to_string()))?;
        }
    }
    keeper_paths::resolve(&held.folder, subpath)
        .map_err(|refusal| failure(refusal.to_string()))?
        .ok_or_else(|| failure(missing_sentence(held, subpath)))
}

fn scope_for<'a>(held: &'a HeldDrive, vault: Option<&crate::notes_vault::Vault>) -> WriteScope<'a> {
    WriteScope::new(
        &held.drive,
        vault.map(|vault| vault.config.subfolder.as_str()),
    )
    .with_sessions(held.roles.get(keeper_files_api::roles::SESSIONS))
}

fn editable_source(
    file: keeper_core::text_file::TextFileVm,
    subpath: &str,
) -> Result<String, IpcError> {
    match file.text {
        Some(text) if !file.oversize => Ok(text),
        _ => Err(failure(file.detail.unwrap_or_else(|| {
            format!("keeper cannot read {subpath} as text, so it has no properties to show")
        }))),
    }
}

async fn blocking<T: Send + 'static>(
    named: &str,
    what: &str,
    call: impl FnOnce() -> Result<T, IpcError> + Send + 'static,
) -> Result<T, IpcError> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|error| failure(format!("could not {what} {named}: {error}")))?
}

/// `sync_read_text` for a drive.
pub(crate) async fn read_text(
    id: String,
    subpath: String,
) -> Result<keeper_core::text_file::TextFileVm, IpcError> {
    let named = subpath.clone();
    blocking(&named, "read", move || {
        let held = held_drive(&id)?;
        let resolved = resolve(&held, &subpath)?;
        keeper_core::text_file::open_text_file(&resolved)
            .map_err(|error| failure(format!("could not read {subpath}: {error}")))
    })
    .await
}

/// `sync_read_document` for a drive.
pub(crate) async fn read_document(
    id: String,
    subpath: String,
) -> Result<keeper_core::document::DocumentVm, IpcError> {
    let named = subpath.clone();
    blocking(&named, "read", move || {
        let held = held_drive(&id)?;
        let resolved = resolve(&held, &subpath)?;
        keeper_core::document::open_document(&resolved)
            .map_err(|error| failure(format!("could not read {subpath}: {error}")))
    })
    .await
}

/// `sync_open_entry` for a drive: brought here, then handed to the
/// system's default application.
#[cfg(desktop)]
pub(crate) async fn open_entry(id: String, subpath: String) -> Result<(), IpcError> {
    let named = subpath.clone();
    let resolved = blocking(&named, "open", move || {
        let held = held_drive(&id)?;
        resolve(&held, &subpath)
    })
    .await?;
    tauri_plugin_opener::open_path(&resolved, None::<&str>).map_err(|error| {
        failure(format!(
            "could not open {named} with the system's default application: {error}"
        ))
    })
}

/// `sync_write_entry` for a drive: the bytes land in the drive's folder,
/// and write-back sends them.
pub(crate) async fn write_entry(
    id: String,
    subpath: String,
    content: String,
) -> Result<(), IpcError> {
    let named = subpath.clone();
    let route = blocking(&named, "save", move || {
        let held = writable_drive(&id)?;
        let vault = crate::notes_vault::vault(&held.id());
        let scope = scope_for(&held, vault.as_ref());
        let route = scope
            .route(vault, &held.folder, &subpath)
            .map_err(|refusal| write_refused(&refusal))?;
        match &route {
            WriteRoute::Vault { vault, path } => {
                crate::notes_vault::write_vault_file(vault, path.as_str(), &content)
                    .map_err(notes_write_error)?;
            }
            WriteRoute::Unmanaged(target) => {
                files_write::write_unmanaged(target, &content)
                    .map_err(|refusal| write_refused(&refusal))?;
            }
        }
        Ok(route)
    })
    .await?;
    match route {
        WriteRoute::Vault { vault, path } => {
            crate::notes_vault::touch(&vault.id, vec![path.as_str().to_owned()]);
            crate::notes_vault::mark_dirty(&vault.id);
            tracing::info!(rel = %path.as_str(), "files: wrote a drive's vault file from Files");
        }
        WriteRoute::Unmanaged(target) => tracing::info!(
            rel = %target.profile_relative(),
            "files: wrote a drive's file from Files; write-back sends it"
        ),
    }
    Ok(())
}

/// `sync_read_frontmatter` for a drive.
pub(crate) async fn read_frontmatter(id: String, subpath: String) -> Result<String, IpcError> {
    let named = subpath.clone();
    blocking(&named, "read", move || {
        let held = held_drive(&id)?;
        let resolved = resolve(&held, &subpath)?;
        let vault = crate::notes_vault::vault(&held.id());
        scope_for(&held, vault.as_ref())
            .route(vault, &held.folder, &subpath)
            .map_err(|refusal| write_refused(&refusal))?;
        let file = keeper_core::text_file::open_text_file(&resolved)
            .map_err(|error| failure(format!("could not read {subpath}: {error}")))?;
        let source = editable_source(file, &subpath)?;
        Ok(keeper_core::file_properties::block_of(&source).to_owned())
    })
    .await
}

/// `sync_write_frontmatter` for a drive; the sessions surfaces hear of it
/// when the drive holds a sessions zone.
pub(crate) async fn write_frontmatter(
    app: tauri::AppHandle,
    id: String,
    subpath: String,
    expect: String,
    frontmatter: String,
) -> Result<String, IpcError> {
    use tauri::Emitter as _;

    let named = subpath.clone();
    let root = id.clone();
    let (route, sessions, landed) = blocking(&named, "save", move || {
        let held = writable_drive(&id)?;
        let resolved = resolve(&held, &subpath)?;
        let sessions = held.roles.get(keeper_files_api::roles::SESSIONS).is_some();
        let vault = crate::notes_vault::vault(&held.id());
        let route = scope_for(&held, vault.as_ref())
            .route(vault, &held.folder, &subpath)
            .map_err(|refusal| write_refused(&refusal))?;
        let file = keeper_core::text_file::open_text_file(&resolved)
            .map_err(|error| failure(format!("could not read {subpath}: {error}")))?;
        let source = editable_source(file, &subpath)?;
        let next =
            keeper_core::file_properties::replace_block(&source, &expect, &frontmatter, &subpath)
                .map_err(|refusal| {
                tracing::warn!(%refusal, "files: a properties write was refused");
                failure(refusal.to_string())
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
        Ok((route, sessions, landed))
    })
    .await?;
    if let WriteRoute::Vault { vault, path } = route {
        crate::notes_vault::touch(&vault.id, vec![path.as_str().to_owned()]);
        crate::notes_vault::mark_dirty(&vault.id);
    }
    if sessions {
        let _ = app.emit(crate::sessions_root::SESSIONS_CHANGED_EVENT, root);
    }
    Ok(landed)
}
