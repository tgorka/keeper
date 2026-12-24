//! Promotion commands kept after the sessions board retired (epic-threads,
//! story 2.5, C2-REQ-15).
//!
//! `PromotePanel` (`src/components/sessions/promote-panel.tsx`) had no door
//! outside the retired sessions board, so its screen and these five commands
//! stay intact while the board's own commands are gone. Every decision still
//! lives in `keeper_agent::promote`.

use keeper_core::vm::{IpcError, IpcErrorCode};
use serde::Serialize;

/// Where the promotion panel opens for a node on the map (story 2.6): a
/// session's folder node, or a saved conversation node inside one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoteTargetVm {
    /// Registered sessions root id (`files-<hex>`), or `None` when promotion
    /// is unavailable on this device.
    pub root_id: Option<String>,
    /// Session id (`SessionRowVm.id`), or `None` when unavailable on this device.
    pub session_id: Option<String>,
    /// Human-readable session title (README H1 or folder name).
    pub title: String,
    /// Zone-relative session folder path (`active/<name>` or `archive/<year>/<name>`).
    pub session_path: String,
    /// Plain reason why promotion cannot open on this device, or `None` when ready.
    pub unavailable: Option<String>,
}

/// Resolve a drive path on the map to its promotion target (story 2.6):
/// returns `Ok(None)` when the path is neither a session folder nor inside
/// one; returns `Ok(Some(target))` with either `(rootId, sessionId)` ready or
/// a plain `unavailable` sentence when the sessions zone or folder is not kept
/// on this device. Main window only.
#[cfg(desktop)]
#[tauri::command]
pub async fn sessions_promote_target(
    domain: String,
    drive: String,
    path: String,
    allow_inside: Option<bool>,
) -> Result<Option<PromoteTargetVm>, IpcError> {
    let held = crate::files_drives::held();
    let matched = held
        .into_iter()
        .find(|one| one.domain == domain && (drive.is_empty() || one.drive == drive));
    let Some(held_drive) = matched else {
        return Ok(None);
    };
    let Some(zone_subpath) = held_drive
        .roles
        .get(keeper_files_api::roles::SESSIONS)
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let Some(session_path) = crate::sessions_root::session_rel_in_zone(
        &zone_subpath,
        &path,
        allow_inside.unwrap_or(false),
    ) else {
        return Ok(None);
    };
    let fallback_title = session_path
        .rsplit('/')
        .next()
        .unwrap_or(&session_path)
        .to_owned();
    let root_id = held_drive.id();
    if crate::sessions_root::zone_of(&root_id).is_none() {
        return Ok(Some(PromoteTargetVm {
            root_id: None,
            session_id: None,
            title: fallback_title,
            session_path,
            unavailable: Some(
                "Keep this drive's sessions folder on this device to promote files from this session."
                    .to_owned(),
            ),
        }));
    }
    let root_id_scan = root_id.clone();
    let rel_scan = session_path.clone();
    let row = tauri::async_runtime::spawn_blocking(move || {
        crate::sessions_root::ensure_row_by_path(&root_id_scan, &rel_scan)
    })
    .await
    .map_err(|join| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("promote-target task failed: {join}"),
        account_id: None,
        retriable: false,
    })?;
    match row {
        Some(row) => Ok(Some(PromoteTargetVm {
            root_id: Some(root_id),
            session_id: Some(row.id),
            title: row.title,
            session_path: row.path,
            unavailable: None,
        })),
        None => Ok(Some(PromoteTargetVm {
            root_id: None,
            session_id: None,
            title: fallback_title,
            session_path,
            unavailable: Some("This session folder is not kept on this device yet.".to_owned()),
        })),
    }
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn sessions_promote_target(
    domain: String,
    drive: String,
    path: String,
    allow_inside: Option<bool>,
) -> Result<Option<PromoteTargetVm>, IpcError> {
    let _ = (domain, drive, path, allow_inside);
    Err(unsupported())
}

#[cfg(desktop)]
fn root_error(root_id: &str) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: format!("no such sessions root: {root_id}"),
        account_id: None,
        retriable: false,
    }
}

#[cfg(desktop)]
fn session_error(session_id: &str) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: format!("no such session: {session_id}"),
        account_id: None,
        retriable: false,
    }
}

#[cfg(desktop)]
fn exec_error(error: keeper_agent::sessions::exec::ExecError) -> IpcError {
    use keeper_agent::sessions::exec::ExecError;
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable: matches!(error, ExecError::Refused(_) | ExecError::Taken(_)),
    }
}

#[cfg(desktop)]
fn verb_error(error: keeper_agent::sessions::verbs::VerbError) -> IpcError {
    use keeper_agent::sessions::verbs::VerbError;
    match error {
        VerbError::Exec(error) => exec_error(error),
        other => IpcError {
            code: IpcErrorCode::Internal,
            message: other.to_string(),
            account_id: None,
            retriable: false,
        },
    }
}

