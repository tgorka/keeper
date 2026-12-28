/**
 * What of a card a person has had before their eyes (all-in-river story 4.5): the boxes around it cut what does not fit, and a
 * press by a key or a voice reaches a button that nobody sees. Measured in pixels from the card's top, so that a long quotation
 * counts line by line and not as one thing.
 */

/** A stretch of the card, from its top. */
export type Span = readonly [from: number, to: number];

/** On the card, over its lower end while there is more below: it hides what is under it. */
export const OVER_CARD = "[data-over-card]";
/** So much of the last thing seen stays in sight when the next is brought there. */
const AGAIN_PX = 32;
/** What nobody sees is not missing. */
const NOTHING_PX = 2;

/** The boxes around `card` that cut what does not fit, the nearest first. */
export function cutsOf(card: Element): readonly Element[] {
  const cuts: Element[] = [];
  for (let at = card.parentElement; at !== null && at !== document.body; at = at.parentElement) {
    if (/auto|scroll|hidden|clip/.test(getComputedStyle(at).overflowY)) cuts.push(at);
  }
  return cuts;
}

/** From where to where on the screen all of `cuts` let something through. */
function gap(cuts: readonly Element[]): { top: number; bottom: number } {
  const boxes = cuts.map((cut) => cut.getBoundingClientRect());
  return {
    top: Math.max(0, ...boxes.map(({ top }) => top)),
    bottom: Math.min(window.innerHeight, ...boxes.map(({ bottom }) => bottom)),
  };
}

/** What of `card` is in sight now; `null`: nothing. */
export function spanInSight(card: Element, cuts: readonly Element[]): Span | null {
  const { top, bottom } = card.getBoundingClientRect();
  const through = gap(cuts);
  const over = card.querySelector(OVER_CARD)?.getBoundingClientRect().top ?? bottom;
  const from = Math.max(top, through.top) - top;
  const to = Math.min(bottom, through.bottom, over) - top;
  return from < to ? [from, to] : null;
}

/** `spans` with one more, those that meet as one. */
export function joined(spans: readonly Span[], more: Span): readonly Span[] {
  const all: Span[] = [];
  for (const [from, to] of [...spans, more].sort(([a], [b]) => a - b)) {
    const last: Span | undefined = all[all.length - 1];
    if (last !== undefined && from <= last[1] + NOTHING_PX) {
      all[all.length - 1] = [last[0], Math.max(last[1], to)];
    } else all.push([from, to]);
  }
  return all;
}

/** Where what is above `end` was not in sight yet, the first such place; `null`: all of it was. */
export function firstUnseen(spans: readonly Span[], end: number): number | null {
  const first: Span | undefined = spans[0];
  const to = first === undefined || first[0] > NOTHING_PX ? 0 : first[1];
  return to >= end - NOTHING_PX ? null : to;
}

/** Whether all of `buttons` can be seen and pressed: no box cuts them and nothing lies over them. */
export function areInSight(buttons: Element, cuts: readonly Element[]): boolean {
  const { top, bottom } = buttons.getBoundingClientRect();
  const through = gap(cuts);
  if (top < through.top - NOTHING_PX || bottom > through.bottom + NOTHING_PX) return false;
  return [...buttons.children].every((button) => {
    const box = button.getBoundingClientRect();
    // Asked of what is drawn there, for anything may lie over it. Only where nothing is drawn (a test) nothing can be asked.
    const over = document.elementFromPoint?.(
      (box.left + box.right) / 2,
      (box.top + box.bottom) / 2,
    );
    return over === undefined || buttons.contains(over);
  });
}

/** Scroll so that what stands `at` pixels below the top of `card` is the first thing in sight, with a little of what is above it. */
export function bringIntoSight(card: Element, at: number, cuts: readonly Element[]): void {
  for (const cut of cuts) {
    if (!/auto|scroll/.test(getComputedStyle(cut).overflowY)) continue;
    const top = Math.max(0, cut.getBoundingClientRect().top);
    cut.scrollTop += card.getBoundingClientRect().top + at - AGAIN_PX - top;
  }
}
