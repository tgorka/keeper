//! Native macOS menu bar built from the action registry (Story 9.3, epic 9 spine).
//!
//! keeper ships no hand-maintained menu: the whole application submenu set is
//! derived from `keeper_core::palette::registry_sections()` — the same projection
//! the ⌘? cheat sheet renders and, transitively, the same `palette_actions()`
//! registry the ⌘K palette consumes. Adding or removing a registry action changes
//! this menu automatically (UX-DR15), so the reference can never drift from reality.
//!
//! Two deliberate choices:
//!
//! - **No native accelerators.** Every registry chord (⌘1–4, ⌘N, ⌘⇧F) is already
//!   owned by a shipped JS window hook, and the single-key verbs (E/P/F/U) are
//!   context-scoped chat-list keys. Binding OS accelerators here would double-fire
//!   or hijack typing. The shortcut is shown as menu-item **label text** for
//!   discovery/VoiceOver; the JS hooks stay the sole binding owner.
//! - **Standard menus preserved.** Replacing Tauri's default menu re-adds the
//!   predefined App (About/Quit), Edit (Undo/Redo/Cut/Copy/Paste/Select All), and
//!   Window (Minimize/Zoom) submenus, then appends one generated submenu per
//!   registry category. Losing Copy/Paste would be a regression.
//!
//! A menu click emits [`MENU_ACTION_EVENT`] carrying the clicked item id; the
//! frontend `use-menu-actions` hook resolves the open-chat context + toggle
//! direction and routes it through the existing `dispatchPaletteAction` map — no
//! second dispatch table.
//!
//! Linux installs no menu bar (`CapabilitiesVm.native_menu_bar`); there only
//! [`handle_menu_event`] is used, by the tray's Start Recording item.
#![cfg_attr(target_os = "linux", allow(dead_code))]

use keeper_core::palette::registry_sections;
use keeper_core::vm::{MenuItemVm, MenuSectionVm, PaletteActionVm};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The event a native menu click emits, carrying the clicked item's canonical id as
/// its payload. `keeper://kebab-case` per the epic event-naming convention.
pub const MENU_ACTION_EVENT: &str = "keeper://menu-action";

/// Views hidden before the live [`HomeVm`] stream answers, or outside an
/// organisation (INV-3): mirrors `HOME_HIDDEN` in `src/lib/stores/hidden-views.ts`
/// so personal macOS users never see a dead `Open Home` item in the native
/// Navigation submenu.
pub(crate) fn default_hidden_views() -> Vec<String> {
    vec!["home".to_owned()]
}

/// Which primary view a menu action belongs to (mirrors `ACTION_VIEW` in
/// `src/lib/action-views.ts`). `None` means the action serves no single view
/// (or always remains reachable, as `recording-stop` does).
pub(crate) fn action_view(id: &str) -> Option<&'static str> {
    match id {
        "open-river" => Some("journey"),
        "open-home" => Some("home"),
        "open-inbox"
        | "new-chat"
        | "open-search"
        | "start-export"
        | "archive-chat"
        | "unarchive-chat"
        | "pin-chat"
        | "unpin-chat"
        | "favorite-chat"
        | "unfavorite-chat"
        | "mark-read"
        | "mark-unread"
        | "toggle-incognito-chat"
        | "mute-chat"
        | "mention-only-chat"
        | "unmute-chat"
        | "export-chat" => Some("inbox"),
        "open-archive" => Some("archive"),
        "open-agents" => Some("agents"),
        "open-approval" => Some("approval"),
        "open-bridges" => Some("bridges"),
        "open-recording" | "recording-start" => Some("recording"),
        "open-recordings" | "recording-open-folder" => Some("recordings"),
        "open-sync" => Some("sync"),
        "open-files" => Some("files"),
        "open-notes"
        | "notes-new"
        | "notes-capture"
        | "notes-journal-today"
        | "notes-open"
        | "notes-search"
        | "notes-switch-vault" => Some("notes"),
        "open-keeperbook" => Some("keeperbook"),
        "open-graph" => Some("graph"),
        "open-settings" => Some("settings"),
        _ => None,
    }
}

