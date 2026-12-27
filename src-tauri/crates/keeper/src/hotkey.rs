//! OS-global summon/hide hotkey (Story 9.4, FR-50, AD-25).
//!
//! Registers a single OS-level global shortcut through `tauri-plugin-global-shortcut`
//! so keeper can be raised (or hidden) from any app, even while backgrounded or
//! hidden. All accelerator *parsing* and *registration* live here in the shell crate;
//! `keeper-core` only stores the opaque accelerator string (it stays Tauri-free).
//!
//! The press handler is a pure focus-based toggle: pressed while the main window is
//! focused → `hide()`; otherwise unminimize (if needed) → `show()` → `set_focus()` and
//! emit [`HOTKEY_EVENT`], which the frontend uses to switch to the Inbox view and move
//! keyboard focus into the Unified Inbox chat list. Idempotent and safe to press
//! repeatedly. Logs carry accelerator strings only — never message content.

use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

/// The event emitted when the hotkey raises the window (Story 9.4). The frontend
/// `use-global-hotkey` hook listens for it to switch to Inbox + focus the chat list.
pub const HOTKEY_EVENT: &str = "keeper://global-hotkey-activated";

/// The event emitted when the optional Start/Stop Recording hotkey is pressed
/// (Story 20.4, FR-50). The frontend `use-recording-hotkey` hook listens for it
/// and toggles capture (`toggleRecording()`) — the press never touches the main
/// window, unlike the summon hotkey.
pub const RECORDING_HOTKEY_EVENT: &str = "keeper://recording-hotkey-toggled";

/// The shipped default accelerator, mirroring [`keeper_core::registry::DEFAULT_GLOBAL_HOTKEY`].
pub const DEFAULT_HOTKEY: &str = keeper_core::registry::DEFAULT_GLOBAL_HOTKEY;

/// The label of the main window (matches `tauri.conf.json` / the default capability).
const MAIN_WINDOW_LABEL: &str = "main";

/// Parse an accelerator string into a [`Shortcut`], or `None` when it is malformed.
///
/// Pure over the input string — the single place accelerator *parsing* happens.
/// `keeper-core` never calls this; it only stores the opaque string.
pub fn parse(accelerator: &str) -> Option<Shortcut> {
    accelerator.parse::<Shortcut>().ok()
}

/// The soft warning Settings shows beside a global shortcut, for this build.
/// On Linux it is first the session's refusal (a Wayland session, where an
/// X11 grab would register and never fire), then Super's owner; on a Mac the
/// curated macOS system shortcuts ([`mac_conflict`]).
pub fn known_conflict(accelerator: &str) -> Option<String> {
    if cfg!(target_os = "linux") {
        session_refusal()
            .or_else(|| keeper_core::platform::desktop::linux_hotkey_conflict(accelerator))
    } else {
        mac_conflict(accelerator)
    }
}

/// Why this session cannot hold an OS-global shortcut, or `None` when it can.
/// Every install and every reassignment asks first, so no binding is
/// registered where it would silently never fire.
pub fn session_refusal() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        crate::desktop_facts::session().global_shortcuts().err()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The soft warning Settings shows beside the pinned-conversation shortcut:
/// on Linux/Wayland, explains how to bind `keeper keeper://companion/pinned`
/// in the compositor instead of a dead X11 grab.
pub fn pinned_known_conflict(accelerator: &str) -> Option<String> {
    if cfg!(target_os = "linux") {
        pinned_session_refusal()
            .or_else(|| keeper_core::platform::desktop::linux_hotkey_conflict(accelerator))
    } else {
        mac_conflict(accelerator)
    }
}

/// Why this session cannot hold the pinned-conversation OS-global shortcut,
/// naming the Wayland compositor command.
pub fn pinned_session_refusal() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        crate::desktop_facts::session()
            .pinned_global_shortcut()
            .err()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// [`pinned_session_refusal`] as the IPC refusal a reassignment answers with.
pub fn refuse_pinned_in_this_session() -> Result<(), keeper_core::vm::IpcError> {
    match pinned_session_refusal() {
        None => Ok(()),
        Some(sentence) => Err(crate::ipc::to_ipc_error(
            keeper_core::error::CoreError::Unsupported(sentence),
        )),
    }
}

