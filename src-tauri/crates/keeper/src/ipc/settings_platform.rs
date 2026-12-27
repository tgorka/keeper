//! Platform facts, capabilities, permissions, hotkeys, updates, autostart,
//! menu bar presence, notifications/push, archive search, export, and egress commands.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use keeper_core::egress::{compute_egress, EGRESS_RELEASE_CHECK_ENDPOINT, EGRESS_UPDATE_ENDPOINT};
use keeper_core::error::CoreError;
use keeper_core::vm::{
    AutoUpdateVm, CapabilitiesVm, ChatNotifyMode, ConfigLayersVm, DockBadgeMode, EgressEndpointVm,
    ExportPhase, ExportProgressVm, ExportRequestVm, HotkeyVm, IncognitoVm, IpcError, IpcErrorCode,
    MenuSectionVm, NavState, NotificationPermission, PaletteMode, PaletteResultsVm, PingVm,
    Provider, SearchFilterVm, SearchHitVm,
};
use tauri::ipc::Channel;
use tauri::State;

#[cfg(desktop)]
use super::recording::recording_snapshot_off_runtime;
use super::state::{now_ms, slot_get, slot_set, slot_take, to_ipc_error, AppState, NOTIFY_APP};

/// Liveness command — resolves to a [`PingVm`].
///
/// Exercises the [`Platform`] port end-to-end by resolving the data directory
/// through the injected implementation, proving the platform-free seam.
#[tauri::command]
pub fn app_ping(state: State<'_, AppState>) -> Result<PingVm, IpcError> {
    // Resolve the data dir through the port to prove the seam; discard the
    // path (Story 1.1 does not create it yet).
    let _data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    Ok(PingVm {
        message: "pong".to_owned(),
        ts: now_ms(),
    })
}

/// The git revision this Keeper binary was built from.
#[tauri::command]
#[must_use]
pub fn build_commit() -> String {
    env!("KEEPER_BUILD_SHA").to_owned()
}

/// The per-platform capability handshake (Story 12.2): the flat, data-driven
/// [`CapabilitiesVm`] the frontend mirrors at startup so it never consults user
/// agents or build flags. `false` means the surface is absent on this build.
///
/// Populated here — the shell is the platform adapter layer — with `cfg!(desktop)`
/// so `keeper-core` stays free of `cfg(target_os)` (AD-26). A later target
/// (Android / Windows) reuses the mechanism by reporting its own flags.
#[tauri::command]
pub fn capabilities(state: State<'_, AppState>) -> Result<CapabilitiesVm, IpcError> {
    Ok(capabilities_of(&state))
}

/// The facts [`capabilities`] answers with — also what a contributed
/// action's condition is evaluated against, per call (story 124.1).
pub(crate) fn capabilities_of(_state: &AppState) -> CapabilitiesVm {
    CapabilitiesVm {
        tray_icon: cfg!(desktop),
        global_hotkey: cfg!(desktop),
        // A Nix install leaves launch at login to the NixOS module
        // (`programs.keeper.autostart`): the plugin would write the unwrapped
        // store binary of one generation (`DesktopVm.launchAtLogin`).
        launch_at_login: cfg!(desktop) && crate::desktop_facts::launch_at_login_refusal().is_none(),
        // Only the Mac's release carries updater artifacts; every Linux copy
        // (Nix store or tarball) is told how it updates instead
        // (`DesktopVm.updates`, `release_check`).
        in_app_updater: cfg!(desktop) && crate::desktop_facts::update_how().is_none(),
        // Linux gets no menu bar: under a tiling compositor it would be a band
        // of Mac menus inside every tile, and every item is in the palette and
        // the cheat sheet already. The Edit menu's clipboard keys are the
        // webview's own there (Ctrl+C/V/X/Z).
        native_menu_bar: cfg!(all(desktop, not(target_os = "linux"))),
        bridge_sidecar: cfg!(desktop),
        reveal_in_file_manager: cfg!(desktop),
        // Share-out (Story 66.3, AD-200) is the phone's reveal: a file handed to
        // `UIActivityViewController` from `share_ios.rs`. `target_os = "ios"`
        // rather than `mobile` because the presentation is UIKit's — an Android
        // build earns the flag with its own intent, not by inheriting this one.
        share_out: cfg!(target_os = "ios"),
        // Screen recording (Story 16.3) is desktop macOS ≥ 13.0 only — a runtime
        // OS-version probe in the shell adapter (AD-35), not a bare `cfg!(desktop)`.
        // Any detection failure defaults to `false` (safe-hide).
        recording: crate::macos_version::recording_supported(),
        // The overlay title bar (Story 34.2) is a pure platform fact, not a probe:
        // `titleBarStyle`/`hiddenTitle` in `tauri.conf.json` are macOS-only keys, so
        // only a desktop macOS build floats the window controls over the webview and
        // needs the app to supply its own drag region and traffic-light clearance.
        overlay_title_bar: cfg!(all(desktop, target_os = "macos")),
        notes: notes_available(_state),
        // On-device transcription (AD-349): the engine's own availability
        // probe — Apple silicon and macOS ≥ 15 on the Mac, `Unsupported`
        // everywhere else. The models are a separate state.
        transcription: crate::transcribe_ipc::transcription_supported(),
        // T3 Code's page over keeper's own (AA/AD-7): Linux alone, once `setup`
        // made room for it.
        companion_inside: crate::companion_ipc::inside_there(),
        // The Graph view's commands (`graph_ipc.rs`) are linked on macOS alone.
        graph_view: cfg!(target_os = "macos"),
    }
}

/// What this build tells the webview about itself beyond what it offers (Epic
/// 98, story 98.3 #3, #4, #5; codemap Q12 (b), Q13): the spelling keeper's
/// custom scheme URLs take here, whether this device is a tablet, and the
/// reduced build's "On this …" disclosure, composed in `keeper_core::disclosure`
/// for the device this is. A desktop has no disclosure.
///
/// The tablet tier is Android's alone (R353): a device is a tablet by Android's
/// own 600 dp smallest-width rule (`android::device_class`, read from
/// `MainActivity`), a fact of the device that the on-screen keyboard cannot
/// change. An iOS build is never a tablet here, an iPad included: its
/// disclosure is the iPhone's ("On this iPhone"), and the tablet's layout and
/// dock sheet do not apply under it — an iPad build would need its own
/// disclosure and its own decision first.
pub fn platform_facts() -> keeper_core::vm::PlatformVm {
    let device = this_device();
    keeper_core::vm::PlatformVm {
        url_form: keeper_core::asset_url::UrlForm::HOST,
        tablet: device == Some(keeper_core::disclosure::Device::AndroidTablet),
        disclosure: device.map(keeper_core::disclosure::disclosure),
        desktop: crate::desktop_facts::facts(),
        android: device.and_then(keeper_core::platform::android::facts),
    }
}

/// Which reduced build this is: the iPhone.
#[cfg(target_os = "ios")]
fn this_device() -> Option<keeper_core::disclosure::Device> {
    Some(keeper_core::disclosure::Device::Iphone)
}

/// Which reduced build this is: an Android tablet by Android's own 600 dp
/// rule, else an Android phone.
#[cfg(target_os = "android")]
fn this_device() -> Option<keeper_core::disclosure::Device> {
    Some(match crate::android::device_class() {
        keeper_core::org_account::layout::DeviceClass::Tablet => {
            keeper_core::disclosure::Device::AndroidTablet
        }
        _ => keeper_core::disclosure::Device::AndroidPhone,
    })
}

/// A desktop is no reduced build.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn this_device() -> Option<keeper_core::disclosure::Device> {
    None
}

/// The plugin whose initialization script writes [`platform_facts`] into every
/// webview as `window.__KEEPER_PLATFORM__` before the bundle runs, which
/// `src/lib/stores/platform.ts` reads as its starting value. Every fact in it
/// is fixed for the process, so there is nothing to ask for later and no
/// window in which the front composes a URL in the wrong spelling or lays a
/// tablet out as a phone (review R98TAB-06). On Android the app's own pages
/// come from Tauri's custom protocol, where the script is prepended to the
/// page or added at document start — before any of keeper's scripts.
pub fn platform_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    let builder = tauri::plugin::Builder::new("keeper-platform");
    let locked = crate::window_lock::is_locked();
    match serde_json::to_string(&platform_facts()) {
        Ok(facts) => builder.js_init_script(format!(
            "window.__KEEPER_PLATFORM__ = {facts}; window.__KEEPER_WINDOW_LOCKED__ = {locked};"
        )),
        Err(error) => {
            tracing::error!(%error, "platform facts: could not write them for the webview");
            builder.js_init_script(format!("window.__KEEPER_WINDOW_LOCKED__ = {locked};"))
        }
    }
    .build()
}

/// Whether this build can show notes (FR-122): true on every tier.
pub(crate) fn notes_available(_state: &AppState) -> bool {
    true
}

/// The same answer for a caller that holds an app handle rather than the state —
/// the tray, which decides at menu-build time whether the notes section exists at
/// all (AD-61: a section omitted from the first menu can never appear).
#[cfg(desktop)]
pub fn notes_capability(_app: &tauri::AppHandle) -> bool {
    true
}

