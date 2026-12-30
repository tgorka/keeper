/**
 * Whether the person can be looking at this window now: it is on screen, and it is the one they use.
 *
 * A message that arrives in a window which is minimised, hidden or behind another has not been read by
 * anybody. {@link isInFront} is the one answer, for whoever acts later than it was drawn: ask it again at
 * that moment. {@link useInFront} draws by the same.
 *
 * {@link isWindowInFront} and {@link onWindowInFront} track native top-level window focus on desktop
 * Tauri's `main` window (via `getCurrentWindow().onFocusChanged`), falling back to DOM focus on
 * secondary windows (which lack `core:window` permissions), web, and tests. This distinguishes an
 * unfocused window on another Wayland/Hyprland workspace (where `document.visibilityState` remains
 * `"visible"`) from moving DOM focus into an embedded child webview (where the top-level window is
 * still focused).
 */
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useSyncExternalStore } from "react";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";

/**
 * Whether the window has the focus, by what its own events said last. `document.hasFocus()` is asked
 * once, before there was any: in WebKit it still answers what was before the event while the event is
 * heard, and nothing says when it changes its mind.
 */
let focused = typeof document !== "undefined" && document.hasFocus();
const hearers = new Set<() => void>();

/**
 * Top-level window focus for background work throttling. Defaults to `true` (so tests/jsdom, where
 * `document.hasFocus()` is `false`, start in foreground) and upgrades immediately on the desktop
 * Tauri `main` window to native `isFocused()` + `onFocusChanged` so embedded child webviews do not
 * look like background blur and Wayland workspace switches are observed reliably.
 */
let windowFocused = true;
let nativeAttached = false;
let nativeHeard = false;
const windowHearers = new Set<() => void>();

const notifyWindowHearers = () => {
  for (const heard of windowHearers) heard();
};

const setWindowFocused = (now: boolean) => {
  if (windowFocused === now) return;
  windowFocused = now;
  notifyWindowHearers();
};

const says = (now: boolean) => () => {
  if (focused !== now) {
    focused = now;
    for (const heard of hearers) heard();
  }
  if (!nativeAttached) {
    setWindowFocused(now);
  }
};

if (typeof window !== "undefined") {
  window.addEventListener("focus", says(true));
  window.addEventListener("blur", says(false));
  // The focus can come back without an event of it, and a window that was in front before this loaded
  // gets none. Whoever presses something in it uses it, whatever the page makes of the press: it is
  // heard before the page can stop it.
  const used = says(true);
  const pressed = (event: Event) => {
    // One a script made up is nobody's.
    if (event.isTrusted) used();
  };
  for (const press of ["pointerdown", "keydown"]) {
    window.addEventListener(press, pressed, { capture: true, passive: true });
  }
  if ("__TAURI_INTERNALS__" in window) {
    try {
      const current = getCurrentWindow();
      if (current.label === "main") {
        void current
          .onFocusChanged(({ payload }) => {
            nativeAttached = true;
            nativeHeard = true;
            setWindowFocused(payload);
          })
          .then(() => {
            nativeAttached = true;
            return current.isFocused();
          })
          .then((isNow) => {
            // Never overwrite a live `onFocusChanged` event that arrived before `isFocused()` resolved.
            if (!nativeHeard) {
              setWindowFocused(isNow);
            }
          })
          .catch(() => {
            // Fall back to DOM focus/blur when native window permissions are unavailable.
          });
      }
    } catch {
      // Non-Tauri or restricted window context: DOM focus/blur remains active.
    }
  }
}

/** Whether this document is in front and holds DOM focus at this moment. */
export function isInFront(): boolean {
  if (typeof document === "undefined") return true;
  if (document.visibilityState !== "visible") return false;
  // A phone shows one app at a time, and its page has no focus until the first touch.
  return focused || isReducedCapabilityPlatform(capabilitiesStore.getState());
}

/** Whether the top-level window is visible and focused (authoritative for background polling). */
export function isWindowInFront(): boolean {
  if (typeof document === "undefined") return true;
  if (document.visibilityState !== "visible") return false;
  return windowFocused || isReducedCapabilityPlatform(capabilitiesStore.getState());
}

/** Subscribe to top-level window foreground/background transitions (non-React safe). */
export function onWindowInFront(changed: () => void): () => void {
  windowHearers.add(changed);
  const hasDoc = typeof document !== "undefined";
  if (hasDoc) document.addEventListener("visibilitychange", changed);
  const unhear = capabilitiesStore.subscribe(changed);
  return () => {
    windowHearers.delete(changed);
    if (hasDoc) document.removeEventListener("visibilitychange", changed);
    unhear();
  };
}

function onChange(changed: () => void): () => void {
  hearers.add(changed);
  document.addEventListener("visibilitychange", changed);
  const unhear = capabilitiesStore.subscribe(changed);
  return () => {
    hearers.delete(changed);
    document.removeEventListener("visibilitychange", changed);
    unhear();
  };
}

export function useInFront(): boolean {
  return useSyncExternalStore(onChange, isInFront);
}

export function useWindowInFront(): boolean {
  return useSyncExternalStore(onWindowInFront, isWindowInFront);
}