/// [`session_refusal`] as the IPC refusal a reassignment answers with.
pub fn refuse_in_this_session() -> Result<(), keeper_core::vm::IpcError> {
    match session_refusal() {
        None => Ok(()),
        Some(sentence) => Err(crate::ipc::to_ipc_error(
            keeper_core::error::CoreError::Unsupported(sentence),
        )),
    }
}

/// Return a soft conflict warning when `accelerator` matches a curated common macOS
/// system shortcut, else `None` (Story 9.4). This is a *soft* signal only — assignment
/// still proceeds; the hard signal is an actual OS `register` failure. Pure and
/// case-insensitive over the normalized accelerator string.
fn mac_conflict(accelerator: &str) -> Option<String> {
    // Normalize so `control+alt+space` and `Control+Alt+Space` compare equal.
    let key = accelerator.to_ascii_lowercase();
    let message = match key.as_str() {
        "meta+space" | "super+space" | "command+space" | "cmd+space" => {
            "May conflict with Spotlight (⌘Space)."
        }
        "meta+tab" | "super+tab" | "command+tab" | "cmd+tab" => {
            "May conflict with the macOS app switcher (⌘Tab)."
        }
        "meta+shift+tab" | "super+shift+tab" | "command+shift+tab" | "cmd+shift+tab" => {
            "May conflict with the reverse macOS app switcher (⌘⇧Tab)."
        }
        "meta+q" | "super+q" | "command+q" | "cmd+q" => "May conflict with Quit (⌘Q).",
        "control+up" | "ctrl+up" => "May conflict with Mission Control (⌃↑).",
        "control+down" | "ctrl+down" => "May conflict with Application Windows (⌃↓).",
        "control+left" | "ctrl+left" => "May conflict with moving one Space left (⌃←).",
        "control+right" | "ctrl+right" => "May conflict with moving one Space right (⌃→).",
        // ⌃Space toggles the macOS input source — a common real conflict, and one
        // token away from the ⌃⌥Space default, so worth flagging explicitly.
        "control+space" | "ctrl+space" => "May conflict with switching the input source (⌃Space).",
        _ => return None,
    };
    Some(message.to_owned())
}

/// The shared global-shortcut press handler: toggle the main window on `Pressed`.
///
/// Named (not an inline closure) so startup [`install`] and the register/restore paths
/// in `hotkey_set` share one definition and cannot silently diverge — a change to the
/// press semantics lives in exactly one place.
pub(crate) fn on_shortcut_event<R: Runtime>(
    app: &AppHandle<R>,
    _shortcut: &Shortcut,
    event: ShortcutEvent,
) {
    if event.state == ShortcutState::Pressed {
        toggle_main_window(app);
    }
}

/// The Start/Stop Recording global-shortcut press handler (Story 20.4): emit
/// [`RECORDING_HOTKEY_EVENT`] on `Pressed`. It deliberately does **not** toggle
/// the main window — the webview runs even while hidden, so the event reaches
/// the `use-recording-hotkey` hook regardless, and capture toggles without
/// raising keeper. Named (not an inline closure) so startup
/// [`install_recording`] and the register/restore paths in
/// `recording_hotkey_set` share one definition and cannot silently diverge.
pub(crate) fn on_recording_shortcut_event<R: Runtime>(
    app: &AppHandle<R>,
    _shortcut: &Shortcut,
    event: ShortcutEvent,
) {
    if event.state == ShortcutState::Pressed {
        if crate::window_lock::is_locked() {
            tracing::info!("hotkey: recording shortcut suppressed while window is locked");
            return;
        }
        if let Err(error) = app.emit(RECORDING_HOTKEY_EVENT, ()) {
            tracing::warn!(%error, "hotkey: could not emit recording-hotkey-toggled event");
        }
    }
}

/// The pure register-or-nothing decision for the recording hotkey (Story 20.4):
/// the empty string is the **unset** default (register nothing — there is no
/// shipped default chord, unlike the summon hotkey), anything else must parse.
/// `None` for unset *or* malformed; [`install_recording`] tells the two apart
/// for logging. Factored out so the decision is unit-testable without an app.
pub(crate) fn recording_shortcut(accelerator: &str) -> Option<Shortcut> {
    if accelerator.is_empty() {
        return None;
    }
    parse(accelerator)
}

