//! What the app's modules add to the interface (story 124.1; MA/AD-9,
//! FR-E124-1 to FR-E124-4).
//!
//! CI's macOS `Rust (fmt, clippy, test)` job, the iOS compile check and the
//! Android compile gate this file's other targets; CI's `Rust (Linux: the
//! app shell)` job builds and tests it on Linux. `keeper-cli`'s tests run the
//! same runtime calls (the start check, `shell_registry()`, the committed
//! snapshot).
//!
//! The app starts its one runtime (`keeper_daemon::Core`, KD/AD-1) in
//! `run()`, before any window exists, on every target that has a webview:
//! the `app` module, whose contributions are today's views, settings and
//! panel kinds, and the `files` module, which hosts Files' header slot
//! (story 123.7; no domain is bound at start). On macOS and Linux, when this
//! process opens the data directory's one A2UI store
//! (`crate::a2ui_store::will_open`, A2UI/AD-12), the `a2ui` module too, over
//! the store's slot (`A2uiModule::opening`): the store opens after the
//! start, in the lock holder's wire task (possibly waiting for the sync
//! target's link, E04 story 1), and the module reaches it once it does. It
//! contributes the `a2ui` panel kind (A2UI/AD-13). The live runtime's
//! [`LocalDispatcher`] ([`local`]) serves the webview's `core_*` commands as
//! the person (`crate::core_ipc`, KD/AD-2). Once the agents server has
//! started, the lock holder's task binds the same list to this device's
//! domains (`graph` among them), switch on or off, and again whenever they
//! change; that runtime becomes the live one for the shell and the socket
//! alike. Of those modules only `graph` adds to the interface: its River view
//! (`journey`, E02-REQ-48). So the registry is the desktop's on macOS and
//! Linux — `catalogue/shell-registry.json`, keeper-cli's list with `a2ui` —
//! once bound, and before the first binding the same without the views of
//! modules the start list lacks (`graph`'s River view); a phone's lacks the
//! `a2ui` kind too
//! (iOS and Android link no A2UI crate). The start check refuses a
//! contributed action that takes one of `palette_actions()`' ids; a refusal
//! stops keeper.

use std::sync::{Arc, OnceLock};

use keeper_core::palette::palette_actions;
use keeper_core::vm::{CapabilitiesVm, IpcError, IpcErrorCode, PaletteActionVm};
use keeper_daemon::{Core, Start};
use keeper_runtime::{LocalDispatcher, StartError};
use keeper_runtime_api::{ActionContribution, CapabilityFlag, ShellRegistryVm};

/// The one live runtime of the data directory (KD/AD-1): composed at start,
/// bound to this device's domains by the lock holder's task (`crate::wire`).
static CORE: OnceLock<Arc<Core>> = OnceLock::new();

/// What the app hands its core: this build's id as `build.rs` stamped it
/// (`app.version`'s `build`), keeper's own action ids reserved, and on
/// macOS and Linux the A2UI store's slot when this process opens the store
/// (the `a2ui` module answers `UNAVAILABLE` until it is open; a phone links
/// no A2UI crate).
fn start_with() -> Start {
    Start {
        build: option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned(),
        reserved_actions: palette_actions()
            .into_iter()
            .map(|action| action.id)
            .collect(),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        a2ui: crate::a2ui_store::will_open().then(crate::a2ui_store::slot),
        // The embedded core's session state (KD/AD-18); keeper's window
        // attached to `keeperd` reaches `keeperd`'s instead (story E02 S3).
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        state: match crate::shell_mode::hosting() {
            crate::shell_mode::Hosting::Embedded(host) => Some(crate::wire::state_slot(host)),
            crate::shell_mode::Hosting::Shell => None,
        },
        // The person's own companion server (CO/AD-3), asked by the process
        // that hosts the core: `keeperd`'s, when this is its window.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        companion: match crate::shell_mode::hosting() {
            crate::shell_mode::Hosting::Embedded(_) => keeper_daemon::companion::this_install(),
            crate::shell_mode::Hosting::Shell => None,
        },
    }
}