/// The mobile twins of the four desktop-only notes commands (AD-27, AD-33).
///
/// They live here rather than in `notes_ipc`, because that module is
/// `#[cfg(desktop)]` in full — it links `keeper-sync`, which iOS must never pull —
/// so a twin inside it would not exist on the target it exists for. This is where
/// every other mobile stub in the shell already lives (`reveal_path`,
/// `hotkey_get`, `launch_at_login_get`), and keeping them together is what makes
/// the `invoke_handler` list identical on every target: a phone gets an honest
/// `unsupported` rather than an `invoke` rejection the frontend would have to
/// special-case.
///
/// Since Epic 66 (Story 66.4, AD-200) the notes surface itself IS on the phone
/// — the list, the reader and the editor — and quick capture is a sheet in the
/// phone's stack rather than a window. These three twins stay because the
/// frontend's window verbs are absent on the reduced tier, not because the
/// surface is: a build that reached one anyway gets a sentence, never a
/// window it cannot open.
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_show() -> Result<(), IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "the quick-capture panel is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_capture_hide`.
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_hide() -> Result<(), IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "the quick-capture panel is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_capture_open` (Story 45.15).
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_open(target: keeper_core::capture::CaptureTargetVm) -> Result<(), IpcError> {
    let _ = target;
    Err(to_ipc_error(CoreError::Unsupported(
        "the quick-capture panel is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_capture_close` (Story 45.15).
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_close(key: String) -> Result<(), IpcError> {
    let _ = key;
    Err(to_ipc_error(CoreError::Unsupported(
        "the quick-capture panel is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_capture_set_locked` (Story 45.15).
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_set_locked(key: String, locked: bool) -> Result<(), IpcError> {
    let _ = (key, locked);
    Err(to_ipc_error(CoreError::Unsupported(
        "the quick-capture panel is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_capture_set_always_on_top` (Story 48.4).
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_set_always_on_top(key: String, always_on_top: bool) -> Result<(), IpcError> {
    let _ = (key, always_on_top);
    Err(to_ipc_error(CoreError::Unsupported(
        "the quick-capture panel is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_capture_windows` (Story 45.15).
///
/// An empty list rather than a refusal, and that is the one twin here that is
/// not an error: "which capture windows are open?" has a true answer on a
/// phone — none — and a surface that asks in order to decide whether to offer
/// something should get it rather than an exception to swallow.
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_capture_windows() -> Result<Vec<keeper_core::capture::CaptureWindowVm>, IpcError> {
    Ok(Vec::new())
}

/// Mobile twin of `notes_reveal`.
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_reveal(vault_id: String, note_id: String) -> Result<(), IpcError> {
    let _ = (vault_id, note_id);
    Err(to_ipc_error(CoreError::Unsupported(
        "revealing a note in the file manager is desktop-only".to_owned(),
    )))
}

/// Mobile twin of `notes_open_file`.
#[cfg(not(desktop))]
#[tauri::command]
pub fn notes_open_file(vault_id: String, rel_path: String) -> Result<(), IpcError> {
    let _ = (vault_id, rel_path);
    Err(to_ipc_error(CoreError::Unsupported(
        "opening a linked file is desktop-only".to_owned(),
    )))
}

/// Where every file-set setting came from, and everything wrong with the
/// settings files (Story 46.7, AD-98).
///
/// **This command is the whole of AD-98's second half.** The layer stack makes
/// a file keep winning; without a surface that says so, the visible effect is a
/// switch that flips back on its own, which is worse than the destructive
/// import it replaced — that one at least only lost the file's value once. So
/// the answer to "where did this value come from?" is a first-class read, not a
/// debug affordance.
///
/// Registered on every platform, like [`sync_git_status`] and unlike the rest
/// of the sync surface: `~/.keeper/keeper.toml` is read by
/// [`keeper_core::config`], which has no desktop gate, and a phone that
/// answered `Command config_layers not found` would force the Settings surface
/// to special-case a question it can always answer honestly (with an empty
/// stack).
///
/// No `State` parameter, deliberately: the stack is process-global and was
/// installed at phase one of `setup()`, before `AppState` had anything in it
/// worth reading. Taking the state would imply this depends on it.
#[tauri::command]
pub fn config_layers() -> Result<ConfigLayersVm, IpcError> {
    let vm = ConfigLayersVm::new(
        keeper_core::config::overrides(),
        keeper_core::config::faults(),
        keeper_core::config::main_folder(),
    );
    Ok(vm)
}

/// Search the Local Archive with full-text search (Story 5.3, FR-34, AD-12).
///
/// Opens a fresh read-only `archive.db` connection (WAL permits concurrent readers,
/// so search never touches the writer or a live Matrix session — it works fully
/// offline), reads the app-wide honor-remote-deletions setting, and runs the
/// tauri-free [`keeper_core::archive::search`] engine: trigram MATCH for queries of
/// ≥3 Unicode scalar values, an accelerated `LIKE` scan below that, applying the
/// account / room / sender / date-range filters, honoring deletions when enabled,
/// and deduplicating to one [`SearchHitVm`] per logical message (chain-root
/// `eventId`). Resolves with the hits (an empty array on no match — never an
/// error). Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn search_archive(
    state: State<'_, AppState>,
    filter: SearchFilterVm,
) -> Result<Vec<SearchHitVm>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // A fresh install (or an account that has never synced) has no `archive.db` yet;
    // an empty archive means empty results, not an error dialog. Opening a missing
    // file read-only would otherwise fail with `SQLITE_CANTOPEN`.
    if !keeper_core::archive::db::db_path(&data_dir).exists() {
        return Ok(Vec::new());
    }
    let honor_deletions =
        keeper_core::archive::get_honor_remote_deletions(&data_dir).map_err(to_ipc_error)?;
    // A fresh read-only connection: WAL readers never block the single writer, and
    // search must not require a live session (works offline / after sign-out).
    let conn = keeper_core::archive::db::open_readonly_archive_db(&data_dir)
        .map_err(CoreError::from)
        .map_err(to_ipc_error)?;
    let domain_filter = keeper_core::archive::SearchFilter::from(filter);
    keeper_core::archive::search(&conn, &domain_filter, honor_deletions)
        .map_err(CoreError::from)
        .map_err(to_ipc_error)
}

/// Start a background archive export (Story 5.5, FR-35, AD-11).
///
/// Registers a cancel flag, returns the `exportId` immediately, and spawns a
/// blocking job (rusqlite is synchronous) that reads `archive.db` **only** via a
/// fresh read-only connection — never the SDK store, live session, or network, so a
/// signed-out Account is still exportable. The job streams [`ExportProgressVm`]
/// batches over `channel` (`Running` heartbeats, then exactly one terminal
/// `Completed`/`Cancelled`/`Failed`), best-effort-copies media via the injected
/// resolver (currently `None` — session-free media byte inclusion is deferred, so
/// every media item is skipped-and-counted, honoring AD-11), and on cancel/failure
/// deletes the partial scope folder before the terminal batch. The job deregisters
/// its cancel flag on any terminal phase. Setup failures (data dir / missing
/// archive) funnel through [`to_ipc_error`].
#[tauri::command]
pub fn export_start(
    state: State<'_, AppState>,
    request: ExportRequestVm,
    channel: Channel<ExportProgressVm>,
) -> Result<u64, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // Read the honor-remote-deletions policy once (the same accessor search uses),
    // so a redacted root renders a stub and never the withheld content.
    let honor_deletions =
        keeper_core::archive::get_honor_remote_deletions(&data_dir).map_err(to_ipc_error)?;

    let (export_id, cancel) = state.exports.register();
    let exports = state.exports.clone();

    // The blocking job owns its own read-only connection and runs off the async
    // runtime so it never blocks messaging (AD-11). A closed channel simply drops
    // the batch (the frontend unsubscribed).
    tokio::task::spawn_blocking(move || {
        run_export_job(
            &data_dir,
            &request,
            honor_deletions,
            &cancel,
            export_id,
            &channel,
        );
        // Terminal phase reached (or the job never started): deregister the flag.
        exports.deregister(export_id);
    });

    Ok(export_id)
}

/// The blocking export body (Story 5.5). Opens a read-only `archive.db`, runs the
/// tauri-free [`keeper_core::archive::export::run_export`], and sends the terminal
/// batch. All errors are converted into a terminal `Failed`/`Cancelled` batch — the
/// caller (`export_start`) already returned the `exportId`, so nothing rejects here.
fn run_export_job(
    data_dir: &std::path::Path,
    request: &ExportRequestVm,
    honor_deletions: bool,
    cancel: &AtomicBool,
    export_id: u64,
    channel: &Channel<ExportProgressVm>,
) {
    use keeper_core::archive::export::{run_export, ExportError};

    // A fresh install / never-synced account has no `archive.db`; treat it as an
    // empty archive that exports cleanly rather than an error.
    let dest_root = std::path::PathBuf::from(&request.destination_dir);
    let conn = if keeper_core::archive::db::db_path(data_dir).exists() {
        match keeper_core::archive::db::open_readonly_archive_db(data_dir) {
            Ok(conn) => Some(conn),
            Err(e) => {
                send_terminal_failed(channel, export_id, e.to_string());
                return;
            }
        }
    } else {
        None
    };

    // The progress sink: forward each `Running` batch to the channel (a closed
    // channel drops it — the frontend unsubscribed).
    let progress = |vm: ExportProgressVm| channel.send(vm).is_ok();

    // The media resolver is injected here to keep `keeper-core` session-free. Full
    // session-free media byte inclusion is out of scope for Story 5.5 (deferred), so
    // pass `None`: every media item is skipped-and-counted, honoring AD-11.
    let media_resolver = None;

    let result = match &conn {
        Some(conn) => run_export(
            conn,
            request,
            &dest_root,
            honor_deletions,
            &progress,
            cancel,
            media_resolver,
            export_id,
        ),
        None => {
            // No archive on disk: run against a throwaway in-memory DB with the
            // `events` schema so the export produces valid empty output.
            match keeper_core::archive::db::open_empty_in_memory_archive_db() {
                Ok(conn) => run_export(
                    &conn,
                    request,
                    &dest_root,
                    honor_deletions,
                    &progress,
                    cancel,
                    media_resolver,
                    export_id,
                ),
                Err(e) => {
                    send_terminal_failed(channel, export_id, e.to_string());
                    return;
                }
            }
        }
    };

    match result {
        Ok(outcome) => {
            let _ = channel.send(ExportProgressVm {
                export_id,
                phase: ExportPhase::Completed,
                messages_written: outcome.messages_written,
                total_messages: Some(outcome.messages_written),
                media_copied: outcome.media_copied,
                media_skipped: outcome.media_skipped,
                output_paths: outcome.output_paths,
                error: None,
            });
        }
        Err(ExportError::Cancelled) => {
            let _ = channel.send(ExportProgressVm {
                export_id,
                phase: ExportPhase::Cancelled,
                messages_written: 0,
                total_messages: None,
                media_copied: 0,
                media_skipped: 0,
                output_paths: Vec::new(),
                error: None,
            });
        }
        Err(ExportError::Failed(e)) => {
            send_terminal_failed(channel, export_id, e.to_string());
        }
    }
}

/// Send a terminal `Failed` export batch (Story 5.5). The message is a non-secret
/// description — never message content or media bytes.
fn send_terminal_failed(channel: &Channel<ExportProgressVm>, export_id: u64, message: String) {
    let _ = channel.send(ExportProgressVm {
        export_id,
        phase: ExportPhase::Failed,
        messages_written: 0,
        total_messages: None,
        media_copied: 0,
        media_skipped: 0,
        output_paths: Vec::new(),
        error: Some(message),
    });
}

/// Cancel a running archive export by id (Story 5.5). Sets the job's shared cancel
/// flag; the synchronous export loop stops at its next between-events check, deletes
/// partial output, and streams the `Cancelled` terminal batch. Idempotent — a no-op
/// for an unknown / already-finished id.
#[tauri::command]
pub fn export_cancel(state: State<'_, AppState>, export_id: u64) -> Result<(), IpcError> {
    state.exports.cancel(export_id);
    Ok(())
}

/// Reveal an exported file in the OS file manager (Story 5.5, "Reveal in Finder").
/// Delegates to `tauri_plugin_opener::reveal_item_in_dir` (the `opener:default`
/// capability grants `allow-reveal-item-in-dir`). An invalid / non-existent path
/// maps to a non-retriable internal `IpcError` — never a panic.
#[cfg(desktop)]
#[tauri::command]
pub fn reveal_path(path: String) -> Result<(), IpcError> {
    tauri_plugin_opener::reveal_item_in_dir(&path).map_err(|e| {
        to_ipc_error(CoreError::Internal(format!(
            "could not reveal the file: {e}"
        )))
    })
}

/// Mobile stub for [`reveal_path`] (Story 12.2): there is no user-visible file
/// manager to reveal into on iOS — an honest `Unsupported` (`retriable: false`)
/// through the single `to_ipc_error` funnel. The `revealInFileManager` capability
/// is reported `false`, so Epic 13 hides the affordance before it is ever invoked.
#[cfg(not(desktop))]
#[tauri::command]
pub fn reveal_path(path: String) -> Result<(), IpcError> {
    let _ = path;
    Err(to_ipc_error(CoreError::Unsupported(
        "revealing a file in the OS file manager is desktop-only".to_owned(),
    )))
}

/// Build the [`HotkeyVm`] for `accelerator`: `isDefault` vs the shipped default, `active`
/// = whether it is currently registered with the OS, and the soft `conflict` warning.
/// Pure over the app's global-shortcut state and the accelerator string.
#[cfg(desktop)]
fn hotkey_vm(app: &tauri::AppHandle, accelerator: String) -> HotkeyVm {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let is_default = accelerator == crate::hotkey::DEFAULT_HOTKEY;
    // `active` is honest: the parsed accelerator must both parse AND be registered.
    let active = crate::hotkey::parse(&accelerator)
        .map(|shortcut| app.global_shortcut().is_registered(shortcut))
        .unwrap_or(false);
    let conflict = crate::hotkey::known_conflict(&accelerator);
    HotkeyVm {
        accelerator,
        is_default,
        active,
        conflict,
    }
}

/// Read the OS-global summon hotkey binding (Story 9.4, FR-50). Returns the persisted
/// accelerator (absent ⇒ the default `⌃⌥Space`), whether it equals the default, whether
/// it is currently registered with the OS (`active`), and any soft conflict warning.
/// Failures funnel through [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn hotkey_get(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<HotkeyVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let accelerator = keeper_core::registry::get_global_hotkey(&data_dir).map_err(to_ipc_error)?;
    Ok(hotkey_vm(&app, accelerator))
}

/// Mobile stub for [`hotkey_get`] (Story 12.2): there is no OS-global hotkey on
/// iOS — an honest `Unsupported` (`retriable: false`) through `to_ipc_error`. The
/// `globalHotkey` capability is reported `false`, so Epic 13 hides the section.
#[cfg(not(desktop))]
#[tauri::command]
pub fn hotkey_get() -> Result<HotkeyVm, IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "the OS-global summon hotkey is desktop-only".to_owned(),
    )))
}

/// Reassign the OS-global summon hotkey (Story 9.4, FR-50). Validates the accelerator,
/// computes the soft `known_conflict` warning, then unregisters the old binding and
/// registers the new one with the OS; on success persists it and returns the new VM. A
/// malformed accelerator is rejected before touching registration; if the OS *refuses*
/// the new registration — or the OS accepts it but persisting the value fails — the old
/// binding is restored (re-registered) and nothing is persisted, and the command returns
/// `Err`. Logs carry accelerator strings only.
#[cfg(desktop)]
#[tauri::command]
pub fn hotkey_set(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> Result<HotkeyVm, IpcError> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    // Under Wayland a grab would register and never fire: refuse with why.
    crate::hotkey::refuse_in_this_session()?;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;

    // Validate before touching registration (malformed → reject, matrix row 8).
    let Some(new_shortcut) = crate::hotkey::parse(&accelerator) else {
        return Err(to_ipc_error(CoreError::Internal(format!(
            "invalid accelerator: {accelerator}"
        ))));
    };

    let previous = keeper_core::registry::get_global_hotkey(&data_dir).map_err(to_ipc_error)?;
    let gs = app.global_shortcut();

    // Unregister the currently-bound accelerator (best-effort — it may already be gone
    // if startup registration failed). Only the single summon hotkey is ever bound.
    if let Some(prev_shortcut) = crate::hotkey::parse(&previous) {
        if gs.is_registered(prev_shortcut) {
            if let Err(error) = gs.unregister(prev_shortcut) {
                tracing::warn!(%error, accelerator = %previous, "hotkey: could not unregister old binding");
            }
        }
    }

    // Register the new accelerator with the shared toggle handler. A hard failure keeps
    // the OLD binding (re-register it) and returns Err — nothing is persisted.
    if let Err(error) = gs.on_shortcut(new_shortcut, crate::hotkey::on_shortcut_event) {
        tracing::warn!(%error, accelerator, "hotkey: OS refused to register new binding; restoring previous");
        // Restore the previous binding so the user is not left with no hotkey. If the
        // restore ALSO fails (e.g. the previous accelerator was never registered), log
        // it — the user is then left with no active hotkey, which `hotkey_get().active`
        // will report as `false` so the Settings section shows the permission
        // explanation rather than failing silently.
        if let Some(prev_shortcut) = crate::hotkey::parse(&previous) {
            if let Err(restore_error) =
                gs.on_shortcut(prev_shortcut, crate::hotkey::on_shortcut_event)
            {
                tracing::warn!(%restore_error, accelerator = %previous, "hotkey: could not restore previous binding after a failed reassignment");
            }
        }
        return Err(to_ipc_error(CoreError::Internal(format!(
            "the system refused to register {accelerator}: {error}"
        ))));
    }

    // Only persist an accelerator the OS accepted (Block-If / never-persist-refused). If
    // the OS accepted the new binding but the persist fails (e.g. a disk error), roll the
    // registration back to `previous` so the live global shortcut and the stored value
    // never diverge — otherwise the new hotkey would be live this session while startup
    // and `hotkey_get` would report the old one, leaving `active=false` for a working key.
    if let Err(error) = keeper_core::registry::set_global_hotkey(&data_dir, &accelerator) {
        tracing::warn!(%error, accelerator, "hotkey: could not persist new binding; rolling back to previous");
        if gs.is_registered(new_shortcut) {
            if let Err(unreg_error) = gs.unregister(new_shortcut) {
                tracing::warn!(%unreg_error, accelerator, "hotkey: could not unregister new binding during rollback");
            }
        }
        if let Some(prev_shortcut) = crate::hotkey::parse(&previous) {
            if let Err(restore_error) =
                gs.on_shortcut(prev_shortcut, crate::hotkey::on_shortcut_event)
            {
                tracing::warn!(%restore_error, accelerator = %previous, "hotkey: could not restore previous binding after a failed persist");
            }
        }
        return Err(to_ipc_error(error));
    }
    Ok(hotkey_vm(&app, accelerator))
}

/// Mobile stub for [`hotkey_set`] (Story 12.2): there is no OS-global hotkey on
/// iOS — an honest `Unsupported` (`retriable: false`) through `to_ipc_error`.
/// Nothing is validated, registered, or persisted.
#[cfg(not(desktop))]
#[tauri::command]
pub fn hotkey_set(accelerator: String) -> Result<HotkeyVm, IpcError> {
    let _ = accelerator;
    Err(to_ipc_error(CoreError::Unsupported(
        "the OS-global summon hotkey is desktop-only".to_owned(),
    )))
}

/// Query the command palette (Story 9.1, epic 9 spine). Serves grouped, ranked,
/// bounded results from the in-memory Rust index over **every** room across all
/// accounts (chats + DM contacts) plus the static action registry — the frontend
/// only renders and dispatches by id, never filters or re-orders (AD-20).
///
/// `mode` picks the query mode: `default` filters chats + contacts (≥2 chars) plus
/// matching actions; `action` (the `>` prefix) returns only actions with open-chat
/// actions ranked first when `openChat` is set. On an empty/short/no-match query
/// the top registered actions are returned so the frontend can show them plus a `>`
/// hint. Never fails (an empty index simply yields the global actions); the < 100 ms
/// budget at 10k chats is met by the pure linear scan in `keeper_core::palette`.
#[tauri::command]
pub async fn palette_query(
    state: State<'_, AppState>,
    query: String,
    mode: PaletteMode,
    open_chat: bool,
) -> Result<PaletteResultsVm, IpcError> {
    // The recording capability gates the `open-recording` action out of the palette
    // (and thus the cheat sheet + native menu) when unavailable (Story 16.3); the
    // notes capability does the same for the whole Notes section (FR-122, AD-27).
    // The voice gate is `voice_availability`'s one answer, read as the tray reads it
    // (AD-179), so a listening toggle is never offered where nothing listens.
    // The transcription gate is the probe `capabilities` fills
    // `transcription` from, so "Transcribe a File…" exists only where the
    // speech engine runs.
    let recording = crate::macos_version::recording_supported();
    let notes = notes_available(&state);
    let voice = crate::voice_ipc::port_present();
    let transcription = crate::transcribe_ipc::transcription_supported();
    // The actions modules contribute whose condition holds now (story 124.1),
    // evaluated per query against the facts `capabilities` answers with.
    let extra = crate::shell_registry::present_actions(&capabilities_of(&state));
    let mut results = state
        .accounts
        .palette_query(
            &query,
            mode,
            open_chat,
            recording,
            notes,
            voice,
            transcription,
            &extra,
        )
        .await;
    // The registry writes chords the Mac's way; this build's spelling here.
    crate::desktop_facts::relabel_actions(&mut results.actions);
    Ok(results)
}

/// Return the category-grouped, toggle-collapsed registry projection (Story 9.3).
///
/// The data source for the ⌘? cheat sheet: a pure projection of the same
/// `palette_actions()` registry the palette consumes, grouped by category and with
/// each toggle pair collapsed to one row (`keeper_core::palette::registry_sections`).
/// The native macOS menu bar is built from this same projection in Rust, so the two
/// discovery surfaces provably never drift (UX-DR15). Pure and stateless — never
/// fails.
#[tauri::command]
pub fn cheat_sheet_sections(state: State<'_, AppState>) -> Result<Vec<MenuSectionVm>, IpcError> {
    // Gate the recording action out of the cheat sheet when the capability is off
    // (Story 16.3), keeping it in lockstep with the palette and native menu. The
    // notes gate rides the same mechanism (Story 36.2): six actions declared once
    // reach the palette, the ⌘? sheet, the native menu bar and the tray, so the
    // four cannot drift (UX-DR42). The voice gate is the tray's (Epic 68,
    // AD-218); the transcription gate is `capabilities`' own probe.
    // The contributed actions whose condition holds, per opening (124.1).
    let mut sections = keeper_core::palette::registry_sections(
        crate::macos_version::recording_supported(),
        notes_available(&state),
        crate::voice_ipc::port_present(),
        crate::transcribe_ipc::transcription_supported(),
        &crate::shell_registry::present_actions(&capabilities_of(&state)),
    );
    crate::desktop_facts::relabel_sections(&mut sections);
    Ok(sections)
}

/// Read the resolved Incognito state for `(accountId, roomId)` (Story 8.1). Delegates
/// to the core, which reads the three registry scopes and applies the `signals`
/// Chat > Account > Global resolver, returning an [`IncognitoVm`] the frontend renders
/// directly — precedence is never resolved on the frontend. Errors funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn incognito_get(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<IncognitoVm, IpcError> {
    state
        .accounts
        .incognito_get(&state.platform, &account_id, &room_id)
        .map_err(to_ipc_error)
}

/// Read the "message previews" toggle (Story 10.1). Returns the in-memory
/// [`NotifyConfig`](keeper_matrix::notify::NotifyConfig) value (seeded from the persisted
/// registry at startup; default on). Infallible — reads process state, never fails.
#[tauri::command]
pub fn notify_get_preview_enabled(state: State<'_, AppState>) -> Result<bool, IpcError> {
    Ok(state.accounts.notify_previews_get())
}

/// Set the "message previews" toggle (Story 10.1). Persists into the `settings` k/v
/// table under `notify.previews_enabled` and updates the in-memory config so every live
/// notify handler sees the change immediately. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn notify_set_preview_enabled(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), IpcError> {
    state
        .accounts
        .notify_previews_set(&state.platform, enabled)
        .map_err(to_ipc_error)
}

/// Read `push.gateway_url` (98.1, Q4) as Settings shows it: the stored
/// address, and Rust's sentence when what is stored is one keeper will not
/// register. Every target, so the command list is identical everywhere; only
/// the phones draw the field.
#[tauri::command]
pub fn push_gateway_get(
    state: State<'_, AppState>,
) -> Result<keeper_core::agents::push::PushGatewayVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let stored = keeper_core::registry::get_push_gateway_url(&data_dir).map_err(to_ipc_error)?;
    Ok(keeper_core::agents::push::PushGatewayVm::of(
        stored.as_deref(),
    ))
}

/// Set `push.gateway_url` (98.1, Q4): blank clears it (no push); anything
/// else is stored only as `Gateway::parse` normalises it, and a refusal is
/// returned as its sentence with nothing written. Returns what was stored.
#[tauri::command]
pub fn push_gateway_set(
    state: State<'_, AppState>,
    url: String,
) -> Result<keeper_core::agents::push::PushGatewayVm, IpcError> {
    let gateway = keeper_core::agents::push::Gateway::parse(&url).map_err(|why| IpcError {
        code: IpcErrorCode::Internal,
        message: why.to_string(),
        account_id: None,
        retriable: false,
    })?;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_push_gateway_url(&data_dir, gateway.as_ref())
        .map_err(to_ipc_error)?;
    // The pusher follows the setting at once: set where there is a gateway,
    // removed where there is none (98.1 #3).
    #[cfg(target_os = "ios")]
    crate::push_ios::register_soon();
    Ok(keeper_core::agents::push::PushGatewayVm::of(
        gateway
            .as_ref()
            .map(keeper_core::agents::push::Gateway::as_str),
    ))
}

/// The session room a tapped keeper notification opens, once (98.1,
/// UX-DR144): the webview asks on mount — for a tap that launched keeper —
/// and on `push://open`. Every target, so the command list is identical
/// everywhere; the iPhone (`push_ios`) and Android (`push_android`) push.
#[cfg(target_os = "ios")]
#[tauri::command]
pub fn push_open_take() -> Result<Option<keeper_core::agents::push::PushOpenVm>, IpcError> {
    Ok(crate::push_ios::take_open())
}

/// Android's twin: the room a tapped notification opens (98.4).
#[cfg(target_os = "android")]
#[tauri::command]
pub fn push_open_take() -> Result<Option<keeper_core::agents::push::PushOpenVm>, IpcError> {
    Ok(crate::push_android::take_open())
}

/// No push here, so nothing is ever waiting to be opened.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[tauri::command]
pub fn push_open_take() -> Result<Option<keeper_core::agents::push::PushOpenVm>, IpcError> {
    Ok(None)
}

/// Where push through UnifiedPush stands on this Android device, and what it
/// brings (98.4, Settings → Notifications): `None` on every other build,
/// where push is the iPhone's gateway field or absent. Every target, so the
/// command list is identical everywhere.
#[cfg(target_os = "android")]
#[tauri::command]
pub fn unifiedpush_status(
) -> Result<Option<keeper_core::agents::unifiedpush::UnifiedPushVm>, IpcError> {
    Ok(Some(crate::push_android::status()))
}

/// Not Android: no UnifiedPush.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub fn unifiedpush_status(
) -> Result<Option<keeper_core::agents::unifiedpush::UnifiedPushVm>, IpcError> {
    Ok(None)
}

/// The person confirmed the UnifiedPush distributor `package` in Settings →
/// Notifications (98.4, R98UP1-02): keeper keeps the choice on this device
/// and registers with it, and answers where push stands now. Only a
/// distributor keeper asked about is confirmed. `None` on every other build.
#[cfg(target_os = "android")]
#[tauri::command]
pub async fn unifiedpush_confirm(
    package: String,
) -> Result<Option<keeper_core::agents::unifiedpush::UnifiedPushVm>, IpcError> {
    crate::push_android::confirm(&package)
        .await
        .map(Some)
        .map_err(|message| IpcError {
            code: IpcErrorCode::Internal,
            message,
            account_id: None,
            retriable: false,
        })
}

/// Not Android: no UnifiedPush, nothing to confirm.
#[cfg(not(target_os = "android"))]
#[tauri::command]
pub async fn unifiedpush_confirm(
    package: String,
) -> Result<Option<keeper_core::agents::unifiedpush::UnifiedPushVm>, IpcError> {
    let _ = package;
    Ok(None)
}

/// Read the global Do-Not-Disturb switch (Story 10.2). Returns the in-memory
/// [`NotifyConfig`](keeper_matrix::notify::NotifyConfig) value (seeded from the persisted
/// registry at startup; default off). Infallible — reads process state, never fails.
#[tauri::command]
pub fn dnd_get_global(state: State<'_, AppState>) -> Result<bool, IpcError> {
    Ok(state.accounts.dnd_get())
}

/// Set the global Do-Not-Disturb switch (Story 10.2). Persists into the `settings` k/v
/// table under `notify.dnd_global` and updates the in-memory config so every live notify
/// handler sees the change immediately. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn dnd_set_global(state: State<'_, AppState>, enabled: bool) -> Result<(), IpcError> {
    state
        .accounts
        .dnd_set(&state.platform, enabled)
        .map_err(to_ipc_error)
}

/// Read whether a Network label is currently muted (Story 10.2). Reads the persisted
/// `muted_networks` table. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn network_mute_get(state: State<'_, AppState>, network_id: String) -> Result<bool, IpcError> {
    state
        .accounts
        .network_mute_get(&state.platform, &network_id)
        .map_err(to_ipc_error)
}

/// Set (or clear) the muted state for a Network label (Story 10.2). Persists into the
/// `muted_networks` table and updates the in-memory config so every live notify handler
/// and the inbox glyph see the change immediately. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn network_mute_set(
    state: State<'_, AppState>,
    network_id: String,
    muted: bool,
) -> Result<(), IpcError> {
    state
        .accounts
        .network_mute_set(&state.platform, &network_id, muted)
        .map_err(to_ipc_error)
}

/// Read the dock-badge mode (Story 10.3, FR-53). Returns the in-memory
/// [`BadgeConfig`](keeper_matrix::badge::BadgeConfig) value (seeded from the persisted
/// registry at startup; default `all`). Infallible — reads process state, never fails.
#[tauri::command]
pub fn dock_badge_mode_get(state: State<'_, AppState>) -> Result<DockBadgeMode, IpcError> {
    Ok(state.accounts.dock_badge_mode_get())
}

/// Set the dock-badge mode (Story 10.3, FR-53). Persists into the `settings` k/v table
/// under `notify.dock_badge_mode`, updates the in-memory config, and re-pokes the live
/// inbox merger so the badge is recomputed and reapplied immediately. Errors funnel
/// through [`to_ipc_error`].
#[tauri::command]
pub async fn dock_badge_mode_set(
    state: State<'_, AppState>,
    mode: DockBadgeMode,
) -> Result<(), IpcError> {
    state
        .accounts
        .dock_badge_mode_set(&state.platform, mode)
        .await
        .map_err(to_ipc_error)
}

/// Report the currently-visible Chat to the shared notify engine (Story 14.3, AD-18).
///
/// Both `Some` ⇒ set the active `(account_id, room_id)`; both `None` ⇒ clear it. A message
/// for exactly the active Chat is suppressed by `should_notify` (its content is already on
/// screen). Reported by the iOS shell from `roomsStore.selected` on the reduced tier only,
/// so desktop notification behavior is unchanged (desktop never invokes this). Ephemeral
/// process state, never persisted; infallible in practice.
#[tauri::command]
pub fn active_chat_set(
    state: State<'_, AppState>,
    account_id: Option<String>,
    room_id: Option<String>,
) -> Result<(), IpcError> {
    match (account_id, room_id) {
        (Some(account_id), Some(room_id)) => {
            state.accounts.set_active_room(&account_id, &room_id);
        }
        // Any incomplete pair (or both `None`) clears the active Chat — no partial state.
        _ => state.accounts.clear_active_room(),
    }
    Ok(())
}

/// Record the last phone-stack navigation level (Story 14.4). Reported by the iOS shell
/// on the reduced tier whenever a Chat is open (`detail_open` marks the level-2 Detail),
/// so a webview reload after a content-process jettison (tauri#14371) can land the user
/// exactly where they were. Nav *selection* only — never message/room data (AD-8).
/// Ephemeral process state, never persisted; infallible in practice.
#[tauri::command]
pub fn nav_state_set(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    detail_open: bool,
) -> Result<(), IpcError> {
    slot_set(
        &state.nav_state,
        NavState {
            account_id,
            room_id,
            detail_open,
        },
    );
    Ok(())
}

/// Clear the stored navigation level (Story 14.4) — the user returned to the Inbox, so
/// a later reload honestly starts at level 0. Idempotent; infallible in practice.
#[tauri::command]
pub fn nav_state_clear(state: State<'_, AppState>) -> Result<(), IpcError> {
    slot_take(&state.nav_state);
    Ok(())
}

/// Read the stored navigation level (Story 14.4), or `None` on a cold launch (a true
/// app kill restarts Rust fresh, so no stored nav ⇒ the Inbox). A read, not a take —
/// the shell keeps reporting over it, and a StrictMode effect re-run must never
/// consume the state out from under its sibling read. Infallible in practice.
#[tauri::command]
pub fn nav_state_get(state: State<'_, AppState>) -> Result<Option<NavState>, IpcError> {
    Ok(slot_get(&state.nav_state))
}

/// Read the OS notification-permission state (Story 14.3). Reaches the write-once
/// notification app handle and the plugin's `permission_state()`, mapping to the typed
/// [`NotificationPermission`] the iOS Settings surface reads. `Granted`/`Denied` mirror the
/// plugin; every other plugin state (prompt / prompt-with-rationale), an unset handle, or a
/// read error resolves to `Unknown` (the UI then hides the persistent "off" state rather
/// than guessing). Never re-prompts. Infallible — degrades to `Unknown` rather than erroring.
#[tauri::command]
pub fn notification_permission_state(
    _state: State<'_, AppState>,
) -> Result<NotificationPermission, IpcError> {
    use tauri::plugin::PermissionState;
    use tauri_plugin_notification::NotificationExt;

    let Some(app) = NOTIFY_APP.get() else {
        // Headless / pre-setup: no handle to read, so the state is unknown.
        return Ok(NotificationPermission::Unknown);
    };
    let permission = match app.notification().permission_state() {
        Ok(PermissionState::Granted) => NotificationPermission::Granted,
        Ok(PermissionState::Denied) => NotificationPermission::Denied,
        // Prompt / prompt-with-rationale / any future state: not a persistent "off".
        Ok(_) => NotificationPermission::Unknown,
        Err(error) => {
            tracing::warn!(%error, "notify: could not read permission state; treating as unknown");
            NotificationPermission::Unknown
        }
    };
    Ok(permission)
}

/// Open this app's page in the iOS system Settings (Story 14.3). Delegates to the Rust
/// opener (`Platform::open_url("app-settings:")`) so the deep link bypasses the opener JS
/// default scope (which only permits `mailto`/`tel`/`http(s)`). Used by the
/// permission-denied "Open Settings" affordance; never re-prompts. On desktop the opener
/// handles the URL through the OS as usual. Failures funnel through [`to_ipc_error`] but
/// the caller treats this best-effort (swallows rejection).
#[tauri::command]
pub fn ios_open_app_settings(state: State<'_, AppState>) -> Result<(), IpcError> {
    const IOS_APP_SETTINGS_URL: &str = "app-settings:";
    state
        .platform
        .open_url(IOS_APP_SETTINGS_URL)
        .map_err(to_ipc_error)
}

/// Read whether the one-time iOS no-background-sync disclosure has been shown
/// (Story 14.2, FR-61). Absent ⇒ `false` (not yet shown). The latch is device-global
/// and lives in the `settings` k/v table under `ui.ios_sync_disclosure_shown`.
/// Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn ios_sync_disclosure_shown_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_ios_sync_disclosure_shown(&data_dir).map_err(to_ipc_error)
}