/// Register the persisted Start/Stop Recording accelerator with the OS at
/// startup (Story 20.4, FR-50). Reads `hotkey.recording` (absent/empty ⇒ unset:
/// register **nothing**), parses it, and attaches the
/// [`on_recording_shortcut_event`] press handler. Best-effort exactly like
/// [`install`]: a read, parse, or OS-registration failure is logged via
/// `tracing` and leaves the app running without a recording hotkey
/// (`recording_hotkey_get().active` then reports `false`). Never panics.
pub fn install_recording<R: Runtime>(app: &AppHandle<R>) {
    if let Some(reason) = session_refusal() {
        tracing::info!(%reason, "hotkey: recording shortcut not registered in this session");
        return;
    }
    let data_dir = match app.state::<crate::ipc::AppState>().platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "hotkey: could not resolve data dir; recording hotkey inactive");
            return;
        }
    };
    let accelerator = match keeper_core::registry::get_recording_hotkey(&data_dir) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                %error,
                "hotkey: could not read stored recording accelerator; recording hotkey inactive"
            );
            return;
        }
    };
    let Some(shortcut) = recording_shortcut(&accelerator) else {
        if accelerator.is_empty() {
            // Unset (the shipped default): nothing to register — not a failure.
            tracing::debug!("hotkey: recording hotkey unset; registering nothing");
        } else {
            tracing::warn!(
                accelerator,
                "hotkey: stored recording accelerator is malformed; recording hotkey inactive"
            );
        }
        return;
    };
    match app
        .global_shortcut()
        .on_shortcut(shortcut, on_recording_shortcut_event)
    {
        Ok(()) => {
            tracing::info!(accelerator, "hotkey: registered global recording shortcut");
        }
        Err(error) => {
            tracing::warn!(%error, accelerator, "hotkey: OS refused to register recording shortcut");
        }
    }
}

/// The Quick Capture global-shortcut press handler (Story 36.3, FR-101, NFR-27):
/// toggle the capture panel on `Pressed`.
///
/// It raises the window **from Rust** rather than emitting an event for the
/// webview to act on, which is the whole of NFR-27: the path is
/// `is_resizable` → `set_resizable` → `show` → `set_focus` — plus a
/// `set_position` for a window whose backend will not say whether it is
/// resizable — a handful of synchronous window calls under 5 ms, with no IPC
/// round trip and no settings read in front of them. `notes_window::show` emits
/// `keeper://notes-capture-shown` afterwards so the panel can re-assert focus if
/// a Linux compositor took it away.
///
/// A second press hides it again — the same chord that summons a scratchpad is
/// the one a hand reaches for to dismiss it, and this mirrors what the summon
/// hotkey already does for the main window. Hiding here is `commit: false`: the
/// buffer is already persisted by the panel's own debounce, so nothing is lost,
/// and dismissing with the summon key must not be a way to accidentally publish
/// a half-written thought. Escape is the key that commits.
///
/// It deliberately does not touch the main window: capture exists so a thought
/// can be caught without leaving the app you are in.
pub(crate) fn on_capture_shortcut_event<R: Runtime>(
    app: &AppHandle<R>,
    _shortcut: &Shortcut,
    event: ShortcutEvent,
) {
    if event.state != ShortcutState::Pressed {
        return;
    }
    if crate::window_lock::is_locked() {
        tracing::info!("hotkey: capture shortcut suppressed while window is locked");
        return;
    }
    if crate::notes_window::is_visible(app) {
        crate::notes_window::hide(app);
    } else {
        crate::notes_window::show(app);
    }
}

/// The pure register-or-nothing decision for the capture hotkey, identical in
/// shape to [`recording_shortcut`]: the empty string is the **unset** default, so
/// keeper registers nothing until a user assigns a chord. Factored out so the
/// decision is unit-testable without an app.
pub(crate) fn capture_shortcut(accelerator: &str) -> Option<Shortcut> {
    if accelerator.is_empty() {
        return None;
    }
    parse(accelerator)
}

