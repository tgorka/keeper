//! Pinned companion conversation (Story 2.3, CV/AD-5, C2-REQ-06..08):
//! IPC commands for reading/writing/clearing `companion.pinned`, opening it
//! via the native companion opener (`companion_ipc::open_target`), handling
//! `keeper://companion/pinned` deep links (for Wayland compositor bindings and
//! OS shortcuts), and managing the independent `hotkey.pinned` global shortcut.

use keeper_core::vm::{HotkeyVm, IpcError, PinnedConversationVm};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::core_ipc::CoreError;
use crate::ipc::{to_ipc_error, AppState};

/// Event emitted to the main window when opening the pinned conversation from a
/// global shortcut or deep link fails, carrying the refusal sentence.
pub const PINNED_OPEN_FAILED_EVENT: &str = "keeper://pinned-open-failed";

/// Refusal reason when no conversation has been pinned on this device.
pub const NOT_PINNED_REASON: &str = "not_pinned";

/// Actionable refusal sentence when nothing is pinned yet.
pub const NOT_PINNED_MESSAGE: &str =
    "No conversation is pinned yet. Pin one from a conversation's menu on the map, \
     or paste a T3 thread link in Settings → Companion.";

/// Whether `raw` is the `keeper://companion/pinned` deep link used by Wayland
/// compositor bindings and OS shortcuts.
#[must_use]
pub fn is_pinned_link(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if !url.scheme().eq_ignore_ascii_case("keeper") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("companion")
        && url
            .path()
            .trim_end_matches('/')
            .eq_ignore_ascii_case("/pinned")
}

/// Whether any URL in `urls` asks to open the pinned companion conversation.
pub fn has_pinned_link<'a>(urls: impl IntoIterator<Item = &'a str>) -> bool {
    urls.into_iter().any(is_pinned_link)
}

/// Read the device's pinned companion conversation (`companion.pinned`).
#[tauri::command]
pub fn companion_pinned_get(
    state: State<'_, AppState>,
) -> Result<Option<PinnedConversationVm>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_pinned_conversation(&data_dir).map_err(to_ipc_error)
}

/// Set the device's pinned companion conversation directly (from a map row or
/// Settings). Main window only (`window_gate::main_only`).
#[tauri::command]
pub fn companion_pinned_set(
    state: State<'_, AppState>,
    label: String,
    thread_id: String,
    environment_id: Option<String>,
) -> Result<PinnedConversationVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_pinned_conversation(
        &data_dir,
        &PinnedConversationVm {
            label,
            thread_id,
            environment_id,
        },
    )
    .map_err(to_ipc_error)
}

/// Set the device's pinned companion conversation by pasting a T3 thread link
/// in Settings. Discards any pasted origin/host so keeper speaks to loopback T3
/// only (CO/AD-2). Main window only (`window_gate::main_only`).
#[tauri::command]
pub fn companion_pinned_link_set(
    state: State<'_, AppState>,
    link: String,
    label: Option<String>,
) -> Result<PinnedConversationVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let (environment_id, thread_id) =
        keeper_core::registry::parse_t3_thread_link(&link).map_err(to_ipc_error)?;
    let chosen_label = match label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_owned(),
        None => keeper_core::registry::get_pinned_conversation(&data_dir)
            .ok()
            .flatten()
            .map(|existing| existing.label)
            .unwrap_or_else(|| keeper_core::registry::DEFAULT_PINNED_LABEL.to_owned()),
    };
    keeper_core::registry::set_pinned_conversation(
        &data_dir,
        &PinnedConversationVm {
            label: chosen_label,
            thread_id,
            environment_id: Some(environment_id),
        },
    )
    .map_err(to_ipc_error)
}

/// Clear the device's pinned companion conversation. Main window only.
#[tauri::command]
pub fn companion_pinned_clear(state: State<'_, AppState>) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::clear_pinned_conversation(&data_dir).map_err(to_ipc_error)
}