/// Latch the one-time iOS no-background-sync disclosure as shown (Story 14.2, FR-61).
/// Writes `"1"` into the `settings` k/v table — one-way; once acknowledged the card
/// never re-appears, including across relaunch. Failures funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn ios_sync_disclosure_shown_set(state: State<'_, AppState>) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_ios_sync_disclosure_shown(&data_dir).map_err(to_ipc_error)
}

/// Read whether the person asked keeper not to open first-run setup at startup
/// (spec *Skipping setup can stick*). Absent ⇒ `false` (setup is still offered).
/// Device-global; lives in the `settings` k/v table under
/// `ui.first_run_setup_skipped`. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn first_run_setup_skipped_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_first_run_setup_skipped(&data_dir).map_err(to_ipc_error)
}

/// Whether first-run setup has nothing left to do on this device, so that
/// neither a start nor a link opens it (Keeperbook, story 4.2): the person said
/// so ([`first_run_setup_skipped_get`]), is signed in to an organisation
/// account, or has paired the device. A Matrix account is not asked for: without
/// one keeper still holds the person's drives. On every target, from what the
/// device itself holds, without the network.
#[tauri::command]
pub async fn first_run_setup_done(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let platform = std::sync::Arc::clone(&state.platform);
    let data_dir = platform.data_dir().map_err(to_ipc_error)?;
    if keeper_core::registry::get_first_run_setup_skipped(&data_dir).map_err(to_ipc_error)? {
        return Ok(true);
    }
    // Off this thread: the keychain may block, and on Android it answers on the
    // activity's thread.
    Ok(tauri::async_runtime::spawn_blocking(move || {
        // The page may ask before the start has read the account and the
        // settings: whoever comes first reads them, the other waits.
        crate::install_settings_layers(platform.as_ref());
        crate::account_ipc::signed_in() || keeper_hq_client::paired_here(platform.as_ref())
    })
    .await
    .unwrap_or(false))
}

