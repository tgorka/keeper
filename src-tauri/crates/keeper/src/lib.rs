//! keeper Tauri shell (AD-6) — IPC/plugin/protocol glue only, no business logic.

// The deeply-nested matrix-sdk futures reachable through the async IPC commands
// (e.g. building a room `Timeline` inside `timeline_subscribe`) overflow rustc's
// default type-layout recursion depth; raise it as matrix-sdk recommends.
#![recursion_limit = "256"]

/// In daemon mode, the command `$command` with `$args` runs on keeperd's
/// agents server (story E05 S2, D-1): its answer, or its refusal.
macro_rules! relayed {
    ($command:literal, $args:expr) => {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if crate::hq_ipc::in_daemon_mode() {
            return crate::relay::call($command, $args)
                .await
                .map(crate::hq_ipc::Relayed::Pair);
        }
    };
}

/// In daemon mode, the stream `$stream` with `$args` is followed on
/// keeperd's agents server, its items sent on `$channel` (story E05 S2).
macro_rules! relayed_stream {
    ($stream:literal, $args:expr, $channel:ident) => {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if crate::hq_ipc::in_daemon_mode() {
            return crate::relay::subscribe($stream, $args, move |item| {
                $channel.send(crate::hq_ipc::Relayed::Pair(item)).is_ok()
            })
            .await;
        }
    };
}

// The organisation account and its config repository (Epic 82): the runtime
// that joins keeper-core's decisions to keeper-sync's git, and its commands.
// Every target — the phone signs in and reads its settings from the same
// repository — and registered in the shared handler list.
mod account_ipc;
// This device's drives as its `device.<slug>.toml` carries them, and back
// (Epic 85): the whole profile but its id and volume, plus its schedules.
mod account_restore;
// Story 121.2: this device's one move of its part of the config repository
// into the person's domain, and what a moved device does instead.
mod account_move;
// The device's half of the account's settings sync (Epic 84): its drives,
// providers and Matrix accounts as portable records, and where a pulled
// setting is written. Every target, like the account itself.
mod account_settings;
// The app's side of `keeper_agent`'s vault port (AD-367): the sessions
// board's writes into a notes vault, desktop-only.
mod agent_ports;
mod build_identity;
mod debug_log;
// How this desktop names and binds things, and the Linux session's answers
// (Lane L): every target, `None`/no-op off the desktop.
mod desktop_facts;
mod failure_notice;
#[cfg(desktop)]
#[cfg(target_os = "macos")]
mod pdf_export;
mod window_launch;
// The `keeper-file://` asset scheme (Story 45.7): it serves files out of a
// `keeper-files` drive's folder (119.4), on every target.
mod file_protocol;
// What stays of the file commands once git sync ended (121.4): the files arm
// of the viewers', sessions' and export's commands, and their helpers.
mod files_entry_ipc;
mod git_retirement;
#[cfg(desktop)]
mod hotkey;
// The agents server (Epic 106): every target, so the phone pairs too.
mod hq_blob_protocol;
// A read-only root's files (118.4): every target, as its drives are.
mod files_ipc;
mod files_readonly_ipc;
// The Sync pane's drives: each held domain's link, queue and drives.
mod files_sync_ipc;
// An open drive's writes from the Files pane: upload, rename, delete, a new
// folder, a file opened or shown from its folder. Every target.
mod files_organise_ipc;
// keeper's path readers over a keeper-files drive's folder (119.4).
mod files_drives;
// keeper-files on iPhone and Android (119.5): app-container folders and
// asked-for foreground rounds.
mod files_phone;
// A notes vault on a keeper-files drive (119.4).
mod notes_files;
// The jobs of the domains this device holds (122.4): every target.
mod hq_file_protocol;
mod hq_ipc;
mod ipc;
mod jobs_ipc;
// What a drive leaves out of the search (D-60): every target.
mod left_out_ipc;
mod lifecycle;
#[cfg(target_os = "macos")]
mod macos_open_probe;
mod macos_version;
mod media_protocol;
#[cfg(desktop)]
mod menu;
// The `keeper-note://` asset scheme (AD-59). Every target since Epic 66: a
// vault is a synced folder, and the phone has folder sync now (AD-198).
mod note_protocol;
// The notes surface. The module links everywhere; what needs a window, the
// tray or a file manager is `#[cfg(desktop)]` inside it, with `Unsupported`
// twins in `ipc` so the handler list is identical on every target. Whether
// the phone *renders* notes is `CapabilitiesVm.notes` — Story 66.4's.
mod notes_ipc;
mod notes_nodes;
mod notes_vault;
#[cfg(desktop)]
mod notes_window;
// The organisation's model set from the general domain (story 121.3): the
// fetch's composition, outside the scanned `transcribe*.rs`/`voice*.rs`.
mod org_models;
// The model providers notes search asks (Story 108.3a): every target.
mod providers_ipc;
#[cfg(desktop)]
mod quitting;
mod recorder;
// Audio on Linux: the microphone and the computer's sound through GStreamer.
#[cfg(target_os = "linux")]
mod recorder_linux;
// Audio recording as the river map asks for it: setup, start, pause, resume.
mod recording_audio;
// The `keeper-recording://` asset scheme (Story 42.4). Desktop-only for the same
// reason `note_protocol` is: it serves the recordings a desktop records into,
// embedded in notes a desktop syncs.
#[cfg(desktop)]
mod recording_protocol;
mod sessions_ipc;
mod sessions_root;
mod settings_publish_ipc;
// Share out (Story 66.3, AD-200): the phone's reveal. The containment half
// compiles everywhere and is tested on Linux; the `UIActivityViewController`
// half is `cfg(target_os = "ios")` inside, and a desktop answers `unsupported`
// with a sentence naming Finder.
mod share_ios;
// What the app's modules add to the interface (story 124.1): the runtime
// composed on every target, its `shell_registry` command, and the contributed
// actions the palette, the cheat sheet and the menu merge.
mod ids;
mod shell_registry;
mod telemetry_ipc;
// On-device transcription (Epic 87, AD-339): the engine's macOS port over
// the vendored FluidAudio fork, and the command surface over the port —
// ungated, like voice, so the command list is identical on every target.
mod media_block_ipc;
// Recording from a note (story 88.9): the note a `record = "new"` block
// started a session from, and its tags while it records. Every target, so
// the command list is identical everywhere.
mod note_recording_ipc;
mod transcribe_arrivals;
mod transcribe_ipc;
#[cfg(target_os = "macos")]
mod transcribe_macos;
#[cfg(desktop)]
mod tray;
// The voice port's platform implementations: iOS (Story 62.4, AD-165–AD-167),
// macOS (Story 63.4, AD-175) and Android (Epic 98, story 98.4, AD-414) — the
// only places the speech frameworks are reached, and the only voice code that
// is target-specific. Every other target answers `unsupported` through
// `voice_ipc`'s absent port, so the command list stays identical.
// Android (Epic 98, story 98.3, AD-414): what `MainActivity` reports about the
// device before the app starts, and the Keystore plugin behind the secret
// file. Android-only; the format is `keeper_core::secret_file`'s.
#[cfg(target_os = "android")]
mod android;
// Push on the iPhone (Epic 98, story 98.1, AD-412): the APNs token, the
// pusher, the notification delegate's actions and taps. iOS-only; every
// decision is `keeper_core::agents::push`.
#[cfg(target_os = "ios")]
mod push_ios;
// Push on Android (Epic 98, story 98.4, AD-414): the UnifiedPush
// distributor, the gateway on its server, the pusher, a push read and posted
// in keeper's own process, actions and taps. Android-only; every decision is
// `keeper_core::agents::{push, unifiedpush}`.
#[cfg(target_os = "android")]
mod push_android;
#[cfg(target_os = "android")]
mod voice_android;
#[cfg(target_os = "ios")]
mod voice_ios;
// The island (Story 65.5, AD-194): the Live Activity that shows the phone's
// ear on the lock screen and in the Dynamic Island. iOS-only, like the port
// it mirrors; the decision is `keeper_core::voice::island`.
#[cfg(target_os = "ios")]
mod voice_island;
// The lock-screen banner (Story 67.2, AD-207): the local notification every
// free-team build has; decision in keeper_core::voice::banner.
#[cfg(target_os = "macos")]
mod voice_macos;
#[cfg(target_os = "ios")]
mod voice_notify;
// The voice commands (Story 62.4): a call site over `keeper_core::voice`.
// Registered on every target — a phone lists them for real, a desktop
// answers `unsupported` — so the frontend never special-cases the call.
mod voice_ipc;
// The voice port's record (Story 65.3, AD-192): the in-memory ring every
// port event and turn transition feeds, and the command the phone reads
// it through. Every target, like the commands it records for.
mod voice_log;
// Reach (Story 63.5, AD-174/AD-179): the hotkey, tray and deep-link call
// sites that start a turn while keeper is not in front, and the voice
// hotkey's commands. Every target, because the deep link is every target's;
// the hotkey commands answer `unsupported` off desktop.
mod voice_reach;
// The turn models (D-36, AD-410): Silero VAD and Smart Turn from the
// account's `_models/`, run through ONNX Runtime where it is linked (Apple
// silicon Macs, the iPhone). Every target, so the voice settings say the
// same thing everywhere; elsewhere it answers "none here".
mod voice_turn_models;
// What both Apple ports do to the synthesiser beyond speaking: pause it,
// continue it, and hear each utterance finish (AD-411, story 97.3).
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod voice_synthesizer;
// The voice pill (Story 64.4, AD-185): the floating window that shows a
// turn hearing while keeper is behind another app. Desktop-only, and
// created only when the port is a real answer — see the module doc.
#[cfg(desktop)]
mod voice_window;
// The zero-egress source-scan audit over the `keeper-rec` sidecar's Swift
// sources (Story 20.4, FR-76) — test-only; it ships no code.
#[cfg(test)]
mod zero_egress;
// The account sign-in's browser leg (Epic 82, AD-311): where a sheet's
// outcome goes (every target, tested on Linux), and `ASWebAuthenticationSession`
// itself on iOS. macOS signs in in the default browser (the port's default).
mod web_auth;
#[cfg(target_os = "ios")]
mod web_auth_apple;
// The A2UI store's sync target (E04 story 1): beside the store, which only
// the holder of the data directory's lock opens (story 123.3; macOS and
// Linux).
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod a2ui_sync;
// keeper's local socket and the data directory's lock (story 123.3; Linux
// since E02.2).
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod wire;
// The one A2UI surfaces store of the data directory (A2UI/AD-12), opened once
// after the start by the wire's task, under the data directory's lock, on the
// backend the sync target picks (E04), and listed through the `a2ui` module
// by the registry composition (E03) and by every composition of the wire
// (E02). The desktop only.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod a2ui_store;
// What a drive follows outside keeper, and its runs (D-88): every target.
mod connections_ipc;
// How long a drive keeps old versions (D-97): every target.
mod old_versions_ipc;
// The webview's door to the Core API (KD/AD-2, E01 S2): `core_call`,
// `core_watch`, `core_cancel` and `core_describe` over the live runtime's
// local dispatcher, on every target.
mod core_ipc;
// A `keeper://` resource or view link the OS hands keeper (KD/AD-8, story
// D1.3): resolved through `link.resolve` as the person, then only navigated
// to; on every target, as the deep link is.
mod link_ipc;
// The logs of the person's devices, for keeper's app window alone (D-94).
mod log_ipc;
// A node of the river map in its own keeper window (journey E02 S4, RJ/AD-8):
// its label, its admission to the Core API and `journey_open_window`.
mod journey_window;
// The companion window's native opener (CO/AD-4): `companion_open`, answering
// only whether it opened, and what keeps the window (CO/AD-8), on macOS and
// Linux, where keeper's core hosts the companion.
mod companion_ipc;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod companion_window;
mod pinned_companion;
// The messenger beside the companion (D-53): its window, a room's threads, a
// group's people, a person's rooms and a session's links, on every target; the
// window's own command answers that there is none where there cannot be.
mod addresses_ipc;
// Which files of this device a window other than the main one may attach.
mod attach_files;
mod messages_window;
mod people_ipc;
mod rooms_ipc;
mod session_links_ipc;
mod source_ipc;
// D-53: who reads a drive, and the person's yes to write a room or a person there.
mod drive_readers_ipc;
mod threads_ipc;
// What the river map keeps for the person on this device: its flags, kept
// searches and seen notices (epic-journey-places, JP/AD-2).
mod journey_places;
// keeper's open windows and what this device uses, for the river map's Windows
// and Activity places (JP/AD-7): the desktop's, so a phone has neither command.
#[cfg(desktop)]
mod device_facts;
#[cfg(desktop)]
mod keeper_windows;
// The window itself: this program in a process of its own, which `main` asks
// about before anything of keeper's or Tauri's exists.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use keeper_companion_host::companion_process;
// Which window may invoke which of keeper's commands (journey E02 S4): one
// check in front of the one handler registration.
mod window_gate;
// The ports keeper-core's adapter reads through (story 123.8): beside the
// socket that serves it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod module_ports;
// The ports the shell lends keeper-daemon's composition (KD/AD-1): beside the
// socket its switch-on composition serves.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod daemon_shell;
// What an `open_window` frame does, whichever process took it (companion E04
// S4): keeper's window forward, at the link it carries.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod wire_open;
// Settings › Background service (story E03 S1): keeperd's systemd user
// unit, on every desktop, `unsupported` off Linux.
#[cfg(desktop)]
mod daemon_service;
// keeper's window adopts the pair end keeperd hands it (story E02 S3): the
// one audited `unsafe` function of that concern, first in `main`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod shell_fd;
// keeper's window as keeperd's client, and the launcher path before the app
// is built (story E02 S3).
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod launch;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod shell_mode;
// keeper's window reaching keeperd's agents server in daemon mode (story E05
// S2): the `window` module over the pair.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod relay;
// Settings › Local socket (story 123.4): on every desktop, `unsupported` off
// macOS and Linux.
#[cfg(desktop)]
mod wire_ipc;
// The texts a model proposed, decided by folder in the same section (D-85).
#[cfg(desktop)]
mod texts_ipc;
// The Graph view and node panels: on every desktop, `unsupported` off macOS.
#[cfg(desktop)]
mod graph_ipc;