/// Drop menu items belonging to any view in `hidden_views`, and omit sections left empty.
pub(crate) fn filter_sections(
    sections: Vec<MenuSectionVm>,
    hidden_views: &[String],
) -> Vec<MenuSectionVm> {
    sections
        .into_iter()
        .map(|mut section| {
            section.items.retain(|item| {
                action_view(&item.id).is_none_or(|view| !hidden_views.iter().any(|h| h == view))
            });
            section
        })
        .filter(|section| !section.items.is_empty())
        .collect()
}

/// Flat action-id fingerprint of a projected menu, used to skip redundant `set_menu` rebuilds.
pub(crate) fn section_action_ids(sections: &[MenuSectionVm]) -> Vec<String> {
    sections
        .iter()
        .flat_map(|section| section.items.iter().map(|item| item.id.clone()))
        .collect()
}

/// Project `hidden_views` from a live [`keeper_settings::home::HomeVm`] snapshot.
pub(crate) fn hidden_views_of(home: &keeper_settings::home::HomeVm) -> Vec<String> {
    home.hidden_views.clone()
}

/// Decode a daemon-mode relayed `"home"` stream item as [`keeper_settings::home::HomeVm`]
/// and project its `hidden_views`. Returns `None` on an unreadable payload so callers keep
/// the last known hidden list.
#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) fn decode_relayed_hidden_views(value: serde_json::Value) -> Option<Vec<String>> {
    serde_json::from_value::<keeper_settings::home::HomeVm>(value)
        .ok()
        .map(|home| hidden_views_of(&home))
}

/// Publish `next` onto `tx` only when `hidden_views` actually changed.
pub(crate) fn publish_hidden_views(
    tx: &tokio::sync::watch::Sender<Vec<String>>,
    next: Vec<String>,
) -> bool {
    tx.send_if_modified(|current| {
        if *current == next {
            false
        } else {
            *current = next;
            true
        }
    })
}

/// Build the label a generated menu item shows: `"Open Inbox  ⌘1"` when the item has
/// a shortcut, else just the title. The shortcut is DISPLAY-ONLY (no accelerator is
/// bound) so the JS hooks remain the sole binding owner.
fn item_label(item: &MenuItemVm) -> String {
    match &item.shortcut {
        Some(shortcut) => format!("{}  {}", item.title, shortcut),
        None => item.title.clone(),
    }
}

/// Compute the effective menu sections for `app`, filtered by `hidden_views`.
fn menu_sections<R: Runtime>(app: &AppHandle<R>, hidden_views: &[String]) -> Vec<MenuSectionVm> {
    let notes = notes_capability(app);
    filter_sections(
        registry_sections(
            crate::macos_version::recording_supported(),
            notes,
            crate::voice_ipc::port_present(),
            crate::transcribe_ipc::transcription_supported(),
            &contributed_actions(app),
        ),
        hidden_views,
    )
}

/// Build the full application menu from [`registry_sections`] with default boot
/// hidden views (`["home"]`), preserving standard macOS App/Edit/Window submenus.
pub fn build_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    build_menu_with_hidden(app, &default_hidden_views())
}