/// Record the answer given in the first-run wizard's skip-confirm (spec *Skipping
/// setup can stick*). Two-way, unlike the iOS disclosure latch above: the same
/// checkbox is how setup comes back at startup, so `false` has to be writable.
/// Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn first_run_setup_skipped_set(
    state: State<'_, AppState>,
    skipped: bool,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_first_run_setup_skipped(&data_dir, skipped).map_err(to_ipc_error)
}

/// Read whether launch-at-login is enabled (Story 10.3, FR-53, AD-25). The autostart
/// plugin is the single source of truth (its LaunchAgent state), so this reads
/// `autolaunch().is_enabled()` rather than a shadow setting. Default off on a fresh
/// install. Errors funnel through [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn launch_at_login_get(app: tauri::AppHandle) -> Result<bool, IpcError> {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().map_err(|e| {
        to_ipc_error(CoreError::Internal(format!(
            "could not read autostart: {e}"
        )))
    })
}

/// Mobile stub for [`launch_at_login_get`] (Story 12.2): iOS has no LaunchAgent /
/// autostart concept — an honest `Unsupported` (`retriable: false`). The
/// `launchAtLogin` capability is reported `false`, so Epic 13 hides the toggle.
#[cfg(not(desktop))]
#[tauri::command]
pub fn launch_at_login_get() -> Result<bool, IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "launch-at-login is desktop-only".to_owned(),
    )))
}