/// Register the persisted Quick Capture accelerator with the OS at startup (Story
/// 36.3). Reads `hotkey.capture` (absent/empty ⇒ unset: register **nothing**),
/// parses it, and attaches [`on_capture_shortcut_event`].
///
/// Best-effort exactly like the other two installs. A registration failure is not
/// a dead end for the feature and must not be presented as one: the tray's Quick
/// Capture item and the in-app `⌘⌥K` both still work, which is why the phase's
/// headline affordance never rests on a single global shortcut (UX-DR43).
pub fn install_capture<R: Runtime>(app: &AppHandle<R>) {
    if let Some(reason) = session_refusal() {
        tracing::info!(%reason, "hotkey: capture shortcut not registered in this session");
        return;
    }
    let data_dir = match app.state::<crate::ipc::AppState>().platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "hotkey: could not resolve data dir; capture hotkey inactive");
            return;
        }
    };
    let accelerator = match keeper_core::registry::get_capture_hotkey(&data_dir) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                %error,
                "hotkey: could not read stored capture accelerator; capture hotkey inactive"
            );
            return;
        }
    };
    let Some(shortcut) = capture_shortcut(&accelerator) else {
        if accelerator.is_empty() {
            tracing::debug!("hotkey: capture hotkey unset; registering nothing");
        } else {
            tracing::warn!(
                accelerator,
                "hotkey: stored capture accelerator is malformed; capture hotkey inactive"
            );
        }
        return;
    };
    match app
        .global_shortcut()
        .on_shortcut(shortcut, on_capture_shortcut_event)
    {
        Ok(()) => {
            tracing::info!(accelerator, "hotkey: registered global capture shortcut");
        }
        Err(error) => {
            tracing::warn!(%error, accelerator, "hotkey: OS refused to register capture shortcut");
        }
    }
}

/// The voice global-shortcut press handler (Epic 63, Story 63.5, FR-420,
/// AD-174): ask to talk on `Pressed`.
///
/// It never touches the main window and never goes through the webview: the
/// press lands here, on keeper's own thread, from the OS-level shortcut the
/// plugin registered (`RegisterEventHotKey` on macOS), which fires whatever
/// app is frontmost — and [`crate::voice_reach::reach`] drives the turn
/// straight into `voice_ipc`, the same `WakeMatched` a matched phrase
/// produces. So a press with keeper hidden opens the microphone exactly as a
/// press with keeper in front does. A press while a turn is listening or
/// sending is a no-op (`ReachAsk::Talk`), so a held or repeated chord never
/// restarts one; a press while the answer is read aloud stops it (AD-212).
/// Named, not an inline closure, for the same reason as the other handlers:
/// startup [`install_voice`] and the register/restore paths in
/// `voice_hotkey_set` share one definition.
pub(crate) fn on_voice_shortcut_event<R: Runtime>(
    _app: &AppHandle<R>,
    _shortcut: &Shortcut,
    event: ShortcutEvent,
) {
    if event.state == ShortcutState::Pressed {
        if crate::window_lock::is_locked() {
            tracing::info!("hotkey: voice shortcut suppressed while window is locked");
            return;
        }
        crate::voice_reach::reach(keeper_recordings::voice_reach::ReachAsk::Talk);
    }
}

/// The pure register-or-nothing decision for the voice hotkey, identical in
/// shape to [`capture_shortcut`]: the empty string is the **unset** default,
/// so keeper registers nothing until a user assigns a chord. Factored out so
/// the decision is unit-testable without an app.
pub(crate) fn voice_shortcut(accelerator: &str) -> Option<Shortcut> {
    if accelerator.is_empty() {
        return None;
    }
    parse(accelerator)
}

/// The live boot-time voice shortcut gate: returns `Some(shortcut)` only when
/// the session allows global shortcuts and `hotkey.voice` parses to a valid
/// chord. When `None` (session refused, unset default, or malformed),
/// [`install_voice`] returns without probing `voice_availability`.
pub(crate) fn boot_voice_shortcut(
    session_refusal: Option<&str>,
    accelerator: &str,
) -> Option<Shortcut> {
    if session_refusal.is_some() {
        return None;
    }
    voice_shortcut(accelerator)
}