#[cfg(desktop)]
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::Manager;
#[cfg(desktop)]
use tauri::WindowEvent;
#[cfg(desktop)]
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

/// Whether the quit-while-recording confirm was accepted (Story 18.2). Set by
/// the dialog callback right before it re-requests the exit, so the second
/// `ExitRequested` pass skips the confirm and runs the stop→finalize→kill-
/// timeout path. Never reset — the process is exiting once it is set.
#[cfg(desktop)]
static QUIT_CONFIRMED: AtomicBool = AtomicBool::new(false);

/// Whether a quit-while-recording confirm sheet is currently up (Story 18.2),
/// so repeated ⌘Q presses never stack a second sheet. Cleared by the dialog
/// callback (on cancel the next ⌘Q asks again).
#[cfg(desktop)]
static QUIT_CONFIRM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Refuse a git `lfs` filter invocation, if that is what this process was
/// started for (121.4).
///
/// Until 121.4 keeper served git-lfs's filter for its git drives and wrote
/// itself into each repository's `filter.lfs.*` config. Git sync has ended,
/// but those folders stay on disk, `.git` and its config included, and plain
/// `git` in one of them still starts this binary as the filter. Opening the
/// GUI there is what git records as a filter that succeeded and produced
/// nothing (DW-140); keeper set `filter.lfs.required=false`, so exiting
/// non-zero, silent on stdout, lets git pass the content through unfiltered.
///
/// Called first, before the Tauri builder exists. The parse demands `lfs` as
/// the very first argument (Finder passes none, older macOS passes `-psn_…`).
#[cfg(desktop)]
fn refuse_lfs_filter_invocation() {
    if std::env::args().nth(1).as_deref() == Some("lfs") {
        // stderr, never stdout: git reads stdout as content.
        eprintln!(
            "keeper: keeper no longer serves git-lfs (git sync ended); install git-lfs and run `git lfs install` in this repository"
        );
        std::process::exit(1);
    }
}

/// A phone is never invoked as a git filter: iOS spawns nothing.
#[cfg(not(desktop))]
fn refuse_lfs_filter_invocation() {}

/// The settings layers every launch reads through, once per process, before
/// the first setting it reads: the TOML stack (AD-98/AD-99,
/// `config::install_launch_layers`), the folder tier (AD-101's phase one: the
/// host label and which folder is main), and the account's two layers (Epic
/// 82, AD-309) from the clone already on disk — no network, nothing without
/// `account.toml`, the write-back observer (Epic 84, AD-325) first so no write
/// of a synced setting is missed.
///
/// `setup()` calls it; so does a launch that runs no setup — an action on a
/// notification starting keeper in the background (`hq_ipc::ensure`) — so the
/// agents server it starts is the one the effective `agents.server_url` names,
/// not a stored value a file shadows (R1066K-03). It activates no Matrix
/// account, starts no drive sync and opens no window.
pub(crate) fn install_settings_layers(platform: &dyn keeper_core::platform::Platform) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let host = keeper_core::config::read_host_label();
        // No `HOME`, no user-global layer — and therefore no main folder
        // either, since only `~/.keeper/` may name one.
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        keeper_core::config::install_launch_layers(home.as_deref(), &host);
        // The folder tier (a git folder's own `.keeper/` overlay) ended with
        // git sync (121.4); the main folder's `[settings]` are the stack's.
        account_ipc::watch_settings(platform.data_dir().ok());
        account_ipc::boot(platform);
    });
}

/// Application entry point. Registers the plugin set and the typed IPC command
/// surface, then runs the Tauri event loop.
///
/// Desktop-only surfaces (tray, global hotkey, autostart, updater, native menu,
/// close-to-hide, Reopen) are gated behind `#[cfg(desktop)]` (Story 12.2): the
/// iOS shell registers only notification, deep-link, dialog, opener, the
/// `keeper-media://` protocol, and the IPC `invoke_handler`. The sequential
/// `builder` rebinding below preserves the exact desktop registration order.
///
/// A git `lfs` filter invocation is refused before any of that: git may still
/// start this binary as a filter in a former git drive's folder (121.4).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    run_with(Mode::Launch);
}

/// How this process was started (story E02 S3, KD/AD-7).
pub enum Mode {
    /// From a launcher, the Dock or a link: the launcher path decides
    /// whether `keeperd` opens keeper's window or this app hosts keeper's
    /// core.
    Launch,
    /// By `keeperd`, with one end of a socket pair (`shell_fd::adopt`):
    /// keeper's window, `keeperd`'s client.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Shell(std::os::fd::OwnedFd),
}

/// What [`hosting`] decided before the app is built.
#[cfg(any(target_os = "macos", target_os = "linux"))]
enum Hosted {
    /// Build the app: embedded, or `keeperd`'s window.
    Build,
    /// Done: exit with this code.
    Exit(i32),
    /// `keeperd` refused to open keeper's window with `UNAVAILABLE`: show
    /// this sentence (OK only), then exit 1.
    Unavailable(&'static str),
    /// `keeperd` holds the data directory and does not answer.
    NotAnswering,
}

/// The launcher decided to embed: the app hosts keeper's core as `host`.
/// The lock the launcher decided under is the app's from here, never
/// dropped and asked for again (security review HIGH 2). `shell.lock`
/// comes only after `keeper.lock` (its re-check): now, when the launcher
/// held it or it proved unsupported; otherwise when the app's own path takes
/// `keeper.lock` (`run_with` on macOS, `wire::start`'s task on Linux). A
/// launch that found another app holding `keeper.lock` takes no
/// `shell.lock`: single-instance hands it to that app. `Err`: a window of
/// keeperd's still holds `shell.lock` (exit 3).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn embed_launch(
    data_dir: &std::path::Path,
    host: keeper_daemon::HostState,
    lock: launch::LaunchLock,
) -> Result<(), String> {
    shell_mode::embed(host);
    match lock {
        launch::LaunchLock::Held(lock) => {
            wire::hand_lock(lock);
            shell_mode::hold_shell_lock(data_dir)
        }
        launch::LaunchLock::Unsupported => shell_mode::hold_shell_lock(data_dir),
        launch::LaunchLock::NotHeld => Ok(()),
    }
}

/// Decide who hosts keeper's core, before anything opens the data
/// directory: `keeperd`'s window takes `shell.lock`; a launch runs the
/// launcher path (`launch::decide`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hosting(mode: Mode) -> Hosted {
    use keeper_core::platform::Platform as _;
    let Ok(data_dir) = ipc::DesktopPlatform.data_dir() else {
        // A window keeperd started never becomes the core's host.
        if matches!(mode, Mode::Shell(_)) {
            launch::say(|| tracing::error!("keeper's window cannot name its data directory"));
            return Hosted::Exit(1);
        }
        return Hosted::Build;
    };
    match mode {
        Mode::Shell(pair) => match shell_mode::enter(&data_dir, pair) {
            Ok(()) => Hosted::Build,
            Err(shell_mode::EnterError::Held(sentence)) => {
                launch::say(|| tracing::error!("keeper's window is open already: {sentence}"));
                Hosted::Exit(3)
            }
            Err(shell_mode::EnterError::Other(sentence)) => {
                launch::say(|| tracing::error!("keeper's window cannot open: {sentence}"));
                Hosted::Exit(1)
            }
        },
        Mode::Launch => match launch::decide(&data_dir) {
            launch::Launch::Embed(host, lock) => match embed_launch(&data_dir, host, lock) {
                Ok(()) => Hosted::Build,
                Err(sentence) => {
                    launch::say(|| tracing::error!("{sentence}"));
                    Hosted::Exit(3)
                }
            },
            launch::Launch::Exit(code) => Hosted::Exit(code),
            launch::Launch::Unavailable(sentence) => Hosted::Unavailable(sentence),
            launch::Launch::NotAnswering => Hosted::NotAnswering,
        },
    }
}