/// Build the full application menu from [`registry_sections`], omitting any
/// actions belonging to `hidden_views`, with the standard macOS App/Edit/Window
/// submenus preserved. Item ids are the canonical registry (dispatch) ids; a
/// collapsed toggle item carries its positive-direction id, which the frontend
/// flips per the open room's flag.
pub fn build_menu_with_hidden<R: Runtime>(
    app: &AppHandle<R>,
    hidden_views: &[String],
) -> tauri::Result<Menu<R>> {
    // --- Standard macOS menus (must survive replacing the default menu). ---
    let app_menu = Submenu::with_items(
        app,
        "keeper",
        true,
        &[
            &PredefinedMenuItem::about(app, None, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, None)?,
        ],
    )?;

    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;

    let window_menu = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
        ],
    )?;

    let menu = Menu::new(app)?;
    menu.append(&app_menu)?;
    menu.append(&edit_menu)?;

    // --- One generated submenu per registry category (single source of truth). ---
    // Pass the recording capability so the native menu omits the recording action
    // when screen recording is unavailable (Story 16.3), staying in lockstep with
    // the palette and cheat sheet. The notes capability rides the same seam
    // (Story 36.2): with notes off the Notes menu is absent, not greyed out
    // (AD-27), and with it on the six actions carry the same titles and shortcut
    // labels here as in the palette, the ⌘? sheet and the tray (UX-DR42).
    //
    // Read through the shell's own capability probe rather than a `cfg!`, because
    // notes needs a usable `git` and that is a runtime fact (AD-41).
    // The voice gate (Epic 68, AD-218) is the port's one answer, as the tray reads it: a
    // build whose port is `Unsupported` builds no listening toggle (AD-27). The
    // transcription gate is the probe `capabilities` fills `transcription`
    // from, so "Transcribe a File…" is in the Recording menu only where the
    // speech engine runs.
    // The actions modules contribute join the menu beside keeper's own when
    // their condition holds (story 124.1), filtered by `hidden_views`; never the tray.
    for section in menu_sections(app, hidden_views) {
        // Each generated item's id IS its canonical registry dispatch id; no
        // accelerator is bound (the JS hooks own every binding).
        let mut items: Vec<MenuItem<R>> = Vec::with_capacity(section.items.len());
        for item in &section.items {
            items.push(MenuItem::with_id(
                app,
                item.id.clone(),
                item_label(item),
                true,
                None::<&str>,
            )?);
        }
        let refs: Vec<&dyn tauri::menu::IsMenuItem<R>> = items
            .iter()
            .map(|i| i as &dyn tauri::menu::IsMenuItem<R>)
            .collect();
        let submenu = Submenu::with_items(app, &section.category, true, &refs)?;
        menu.append(&submenu)?;
    }

    menu.append(&window_menu)?;
    Ok(menu)
}

/// Debounce window folding bursts of domain rebinds and Home updates into one menu rebuild.
const MENU_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// Drive menu updates from `registry_changes` and live `hidden_views` until both
/// channels close, folding bursts over `settle` before invoking `refresh(&hidden)`.
async fn drive_menu_updates(
    mut registry_changes: tokio::sync::watch::Receiver<u64>,
    mut hidden_views: tokio::sync::watch::Receiver<Vec<String>>,
    settle: std::time::Duration,
    mut refresh: impl FnMut(&[String]),
) {
    // Catch bindings or Home snapshots that landed before this watcher subscribed.
    let initial_registry = *registry_changes.borrow_and_update();
    if initial_registry > 0 || hidden_views.has_changed().unwrap_or(false) {
        let hidden = hidden_views.borrow_and_update().clone();
        refresh(&hidden);
    }
    let mut registry_open = true;
    let mut home_open = true;
    loop {
        if !registry_open && !home_open {
            return;
        }
        tokio::select! {
            res = registry_changes.changed(), if registry_open => {
                if res.is_err() {
                    registry_open = false;
                    continue;
                }
            }
            res = hidden_views.changed(), if home_open => {
                if res.is_err() {
                    home_open = false;
                    continue;
                }
            }
        }
        if !settle.is_zero() {
            tokio::time::sleep(settle).await;
        }
        let _ = *registry_changes.borrow_and_update();
        let hidden = hidden_views.borrow_and_update().clone();
        refresh(&hidden);
    }
}

/// Follow `keeperd`'s `"home"` stream over the daemon pair, publishing each
/// [`keeper_settings::home::HomeVm`]'s `hidden_views` onto `hidden_tx`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn follow_daemon_hidden_views(hidden_tx: tokio::sync::watch::Sender<Vec<String>>) {
    loop {
        let tx = hidden_tx.clone();
        let followed = crate::relay::run("home", serde_json::json!({}), move |item| {
            if tx.is_closed() {
                return false;
            }
            match decode_relayed_hidden_views(item) {
                Some(hidden) => {
                    publish_hidden_views(&tx, hidden);
                }
                None => {
                    tracing::warn!(
                        target: "keeper::menu",
                        "could not read home snapshot from keeper's background service for native menu bar"
                    );
                }
            }
            true
        })
        .await;
        match followed {
            Ok(()) => return,
            Err(error) => {
                if hidden_tx.is_closed()
                    || crate::shell_mode::channel().is_none_or(|channel| channel.is_closed())
                {
                    return;
                }
                tracing::debug!(
                    target: "keeper::menu",
                    message = %error.message,
                    "native menu bar home stream ended; retrying"
                );
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        }
    }
}

