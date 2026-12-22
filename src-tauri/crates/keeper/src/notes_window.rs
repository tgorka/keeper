//! The quick-capture windows (FR-101, FR-191, FR-192, NFR-27, AD-60, UX-DR77).
//!
//! # One prewarmed window, and as many more as the user asks for
//!
//! The **draft** window is declared statically in `tauri.conf.json`, created
//! hidden at startup and never destroyed. That is the whole of NFR-27: the
//! hotkey path is `is_resizable` → `set_resizable` → `show` → `set_focus`,
//! plus a `set_position` for a window whose backend will not say whether it is
//! resizable — at most five synchronous calls plus one compositor frame, and
//! no settings read — with no webview construction, no bundle load, no React
//! mount and no IPC round trip before the panel is visible.
//! Because the window never unmounts, its editor stays focused while hidden, so
//! `show()` reveals an already-focused live DOM node rather than racing an
//! effect, and a keystroke typed 50 ms after the hotkey has nowhere to go but
//! the buffer. Stories 45.15 and 47.5 change none of that: 47.5's addition is
//! the `is_resizable` read, a window attribute rather than a query, and it
//! *removes* the `set_position` for an unlocked window.
//!
//! Every **other** capture window is created on demand, one per note, labelled
//! by [`keeper_core::capture::capture_label`]. They are ordinary windows: they
//! cost a webview each and they are destroyed when closed. Only the draft one
//! is prewarmed, because only the draft one is on the path a hotkey has 300 ms
//! to travel.
//!
//! # What is per-window, and why a map
//!
//! A label is a hash of a capture key, so it cannot be read backwards. The
//! process therefore keeps [`OPEN`]: label → target, written when a window is
//! created and erased when it is destroyed. It is process state and nothing
//! else — it is not persistence, it is not consulted to decide whether a window
//! exists (`get_webview_window` answers that, and it cannot go stale), and it
//! is rebuilt from nothing on the next launch. Its one job is to answer "what is
//! this window holding?" for the list the main window renders.
//!
//! # Rust owns geometry, the webview owns chrome
//!
//! Show, hide, create, destroy, position, size and focus are all here. The
//! capture webview asks for exactly three window things — hide, close and, when
//! it is unlocked, start-dragging — and its capability file grants those and
//! nothing more. **Resizing adds no fourth**: it is a native edge drag against
//! a window attribute this module sets, not a plugin command the webview
//! invokes, so `quick-capture.json` is unchanged by Story 46.15.
//!
//! Positioning is monitor-aware and **best-effort by design**: an undecorated
//! always-on-top window cannot place itself on Wayland, so keeper asks and
//! accepts the compositor's answer rather than fighting it (UX-DR43). Nothing
//! in the UI promises a position it cannot deliver.
//!
//! **Story 45.15's lock is inside that rule, not an exception to it**, and the
//! distinction is worth keeping straight because it is the one this module's
//! predecessor stated and a lock icon could very easily have broken. What the
//! lock promises is **movability**, and since Story 46.15 **resizability**:
//! unlocked, the strip becomes a `data-tauri-drag-region` and the *compositor*
//! moves the window, and the window becomes `set_resizable(true)` so its edges
//! answer a drag. Both work everywhere including Wayland, and for the same
//! reason — neither is a request to put a surface at a coordinate.
//!
//! **Since Story 75.2 the lock does not survive an open** (AD-258). It is a
//! gesture about the capture in front of you, so every path that shows a
//! capture window routes its placement through
//! [`keeper_core::capture::Placement::opened`] first: boot adoption in
//! `lib.rs`, [`open`] for a window the frontend asks for, and [`reveal`]'s
//! no-placement arm for the hotkey and the tray. The rule is one function in
//! the crate that compiles everywhere; these are three call sites of it, which
//! is what stops the answer depending on which one the person used.
//!
//! **That ends the panel following the pointer between monitors, and the cost
//! is deliberate.** Pointer-following was the compensation for a window nobody
//! could move (Story 47.5) — keeper placed it because the user was not allowed
//! to. With no window arriving locked there is nothing left to compensate for,
//! and a panel that jumps to the pointer's monitor on every press is exactly
//! the "keeps its own preferences and discards yours" the epic is named after.
//! The [`ShowPosition::Place`] arm below is still reachable, and is still the
//! answer for a window that will not say whether it is resizable.
//!
//! The **size** survives a restart: adopted once at boot by [`adopt_placement`]
//! and never re-asserted on the hot path, so nothing undoes it.
//!
//! Since Story 47.5 the **position** survives one the same way (DW-198), and
//! the two halves are both needed: [`adopt_position`] puts a window back at
//! boot, and [`reveal`] does not re-centre it on any later hotkey press. Before
//! that, keeper remembered how big you made the panel and threw away where you
//! put it.
//!
//! **The restore is attempted and still not promised, and that gap is
//! deliberate.** Applying a stored position is `set_position`, which is exactly
//! the call UX-DR43 says a compositor may refuse, so the controls stay worded
//! for what the platform can deliver ("so it can be moved and resized", "where
//! it is") and never "remembers". A compositor that declines leaves a window
//! the person can still put wherever they like, every time, rather than a
//! promise that quietly fails. Which of the two behaviours a person gets is
//! decided by the lock and nothing else — locked follows the pointer between
//! monitors, unlocked stays put — because the lock is already the control that
//! asks that question.
//!
//! **Since Story 48.2 every coordinate this module asks for is clamped onto a
//! monitor that exists first**, and [`ask_for_position`] is the only call that
//! asks, so there is nowhere for the clamp to be missing from. Nothing clamped
//! a position before that, which a capture window can less afford than most:
//! it is undecorated and `skipTaskbar`, so it is in no dock and no task
//! switcher, and a window off the edge of the screen is a window with nothing
//! left to click. Two reachable ways there — a lock that grew a small window
//! past the corner it was parked in, and a remembered coordinate replayed onto
//! a display this machine has since been undocked from.
//!
//! # The window's own resize border sits over the chrome
//!
//! On its GTK backend tao hit-tests an undecorated window's resize edges
//! *inside* the surface — `scale_factor() * 5` logical pixels along each edge,
//! guarded by `is_resizable() && !is_maximized()` — and the webview never sees
//! a click that lands there. The capture chrome's close button is flush into
//! the top-right corner, where two of those strips overlap, so an unlocked GTK
//! window turns part of that button into a resize handle (DW-199).
//!
//! [`edge_inset`] is the one place that number is worked out, and it is worked
//! out here rather than in the webview because the webview reads the platform
//! nowhere. The chrome renders an inset it is handed and still knows nothing
//! about GTK.

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use keeper_core::capture::{
    auto_position, capture_label, chrome_edge_inset, clamp_position, is_capture_label,
    plan_show_position, CaptureTargetVm, CaptureWindowVm, EdgeResize, Observed, Placement,
    ShowPosition, WorkArea, CAPTURE_DEFAULT_SIZE, CAPTURE_MIN_SIZE, DRAFT_CAPTURE_KEY,
    DRAFT_CAPTURE_LABEL,
};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, Monitor, PhysicalPosition, Runtime, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