/// [`run`], for a process `main` started as `mode`.
pub fn run_with(mode: Mode) {
    refuse_lfs_filter_invocation();
    let context = tauri::generate_context!();
    // The data directory's lock, before anything opens the data (story 123.3,
    // A-2, SR-4): before `ipc::AppState::new` opens `archive.db` and the
    // settings, and before Tauri builds the config windows, whose webviews
    // start (and may call IPC) ahead of `setup`. Held for the whole run,
    // whether the local socket is on or off. Held elsewhere: run a keeper with
    // no window, no webview and no app state that only names the holder and
    // offers to try again.
    //
    // Linux asks for the lock later, in `setup` (`wire::start`), but its data
    // directory is made private here, before anything creates it under the
    // process's umask: the lock refuses one others may write (E02.2).
    // macOS too since story E02 S3 (security review MED 3): a fresh
    // install's directory exists, private, before the launcher asks for its
    // locks.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    wire::prepare_data_dir();
    // Daemon mode (story E02 S3): keeperd's window, or a launch keeperd
    // answers, never takes `keeper.lock`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    match hosting(mode) {
        Hosted::Build => {}
        Hosted::Exit(code) => std::process::exit(code),
        Hosted::Unavailable(sentence) => {
            launch::run_notice(context, sentence);
            return;
        }
        Hosted::NotAnswering => {
            launch::run_dialog(context, launch::NOT_ANSWERING);
            return;
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let Mode::Launch = mode;
    #[cfg(target_os = "macos")]
    if !shell_mode::is_shell() {
        // Already this process's when the launcher handed it on.
        if let Some(sentence) = wire::take_lock() {
            wire::run_refused(context, sentence);
            return;
        }
        // `shell.lock` after `keeper.lock` (security review HIGH 2).
        if let Ok(data_dir) = keeper_core::platform::Platform::data_dir(&ipc::DesktopPlatform) {
            if let Err(sentence) = shell_mode::hold_shell_lock(&data_dir) {
                launch::say(|| tracing::error!("{sentence}"));
                std::process::exit(3);
            }
        }
    }
    // The app's runtime, on every target that has a webview (story 124.1):
    // its start check over what each module adds to the interface
    // (FR-E124-2) runs before any window exists, so a mis-declared
    // contribution stops keeper here instead of drawing something wrong.
    if let Err(error) = shell_registry::start() {
        panic!("keeper's modules failed their start check: {error}");
    }
    // A `keeper://` link that launched keeper is a launch argument on Linux:
    // its raw string, before `url::Url` normalises it (story D1.3).
    #[cfg(target_os = "linux")]
    link_ipc::keep_raw(std::env::args_os().filter_map(|arg| arg.into_string().ok()));
    let builder = tauri::Builder::default();
    // One keeper per Linux session (Lane L). Linux has no Dock, and takes the
    // data directory's lock only in `setup` (`wire::start`'s task, E02.2), so
    // this plugin is what ends a second launch: launching keeper again from a
    // launcher or a Hyprland binding, or opening a `keeper://` link (which
    // Linux delivers as a new process's argument), reaches the running keeper
    // instead — the link through the deep-link plugin's `on_open_url`, the
    // launch by bringing the window forward. A second keeper the plugin did
    // not end (no usable session bus) finds the lock held: it runs with the
    // socket off and the A2UI store closed, and Settings names the holder.
    // Registered first, as the plugin
    // requires — and only where the session-bus address parses: the plugin
    // `unwrap()`s zbus's parse of it at setup, so an address zbus cannot read
    // (`DBUS_SESSION_BUS_ADDRESS=disabled:` in some containers) would panic
    // keeper's start. An address that parses but has no bus behind it is the
    // plugin's own no-op.
    // keeperd's window takes none: a second launch reaches keeperd, which
    // focuses it (story E02 S3).
    #[cfg(target_os = "linux")]
    let builder = match zbus::Address::session() {
        _ if shell_mode::is_shell() => builder,
        Ok(_) => builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // The raw link string first (`url::Url` normalises it), then
            // the deep-link plugin, which routes the parsed URL (story D1.3).
            link_ipc::keep_raw(argv.iter().cloned());
            if let Some(deep_link) = app.try_state::<tauri_plugin_deep_link::DeepLink<tauri::Wry>>()
            {
                deep_link.handle_cli_arguments(argv.iter());
            }
            if !pinned_companion::has_pinned_link(argv.iter().map(String::as_str)) {
                tray::show_main_window(app);
            }
        })),
        Err(error) => {
            tracing::warn!(%error, "desktop: no usable session-bus address; a second launch starts a second keeper");
            builder
        }
    };
    let builder = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_deep_link::init())
        // Native file-picker for the composer attach button (Story 3.7). Returns
        // OS file paths; Rust reads the file — no media bytes cross IPC.
        .plugin(tauri_plugin_dialog::init());
    // OS-level global summon/hide hotkey (Story 9.4, FR-50). The single accelerator
    // is registered in `setup()` via `hotkey::install`; its press handler toggles
    // the main window on focus.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_global_shortcut::Builder::new().build());
    // Native OS notifications from the sync loop (Story 10.1, FR-51). The
    // `Platform::notify` port posts through this plugin; the app handle is stored in
    // `setup()` and notification permission is requested best-effort there.
    let builder = builder.plugin(tauri_plugin_notification::init());
    // The Android Keystore's half of the secret store (story 98.3 #2): it must
    // be registered before any account restores and reads its session.
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android::keystore_plugin());
    // The Auth Tab a sign-in's authorization page opens in (story 98.3).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android::auth_tab_plugin());
    // Says when one of keeper's windows opened, closed or took the focus.
    #[cfg(desktop)]
    let builder = builder.plugin(keeper_windows::plugin());
    // This build's platform facts — the URL spelling, the tablet, the
    // disclosure — written into the webview before the bundle runs (story
    // 98.3), so the front never renders a frame without them.
    let builder = builder.plugin(ipc::platform_plugin());
    // Push through the person's UnifiedPush distributor (story 98.4).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(push_android::plugin());
    // The voice port's Kotlin half: capture, the on-device recogniser,
    // text-to-speech (story 98.4).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(voice_android::plugin());
    // Opt-in launch-at-login (Story 10.3, FR-53, AD-25). The autostart plugin owns
    // the LaunchAgent state authoritatively; it is off by default and only ever
    // toggled by an explicit user action via the `launch_at_login_set` command.
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        // Signed auto-updates (Story 11.2, NFR-12). The updater checks the
        // GitHub-releases `latest.json` endpoint (config in `tauri.conf.json`
        // `plugins.updater`) and verifies every downloaded artifact against the
        // committed minisign public key before installing; `tauri-plugin-process`
        // supplies `relaunch()` for the in-app update flow to restart into the new
        // build. The in-app "check for updates" control drives both from the webview.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init());
    let builder = builder
        .manage(ipc::AppState::new())
        // The exclusive decrypted-media transport (Story 3.6, AD-4): decrypted
        // bytes reach the webview only over this Range-capable `keeper-media://`
        // protocol, served from the SDK media cache — never as base64/JSON over
        // IPC. The handler runs the async SDK fetch off-thread.
        .register_asynchronous_uri_scheme_protocol("keeper-media", |ctx, request, responder| {
            media_protocol::handle(ctx.app_handle().clone(), &request, responder);
        });
    // Vault-local assets — pasted images, embedded attachments, linked files —
    // reach the webview only over this scheme and never as base64 over IPC (AD-58,
    // AD-59). A second handler rather than an overload of `keeper-media://`, which
    // resolves against the Matrix media cache: putting user-file path handling
    // inside the code path that serves decrypted message media would make one bug
    // there worse than two handlers.
    let builder = builder.register_asynchronous_uri_scheme_protocol(
        "keeper-note",
        |ctx, request, responder| {
            note_protocol::handle(ctx.app_handle().clone(), &request, responder);
        },
    );
    // Recording files — the video a recording note embeds — reach the webview
    // only over this scheme (Story 42.4). A third handler rather than a wider
    // `keeper-note://`, because that one's vault containment is what makes it
    // safe and a recording provably lives outside every vault; this one is
    // contained to the effective recordings destination instead.
    #[cfg(desktop)]
    let builder = builder.register_asynchronous_uri_scheme_protocol(
        recording_protocol::SCHEME,
        |ctx, request, responder| {
            recording_protocol::handle(ctx.app_handle().clone(), &request, responder);
        },
    );
    // Files inside a synced folder — the image, audio or video a panel opens
    // (Story 45.7), and the PDF a document viewer draws (Story 45.8) — reach
    // the webview only over this scheme. A fourth handler rather than a wider
    // `keeper-recording://`, whose root is the recordings destination and which
    // AD-74 forbids the Files surface from reaching, and rather than a wider
    // `keeper-note://`, whose root is the notes SUBFOLDER and therefore narrower
    // than the tree the Files pane browses. This one is contained to the sync
    // profile's own root, through the same `keeper_paths::resolve` the listing uses.
    let builder = builder.register_asynchronous_uri_scheme_protocol(
        file_protocol::SCHEME,
        |ctx, request, responder| {
            file_protocol::handle(ctx.app_handle().clone(), &request, responder);
        },
    );
    // An agents session's attachments (story 107.1) reach the webview only
    // over this scheme, from the session's database replica cache and
    // downloaded on the first open — a fifth handler, since neither the
    // Matrix media cache nor a folder on disk is where these bytes live.
    let builder = builder.register_asynchronous_uri_scheme_protocol(
        keeper_hq_client::attachments::SCHEME,
        |ctx, request, responder| {
            hq_blob_protocol::handle(ctx.app_handle().clone(), &request, responder);
        },
    );
    // A read-only root's files (story 118.4) reach the webview only over
    // this scheme, from the domain's files cache — a sixth handler, since
    // neither a sync profile's folder nor the replica's blob cache is where
    // these bytes live.
    let builder = builder.register_asynchronous_uri_scheme_protocol(
        keeper_files::readonly::FILE_SCHEME,
        |ctx, request, responder| {
            hq_file_protocol::handle(ctx.app_handle().clone(), &request, responder);
        },
    );
    // A debug build's seam (epic-daemon-pure-client S5, `shell_e2e.rs`): with
    // `KEEPER_TEST_WEBVIEW_SCRIPT=<file>`, the main window evaluates that file
    // each time a page of it finishes loading, so the end-to-end test drives
    // and reads the real page in either mode. A release build has no such seam
    // (as `KEEPER_TEST_DUMPABLE`).
    #[cfg(debug_assertions)]
    let builder = builder.on_page_load(|webview, payload| {
        if webview.label() != "main" || payload.event() != tauri::webview::PageLoadEvent::Finished {
            return;
        }
        let Some(path) = std::env::var_os("KEEPER_TEST_WEBVIEW_SCRIPT") else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(script) => {
                tracing::warn!(
                    "a debug build evaluates KEEPER_TEST_WEBVIEW_SCRIPT in the main window"
                );
                if let Err(error) = webview.eval(script) {
                    tracing::warn!(%error, "KEEPER_TEST_WEBVIEW_SCRIPT was not evaluated");
                }
            }
            Err(error) => tracing::warn!(%error, "KEEPER_TEST_WEBVIEW_SCRIPT could not be read"),
        }
    });
    let builder = builder
        .setup(|app| {
            telemetry_ipc::init(app);
            // The one account-layer transition (consent, then the default
            // agent; R488 × R496), before any layer is installed.
            account_ipc::watch_layers(app);
            // The files success edge: pins and release under each drive's
            // mode, inside keeper-files (119.1).
            #[cfg(desktop)]
            files_ipc::spawn_round_driver({
                let app = app.handle().clone();
                move || files_ipc::held_differ(&app)
            });
            // Write-back: a pinned folder is real files; what a person saves,
            // moves or deletes there reaches the drive (119.2).
            #[cfg(desktop)]
            files_ipc::spawn_write_back_driver();
            // The graph edits kept on this device: sent whenever a domain's
            // link is up.
            #[cfg(desktop)]
            graph_ipc::spawn_send_driver();
            // The Android voice port's plugin calls and its event channel
            // (98.4), before `voice_ipc::boot` hands the port its language.
            #[cfg(target_os = "android")]
            voice_android::set_up();
            // Boot-time settings layers, config import and logging init
            // (Stories 22.5/22.6, 46.6/46.7) — first among the setup steps, and
            // for a sharper reason than "it always was".
            //
            // **Everything a person edited by hand must be in force before
            // anything reads a setting**, and the very next call reads one:
            // `debug_log::init` seeds the on-disk logging gate from
            // `debug.mode`. A layer installed after it would apply to the NEXT
            // boot — which is precisely the boot nobody is trying to debug.
            // Hotkeys (below, ~:290), the tray's `system.menu_bar_presence`
            // (~:325) and the engine's `sync.git_path` (~:445) are the same
            // argument one step further out: every one of them is read inside
            // this `setup`, so every one of them is layered only because the
            // stack is installed here. Hence, in order:
            //
            //   1. `config::load_app_layers` + `config::install` — the TOML
            //      stack (AD-98/AD-99). `registry::get_setting` consults it
            //      ahead of the `settings` table, so installing it is what puts
            //      all ~40 typed getters on layered values at once, each still
            //      clamping its own value exactly as before.
            //   2. `install_folder_tier` — AD-101's phase one, not two: the
            //      folder tier resolves each profile's own `.keeper/*.toml` when
            //      the profile is READ, so it needs only the host label and
            //      which folder is main — both known here — and never `sync.db`.
            //      That is what dissolves the cycle AD-101 predicted.
            //   3. `import_config_file` — unchanged, and now the LOWEST layer.
            //      It still writes `config.json`'s keys into the settings rows,
            //      and a TOML layer setting the same key still wins at read
            //      time. Ordered after the install only so this reads in
            //      precedence order; it reads no setting itself.
            //   4. `debug_log::init` — seeds the gate from the layered view.
            //
            // Every outcome is logged AFTER init, so the subscriber exists to
            // carry it. The faults especially: a settings file that did not
            // load is invisible by construction, and this is the only record of
            // it until someone opens Settings.
            if let Ok(data_dir) = app.state::<ipc::AppState>().platform.data_dir() {
                // The file stack, the folder tier and the account's layers —
                // the same call a background launch for a notification action
                // makes before it starts the agents server (R1066K-03).
                install_settings_layers(app.state::<ipc::AppState>().platform.as_ref());
                let home = std::env::var_os("HOME");
                let imported = keeper_core::registry::import_config_file(&data_dir);
                debug_log::init(&data_dir);
                // The account's consent through the layers just installed
                // (R462), and the WARN/ERROR export layer attached (R461).
                telemetry_ipc::start_problem_export(app);
                // First, so every line under it can be read as "this build said".
                build_identity::announce();
                // The lock's answer, once logging can carry its one WARN.
                #[cfg(target_os = "macos")]
                wire::announce();
                for fault in keeper_core::config::faults() {
                    // `Display`, not `summary()`: the log form keeps `toml`'s
                    // own caret diagram over the offending line, which is the
                    // only thing that locates a typo. The Settings pane takes
                    // the one-line form instead.
                    tracing::error!(fault = %fault, "settings file: this layer was skipped");
                }
                let layered: Vec<String> = keeper_core::config::overrides()
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect();
                if !layered.is_empty() {
                    tracing::info!(keys = ?layered, "settings: these are set by a file");
                }
                if home.is_none() {
                    tracing::warn!(
                        "settings: HOME is unset, so no ~/.keeper/*.toml was read this boot"
                    );
                }
                match imported {
                    Ok(keys) if keys.is_empty() => {}
                    Ok(keys) => {
                        tracing::info!(?keys, "config.json: imported overrides into settings");
                    }
                    Err(error) => {
                        tracing::error!(%error, "config.json: import failed; file skipped");
                    }
                }
                // The voice recogniser's language (Epic 63): the port is
                // process-wide and `voice_availability` takes no state, so
                // the persisted choice reaches it here, once, before any
                // surface or the tray asks. The same call keeps the data dir
                // for the re-arm hooks below (Epic 65, AD-190) and the app
                // handle for the spoken send (Epic 67, AD-205).
                voice_ipc::boot(app.handle(), &data_dir);
                // What the agents' Matrix path left on an install upgraded
                // from before 108.2 — its tables, its copies' keychain items
                // and stores, the claims lease, an old Speak to choice —
                // removed once; every later launch finds nothing (FR-864).
                keeper_core::agents_cleanup::run(
                    app.state::<ipc::AppState>().platform.as_ref(),
                    &data_dir,
                );
            }
            // The agents server (AD-418): after the layers, so its address is
            // read through them; opens the replicas this device holds.
            // keeperd's window builds none (story E05 S1, D-1): keeperd holds
            // the agents server, and `init` there only marks the start done.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let builds = hq_ipc::builds_here(shell_mode::is_shell());
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let builds = true;
            if builds {
                hq_ipc::init(app);
            } else {
                hq_ipc::init_shell();
            }
            // Forward every incoming `keeper://` deep link: `keeper://voice/talk`
            // starts a turn (Story 63.5, FR-422), an organisation account's
            // `keeper://oauth/<id>/…` callback goes to the account's own
            // registry (Epic 82), and everything else to the Matrix
            // OAuth-callback registry, which matches it to its in-flight OIDC
            // flow by the `state` query param (Story 2.2). An unmatched /
            // spurious callback is ignored inside `resolve`. The registries
            // live in the managed `AppState` and are cloned into the
            // `'static` handler. After the agents server, which a pairing link
            // needs; before the socket and the attach below, whose `open_window`
            // hands this handler its link (`wire_open`).
            let flows = app.state::<ipc::AppState>().oauth_flows.clone();
            let account_flows = app.state::<ipc::AppState>().account_flows.clone();
            // Only the account's sign-ins are shown in the sheet (Epic 82).
            web_auth::install(app.handle(), account_flows.clone());
            // A sheet closes when its sign-in ends, in either registry (R608-02).
            web_auth::close_sheets_when_flows_end(&account_flows);
            web_auth::close_sheets_when_flows_end(&flows);
            // This phone's idiom and model, read here because setup runs on
            // the UIKit main thread and `UIDevice` wants it.
            #[cfg(target_os = "ios")]
            account_ipc::init_device();
            voice_reach::install_deep_link(app.handle(), move |url| {
                if account_ipc::is_account_callback(url) {
                    account_flows.resolve(url)
                } else {
                    flows.resolve(url)
                }
            });

            // keeper's local socket follows `wire.enabled` from here on
            // (story 123.3); off unless the person switched it on. Its task
            // opens the one A2UI store (A2UI/AD-12) under the data
            // directory's lock first. macOS took the lock in `run()`; Linux
            // takes it at the head of that task, here, after the
            // single-instance plugin has ended a second launch (E02.2).
            //
            // keeperd's window (story E02 S3) serves no socket and opens no
            // daemon store: it attaches to keeperd over its pair instead.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let Ok(data_dir) = app.state::<ipc::AppState>().platform.data_dir() {
                module_ports::set_app(app.handle().clone());
                if shell_mode::is_shell() {
                    shell_mode::attach(app.handle().clone(), data_dir);
                } else {
                    wire::start(data_dir);
                }
            } else {
                // No data directory: no socket, no store and no binding, and
                // a Core API call waiting for them answers at once.
                wire::serves_nothing(None);
            }

            // Build + install the native menu bar from the action registry (Story
            // 9.3): standard macOS App/Edit/Window submenus plus one generated
            // submenu per registry category, derived from the same
            // `registry_sections()` the ⌘? cheat sheet renders. No accelerators are
            // bound (the JS hooks own every binding); the shortcut is display-only
            // label text. A menu click routes through `on_menu_event` below.
            // Not on Linux (`CapabilitiesVm.native_menu_bar`): there the palette
            // and the cheat sheet are the registry's surfaces.
            #[cfg(all(desktop, not(target_os = "linux")))]
            {
                let native_menu = menu::build_menu(app.handle())?;
                app.set_menu(native_menu)?;
                app.on_menu_event(|app, event| {
                    menu::handle_menu_event(app, event.id().as_ref());
                });
            }

            // The Linux session's window (Lane L): no toolkit title bar under a
            // tiling compositor (Hyprland, sway, niri, river).
            #[cfg(target_os = "linux")]
            desktop_facts::adapt_main_window(app.handle());

            // Start full screen on desktops unless `ui.start_fullscreen` is off
            // (epic-open-and-read, story 1.3, C1-REQ-08).
            #[cfg(desktop)]
            window_launch::apply_start_fullscreen(app.handle());

            // Register the OS-global summon/hide hotkey (Story 9.4): the persisted-or-
            // default accelerator, whose press handler toggles the main window on focus
            // and emits `keeper://global-hotkey-activated`. Best-effort — a registration
            // failure leaves the app running with `hotkey_get().active = false`.
            #[cfg(desktop)]
            hotkey::install(app.handle());

            // Register the optional OS-global Start/Stop Recording hotkey (Story
            // 20.4): a SECOND, independent binding under `hotkey.recording` —
            // unset by default (nothing registers), and its press handler emits
            // `keeper://recording-hotkey-toggled` instead of toggling the window.
            // Best-effort exactly like the summon install above.
            #[cfg(desktop)]
            hotkey::install_recording(app.handle());

            // Register the optional OS-global Quick Capture hotkey (Story 36.3,
            // FR-101): a THIRD independent binding under `hotkey.capture`, unset
            // by default. Its press handler raises the pre-created capture panel
            // straight from Rust — NFR-27's 300 ms bar has no room for an IPC
            // round trip in front of `show()` — and never touches the main
            // window. Best-effort like the two above: a compositor that hands out
            // no global shortcuts (Wayland) leaves the tray's Quick Capture item
            // and the in-app ⌘⌥K as the two paths that always work.
            #[cfg(desktop)]
            hotkey::install_capture(app.handle());

            // Register the optional OS-global voice hotkey (Story 63.5, FR-420):
            // a FOURTH independent binding under `hotkey.voice`, unset by
            // default, and absent — not registered at all — where
            // `voice_availability` answers `unsupported` (AD-179, AD-27). Its
            // press handler starts a turn straight from Rust, never touching
            // the window. Best-effort like the three above.
            #[cfg(desktop)]
            hotkey::install_voice(app.handle());

            // Register the optional OS-global pinned-conversation hotkey
            // (Story 2.3, C2-REQ-07): independent binding under `hotkey.pinned`,
            // unset by default, skipped on Wayland where compositor bindings
            // invoke `keeper keeper://companion/pinned` instead.
            #[cfg(desktop)]
            hotkey::install_pinned(app.handle());

            // Create the voice pill hidden (Story 64.4, AD-185), on the same
            // gate the voice hotkey reads: a port that answers `unsupported`
            // never has the window (AD-27, AD-179). Prewarmed like the
            // capture panel, so the first snapshot of a turn shows a document
            // that is already mounted.
            #[cfg(desktop)]
            voice_window::install(app.handle());

            // Give the prewarmed capture window the resizability and size its
            // remembered placement asks for (Story 46.15, FR-192), unlocked
            // (Story 75.2, AD-258).
            //
            // The window is declared `resizable: false` in `tauri.conf.json`
            // and created before anything has read a setting, so it boots
            // locked whatever the person last chose. Without this it would show
            // an open padlock, at the size they left it, over edges that do not
            // answer — the lock reduced to a label.
            //
            // Here rather than inside `notes_window::show`, deliberately: the
            // hotkey path is `set_position` → `show` → `set_focus` and NFR-27's
            // 300 ms has no room for a sqlite read in front of it. Done once,
            // at boot, it costs that path nothing and is correct for every
            // press afterwards.
            #[cfg(desktop)]
            {
                let placement = app
                    .state::<ipc::AppState>()
                    .platform
                    .data_dir()
                    .and_then(|dir| {
                        keeper_core::registry::get_capture_placement(
                            &dir,
                            keeper_core::capture::DRAFT_CAPTURE_KEY,
                        )
                    })
                    .unwrap_or_else(|error| {
                        tracing::debug!(
                            %error,
                            "notes: no remembered capture placement; keeper places the panel"
                        );
                        keeper_core::capture::Placement::default()
                    })
                    // Story 75.2, AD-258: the lock is off at every open, and
                    // this is the prewarmed window's open — it is created
                    // hidden before this line and revealed by a hotkey press
                    // that deliberately reads no settings, so this is the only
                    // moment the stored row and this window meet.
                    //
                    // The reset is one field. `opened` keeps the position, the
                    // size and the pin, which all ride in the same row, and
                    // both calls below depend on that: `adopt_placement` sizes
                    // the window from `placement.size`, and `adopt_position`
                    // only runs at all because clearing the lock is what makes
                    // `adopted_position` answer.
                    .opened();
                notes_window::adopt_placement(
                    app.handle(),
                    keeper_core::capture::DRAFT_CAPTURE_KEY,
                    placement,
                );
                // …and where it was, once, here (Story 47.5, DW-198). Beside
                // the size rather than inside `adopt_placement`, because that
                // one also runs on the lock toggle and a padlock click is not a
                // request to move a window.
                notes_window::adopt_position(
                    app.handle(),
                    keeper_core::capture::DRAFT_CAPTURE_KEY,
                    placement,
                );
                // …and whether it floats above other applications (Story 75.2,
                // AD-259). The prewarmed window is born `alwaysOnTop: false` in
                // `tauri.conf.json`, and the only other site that applies the
                // stored flag is `notes_window::open`, which this window never
                // reaches: `notes_capture_open` is called with note targets
                // only, and the hotkey and tray paths read no settings by
                // design. Without this line a pin the owner set survives every
                // dismissal — `hide` does not touch the attribute — and is lost
                // at every relaunch, which is the one case a persisted flag
                // exists for at all.
                notes_window::set_always_on_top(
                    app.handle(),
                    keeper_core::capture::DRAFT_CAPTURE_KEY,
                    placement.always_on_top,
                );
            }

            // Store the app handle for the desktop notifier port (Story 10.1) so
            // `Platform::notify` can post native notifications from the sync loop, and
            // request notification permission best-effort. A permission failure only
            // means the OS will drop notifications — it never blocks startup.
            ipc::set_notify_app_handle(app.handle().clone());
            // Every transcript write is announced on `keeper://transcript-written`
            // (AD-357), so open media blocks and viewers read it again.
            transcribe_ipc::install(app.handle());
            #[cfg(target_os = "ios")]
            voice_notify::install(app.handle());
            // Push (98.1): keeper is in front now, so this phone's pusher may
            // be registered once iOS gives the token.
            #[cfg(target_os = "ios")]
            push_ios::set_up();
            // Push (98.4): register with the person's UnifiedPush distributor.
            #[cfg(target_os = "android")]
            push_android::set_up(app.handle());

            // Store the app handle for the desktop dock-badge port (Story 10.3) so
            // `Platform::set_badge_count` can drive the main window's OS dock badge from
            // the Rust-computed cross-account unread/mention aggregate while the window is
            // hidden. Unset before this point → an honest no-op (never a panic).
            ipc::set_badge_app_handle(app.handle().clone());

            // Build the menu-bar (tray) icon at startup only when the persisted opt-in
            // toggle is on (Story 10.3, FR-53). Off by default → no tray. A read failure
            // defaults off (the tray is a convenience, never load-bearing).
            #[cfg(desktop)]
            {
                let state = app.state::<ipc::AppState>();
                let present = state
                    .platform
                    .data_dir()
                    .and_then(|dir| keeper_core::registry::get_menu_bar_presence(&dir))
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "tray: could not read menu-bar presence; defaulting off");
                        false
                    });
                if present {
                    tray::set_tray_presence(app.handle(), true);
                }
            }

            // Drive the tray's recording rendering (Story 18.1): a ~1 Hz tick
            // reads the authoritative `RecordingStatusVm` snapshot and hands it
            // to the tray, which renders record-dot icon + live status line
            // within 1 s of a start and restores the idle tray on any terminal.
            // No explicit `run_on_main_thread` needed — every tray/menu call
            // dispatches to the main thread internally (and the tray module
            // never holds its lock across such a dispatch). With no tray
            // present the tick is a silent no-op; it never forces presence
            // (Story 18.2's concern).
            #[cfg(desktop)]
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
                    // A stalled main thread must not queue a burst of catch-up
                    // renders afterwards.
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tick.tick().await;
                        let snapshot = {
                            let state = handle.state::<ipc::AppState>();
                            ipc::recording_snapshot(&state)
                        };
                        tray::apply_recording_state(&handle, &snapshot);
                        // Notes rides the same clock: the tray labels and the
                        // embedding backfill's tick, each writing only on a
                        // change.
                        tray::apply_notes_state(&handle, &notes_ipc::tray_snapshot(&handle));
                        notes_vault::cadence_tick();
                        // The account's daily pull rides the same clock (AD-332):
                        // a due-check here, the pull itself spawned off the tick.
                        account_ipc::daily_tick();
                        // The recordings index's daily reconcile, the same
                        // way: a due-check here, the refresh on its own thread.
                        ipc::recordings_reconcile_tick(&handle);
                        // What another program recorded, on a Mac that transcribes it.
                        transcribe_arrivals::tick(&handle);
                        // Voice rides the same clock (Story 63.5, FR-421): the
                        // tray's status line and verb follow Rust's own turn —
                        // `voice_snapshot`, not the webview's mirror — so the
                        // label is right while the window is hidden, and
                        // `apply_voice_state` writes only on a change.
                        tray::apply_voice_state(&handle, &voice_ipc::voice_snapshot());
                        // The listening switch's words follow the stored
                        // choice (Epic 68, AD-218), on the same clock.
                        tray::apply_listening_state(&handle);
                    }
                });
            }

            // Check + request notification permission OFF the main thread. On iOS
            // both calls round-trip through `run_mobile_plugin`, which parks the
            // calling thread on a channel until the Swift side responds — and
            // `request_permission()` only responds once the user answers the OS
            // permission dialog. Running it inline here (setup runs on the UIKit
            // main thread) starved the main run loop, so the WKWebView custom-
            // protocol handler could never serve index.html: the app sat on a
            // white screen until the dialog was answered (first-boot hang).
            // A detached thread keeps boot non-blocking on every platform; the
            // request stays best-effort exactly as before — a failure only means
            // the OS drops notifications, it never blocks startup.
            {
                use tauri_plugin_notification::NotificationExt;
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let notifier = handle.notification();
                    match notifier.permission_state() {
                        Ok(tauri_plugin_notification::PermissionState::Granted) => {}
                        Ok(_) => {
                            if let Err(e) = notifier.request_permission() {
                                tracing::warn!(error = %e, "could not request notification permission");
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "could not read notification permission state");
                        }
                    }
                });
            }

            // What earlier connections' companion windows left on disk, where
            // it could not go when it was to (CO/AD-8): nothing uses it, and it
            // goes now if it can. The one in use stays.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    companion_window::tidy(&handle).await;
                });
            }

            // Startup recovery of orphaned segments (Story 17.3, FR-73, AD-37).
            // A recorder/keeper/power crash leaves a session's `manifest.json`
            // frozen at `status:"recording"`; this best-effort pass reconciles
            // each such session from its on-disk segments and marks it
            // `recovered` (remux-free) — the durable signal Story 20.3 reads.
            // It runs on a detached thread (like the notification-permission
            // request above) so a slow/large recordings volume NEVER stalls
            // boot; `AppState`'s live-folder reservation + recovery-scan lock
            // make it safe against a concurrent `recording_start` even
            // seconds after boot. A failure is logged only, never fatal.
            {
                let handle = app.handle().clone();
                // Before the launch pass, so its landing reaches the pane.
                ipc::install_recordings_index_announcer(&handle);
                std::thread::spawn(move || {
                    let state = handle.state::<ipc::AppState>();
                    ipc::recover_orphaned_recordings(state.inner());
                });
            }

            // A phone runs no watcher (Epic 66, AD-198, NFR-57): it refreshes
            // its `keeper-files` drives once here, on open, again on
            // `RunEvent::Resumed` below — a battery is not a wall socket.
            #[cfg(not(desktop))]
            files_phone::phone_files_all(app.handle(), "launch");

            // Build the vault registry over the drives that hold a `notes`
            // role (119.4), and tap their folders' watcher.
            notes_vault::start(app.handle());

            // The sessions-root registry beside it, over the drives that hold
            // a `sessions` role.
            sessions_root::start(app.handle());

            // The account's network half (Epic 82): sign-in state is already
            // known from the keychain and the layers are already in force from
            // the clone, so this only fetches, publishes and swaps the layers
            // if the repository moved. Nothing without an account.
            account_ipc::kick(app.handle());

            Ok(())
        });

    // ONE handler registration, always. Tauri's `invoke_handler` ASSIGNS its
    // argument (`self.invoke_handler = Box::new(handler)`) rather than adding to
    // it, so registering a second time silently discards everything the first
    // call registered. Folder sync (Epic 29) is desktop-only and
    // `generate_handler!` takes a flat literal that cannot hold a `#[cfg]` entry,
    // so it was registered in a second pass — which left the desktop build with
    // the nine sync commands reachable and every other command in the app
    // answering "Command <name> not found": no account restore, no capability
    // probe, no recording, no bridges. That shipped as v0.4.0-v0.4.2.
    //
    // Splicing the platform's extra commands into the one list keeps the
    // conditional part out of the literal without ever reassigning the handler.
    // `exactly_one_invoke_handler_is_registered` (ipc.rs) fails the build if a
    // second registration is ever added back.
    macro_rules! keeper_with_commands {
        ($builder:expr $(, $extra:path)* $(,)?) => {
            // Every invoke passes `window_gate` first: a window that may not
            // invoke a command is refused before it runs (journey E02 S4).
            $builder.invoke_handler(window_gate::gated(tauri::generate_handler![
                $($extra,)*
                ipc::app_ping,
                ipc::build_commit,
                ipc::capabilities,
                // On every target (story 124.1): the registry view model of
                // the app's own composition.
                shell_registry::shell_registry,
                // The main page's channel for registry moves (a binding made
                // live; E02-REQ-48).
                shell_registry::shell_registry_follow,
                // On every target (KD/AD-2): the webview's generic door to
                // the live runtime's catalogue, as the person.
                core_ipc::core_call,
                core_ipc::core_watch,
                core_ipc::core_cancel,
                core_ipc::core_describe,
                // On every target (KD/AD-8): the webview listens for opened
                // `keeper://` links; answers one that arrived before it did.
                link_ipc::link_listen,
                // A node of the river map in its own keeper window (journey
                // E02 S4, RJ/AD-8): every target, `UNSUPPORTED` on a phone.
                journey_window::journey_open_window,
                journey_window::journey_hold_close,
                journey_window::journey_close,
                // The companion window's native opener (CO/AD-4): every
                // target, `UNSUPPORTED` where keeper hosts no companion; it
                // answers a `bool`, never an address.
                companion_ipc::companion_open,
                // Story 2.3: pinned companion conversation and its global shortcut.
                pinned_companion::companion_pinned_get,
                pinned_companion::companion_pinned_set,
                pinned_companion::companion_pinned_link_set,
                pinned_companion::companion_pinned_clear,
                pinned_companion::companion_open_pinned,
                pinned_companion::pinned_hotkey_get,
                pinned_companion::pinned_hotkey_set,
                pinned_companion::pinned_hotkey_clear,
                // D-53: the messenger beside the companion.
                addresses_ipc::rooms_at,
                addresses_ipc::room_uris,
                messages_window::messages_open,
                messages_window::messages_ready,
                messages_window::messages_close_heard,
                messages_window::messages_leaving,
                messages_window::messages_close,
                messages_window::conversation_room,
                messages_window::room_drafts_subscribe,
                attach_files::attachment_pick,
                threads_ipc::thread_subscribe,
                rooms_ipc::room_create,
                rooms_ipc::room_people,
                rooms_ipc::room_person_remove,
                rooms_ipc::room_rename,
                people_ipc::people_rooms,
                session_links_ipc::session_links_edit,
                drive_readers_ipc::drive_readers,
                drive_readers_ipc::drive_readers_agree,
                journey_places::journey_places_get,
                journey_places::journey_places_change,
                journey_places::journey_places_watch,
                // What a node stands for outside keeper (D-89): every target,
                // and a phone hands nothing over.
                source_ipc::source_open,
                source_ipc::source_ask_again,
                // Registered on every platform, unlike the rest of the sync
                // surface: the report is what tells a desktop user their `git`
                // is unusable, and a phone gets `unsupported` rather than an
                // `invoke` rejection the frontend would have to special-case.
                // In the shared body rather than spliced in as a desktop
                // `$extra` (Story 46.7): `~/.keeper/*.toml` is read by
                // `keeper_core::config`, which has no desktop gate, so the
                // question "where did this value come from?" has an honest
                // answer on every platform. A phone answering "Command
                // config_layers not found" would force the Settings surface to
                // special-case a call it can always make.
                ipc::config_layers,
                // The agents server (AD-418, AD-422), every target: a phone
                // pairs and syncs its agents' databases the same way.
                hq_ipc::hq_status_subscribe,
                hq_ipc::hq_status_unsubscribe,
                hq_ipc::hq_domains_subscribe,
                hq_ipc::hq_domains_unsubscribe,
                hq_ipc::home_subscribe,
                hq_ipc::home_unsubscribe,
                // A settings file saved in either editor, published to its domain.
                settings_publish_ipc::settings_publish,
                files_entry_ipc::files_drive_of,
                settings_publish_ipc::settings_publication,
                // What a drive leaves out of the search (D-60), seen and changed.
                left_out_ipc::search_left_out,
                left_out_ipc::search_leave_out,
                // What a drive follows outside keeper, and its runs (D-88).
                connections_ipc::connections_subscribe,
                connections_ipc::connections_unsubscribe,
                connections_ipc::connection_change,
                connections_ipc::connection_sync_now,
                connections_ipc::connection_keep,
                connections_ipc::connection_origin,
                // How long a drive keeps old versions, seen and changed (D-97).
                old_versions_ipc::old_versions_setting,
                old_versions_ipc::old_versions_keep,
                // A fenced drive's read-only root (118.4).
                files_readonly_ipc::files_readonly_roots,
                files_readonly_ipc::files_readonly_list,
                files_readonly_ipc::recordings_in_drives,
                log_ipc::logs_list,
                log_ipc::log_read,
                files_readonly_ipc::files_readonly_get,
                // The river's leaf viewer (journey E02 S4, 0.14.2 E04): a cached file's
                // text or binary bytes, for keeper's app window and a journey window only.
                files_readonly_ipc::files_readonly_text,
                files_readonly_ipc::files_readonly_bytes,
                files_ipc::files_set_folder,
                files_ipc::files_roles,
                files_ipc::files_set_roles,
                files_ipc::files_pin,
                files_ipc::files_unpin,
                files_ipc::files_materialize,
                files_ipc::files_dehydrate,
                files_ipc::files_release_now,
                files_ipc::files_set_release_mode,
                // The Sync pane's drives: every target, as the pane is.
                files_sync_ipc::files_sync_overview,
                files_sync_ipc::files_sync_now,
                files_sync_ipc::files_sync_reveal,
                files_organise_ipc::files_upload_plan,
                files_organise_ipc::files_upload_run,
                files_organise_ipc::files_upload_cancel,
                files_organise_ipc::files_rename,
                files_organise_ipc::files_delete_plan,
                files_organise_ipc::files_delete,
                files_organise_ipc::files_make_folder,
                files_organise_ipc::files_open_here,
                files_organise_ipc::files_reveal_here,
                files_phone::files_phone_round,
                // The jobs of the domains this device holds (122.4).
                jobs_ipc::jobs_subscribe,
                jobs_ipc::jobs_unsubscribe,
                hq_ipc::hq_server_set,
                hq_ipc::hq_server_forget,
                hq_ipc::hq_pair_start,
                hq_ipc::hq_pair_redeem,
                hq_ipc::hq_pair_offer_accept,
                hq_ipc::hq_pair_offer_dismiss,
                hq_ipc::hq_device_revoke,
                hq_ipc::hq_enrolments,
                // The Agents window on the replicas: the list, an open
                // session, writing, archiving, approvals.
                hq_ipc::agents_sessions_subscribe,
                hq_ipc::agents_sessions_unsubscribe,
                hq_ipc::agent_session_open,
                hq_ipc::agent_session_close,
                hq_ipc::agent_session_page_back,
                hq_ipc::agent_send,
                hq_ipc::agent_send_line,
                hq_ipc::agent_mention_preview,
                hq_ipc::agent_command_preview,
                hq_ipc::agent_command,
                hq_ipc::agent_attach_path,
                hq_ipc::agent_attach_bytes,
                hq_ipc::agent_attach_commit,
                hq_ipc::agent_attach_release,
                hq_ipc::agent_session_new,
                hq_ipc::agent_session_rename,
                hq_ipc::agent_session_archive,
                hq_ipc::agent_session_unarchive,
                hq_ipc::agents_choices,
                hq_ipc::agent_session_default,
                hq_ipc::agent_session_for_note,
                hq_ipc::agent_note_drive,
                hq_ipc::agent_note_tick_seen,
                hq_ipc::agent_approvals_subscribe,
                hq_ipc::agent_approvals_unsubscribe,
                hq_ipc::agent_session_approval_decide,
                // What a viewer chose to see, a session's tool switches
                // and the drives its agent may read.
                hq_ipc::agent_view_prefs_set,
                hq_ipc::agent_session_tool_set,
                hq_ipc::agent_session_drive_set,
                hq_ipc::agent_session_settings_change,
                // A session's people: who is in it, adding, the reader
                // flag, removing, leaving.
                hq_ipc::agent_session_members_subscribe,
                hq_ipc::agent_session_members_unsubscribe,
                hq_ipc::agent_session_member_add,
                hq_ipc::agent_session_member_reader_set,
                hq_ipc::agent_session_member_remove,
                hq_ipc::agent_session_leave,
                // Which instance of an agent answers, and who is online.
                hq_ipc::agent_instances_subscribe,
                hq_ipc::agent_instances_unsubscribe,
                hq_ipc::agent_instances_set,
                // Always allow (109.11): a card's grant, the grants list, revoke.
                hq_ipc::agent_approval_always_allow,
                hq_ipc::agent_grants_subscribe,
                hq_ipc::agent_grants_unsubscribe,
                hq_ipc::agent_grant_revoke,
                // The model providers notes search asks (Story 108.3a), in the
                // shared body: a provider is a URL and a credential behind the
                // keychain, so a phone's notes search reaches one the same way.
                providers_ipc::providers_list,
                providers_ipc::provider_save,
                providers_ipc::provider_remove,
                providers_ipc::provider_probe,
                providers_ipc::provider_models,
                // 108.2: the agents "Speak to" offers, from the databases.
                hq_ipc::voice_agent_targets,
                // Story 100.3 (R383), 108.2: the one default agent, from the
                // databases, every target (the phone launches too).
                hq_ipc::agents_default_get,
                hq_ipc::agents_default_set,
                // Story 102.7 (R463): the launch's chooser put away.
                hq_ipc::agents_default_chooser_dismiss,
                // 108.2 (UX-DR-E108-2): the agents' old Matrix rooms, hidden
                // from every list, and the one action that leaves them.
                ipc::old_agent_rooms_get,
                ipc::old_agent_rooms_leave,
                // Voice (Story 62.4): every target, the port decides.
                voice_ipc::voice_availability,
                voice_ipc::voice_start,
                voice_ipc::voice_stop,
                voice_ipc::voice_wake_set,
                // Epic 67 (AD-206): where a spoken turn goes.
                voice_ipc::voice_target_set,
                // 108.2 (UX-DR-E108-1): an old agent room choice cleared.
                voice_ipc::voice_old_target_notice_get,
                voice_ipc::voice_old_target_notice_dismiss,
                // Epic 68 (AD-218): the one listening toggle every menu calls.
                voice_ipc::voice_wake_toggle,
                // Story 62.5: the watcher without a turn, and the persisted phrase.
                voice_ipc::voice_watch,
                voice_ipc::voice_unwatch,
                voice_ipc::voice_wake_get,
                // Epic 63: the recogniser's language, chosen from what runs on the device.
                voice_ipc::voice_locale_set,
                // Story 62.6: the two permission dialogs, on the first deliberate act.
                voice_ipc::voice_authorize,
                // Story 65.3: what the port did, newest first, for the phone.
                voice_log::voice_events,
                // Story 63.5: the voice hotkey's binding, for Settings.
                voice_reach::voice_hotkey_get,
                voice_reach::voice_hotkey_set,
                voice_reach::voice_hotkey_clear,
                // Background failures and their recovery (Epic 100, R387):
                // every target, because push and voice fail on the phone too.
                failure_notice::failure_subscribe,
                failure_notice::failure_unsubscribe,
                // The organisation account (Epic 82): every target, in the
                // shared body, because the phone signs in too and the
                // Account section is present on every tier.
                account_ipc::account_state,
                account_ipc::account_subscribe,
                account_ipc::account_unsubscribe,
                account_ipc::account_setup_resolve,
                account_ipc::account_setup_confirm,
                account_ipc::account_sign_in,
                account_ipc::account_cancel_sign_in,
                account_ipc::account_sync,
                // This device's name (R-HQ-94): every target, the phone above all.
                account_ipc::device_name_get,
                account_ipc::device_name_set,
                account_ipc::device_name_reset,
                account_ipc::account_send_log,
                account_ipc::account_share,
                account_ipc::account_sign_out,
                account_ipc::account_forget,
                account_ipc::account_offer_add_provider,
                account_ipc::provider_credential_source_get,
                account_ipc::provider_credential_source_set,
                // On-device transcription (Epic 87, AD-339): every target in
                // the shared body, the engine port decides — a Mac answers for
                // real, everything else says `Unsupported` — so the frontend
                // never special-cases the call.
                transcribe_ipc::transcription_status,
                transcribe_ipc::transcription_models_fetch,
                transcribe_ipc::transcription_models_available,
                transcribe_ipc::transcription_start,
                transcribe_ipc::transcription_cancel,
                transcribe_arrivals::transcription_arrivals,
                transcribe_arrivals::transcription_arrivals_set,
                transcribe_ipc::transcription_settings_set,
                transcribe_ipc::transcript_read,
                transcribe_ipc::transcript_edit_utterance,
                transcribe_ipc::transcript_reassign_utterance,
                transcribe_ipc::transcript_merge_speakers,
                transcribe_ipc::transcript_rename_speaker,
                transcribe_ipc::transcript_assign_speaker,
                transcribe_ipc::transcript_split_utterance,
                transcribe_ipc::transcript_insert_utterance,
                transcribe_ipc::transcript_add_speaker,
                transcribe_ipc::transcript_media,
                transcribe_ipc::voices_people,
                transcribe_ipc::voices_person_rename,
                transcribe_ipc::voices_person_delete,
                transcribe_ipc::voices_person_set_self,
                transcribe_ipc::voices_people_merge,
                transcribe_ipc::dictionary_terms,
                transcribe_ipc::dictionary_term_save,
                transcribe_ipc::dictionary_term_delete,
                transcribe_ipc::dictionary_accept_suggestion,
                // A recording, a transcript or media playing inside a note
                // (Epic 88): the `keeper-media` block's commands, beside
                // transcription on every target — a block reads files and
                // needs no engine (AD-358).
                media_block_ipc::media_block_resolve,
                media_block_ipc::media_block_edit,
                media_block_ipc::media_block_clip,
                media_block_ipc::media_block_sources,
                media_block_ipc::media_block_schema,
                media_block_ipc::media_block_check,
                media_block_ipc::media_block_find_marker,
                media_block_ipc::media_block_for_embed,
                media_block_ipc::media_block_compose,
                media_block_ipc::transcript_clip,
                media_block_ipc::recording_notes_adopt_media_block,
                note_recording_ipc::recording_linked_note,
                note_recording_ipc::media_block_recording,
                note_recording_ipc::media_block_record_started,
                note_recording_ipc::media_block_without_session,
                ipc::recording_remove_preview,
                ipc::recording_remove,
                ipc::bridge_catalog,
                ipc::bridge_discover,
                ipc::bridge_login_start,
                ipc::bridge_login_submit,
                ipc::bridge_login_cancel,
                ipc::bridge_bot_room,
                ipc::bbctl_availability,
                ipc::bbctl_run_start,
                ipc::bbctl_run_cancel,
                ipc::bridge_resolve_support,
                ipc::resolve_bridge_identifier,
                ipc::bridge_subscribe_health,
                ipc::bridge_unsubscribe_health,
                ipc::demo_subscribe,
                ipc::egress_list,
                telemetry_ipc::telemetry_status,
                telemetry_ipc::telemetry_consent_set,
                telemetry_ipc::telemetry_capture,
                telemetry_ipc::telemetry_remote_config,
                telemetry_ipc::telemetry_study_config,
                telemetry_ipc::telemetry_study_stop,
                telemetry_ipc::telemetry_study_preview,
                ipc::login_password,
                ipc::login_oidc,
                ipc::cancel_oidc,
                ipc::beeper_request_code,
                ipc::login_beeper,
                ipc::cancel_beeper,
                ipc::set_encryption_posture,
                ipc::encryption_posture,
                ipc::edit_history_get,
                ipc::honor_remote_deletions,
                ipc::set_honor_remote_deletions,
                ipc::set_draft,
                ipc::get_draft,
                ipc::delete_draft,
                ipc::list_drafts,
                ipc::mirror_draft,
                ipc::clear_draft_mirror,
                ipc::load_remote_draft,
                ipc::list_pending_drafts,
                ipc::approve_draft,
                ipc::draft_mirror_subscribe,
                ipc::draft_mirror_unsubscribe,
                ipc::search_archive,
                ipc::search_recordings,
                ipc::recording_note_targets,
                ipc::export_start,
                ipc::export_cancel,
                ipc::reveal_path,
                ipc::recording_open_path,
                ipc::room_list_subscribe,
                ipc::room_list_unsubscribe,
                ipc::timeline_subscribe,
                ipc::timeline_unsubscribe,
                ipc::connection_status_subscribe,
                ipc::connection_status_unsubscribe,
                ipc::encryption_status_subscribe,
                ipc::encryption_status_unsubscribe,
                ipc::verification_subscribe,
                ipc::verification_unsubscribe,
                ipc::verification_start,
                ipc::verification_accept,
                ipc::verification_start_sas,
                ipc::verification_confirm,
                ipc::verification_mismatch,
                ipc::verification_cancel,
                ipc::backup_status_subscribe,
                ipc::backup_status_unsubscribe,
                ipc::backup_enable,
                ipc::backup_restore,
                ipc::backup_save_recovery_key,
                ipc::backup_saved_recovery_key,
                ipc::send_text,
                // Story 100.5: the messenger's slash commands.
                ipc::send_emote,
                ipc::chat_command_preview,
                // Story 101.3: a `/` in the middle of a message.
                ipc::chat_inline_preview,
                ipc::room_set_topic,
                ipc::room_invite,
                ipc::room_leave,
                ipc::undo_send_window,
                ipc::set_undo_send_window,
                ipc::undo_send_agent_window,
                ipc::set_undo_send_agent_window,
                ipc::hotkey_get,
                ipc::hotkey_set,
                ipc::recording_hotkey_get,
                ipc::recording_hotkey_set,
                ipc::recording_hotkey_clear,
                ipc::recording_reveal_folder,
                ipc::cancel_held_send,
                ipc::subscribe_outbox,
                ipc::unsubscribe_outbox,
                ipc::send_reply,
                ipc::send_reply_to_event,
                ipc::edit_message,
                ipc::toggle_reaction,
                ipc::resolve_timeline_event_key,
                ipc::delete_message,
                ipc::room_network_label,
                ipc::send_retry,
                ipc::send_attachment_path,
                ipc::send_attachment_bytes,
                ipc::cancel_send,
                ipc::mark_room_read,
                ipc::sync_now,
                lifecycle::app_lifecycle_changed,
                ipc::palette_query,
                ipc::cheat_sheet_sections,
                ipc::release_receipt,
                ipc::coupling_caveats,
                ipc::mark_room_unread,
                ipc::notify_get_preview_enabled,
                ipc::notify_set_preview_enabled,
                ipc::push_gateway_get,
                ipc::push_gateway_set,
                ipc::push_open_take,
                ipc::unifiedpush_status,
                ipc::unifiedpush_confirm,
                ipc::dnd_get_global,
                ipc::dnd_set_global,
                ipc::network_mute_get,
                ipc::network_mute_set,
                ipc::chat_notify_mode_get,
                ipc::chat_notify_mode_set,
                ipc::incognito_get,
                ipc::incognito_get_global,
                ipc::incognito_set_global,
                ipc::incognito_get_account,
                ipc::incognito_set_account,
                ipc::incognito_set_chat,
                ipc::archive_room,
                ipc::unarchive_room,
                ipc::favourite_room,
                ipc::unfavourite_room,
                ipc::get_favorites_collapsed,
                ipc::set_favorites_collapsed,
                ipc::pin_room,
                ipc::unpin_room,
                ipc::reorder_pins,
                ipc::set_space_filter,
                ipc::set_network_filter,
                ipc::set_typing,
                ipc::paginate_backwards,
                ipc::load_earlier_messages,
                ipc::typing_subscribe,
                ipc::typing_unsubscribe,
                ipc::session_restore,
                ipc::inbox_subscribe,
                ipc::inbox_unsubscribe,
                ipc::sign_out,
                ipc::delete_account_archive,
                ipc::dock_badge_mode_get,
                ipc::dock_badge_mode_set,
                ipc::active_chat_set,
                ipc::nav_state_set,
                ipc::nav_state_clear,
                ipc::nav_state_get,
                ipc::notification_permission_state,
                ipc::ios_open_app_settings,
                ipc::ios_sync_disclosure_shown_get,
                ipc::ios_sync_disclosure_shown_set,
                ipc::first_run_setup_skipped_get,
                ipc::first_run_setup_skipped_set,
                window_launch::ui_start_view_get,
                window_launch::ui_start_view_set,
                window_launch::ui_start_fullscreen_get,
                window_launch::ui_start_fullscreen_set,
                window_launch::ui_open_files_in_window_get,
                window_launch::ui_open_files_in_window_set,
                window_launch::window_fullscreen_get,
                window_launch::window_fullscreen_set,
                window_launch::window_unsaved_files_set,
                ipc::launch_at_login_get,
                ipc::launch_at_login_set,
                ipc::menu_bar_presence_get,
                ipc::menu_bar_presence_set,
                ipc::sessions_spaces_folded_get,
                ipc::sessions_spaces_folded_set,
                ipc::debug_mode_get,
                ipc::debug_mode_set,
                ipc::auto_update_get,
                ipc::auto_update_set,
                ipc::log_upload_get,
                ipc::log_upload_set,
                ipc::auto_update_restart_check,
                ipc::release_check,
                ipc::debug_log_tail,
                ipc::debug_log_path,
                ipc::titlebar_drag_report,
                ipc::frontend_error_report,
                ipc::recording_permission,
                ipc::request_screen_recording_permission,
                ipc::request_microphone_permission,
                ipc::request_camera_permission,
                ipc::open_screen_recording_settings,
                ipc::open_microphone_settings,
                ipc::open_camera_settings,
                ipc::recording_list_sources,
                ipc::recording_start,
                ipc::recording_stop,
                ipc::recording_status,
                ipc::recording_acknowledge,
                recording_audio::recording_audio_setup,
                recording_audio::recording_audio_start,
                recording_audio::recording_pause,
                recording_audio::recording_resume,
                ipc::recording_settings_get,
                ipc::recording_capture_sources_get,
                ipc::recording_capture_sources_set,
                ipc::recording_path_preview,
                ipc::recording_destination_profiles,
                git_retirement::git_retirement_notice,
                git_retirement::git_retirement_dismiss,
                ipc::recording_settings_set,
                ipc::recording_session_summary,
                ipc::recording_retitle,
                ipc::recording_session_meta,
                ipc::recording_meta_update,
                ipc::recording_note_stub,
                ipc::recording_note_stub_save,
                ipc::recording_note_stub_dismiss,
                ipc::recovered_sessions_list,
                ipc::recovered_session_acknowledge,
                // The file commands over a `keeper-files` drive's folder: the
                // viewers' reads, export, and the write half through
                // `notes_vault`'s single writer (`keeper_paths::WriteScope`).
                // Their names predate 121.4, which ended git folder sync.
                files_entry_ipc::sync_browse,
                files_entry_ipc::sync_open_entry,
                files_entry_ipc::sync_read_text,
                files_entry_ipc::sync_export_pdf,
                files_entry_ipc::sync_read_document,
                files_entry_ipc::sync_export_entry,
                // Share out (Story 66.3, AD-200): the phone's reveal, refused on
                // a desktop with a sentence naming Finder. Registered everywhere
                // so the handler list is one list.
                share_ios::share_out,
                files_entry_ipc::sync_write_entry,
                // A file's own properties (Story 50.4, FR-283): the same
                // `WriteScope::route` decides read and write.
                files_entry_ipc::sync_read_frontmatter,
                files_entry_ipc::sync_write_frontmatter,
                sessions_ipc::sessions_roots,
                sessions_ipc::sessions_list,
                sessions_ipc::sessions_rescan,
                sessions_ipc::sessions_detail,
                sessions_ipc::sessions_tree,
                sessions_ipc::sessions_refs,
                sessions_ipc::sessions_patterns,
                sessions_ipc::sessions_create,
                sessions_ipc::sessions_log_today,
                sessions_ipc::sessions_migrate_preview,
                sessions_ipc::sessions_migrate,
                sessions_ipc::sessions_record_migrate,
                sessions_ipc::sessions_set_pinned,
                sessions_ipc::sessions_archive,
                sessions_ipc::sessions_promote_panel,
                sessions_ipc::sessions_promote,
                sessions_ipc::sessions_promote_to,
                sessions_ipc::sessions_knowledge_read,
                sessions_ipc::sessions_knowledge_review,
                sessions_ipc::sessions_delete,
                sessions_ipc::sessions_unarchive,
                sessions_ipc::sessions_spaces,
                sessions_ipc::sessions_space_files,
                sessions_ipc::sessions_space_save,
                // The repair beside `save`, not beside the reads: it IS a save (Story
                // 53.4), delegating to the one above it.
                sessions_ipc::sessions_space_narrow,
                sessions_ipc::sessions_space_delete,
                sessions_ipc::sessions_spaces_restore,
                sessions_ipc::sessions_template_install,
                sessions_ipc::sessions_template_entries,
                sessions_ipc::sessions_template_rename,
                sessions_ipc::sessions_template_file_new,
                sessions_ipc::sessions_template_dir_new,
                sessions_ipc::sessions_template_rename_entry,
                sessions_ipc::sessions_template_delete_entry,
                sessions_ipc::sessions_file_new,
                sessions_ipc::sessions_dir_new,
                sessions_ipc::sessions_file_new_kind,
                sessions_ipc::sessions_file_delete,
                sessions_ipc::sessions_file_rename,
                sessions_ipc::sessions_file_path,
                sessions_ipc::sessions_task_move,
                sessions_ipc::sessions_task_allow_schedule,
                sessions_ipc::sessions_ref_candidates,
                sessions_ipc::sessions_ref_add,
                sessions_ipc::sessions_search,
                sessions_ipc::sessions_search_cancel,
                notes_ipc::notes_vaults,
                notes_ipc::notes_vault_active,
                notes_ipc::notes_vault_set_active,
                notes_ipc::notes_capture_impact,
                notes_ipc::notes_index_rebuild,
                notes_ipc::notes_note_marks,
                notes_ipc::notes_service_file_names_get,
                notes_ipc::notes_service_file_names_set,
                notes_ipc::notes_hide_service_files_get,
                notes_ipc::notes_hide_service_files_set,
                notes_ipc::notes_include_private_get,
                notes_ipc::notes_include_private_set,
                notes_ipc::notes_embedding_model_get,
                notes_ipc::notes_embedding_model_set,
                notes_ipc::notes_subscribe_search,
                notes_ipc::notes_list,
                notes_ipc::notes_tag_tree,
                notes_ipc::tags_vocabulary,
                notes_ipc::notes_tree,
                notes_ipc::notes_gallery,
                notes_ipc::notes_spaces,
                notes_ipc::notes_space_save,
                notes_ipc::notes_space_touch,
                notes_ipc::notes_space_park,
                notes_ipc::notes_space_validate,
                notes_ipc::notes_space_terms,
                notes_ipc::notes_spaces_restore_defaults,
                notes_ipc::notes_widget,
                notes_ipc::notes_widget_move,
                notes_ipc::notes_create,
                notes_ipc::notes_journal_today,
                notes_ipc::notes_templates,
                notes_ipc::notes_templates_restore_defaults,
                notes_ipc::notes_open,
                notes_ipc::notes_close,
                notes_ipc::notes_buffer_report,
                notes_ipc::notes_save,
                notes_ipc::notes_rename,
                notes_ipc::notes_set_flag,
                notes_ipc::notes_set_fields,
                notes_ipc::notes_set_order,
                notes_ipc::notes_delete_plan,
                notes_ipc::notes_delete,
                notes_ipc::notes_search,
                notes_ipc::notes_link_targets,
                notes_ipc::notes_resolve_link,
                notes_ipc::notes_backlinks,
                notes_ipc::notes_forwardlinks,
                notes_ipc::notes_field_vocabulary,
                notes_ipc::notes_history,
                notes_ipc::notes_diff,
                notes_ipc::notes_mark_read,
                notes_ipc::notes_restore_revision,
                notes_ipc::notes_template_update_preview,
                notes_ipc::notes_template_update_apply,
                notes_ipc::notes_conflicts,
                notes_ipc::notes_resolve_conflict,
                notes_ipc::notes_attachment_paste,
                notes_ipc::notes_attach_sources,
                // Attach from this computer: Rust's own file dialog, no
                // webview-named path (journey E02 S4 security review).
                notes_ipc::notes_attach_pick,
                notes_ipc::notes_attach_targets,
                notes_ipc::notes_body_read,
                notes_ipc::notes_body_write,
                notes_ipc::notes_csv_read,
                notes_ipc::notes_csv_set_cell,
                notes_ipc::notes_table_from_csv,
                notes_ipc::notes_csv_from_table,
                notes_ipc::notes_embed_paths,
                notes_ipc::notes_embed_read,
                notes_ipc::notes_embed_write,
                notes_ipc::notes_capture_draft,
                notes_ipc::notes_subscribe_changes,
                notes_ipc::notes_unsubscribe_changes,
                notes_ipc::notes_subscribe_index,
            ]))
        };
    }

    // The macro takes the builder because `generate_handler!` is generic over the
    // runtime: bound to a bare `let` it has nothing to infer `R` from (E0282).
    // Passing the builder through also keeps the registration itself inside the
    // macro, so it is written once no matter how many platform branches exist.
    #[cfg(desktop)]
    let builder = keeper_with_commands!(
        builder,
        // The notes commands that need a window (the quick-capture panel), a
        // file manager or an opener — the rest of notes is in the shared body
        // since Epic 66. Each has an `Unsupported` twin in `ipc` below.
        notes_ipc::notes_capture_show,
        notes_ipc::notes_capture_hide,
        notes_ipc::notes_capture_open,
        notes_ipc::notes_capture_close,
        notes_ipc::notes_capture_set_locked,
        notes_ipc::notes_capture_set_always_on_top,
        notes_ipc::notes_capture_windows,
        notes_ipc::notes_reveal,
        notes_ipc::notes_open_file,
        // Export (Story 45.21): desktop-only with `notes_ipc::notes_export`
        // itself — a phone has no folder chooser to pick a destination from,
        // and the control is absent there rather than a twin that refuses.
        notes_ipc::notes_export,
        // The Recordings pane's "Reconcile now": the pane itself is
        // desktop-only (the `recording` capability), so there is no twin.
        ipc::recordings_reconcile_now,
        // Settings › Local socket (123.4): desktop only, and absent on a
        // phone (`cfg(desktop)`, m11), so there is no twin.
        wire_ipc::wire_settings_get,
        wire_ipc::wire_settings_set,
        wire_ipc::wire_proposals_subscribe,
        wire_ipc::wire_proposals_unsubscribe,
        wire_ipc::wire_proposal_decide,
        texts_ipc::proposed_text_folders,
        texts_ipc::proposed_texts,
        texts_ipc::proposed_texts_decide,
        texts_ipc::proposed_text_fate,
        texts_ipc::proposed_text_undo,
        // Settings › Background service (E03 S1): desktop only, so there
        // is no twin; `unsupported` off Linux.
        daemon_service::daemon_service_get,
        daemon_service::daemon_service_set,
        // The Graph view and node panels: desktop only, absent on a phone.
        graph_ipc::graph_domains,
        graph_ipc::graph_node,
        graph_ipc::graph_node_of_entry,
        graph_ipc::graph_node_of_note,
        graph_ipc::graph_neighbourhood,
        graph_ipc::graph_collections,
        graph_ipc::graph_suggest,
        graph_ipc::graph_edit,
        graph_ipc::graph_pending,
        graph_ipc::graph_sync_line,
        graph_ipc::graph_intent_dismiss,
        // The river map's Activity and Windows places (JP/AD-7).
        device_facts::device_facts,
        keeper_windows::keeper_windows,
        keeper_windows::keeper_window_show,
    );
    // The commands that touch a window or a file manager have `Unsupported`
    // twins so the handler list is identical on every target and
    // `cargo check --target aarch64-apple-ios` stays green (AD-27, AD-33). The
    // rest of the notes surface is real on a phone since Epic 66; whether it
    // renders is `CapabilitiesVm.notes` (Story 66.4).
    #[cfg(not(desktop))]
    let builder = keeper_with_commands!(
        builder,
        ipc::notes_capture_show,
        ipc::notes_capture_hide,
        ipc::notes_capture_open,
        ipc::notes_capture_close,
        ipc::notes_capture_set_locked,
        ipc::notes_capture_set_always_on_top,
        ipc::notes_capture_windows,
        ipc::notes_reveal,
        ipc::notes_open_file,
    );
    // Window-close (⌘W / red button) hides the main window instead of destroying it
    // (Story 10.3, FR-53): the process keeps every account's `SyncService` and the
    // notification pipeline alive so background behavior is byte-for-byte identical to
    // foreground. A real quit goes through `RunEvent::ExitRequested` (below), not here.
    // Desktop-only: on iOS the OS owns app lifecycle — there is no window close.
    #[cfg(desktop)]
    let builder = builder.on_window_event(|window, event| {
        // Any window: a file dropped on it is one it may attach (D-53).
        attach_files::heard(window.label(), event);
        // Any window: its Core API watches end with it (KD/AD-2).
        if matches!(event, WindowEvent::Destroyed) {
            core_ipc::close_webview(window.label());
        }
        if window.label() == "main" {
            match event {
                WindowEvent::Destroyed => {
                    window_launch::clear_unsaved_files();
                    let _ = window
                        .state::<std::sync::Arc<keeper_core::telemetry::Telemetry>>()
                        .study_stop();
                }
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    // On Linux a hidden keeper with no tray icon could not be
                    // quit, so there closing quits (`platform::desktop::close_hides`)
                    // through the same `ExitRequested` path as the tray's Quit.
                    let desktop = desktop_facts::desktop()
                        .unwrap_or(keeper_core::platform::desktop::Desktop::Mac);
                    if !keeper_core::platform::desktop::close_hides(desktop, tray::present()) {
                        window.app_handle().exit(0);
                        return;
                    }
                    if let Err(error) = window.hide() {
                        tracing::warn!(%error, "could not hide main window on close");
                    }
                }
                // Keeper back in front is one of the things that clear a
                // refusal to listen for the phrase (Epic 65, AD-190): the
                // person allowed the microphone in System Settings and came
                // back. The rule is `keeper_core::voice::should_rearm`; an
                // armed or switched-off phrase costs one probe and nothing
                // else, and the probe runs off this thread.
                WindowEvent::Focused(true) => {
                    voice_ipc::voice_rearm();
                }
                // The voice pill sits on the main window's screen (Story
                // 64.4): a drag onto another display takes it along. Per
                // compositor frame, but `follow` returns on one lock while
                // the pill is hidden, which is nearly always.
                WindowEvent::Moved(_) => voice_window::follow(window.app_handle()),
                _ => {}
            }
            return;
        }
        // A capture window losing focus is when its geometry is written down
        // (Story 45.15, FR-192; the size since Story 46.15). Blur rather than
        // `Moved`/`Resized`, which fire once per compositor frame during a
        // gesture; blur rather than only the close button, because a quit, a
        // crash-free force-quit and a click on another app are all ways a
        // window's last position and size become final without anybody pressing
        // anything.
        //
        // Since Story 48.2 a *locked* window's blur writes nothing: what it
        // reports is keeper's own normalised geometry, and merging that over
        // the row was how a lock followed by one click elsewhere destroyed the
        // size the person had chosen. `geometry_of` reads who produced the
        // geometry along with the geometry, and `remember_placement` refuses
        // it — the rule itself lives in `keeper_core::capture`.
        if matches!(event, WindowEvent::Focused(false))
            && keeper_core::capture::is_capture_label(window.label())
        {
            let app = window.app_handle();
            if let Some(key) = notes_window::key_for_label(window.label()) {
                let live = notes_window::geometry_of(app, &key);
                notes_ipc::remember_placement(
                    app.state::<ipc::AppState>().platform.as_ref(),
                    &key,
                    live,
                );
            }
        }
    });
    #[cfg(not(desktop))]
    let builder = builder.on_window_event(|window, event| {
        // Any window: a file dropped on it is one it may attach (D-53).
        attach_files::heard(window.label(), event);
        // Any window: its Core API watches end with it (KD/AD-2).
        if matches!(event, tauri::WindowEvent::Destroyed) {
            core_ipc::close_webview(window.label());
        }
        if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
            let _ = window
                .state::<std::sync::Arc<keeper_core::telemetry::Telemetry>>()
                .study_stop();
        }
    });
    let app = builder
        .build(context)
        .expect("error while building tauri application");
    // The notification delegate and the token's hooks, before UIKit starts:
    // an action that launches keeper in the background runs no `setup()`
    // (push_ios's module doc).
    #[cfg(target_os = "ios")]
    push_ios::install(app.handle());
    app.run(|app_handle, event| match event {
        // App-quit (⌘Q / native Quit): gracefully stop every account's sync with a
        // bounded wait, then let the process exit. This is the honest-quit
        // guarantee made mechanical — no hidden background process survives a
        // quit. If shutdown exceeds the bound, still exit (log at warn).
        //
        // Quit-while-recording (Story 18.2) warns FIRST: a live session shows a
        // modal OkCancel confirm before anything stops. The plugin's
        // `blocking_show` must never run on this (main) thread — the sheet's
        // completion needs the main runloop the block would freeze — so the
        // confirm is the async twin of blocking: prevent this exit, show the
        // sheet, and have the callback re-request the exit with
        // `QUIT_CONFIRMED` set; the second pass then runs stop → bounded
        // finalize (→ force-kill on timeout) BEFORE the bounded sync shutdown.
        // Cancel simply leaves the app (and recording) running.
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            // iOS never records (the recorder is honestly `Unsupported`), and no
            // phone's page waits to write: the desktop alone holds an exit.
            #[cfg(not(desktop))]
            let _ = (code, api);
            // What the person typed a moment ago is written first.
            #[cfg(desktop)]
            if quitting::hold(app_handle, code) {
                api.prevent_exit();
                return;
            }
            let state = app_handle.state::<ipc::AppState>();
            #[cfg(desktop)]
            {
                let recording_live = ipc::recording_snapshot(&state).state.is_live();
                if let Some(message) = window_launch::quit_confirm_message(recording_live) {
                    if !QUIT_CONFIRMED.load(Ordering::Relaxed) {
                        api.prevent_exit();
                        if QUIT_CONFIRM_IN_FLIGHT.swap(true, Ordering::Relaxed) {
                            // A confirm sheet is already up — never stack a second.
                            return;
                        }
                        // The confirm attaches to the main window as a sheet — raise
                        // the window first so a quit from the tray (window hidden)
                        // shows a visible dialog, never an invisible stuck quit.
                        tray::show_main_window(app_handle);
                        let handle = app_handle.clone();
                        app_handle
                            .dialog()
                            .message(message)
                            .title("Quit keeper?")
                            .buttons(MessageDialogButtons::OkCancel)
                            .show(move |confirmed| {
                                QUIT_CONFIRM_IN_FLIGHT.store(false, Ordering::Relaxed);
                                if confirmed {
                                    QUIT_CONFIRMED.store(true, Ordering::Relaxed);
                                    handle.exit(0);
                                }
                            });
                        return;
                    }
                    if recording_live {
                        // Confirmed quit: graceful stop → await finalize under the
                        // kill-timeout → abort the driver (sidecar force-killed via
                        // `kill_on_drop`) if it hangs. Bounded — quit is never stuck.
                        ipc::finalize_recording_for_quit(&state);
                    }
                }
            }
            // The A2UI surfaces' rows still inside a coalescing window reach
            // the sync target's replica outbox, bounded; its run loop stops
            // (E04 story 1). A store on this device alone has nothing to do.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            a2ui_store::stop_for_quit();
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            wire::stop_search_for_quit();
            // A short, bounded graceful shutdown: `shutdown_all` awaits each
            // account's `sync.stop()`. Bounding it keeps quit responsive even if a
            // network teardown hangs.
            let shutdown = async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    state.accounts.shutdown_all(),
                )
                .await
            };
            if tauri::async_runtime::block_on(shutdown).is_err() {
                tracing::warn!("shutdown_all exceeded the quit bound; exiting anyway");
            }
        }
        // macOS dock-icon click while the window is hidden re-shows + focuses it.
        // Following a notification click (which activates the app), this is the
        // coarse click-through seam (Story 10.4, Option B): summon+focus, then emit a
        // navigate event derived from the KIND of the last recorded notification
        // target so the webview lands on the Inbox (Message) or Bridges (Bridge)
        // view. The kept notification backend has NO per-notification click callback,
        // so this is deliberately coarse — never exact-message routing (deferred to
        // Epic 11).
        //
        // The phone came back to the foreground (`willEnterForeground` on
        // iOS; never at launch, which keeps AD-169's "keeper never arms
        // itself"): if the phrase is switched on and its refusal has
        // cleared — the microphone allowed under Settings > keeper, a
        // language downloaded — it is armed again (Epic 65, AD-190).
        // The desktop's equivalent is the main window's focus, above.
        //
        // On Android the same rule runs from the voice port itself
        // (`voice_android`, 98.4): keeper back in front — and at launch, as
        // the iPhone's first `Resumed` does — re-reads the device, and the
        // facts arriving with keeper in front call `voice_rearm`, so the
        // arm never runs on facts the return has not read yet.
        tauri::RunEvent::Resumed => {
            #[cfg(not(target_os = "android"))]
            voice_ipc::voice_rearm();
            // A Live Activity can be requested only with keeper in
            // front (Story 65.5): one refused while it was not — the
            // eight-hour renew, an arm from the port's own resume — is
            // requested now.
            #[cfg(target_os = "ios")]
            voice_island::resumed();
            #[cfg(target_os = "ios")]
            voice_notify::resumed();
            // The phone's drives refresh on foreground (Epic 66, NFR-57).
            #[cfg(not(desktop))]
            files_phone::phone_files_all(app_handle, "foreground");
        }
        // `RunEvent::Reopen` is an Apple-platform variant (there is no dock on
        // Linux/Windows), so this arm is gated on macOS specifically rather than on
        // `desktop` — the wider gate does not compile on the Linux desktop target.
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => {
            tray::show_main_window(app_handle);
            ipc::emit_notify_navigate(app_handle);
        }
        _ => {}
    });
}
