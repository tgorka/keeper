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
#[cfg(target_os = "linux")]
mod activation;
// The app's side of `keeper_agent`'s vault port (AD-367): the sessions
// board's writes into a notes vault, desktop-only.
mod agent_ports;
mod build_identity;
mod debug_log;
// How this desktop names and binds things, and the Linux session's answers
// (Lane L): every target, `None`/no-op off the desktop.
mod desktop_facts;
// Unprivileged startup disk-encryption check (Story 8.2, E08-REQ-02): desktop
// only, spawned away from the path to the first window; phones need none.
mod disk_encryption;
mod failure_notice;
// What closing keeper costs a person, window by window, and the texts of files nobody
// saved, which it does not cost them; and whose they are. Every target.
mod authors;
mod close_work;
mod kept_texts;
#[cfg(desktop)]
#[cfg(target_os = "macos")]
mod pdf_export;
#[cfg(desktop)]
mod web_process_recovery;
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
// An iPhone's copies of the files a person picks: taken, and let go once keeper has their bytes.
mod picked_ipc;
// When a phone runs such a round by itself: its link came, or came back.
mod phone_wakes;
// What a phone lends keeper's core, which binds the files module to its domains
// (D-108).
mod phone_core;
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
mod macos_version;
mod media_protocol;
#[cfg(desktop)]
mod menu;
// The `keeper-note://` asset scheme (AD-59). Every target since Epic 66: a
// vault is a synced folder, and the phone has folder sync now (AD-198).
mod note_protocol;
#[cfg(all(test, target_os = "linux"))]
mod playback_tests;
// The notes surface. The module links everywhere; what needs a window, the
// tray or a file manager is `#[cfg(desktop)]` inside it, with `Unsupported`
// twins in `ipc` so the handler list is identical on every target. Whether
// the phone *renders* notes is `CapabilitiesVm.notes` — Story 66.4's.
mod notes_ipc;
mod notes_nodes;
mod notes_vault;
#[cfg(desktop)]
mod notes_window;
mod notify_permission;
// The organisation's model set from the general domain (story 121.3): the
// fetch's composition, outside the scanned `transcribe*.rs`/`voice*.rs`.
mod org_models;
// The model providers notes search asks (Story 108.3a): every target.
mod providers_ipc;
#[cfg(desktop)]
mod quitting;
// Dictation on Linux: the microphone for as long as a person speaks a draft (story 2.7).
mod dictation_ipc;
// Audio recording as the river map asks for it: setup, start, pause, resume.
mod recording_audio;
// The `keeper-recording://` asset scheme (Story 42.4). Desktop-only for the same
// reason `note_protocol` is: it serves the recordings a desktop records into,
// embedded in notes a desktop syncs.
mod home_choose_ipc;
mod promote_ipc;
#[cfg(desktop)]
mod recording_protocol;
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
mod unfinished_recordings;
// The voice port's platform implementations: iOS (Story 62.4, AD-165–AD-167),
// macOS (Story 63.4, AD-175) and Android (Epic 98, story 98.4, AD-414) — the
// only places the speech frameworks are reached, and the only voice code that
// is target-specific. Every other target answers `unsupported` through
// `voice_ipc`'s absent port, so the command list stays identical.
// Android secret store: compiled on Android and under `cfg(test)` so its
// format and AEAD tests run on Linux without linking into desktop/iOS builds.
#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "android", test))]
mod secret_file;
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
// The wet stroke in front of a Keeperbook page (story 4.2, KB/AD-16): the
// Rust half of the Android layer, and the command the page asks it through —
// on every target, answering "no layer" off Android.
#[cfg(target_os = "android")]
mod ink_android;
// The one start `reqwest`'s certificate verifier needs on Android, before the
// first HTTPS call (story 4.2).
#[cfg(target_os = "android")]
mod tls_android;
#[cfg(target_os = "android")]
mod voice_android;
// How long the phrase is listened for without the person; the rule is
// `keeper_recordings::voice::away`.
#[cfg(target_os = "macos")]
mod mac_session;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod voice_away;
#[cfg(target_os = "ios")]
mod voice_ios;
mod wet_ink_ipc;
// What the page asks of the Android around it, and the commands it asks with.
#[cfg(target_os = "android")]
mod page_android;
mod page_ipc;
// The island (Story 65.5, AD-194): the Live Activity that shows the phone's
// ear on the lock screen and in the Dynamic Island. iOS-only, like the port
// it mirrors; the decision is `keeper_recordings::voice::island`.
#[cfg(target_os = "ios")]
mod voice_island;
// The lock-screen banner (Story 67.2, AD-207): the local notification every
// free-team build has; decision in keeper_recordings::voice::banner.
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
// `window.show` delivery to keeper's main window (CV/AD-7).
mod window_show_ipc;
// The logs of the person's devices, for keeper's app window alone (D-94).
mod log_ipc;
// A node of the river map in its own keeper window (journey E02 S4, RJ/AD-8):
// its label, its admission to the Core API and `journey_open_window`.
mod journey_window;
// The companion window's native opener (CO/AD-4): `companion_open`, answering
// only whether it opened, and what keeps the window (CO/AD-8), on macOS and
// Linux, where keeper's core hosts the companion.
mod companion_ipc;
mod companion_needs;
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
mod journey_history;
mod journey_places;
// keeper's open windows and what this device uses, for the river map's Windows
// and Activity places (JP/AD-7): the desktop's, so a phone has neither command.
#[cfg(desktop)]
mod device_facts;
#[cfg(desktop)]
mod device_source_ipc;
#[cfg(desktop)]
mod keeper_windows;
// The window itself: this program in a process of its own, which `main` asks
// about before anything of keeper's or Tauri's exists.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use keeper_companion_host::companion_process;
// Modular Tauri IPC command dispatchers, one file per feature domain.
mod commands;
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
// Standalone unlock window process on Linux (Story 2.5, E02-REQ-23..26).
#[cfg(target_os = "linux")]
pub mod unlock_mode;
// Window-local lock state and Story 2.6 polkit seam (E02-REQ-26, Q3 Option B).
mod window_lock;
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

