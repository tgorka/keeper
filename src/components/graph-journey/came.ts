/**
 * A click is for what the hand saw (all-in-river, Story 4.5). A stone that has just come, a row that moved up because the one above it
 * went, a bank whose stones stepped on under the wheel: another thing lies under a pointer that never moved, and a click that was on its
 * way falls on it. By the first click of two a person went into a folder, and by the second into the one that stood there then.
 *
 * So what comes or changes its place marks itself ({@link came}), and one listener lets no click through to it that the hand made before
 * anybody can have seen it. Of a second click only the thing that heard the first hears more. Keys and screen readers press what has the
 * focus, and are never held back.
 */
import { type RefObject, useLayoutEffect } from "react";

/** Nobody answers to what they see in less, so no click made sooner was aimed at it; and nobody notices that it was waited for. */
export const SEEN_MS = 200;

/** When what stands in an element came there, or moved, by the page's clock. */
const cameAt = new WeakMap<Element, number>();

/** What stands in `el` came or changed its place. It is seen once it is painted, which a busy page does a while later. */
export function came(el: Element | null): void {
  if (el === null) return;
  const now = () => cameAt.set(el, performance.now());
  now();
  requestAnimationFrame(() => setTimeout(now));
}

/** {@link came}, as `el` comes to stand and whenever one of `where` changes. */
export function useCame(el: RefObject<Element | null>, ...where: readonly unknown[]): void {
  // biome-ignore lint/correctness/useExhaustiveDependencies: by what it stands at.
  useLayoutEffect(() => came(el.current), where);
}

/** What one click is for: a row with all of its line, a button, else the stone. */
const PRESSED = ".journey-vlist-row, button, a, [data-place]";
/** What heard the first click of a series; `null` where that was held back, and the next one begins anew. */
let first: Element | null = null;
let heard = true;

function isEarly(target: Element, timeStamp: number): boolean {
  const now = performance.now();
  // A time of another clock's says nothing, and it is now.
  const made = timeStamp > 0 && timeStamp <= now ? timeStamp : now;
  for (let at: Element | null = target; at !== null; at = at.parentElement) {
    const came = cameAt.get(at);
    if (came !== undefined && made < came + SEEN_MS) return true;
  }
  return false;
}

const hear = (event: globalThis.MouseEvent) => {
  const { type, detail, target, timeStamp } = event;
  if (detail === 0 || !(target instanceof Element)) return;
  const on = target.closest(PRESSED);
  if (type === "click") {
    if (detail === 1) first = null;
    heard =
      target.closest(".journey-map [data-place]") === null ||
      (first === null ? !isEarly(target, timeStamp) : on === first);
    if (heard) first ??= on;
  }
  if (heard) return;
  event.preventDefault();
  event.stopPropagation();
};
if (typeof window !== "undefined") {
  window.addEventListener("click", hear, true);
  window.addEventListener("dblclick", hear, true);
}