/// The app's core, started when absent: the start check over every listed
/// module's operations and contributions. `Err`: a module's declaration is
/// malformed, and keeper must not open.
pub(crate) fn core() -> Result<Arc<Core>, StartError> {
    if let Some(core) = CORE.get() {
        return Ok(Arc::clone(core));
    }
    let started = Arc::new(Core::start(start_with())?);
    // A second start keeps the first core: the composition is fixed per
    // process.
    Ok(Arc::clone(CORE.get_or_init(|| started)))
}

/// Start the app's core once, in `run()` before any window and before the
/// A2UI store opens (its module reaches it through the store's slot).
/// `Err`: a module's declaration is malformed, and keeper must not open.
pub(crate) fn start() -> Result<(), StartError> {
    core().map(|_| ())
}

/// Make `core` this test process's: nextest runs each test in a process of
/// its own, so no other test sees it.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(crate) fn serve_for_test(core: Arc<Core>) {
    assert!(
        CORE.set(core).is_ok(),
        "no core has started in this process"
    );
}

/// The app's core, when [`start`] has run; never starts it.
pub(crate) fn started_core() -> Option<Arc<Core>> {
    CORE.get().cloned()
}

/// The live runtime's local dispatcher, once [`start`] has run: the
/// person's door to the modules it lists (the webview's `core_*` commands).
pub(crate) fn local() -> Option<LocalDispatcher> {
    CORE.get().map(|core| core.local())
}

/// The registry view model of the app's own composition: what the present
/// modules add to the interface, in host order, with each condition for the
/// frontend to evaluate against the live capability mirror.
#[tauri::command]
pub fn shell_registry() -> Result<ShellRegistryVm, IpcError> {
    CORE.get()
        .map(|core| core.runtime().shell_registry())
        .ok_or_else(|| IpcError {
            code: IpcErrorCode::Internal,
            message: "keeper's modules have not started".to_owned(),
            account_id: None,
            retriable: false,
        })
}

/// The slash commands keeper has itself, without the slash (`nixi`): no command of a
/// thing the person saved is called like one of them (MW/AD-3).
pub(crate) fn own_slash_commands() -> Vec<String> {
    CORE.get().map_or_else(Vec::new, |core| {
        slash_commands(&core.runtime().shell_registry())
    })
}