/// Emitted to **one** capture window after it is shown, so that window's entry
/// point can re-assert focus after a compositor race on Linux.
///
/// Emitted with `emit_to` rather than `emit`, and that is a Story 45.15
/// correction rather than a preference: an app-wide emit told *every* capture
/// window to focus itself whenever *any* one of them was shown, so raising the
/// second window would have yanked focus back and forth between all of them.
/// With one window that bug was unobservable, which is exactly why it survived.
pub const CAPTURE_SHOWN_EVENT: &str = "keeper://notes-capture-shown";

/// Emitted app-wide when the set of capture windows changes, so the main
/// window's list stops claiming a window that has gone. Carries no payload —
/// ids only, per the `keeper://kebab-case` convention — and the listener asks
/// for the list.
pub const CAPTURE_WINDOWS_EVENT: &str = "keeper://notes-capture-windows";

/// The capture window's document. Query-less for the draft window, so its URL
/// is byte-for-byte what `tauri.conf.json` declares.
const CAPTURE_DOCUMENT: &str = "capture.html";

/// A capture window's two sizes — keeper's own [`CAPTURE_DEFAULT_SIZE`] and the
/// floor [`CAPTURE_MIN_SIZE`] a user may resize one to — live in
/// `keeper_core::capture`, not here, and they are the same numbers
/// `tauri.conf.json` gives the prewarmed window, so the second window is the
/// same window and not a differently sized cousin. They are over there because
/// [`Placement::window_size`] has to answer with them, and that answer is the
/// one part of a capture window's geometry that can be tested on a machine
/// where this crate does not compile (AD-55/AD-56).
///
/// This is the only thing left on this side: they are stored as plain integers
/// of logical pixels, and every Tauri sizing call wants a typed `f64` pair.
fn logical(size: (u32, u32)) -> LogicalSize<f64> {
    LogicalSize::new(f64::from(size.0), f64::from(size.1))
}

/// Label → what that window is holding. Process state; see the module doc.
///
/// Seeded with the draft window rather than filled in at startup, because that
/// window is declared in `tauri.conf.json` and never passes through [`open`].
/// Seeding it here means there is no ordering to get wrong: the map answers for
/// the prewarmed window from the first read, including one that happens before
/// `setup` has run.
static OPEN: LazyLock<Mutex<BTreeMap<String, CaptureTargetVm>>> = LazyLock::new(|| {
    Mutex::new(BTreeMap::from([(
        DRAFT_CAPTURE_LABEL.to_owned(),
        CaptureTargetVm::Draft,
    )]))
});

/// The window for a capture key, or `None` when it does not exist.
///
/// For the draft key `None` means the static declaration and this module have
/// drifted — logged loudly, because a capture path that silently does nothing
/// is the failure mode that looks like a frontend bug and is not. For any other
/// key `None` is ordinary: the window has not been opened yet.
fn window<R: Runtime>(app: &AppHandle<R>, key: &str) -> Option<WebviewWindow<R>> {
    let label = capture_label(key);
    let window = app.get_webview_window(&label);
    if window.is_none() && key == DRAFT_CAPTURE_KEY {
        tracing::warn!(
            label = %label,
            "notes: the quick-capture window is not declared; capture is unavailable"
        );
    }
    window
}

/// Whether the draft panel is currently visible. Read by the hotkey, which
/// toggles.
pub fn is_visible<R: Runtime>(app: &AppHandle<R>) -> bool {
    window(app, DRAFT_CAPTURE_KEY).is_some_and(|window| window.is_visible().unwrap_or(false))
}

/// Show and focus the draft panel — the hotkey and tray path
/// (`notes_capture_show`).
///
/// Kept as a no-argument entry point because its two callers are an OS shortcut
/// handler and a tray menu handler, neither of which has a placement to hand
/// in. A *remembered* placement arrives through [`open`], which the frontend
/// calls with one read from the settings table.
///
/// Since Story 47.5 it places the panel only when the panel is keeper's to
/// place, and since Story 75.2 it also unlocks it — see [`reveal`] for the
/// whole of both decisions and why neither costs the hot path a settings read.
pub fn show<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = window(app, DRAFT_CAPTURE_KEY) else {
        return;
    };
    reveal(app, &window, DRAFT_CAPTURE_KEY, None);
}

/// Hide the draft panel (`notes_capture_hide`). Never destroys it — the
/// window's whole value is that it already exists.
pub fn hide<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = window(app, DRAFT_CAPTURE_KEY) else {
        return;
    };
    if let Err(error) = window.hide() {
        tracing::warn!(%error, "notes: could not hide the capture panel");
    }
    crate::keeper_windows::announce(app);
}