/// Set launch-at-login (Story 10.3, FR-53, AD-25). Enables/disables the LaunchAgent
/// through the autostart plugin (authoritative — no shadow source of truth). Off by
/// default; only ever toggled by an explicit user action. Refused on a Nix install,
/// where the NixOS module's `programs.keeper.autostart` starts keeper through its
/// wrapper instead. Errors funnel through [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn launch_at_login_set(app: tauri::AppHandle, enabled: bool) -> Result<(), IpcError> {
    use tauri_plugin_autostart::ManagerExt;
    if let Some(refusal) = crate::desktop_facts::launch_at_login_refusal() {
        return Err(to_ipc_error(CoreError::Unsupported(refusal.to_owned())));
    }
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(|e| to_ipc_error(CoreError::Internal(format!("could not set autostart: {e}"))))
}

/// Mobile stub for [`launch_at_login_set`] (Story 12.2): iOS has no LaunchAgent /
/// autostart concept — an honest `Unsupported` (`retriable: false`); nothing is
/// toggled or persisted.
#[cfg(not(desktop))]
#[tauri::command]
pub fn launch_at_login_set(enabled: bool) -> Result<(), IpcError> {
    let _ = enabled;
    Err(to_ipc_error(CoreError::Unsupported(
        "launch-at-login is desktop-only".to_owned(),
    )))
}

