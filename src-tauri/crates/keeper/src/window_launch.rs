//! Startup full-screen posture, launch view preference, and file-open mode
//! settings (epic-open-and-read, story 1.3; C1-REQ-08, C1-REQ-09, C1-REQ-12).
//!
//! Keeps the shell's main-window full-screen calls and the three settings
//! commands (`ui.start_view`, `ui.start_fullscreen`, `ui.open_files_in_window`)
//! out of `lib.rs` and `ipc.rs`.

use keeper_core::vm::IpcError;
use tauri::State;

use crate::ipc::{to_ipc_error, AppState};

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

/// The question before a person quits over a live recording, over the files `unsaved`
/// names, over drafts that failed to save (`failed`), over anything else their windows say
/// would be lost, or over a window that did not say (`unsure`); `None` when quitting may
/// proceed without asking.
#[cfg(desktop)]
pub(crate) fn quit_confirm_message(
    recording_live: bool,
    unsaved: &[String],
    failed: &[String],
    unsure: bool,
) -> Option<String> {
    let failed_msg = format_failed_quit(failed);
    let files = format_unsaved_quit(unsaved);
    let risks = crate::close_work::at_risk();
    let unsaved = if let Some(failed_msg) = failed_msg {
        let rest = files.unwrap_or_else(|| "Quit without saving?".to_owned());
        Some(format!("{failed_msg} {rest}"))
    } else if risks.is_empty() && files.is_none() && unsure {
        Some("A window did not say whether all you wrote is saved. Quit all the same?".to_owned())
    } else if risks.is_empty() {
        files
    } else {
        let what = format!("Closing will discard unsaved work ({}).", risks.join(", "));
        let ask = files.unwrap_or_else(|| "Quit without saving?".to_owned());
        Some(format!("{what} {ask}"))
    };
    match (recording_live, unsaved) {
        (true, Some(files)) => Some(format!(
            "Recording in progress — quit will stop and finalize the current segment. {files}"
        )),
        (true, None) => Some(
            "Recording in progress — quit will stop and finalize the current segment".to_owned(),
        ),
        (false, Some(files)) => Some(files),
        (false, None) => None,
    }
}

#[cfg(desktop)]
fn format_failed_quit(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!(
            "keeper could not save your draft of “{one}” to disk."
        )),
        many => {
            let preview: Vec<&str> = many.iter().take(3).map(String::as_str).collect();
            let suffix = if many.len() > 3 { ", …" } else { "" };
            Some(format!(
                "keeper could not save {} drafts to disk ({}{suffix}).",
                many.len(),
                preview.join(", ")
            ))
        }
    }
}

#[cfg(desktop)]
fn format_unsaved_quit(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!(
            "You have unsaved changes in “{one}”. Quit without saving?"
        )),
        many => {
            let preview: Vec<&str> = many.iter().take(3).map(String::as_str).collect();
            let suffix = if many.len() > 3 { ", …" } else { "" };
            Some(format!(
                "You have unsaved changes in {} files ({}{suffix}). Quit without saving?",
                many.len(),
                preview.join(", ")
            ))
        }
    }
}

#[cfg(all(test, desktop))]
mod tests {
    use super::*;

    #[test]
    fn quit_confirm_names_failed_drafts_explicitly() {
        let msg = quit_confirm_message(false, &[], &["Draft Note.md".to_owned()], true)
            .expect("must ask");
        assert!(msg.contains("Draft Note.md"));
        assert!(msg.contains("could not save"));

        let many = quit_confirm_message(false, &[], &["A.md".to_owned(), "B.md".to_owned()], true)
            .expect("must ask");
        assert!(many.contains("A.md") && many.contains("B.md"));
    }
}