/// Show the capture window for `target`, creating it if it does not exist
/// (FR-191).
///
/// Idempotent by identity rather than by a flag: a second call for the same
/// target finds the same label and raises the window that is already there, so
/// "open this note as a capture window" twice is one window with focus and not
/// two windows with one note.
///
/// `placement` is the remembered one, read by the caller — this module does no
/// storage, because the shell does not compile on every machine and a placement
/// rule nobody can build is a placement rule nobody can check (AD-55/AD-56).
pub fn open(app: &AppHandle, target: &CaptureTargetVm, placement: Placement) {
    // Story 75.2, AD-258: the lock is off at every open. Applied once, here, so
    // that the builder below, the always-on-top re-assert and `reveal` all see
    // the same placement — a window built `resizable(false)` and unlocked three
    // lines later would spend a frame with edges that do not answer, which is
    // the exact defect the builder's own comments below exist to avoid.
    //
    // `opened` clears `locked` and nothing else: the position, the size and the
    // pin all ride in the same stored row and all survive (AD-259 for the pin,
    // deliberately asymmetric with the lock).
    let placement = placement.opened();
    let key = keeper_core::capture::capture_key(target);
    let label = capture_label(&key);
    remember_target(&label, target);
    let existing = app.get_webview_window(&label);
    let window = match existing {
        Some(window) => window,
        None => {
            if key == DRAFT_CAPTURE_KEY {
                // The static declaration and this module have drifted.
                // Deliberately NOT rebuilt here: a replacement would paper over
                // a config error and quietly cost NFR-27 its prewarm, so every
                // later capture would pay a webview construction that nobody
                // could account for.
                tracing::warn!(
                    label = %label,
                    "notes: the quick-capture window is not declared; capture is unavailable"
                );
                return;
            }
            let url = format!(
                "{CAPTURE_DOCUMENT}{}",
                keeper_core::capture::capture_search(target)
            );
            let built = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
                .title("keeper — quick note")
                .inner_size(CAPTURE_DEFAULT_SIZE.0.into(), CAPTURE_DEFAULT_SIZE.1.into())
                // The floor, set on the window itself rather than only in the
                // clamp: a `min_inner_size` is refused by the compositor
                // mid-drag, so the user never gets to a size keeper would then
                // have to argue with on the next open.
                .min_inner_size(CAPTURE_MIN_SIZE.0.into(), CAPTURE_MIN_SIZE.1.into())
                .decorations(false)
                // Story 48.4: from the first frame, for 46.15's reason about
                // `resizable`. Built `true` and corrected below would show an
                // un-pinned window one frame on top of everything.
                .always_on_top(placement.always_on_top)
                .skip_taskbar(true)
                // Story 46.15: resizability follows the lock, from the first
                // frame. Built `false` and flipped below would give an unlocked
                // window one frame in which its edges do not answer.
                .resizable(!placement.locked)
                .visible(false)
                .build();
            match built {
                Ok(window) => window,
                Err(error) => {
                    forget_target(&label);
                    tracing::warn!(%error, %label, "notes: could not create a capture window");
                    return;
                }
            }
        }
    };
    // The prewarmed draft arrives here as an EXISTING window, built from
    // `tauri.conf.json`'s static `alwaysOnTop` (`false` since Story 75.2,
    // AD-259), so the builder line above never runs for it. Re-asserting on
    // every open is what gives that one window the stored flag at all — for
    // the opens that come through here. The draft window's own opens do not:
    // `notes_capture_open` is called with note targets only, and the hotkey and
    // tray read no settings by design, so what makes a pin the owner set
    // survive a restart is the boot block in `lib.rs`, not this line.
    set_always_on_top(app, &key, placement.always_on_top);
    // The size is NOT re-asserted unconditionally here any more (Story 46.15).
    // A window with a remembered size gets it back and a window with none is
    // left exactly as it is; since Story 75.1 the lock no longer changes that
    // answer, it only decides who may change it afterwards. Which case this is
    // is `Placement::window_size`'s decision, made in `keeper_core` where it is
    // tested.
    // `reveal` announces, because the lock it clears is a fact the chrome
    // renders. A second emit here would only make the webview re-read the same
    // list twice per open.
    reveal(app, &window, &key, Some(placement));
}

/// Close the capture window for `key` (FR-191).
///
/// Follows [`keeper_core::capture::plan_close`], which decides the two things
/// that are not obvious: the draft window is hidden rather than destroyed, and
/// closing the last visible window raises the main one so the app is never
/// running with nothing on screen and no taskbar entry.
///
/// Returns what the window last said about itself so the caller can persist it
/// — its position, its size since Story 46.15, and since Story 48.2 whether the
/// user or keeper is what put it there. Read *before* the window goes away,
/// because a destroyed window has no geometry to ask for and a hidden one may
/// report the origin.
pub fn close(app: &AppHandle, key: &str) -> Observed {
    let Some(window) = window(app, key) else {
        return Observed::default();
    };
    let geometry = geometry(&window);
    let plan = keeper_core::capture::plan_close(key, other_windows_visible(app, key));
    if plan.destroy {
        forget_target(&capture_label(key));
        if let Err(error) = window.destroy() {
            tracing::warn!(%error, %key, "notes: could not close the capture window");
        }
    } else if let Err(error) = window.hide() {
        tracing::warn!(%error, %key, "notes: could not hide the capture window");
    }
    if plan.raise_main {
        crate::tray::show_main_window(app);
    }
    announce(app);
    geometry
}