/// Feed `hidden_tx` from the live [`keeper_settings::home::HomeVm`] stream:
/// `keeperd`'s `"home"` relay in daemon mode, or `hq_ipc::follow_home` in embedded mode.
async fn follow_hidden_views(hidden_tx: tokio::sync::watch::Sender<Vec<String>>) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        follow_daemon_hidden_views(hidden_tx).await;
        return;
    }

    crate::hq_ipc::follow_home(|home| {
        if hidden_tx.is_closed() {
            return false;
        }
        publish_hidden_views(&hidden_tx, hidden_views_of(home));
        true
    })
    .await;
}

/// Keep the native menu bar in lockstep with the live runtime and this device's
/// live [`keeper_settings::home::HomeVm`] stream (E01-REQ-10, UX-DR15, INV-3):
/// once domains bind (adding `keeper-graph`'s `open-river`) or Home updates
/// `hidden_views` (organisation status, `keeper/features.toml`, personal Home
/// toggles), rebuild and reinstall the menu — only when the projected action
/// list actually changed.
pub fn watch_menu(app: AppHandle) {
    let Some(core) = crate::shell_registry::started_core() else {
        return;
    };
    let mut last_ids = section_action_ids(&menu_sections(&app, &default_hidden_views()));
    let changes = core.registry_changes();
    let (hidden_tx, hidden_rx) = tokio::sync::watch::channel(default_hidden_views());
    tauri::async_runtime::spawn(follow_hidden_views(hidden_tx));
    tauri::async_runtime::spawn(drive_menu_updates(
        changes,
        hidden_rx,
        MENU_SETTLE,
        move |hidden| {
            let next_ids = section_action_ids(&menu_sections(&app, hidden));
            if next_ids == last_ids {
                return;
            }
            match build_menu_with_hidden(&app, hidden) {
                Ok(updated) => match app.set_menu(updated) {
                    Ok(_) => last_ids = next_ids,
                    Err(error) => tracing::warn!(%error, "failed to update native menu bar"),
                },
                Err(error) => tracing::warn!(%error, "failed to rebuild native menu bar"),
            }
        },
    ));
}

/// The contributed actions whose condition holds on this build now (story
/// 124.1), evaluated against the facts `capabilities` answers with. A
/// generically-typed test runtime has no app state, and so none.
fn contributed_actions<R: Runtime>(app: &AppHandle<R>) -> Vec<PaletteActionVm> {
    app.try_state::<crate::ipc::AppState>()
        .map(|state| crate::shell_registry::present_actions(&crate::ipc::capabilities_of(&state)))
        .unwrap_or_default()
}

/// Whether the generated menu set includes the Notes submenu (FR-122).
///
/// The native menu bar is macOS-only, so this is only ever asked on desktop; the
/// probe lives in `ipc.rs` beside the capability handshake it derives from, so the
/// menu and `CapabilitiesVm.notes` cannot answer differently.
fn notes_capability<R: Runtime>(app: &AppHandle<R>) -> bool {
    #[cfg(desktop)]
    {
        // The probe needs the concrete handle the app actually runs with; a
        // generically-typed test runtime has no sync engine and no notes either.
        app.try_state::<crate::ipc::AppState>()
            .is_some_and(|state| crate::ipc::notes_available(&state))
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        false
    }
}

