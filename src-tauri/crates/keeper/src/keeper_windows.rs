//! keeper's own windows, as the river map's *Windows* place shows them
//! (epic-journey-places, JP/AD-7): which are open and on what, one brought to
//! the front, and the event that says the list is another now. The commands are
//! keeper's app window's alone (`window_gate`: no other window's list has them).
//!
//! The app's windows are the list; nothing here keeps a second one. What a node's
//! window was opened for is `journey_window`'s to say ([`journey_window::shown`]).
//! A window counts while a person could have it on screen: quick capture's
//! prewarmed window and the voice pill are built hidden and do not count until
//! they show; the print window is a page drawn off screen and never does.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use serde::Serialize;
use tauri::{Emitter as _, Manager as _, RunEvent, Runtime, WebviewWindow, WindowEvent};
use ts_rs::TS;

use crate::journey_window::{self, Shown, WindowMode};
use crate::messages_window;

/// Process-wide native window focus state shared across keeper's desktop
/// windows (`main`, `journey`, `capture`, etc.). `observed` remains `false`
/// until startup seeds focus via [`seed_focus`] or a live focus event arrives
/// via [`note_focus`], keeping foreground cadence in headless/unit tests until
/// focus state is known.
#[derive(Default)]
struct FocusState {
    observed: bool,
    windows: HashSet<String>,
    woke_at: Option<Instant>,
}

static FOCUS: LazyLock<Mutex<FocusState>> = LazyLock::new(Mutex::default);

/// Seed initial native window focus state once during desktop startup, without
/// overwriting any live focus event that may already have been delivered.
pub(crate) fn seed_focus(focused_labels: &[String]) {
    let mut state = FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.observed {
        return;
    }
    state.observed = true;
    for label in focused_labels {
        state.windows.insert(label.clone());
    }
}

/// Record a native window focus, hide, or destroy transition so background
/// subsystems can slow idle work while no keeper window is focused and catch up
/// immediately on focus return.
pub(crate) fn note_focus(label: &str, focused: bool) {
    let mut state = FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let was_empty = state.windows.is_empty();
    if focused {
        state.windows.insert(label.to_owned());
    } else {
        state.windows.remove(label);
    }
    state.observed = true;
    if was_empty && !state.windows.is_empty() {
        state.woke_at = Some(Instant::now());
    }
}

/// Snapshot of `(any_window_focused, last_woke_at)` for desktop background
/// cadence decisions.
pub(crate) fn focus_snapshot() -> (bool, Option<Instant>) {
    let state = FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.observed {
        return (true, None);
    }
    let focused = !state.windows.is_empty();
    (focused, focused.then_some(state.woke_at).flatten())
}

#[cfg(test)]
pub(crate) fn reset_focus() {
    *FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = FocusState::default();
}

/// Said when a window opened, closed, was shown or hidden, or took the focus.
/// Payload-free: keeper's app window reads the list again. Mirrors
/// `KEEPER_WINDOWS_CHANGED_EVENT` in `client.ts`.
pub const KEEPER_WINDOWS_CHANGED_EVENT: &str = "keeper://windows-changed";

/// What a window of keeper is; in the order the list has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum KeeperWindowKind {
    Main,
    River,
    File,
    Messages,
    Note,
    Other,
}

/// One open window of keeper. `link` is the node it shows, for a map or a file window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct KeeperWindowVm {
    pub label: String,
    #[ts(inline)]
    pub kind: KeeperWindowKind,
    pub title: String,
    pub link: Option<String>,
    pub focused: bool,
}

/// What the window labelled `label` is, or `None` for one that is no person's:
/// the print window. `title` is what stands in its title bar, `node` what it was
/// opened for. The messages window is its room.
fn describe(
    label: &str,
    title: String,
    node: Option<Shown>,
    focused: bool,
) -> Option<KeeperWindowVm> {
    if label.starts_with("print-") {
        return None;
    }
    let kind = if crate::core_ipc::is_main_window(label) {
        KeeperWindowKind::Main
    } else if journey_window::is_journey_label(label) {
        match node.as_ref().map(|node| node.mode) {
            Some(WindowMode::File) => KeeperWindowKind::File,
            Some(WindowMode::River) | None => KeeperWindowKind::River,
        }
    } else if label == messages_window::LABEL {
        KeeperWindowKind::Messages
    } else if keeper_core::capture::is_capture_label(label) {
        KeeperWindowKind::Note
    } else {
        KeeperWindowKind::Other
    };
    let (link, said) = node.map_or((None, None), |node| (Some(node.link), Some(node.title)));
    let said = match kind {
        KeeperWindowKind::Messages => messages_window::room_of(&title).map(str::to_owned),
        _ => said,
    };
    Some(KeeperWindowVm {
        label: label.to_owned(),
        kind,
        // The node's own title, or the room's: every window's bar says keeper before it.
        title: said.filter(|said| !said.is_empty()).unwrap_or(title),
        link,
        focused,
    })
}

/// keeper's app window first, then by kind and by title: a list read twice has
/// the same order.
fn ordered(mut windows: Vec<KeeperWindowVm>) -> Vec<KeeperWindowVm> {
    windows.sort_by(|a, b| (a.kind, &a.title, &a.label).cmp(&(b.kind, &b.title, &b.label)));
    windows
}

/// Whether `window` is one a person has open. A minimised one is: a Mac calls it
/// not visible, and bringing it back is what the list is for.
fn is_open<R: Runtime>(window: &WebviewWindow<R>) -> bool {
    crate::core_ipc::is_main_window(window.label())
        || window.is_visible().unwrap_or(false)
        || window.is_minimized().unwrap_or(false)
}