/// Read the debug-mode toggle (Story 22.5, FR-79) — the LIVE gate, which `init`
/// seeded from the persisted setting and `debug_mode_set` keeps in sync, so the
/// UI always shows what logging is actually doing right now.
#[tauri::command]
pub fn debug_mode_get() -> Result<bool, IpcError> {
    Ok(crate::debug_log::enabled())
}

/// Set the debug-mode toggle (Story 22.5, FR-79): persist `debug.mode` first
/// (durable-before-applied, the settings pattern), then flip the live gate —
/// applies immediately to both the app log and any in-flight session's
/// `events.log`, no restart. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn debug_mode_set(state: State<'_, AppState>, enabled: bool) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_debug_mode(&data_dir, enabled).map_err(to_ipc_error)?;
    crate::debug_log::set_enabled(enabled);
    Ok(())
}

/// Whether a background install is something this build may do behind the
/// person's back.
///
/// macOS only, and not as a placeholder: installing there replaces the `.app`
/// bundle and leaves the running process alone, so the new build simply becomes
/// what the next launch runs. Windows' updater hands off to an installer that
/// requires the app to exit — acceptable after somebody clicked *Download and
/// install*, never acceptable unasked — and Linux has no bundle keeper ships.
/// Both keep the two-click manual control; neither gets a background one until
/// its install is known to be non-disruptive.
const BACKGROUND_UPDATE_SUPPORTED: bool = cfg!(target_os = "macos");

/// Read the background-update plan: whether keeper may install its own updates
/// on a cadence here, whether it is switched on, plus the cadence itself.
///
/// The cadence is [`keeper_core::update`]'s, never the webview's, and `enabled`
/// is the **effective** answer — read back through the layer engine, so a
/// `update.auto` pinned by a `keeper.toml` shows up as a switch that will not
/// move rather than as a promise that never takes. Errors funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn auto_update_get(state: State<'_, AppState>) -> Result<AutoUpdateVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let enabled = keeper_core::registry::get_auto_update(&data_dir).map_err(to_ipc_error)?;
    Ok(keeper_core::update::plan(
        enabled,
        BACKGROUND_UPDATE_SUPPORTED,
    ))
}

/// Set the background-update toggle, and answer with the effective plan.
///
/// Persist, then re-read: the returned `enabled` is what the next launch (and
/// the background loop, which re-reads this before every cycle) will actually
/// do, which is the only value the switch may render. Errors funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn auto_update_set(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<AutoUpdateVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_auto_update(&data_dir, enabled).map_err(to_ipc_error)?;
    let effective = keeper_core::registry::get_auto_update(&data_dir).map_err(to_ipc_error)?;
    Ok(keeper_core::update::plan(
        effective,
        BACKGROUND_UPDATE_SUPPORTED,
    ))
}

/// Whether this device's log goes to the config repository daily
/// (`diagnostics.log_upload`), as a layer file leaves it in force.
#[tauri::command]
pub fn log_upload_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_log_upload(&data_dir).map_err(to_ipc_error)
}

/// Set the daily log upload, and answer with the effective value: persist,
/// then re-read, so a `keeper.toml` pin makes the switch visibly refuse to
/// move instead of promising an upload that will not happen.
#[tauri::command]
pub fn log_upload_set(state: State<'_, AppState>, enabled: bool) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_log_upload(&data_dir, enabled).map_err(to_ipc_error)?;
    keeper_core::registry::get_log_upload(&data_dir).map_err(to_ipc_error)
}

/// Whether keeper may restart itself into a build that is installed and waiting
/// (Story: background updates restart themselves).
///
/// The webview asks on a cadence and supplies the one fact only it can measure —
/// how long since somebody last interacted with keeper. This side supplies the
/// two it owns: whether a recording is live (read from the live session slot,
/// never from a frontend mirror, because this is the refusal that must not be
/// spoofable by a stale store) and the local wall-clock minute. The judgement
/// itself is [`keeper_core::update::decide_restart`]'s.
///
/// Read-only: it restarts nothing. The caller relaunches, because the caller is
/// what holds the webview that would be discarded.
#[cfg(desktop)]
#[tauri::command]
pub async fn auto_update_restart_check(
    state: State<'_, AppState>,
    installed_for_ms: i64,
    idle_ms: i64,
) -> Result<keeper_core::vm::AutoUpdateRestartVm, IpcError> {
    use chrono::Timelike as _;

    let recording_live = recording_snapshot_off_runtime(&state)
        .await?
        .state
        .is_live();
    let now = chrono::Local::now();
    let minute_of_day = i64::from(now.hour() * 60 + now.minute());
    let facts = keeper_core::update::RestartFacts {
        installed_for_ms,
        idle_ms,
        minute_of_day,
        recording_live,
    };
    Ok(keeper_core::update::decide_restart(facts).into())
}