/// Where the capture window for `key` is and how big it is right now, or an
/// empty [`Observed`] when it is not open or the platform will not say.
///
/// Read at dismissal and on blur rather than on every `Moved`/`Resized` event:
/// a drag emits one event per compositor frame and a settings write per frame
/// would put a sqlite transaction inside a gesture.
pub fn geometry_of(app: &AppHandle, key: &str) -> Observed {
    let Some(window) = window(app, key) else {
        return Observed::default();
    };
    geometry(&window)
}

/// [`geometry_of`] against a window already in hand.
fn geometry<R: Runtime>(window: &WebviewWindow<R>) -> Observed {
    Observed {
        position: window
            .outer_position()
            .ok()
            .map(|position| (position.x, position.y)),
        // `inner_size`, not `outer_size`: `set_size` sets the inner size, so
        // reading the outer one would grow the window by whatever frame the
        // platform draws on every save-and-restore cycle. On an undecorated
        // window the two are usually equal — "usually" is not a contract.
        size: window.scale_factor().ok().and_then(|scale| {
            window
                .inner_size()
                .ok()
                .map(|size| size.to_logical::<u32>(scale))
                .map(|size| (size.width, size.height))
        }),
        // **The whole of Story 48.2's first half is this one read.** Whether
        // the geometry above is worth writing down depends on who produced it,
        // and `is_resizable()` is that question already answered: it is the
        // attribute [`apply_resizability`] writes at boot and on every lock
        // toggle and the one [`reveal`] reads on the hotkey path, so there is
        // one source of truth and no second copy of the lock to drift. See
        // [`keeper_core::capture::Placement::observing`] for what is done with
        // it and why it is not a stored second size.
        //
        // A window that will not answer is treated as keeper's, matching
        // [`edge_inset`]: that direction costs a remembered geometry and can
        // never overwrite one.
        user_controlled: window.is_resizable().unwrap_or(false),
    }
}

/// Every capture window that exists right now (FR-191).
///
/// Built from the live window list rather than from [`OPEN`], so a window
/// destroyed by the OS cannot linger in the answer; [`OPEN`] supplies only the
/// target, which a label cannot be read backwards into.
///
/// `placement` hands over the whole stored [`Placement`] rather than one field
/// (Story 48.4). It used to answer `bool` for the lock alone, and the second
/// persisted flag the view model had to carry would have made it two closures,
/// the third three — each doing its own settings read for one field of one row.
pub fn list(app: &AppHandle, placement: &dyn Fn(&str) -> Placement) -> Vec<CaptureWindowVm> {
    let open = OPEN.lock().map(|open| open.clone()).unwrap_or_default();
    let mut windows: Vec<CaptureWindowVm> = app
        .webview_windows()
        .into_iter()
        .filter(|(label, _)| is_capture_label(label))
        .filter_map(|(label, window)| {
            // A capture-shaped label this process did not open is SKIPPED, not
            // guessed. Defaulting it to the draft target would put a second row
            // called `draft` in the list, and every reader keys on that string.
            let target = open.get(&label)?.clone();
            let key = keeper_core::capture::capture_key(&target);
            let stored = placement(&key);
            Some(CaptureWindowVm {
                // The LIVE window's answer, falling back to the stored one —
                // and it became live in Story 75.2 (AD-258).
                //
                // It used to report `stored.locked`, on the argument that the
                // lock is keeper's own policy and no compositor has a view on
                // it. That argument survives; what stopped being true is that
                // the stored row describes the window in front of you. The lock
                // is now cleared at every open and deliberately NOT written
                // back — an open is not a gesture worth a sqlite transaction —
                // so a row that still says `locked` is the memory of a padlock
                // press from a session that has ended. Reporting it would draw
                // a closed padlock over a window the person can drag, which is
                // the chrome lying about the only thing it exists to show.
                //
                // `is_resizable()` is the same attribute `apply_resizability`
                // writes at boot, on every toggle and on every reveal, and the
                // same one `geometry` reads to decide whether a geometry is the
                // user's. One source of truth, and no second copy of the lock.
                locked: !window.is_resizable().unwrap_or(!stored.locked),
                // The LIVE window's answer, falling back to the stored one.
                //
                // `set_always_on_top` is a request the window manager may
                // decline — most tiling ones do — so the stored flag is the
                // user's intent and this is the only thing that knows whether
                // it took. Reporting intent here would leave the button
                // pressed above a window that is plainly not on top, which is
                // the button lying rather than the compositor refusing.
                // `is_visible` and `chrome_inset` beside it read the live
                // window for the same reason.
                always_on_top: window.is_always_on_top().unwrap_or(stored.always_on_top),
                key,
                target,
                visible: window.is_visible().unwrap_or(false),
                chrome_inset: edge_inset(&window),
            })
        })
        .collect();
    // Stable order: the list renders as a list, and a set iterated in hash
    // order would reshuffle itself every time anything changed.
    windows.sort_by(|a, b| a.key.cmp(&b.key));
    windows
}

/// Pin or un-pin a live capture window (Story 48.4).
///
/// Keyed rather than handed a window, matching every other public entry point
/// in this module: the shell speaks capture keys and this file is the only
/// place that knows a key resolves to a label and a label to a window.
/// A key with no live window is a no-op, which is the ordinary case for a
/// placement written before its window was ever opened.
///
/// A refusal is logged and swallowed. `set_always_on_top` is a *request* to the
/// window manager, and there are desktops that decline it — most tiling ones,
/// and GNOME under some extensions. The persisted flag is still the user's
/// answer and the chrome still shows it: failing the command instead would
/// turn "your compositor ignores this" into "the button is broken".
///
/// Deliberately NOT routed through `adopt_placement` (Story 48.2's), which
/// exists to move and size a window. Pinning is neither, it has to happen on
/// the prewarmed draft on a path that sizes nothing, and folding it in would
/// make every position clamp also a window-manager request.
pub fn set_always_on_top<R: Runtime>(app: &AppHandle<R>, key: &str, on: bool) {
    let Some(window) = window(app, key) else {
        return;
    };
    if let Err(error) = window.set_always_on_top(on) {
        tracing::warn!(
            %error,
            %key,
            on,
            "notes: the window manager refused to change always-on-top"
        );
    }
}

