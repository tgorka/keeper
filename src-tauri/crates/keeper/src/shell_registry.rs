//! What the app's modules add to the interface (story 124.1; MA/AD-9,
//! FR-E124-1 to FR-E124-4).
//!
//! CI's macOS `Rust (fmt, clippy, test)` job, the iOS compile check and the
//! Android compile gate this file's other targets; CI's `Rust (Linux: the
//! app shell)` job builds and tests it on Linux. `keeper-cli`'s tests run the
//! same runtime calls (the start check, `shell_registry()`, the committed
//! snapshot).
//!
//! The app composes its runtime once, in `run()`, before any window exists,
//! on every target that has a webview: the `app` module, whose contributions
//! are today's views, settings and panel kinds, and the `files` module,
//! which hosts Files' header slot (story 123.7; no domain is bound here).
//! On macOS and Linux, when this process opens the data directory's one
//! A2UI store (`crate::a2ui_store::will_open`, A2UI/AD-12), the `a2ui`
//! module too, over the store's slot (`A2uiModule::opening`): the store
//! opens after this composition, in the lock holder's wire task (possibly
//! waiting for the sync target's link, E04 story 1), and the module reaches
//! it once it does. It
//! contributes the `a2ui` panel kind (A2UI/AD-13), and this composition's
//! [`LocalDispatcher`] ([`local`]) serves the shell's `a2ui_call` and
//! `a2ui_subscribe` as the person. `graph` is hosted on the desktop by the
//! local socket's own composition (story 123.3) and adds nothing to the
//! interface (F15). So the registry is the desktop's on macOS and Linux —
//! `catalogue/shell-registry.json` — and a phone's lacks the `a2ui` kind
//! (iOS and Android link no A2UI crate). The start check refuses a
//! contributed action that takes one of `palette_actions()`' ids; a refusal
//! stops keeper.

use std::sync::{Arc, OnceLock};

use keeper_core::palette::palette_actions;
use keeper_core::vm::{CapabilitiesVm, IpcError, IpcErrorCode, PaletteActionVm};
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime, StartError};
use keeper_runtime_api::{ActionContribution, CapabilityFlag, Module, ShellRegistryVm};
use sha2::{Digest as _, Sha256};

/// The one committed catalogue snapshot (SR-20), as keeper-cli embeds it.
const SNAPSHOT: &[u8] = include_bytes!("../../../../catalogue/snapshot.json");

/// The runtime composed at start.
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// That runtime's local dispatcher: the person's calls, `a2ui_call` and
/// `a2ui_subscribe`'s (A2UI/AD-12).
static LOCAL: OnceLock<LocalDispatcher> = OnceLock::new();

/// The modules the app lists for its interface, in order: `a2ui` is the
/// `a2ui` module over the process's one store, when this process opens it
/// (macOS and Linux; a phone links no A2UI crate and passes `None`).
fn modules(a2ui: Option<Arc<dyn Module>>) -> Vec<Arc<dyn Module>> {
    let mut modules: Vec<Arc<dyn Module>> = vec![
        keeper_runtime::app_module(),
        Arc::new(keeper_files::module::FilesModule::new(Vec::new())),
    ];
    modules.extend(a2ui);
    modules
}