/// Register the persisted voice accelerator with the OS at startup (Story
/// 63.5). Reads `hotkey.voice` (absent/empty ⇒ unset: register **nothing**),
/// parses it, and attaches [`on_voice_shortcut_event`].
///
/// Short-circuits immediately when `hotkey.voice` is unset (the default), and
/// when a chord is stored, probes [`crate::voice_reach::present`] (AD-179) on
/// a background thread so macOS 63-locale `SFSpeechRecognizer` discovery never
/// blocks `setup()` on the main thread: where `voice_availability` says
/// `unsupported` nothing is registered even if a chord is stored, because a
/// chord that opens no microphone is the dead control AD-27 forbids.
/// Best-effort exactly like the other three installs.
pub fn install_voice<R: Runtime>(app: &AppHandle<R>) {
    let refusal = session_refusal();
    if let Some(reason) = &refusal {
        tracing::info!(%reason, "hotkey: voice shortcut not registered in this session");
        return;
    }
    let data_dir = match app.state::<crate::ipc::AppState>().platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "hotkey: could not resolve data dir; voice hotkey inactive");
            return;
        }
    };
    let accelerator = match keeper_core::registry::get_voice_hotkey(&data_dir) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                %error,
                "hotkey: could not read stored voice accelerator; voice hotkey inactive"
            );
            return;
        }
    };
    let Some(shortcut) = boot_voice_shortcut(refusal.as_deref(), &accelerator) else {
        if accelerator.is_empty() {
            tracing::debug!("hotkey: voice hotkey unset; registering nothing");
        } else {
            tracing::warn!(
                accelerator,
                "hotkey: stored voice accelerator is malformed; voice hotkey inactive"
            );
        }
        return;
    };
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("keeper-voice-hotkey".to_owned())
        .spawn(move || {
            if !crate::voice_reach::present() {
                tracing::debug!("hotkey: voice unsupported in this build; voice hotkey absent");
                return;
            }
            let inner = handle.clone();
            if let Err(error) = handle.run_on_main_thread(move || {
                // Re-read the persisted accelerator on the main thread so a
                // `voice_hotkey_clear` / `voice_hotkey_set` that landed while
                // `voice_reach::present()` ran off-thread is never overwritten.
                match keeper_core::registry::get_voice_hotkey(&data_dir) {
                    Ok(current) if current == accelerator => {}
                    Ok(_) => {
                        tracing::debug!(
                            accelerator,
                            "hotkey: voice accelerator changed during boot probe; skipping stale registration"
                        );
                        return;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "hotkey: could not re-read stored voice accelerator; skipping registration"
                        );
                        return;
                    }
                }
                match inner
                    .global_shortcut()
                    .on_shortcut(shortcut, on_voice_shortcut_event)
                {
                    Ok(()) => {
                        tracing::info!(accelerator, "hotkey: registered global voice shortcut");
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            accelerator,
                            "hotkey: OS refused to register voice shortcut"
                        );
                    }
                }
            }) {
                tracing::warn!(
                    %error,
                    "hotkey: could not reach main thread to register voice shortcut"
                );
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(
            %error,
            "hotkey: could not spawn voice hotkey probe; voice hotkey inactive"
        );
    }
}

/// The pinned-conversation global-shortcut press handler (Story 2.3, C2-REQ-07):
/// opens the pinned companion conversation from Rust without touching the main
/// window. Named (not an inline closure) so startup [`install_pinned`] and
/// `pinned_hotkey_set` share one definition.
pub(crate) fn on_pinned_shortcut_event(
    app: &AppHandle,
    _shortcut: &Shortcut,
    event: ShortcutEvent,
) {
    if event.state == ShortcutState::Pressed {
        if crate::window_lock::is_locked() {
            tracing::info!("hotkey: pinned shortcut suppressed while window is locked");
            return;
        }
        crate::pinned_companion::open_from_shortcut(app.clone());
    }
}

/// The pure register-or-nothing decision for the pinned-conversation hotkey:
/// empty means unset (register nothing), otherwise must parse.
pub(crate) fn pinned_shortcut(accelerator: &str) -> Option<Shortcut> {
    if accelerator.is_empty() {
        return None;
    }
    parse(accelerator)
}