/// How much room this window's own resize border needs on the chrome strip
/// (Story 47.5, DW-199).
///
/// **This function is the platform test, and it is here so that no other one
/// exists.** The webview reads the platform nowhere — `src/test/
/// no-user-agent-gating.test.ts` enforces that — so the chrome cannot decide
/// its own inset from a user agent, and it must not: the number is
/// `scale_factor() * 5`, and a CSS constant of 5 would be exactly half the
/// border on a 2× display and a phantom gap in the two states where tao does
/// not hit-test at all. The webview gets a number and still knows nothing about
/// GTK. [`chrome_edge_inset`] holds the arithmetic and its four states are
/// asserted in `keeper-core`, on a machine this crate does not build on.
///
/// `inside_client_area` is a compile-time fact and never a runtime probe: tao
/// hit-tests inside the surface only on its GTK backend.
///
/// Every read is best-effort in the direction that keeps the control clickable:
/// a window that will not say whether it is resizable is treated as locked (no
/// border to dodge, so no gap over nothing), and one that will not name a scale
/// factor gets one border's worth rather than none.
fn edge_inset<R: Runtime>(window: &WebviewWindow<R>) -> u32 {
    chrome_edge_inset(EdgeResize {
        inside_client_area: cfg!(all(unix, not(target_os = "macos"))),
        resizable: window.is_resizable().unwrap_or(false),
        maximized: window.is_maximized().unwrap_or(false),
        // Rounded UP, and through `f64`, because under-insetting leaves part of
        // the close button on a resize handle and over-insetting costs a pixel
        // of padding. GTK's own scale factor is an integer, so on the platform
        // this number is for the rounding never fires.
        scale: window.scale_factor().unwrap_or(1.0).ceil().max(1.0) as u32,
    })
}

/// Tell every window that the set of capture windows — or the state of one of
/// them — changed.
///
/// Generic over the runtime because [`reveal`] calls it, and that is the hotkey
/// and tray path, which is generic so its tests can drive a mock runtime.
pub fn announce<R: Runtime>(app: &AppHandle<R>) {
    if let Err(error) = app.emit(CAPTURE_WINDOWS_EVENT, ()) {
        tracing::warn!(%error, "notes: could not emit the capture-windows event");
    }
    // One of them may have been shown or hidden, which nothing else says.
    crate::keeper_windows::announce(app);
}

/// The capture key of the window called `label`, or `None` when this process
/// did not open it.
///
/// A label is a hash of a key and cannot be read backwards, so this is the only
/// direction available — which is why the window-event handler asks here rather
/// than deriving. `None` for the draft window is impossible in practice (it is
/// registered at startup) but is answered honestly rather than guessed, because
/// guessing `draft` for an unknown capture label would write one window's
/// position onto another's row.
pub fn key_for_label(label: &str) -> Option<String> {
    OPEN.lock()
        .ok()?
        .get(label)
        .map(keeper_core::capture::capture_key)
}

/// Register a target against its label so [`list`] can name it.
fn remember_target(label: &str, target: &CaptureTargetVm) {
    if let Ok(mut open) = OPEN.lock() {
        open.insert(label.to_owned(), target.clone());
    }
}

/// Forget a destroyed window's target.
fn forget_target(label: &str) {
    if let Ok(mut open) = OPEN.lock() {
        open.remove(label);
    }
}

/// Whether any window other than the capture window for `key` is on screen.
///
/// "Other than" is the load-bearing half: asked without it, a window that is
/// still visible at the moment it is being closed answers "yes, something is
/// visible" about itself, and the main window is never raised.
fn other_windows_visible(app: &AppHandle, key: &str) -> bool {
    let closing = capture_label(key);
    app.webview_windows()
        .into_iter()
        .any(|(label, window)| label != closing && window.is_visible().unwrap_or(false))
}

