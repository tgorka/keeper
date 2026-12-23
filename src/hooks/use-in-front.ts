/**
 * Whether the person can be looking at this window now: it is on screen, and it is the one they use.
 *
 * A message that arrives in a window which is minimised, hidden or behind another has not been read by
 * anybody. {@link isInFront} is the one answer, for whoever acts later than it was drawn: ask it again at
 * that moment. {@link useInFront} draws by the same.
 */
import { useSyncExternalStore } from "react";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";

/**
 * Whether the window has the focus, by what its own events said last. `document.hasFocus()` is asked
 * once, before there was any: in WebKit it still answers what was before the event while the event is
 * heard, and nothing says when it changes its mind.
 */
let focused = typeof document !== "undefined" && document.hasFocus();
const hearers = new Set<() => void>();

const says = (now: boolean) => () => {
  if (focused === now) return;
  focused = now;
  for (const heard of hearers) heard();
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

/** Whether this window is in front at this moment. */
export function isInFront(): boolean {
  if (document.visibilityState !== "visible") return false;
  // A phone shows one app at a time, and its page has no focus until the first touch.
  return focused || isReducedCapabilityPlatform(capabilitiesStore.getState());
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
