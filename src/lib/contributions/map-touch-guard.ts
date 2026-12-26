/**
 * What a finger may do on a tablet's river map while "Pen only" is on, and what the hand that holds the pen may do at any time:
 * nothing on the stones, the rows and the flags. The bars, the menus, the dialogs and the Inspector go on answering it.
 *
 * It is refused at the window, before the map hears of it. `touch-action: none` would stop the pen's scrolling as well.
 */
import { onPenNear, penNear } from "@/lib/pen-near";

/** Where a finger does nothing. */
const LOCKED = ".journey-stage";
/** What of it answers a finger all the same. The flags are locked: to free them, add `.place-flags` here. */
const FREE = ".writing-light, .writing-actions, .journey-bank-pager";

/** A press is one up to this long and this far. */
const TAP_MS = 300;
const TAP_PX = 10;
/** A click that does not say what made it is a refused touch's for this long. */
const CLICK_MS = 700;

/**
 * Guards the map in `root` until the returned function is called. `onTap` hears of a short press of one finger that was refused
 * because it is `locked`, and no pen is near.
 */
export function guardMap(root: Element, locked: () => boolean, onTap: () => void): () => void {
  const leave = new AbortController();
  const options = { capture: true, passive: false, signal: leave.signal };
  /** The refused fingers on the glass. */
  const held = new Set<number>();
  /** The pens on it: while there is one, what names no pointer is the pen's, as the menu of a flag that is held. */
  const pens = new Set<number>();
  let tap: { id: number; x: number; y: number; at: number } | null = null;
  let by = "";
  let refusedAt = Number.NEGATIVE_INFINITY;

  const refuses = ({ target }: Event) =>
    target instanceof Element &&
    root.contains(target) &&
    target.closest(LOCKED) !== null &&
    target.closest(FREE) === null &&
    (locked() || penNear());

  const down = (event: PointerEvent) => {
    by = event.pointerType;
    if (by === "pen") pens.add(event.pointerId);
    if (by !== "touch" || !refuses(event)) return;
    // Nor does a note close, which listens here as well for a press beside it.
    event.stopImmediatePropagation();
    refusedAt = performance.now();
    held.add(event.pointerId);
    const { pointerId: id, clientX: x, clientY: y } = event;
    tap = held.size === 1 ? { id, x, y, at: refusedAt } : null;
  };
  const move = (event: PointerEvent) => {
    if (!held.has(event.pointerId)) return;
    event.stopPropagation();
    if (tap !== null && Math.hypot(event.clientX - tap.x, event.clientY - tap.y) > TAP_PX) {
      tap = null;
    }
  };
  const end = (event: PointerEvent) => {
    pens.delete(event.pointerId);
    if (!held.delete(event.pointerId)) return;
    event.stopPropagation();
    refusedAt = performance.now();
    const short = tap !== null && refusedAt - tap.at < TAP_MS;
    tap = null;
    if (event.type !== "pointerup" || !short || !locked() || penNear()) return;
    // A press beside an open menu closes it, and does no more.
    if (root.querySelector('[role="menu"]') === null) onTap();
    else root.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
  };
  window.addEventListener("pointerdown", down, options);
  window.addEventListener("pointermove", move, options);
  window.addEventListener("pointerup", end, options);
  window.addEventListener("pointercancel", end, options);
  // Behind another app no end is told, of a finger or a pen.
  window.addEventListener(
    "blur",
    () => {
      held.clear();
      pens.clear();
      tap = null;
    },
    options,
  );

  // Comes right after the pointer's own word, which says whether it was a finger. Refused here nothing scrolls.
  window.addEventListener(
    "touchstart",
    (event) => {
      if (by !== "touch" || !refuses(event)) return;
      event.stopPropagation();
      if (event.cancelable) event.preventDefault();
    },
    options,
  );

  // One of a key or of a screen reader names no pointer and counts no press: it goes on working.
  const press = (event: MouseEvent) => {
    const { pointerType = "" } = event as Partial<PointerEvent>;
    const late = performance.now() - refusedAt < CLICK_MS;
    const touch =
      pointerType === "touch" ||
      (pointerType === "" &&
        late &&
        pens.size === 0 &&
        (event.type === "contextmenu" || event.detail > 0));
    if (!touch || !refuses(event)) return;
    event.stopPropagation();
    event.preventDefault();
  };
  window.addEventListener("click", press, options);
  window.addEventListener("contextmenu", press, options);

  // `penNear` answers only while somebody follows it.
  const stop = onPenNear(() => {});
  return () => {
    leave.abort();
    stop();
  };
}