/// Register the persisted pinned-conversation accelerator at startup (Story
/// 2.3, C2-REQ-07). Reads `hotkey.pinned` (absent/empty ⇒ unset: register
/// nothing). Skipped on Wayland via [`pinned_session_refusal`]. Best-effort.
pub fn install_pinned(app: &AppHandle) {
    if let Some(reason) = pinned_session_refusal() {
        tracing::info!(%reason, "hotkey: pinned conversation shortcut not registered in this session");
        return;
    }
    let data_dir = match app.state::<crate::ipc::AppState>().platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "hotkey: could not resolve data dir; pinned hotkey inactive");
            return;
        }
    };
    let accelerator = match keeper_core::registry::get_pinned_hotkey(&data_dir) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(
                %error,
                "hotkey: could not read stored pinned accelerator; pinned hotkey inactive"
            );
            return;
        }
    };
    let Some(shortcut) = pinned_shortcut(&accelerator) else {
        if accelerator.is_empty() {
            tracing::debug!("hotkey: pinned hotkey unset; registering nothing");
        } else {
            tracing::warn!(
                accelerator,
                "hotkey: stored pinned accelerator is malformed; pinned hotkey inactive"
            );
        }
        return;
    };
    match app
        .global_shortcut()
        .on_shortcut(shortcut, on_pinned_shortcut_event)
    {
        Ok(()) => {
            tracing::info!(
                accelerator,
                "hotkey: registered global pinned conversation shortcut"
            );
        }
        Err(error) => {
            tracing::warn!(%error, accelerator, "hotkey: OS refused to register pinned shortcut");
        }
    }
}

/// Register the persisted-or-default accelerator with the OS at startup (Story 9.4).
///
/// Reads the stored accelerator (absent ⇒ [`DEFAULT_HOTKEY`]), parses it, and attaches
/// the [`toggle_main_window`] press handler through `on_shortcut`. Best-effort: a read,
/// parse, or OS-registration failure is logged via `tracing` and leaves the app running
/// without a global hotkey (the Settings section then reports `active = false`). Never
/// panics — startup must proceed regardless.
pub fn install<R: Runtime>(app: &AppHandle<R>) {
    if let Some(reason) = session_refusal() {
        tracing::info!(%reason, "hotkey: summon shortcut not registered in this session");
        return;
    }
    let data_dir = match app.state::<crate::ipc::AppState>().platform.data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "hotkey: could not resolve data dir; global hotkey inactive");
            return;
        }
    };
    let accelerator = match keeper_core::registry::get_global_hotkey(&data_dir) {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(%error, "hotkey: could not read stored accelerator; using default");
            DEFAULT_HOTKEY.to_owned()
        }
    };
    let Some(shortcut) = parse(&accelerator) else {
        tracing::warn!(
            accelerator,
            "hotkey: stored accelerator is malformed; global hotkey inactive"
        );
        return;
    };
    match app
        .global_shortcut()
        .on_shortcut(shortcut, on_shortcut_event)
    {
        Ok(()) => {
            tracing::info!(accelerator, "hotkey: registered global summon shortcut");
        }
        Err(error) => {
            tracing::warn!(%error, accelerator, "hotkey: OS refused to register global shortcut");
        }
    }
}