/// Handle a native menu click: emit [`MENU_ACTION_EVENT`] with the clicked item's
/// canonical id so the frontend can dispatch it through `dispatchPaletteAction`. The
/// predefined App/Edit/Window items are handled natively by the OS and never reach
/// here as a keeper action; only the generated registry items carry ids we emit. A
/// failed emit is logged (id only, never content) and swallowed — a menu click must
/// never crash the app.
pub fn handle_menu_event<R: Runtime>(app: &AppHandle<R>, id: &str) {
    if let Err(error) = app.emit(MENU_ACTION_EVENT, id) {
        tracing::warn!(menu_action_id = id, %error, "failed to emit menu-action event");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav_action(id: &str, title: &str) -> PaletteActionVm {
        PaletteActionVm {
            id: id.to_owned(),
            title: title.to_owned(),
            category: "Navigation".to_owned(),
            keywords: Vec::new(),
            shortcut: None,
            requires_open_chat: false,
            requires_recording: false,
            toggle_group: None,
        }
    }

    #[test]
    fn default_hidden_views_omits_open_home_for_personal_users_and_org_shows_it() {
        let extras = vec![
            nav_action("open-home", "Open Home"),
            nav_action("open-river", "Open River"),
            nav_action("open-settings", "Open Settings"),
        ];
        let base = registry_sections(false, false, false, false, &extras);

        // Personal user (no organisation): `home` is hidden so `open-home` never appears.
        let personal = filter_sections(base.clone(), &default_hidden_views());
        let personal_ids = section_action_ids(&personal);
        assert!(!personal_ids.contains(&"open-home".to_owned()));
        assert!(personal_ids.contains(&"open-river".to_owned()));
        assert!(personal_ids.contains(&"open-settings".to_owned()));

        // Organisation device with Home visible: `open-home` joins Navigation.
        let org = filter_sections(base, &[]);
        let org_ids = section_action_ids(&org);
        assert!(org_ids.contains(&"open-home".to_owned()));
        assert!(org_ids.contains(&"open-river".to_owned()));
    }

    #[test]
    fn filter_sections_hides_river_and_empty_sections_while_keeping_recording_stop() {
        let extras = vec![nav_action("open-river", "Open River")];
        let base = registry_sections(true, false, false, false, &extras);
        let filtered = filter_sections(
            base,
            &[
                "journey".to_owned(),
                "inbox".to_owned(),
                "recording".to_owned(),
            ],
        );
        let ids = section_action_ids(&filtered);
        assert!(!ids.contains(&"open-river".to_owned()));
        assert!(!ids.contains(&"open-inbox".to_owned()));
        assert!(!ids.contains(&"recording-start".to_owned()));
        // Stopping a running recording remains reachable even when Recording is hidden.
        assert!(ids.contains(&"recording-stop".to_owned()));
        // Chat section has only inbox-bound items, so it is omitted rather than left empty.
        assert!(filtered.iter().all(|section| section.category != "Chat"));
    }

    #[test]
    fn home_vm_projection_and_relayed_decode_match_personal_and_org_hidden_views() {
        use keeper_settings::home::HomeVm;

        // Personal user: `built_in()` hides `home` so `open-home` stays out of Navigation.
        let personal = keeper_hq_client::home::built_in();
        assert_eq!(hidden_views_of(&personal), vec!["home".to_owned()]);
        let personal_json = serde_json::to_value(&personal).expect("serialize personal HomeVm");
        assert_eq!(
            decode_relayed_hidden_views(personal_json),
            Some(vec!["home".to_owned()])
        );

        // Organisation device with Home visible: `hidden_views` is empty.
        let org = HomeVm {
            organisation: Some("Acme".to_owned()),
            hidden_views: Vec::new(),
            ..personal.clone()
        };
        assert_eq!(hidden_views_of(&org), Vec::<String>::new());
        let org_json = serde_json::to_value(&org).expect("serialize org HomeVm");
        assert_eq!(decode_relayed_hidden_views(org_json), Some(Vec::new()));

        // Organisation device hiding Notes and River.
        let restricted = HomeVm {
            organisation: Some("Acme".to_owned()),
            hidden_views: vec!["notes".to_owned(), "journey".to_owned()],
            ..personal
        };
        let restricted_json =
            serde_json::to_value(&restricted).expect("serialize restricted HomeVm");
        assert_eq!(
            decode_relayed_hidden_views(restricted_json),
            Some(vec!["notes".to_owned(), "journey".to_owned()])
        );

        // Unreadable relay payload returns None so the watcher keeps the last known list.
        assert_eq!(decode_relayed_hidden_views(serde_json::json!({})), None);
    }

    #[tokio::test]
    async fn drive_menu_updates_rebuilds_on_graph_bind_and_live_home_vm_changes() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use keeper_settings::home::HomeVm;

        let (registry_tx, registry_rx) = tokio::sync::watch::channel(0u64);
        let (hidden_tx, hidden_rx) = tokio::sync::watch::channel(default_hidden_views());

        // Simulated module state: starts with `app` actions only, then `graph` binds `open-river`.
        let graph_bound = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let graph_bound_read = Arc::clone(&graph_bound);
        let rebuilds: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let rebuilds_write = Arc::clone(&rebuilds);
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<String>>();

        let project = move |hidden: &[String]| {
            let mut extras = vec![
                nav_action("open-home", "Open Home"),
                nav_action("open-notes", "Open Notes"),
                nav_action("open-settings", "Open Settings"),
            ];
            if graph_bound_read.load(std::sync::atomic::Ordering::SeqCst) {
                extras.push(nav_action("open-river", "Open River"));
            }
            section_action_ids(&filter_sections(
                registry_sections(false, true, false, false, &extras),
                hidden,
            ))
        };

        let mut last_ids = project(&default_hidden_views());
        assert!(!last_ids.contains(&"open-home".to_owned()));
        assert!(!last_ids.contains(&"open-river".to_owned()));
        assert!(last_ids.contains(&"open-notes".to_owned()));

        let driver = tokio::spawn(drive_menu_updates(
            registry_rx,
            hidden_rx,
            Duration::ZERO,
            move |hidden| {
                let next_ids = project(hidden);
                if next_ids == last_ids {
                    return;
                }
                last_ids = next_ids.clone();
                rebuilds_write.lock().expect("lock").push(next_ids.clone());
                let _ = notify_tx.send(next_ids);
            },
        ));

        // 1. Personal `HomeVm` matches boot default `["home"]`: no spurious rebuild.
        let personal = keeper_hq_client::home::built_in();
        assert!(!publish_hidden_views(
            &hidden_tx,
            hidden_views_of(&personal)
        ));

        // 2. Domain binds `keeper-graph`: `open-river` joins Navigation while `open-home` stays hidden.
        graph_bound.store(true, std::sync::atomic::Ordering::SeqCst);
        registry_tx.send_replace(1);
        let after_bind = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
            .await
            .expect("bind rebuild")
            .expect("open");
        assert!(after_bind.contains(&"open-river".to_owned()));
        assert!(!after_bind.contains(&"open-home".to_owned()));

        // 3. Organisation `HomeVm` streams with empty `hidden_views`: `open-home` joins Navigation.
        let org = HomeVm {
            organisation: Some("Acme".to_owned()),
            hidden_views: Vec::new(),
            ..personal.clone()
        };
        assert!(publish_hidden_views(&hidden_tx, hidden_views_of(&org)));
        let after_org = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
            .await
            .expect("org rebuild")
            .expect("open");
        assert!(after_org.contains(&"open-home".to_owned()));
        assert!(after_org.contains(&"open-river".to_owned()));

        // 4. `keeper/features.toml` / personal toggle hides `notes` and `journey`: both leave Navigation.
        let restricted = HomeVm {
            organisation: Some("Acme".to_owned()),
            hidden_views: vec!["notes".to_owned(), "journey".to_owned()],
            ..personal.clone()
        };
        assert!(publish_hidden_views(
            &hidden_tx,
            hidden_views_of(&restricted)
        ));
        let after_hide = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
            .await
            .expect("hide rebuild")
            .expect("open");
        assert!(!after_hide.contains(&"open-notes".to_owned()));
        assert!(!after_hide.contains(&"open-river".to_owned()));
        assert!(after_hide.contains(&"open-home".to_owned()));

        // 5. Re-enabling `journey` restores `open-river`; duplicate snapshot causes zero extra rebuilds.
        let notes_only_hidden = HomeVm {
            organisation: Some("Acme".to_owned()),
            hidden_views: vec!["notes".to_owned()],
            ..personal
        };
        assert!(publish_hidden_views(
            &hidden_tx,
            hidden_views_of(&notes_only_hidden)
        ));
        let after_unhide = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
            .await
            .expect("unhide rebuild")
            .expect("open");
        assert!(after_unhide.contains(&"open-river".to_owned()));
        assert!(!after_unhide.contains(&"open-notes".to_owned()));
        assert!(!publish_hidden_views(
            &hidden_tx,
            hidden_views_of(&notes_only_hidden)
        ));

        // 6. Dropping `hidden_tx` keeps `registry_changes` live; unbinding `graph` removes `open-river`.
        drop(hidden_tx);
        graph_bound.store(false, std::sync::atomic::Ordering::SeqCst);
        registry_tx.send_replace(2);
        let after_unbind = tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
            .await
            .expect("unbind rebuild after home channel closed")
            .expect("open");
        assert!(!after_unbind.contains(&"open-river".to_owned()));

        // Dropping both channels exits cleanly.
        drop(registry_tx);
        tokio::time::timeout(Duration::from_secs(2), driver)
            .await
            .expect("driver exits")
            .expect("no panic");
        assert_eq!(rebuilds.lock().expect("lock").len(), 5);
    }
}
