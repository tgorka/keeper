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
/** Whether an event of the window's said it already. */
let said = false;

if (typeof window !== "undefined") {
  const says = (now: boolean) => () => {
    focused = now;
    said = true;
  };
  window.addEventListener("focus", says(true));
  window.addEventListener("blur", says(false));
  // A window that was in front before this loaded gets no event of it. Whoever presses something in it
  // uses it.
  const used = () => {
    if (!said) focused = true;
  };
  for (const press of ["pointerdown", "keydown"]) {
    window.addEventListener(press, used, { capture: true, passive: true });
  }
}

/** Whether this window is in front at this moment. */
export function isInFront(): boolean {
  if (document.visibilityState !== "visible") return false;
  // A phone shows one app at a time, and its page has no focus until the first touch.
  return focused || isReducedCapabilityPlatform(capabilitiesStore.getState());
}

const CHANGES = ["focus", "blur", "pointerdown", "keydown"];

function onChange(changed: () => void): () => void {
  for (const name of CHANGES) window.addEventListener(name, changed);
  document.addEventListener("visibilitychange", changed);
  const unhear = capabilitiesStore.subscribe(changed);
  return () => {
    for (const name of CHANGES) window.removeEventListener(name, changed);
    document.removeEventListener("visibilitychange", changed);
    unhear();
  };
}

export function useInFront(): boolean {
  return useSyncExternalStore(onChange, isInFront);
}