use tauri::Manager;
#[cfg(desktop)]
use tauri::WindowEvent;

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
        if let Ok(data_dir) = platform.data_dir() {
            let hosts = account_ipc::device_hosts(platform);
            let facts = keeper_hq_client::drive_settings::boot_device_facts(
                &data_dir,
                &hosts.name,
                account_ipc::device_class(),
            );
            keeper_hq_client::drive_settings::install_cached_at_boot(&data_dir, &facts);
        }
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

/// Whether anything of protection stands in the data directory (D-118). keeper
/// has no key yet: what is closed stays closed, and nothing is made anew. Built
/// with another SQLite, or where the directory cannot be read, keeper does not
/// start.
#[cfg_attr(any(target_os = "macos", target_os = "linux"), allow(dead_code))]
pub(crate) fn tell_how_the_data_stands(
    untold: Result<keeper_keyed::Untold, keeper_keyed::Failed>,
    data_dir: Option<std::path::PathBuf>,
) -> keeper_keyed::ProtectionStanding {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    const CORE: &[&str] = keeper_daemon::state::CORE;
    // A phone has no socket and no store beside it.
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    const CORE: &[&str] = &["keeper.db"];
    // Without a data directory no store of keeper's opens at all.
    let device = data_dir.map(|dir| keeper_keyed::Device::new(dir, CORE).with_store_scan());
    match untold.and_then(|untold| untold.without_a_key(device.as_slice())) {
        Ok(keeper_keyed::Standing::Nothing) => keeper_keyed::ProtectionStanding::Never,
        Ok(_) => match device.as_ref().map(keeper_keyed::inspect) {
            Some(keeper_keyed::ProtectionStanding::Locked) => {
                keeper_keyed::ProtectionStanding::Locked
            }
            _ => keeper_keyed::ProtectionStanding::Recovery,
        },
        Err(error) => {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                launch::say(|| tracing::error!("{error}"));
                std::process::exit(1);
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            panic!("{error}");
        }
    }
}

/// How this process was started (story E02 S3, KD/AD-7, story 2.5).
pub enum Mode {
    /// From a launcher, the Dock or a link: the launcher path decides
    /// whether `keeperd` opens keeper's window or this app hosts keeper's
    /// core.
    Launch,
    /// By `keeperd`, with one end of a socket pair (`shell_fd::adopt_mode`)
    /// and, on a protected installation, the one-shot derived-key pipe
    /// (`KEEPER_SHELL_KEY_FD`).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Shell {
        pair: std::os::fd::OwnedFd,
        keys: Option<std::os::fd::OwnedFd>,
    },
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

