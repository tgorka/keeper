/**
 * A click is for what the hand saw (all-in-river, Story 4.5). A stone that has just come, a row that moved up because the one above it
 * went, a bank whose stones stepped on under the wheel: another thing lies under a pointer that never moved, and a click that was on its
 * way falls on it. By the first click of two a person went into a folder, and by the second into the one that stood there then.
 *
 * So what comes or changes its place marks itself ({@link came}), and the map, which hears each click first (`file-press.ts`), lets none
 * through to it that the hand made before anybody can have seen it ({@link isUnseen}). Keys and screen readers press what has the focus,
 * and are never held back.
 */
import { type RefObject, useLayoutEffect } from "react";

/** Nobody answers to what they see in less, so no click made sooner was aimed at it; and nobody notices that it was waited for. */
export const SEEN_MS = 200;
/** Small clock-coarsening tolerance when an event's timeStamp sits slightly ahead of performance.now(). */
const AHEAD_MOST_MS = 50;
/** Past this a timestamp behind the page's clock is taken to be of another origin, not a late click. */
const BEHIND_MOST_MS = 15_000;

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

/** Whether a click on `target` was made, by the page's clock, before what it falls on was seen. A zero or mismatched clock time says nothing. */
export function isUnseen(target: Element, madeAt: number): boolean {
  const now = performance.now();
  if (madeAt <= 0 || madeAt > now + AHEAD_MOST_MS || now - madeAt > BEHIND_MOST_MS) return false;
  for (let at: Element | null = target; at !== null; at = at.parentElement) {
    const came = cameAt.get(at);
    if (came !== undefined && madeAt < came + SEEN_MS) return true;
  }
  return false;
}