/// Open the device's pinned companion conversation (optionally with a draft
/// `prompt`, never sent by itself). Refuses with `not_pinned` when none is
/// set, or with the companion's refusal when unpaired / asleep / off / down.
#[tauri::command]
pub async fn companion_open_pinned(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    prompt: Option<String>,
) -> Result<bool, CoreError> {
    crate::core_ipc::admit(webview.label())?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (&state, &prompt);
        return Err(CoreError {
            code: "UNSUPPORTED".to_owned(),
            reason: "desktop_only".to_owned(),
            message: "keeper opens the companion on macOS and Linux only".to_owned(),
            retryable: false,
        });
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let data_dir = state.platform.data_dir().map_err(|error| CoreError {
            code: "INTERNAL".to_owned(),
            reason: "data_dir".to_owned(),
            message: error.to_string(),
            retryable: false,
        })?;
        let Some(pinned) =
            keeper_core::registry::get_pinned_conversation(&data_dir).map_err(|error| {
                CoreError {
                    code: "INTERNAL".to_owned(),
                    reason: "settings_read".to_owned(),
                    message: error.to_string(),
                    retryable: false,
                }
            })?
        else {
            return Err(CoreError {
                code: "NOT_FOUND".to_owned(),
                reason: NOT_PINNED_REASON.to_owned(),
                message: NOT_PINNED_MESSAGE.to_owned(),
                retryable: false,
            });
        };
        crate::companion_ipc::open_target(
            webview.app_handle(),
            Some(pinned.thread_id),
            pinned.environment_id,
            prompt,
            None,
            None,
        )
        .await
    }
}

/// Handle the outcome of a global shortcut or `keeper://companion/pinned` open:
/// on refusal, reveal the main window first so the refusal sentence is seen even
/// when keeper was hidden, then emit the sentence to the window.
#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn report_shortcut_outcome(
    outcome: Result<bool, CoreError>,
    show_main: impl FnOnce(),
    emit_failure: impl FnOnce(String),
) {
    if let Err(error) = outcome {
        tracing::warn!(
            reason = %error.reason,
            "pinned companion: shortcut/link could not open"
        );
        show_main();
        emit_failure(error.message);
    }
}

/// Open the pinned companion conversation from a global shortcut or
/// `keeper://companion/pinned` deep link (no webview caller). On refusal,
/// shows the main window and emits [`PINNED_OPEN_FAILED_EVENT`] so the person
/// sees why and what to do even while keeper is hidden.
pub fn open_from_shortcut(app: AppHandle) {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = app;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        tauri::async_runtime::spawn(async move {
            let outcome: Result<bool, CoreError> = async {
                let data_dir = app
                    .state::<AppState>()
                    .platform
                    .data_dir()
                    .map_err(|error| CoreError {
                        code: "INTERNAL".to_owned(),
                        reason: "data_dir".to_owned(),
                        message: error.to_string(),
                        retryable: false,
                    })?;
                let Some(pinned) = keeper_core::registry::get_pinned_conversation(&data_dir)
                    .map_err(|error| CoreError {
                        code: "INTERNAL".to_owned(),
                        reason: "settings_read".to_owned(),
                        message: error.to_string(),
                        retryable: false,
                    })?
                else {
                    return Err(CoreError {
                        code: "NOT_FOUND".to_owned(),
                        reason: NOT_PINNED_REASON.to_owned(),
                        message: NOT_PINNED_MESSAGE.to_owned(),
                        retryable: false,
                    });
                };
                crate::companion_ipc::open_target(
                    &app,
                    Some(pinned.thread_id),
                    pinned.environment_id,
                    None,
                    None,
                    None,
                )
                .await
            }
            .await;
            report_shortcut_outcome(
                outcome,
                || crate::tray::show_main_window(&app),
                |message| {
                    let _ = app.emit(PINNED_OPEN_FAILED_EVENT, message);
                },
            );
        });
    }
}

// ── Global shortcut (`hotkey.pinned`) ────────────────────────────────────────

#[cfg(desktop)]
fn pinned_hotkey_conflict(
    accelerator: &str,
    summon: &str,
    recording: &str,
    capture: &str,
    voice: &str,
) -> Option<String> {
    crate::hotkey::pinned_known_conflict(accelerator).or_else(|| {
        if accelerator.is_empty() {
            return None;
        }
        if accelerator.eq_ignore_ascii_case(summon) {
            return Some("Conflicts with the Summon keeper hotkey.".to_owned());
        }
        if !recording.is_empty() && accelerator.eq_ignore_ascii_case(recording) {
            return Some("Conflicts with the Start / stop recording hotkey.".to_owned());
        }
        if !capture.is_empty() && accelerator.eq_ignore_ascii_case(capture) {
            return Some("Conflicts with the Quick Capture hotkey.".to_owned());
        }
        if !voice.is_empty() && accelerator.eq_ignore_ascii_case(voice) {
            return Some("Conflicts with the Start a voice turn hotkey.".to_owned());
        }
        None
    })
}

#[cfg(desktop)]
fn validate_pinned_hotkey(
    accelerator: &str,
) -> Result<tauri_plugin_global_shortcut::Shortcut, IpcError> {
    if accelerator.is_empty() {
        return Err(to_ipc_error(keeper_core::error::CoreError::Internal(
            "an empty accelerator cannot be assigned; use pinned_hotkey_clear to unset".to_owned(),
        )));
    }
    crate::hotkey::parse(accelerator).ok_or_else(|| {
        to_ipc_error(keeper_core::error::CoreError::Internal(format!(
            "invalid accelerator: {accelerator}"
        )))
    })
}