/// Decide protection standing, unlock `keeper-keyed` + `keeper-sealed` for a
/// protected `Mode::Shell` (BEFORE `AppState::new()`), install the sealed port
/// side once per process, and resolve hosting (`E02-REQ-14`, `E02-REQ-25`,
/// `E02-REQ-26`, `INV-2`, `INV-6`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn boot_desktop_protection_and_host(
    untold: Result<keeper_keyed::Untold, keeper_keyed::Failed>,
    mode: Mode,
) -> Hosted {
    use keeper_core::platform::Platform as _;

    let data_dir = ipc::DesktopPlatform.data_dir().ok();
    let device = data_dir
        .as_ref()
        .map(|dir| keeper_keyed::Device::new(dir, keeper_daemon::state::CORE).with_store_scan());
    let standing = device.as_ref().map_or(
        keeper_keyed::ProtectionStanding::Never,
        keeper_keyed::inspect,
    );

    if standing == keeper_keyed::ProtectionStanding::Never {
        // Hard requirement #2: fail closed if an unexpected key pipe arrived in `Never` mode.
        if matches!(&mode, Mode::Shell { keys: Some(_), .. }) {
            launch::say(|| {
                tracing::error!(
                    "KEEPER_SHELL_KEY_FD was handed to an unprotected installation; refusing to start"
                );
            });
            return Hosted::Exit(1);
        }
        match untold.and_then(|u| u.never_protected()) {
            Ok(()) => {}
            Err(error) => {
                launch::say(|| tracing::error!("{error}"));
                return Hosted::Exit(1);
            }
        }
        keeper_ports::sealed::install_plain();
        wire::prepare_data_dir();
        return hosting(mode, standing);
    }

    // Protected installation (`Locked` or `Recovery`).
    match mode {
        Mode::Shell { pair, keys } => {
            let Some(data_dir) = data_dir else {
                launch::say(|| tracing::error!("keeper's window cannot name its data directory"));
                return Hosted::Exit(1);
            };
            let Some(device) = device else {
                return Hosted::Exit(1);
            };
            #[cfg(target_os = "linux")]
            {
                if standing != keeper_keyed::ProtectionStanding::Locked {
                    let sentence = keeper_wire_api::sentence(
                        keeper_wire_api::Code::Unavailable,
                        keeper_wire_api::STATE_RECOVERY,
                    );
                    launch::say(|| {
                        tracing::error!(
                            reason = keeper_wire_api::STATE_RECOVERY,
                            "keeper's window cannot open in recovery state: {sentence}"
                        );
                    });
                    return Hosted::Exit(1);
                }
                let Some(key_fd) = keys else {
                    let sentence = keeper_wire_api::sentence(
                        keeper_wire_api::Code::Unavailable,
                        keeper_wire_api::STATE_LOCKED,
                    );
                    launch::say(|| {
                        tracing::error!(
                            reason = keeper_wire_api::STATE_LOCKED,
                            "keeper's window cannot open without derived keys: {sentence}"
                        );
                    });
                    return Hosted::Exit(1);
                };
                let keyed = match untold.and_then(|u| u.locked(&device)) {
                    Ok(keyed) => keyed,
                    Err(error) => {
                        launch::say(|| tracing::error!("{error}"));
                        return Hosted::Exit(1);
                    }
                };
                let sealed = std::sync::Arc::new(keeper_sealed::SealedPort::locked());
                keeper_ports::sealed::install_side(std::sync::Arc::clone(&sealed)
                    as std::sync::Arc<dyn keeper_ports::sealed::SmallFiles>);

                // Decode `WindowKeysBundle` and unlock SQLite + SealedPort BEFORE
                // `AppState::new()` (`E02-REQ-25`).
                let mut pipe = std::fs::File::from(key_fd);
                let bundle = match keeper_key::WindowKeysBundle::read_from(&mut pipe) {
                    Ok(bundle) => bundle,
                    Err(error) => {
                        launch::say(|| {
                            tracing::error!(%error, "keeper's window key bundle was invalid");
                        });
                        return Hosted::Exit(1);
                    }
                };
                drop(pipe);
                let (starts_locked, db_key, sealing_keys) = match bundle.into_keys() {
                    Ok(parts) => parts,
                    Err(error) => {
                        launch::say(|| {
                            tracing::error!(%error, "keeper's window key bundle keys were invalid");
                        });
                        return Hosted::Exit(1);
                    }
                };
                let sql_key = match keeper_keyed::Key::raw(db_key.raw()) {
                    Ok(key) => key,
                    Err(error) => {
                        launch::say(|| {
                            tracing::error!(%error, "keeper's window database key was invalid");
                        });
                        return Hosted::Exit(1);
                    }
                };
                if let Err(error) = keyed.unlock(sql_key, keeper_keyed::Core::MustBeThere) {
                    launch::say(|| {
                        tracing::error!(%error, "keeper's window could not unlock its databases");
                    });
                    return Hosted::Exit(1);
                }
                if let Err(error) = sealed.unlock_keys(sealing_keys) {
                    keyed.lock();
                    launch::say(|| {
                        tracing::error!(%error, "keeper's window could not unlock its sealed files");
                    });
                    return Hosted::Exit(1);
                }
                shell_mode::store_protection_handles(keyed, sealed);
                if starts_locked {
                    window_lock::set_locked(
                        true,
                        Some(window_lock::WindowLockReason::StartedLocked),
                    );
                }
                match shell_mode::enter(&data_dir, pair) {
                    Ok(()) => Hosted::Build,
                    Err(shell_mode::EnterError::Held(sentence)) => {
                        shell_mode::wipe_protection_keys();
                        launch::say(|| {
                            tracing::error!("keeper's window is open already: {sentence}");
                        });
                        Hosted::Exit(3)
                    }
                    Err(shell_mode::EnterError::Other(sentence)) => {
                        shell_mode::wipe_protection_keys();
                        launch::say(|| tracing::error!("keeper's window cannot open: {sentence}"));
                        Hosted::Exit(1)
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (pair, keys, device, untold, data_dir);
                let reason = match standing {
                    keeper_keyed::ProtectionStanding::Locked => keeper_wire_api::STATE_LOCKED,
                    keeper_keyed::ProtectionStanding::Recovery => keeper_wire_api::STATE_RECOVERY,
                    keeper_keyed::ProtectionStanding::Never => keeper_wire_api::STATE_LOCKED,
                };
                let sentence =
                    keeper_wire_api::sentence(keeper_wire_api::Code::Unavailable, reason);
                launch::say(|| {
                    tracing::error!(
                        reason,
                        "keeper's window cannot open without a key: {sentence}"
                    );
                });
                Hosted::Exit(1)
            }
        }
        Mode::Launch => {
            if let Err(error) = untold.and_then(|u| u.without_a_key(device.as_slice())) {
                launch::say(|| tracing::error!("{error}"));
                return Hosted::Exit(1);
            }
            keeper_ports::sealed::install_side(std::sync::Arc::new(
                keeper_sealed::SealedPort::locked(),
            ));
            hosting(Mode::Launch, standing)
        }
    }
}

/// Decide who hosts keeper's core, before anything opens the data
/// directory: `keeperd`'s window takes `shell.lock`; a launch runs the
/// launcher path (`launch::decide_for`). When protection stands (`Locked` or
/// `Recovery`), neither path embeds or opens a protected store without a key
/// (D-118, E02-REQ-14, E02-REQ-15, INV-6).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hosting(mode: Mode, standing: keeper_keyed::ProtectionStanding) -> Hosted {
    use keeper_core::platform::Platform as _;
    let Ok(data_dir) = ipc::DesktopPlatform.data_dir() else {
        // A window keeperd started never becomes the core's host.
        if matches!(mode, Mode::Shell { .. }) {
            launch::say(|| tracing::error!("keeper's window cannot name its data directory"));
            return Hosted::Exit(1);
        }
        return Hosted::Build;
    };
    match mode {
        Mode::Shell { pair, .. } => {
            if standing != keeper_keyed::ProtectionStanding::Never {
                let reason = match standing {
                    keeper_keyed::ProtectionStanding::Locked => keeper_wire_api::STATE_LOCKED,
                    keeper_keyed::ProtectionStanding::Recovery => keeper_wire_api::STATE_RECOVERY,
                    keeper_keyed::ProtectionStanding::Never => keeper_wire_api::STATE_LOCKED,
                };
                let sentence =
                    keeper_wire_api::sentence(keeper_wire_api::Code::Unavailable, reason);
                launch::say(|| {
                    tracing::error!(
                        reason,
                        "keeper's window cannot open without a key: {sentence}"
                    );
                });
                return Hosted::Exit(1);
            }
            match shell_mode::enter(&data_dir, pair) {
                Ok(()) => Hosted::Build,
                Err(shell_mode::EnterError::Held(sentence)) => {
                    launch::say(|| tracing::error!("keeper's window is open already: {sentence}"));
                    Hosted::Exit(3)
                }
                Err(shell_mode::EnterError::Other(sentence)) => {
                    launch::say(|| tracing::error!("keeper's window cannot open: {sentence}"));
                    Hosted::Exit(1)
                }
            }
        }
        Mode::Launch => match launch::decide_for(&data_dir, standing) {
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
    // No database file opens until `tell_how_the_data_stands` (D-118). A phone
    // begins and tells in `AppState::new`, which decides its data directory.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let untold = keeper_keyed::begin();
    let context = tauri::generate_context!();
    // Protection + daemon hosting first (D-118, E02-REQ-14, E02-REQ-25, INV-6):
    // inspect latch, envelope and stores, adopt & verify `WindowKeysBundle`
    // (when `Mode::Shell` on protected Linux) and unlock `keeper-keyed` +
    // `keeper-sealed` BEFORE creating `AppState::new()` or `tauri::Builder`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    match boot_desktop_protection_and_host(untold, mode) {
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
    // Automatic reload + close_work cleanup when a Linux WebKitGTK renderer
    // terminates unexpectedly (`web-process-terminated`).
    #[cfg(target_os = "linux")]
    let builder = builder.plugin(web_process_recovery::plugin());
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
    // The wet stroke's layer in front of a Keeperbook page (story 4.2).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(ink_android::plugin());
    // What the page asks of the Android around it.
    #[cfg(target_os = "android")]
    let builder = builder.plugin(page_android::plugin());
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
            if window_lock::is_locked() {
                responder.respond(window_lock::locked_protocol_response());
                return;
            }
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
            if window_lock::is_locked() {
                responder.respond(window_lock::locked_protocol_response());
                return;
            }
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
            if window_lock::is_locked() {
                responder.respond(window_lock::locked_protocol_response());
                return;
            }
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
            if window_lock::is_locked() {
                responder.respond(window_lock::locked_protocol_response());
                return;
            }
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
            if window_lock::is_locked() {
                responder.respond(window_lock::locked_protocol_response());
                return;
            }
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
            if window_lock::is_locked() {
                responder.respond(window_lock::locked_protocol_response());
                return;
            }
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
            // Before the main window is drawn, and so before anything else.
            #[cfg(target_os = "linux")]
            companion_window::prepare(app.handle());
            #[cfg(all(desktop, unix))]
            quitting::follow_signals(app.handle());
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
                // Record the app handle and data dir for lazy voice boot
                // (Epic 63/65/67): does no SQLite reads, port initialisation,
                // or availability probing on `.setup()`'s main thread. The
                // persisted locale, stop phrase, and turn models seed lazily
                // and idempotently on the first voice command, trigger, or
                // armed re-arm.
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
            // Whose texts the windows hold, and may be offered.
            match app.state::<ipc::AppState>().platform.data_dir() {
                Ok(dir) => hq_ipc::follow_who(dir),
                Err(error) => tracing::error!(%error, "nobody can be told whose texts are whose"),
            }
            // Its files answer keeper's window as on a laptop (D-108).
            #[cfg(not(desktop))]
            phone_core::start(app.handle());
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
            // Register the voice pill manager before deep links are routed so a
            // cold-launch `keeper://voice/talk` URL can lazily build the pill
            // window on demand; with default settings (`hotkey.voice` unset and
            // wake disabled) no `voice` WebView is created during `.setup()`.
            #[cfg(desktop)]
            voice_window::install(app.handle());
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
                menu::watch_menu(app.handle().clone());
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
            // keeper can ask for the permission to (`notify_permission`).
            ipc::set_notify_app_handle(app.handle().clone());
            // Every transcript write is announced on `keeper://transcript-written`
            // (AD-357), so open media blocks and viewers read it again.
            transcribe_ipc::install(app.handle());
            #[cfg(target_os = "ios")]
            voice_notify::install(app.handle());
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            voice_away::begin();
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

            notify_permission::at_start(app.handle());
            #[cfg(desktop)]
            disk_encryption::start(app.handle());

            // What earlier connections' companion windows left on disk, where
            // it could not go when it was to (CO/AD-8): nothing uses it, and it
            // goes now if it can. The one in use stays.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    companion_window::tidy(&handle).await;
                });
                // An agent that needs the person says so.
                companion_needs::start(app.handle().clone());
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
            // the way back to the screen (`lifecycle`) and when a link comes
            // back (`phone_wakes`) — a battery is not a wall socket.
            #[cfg(target_os = "ios")]
            if let Ok(data_dir) = app.state::<ipc::AppState>().platform.data_dir() {
                picked_ipc::begin(&data_dir);
            }
            #[cfg(not(desktop))]
            files_phone::begin(app.handle());

            // Seed initial top-level focus state once so a desktop launch onto an
            // inactive workspace slows idle background `graph.notes` polling
            // without waiting for a first focus transition.
            #[cfg(desktop)]
            {
                let windows = app.webview_windows();
                let mut any_error = false;
                let mut focused = Vec::new();
                for (label, window) in &windows {
                    match window.is_focused() {
                        Ok(true) => focused.push(label.clone()),
                        Ok(false) => {}
                        Err(_) => any_error = true,
                    }
                }
                if windows.is_empty() || !any_error || !focused.is_empty() {
                    keeper_windows::seed_focus(&focused);
                }
            }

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
    // call registered. Domain dispatchers live under `src/commands/` and are
    // composed by `commands::dispatch` behind `window_gate::gated`, keeping
    // platform-conditional commands inside their own domain module without ever
    // reassigning the handler. `exactly_one_invoke_handler_is_registered`
    // (ipc.rs) fails the build if a second registration is ever added back.
    let builder = builder.invoke_handler(window_gate::gated(commands::dispatch));
    // Window-close (⌘W / red button) hides the main window instead of destroying it
    // (Story 10.3, FR-53): the process keeps every account's `SyncService` and the
    // notification pipeline alive so background behavior is byte-for-byte identical to
    // foreground. A real quit goes through `RunEvent::ExitRequested` (below), not here.
    // Desktop-only: on iOS the OS owns app lifecycle — there is no window close.
    #[cfg(desktop)]
    let builder = builder.on_window_event(|window, event| {
        // Any window: a file dropped on it is one it may attach (D-53).
        attach_files::heard(window.label(), event);
        // Any window: dictation ends with it, or when it is closed out of sight.
        dictation_ipc::window_event(window.label(), event);
        // Any window: track top-level focus in the window shell so idle
        // background subsystems slow down while unfocused and refresh on return.
        match event {
            WindowEvent::Focused(focused) => {
                keeper_windows::note_focus(window.label(), *focused);
            }
            WindowEvent::Destroyed => {
                keeper_windows::note_focus(window.label(), false);
            }
            _ => {}
        }
        // Any window: its Core API watches end with it (KD/AD-2).
        if matches!(event, WindowEvent::Destroyed) {
            core_ipc::close_webview(window.label());
            close_work::gone(window.label());
            #[cfg(target_os = "linux")]
            web_process_recovery::window_destroyed(window.label());
        }
        if window.label() == "main" {
            match event {
                WindowEvent::Destroyed => {
                    let _ = window
                        .state::<std::sync::Arc<keeper_telemetry::Telemetry>>()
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
                    } else {
                        keeper_windows::note_focus(window.label(), false);
                    }
                }
                // Keeper back in front is one of the things that clear a
                // refusal to listen for the phrase (Epic 65, AD-190): the
                // person allowed the microphone in System Settings and came
                // back. The rule is `keeper_recordings::voice::should_rearm`; an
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
                .state::<std::sync::Arc<keeper_telemetry::Telemetry>>()
                .study_stop();
        }
        // keeper is active: that settles that it is back, and a Live Activity can be
        // requested only now (Story 65.5).
        #[cfg(target_os = "ios")]
        if window.label() == "main" && matches!(event, tauri::WindowEvent::Focused(true)) {
            voice_away::look();
            voice_island::resumed();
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
        // A desktop's quit is `quitting`'s, whole: this exit waits until everything was
        // put away, off this thread, and is asked for again.
        #[cfg(desktop)]
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            quitting::exit_requested(app_handle, code, &api);
        }
        // A phone asks nobody and records nothing; its accounts' syncs end, bounded.
        #[cfg(not(desktop))]
        tauri::RunEvent::ExitRequested { .. } => {
            let state = app_handle.state::<ipc::AppState>();
            let within = std::time::Duration::from_secs(3);
            let shutdown =
                async { tokio::time::timeout(within, state.accounts.shutdown_all()).await };
            if tauri::async_runtime::block_on(shutdown).is_err() {
                tracing::warn!("shutdown_all exceeded the quit bound; exiting anyway");
            }
        }
        // The last of every end: after the exit above, and by itself for a
        // Mac's own Quit (⌘Q, the menu, the dock), which asks for no exit.
        tauri::RunEvent::Exit => {
            #[cfg(desktop)]
            quitting::exiting(app_handle);
            hq_ipc::settle_for_quit();
            // Before the keys go: noting the end opens the files' databases once more.
            #[cfg(desktop)]
            files_ipc::end_whole_for_quit();
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            shell_mode::wipe_protection_keys();
            // Android's own libraries do not survive an ordinary exit beside
            // the UI thread that still runs in them.
            #[cfg(target_os = "android")]
            android::end_process();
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
        // What the runtime sends here on a phone is the start alone, once; the way
        // back to the screen comes from the page (`lifecycle::came_back`). If the
        // phrase is switched on and nothing refuses it, it is armed (Epic 65,
        // AD-190). The desktop's equivalent is the main window's focus, above.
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
            // An open live page finds its file again, which the server closes
            // after five minutes without it (D-108).
            #[cfg(not(desktop))]
            phone_core::resumed();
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

/// Environment variable controlling WebKitGTK 2.54+ Skia GPU MSAA sample count.
#[cfg(target_os = "linux")]
const WEBKIT_SKIA_MSAA_SAMPLE_COUNT: &str = "WEBKIT_SKIA_MSAA_SAMPLE_COUNT";

#[cfg(target_os = "linux")]
fn linux_webkit_msaa_default(current: Option<&std::ffi::OsStr>) -> Option<&'static str> {
    if current.is_none() {
        Some("0")
    } else {
        None
    }
}

/// Apply Linux WebKitGTK Skia defaults before any thread or webview spawns.
///
/// WebKitGTK 2.54+'s Skia Ganesh GPU backend defaults to 4× MSAA render targets,
/// which causes severe main-thread CPU and GPU/Mesa stalls (100–200 ms spikes on
/// HiDPI displays) while Skia's analytical coverage AA remains active at sample
/// count 0. Respects any explicit user override of `WEBKIT_SKIA_MSAA_SAMPLE_COUNT`.
#[cfg(target_os = "linux")]
pub fn configure_linux_webkit_env() {
    if let Some(value) =
        linux_webkit_msaa_default(std::env::var_os(WEBKIT_SKIA_MSAA_SAMPLE_COUNT).as_deref())
    {
        std::env::set_var(WEBKIT_SKIA_MSAA_SAMPLE_COUNT, value);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_webkit_env_tests {
    use super::linux_webkit_msaa_default;
    use std::ffi::OsStr;

    #[test]
    fn defaults_skia_msaa_sample_count_to_zero_when_unset() {
        assert_eq!(linux_webkit_msaa_default(None), Some("0"));
    }

    #[test]
    fn respects_explicit_skia_msaa_sample_count_override() {
        assert_eq!(linux_webkit_msaa_default(Some(OsStr::new("4"))), None);
        assert_eq!(linux_webkit_msaa_default(Some(OsStr::new("0"))), None);
        assert_eq!(linux_webkit_msaa_default(Some(OsStr::new(""))), None);
    }
}