/// Toggle the main window on a hotkey press (Story 9.4). Focus is the discriminator:
/// pressed while the main window is focused → `hide()`; otherwise unminimize (if
/// minimized) → `show()` → `set_focus()` and emit [`HOTKEY_EVENT`]. Idempotent and safe
/// to press repeatedly; every step is best-effort (a failure is logged, never panics).
pub fn toggle_main_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        tracing::warn!("hotkey: main window not found; ignoring toggle");
        return;
    };
    // `is_focused()` (not `is_visible()`): a window can be visible-but-not-focused
    // (another app on top), and the AC says raise in that case — see Design Notes.
    let focused = window.is_focused().unwrap_or(false);
    if focused {
        if let Err(error) = window.hide() {
            tracing::warn!(%error, "hotkey: could not hide main window");
        }
        return;
    }
    // Raise path: unminimize first so a minimized window actually restores.
    if window.is_minimized().unwrap_or(false) {
        if let Err(error) = window.unminimize() {
            tracing::warn!(%error, "hotkey: could not unminimize main window");
        }
    }
    if let Err(error) = window.show() {
        tracing::warn!(%error, "hotkey: could not show main window");
    }
    if let Err(error) = window.set_focus() {
        tracing::warn!(%error, "hotkey: could not focus main window");
    }
    if crate::window_lock::is_locked() {
        tracing::info!("hotkey: summon activation event suppressed while window is locked");
        return;
    }
    if let Err(error) = app.emit(HOTKEY_EVENT, ()) {
        tracing::warn!(%error, "hotkey: could not emit global-hotkey-activated event");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_default_and_common_combos() {
        assert!(parse(DEFAULT_HOTKEY).is_some(), "default must parse");
        assert!(parse("Control+Shift+K").is_some());
        // The plugin's accelerator grammar spells the Command/⌘ key `Super` (or
        // `Command`/`Cmd`) — there is no `Meta` token — so the Spotlight combo parses
        // as `Super+Space`, not `Meta+Space`.
        assert!(parse("Super+Space").is_some());
        assert!(parse("Alt+F4").is_some());
    }

    #[test]
    fn parse_rejects_malformed() {
        assert!(parse("Foo+").is_none(), "trailing plus is malformed");
        assert!(parse("").is_none(), "empty is malformed");
        assert!(
            parse("NotAKey").is_none(),
            "bare unknown token is malformed"
        );
        assert!(parse("Control+").is_none(), "modifier-only is malformed");
    }

    #[test]
    fn known_conflict_warns_on_curated_system_shortcuts() {
        assert!(mac_conflict("Meta+Space").is_some(), "Spotlight");
        assert!(mac_conflict("Meta+Tab").is_some(), "app switcher");
        assert!(mac_conflict("Meta+Q").is_some(), "quit");
        assert!(mac_conflict("Control+Up").is_some(), "mission control");
        assert!(mac_conflict("Control+Left").is_some(), "spaces left");
        assert!(mac_conflict("Control+Space").is_some(), "input source");
        // Case-insensitive: a differently-cased spelling still warns.
        assert!(mac_conflict("meta+space").is_some());
    }

    #[test]
    fn recording_shortcut_unset_registers_nothing_and_valid_parses() {
        // The empty string is the unset default (Story 20.4): nothing registers.
        assert!(
            recording_shortcut("").is_none(),
            "unset (empty) must register nothing"
        );
        // A valid chord parses into a registrable shortcut.
        assert!(recording_shortcut("Control+Alt+R").is_some());
        assert!(recording_shortcut("Control+Shift+F9").is_some());
        // Malformed input also registers nothing (logged as a warning upstream).
        assert!(recording_shortcut("Foo+").is_none());
        assert!(recording_shortcut("NotAKey").is_none());
    }

    #[test]
    fn capture_shortcut_unset_registers_nothing_and_valid_parses() {
        // The same unset-by-default rule as the recording hotkey (Story 36.3):
        // keeper ships no capture chord, so nothing registers until a user picks
        // one — and the tray item plus the in-app twin still work meanwhile.
        assert!(
            capture_shortcut("").is_none(),
            "unset (empty) must register nothing"
        );
        assert!(capture_shortcut("Control+Alt+N").is_some());
        assert!(capture_shortcut("Super+Alt+K").is_some());
        assert!(capture_shortcut("Foo+").is_none());
        assert!(capture_shortcut("NotAKey").is_none());
    }

    #[test]
    fn voice_shortcut_unset_registers_nothing_and_valid_parses() {
        // Unset by default (Story 63.5), like the recording and capture chords:
        // a global chord is the person's to choose, and until they do the tray
        // item and the deep link are the two reach paths that always work.
        assert!(
            voice_shortcut("").is_none(),
            "unset (empty) must register nothing"
        );
        assert!(voice_shortcut("Control+Alt+V").is_some());
        assert!(voice_shortcut("Super+Shift+Space").is_some());
        assert!(voice_shortcut("Foo+").is_none());
        assert!(voice_shortcut("NotAKey").is_none());
    }

    #[test]
    fn boot_skips_voice_availability_probe_when_hotkey_unset_or_session_refused() {
        assert!(boot_voice_shortcut(None, "").is_none());
        assert!(boot_voice_shortcut(None, "Malformed+").is_none());
        assert!(boot_voice_shortcut(Some("wayland"), "Control+Alt+V").is_none());
        assert!(boot_voice_shortcut(None, "Control+Alt+V").is_some());
    }

    #[test]
    fn pinned_shortcut_unset_registers_nothing_and_valid_parses() {
        assert!(
            pinned_shortcut("").is_none(),
            "unset (empty) must register nothing"
        );
        assert!(pinned_shortcut("Control+Alt+P").is_some());
        assert!(pinned_shortcut("Foo+").is_none());
        assert!(pinned_shortcut("NotAKey").is_none());
    }

    #[test]
    fn known_conflict_none_for_novel_combos() {
        assert!(
            mac_conflict(DEFAULT_HOTKEY).is_none(),
            "the default is not a conflict"
        );
        assert!(mac_conflict("Control+Shift+K").is_none());
        assert!(mac_conflict("Alt+F4").is_none());
    }
}