/// Mobile stub for [`auto_update_restart_check`]: there is no in-app updater on
/// the phone tier, so there is never an installed build waiting for a restart —
/// an honest `Unsupported` rather than a verdict about a thing that cannot
/// happen. The `inAppUpdater` capability is `false`, so nothing calls it.
#[cfg(not(desktop))]
#[tauri::command]
pub fn auto_update_restart_check(
    installed_for_ms: i64,
    idle_ms: i64,
) -> Result<keeper_core::vm::AutoUpdateRestartVm, IpcError> {
    let _ = (installed_for_ms, idle_ms);
    Err(to_ipc_error(CoreError::Unsupported(
        "the in-app updater is desktop-only".to_owned(),
    )))
}

/// *Check for updates* on a build without an in-app updater (story 102.9 #2,
/// R464): one read of GitHub's latest release, compared with the version this
/// build was made as (`tauri.conf.json`, the same `getVersion()` About shows),
/// answered with Rust's sentence — newer and how to install it from the Mac,
/// up to date, or why keeper could not tell. Never downloads or installs; a
/// failure is a sentence and a WARN line, never an IPC error.
#[cfg(not(desktop))]
#[tauri::command]
pub async fn release_check(
    app: tauri::AppHandle,
) -> Result<keeper_core::release_check::ReleaseCheckVm, IpcError> {
    let installed = app.package_info().version.to_string();
    let Some(device) = this_device() else {
        return Err(to_ipc_error(CoreError::Unsupported(
            "the release check is for builds without an in-app updater".to_owned(),
        )));
    };
    let http = match crate::account_ipc::http() {
        Ok(http) => http,
        Err(error) => {
            tracing::warn!(%error, "release check: keeper's HTTP client is unavailable");
            return Ok(keeper_core::release_check::ReleaseCheckVm {
                outcome: keeper_core::release_check::ReleaseCheckOutcome::Failed,
                installed,
                latest: None,
                sentence: "keeper could not check GitHub for a newer version (its network client did not start). Try again later.".to_owned(),
            });
        }
    };
    Ok(keeper_core::release_check::check(http, &installed, device).await)
}

/// [`release_check`] on a desktop. Where the signed in-app updater runs it
/// checks and installs, so this refuses; a build without it (every Linux copy:
/// the Nix store is read-only and the tarball release carries no updater
/// artifacts) reads the latest release and says how that copy takes it.
/// Downloads and installs nothing.
#[cfg(desktop)]
#[tauri::command]
pub async fn release_check(
    app: tauri::AppHandle,
) -> Result<keeper_core::release_check::ReleaseCheckVm, IpcError> {
    let Some(how) = crate::desktop_facts::update_how() else {
        return Err(to_ipc_error(CoreError::Unsupported(
            "a desktop checks for updates with its in-app updater".to_owned(),
        )));
    };
    let installed = app.package_info().version.to_string();
    let http = match crate::account_ipc::http() {
        Ok(http) => http,
        Err(error) => {
            tracing::warn!(%error, "release check: keeper's HTTP client is unavailable");
            return Ok(keeper_core::release_check::ReleaseCheckVm {
                outcome: keeper_core::release_check::ReleaseCheckOutcome::Failed,
                installed,
                latest: None,
                sentence: "keeper could not check GitHub for a newer version (its network client did not start). Try again later.".to_owned(),
            });
        }
    };
    Ok(keeper_core::release_check::check_with(http, &installed, how).await)
}

/// The tail of the app log, for the in-app diagnostics surface.
///
/// Reads a file the app already writes rather than starting a second stream:
/// warnings and errors are always recorded there (`debug_log`), and everything
/// else joins them while debug mode is on. Returns oldest line first so a
/// viewer can append without reversing.
///
/// No path argument, deliberately: this reads keeper's own log or nothing. A
/// command that took a path would be a file-read primitive handed to the
/// webview, which is a different and much larger thing to be responsible for.
#[tauri::command]
pub fn debug_log_tail(lines: Option<u32>) -> Result<Vec<String>, IpcError> {
    const DEFAULT_LINES: u32 = 200;
    const MAX_LINES: u32 = 2_000;
    let lines = lines.unwrap_or(DEFAULT_LINES).min(MAX_LINES) as usize;
    Ok(crate::debug_log::tail(lines))
}

/// Where that log lives, so the surface can offer "reveal in Finder" and a bug
/// report can name the file.
#[tauri::command]
pub fn debug_log_path() -> Result<String, IpcError> {
    Ok(crate::debug_log::app_log_path().display().to_string())
}

/// Record one stage of an app-driven title-bar drag in the app log (Story 34.3).
///
/// The overlay title bar's drag band cannot report its own failures. Tauri's
/// `data-tauri-drag-region` shim invokes `plugin:window|start_dragging` and
/// drops the returned promise, so a refusal — an ACL denial, or AppKit declining
/// `performWindowDragWithEvent:` because the originating mouse-down is no longer
/// the current event by the time the IPC hop lands — is completely silent: the
/// window simply does not move. The frontend therefore issues that call itself
/// and reports each stage here, where it lands in a file a bug report can carry.
///
/// `WARN`, not `INFO`, deliberately: the file leg of the app log admits
/// `WARN`/`ERROR` regardless of the debug-mode toggle ([`crate::debug_log`]), and
/// that toggle is off by default — an `INFO` line would exist only on a stderr
/// nobody reads once the app is launched from Finder, which is the wrong place
/// for the one thing we need to read back off a user's machine.
///
/// The log text is authored here rather than passed in, so the webview cannot
/// write arbitrary lines into the app log; only `detail` (a refusal message)
/// crosses, capped to one line's worth. Drop this command, and the frontend call
/// that feeds it, once the drag defect is closed.
#[tauri::command]
pub fn titlebar_drag_report(stage: String, detail: Option<String>) {
    // As much of a refusal message as is worth keeping on one log line.
    const MAX_DETAIL_CHARS: usize = 200;
    let detail: String = detail
        .unwrap_or_default()
        .chars()
        .take(MAX_DETAIL_CHARS)
        .collect();
    match stage.as_str() {
        "issued" => tracing::warn!(
            "titlebar drag: start_dragging issued from the drag band (story 34.3 probe)"
        ),
        "accepted" => tracing::warn!(
            "titlebar drag: start_dragging accepted by the window layer (story 34.3 probe)"
        ),
        "refused" => {
            tracing::warn!(%detail, "titlebar drag: start_dragging REFUSED (story 34.3 probe)")
        }
        other => tracing::warn!(
            stage = %other,
            %detail,
            "titlebar drag: unrecognised stage reported by the webview"
        ),
    }
}

/// Record an error the webview could not handle in the app log.
///
/// Without it a render error in the React tree is invisible on a user's
/// machine: React unmounts the root, the window goes blank, and a release
/// build has no inspector to read the console from. That is exactly how the
/// owner's "unfold Properties and keeper hangs on an empty window" report
/// (epic 88, field reports 2 and 3) stayed undiagnosed for two builds: the
/// process was idle, the page was simply gone. The frontend's crash screen and
/// its global `error`/`unhandledrejection` listeners report here.
///
/// `ERROR` for the same reason [`titlebar_drag_report`] uses `WARN`: the file
/// leg of the app log keeps it whatever the debug-mode toggle says — `WARN`
/// for a hooked `console.warn`. The line's wording is authored here; only the
/// capped texts cross from the webview. Under diagnostics consent the report
/// also leaves for PostHog as `keeper_frontend_error` with a `$exception`
/// carrying the redacted message (102.1 #3, R461); the line's own target
/// (`keeper::frontend`) is one the export layer skips, so it leaves once.
#[tauri::command]
pub fn frontend_error_report(
    telemetry: State<'_, Arc<keeper_telemetry::Telemetry>>,
    source: String,
    message: String,
    stack: Option<String>,
    component_stack: Option<String>,
) {
    const MAX_MESSAGE_CHARS: usize = 500;
    const MAX_STACK_CHARS: usize = 4_000;
    let cap = |text: &str, max: usize| -> String { text.chars().take(max).collect() };
    // PostHog gets the message as it arrived: core bounds it without leaving
    // a cut token, redacts it, and only then caps it (R495 04). The cap below
    // is `keeper.log`'s alone.
    telemetry.capture_frontend_error(&source, &message, source == "console.warn");
    let source = cap(&source, 40);
    let message = cap(&message, MAX_MESSAGE_CHARS);
    let stack = cap(&stack.unwrap_or_default(), MAX_STACK_CHARS);
    let component_stack = cap(&component_stack.unwrap_or_default(), MAX_STACK_CHARS);
    let warning = source == "console.warn";
    if warning {
        tracing::warn!(
            target: keeper_telemetry::FRONTEND_TARGET,
            %source,
            %message,
            %stack,
            "frontend warning: the webview reported a warning"
        );
    } else {
        tracing::error!(
            target: keeper_telemetry::FRONTEND_TARGET,
            %source,
            %message,
            %stack,
            %component_stack,
            "frontend error: the webview reported an error it could not handle"
        );
    }
}

/// Read the menu-bar (tray) presence toggle (Story 10.3, FR-53). Reads the persisted
/// `system.menu_bar_presence` setting (default off). Errors funnel through
/// [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn menu_bar_presence_get(state: State<'_, AppState>) -> Result<bool, IpcError> {
    state
        .accounts
        .menu_bar_presence_get(&state.platform)
        .map_err(to_ipc_error)
}