fn open_windows<R: Runtime>(app: &tauri::AppHandle<R>) -> Vec<KeeperWindowVm> {
    let windows = app
        .webview_windows()
        .into_iter()
        .filter(|(_, window)| is_open(window))
        .filter_map(|(label, window)| {
            describe(
                &label,
                window.title().unwrap_or_default(),
                journey_window::shown(&label),
                window.is_focused().unwrap_or(false),
            )
        })
        .collect();
    ordered(windows)
}

/// Say that the list is another now. A failure is a WARN line: the list then
/// follows at the next change.
pub(crate) fn announce<R: Runtime>(app: &tauri::AppHandle<R>) {
    if let Err(error) = app.emit(KEEPER_WINDOWS_CHANGED_EVENT, ()) {
        tracing::warn!(%error, "windows: the app window was not told that a window changed");
    }
}

/// Hears every window of the app come, go and take the focus, whoever built it.
/// A plugin because those are the only hooks that run once the app's own list
/// has the window (`on_webview_ready`) and no longer has it (`Destroyed`): the
/// builder's `on_window_event` hears a closing window while it is still listed.
/// Tauri says nothing when a window is shown or hidden, so the two modules that
/// do that call [`announce`] themselves.
pub(crate) fn plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("keeper-windows")
        .on_webview_ready(|webview| announce(webview.app_handle()))
        .on_event(|app, event| {
            if let RunEvent::WindowEvent {
                event: WindowEvent::Destroyed | WindowEvent::Focused(_),
                ..
            } = event
            {
                announce(app);
            }
        })
        .build()
}

/// keeper's open windows, the app window first.
#[tauri::command]
pub fn keeper_windows(app: tauri::AppHandle) -> Vec<KeeperWindowVm> {
    open_windows(&app)
}

/// Bring the window labelled `label` to the front; `false` when it is not open
/// any more.
#[tauri::command]
pub fn keeper_window_show(app: tauri::AppHandle, label: String) -> bool {
    let Some(window) = app
        .get_webview_window(&label)
        .filter(|_| open_windows(&app).iter().any(|open| open.label == label))
    else {
        return false;
    };
    // The voice pill floats over everything already and never takes the focus
    // (`voice_window`): showing it is all there is.
    if label != crate::voice_window::VOICE_WINDOW_LABEL {
        journey_window::bring_forward(&window);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(mode: WindowMode, title: &str) -> Option<Shown> {
        Some(Shown {
            mode,
            link: keeper_link_api::node_link("tgdrive", "n-journal"),
            title: title.to_owned(),
        })
    }

    const JOURNEY: &str = "journey-0123456789abcdef";

    #[test]
    fn a_window_is_what_its_label_and_its_node_say() {
        let of = |label: &str, node| describe(label, "keeper".to_owned(), node, false);
        let kind = |label: &str, node| of(label, node).map(|window| window.kind);
        assert_eq!(kind("main", None), Some(KeeperWindowKind::Main));
        assert_eq!(
            kind(JOURNEY, node(WindowMode::River, "Journal")),
            Some(KeeperWindowKind::River)
        );
        assert_eq!(
            kind(JOURNEY, node(WindowMode::File, "Journal")),
            Some(KeeperWindowKind::File)
        );
        assert_eq!(kind("quick-capture", None), Some(KeeperWindowKind::Note));
        assert_eq!(kind("quick-capture-7", None), Some(KeeperWindowKind::Note));
        assert_eq!(kind("voice", None), Some(KeeperWindowKind::Other));
        assert_eq!(kind("print-a1b2", None), None, "nobody opened it");
        assert_eq!(kind("messages", None), Some(KeeperWindowKind::Messages));

        // The messages window says its room, as its title bar does behind keeper's name.
        let messages = |title: &str| describe("messages", title.to_owned(), None, true);
        let team = messages("keeper · Team").expect("a window");
        assert_eq!((team.title.as_str(), team.link), ("Team", None));
        assert_eq!(messages("keeper").expect("a window").title, "keeper");

        let river = of(JOURNEY, node(WindowMode::River, "Journal")).expect("a window");
        assert_eq!(river.title, "Journal", "without keeper's name before it");
        assert_eq!(
            river.link.as_deref(),
            Some("keeper://d/tgdrive/node/n-journal")
        );
        let untitled = of(JOURNEY, node(WindowMode::River, "")).expect("a window");
        assert_eq!(untitled.title, "keeper");
        assert_eq!(
            serde_json::to_value(&river).expect("json"),
            serde_json::json!({
                "label": JOURNEY, "kind": "river", "title": "Journal",
                "link": "keeper://d/tgdrive/node/n-journal", "focused": false,
            })
        );
    }

    #[test]
    fn the_app_window_is_first_and_the_order_stays() {
        let window = |label: &str, title: &str, node| {
            describe(label, title.to_owned(), node, false).expect("a window")
        };
        let a = window(
            "journey-00000000000000aa",
            "",
            node(WindowMode::River, "Alder"),
        );
        let b = window(
            "journey-00000000000000bb",
            "",
            node(WindowMode::River, "Birch"),
        );
        let file = window(
            "journey-00000000000000cc",
            "",
            node(WindowMode::File, "Aspen"),
        );
        let note = window("quick-capture", "keeper — quick note", None);
        let messages = window("messages", "keeper · Team", None);
        let main = window("main", "keeper", None);
        let listed = ordered(vec![
            note.clone(),
            messages.clone(),
            b.clone(),
            file.clone(),
            main.clone(),
            a.clone(),
        ]);
        assert_eq!(listed, vec![main, a, b, file, messages, note]);
    }
}