/// The `a2ui` module over the store this process opens after the start,
/// if it opens one: it answers `UNAVAILABLE` until the store is open.
fn a2ui_module() -> Option<Arc<dyn Module>> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        crate::a2ui_store::will_open().then(|| {
            Arc::new(keeper_a2ui::A2uiModule::opening(crate::a2ui_store::slot())) as Arc<dyn Module>
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Build the app's runtime: the start check over every listed module's
/// operations and contributions, with keeper's own action ids reserved.
fn compose(a2ui: Option<Arc<dyn Module>>) -> Result<(Runtime, LocalDispatcher), StartError> {
    let info = AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        build: option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned(),
        snapshot_digest: format!("{:x}", Sha256::digest(SNAPSHOT)),
        domains: Vec::new(),
        reserved_actions: palette_actions()
            .into_iter()
            .map(|action| action.id)
            .collect(),
    };
    Runtime::build(info, modules(a2ui))
}

/// Compose the runtime once, at start, before the A2UI store opens (its
/// module reaches it through the store's slot). `Err`: a module's
/// declaration is malformed, and keeper must not open.
pub(crate) fn start() -> Result<(), StartError> {
    let (runtime, local) = compose(a2ui_module())?;
    // A second call keeps the first runtime: the composition is fixed per
    // binary.
    if RUNTIME.set(runtime).is_ok() {
        let _ = LOCAL.set(local);
    }
    Ok(())
}

/// The registry composition's local dispatcher, once [`start`] has run: the
/// person's door to the modules it lists (the shell's `a2ui_*` commands).
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux")),
    allow(dead_code, reason = "only the macOS and Linux a2ui commands call it")
)]
pub(crate) fn local() -> Option<LocalDispatcher> {
    LOCAL.get().cloned()
}

/// The registry view model of the app's own composition: what the present
/// modules add to the interface, in host order, with each condition for the
/// frontend to evaluate against the live capability mirror.
#[tauri::command]
pub fn shell_registry() -> Result<ShellRegistryVm, IpcError> {
    RUNTIME
        .get()
        .map(Runtime::shell_registry)
        .ok_or_else(|| IpcError {
            code: IpcErrorCode::Internal,
            message: "keeper's modules have not started".to_owned(),
            account_id: None,
            retriable: false,
        })
}

/// The contributed actions whose condition holds against `capabilities`
/// (the facts the `capabilities` command answers with) and this build's
/// tier, as the palette registry's rows. Evaluated per call: the palette per
/// query, the cheat sheet per opening, the menu when it is built. The tray
/// takes none (A-15).
pub(crate) fn present_actions(capabilities: &CapabilitiesVm) -> Vec<PaletteActionVm> {
    RUNTIME.get().map_or_else(Vec::new, |runtime| {
        present(runtime.actions(), capabilities, cfg!(desktop))
    })
}

/// The actions of `actions` whose condition holds, in order.
fn present(
    actions: Vec<&'static ActionContribution>,
    capabilities: &CapabilitiesVm,
    desktop: bool,
) -> Vec<PaletteActionVm> {
    actions
        .into_iter()
        .filter(|action| {
            action
                .condition
                .holds(|flag| flag_of(capabilities, flag), desktop)
        })
        .map(|action| PaletteActionVm {
            id: action.id.to_owned(),
            title: action.title.to_owned(),
            category: action.category.to_owned(),
            keywords: action.keywords.iter().map(|&k| k.to_owned()).collect(),
            shortcut: action.shortcut.map(str::to_owned),
            requires_open_chat: action.requires_open_chat,
            // A condition stands in for the recording gate.
            requires_recording: false,
            toggle_group: action.toggle_group.map(str::to_owned),
        })
        .collect()
}

