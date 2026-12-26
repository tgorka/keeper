//! Startup full-screen posture, launch view preference, and file-open mode
//! settings (epic-open-and-read, story 1.3; C1-REQ-08, C1-REQ-09, C1-REQ-12).
//!
//! Keeps the shell's main-window full-screen calls and the three settings
//! commands (`ui.start_view`, `ui.start_fullscreen`, `ui.open_files_in_window`)
//! out of `lib.rs` and `ipc.rs`.

use std::sync::Mutex;

use keeper_core::vm::IpcError;
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

/// Names of in-app files with unsaved edits in the main window (INV-3).
static UNSAVED_FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Apply `ui.start_fullscreen` (default on) to the desktop main window at
/// startup (C1-REQ-08). A read failure defaults to full screen; a compositor
/// refusal is logged and never blocks boot.
///
/// On Linux the window is maximized instead: full screen there covers the
/// desktop's own bar with its workspaces, and has no space of its own as on macOS.
#[cfg(desktop)]
pub(crate) fn apply_start_fullscreen(app: &tauri::AppHandle) {
    use tauri::Manager as _;
    let state = app.state::<AppState>();
    let fullscreen = state
        .platform
        .data_dir()
        .and_then(|dir| keeper_core::registry::get_start_fullscreen(&dir))
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "desktop: could not read ui.start_fullscreen; defaulting on");
            true
        });
    if !fullscreen {
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        tracing::warn!("desktop: main window not found; cannot start full screen");
        return;
    };
    #[cfg(target_os = "linux")]
    let entered = window.maximize();
    #[cfg(not(target_os = "linux"))]
    let entered = window.set_fullscreen(true);
    if let Err(error) = entered {
        tracing::warn!(%error, "desktop: could not enter full screen at startup");
    }
}

/// Read which primary view keeper starts on (`ui.start_view`, default `"journey"`).
#[tauri::command]
pub fn ui_start_view_get(state: State<'_, AppState>) -> Result<String, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_start_view(&data_dir).map_err(to_ipc_error)
}

/// Write which primary view keeper starts on (`ui.start_view`).
#[tauri::command]
pub fn ui_start_view_set(state: State<'_, AppState>, view: String) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_start_view(&data_dir, &view).map_err(to_ipc_error)
}

/// Read whether keeper starts full screen on desktops (`ui.start_fullscreen`, default `true`).
#[tauri::command]
pub fn ui_start_fullscreen_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_start_fullscreen(&data_dir).map_err(to_ipc_error)
}

/// Write whether keeper starts full screen on desktops (`ui.start_fullscreen`).
#[tauri::command]
pub fn ui_start_fullscreen_set(state: State<'_, AppState>, enabled: bool) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_start_fullscreen(&data_dir, enabled).map_err(to_ipc_error)
}

/// Read whether files from the river map or search open in a separate window by default
/// (`ui.open_files_in_window`, default `false`).
#[tauri::command]
pub fn ui_open_files_in_window_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_open_files_in_window(&data_dir).map_err(to_ipc_error)
}

/// Write whether files open in a separate window by default (`ui.open_files_in_window`).
#[tauri::command]
pub fn ui_open_files_in_window_set(
    state: State<'_, AppState>,
    in_window: bool,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_open_files_in_window(&data_dir, in_window).map_err(to_ipc_error)
}

/// Read whether keeper's main window is currently full screen (C1-REQ-09).
#[cfg(desktop)]
#[tauri::command]
pub fn window_fullscreen_get(app: tauri::AppHandle) -> Result<bool, IpcError> {
    use tauri::Manager as _;
    let Some(window) = app.get_webview_window("main") else {
        return Ok(false);
    };
    window.is_fullscreen().map_err(|error| {
        to_ipc_error(keeper_core::error::CoreError::Internal(format!(
            "could not read full-screen state: {error}"
        )))
    })
}

/// Mobile twin for [`window_fullscreen_get`]: phones have no desktop full-screen toggle.
#[cfg(not(desktop))]
#[tauri::command]
pub fn window_fullscreen_get() -> Result<bool, IpcError> {
    Ok(false)
}

/// Enter or leave full screen on keeper's main window (C1-REQ-09). Returns the
/// resulting state reported by the window manager (or `fullscreen` if unavailable).
#[cfg(desktop)]
#[tauri::command]
pub fn window_fullscreen_set(app: tauri::AppHandle, fullscreen: bool) -> Result<bool, IpcError> {
    use tauri::Manager as _;
    let Some(window) = app.get_webview_window("main") else {
        return Ok(false);
    };
    window.set_fullscreen(fullscreen).map_err(|error| {
        to_ipc_error(keeper_core::error::CoreError::Internal(format!(
            "could not change full-screen state: {error}"
        )))
    })?;
    Ok(window.is_fullscreen().unwrap_or(fullscreen))
}

/// Mobile twin for [`window_fullscreen_set`]: no-op returning `false`.
#[cfg(not(desktop))]
#[tauri::command]
pub fn window_fullscreen_set(fullscreen: bool) -> Result<bool, IpcError> {
    let _ = fullscreen;
    Ok(false)
}

/// Record the names of in-app files that currently hold unsaved edits so quitting
/// asks before discarding them (epic-open-and-read, story 1.3; INV-3).
#[tauri::command]
pub fn window_unsaved_files_set(names: Vec<String>) -> Result<(), IpcError> {
    let mut guard = UNSAVED_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = names;
    Ok(())
}

/// Forget tracked unsaved file names once the main window is destroyed.
#[cfg(desktop)]
pub(crate) fn clear_unsaved_files() {
    let mut guard = UNSAVED_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clear();
}

/// Confirmation message shown before quitting when a recording is live and/or
/// in-app file drafts have unsaved changes; `None` when quitting may proceed
/// without asking. With it the files it names, which the person gives up by a yes; the
/// ones it only counts are not among them.
#[cfg(desktop)]
pub(crate) fn quit_confirm_message(recording_live: bool) -> Option<(String, Vec<String>)> {
    let (unsaved, named) = {
        let guard = UNSAVED_FILES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let named = guard.iter().take(NAMED_IN_QUIT).cloned().collect();
        (format_unsaved_quit(&guard), named)
    };
    let message = match (recording_live, unsaved) {
        (true, Some(files)) => Some(format!(
            "Recording in progress — quit will stop and finalize the current segment. {files}"
        )),
        (true, None) => Some(
            "Recording in progress — quit will stop and finalize the current segment".to_owned(),
        ),
        (false, Some(files)) => Some(files),
        (false, None) => None,
    };
    message.map(|message| (message, named))
}

/// How many unsaved files the question before a quit names.
#[cfg(desktop)]
const NAMED_IN_QUIT: usize = 3;

#[cfg(desktop)]
fn format_unsaved_quit(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!(
            "You have unsaved changes in “{one}”. Quit without saving?"
        )),
        many => {
            let preview: Vec<&str> = many
                .iter()
                .take(NAMED_IN_QUIT)
                .map(String::as_str)
                .collect();
            let suffix = if many.len() > NAMED_IN_QUIT {
                ", …"
            } else {
                ""
            };
            Some(format!(
                "You have unsaved changes in {} files ({}{suffix}). Quit without saving?",
                many.len(),
                preview.join(", ")
            ))
        }
    }
}