/// Place, size, show and focus a window, then tell it so.
///
/// `placement` is `None` for the hotkey and tray path, which has no settings
/// read in front of it (NFR-27) and therefore knows nothing about this window's
/// remembered geometry. That is not the same as "the default placement": a
/// caller with nothing to say must **change nothing but the position**, because
/// resizability and size were already set — at boot by [`adopt_placement`], and
/// on every toggle by the lock command — and re-asserting a default over them
/// would silently relock and shrink a window the user unlocked and resized.
///
/// **And since Story 47.5 it may change nothing at all** (DW-198). A caller
/// with nothing to say used to re-centre the panel unconditionally, so the size
/// a person chose survived every hotkey press and the position they chose
/// survived none: "it remembers how big I made it but not where I put it". The
/// answer is the lock's, because the lock is already the setting that asks this
/// question — locked follows the pointer, unlocked stays put — and it is read
/// off `is_resizable()`, the very attribute [`apply_resizability`] writes at
/// boot and on every toggle. One window-attribute read, no sqlite, so the hot
/// path is four synchronous calls at most — five since Story 75.2 added the
/// unlock below, all of them window-attribute writes and none of them a query
/// (NFR-27). A window that will not say is placed, which is exactly what it did
/// before this change.
///
/// # Every path through here unlocks (Story 75.2, AD-258)
///
/// Both arms apply [`keeper_core::capture::Placement::opened`], so no caller
/// can reveal a locked capture window however it reached this function. The
/// `Some` arm re-applies what [`open`] already applied, deliberately: `opened`
/// is idempotent (`opening_the_window_clears_the_lock_and_keeps_everything_else`
/// asserts it) and the cost of one struct update is worth not having the rule
/// hold only for callers that remembered it.
///
/// The `None` arm has no stored row and must not read one — this is the hotkey
/// and the tray, and NFR-27 has no room for sqlite in front of them. That costs
/// nothing here, because `opened` clears exactly one field and reads no other:
/// the answer for a row this path has never seen is the answer it would give if
/// it had.
///
/// **The consequence for the `None` arm's position decision is that it now
/// answers `Leave` for every window that answers at all**, because every window
/// that reached here is unlocked. That is AD-258 arriving rather than a defect:
/// the panel followed the pointer between monitors because a locked window
/// could not be moved by hand, and nothing arrives locked any more. The
/// `Place` branch stays because a window that will not say whether it is
/// resizable must still be placed, exactly as it always was.
///
/// # The chrome is told (Story 75.2, AD-258)
///
/// [`announce`] runs at the end, because this function changes a fact the
/// webview renders: the padlock's state, and with it whether the header is a
/// drag region at all. The chrome's mirror is hydrated on mount and on
/// `CAPTURE_WINDOWS_EVENT`, and `CAPTURE_SHOWN_EVENT` above re-reads the draft
/// page and nothing else — so without this a window locked earlier in the
/// session came back showing a closed padlock over edges that resize, and the
/// first press of that padlock "unlocked" a window that was already unlocked.
/// It is an emit and not a query: NFR-27 is intact.
fn reveal<R: Runtime>(
    app: &AppHandle<R>,
    window: &WebviewWindow<R>,
    key: &str,
    placement: Option<Placement>,
) {
    match placement {
        Some(placement) => apply_placement(window, placement.opened()),
        None => {
            // `is_ok`, not the value it carries. Since Story 75.2 every window
            // revealed here is unlocked three lines later, so the lock cannot
            // be the question any more — what is left is whether the window
            // ANSWERS, which is the whole of `plan_show_position`'s doc.
            //
            // Reading the value was a real defect: a window the person locked
            // earlier in this session reports `false`, so revealing it placed
            // the panel on the pointer's monitor and then unlocked it, and the
            // next blur wrote that coordinate over the position the padlock
            // had been pressed to keep — the position gone for good, by the
            // gesture meant to preserve it.
            let answers = window.is_resizable().is_ok();
            if plan_show_position(answers) == ShowPosition::Place {
                position(window);
            }
            // Story 75.2, AD-258. Spelled through `opened()` rather than as a
            // literal `set_resizable(true)` so the rule has exactly one
            // definition: if `opened` ever stops clearing the lock, this line
            // stops unlocking, instead of quietly disagreeing with the two
            // paths that do go through a stored placement. The default is a
            // carrier for the one field — nothing else in it is read.
            apply_resizability(window, Placement::default().opened());
        }
    }
    if let Err(error) = window.show() {
        tracing::warn!(%error, %key, "notes: could not show the capture panel");
        return;
    }
    // `set_focus` after `show`: focusing a hidden window is a no-op on every
    // backend, and the panel exists to receive a keystroke.
    if let Err(error) = window.set_focus() {
        tracing::warn!(%error, %key, "notes: could not focus the capture panel");
    }
    if let Err(error) = app.emit_to(window.label(), CAPTURE_SHOWN_EVENT, ()) {
        tracing::warn!(%error, %key, "notes: could not emit the capture-shown event");
    }
    // Last, and after the `show`/`set_focus` bail-outs above on purpose: a
    // window that could not be shown has no chrome to correct, and one that
    // was shown has a padlock whose state this function may just have changed.
    announce(app);
}

/// Give the capture window for `key` the resizability and size its stored
/// placement asks for, and pull it back on screen if that made it too big to
/// stay where it was.
///
/// Two callers, one act. **At boot**, for the prewarmed window: it is declared
/// `resizable: false` in `tauri.conf.json` and created before anything has read
/// the settings, so without this it would show an open padlock over edges that
/// do not answer — the lock reduced to a label, which is the exact failure
/// Story 46.15 exists to fix. Since Story 75.2 the caller hands in a placement
/// already through [`keeper_core::capture::Placement::opened`], so what this
/// applies at boot is always "unlocked" and the size the row remembers. Done
/// here, once, rather than in [`show`]: the hotkey path is a handful of
/// synchronous window calls and a settings read does not belong in front of it
/// (NFR-27).
///
/// **On the lock toggle**, against the live window, so locking and unlocking
/// take effect without a reopen. That caller does NOT go through `opened` — a
/// padlock press is the one moment the lock is the user's live answer rather
/// than something inherited from a previous session.
///
/// It still adopts no *stored* position — see [`adopt_position`] for why a
/// padlock click must not teleport a window. [`keep_on_screen`] is not that: it
/// is the correction for a move this function itself may cause, because a
/// window whose stored size is larger than the one on screen grows from the
/// same top-left and nothing else on this path would notice the far corner
/// leaving the monitor (Story 48.2). It moves nothing that already fits.
///
/// Story 75.1 narrowed but did not close that route: locking no longer grows a
/// window to [`CAPTURE_DEFAULT_SIZE`], so the corner case the clamp was written
/// for now needs a window that was never resized, or a row restored onto a
/// smaller display. Both still happen, and the correction still costs nothing
/// when it is not needed.
pub fn adopt_placement<R: Runtime>(app: &AppHandle<R>, key: &str, placement: Placement) {
    let Some(window) = window(app, key) else {
        return;
    };
    apply_resizability(&window, placement);
    apply_size(&window, placement);
    keep_on_screen(&window);
}