#[cfg(not(desktop))]
fn unsupported() -> IpcError {
    IpcError {
        code: IpcErrorCode::Unsupported,
        message: "sessions are a desktop surface".to_owned(),
        account_id: None,
        retriable: false,
    }
}

/// The person a review on this device is recorded as, as an *Allow* finds
/// one (R118): of the accounts signed in here, the one owning the drive by
/// its `_drive.toml`, else the only one — as a Matrix localpart.
#[cfg(desktop)]
fn reviewing_person(
    data_dir: &std::path::Path,
    drive: &keeper_agent::drive::DriveFolder,
) -> Result<String, String> {
    let signed_in: Vec<String> = keeper_core::registry::list_accounts(data_dir)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|row| row.user_id)
        .collect();
    let owner = keeper_agent::surface::declared(drive)
        .ok()
        .map(|decl| decl.owner.to_string());
    let person = keeper_core::sessions::tasks::allowing_person(owner.as_deref(), &signed_in)
        .map_err(|refusal| refusal.to_string())?;
    keeper_core::agents::knowledge::reviewer(&person)
        .ok_or_else(|| format!("{person} is not a Matrix user id."))
}

/// One session's promote panel (FR-243, FR-244, UX-DR90, UX-DR137).
/// Composed and decided by `keeper_agent::promote::offer::panel_for`.
#[cfg(desktop)]
#[tauri::command]
pub async fn sessions_promote_panel(
    state: tauri::State<'_, crate::ipc::AppState>,
    root_id: String,
    session_id: String,
    intent: keeper_core::sessions::offer::PanelIntentVm,
) -> Result<keeper_core::sessions::promote::SessionPromoteVm, IpcError> {
    let data_dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::to_ipc_error)?;
    let zone = crate::sessions_root::zone_of(&root_id).ok_or_else(|| root_error(&root_id))?;
    let row = crate::sessions_root::row_of(&root_id, &session_id)
        .ok_or_else(|| session_error(&session_id))?;
    let drive = crate::files_drives::sessions_drive(&root_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let me = reviewing_person(&data_dir, &drive)
            .ok()
            .map(|person| format!("human:{person}"));
        keeper_agent::promote::offer::panel_for(
            &zone,
            &row.path,
            &keeper_agent::promote::OutOf {
                profile: drive,
                vault: &crate::agent_ports::drive::NotesVaultWriter,
                pin: Ok(None),
            },
            me.as_deref(),
            &intent,
        )
    })
    .await
    .map_err(|join| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("promote-panel task failed: {join}"),
        account_id: None,
        retriable: false,
    })?
    .map_err(verb_error)
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn sessions_promote_panel(
    root_id: String,
    session_id: String,
    intent: keeper_core::sessions::offer::PanelIntentVm,
) -> Result<(), IpcError> {
    let _ = (root_id, session_id, intent);
    Err(unsupported())
}

/// Promote one `workspace/` file of the session into its `artifacts/` and
/// record its row (FR-243). Decided in `keeper_agent::promote::promote_in`.
#[cfg(desktop)]
#[tauri::command]
pub async fn sessions_promote(
    root_id: String,
    session_id: String,
    source: String,
    target: String,
    note: String,
) -> Result<(), IpcError> {
    let zone = crate::sessions_root::zone_of(&root_id).ok_or_else(|| root_error(&root_id))?;
    let row = crate::sessions_root::row_of(&root_id, &session_id)
        .ok_or_else(|| session_error(&session_id))?;
    let _drive = crate::files_drives::sessions_drive(&root_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        keeper_agent::promote::promote_in(
            &zone,
            &row.path,
            &source,
            &target,
            &note,
            keeper_files::writeback::SETTLE_MS,
            chrono::Utc::now().timestamp_millis(),
        )
    })
    .await
    .map_err(|join| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("promote task failed: {join}"),
        account_id: None,
        retriable: false,
    })?
    .map_err(verb_error)?;
    crate::sessions_root::rescan(&root_id);
    Ok(())
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn sessions_promote(
    root_id: String,
    session_id: String,
    source: String,
    target: String,
    note: String,
) -> Result<(), IpcError> {
    let _ = (root_id, session_id, source, target, note);
    Err(unsupported())
}

