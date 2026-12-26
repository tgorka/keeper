/**
 * Whether a pen is at the glass or was a moment ago: a touch that comes then is the hand that holds it, also when it lands before
 * the pen. It listens for itself while anybody follows it; {@link penNear} knows nothing before that.
 */
import { useSyncExternalStore } from "react";

/** A touch is still the hand's for this long after the pen's last word. */
const HAND_MS = 350;
/** A hovering pen always trembles; without a word for so long it is gone, whatever the browser forgot to say. */
const HOVER_SILENCE_MS = 1_500;

const listeners = new Set<() => void>();
/** The pen that lies on the glass. */
let down: number | null = null;
/** Until when it counts as near without another word. */
let until = Number.NEGATIVE_INFINITY;
let near = false;
let timer: ReturnType<typeof setTimeout> | null = null;

export const penNear = (): boolean => down !== null || performance.now() < until;

/** Tells whoever follows when it changed, and comes back when the time may be over. */
function look(): void {
  if (timer !== null) clearTimeout(timer);
  timer = null;
  const now = penNear();
  if (now && down === null) timer = setTimeout(look, until - performance.now() + 1);
  if (now === near) return;
  near = now;
  for (const listener of [...listeners]) listener();
}

function hear(event: PointerEvent): void {
  if (event.pointerType !== "pen") return;
  const { type, pointerId, buttons, pressure, relatedTarget } = event;
  // From one element to another it has gone nowhere.
  if (type === "pointerout" && relatedTarget !== null) return;
  const presses = buttons !== 0 || pressure > 0;
  // Its events go to somebody else on the page from now on, and it lies there as before.
  if (type === "lostpointercapture" && presses) return;
  const comes = type === "pointerdown" || type === "pointermove";
  if (type === "pointerdown" || (comes && presses)) down = pointerId;
  // One that moves without touching has lifted, though nobody said so. Another pen's end is not this one's.
  else if (pointerId === down) down = null;
  until = performance.now() + (comes ? HOVER_SILENCE_MS : HAND_MS);
  // Asked at every move of the pen: the timer that runs looks for itself whether its time is over.
  if (!near || timer === null || !comes) look();
}

/** Behind another window or another app no pen's end is told. */
function away(): void {
  down = null;
  until = Number.NEGATIVE_INFINITY;
  look();
}

/** What the window hears of a pen. A lost capture is the end of one that does not press any more, if no other word of it came. */
const WORDS = [
  "pointerdown",
  "pointermove",
  "pointerup",
  "pointercancel",
  "pointerout",
  "lostpointercapture",
] as const;
const PASSIVE = { capture: true, passive: true };

/** Hears when a pen comes near and when it has gone. */
export function onPenNear(listener: () => void): () => void {
  if (listeners.size === 0) {
    for (const word of WORDS) window.addEventListener(word, hear, PASSIVE);
    window.addEventListener("blur", away);
    document.addEventListener("visibilitychange", away);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0) return;
    for (const word of WORDS) window.removeEventListener(word, hear, PASSIVE);
    window.removeEventListener("blur", away);
    document.removeEventListener("visibilitychange", away);
    away();
  };
}

export const usePenNear = (): boolean => useSyncExternalStore(onPenNear, penNear);