#[cfg(desktop)]
fn other_hotkeys(data_dir: &std::path::Path) -> Result<(String, String, String, String), IpcError> {
    let summon = keeper_core::registry::get_global_hotkey(data_dir).map_err(to_ipc_error)?;
    let recording = keeper_core::registry::get_recording_hotkey(data_dir).map_err(to_ipc_error)?;
    let capture = keeper_core::registry::get_capture_hotkey(data_dir).map_err(to_ipc_error)?;
    let voice = keeper_core::registry::get_voice_hotkey(data_dir).map_err(to_ipc_error)?;
    Ok((summon, recording, capture, voice))
}

#[cfg(desktop)]
fn pinned_hotkey_vm(
    app: &AppHandle,
    accelerator: String,
    others: &(String, String, String, String),
) -> HotkeyVm {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let is_default = accelerator.is_empty();
    let active = !accelerator.is_empty()
        && crate::hotkey::parse(&accelerator)
            .map(|shortcut| app.global_shortcut().is_registered(shortcut))
            .unwrap_or(false);
    let conflict = pinned_hotkey_conflict(&accelerator, &others.0, &others.1, &others.2, &others.3);
    HotkeyVm {
        accelerator,
        is_default,
        active,
        conflict,
    }
}

/// Read the optional OS-global pinned-conversation hotkey (`hotkey.pinned`).
#[cfg(desktop)]
#[tauri::command]
pub fn pinned_hotkey_get(app: AppHandle, state: State<'_, AppState>) -> Result<HotkeyVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let accelerator = keeper_core::registry::get_pinned_hotkey(&data_dir).map_err(to_ipc_error)?;
    let others = other_hotkeys(&data_dir)?;
    Ok(pinned_hotkey_vm(&app, accelerator, &others))
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn pinned_hotkey_get() -> Result<HotkeyVm, IpcError> {
    Err(to_ipc_error(keeper_core::error::CoreError::Unsupported(
        "the OS-global pinned conversation hotkey is desktop-only".to_owned(),
    )))
}

/// Assign the OS-global pinned-conversation hotkey (`hotkey.pinned`), copying
/// `voice_hotkey_set`'s validate → unregister-old → register-new → persist →
/// rollback discipline and Wayland compositor refusal.
#[cfg(desktop)]
#[tauri::command]
pub fn pinned_hotkey_set(
    app: AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> Result<HotkeyVm, IpcError> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    crate::hotkey::refuse_pinned_in_this_session()?;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let new_shortcut = validate_pinned_hotkey(&accelerator)?;
    let previous = keeper_core::registry::get_pinned_hotkey(&data_dir).map_err(to_ipc_error)?;
    let others = other_hotkeys(&data_dir)?;
    let gs = app.global_shortcut();

    if let Some(prev_shortcut) = crate::hotkey::pinned_shortcut(&previous) {
        if gs.is_registered(prev_shortcut) {
            if let Err(error) = gs.unregister(prev_shortcut) {
                tracing::warn!(%error, accelerator = %previous, "hotkey: could not unregister old pinned binding");
            }
        }
    }

    if let Err(error) = gs.on_shortcut(new_shortcut, crate::hotkey::on_pinned_shortcut_event) {
        tracing::warn!(%error, accelerator, "hotkey: OS refused to register pinned binding; restoring previous");
        if let Some(prev_shortcut) = crate::hotkey::pinned_shortcut(&previous) {
            if let Err(restore_error) =
                gs.on_shortcut(prev_shortcut, crate::hotkey::on_pinned_shortcut_event)
            {
                tracing::warn!(%restore_error, accelerator = %previous, "hotkey: could not restore previous pinned binding after a failed reassignment");
            }
        }
        return Err(to_ipc_error(keeper_core::error::CoreError::Internal(
            format!("the system refused to register {accelerator}: {error}"),
        )));
    }

    if let Err(error) = keeper_core::registry::set_pinned_hotkey(&data_dir, &accelerator) {
        tracing::warn!(%error, accelerator, "hotkey: could not persist pinned binding; rolling back to previous");
        if gs.is_registered(new_shortcut) {
            if let Err(unreg_error) = gs.unregister(new_shortcut) {
                tracing::warn!(%unreg_error, accelerator, "hotkey: could not unregister pinned binding during rollback");
            }
        }
        if let Some(prev_shortcut) = crate::hotkey::pinned_shortcut(&previous) {
            if let Err(restore_error) =
                gs.on_shortcut(prev_shortcut, crate::hotkey::on_pinned_shortcut_event)
            {
                tracing::warn!(%restore_error, accelerator = %previous, "hotkey: could not restore previous pinned binding after a failed persist");
            }
        }
        return Err(to_ipc_error(error));
    }
    Ok(pinned_hotkey_vm(&app, accelerator, &others))
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn pinned_hotkey_set(accelerator: String) -> Result<HotkeyVm, IpcError> {
    let _ = accelerator;
    Err(to_ipc_error(keeper_core::error::CoreError::Unsupported(
        "the OS-global pinned conversation hotkey is desktop-only".to_owned(),
    )))
}

/// Clear the OS-global pinned-conversation hotkey back to unset.
#[cfg(desktop)]
#[tauri::command]
pub fn pinned_hotkey_clear(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<HotkeyVm, IpcError> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let previous = keeper_core::registry::get_pinned_hotkey(&data_dir).map_err(to_ipc_error)?;
    let others = other_hotkeys(&data_dir)?;
    let gs = app.global_shortcut();
    if let Some(prev_shortcut) = crate::hotkey::pinned_shortcut(&previous) {
        if gs.is_registered(prev_shortcut) {
            if let Err(error) = gs.unregister(prev_shortcut) {
                tracing::warn!(%error, accelerator = %previous, "hotkey: could not unregister pinned binding on clear");
            }
        }
    }
    keeper_core::registry::set_pinned_hotkey(&data_dir, "").map_err(to_ipc_error)?;
    Ok(pinned_hotkey_vm(&app, String::new(), &others))
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn pinned_hotkey_clear() -> Result<HotkeyVm, IpcError> {
    Err(to_ipc_error(keeper_core::error::CoreError::Unsupported(
        "the OS-global pinned conversation hotkey is desktop-only".to_owned(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_pinned_companion_deep_links_and_rejects_others() {
        for good in [
            "keeper://companion/pinned",
            "keeper://companion/pinned/",
            "KEEPER://COMPANION/PINNED",
        ] {
            assert!(is_pinned_link(good), "{good}");
        }
        for bad in [
            "",
            "keeper://companion/other",
            "keeper://voice/talk",
            "keeper://view/journey",
            "https://example.com/companion/pinned",
        ] {
            assert!(!is_pinned_link(bad), "{bad}");
        }
    }

    #[cfg(desktop)]
    #[test]
    fn pinned_hotkey_conflict_catches_duplicates_with_other_hotkeys() {
        assert!(
            pinned_hotkey_conflict("Control+Alt+Space", "Control+Alt+Space", "", "", "")
                .is_some_and(|msg| msg.contains("Summon"))
        );
        assert!(pinned_hotkey_conflict(
            "Control+Alt+R",
            "Control+Alt+Space",
            "Control+Alt+R",
            "",
            ""
        )
        .is_some_and(|msg| msg.contains("recording")));
        assert!(pinned_hotkey_conflict(
            "Control+Alt+V",
            "Control+Alt+Space",
            "",
            "",
            "Control+Alt+V"
        )
        .is_some_and(|msg| msg.contains("voice")));
    }

    #[cfg(desktop)]
    #[test]
    fn validate_pinned_hotkey_rejects_empty_and_malformed() {
        assert!(validate_pinned_hotkey("").is_err());
        assert!(validate_pinned_hotkey("BadKey+").is_err());
        assert!(validate_pinned_hotkey("Control+Alt+P").is_ok());
    }

    #[test]
    fn refused_shortcut_shows_main_window_before_emitting_sentence() {
        let steps = std::cell::RefCell::new(Vec::<String>::new());
        report_shortcut_outcome(
            Err(CoreError {
                code: "NOT_FOUND".to_owned(),
                reason: NOT_PINNED_REASON.to_owned(),
                message: NOT_PINNED_MESSAGE.to_owned(),
                retryable: false,
            }),
            || steps.borrow_mut().push("show".to_owned()),
            |msg| steps.borrow_mut().push(format!("emit:{msg}")),
        );
        assert_eq!(
            *steps.borrow(),
            vec!["show".to_owned(), format!("emit:{NOT_PINNED_MESSAGE}")]
        );

        let ok_steps = std::cell::RefCell::new(Vec::<&'static str>::new());
        report_shortcut_outcome(
            Ok(true),
            || ok_steps.borrow_mut().push("show"),
            |_| ok_steps.borrow_mut().push("emit"),
        );
        assert!(ok_steps.borrow().is_empty());
    }
}