/// Put the prewarmed panel back where its stored placement says, once, at boot
/// (Story 47.5, DW-198).
///
/// **Separate from [`adopt_placement`] because it has one caller and that is the
/// point.** `adopt_placement` also runs on every lock toggle, and applying a
/// stored position there would make *locking* teleport a window the person is
/// looking at: the panel is wherever they last left it, the row holds wherever
/// they dragged it to before, and a click on a padlock is not a request to move
/// a window.
///
/// Since Story 75.2 its caller hands in a placement through
/// [`keeper_core::capture::Placement::opened`], which is what makes this run at
/// all for a window whose stored row says locked:
/// [`Placement::adopted_position`] answers `None` for a locked placement, so
/// before 75.2 a person who locked the panel and quit came back to a window
/// keeper re-placed rather than one where they had left it.
///
/// Best-effort exactly as [`apply_placement`]'s position arm is: `set_position`
/// is the one call UX-DR43 says a compositor may refuse, so a refusal is logged
/// at debug and the person keeps a window they can still put where they like.
/// [`Placement::adopted_position`] decides *whether* there is anything to ask
/// for — [`place_clamped`] converts units, keeps the coordinate on a monitor
/// that still exists, and asks.
pub fn adopt_position<R: Runtime>(app: &AppHandle<R>, key: &str, placement: Placement) {
    let Some(stored) = placement.adopted_position() else {
        return;
    };
    let Some(window) = window(app, key) else {
        return;
    };
    place_clamped(&window, stored);
}

/// Put a window where its placement says — or where keeper would put it — at
/// the size its placement says, and let the user move and resize it or not.
///
/// Order is load-bearing. Resizability first, because a platform may refuse a
/// size outside a non-resizable window's constraints. Size before position,
/// because [`position`] centres the window against its own measured width: swap
/// the two and a window that was just resized is centred as the size it used to
/// be.
///
/// Both arms end at [`ask_for_position`] through a clamp, and the ordering
/// above is what makes that clamp correct as well as merely present: a stored
/// position is measured against the size the window *now* is, so locking a
/// small window in a corner grows it and then pulls it back, rather than
/// checking the old extent and concluding there was room (Story 48.2).
fn apply_placement<R: Runtime>(window: &WebviewWindow<R>, placement: Placement) {
    apply_resizability(window, placement);
    apply_size(window, placement);
    match placement.position {
        Some(stored) => place_clamped(window, stored),
        None => position(window),
    }
}

/// The lock's second verb (Story 46.15). Unlocked means movable **and**
/// resizable; locked means neither.
///
/// This one is not inside UX-DR43's best-effort rule, and the distinction is
/// worth keeping straight because the module doc spends a paragraph on the
/// other half. What Wayland refuses is `set_position` — a request to put a
/// surface at a coordinate, which a compositor owns. Resizability is a window
/// *attribute*: it is `gtk_window_set_resizable` on GTK, a style mask on macOS
/// and a window style on Windows, and the edge-drag hit-testing every backend
/// does for an undecorated window re-reads that attribute per event rather than
/// capturing it at creation. So the lock can promise this one everywhere.
fn apply_resizability<R: Runtime>(window: &WebviewWindow<R>, placement: Placement) {
    if let Err(error) = window.set_resizable(!placement.locked) {
        tracing::warn!(
            %error,
            locked = placement.locked,
            "notes: could not set the capture panel's resizability"
        );
    }
}

/// Size a window from its placement, or leave it exactly as it is.
///
/// Every part of that decision — restore a remembered size whether or not the
/// window is locked (Story 75.1, AD-257), touch nothing when an unlocked window
/// remembers none, fall back to keeper's own size for a locked window that
/// remembers none, and never restore a size the screen cannot show — belongs to
/// [`Placement::window_size`], which lives in `keeper_core` and is tested there.
/// This function converts units and calls it.
fn apply_size<R: Runtime>(window: &WebviewWindow<R>, placement: Placement) {
    let Some(size) = placement.window_size(logical_work_area(window)) else {
        return;
    };
    if let Err(error) = window.set_size(logical(size)) {
        tracing::debug!(%error, "notes: the compositor sized the capture panel itself");
    }
}

/// The usable area of the monitor this panel belongs on, in **logical** pixels,
/// or `None` when the platform will not name a monitor.
///
/// Logical because that is the unit a remembered size is stored in, and mixing
/// the two here is the bug this function exists to make impossible: clamping a
/// logical 900 against a physical 2880 on a 2× display would silently allow a
/// window twice as wide as the screen.
fn logical_work_area<R: Runtime>(window: &WebviewWindow<R>) -> Option<(u32, u32)> {
    let monitor = focused_monitor(window)?;
    let area = monitor
        .work_area()
        .size
        .to_logical::<u32>(monitor.scale_factor());
    Some((area.width, area.height))
}

/// The monitor a capture panel belongs on: the one under the pointer, else the
/// one the window is already on, else the primary one.
///
/// The **focused** monitor, not the primary one: on a two-screen desk the panel
/// has to appear where the user is looking. `current_monitor` reports the
/// monitor the window is on, which for a hidden window is where it was last
/// placed, so the cursor's monitor is preferred when the platform can name it.
fn focused_monitor<R: Runtime>(window: &WebviewWindow<R>) -> Option<Monitor> {
    let monitor = match window.cursor_position() {
        Ok(cursor) => window
            .monitor_from_point(cursor.x, cursor.y)
            .ok()
            .flatten()
            .or_else(|| window.current_monitor().ok().flatten()),
        Err(_) => window.current_monitor().ok().flatten(),
    };
    monitor.or_else(|| window.primary_monitor().ok().flatten())
}

/// Place the panel horizontally centred on the focused monitor, a fifth of the
/// way down its work area.
///
/// The arithmetic is [`auto_position`]'s and lives in `keeper-core`, where it is
/// checked on a machine this crate does not build on (AD-55/AD-56). Story 48.2
/// moved it: what used to be `centred` and `offset_from_top` here is the same
/// sum over there, sharing its final clamp with the one that keeps a *restored*
/// window on screen, so the two cannot disagree about what "on screen" means.
fn position<R: Runtime>(window: &WebviewWindow<R>) {
    let Some(area) = physical_work_area(window, None) else {
        // No monitor information at all (a headless session, or a compositor that
        // does not answer). `center: true` in the static config is the fallback,
        // and it is a perfectly good answer.
        tracing::debug!("notes: no monitor geometry; leaving the capture panel where it is");
        return;
    };
    let Ok(size) = window.outer_size() else {
        return;
    };
    ask_for_position(window, auto_position((size.width, size.height), area));
}