fn slash_commands(registry: &ShellRegistryVm) -> Vec<String> {
    let aliases = registry.commands.iter().flat_map(|one| &one.aliases);
    aliases
        .filter_map(|alias| alias.strip_prefix('/'))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// How long a move of the registry's generation waits for the next before the
/// page is told: a burst of rebinds (domains paired one after another) is one
/// re-read.
const REGISTRY_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// The main page's channel for registry moves; a reload's registration
/// replaces the old one.
static REGISTRY_FOLLOWER: std::sync::Mutex<Option<tauri::ipc::Channel<u64>>> =
    std::sync::Mutex::new(None);

/// Tell the main page, through `on_change`, each time the live registry may
/// have changed (a binding made live, the first settle; `keeper_daemon::Core::
/// registry_changes`), so it reads `shell_registry` again without a reload: the
/// bound `graph`'s River view (E02-REQ-48) joins a registry read before the
/// first binding. A channel only Rust sends on, held for the `main` webview
/// alone — no named event another window could emit. On a phone the River view
/// joins with the first binding too (D-116); a page that shows the domains asks
/// `app.domains` again on each move (D-108). On registration it is
/// told once at once: whatever moved before it was registered is read too.
#[tauri::command]
pub fn shell_registry_follow(
    webview: tauri::Webview,
    on_change: tauri::ipc::Channel<u64>,
) -> Result<(), IpcError> {
    if !crate::core_ipc::is_main_window(webview.label()) {
        return Err(IpcError {
            code: IpcErrorCode::Unsupported,
            message: "this window does not follow keeper's registry".to_owned(),
            account_id: None,
            retriable: false,
        });
    }
    follow_registry_into(on_change);
    Ok(())
}

fn follow_registry_into(on_change: tauri::ipc::Channel<u64>) {
    static FOLLOWING: OnceLock<()> = OnceLock::new();
    let Some(core) = CORE.get() else {
        return;
    };
    let changes = core.registry_changes();
    let now = *changes.borrow();
    if on_change.send(now).is_err() {
        return;
    }
    *REGISTRY_FOLLOWER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(on_change);
    FOLLOWING.get_or_init(|| {
        tauri::async_runtime::spawn(follow_registry(changes, REGISTRY_SETTLE, |generation| {
            let mut follower = REGISTRY_FOLLOWER
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(channel) = follower.as_ref() {
                if channel.send(generation).is_err() {
                    // The page went away; a reload registers again.
                    *follower = None;
                }
            }
        }));
    });
}

/// Hand `deliver` the registry's generation after each move of `changes`,
/// once `settle` has passed with no further move folded in: a burst is one
/// delivery of its last value. Ends when the core does.
async fn follow_registry(
    mut changes: tokio::sync::watch::Receiver<u64>,
    settle: std::time::Duration,
    deliver: impl Fn(u64),
) {
    loop {
        if changes.changed().await.is_err() {
            return;
        }
        tokio::time::sleep(settle).await;
        let generation = *changes.borrow_and_update();
        deliver(generation);
    }
}

/// The contributed actions whose condition holds against `capabilities`
/// (the facts the `capabilities` command answers with) and this build's
/// tier, as the palette registry's rows. Evaluated per call: the palette per
/// query, the cheat sheet per opening, the menu when it is built. The tray
/// takes none (A-15).
pub(crate) fn present_actions(capabilities: &CapabilitiesVm) -> Vec<PaletteActionVm> {
    CORE.get().map_or_else(Vec::new, |core| {
        present(core.runtime().actions(), capabilities, cfg!(desktop))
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
        CapabilityFlag::OverlayTitleBar => capabilities.overlay_title_bar,
        CapabilityFlag::Transcription => capabilities.transcription,
        CapabilityFlag::CompanionInside => capabilities.companion_inside,
        CapabilityFlag::GraphView => capabilities.graph_view,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slash_commands_of_keeper_itself_are_those_of_the_manifest() {
        assert_eq!(own_slash_commands(), Vec::<String>::new(), "not started");
        start().expect("keeper starts");
        let own = own_slash_commands();
        assert!(own.contains(&"nixi".to_owned()), "{own:?}");
        assert!(own.iter().all(|name| !name.starts_with('/')), "{own:?}");
    }

    use keeper_runtime_api::Condition;

    /// 124.1-AC3: the shell's own composition answers exactly the committed
    /// registry snapshot `keeper-cli`'s test writes.
    ///
    /// On macOS and Linux with the `a2ui` module as `run()` composes it in a
    /// process that opens the store, before the store opens: the snapshot is
    /// the desktop app's interface (E03-REQ-04).
    #[test]
    fn the_shell_answers_the_committed_registry_snapshot() {
        let core = Core::start(Start {
            build: start_with().build,
            reserved_actions: start_with().reserved_actions,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            a2ui: Some(crate::a2ui_store::slot()),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            state: None,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            companion: None,
        })
        .expect("the app's own list starts");
        let committed: ShellRegistryVm =
            serde_json::from_str(include_str!("../../../../catalogue/shell-registry.json"))
                .expect("catalogue/shell-registry.json");
        // The start list: `app` and `files`, and on macOS and Linux `a2ui`. A
        // phone links no A2UI crate (review (Neon) minor 5); no start list
        // holds `graph`, whose River view joins at the first binding, switch on or
        // off (E02-REQ-48).
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let listed: &[&str] = &["a2ui", "app", "files"];
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let listed: &[&str] = &["app", "files"];
        assert_eq!(
            core.runtime().shell_registry(),
            restricted(committed, listed)
        );
    }

    /// E02-REQ-48: a burst of registry moves (rebinds one after another)
    /// reaches the page as one delivery of the last generation, after the
    /// settle; a later move is delivered again.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_burst_of_registry_moves_is_one_delivery() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("a runtime");
        runtime.block_on(async {
            let (sender, changes) = tokio::sync::watch::channel(0_u64);
            let (tx, mut delivered) = tokio::sync::mpsc::unbounded_channel();
            let follower = tokio::spawn(follow_registry(
                changes,
                std::time::Duration::from_millis(50),
                move |generation| {
                    let _ = tx.send(generation);
                },
            ));
            for _ in 0..5 {
                sender.send_modify(|generation| *generation += 1);
                tokio::task::yield_now().await;
            }
            assert_eq!(delivered.recv().await, Some(5));
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            assert!(delivered.try_recv().is_err(), "one delivery for the burst");
            sender.send_modify(|generation| *generation += 1);
            assert_eq!(delivered.recv().await, Some(6));
            drop(sender);
            follower.await.expect("the follower ends with the core");
        });
    }

    /// The committed snapshot as a composition of only `modules` answers it.
    fn restricted(mut registry: ShellRegistryVm, modules: &[&str]) -> ShellRegistryVm {
        let listed = |module: &String| modules.contains(&module.as_str());
        registry.views.retain(|view| listed(&view.module));
        registry.panel_kinds.retain(|kind| listed(&kind.module));
        registry.slots.retain(|slot| listed(&slot.module));
        for slot in &mut registry.slots {
            slot.fills.retain(|fill| listed(&fill.module));
        }
        for category in &mut registry.categories {
            category.sections.retain(|section| listed(&section.module));
        }
        registry
            .categories
            .retain(|category| listed(&category.module));
        registry
            .commands
            .retain(|command| listed(&command.declared_by));
        registry
    }

    /// E01-REQ-02: `app.version` answers the build id the shell's `build.rs`
    /// stamped, as the two runtimes did before keeper-daemon composed them
    /// (the stamp reaches only this crate).
    #[test]
    fn app_version_answers_the_shells_build_stamp() {
        let core = Core::start(start_with()).expect("the app's own list starts");
        let version = tauri::async_runtime::block_on(
            core.local()
                .call("app.version", serde_json::Value::Object(Default::default())),
        )
        .expect("app.version");
        assert_eq!(version["build"], env!("KEEPER_BUILD_SHA"));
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
            overlay_title_bar: false,
            companion_inside: false,
            transcription: false,
            graph_view: false,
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

    #[test]
    fn graph_view_flag_gates_actions_and_maps_from_capabilities() {
        let off = capabilities(false);
        let on = CapabilitiesVm {
            graph_view: true,
            ..off.clone()
        };
        assert!(!flag_of(&off, CapabilityFlag::GraphView));
        assert!(flag_of(&on, CapabilityFlag::GraphView));
        static ON_GRAPH: ActionContribution = ActionContribution {
            id: "fixture-on-graph",
            condition: Condition::on(CapabilityFlag::GraphView),
            ..FIXTURE
        };
        assert_eq!(
            ids(&present(vec![&ON_GRAPH], &off, true)),
            Vec::<&str>::new()
        );
        assert_eq!(
            ids(&present(vec![&ON_GRAPH], &on, true)),
            ["fixture-on-graph"]
        );
    }

    /// E01-REQ-10: the app's contributed view-navigation actions pass the
    /// reserved-id start check, honor `Notes` and `GraphView` capability
    /// conditions, and surface in `PaletteIndex::query` and `registry_sections`.
    #[test]
    fn contributed_view_navigation_actions_gate_and_query() {
        // As in the keeper that may open the panels' store: on a Mac that is only the one
        // with the data directory's lock, which no test takes.
        let core = Core::start(Start {
            a2ui: Some(crate::a2ui_store::slot()),
            ..start_with()
        })
        .expect("the app's own list starts");
        let base_caps = capabilities(false);
        let base_ids: Vec<String> = present(core.runtime().actions(), &base_caps, true)
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(
            base_ids,
            [
                // The two of saved panels, which no capability gates (D-125).
                keeper_a2ui::SAVE_STATE_ACTION,
                keeper_a2ui::SAVED_STATES_ACTION,
                "open-home",
                "open-agents",
                "open-sync",
                "open-files",
                "open-settings",
            ]
        );

        let full_caps = CapabilitiesVm {
            notes: true,
            graph_view: true,
            ..base_caps
        };
        let extra = present(core.runtime().actions(), &full_caps, true);
        let full_ids: Vec<&str> = extra.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            full_ids,
            [
                keeper_a2ui::SAVE_STATE_ACTION,
                keeper_a2ui::SAVED_STATES_ACTION,
                "open-home",
                "open-agents",
                "open-sync",
                "open-files",
                "open-notes",
                "open-keeperbook",
                "open-graph",
                "open-settings",
            ]
        );

        let index = keeper_core::palette::PaletteIndex::new();
        for (needle, expected_id) in [
            ("settings", "open-settings"),
            ("keeperbook", "open-keeperbook"),
            ("files", "open-files"),
            ("agents", "open-agents"),
            ("sync", "open-sync"),
            ("home", "open-home"),
            ("notes", "open-notes"),
            ("graph", "open-graph"),
        ] {
            let res = index.query(
                needle,
                keeper_core::vm::PaletteMode::Action,
                false,
                true,
                true,
                false,
                false,
                &extra,
            );
            assert!(
                res.actions.iter().any(|a| a.id == expected_id),
                "query `{needle}` missing `{expected_id}` in {:?}",
                res.actions.iter().map(|a| &a.id).collect::<Vec<_>>()
            );
        }

        // M5: `open-notes` advertises `⌘6` and relabels cleanly to `Alt+6` on Linux.
        let open_notes = extra
            .iter()
            .find(|a| a.id == "open-notes")
            .expect("open-notes action");
        assert_eq!(open_notes.shortcut.as_deref(), Some("⌘6"));
        assert_eq!(
            keeper_core::platform::desktop::chord_label("⌘6", keeper_core::vm::ChordStyle::Linux),
            "Alt+6"
        );

        let sections = keeper_core::palette::registry_sections(true, true, false, false, &extra);
        let nav = sections
            .iter()
            .find(|s| s.category == "Navigation")
            .expect("Navigation section");
        // The two of an agent's panels open no view: they stand in a section of their own.
        let of_panels = [
            keeper_a2ui::SAVE_STATE_ACTION,
            keeper_a2ui::SAVED_STATES_ACTION,
        ];
        for id in full_ids {
            let in_navigation = nav.items.iter().any(|item| item.id == id);
            assert_eq!(in_navigation, !of_panels.contains(&id), "`{id}`");
            let somewhere = sections.iter().flat_map(|section| &section.items);
            assert!(somewhere.into_iter().any(|item| item.id == id), "`{id}`");
        }
    }

    /// M6: `keeper-graph`'s contributed `open-river` action is discoverable in
    /// `PaletteIndex::query` by title/keywords (`river`, `map`, `journey`) and
    /// appears in `registry_sections` under `Navigation`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn graph_open_river_action_queries_and_projects_into_navigation() {
        use keeper_runtime_api::Module as _;
        let graph = keeper_graph::module::GraphModule::new(
            keeper_graph::module::GraphConfig {
                state: std::path::PathBuf::new(),
                worker: None,
                macos_evidence: false,
                worker_sha256: None,
                ledger: None,
            },
            Vec::new(),
        );
        let graph_actions: Vec<&'static ActionContribution> =
            graph.manifest().contributions.actions.iter().collect();
        let extra = present(graph_actions, &capabilities(false), true);
        assert_eq!(ids(&extra), ["open-river"]);

        let index = keeper_core::palette::PaletteIndex::new();
        for needle in ["river", "map", "journey"] {
            let res = index.query(
                needle,
                keeper_core::vm::PaletteMode::Action,
                false,
                false,
                false,
                false,
                false,
                &extra,
            );
            assert!(
                res.actions.iter().any(|a| a.id == "open-river"),
                "query `{needle}` missing `open-river` in {:?}",
                res.actions.iter().map(|a| &a.id).collect::<Vec<_>>()
            );
        }

        let sections = keeper_core::palette::registry_sections(false, false, false, false, &extra);
        let nav = sections
            .iter()
            .find(|s| s.category == "Navigation")
            .expect("Navigation section");
        assert!(nav.items.iter().any(|item| item.id == "open-river"));
    }
}
