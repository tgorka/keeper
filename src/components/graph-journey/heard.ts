/**
 * What a press shows while its answer is on the way: a big folder, a part of the map that comes with the
 * press, a file that has to be looked for in the drives. The mark is `river.css`'s `[data-going]`; it
 * waits a moment before it is seen, so what comes at once does not flicker.
 */

/** Marks each of `pressed` as heard, until the function handed back is called. */
export function heard(...pressed: readonly (Element | null)[]): () => void {
  for (const one of pressed) one?.setAttribute("data-going", "");
  return () => {
    for (const one of pressed) one?.removeAttribute("data-going");
  };
}

/** A row with all of its line, or the stone a name stands on. */
export const wholeOf = (one: Element): Element => one.closest(".journey-face-row, li") ?? one;

/** A press is what somebody waits for this long after it; later it is about something else. */
const RECENT_MS = 1_000;
const PRESSABLE = "button, a[href], [role^='menuitem'], [data-row]";
let last: Element | null = null;
let at = 0;
const note = ({ target }: Event) => {
  last = target instanceof Element ? target.closest(PRESSABLE) : null;
  at = performance.now();
};
if (typeof window !== "undefined") {
  window.addEventListener("pointerdown", note, true);
  window.addEventListener("keydown", note, true);
}

/** What was pressed just now; the name of the stone they are on where a menu took the press with it. */
export function pressedNow(): Element | null {
  if (last === null || performance.now() - at > RECENT_MS) return null;
  if (last.isConnected) return last.matches("[data-row]") ? wholeOf(last) : last;
  return document.querySelector(".journey-map [data-place='river'] h3");
}