/// Promote the session's artifact `source` out into the drive's notes vault
/// at the `folder` and `name` the person chose (FR-808, R216). Decided in
/// `keeper_agent::promote::offer::promote_to`.
#[cfg(desktop)]
#[tauri::command]
pub async fn sessions_promote_to(
    state: tauri::State<'_, crate::ipc::AppState>,
    root_id: String,
    session_id: String,
    source: String,
    folder: String,
    name: String,
    expected: Option<String>,
) -> Result<(), IpcError> {
    let data_dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::to_ipc_error)?;
    let zone = crate::sessions_root::zone_of(&root_id).ok_or_else(|| root_error(&root_id))?;
    let row = crate::sessions_root::row_of(&root_id, &session_id)
        .ok_or_else(|| session_error(&session_id))?;
    let drive = crate::files_drives::sessions_drive(&root_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        use keeper_agent::sessions::verbs::VerbError;
        let person = match reviewing_person(&data_dir, &drive) {
            Ok(person) => Some(person),
            Err(why) if keeper_core::agents::knowledge::is_note(&source) => {
                return Err(VerbError::Refused(why))
            }
            Err(_) => None,
        };
        let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let reviewer = person
            .as_deref()
            .map(|person| keeper_agent::promote::Reviewer { person, at: &at });
        keeper_agent::promote::offer::promote_to(
            &zone,
            &row.path,
            &source,
            &folder,
            &name,
            expected.as_deref(),
            reviewer.as_ref(),
            &keeper_agent::promote::OutOf {
                profile: drive,
                vault: &crate::agent_ports::drive::NotesVaultWriter,
                pin: Ok(None),
            },
        )
    })
    .await
    .map_err(|join| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("promote task failed: {join}"),
        account_id: None,
        retriable: false,
    })?
    .map_err(verb_error)?;
    crate::sessions_root::rescan(&root_id);
    Ok(())
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn sessions_promote_to(
    root_id: String,
    session_id: String,
    source: String,
    folder: String,
    name: String,
    expected: Option<String>,
) -> Result<(), IpcError> {
    let _ = (root_id, session_id, source, folder, name, expected);
    Err(unsupported())
}

/// A harvested note read whole for the person (R216). Decided in
/// `keeper_agent::promote::offer::read_note`.
#[cfg(desktop)]
#[tauri::command]
pub async fn sessions_knowledge_read(
    root_id: String,
    session_id: String,
    path: String,
    copy: bool,
) -> Result<keeper_core::sessions::offer::NoteTextVm, IpcError> {
    let zone = crate::sessions_root::zone_of(&root_id).ok_or_else(|| root_error(&root_id))?;
    let row = crate::sessions_root::row_of(&root_id, &session_id)
        .ok_or_else(|| session_error(&session_id))?;
    let drive = crate::files_drives::sessions_drive(&root_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        keeper_agent::promote::offer::read_note(
            &zone,
            &row.path,
            &path,
            copy,
            &keeper_agent::promote::OutOf {
                profile: drive,
                vault: &crate::agent_ports::drive::NotesVaultWriter,
                pin: Ok(None),
            },
        )
    })
    .await
    .map_err(|join| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("knowledge-read task failed: {join}"),
        account_id: None,
        retriable: false,
    })?
    .map_err(verb_error)
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn sessions_knowledge_read(
    root_id: String,
    session_id: String,
    path: String,
    copy: bool,
) -> Result<(), IpcError> {
    let _ = (root_id, session_id, path, copy);
    Err(unsupported())
}

/// A person's *Reviewed by me* on a promoted harvested note (AD-404, R139).
#[cfg(desktop)]
#[tauri::command]
pub async fn sessions_knowledge_review(
    state: tauri::State<'_, crate::ipc::AppState>,
    root_id: String,
    session_id: String,
    path: String,
    reviewed: bool,
    expected: String,
) -> Result<(), IpcError> {
    let internal = |message: String| IpcError {
        code: IpcErrorCode::Internal,
        message,
        account_id: None,
        retriable: false,
    };
    let data_dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::to_ipc_error)?;
    let zone = crate::sessions_root::zone_of(&root_id).ok_or_else(|| root_error(&root_id))?;
    let row = crate::sessions_root::row_of(&root_id, &session_id)
        .ok_or_else(|| session_error(&session_id))?;
    let drive = crate::files_drives::sessions_drive(&root_id)?;
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let localpart = reviewing_person(&data_dir, &drive)?;
        let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        keeper_agent::promote::review(
            &zone,
            &row.path,
            &path,
            &localpart,
            &at,
            reviewed,
            &expected,
            &keeper_agent::promote::OutOf {
                profile: drive,
                vault: &crate::agent_ports::drive::NotesVaultWriter,
                pin: Ok(None),
            },
        )
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|join| internal(format!("knowledge-review task failed: {join}")))?
    .map_err(internal)?;
    crate::sessions_root::rescan(&root_id);
    Ok(())
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn sessions_knowledge_review(
    root_id: String,
    session_id: String,
    path: String,
    reviewed: bool,
    expected: String,
) -> Result<(), IpcError> {
    let _ = (root_id, session_id, path, reviewed, expected);
    Err(unsupported())
}