/// The value of one `CapabilitiesVm` flag.
fn flag_of(capabilities: &CapabilitiesVm, flag: CapabilityFlag) -> bool {
    match flag {
        CapabilityFlag::TrayIcon => capabilities.tray_icon,
        CapabilityFlag::GlobalHotkey => capabilities.global_hotkey,
        CapabilityFlag::LaunchAtLogin => capabilities.launch_at_login,
        CapabilityFlag::InAppUpdater => capabilities.in_app_updater,
        CapabilityFlag::NativeMenuBar => capabilities.native_menu_bar,
        CapabilityFlag::BridgeSidecar => capabilities.bridge_sidecar,
        CapabilityFlag::RevealInFileManager => capabilities.reveal_in_file_manager,
        CapabilityFlag::ShareOut => capabilities.share_out,
        CapabilityFlag::Recording => capabilities.recording,
        CapabilityFlag::Notes => capabilities.notes,
        CapabilityFlag::Sessions => capabilities.sessions,
        CapabilityFlag::OverlayTitleBar => capabilities.overlay_title_bar,
        CapabilityFlag::Transcription => capabilities.transcription,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_runtime_api::Condition;

    /// 124.1-AC3: the shell's own composition answers exactly the committed
    /// registry snapshot `keeper-cli`'s test writes.
    ///
    /// On macOS and Linux with the `a2ui` module as `run()` composes it in a
    /// process that opens the store, before the store opens: the snapshot is
    /// the desktop app's interface (E03-REQ-04).
    #[test]
    fn the_shell_answers_the_committed_registry_snapshot() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let a2ui: Option<Arc<dyn Module>> = Some(Arc::new(keeper_a2ui::A2uiModule::opening(
            crate::a2ui_store::slot(),
        )));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let a2ui = None;
        let (runtime, _) = compose(a2ui).expect("the app's own list starts");
        #[cfg_attr(
            any(target_os = "macos", target_os = "linux"),
            allow(unused_mut, reason = "only a phone drops the a2ui kind")
        )]
        let mut committed: ShellRegistryVm =
            serde_json::from_str(include_str!("../../../../catalogue/shell-registry.json"))
                .expect("catalogue/shell-registry.json");
        // A phone links no A2UI crate: its registry is the desktop's without
        // the a2ui module's kind (review (Neon) minor 5).
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        committed.panel_kinds.retain(|kind| kind.module != "a2ui");
        assert_eq!(runtime.shell_registry(), committed);
    }

    const FIXTURE: ActionContribution = ActionContribution {
        id: "fixture-on-notes",
        title: "Fixture on notes",
        category: "Fixture",
        keywords: &["fixture"],
        shortcut: None,
        requires_open_chat: false,
        toggle_group: None,
        condition: Condition::on(CapabilityFlag::Notes),
    };
    static ON_NOTES: ActionContribution = FIXTURE;
    static ON_DESKTOP: ActionContribution = ActionContribution {
        id: "fixture-on-desktop",
        condition: Condition::DESKTOP,
        ..FIXTURE
    };
    static ALWAYS: ActionContribution = ActionContribution {
        id: "fixture-always",
        condition: Condition::ALWAYS,
        ..FIXTURE
    };

    fn capabilities(notes: bool) -> CapabilitiesVm {
        CapabilitiesVm {
            tray_icon: false,
            global_hotkey: false,
            launch_at_login: false,
            in_app_updater: false,
            native_menu_bar: false,
            bridge_sidecar: false,
            reveal_in_file_manager: false,
            share_out: false,
            recording: false,
            notes,
            sessions: false,
            overlay_title_bar: false,
            transcription: false,
        }
    }

    fn ids(actions: &[PaletteActionVm]) -> Vec<&str> {
        actions.iter().map(|action| action.id.as_str()).collect()
    }

    /// 124.1-AC9: an action whose condition does not hold is dropped from
    /// the extras the palette, the cheat sheet and the menu are given.
    #[test]
    fn an_action_whose_condition_fails_is_dropped() {
        let all = || vec![&ON_NOTES, &ON_DESKTOP, &ALWAYS];
        assert_eq!(
            ids(&present(all(), &capabilities(true), true)),
            ["fixture-on-notes", "fixture-on-desktop", "fixture-always"]
        );
        assert_eq!(
            ids(&present(all(), &capabilities(false), true)),
            ["fixture-on-desktop", "fixture-always"]
        );
        assert_eq!(
            ids(&present(all(), &capabilities(true), false)),
            ["fixture-on-notes", "fixture-always"]
        );
        let rows = present(vec![&ON_NOTES], &capabilities(true), true);
        let row = &rows[0];
        assert_eq!(row.title, "Fixture on notes");
        assert_eq!(row.category, "Fixture");
        assert_eq!(row.keywords, ["fixture"]);
        assert!(!row.requires_recording);
    }
}
