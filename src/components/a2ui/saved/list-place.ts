/** Where a person is in the list of saved states: what scrolls it, and whether a part of it is in sight (D-125). */
import { useEffect, useState } from "react";

export interface Scrolled {
  readonly box: HTMLElement;
  readonly top: number;
}

/** What scrolls `element`, itself or something it stands in, and how far it is. */
export function scrolledNow(element: HTMLElement | null): Scrolled | null {
  for (let box = element; box !== null; box = box.parentElement) {
    const scrolls = /auto|scroll/.test(getComputedStyle(box).overflowY);
    if (scrolls && box.scrollHeight > box.clientHeight) return { box, top: box.scrollTop };
  }
  return null;
}

/** What the headings that stay cover at the top, and `Jump to device copies` at the bottom. */
const [ABOVE, BELOW] = [40, 48];

/**
 * Scrolls the list no further than it takes to see all of `element`, or until it stands `atTop`. The list
 * alone: `scrollIntoView` moves whatever is around it as well.
 */
export function intoSight(element: HTMLElement, atTop?: "atTop"): void {
  const box = scrolledNow(element)?.box;
  if (box === undefined) return;
  const [seen, its] = [box.getBoundingClientRect(), element.getBoundingClientRect()];
  // Hidden, it has no place.
  if (its.height === 0) return;
  const up = its.top - seen.top - (atTop ? 0 : ABOVE);
  const down = its.bottom - seen.bottom + BELOW;
  if (atTop || up < 0) box.scrollTop += up;
  else if (down > 0) box.scrollTop += Math.min(up, down);
}

/** The focus to `row`, and all of it in sight. */
export function focusOn(row: HTMLElement): void {
  row.focus({ preventScroll: true });
  intoSight(row);
}

/** Whether the focus is in `list`, on what holds it, or nowhere, as after the button that had it is gone. */
export function isHere(list: HTMLElement | null): boolean {
  const now = document.activeElement;
  return now === null || list === null || list.contains(now) || now.contains(list);
}

/** Whether nothing has the focus, or only what holds `list`. */
export function isLost(list: HTMLElement | null): boolean {
  return isHere(list) && !list?.contains(document.activeElement);
}

/** Whether `element` is further down than what is seen of `list`. */
export function useBelowSight(element: HTMLElement | null, list: HTMLElement | null): boolean {
  const [below, setBelow] = useState(false);
  useEffect(() => {
    setBelow(false);
    if (element === null || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(([seen]) => {
      const top = Math.max(0, list?.getBoundingClientRect().top ?? 0);
      setBelow(seen !== undefined && !seen.isIntersecting && seen.boundingClientRect.top > top);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [element, list]);
  return below;
}
