/**
 * Whether the person can be looking at this window now: it is on screen, and it is the one they use.
 *
 * A message that arrives in a window which is minimised, hidden or behind another has not been read by
 * anybody. {@link isInFront} is the one answer, for whoever acts later than it was drawn: ask it again at
 * that moment. {@link useInFront} draws by the same.
 *
 * {@link isWindowInFront} and {@link onWindowInFront} track top-level window focus for throttling
 * background work. This module stays strictly platform-neutral (no Tauri API imports) so the web
 * extension can share River components cleanly. Desktop's composition root (`src/main.tsx`) attaches
 * native window focus via {@link attachNativeWindowFocus} so embedded child webviews do not look
 * like background blur and Wayland workspace switches are observed reliably.
 */
import { useSyncExternalStore } from "react";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";

export interface NativeWindowFocusSource {
  onChange(cb: (focused: boolean) => void): Promise<() => void>;
  isFocused(): Promise<boolean>;
}

/**
 * Whether the window has the focus, by what its own events said last. `document.hasFocus()` is asked
 * once, before there was any: in WebKit it still answers what was before the event while the event is
 * heard, and nothing says when it changes its mind.
 */
let focused = typeof document !== "undefined" && document.hasFocus();
const hearers = new Set<() => void>();

/**
 * Top-level window focus for background work throttling. Defaults to `true` (so tests/jsdom, where
 * `document.hasFocus()` is `false`, start in foreground) and upgrades on the desktop `main` window
 * once {@link attachNativeWindowFocus} registers native listeners and resolves `isFocused()`.
 */
let windowFocused = true;
let nativeAttached = false;
let nativeEventSeq = 0;
let nativeGeneration = 0;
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
}

/**
 * Upgrade top-level window focus tracking to an authoritative native focus source (called from the
 * desktop composition root). Captures an event sequence strictly *after* listener registration
 * completes and *before* querying `isFocused()`, so an early event emitted mid-registration cannot
 * suppress a newer `isFocused()` snapshot while a live event arriving during `isFocused()` still wins.
 * If registration or `isFocused()` fails, cleans up and keeps DOM focus/blur fallback active.
 */
export function attachNativeWindowFocus(source: NativeWindowFocusSource): () => void {
  const gen = ++nativeGeneration;
  let disposed = false;
  let unlisten: (() => void) | null = null;
  let latestNativeValue: boolean | null = null;

  void (async () => {
    let stop: (() => void) | null = null;
    try {
      stop = await source.onChange((isFocusedNow) => {
        if (disposed || gen !== nativeGeneration) return;
        nativeEventSeq += 1;
        latestNativeValue = isFocusedNow;
        setWindowFocused(isFocusedNow);
      });
      if (disposed || gen !== nativeGeneration) {
        stop();
        return;
      }
      unlisten = stop;
      const seqBeforeQuery = nativeEventSeq;
      const isNow = await source.isFocused();
      if (disposed || gen !== nativeGeneration) {
        unlisten();
        unlisten = null;
        return;
      }
      nativeAttached = true;
      // Reapply the latest live native event if one arrived while `isFocused()` was pending,
      // overriding any intervening DOM blur (e.g. clicking into an embedded child webview).
      setWindowFocused(nativeEventSeq === seqBeforeQuery ? isNow : (latestNativeValue ?? isNow));
    } catch {
      if (stop !== null) {
        try {
          stop();
        } catch {
          // Ignore cleanup failure after partial native registration.
        }
      }
      if (gen === nativeGeneration) {
        unlisten = null;
        nativeAttached = false;
      }
    }
  })();

  return () => {
    if (disposed) return;
    disposed = true;
    if (unlisten !== null) {
      unlisten();
      unlisten = null;
    }
    if (gen === nativeGeneration) {
      nativeGeneration += 1;
      nativeAttached = false;
    }
  };
}

/** Test-only: reset window focus tracking to default foreground DOM-fallback mode. */
export function resetWindowFocusForTest(initialFocused = true): void {
  nativeGeneration += 1;
  nativeAttached = false;
  nativeEventSeq = 0;
  setWindowFocused(initialFocused);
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