/// The work area, in **physical** pixels, of the monitor a window at `near`
/// belongs on, or `None` when the platform will not name a monitor.
///
/// `near` is the coordinate about to be clamped, and preferring the monitor
/// under it is what stops the clamp becoming a second bug: a window remembered
/// at a perfectly good spot on the right-hand display has to be measured
/// against *that* display's work area, or the clamp drags it onto the pointer's
/// screen every time it opens.
///
/// A point **no** monitor claims falls through to [`focused_monitor`], and that
/// is the undocked case this story is about — a coordinate with no pixels
/// behind it is measured against, and pulled onto, the screen the user is
/// actually looking at.
///
/// Physical, not logical, and the pairing matters: [`logical_work_area`] exists
/// beside this one because a *size* is remembered in logical pixels and a
/// *position* in physical ones (see [`Placement`]). Clamping one against the
/// other would be off by the scale factor on every HiDPI display and exactly
/// right on the developer's.
fn physical_work_area<R: Runtime>(
    window: &WebviewWindow<R>,
    near: Option<(i32, i32)>,
) -> Option<WorkArea> {
    let monitor = near
        .and_then(|(x, y)| {
            window
                .monitor_from_point(f64::from(x), f64::from(y))
                .ok()
                .flatten()
        })
        .or_else(|| focused_monitor(window))?;
    // The work area, not the raw resolution: it excludes the macOS menu bar and
    // a Linux panel, so a window clamped into it lands where a person can
    // actually reach it.
    let area = monitor.work_area();
    Some(WorkArea {
        position: (area.position.x, area.position.y),
        size: (area.size.width, area.size.height),
    })
}

/// Ask the compositor to put `window` at `wanted`, first pulled back onto a
/// monitor that exists (Story 48.2).
///
/// **The only path from a stored coordinate to `set_position`**, so the clamp
/// cannot be forgotten on one of them — which is how it came to be missing from
/// all of them.
///
/// A window that will not report its own size is clamped as a *point*: its
/// top-left is still brought onto a real monitor, which is the whole of the
/// vanished-display recovery, and only the "is the far corner on screen too"
/// half is lost. A window keeper cannot measure is one on a backend where
/// little else works either, and a top-left on a real screen beats a coordinate
/// on no screen at all.
fn place_clamped<R: Runtime>(window: &WebviewWindow<R>, wanted: (i32, i32)) {
    let area = physical_work_area(window, Some(wanted));
    ask_for_position(
        window,
        clamp_position(wanted, physical_extent(window), area),
    );
}

/// A window's outer size in physical pixels, or `(0, 0)` when it will not say —
/// see [`place_clamped`] for what a zero extent means to the clamp.
fn physical_extent<R: Runtime>(window: &WebviewWindow<R>) -> (u32, u32) {
    window
        .outer_size()
        .map_or((0, 0), |size| (size.width, size.height))
}

/// Pull a window back inside its monitor's work area without otherwise moving
/// it (Story 48.2).
///
/// The second half of the owner's *"moze wyjsc poza monitor"*, and the half no
/// stored coordinate is involved in: locking a small window **grows** it to
/// [`CAPTURE_DEFAULT_SIZE`] from the same top-left, so one parked against the
/// bottom-right corner used to put 240 px of itself past the edge — including
/// the corner the close button is in — and no code on that path looked.
///
/// Silent when nothing needs to move, and that is not only economy:
/// `set_position` is the call UX-DR43 says a compositor may refuse, and a
/// refusal logged on every lock toggle of a window that was never off screen is
/// noise over the one that matters.
fn keep_on_screen<R: Runtime>(window: &WebviewWindow<R>) {
    let Ok(current) = window.outer_position() else {
        return;
    };
    let at = (current.x, current.y);
    let area = physical_work_area(window, Some(at));
    let clamped = clamp_position(at, physical_extent(window), area);
    if clamped != at {
        ask_for_position(window, clamped);
    }
}

/// `set_position`, with the one log line every caller wants.
///
/// Wayland refuses this, and that is not a fault: the compositor places the
/// panel and everything else about it is unchanged (UX-DR43).
fn ask_for_position<R: Runtime>(window: &WebviewWindow<R>, (x, y): (i32, i32)) {
    if let Err(error) = window.set_position(PhysicalPosition::new(x, y)) {
        tracing::debug!(
            %error,
            label = %window.label(),
            "notes: the compositor placed the capture panel itself"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The capability file this window's authority comes from. Read at compile
    /// time so a rename cannot leave the assertion pointing at nothing.
    const CAPABILITY: &str = include_str!("../capabilities/quick-capture.json");

    /// The silent failure Story 45.15 could most easily have shipped: a second
    /// capture window whose label the capability does not cover renders
    /// normally and can invoke no window permission at all — it cannot hide,
    /// cannot close, cannot be dragged and cannot follow a link.
    ///
    /// Mirrored in `src/test/capture-capability.test.ts`, which runs on every
    /// machine; this half runs only where the shell compiles.
    #[test]
    fn the_capability_covers_every_label_this_module_can_create() {
        assert!(
            CAPABILITY.contains(&format!("\"{DRAFT_CAPTURE_LABEL}\"")),
            "the prewarmed window's exact label must stay listed"
        );
        assert!(
            CAPABILITY.contains(&format!("\"{}\"", keeper_core::capture::CAPTURE_LABEL_GLOB)),
            "a dynamically created capture window matches nothing without the glob"
        );
    }
}