/// Mobile stub for [`menu_bar_presence_get`] (Story 12.2): there is no menu-bar /
/// tray icon on iOS, so presence is honestly `false` regardless of any persisted
/// desktop-written value — the `trayIcon` capability is the single source of truth
/// for surface presence (Epic 13), never this setting.
#[cfg(not(desktop))]
#[tauri::command]
pub fn menu_bar_presence_get() -> Result<bool, IpcError> {
    Ok(false)
}

/// Set the menu-bar (tray) presence toggle (Story 10.3, FR-53). Persists into the
/// `settings` k/v table under `system.menu_bar_presence`, then creates or destroys the
/// tray icon live through the app handle. Off by default; only ever toggled by an
/// explicit user action. Errors funnel through [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn menu_bar_presence_set(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), IpcError> {
    // Persist first (durable-before-applied), then reflect the tray live.
    state
        .accounts
        .menu_bar_presence_set(&state.platform, enabled)
        .map_err(to_ipc_error)?;
    crate::tray::set_tray_presence(&app, enabled);
    Ok(())
}

/// Mobile stub for [`menu_bar_presence_set`] (Story 12.2): there is no menu-bar /
/// tray icon on iOS — an honest `Unsupported` (`retriable: false`); nothing is
/// persisted (the desktop-only flag must not silently change from a phone). The
/// `trayIcon` capability is reported `false`, so Epic 13 hides the toggle.
#[cfg(not(desktop))]
#[tauri::command]
pub fn menu_bar_presence_set(enabled: bool) -> Result<(), IpcError> {
    let _ = enabled;
    Err(to_ipc_error(CoreError::Unsupported(
        "the menu-bar (tray) presence is desktop-only".to_owned(),
    )))
}

/// Read the per-Chat notification mode for `(accountId, roomId)` (Story 10.2). Resolves
/// the account's live `Client` and reads the synced Matrix push-rule mode. A room-not-
/// found / inactive account funnels through [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn chat_notify_mode_get(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<ChatNotifyMode, IpcError> {
    state
        .accounts
        .chat_notify_mode_get(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Set the per-Chat notification mode for `(accountId, roomId)` (Story 10.2). Writes a
/// synced Matrix push rule so the mode survives restart and syncs across devices; the
/// notify handler reads the verdict back per event. `All` clears any per-Chat rule (the
/// "unmute" target). A room-not-found / inactive account, or a push-rule dispatch
/// failure, funnels through [`to_ipc_error`].
#[tauri::command]
pub async fn chat_notify_mode_set(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    mode: ChatNotifyMode,
) -> Result<(), IpcError> {
    state
        .accounts
        .chat_notify_mode_set(&account_id, &room_id, mode)
        .await
        .map_err(to_ipc_error)
}

/// Read the global Incognito default (Story 8.1). Absent = off (Incognito off by
/// default). Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn incognito_get_global(state: State<'_, AppState>) -> Result<bool, IpcError> {
    state
        .accounts
        .incognito_get_global(&state.platform)
        .map_err(to_ipc_error)
}

/// Set the global Incognito default (Story 8.1). Persists into the `settings` k/v
/// table; off by default. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn incognito_set_global(state: State<'_, AppState>, enabled: bool) -> Result<(), IpcError> {
    state
        .accounts
        .incognito_set_global(&state.platform, enabled)
        .map_err(to_ipc_error)
}

/// Read the per-Account Incognito override (Story 8.1). Tri-state: `Some(bool)` = an
/// explicit override, `None` = inherit the global scope. Errors funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn incognito_get_account(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<Option<bool>, IpcError> {
    state
        .accounts
        .incognito_get_account(&state.platform, &account_id)
        .map_err(to_ipc_error)
}

/// Set (or clear) the per-Account Incognito override (Story 8.1). `value` is
/// tri-state: `Some(bool)` sets an explicit override, `None` clears it back to inherit
/// the global scope. Errors funnel through [`to_ipc_error`].
#[tauri::command]
pub fn incognito_set_account(
    state: State<'_, AppState>,
    account_id: String,
    value: Option<bool>,
) -> Result<(), IpcError> {
    state
        .accounts
        .incognito_set_account(&state.platform, &account_id, value)
        .map_err(to_ipc_error)
}

/// Set (or clear) the per-Chat Incognito override for `(accountId, roomId)` (Story
/// 8.1). `enabled` is tri-state: `Some(bool)` upserts an explicit override, `None`
/// clears it back to inherit the account/global scope. Errors funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn incognito_set_chat(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    enabled: Option<bool>,
) -> Result<(), IpcError> {
    state
        .accounts
        .incognito_set_chat(&state.platform, &account_id, &room_id, enabled)
        .map_err(to_ipc_error)
}

/// Report the live set of network destinations keeper contacts (Story 11.2,
/// NFR-11, UX-DR17; Story 23.7; Story 61.1, FR-371). Reads the accounts registry
/// from the same path
/// [`session_restore`] uses — `registry::list_accounts` — projects each row to its
/// `(homeserver_url, Provider)`, reads every folder-sync profile's remote via
/// [`sync_remote_urls`], reads every configured AI provider's base URL via
/// `providers::store::provider_base_urls`, and feeds all three plus the shared
/// [`EGRESS_UPDATE_ENDPOINT`] — on a build without an in-app updater the
/// [`EGRESS_RELEASE_CHECK_ENDPOINT`] its *Check for updates* reads instead
/// (102.9, R464), since it never contacts the updater's —
/// into the pure `compute_egress`. The result is rendered as UI under Settings →
/// About so keeper's egress claim is verifiable, never asserted: each homeserver
/// (deduped), `api.beeper.com` exactly when a Beeper account exists, each distinct
/// sync remote *host* (never the full remote URL — see `egress::remote_host`), each
/// distinct provider *host* (reduced by that same function), and
/// the update endpoint. A legacy row with no/unknown `provider` tag maps to
/// [`Provider::Password`] — Beeper detection still catches it by host. Every input
/// is read on every call, so adding or removing an account, a profile or a
/// provider changes
/// the disclosed set. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn egress_list(
    state: State<'_, AppState>,
    telemetry: State<'_, Arc<keeper_telemetry::Telemetry>>,
) -> Result<Vec<EgressEndpointVm>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let rows = keeper_core::registry::list_accounts(&data_dir).map_err(to_ipc_error)?;
    let accounts: Vec<(String, Provider)> = rows
        .into_iter()
        .map(|row| {
            // A row created after Story 2.5 carries a durable provider tag; a legacy
            // NULL / unrecognized tag falls back to Password. Beeper detection
            // inside `compute_egress` still surfaces `api.beeper.com` for a legacy
            // Beeper row, so the fallback never omits a real destination.
            let provider = row
                .provider
                .as_deref()
                .and_then(Provider::from_registry_str)
                .unwrap_or(Provider::Password);
            (row.homeserver_url, provider)
        })
        .collect();
    // Read from the same table Settings > Model providers writes, so a provider
    // added there is disclosed here on the next open with no cache in between. A row
    // whose `kind` this build cannot read contributes nothing: `provider_base_urls`
    // drops it, because keeper cannot say what it would contact.
    let provider_base_urls =
        keeper_core::providers::store::provider_base_urls(&data_dir).map_err(to_ipc_error)?;
    // The agents server (R-HQ-9): the setting as stored, read on every call,
    // and every server a request may still reach — an old one stays listed
    // until its last request has ended.
    let mut agents_servers = crate::hq_ipc::contacting();
    agents_servers
        .extend(keeper_core::registry::get_agents_server_url(&data_dir).map_err(to_ipc_error)?);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let loopback = crate::companion_ipc::loopback().await;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let loopback: Option<String> = None;
    let mut destinations = compute_egress(
        &accounts,
        &provider_base_urls,
        &agents_servers,
        &crate::hq_ipc::stores(),
        // The person's own companion server (CO/AD-2), while keeper speaks to it.
        loopback.as_deref(),
        // A build without the in-app updater reads the release tag only.
        if cfg!(desktop) && crate::desktop_facts::update_how().is_none() {
            EGRESS_UPDATE_ENDPOINT
        } else {
            EGRESS_RELEASE_CHECK_ENDPOINT
        },
    );
    if let Some(destination) = telemetry.egress() {
        destinations.push(destination);
    }
    // The account's destinations (Epic 82): the sign-in host, the host the
    // setup link was fetched from when this run knows it, the config
    // repository and, in `oauth` mode, the forge — none without an account.
    let (descriptor, source) = crate::account_ipc::egress_inputs();
    destinations.extend(keeper_core::egress::org_account_egress(
        descriptor.as_ref(),
        source.as_ref(),
    ));
    // The push gateway the person named (98.1 #8, R330): only the iPhone
    // registers a pusher to it, and only while the setting holds an address
    // keeper registers; keeper never contacts it, its homeserver does.
    #[cfg(target_os = "ios")]
    destinations.extend(keeper_core::egress::push_egress(
        keeper_core::registry::get_push_gateway_url(&data_dir)
            .map_err(to_ipc_error)?
            .as_deref(),
    ));
    // Android's UnifiedPush server (98.4 #8): the endpoint the distributor
    // gave, by host — keeper asks it whether it is a Matrix gateway, and the
    // homeserver sends it event ids.
    #[cfg(target_os = "android")]
    destinations.extend(keeper_core::egress::unifiedpush_egress(
        keeper_core::agents::unifiedpush::kept_endpoint(&data_dir).as_ref(),
    ));
    Ok(destinations)
}
