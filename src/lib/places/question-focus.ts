/**
 * The focus the map gives back by itself once a question over an unsaved file is answered.
 *
 * The question goes with the button that was pressed, and what stands in the river takes the focus.
 * Whoever watches for the person moving on ("Ask about this…", a row of "Conversations about this")
 * would take that for the person's own step and drop what they had just said yes to.
 */
let giving = false;

/** Whether the focus that moves right now is given back by the map, and moved by nobody. */
export const givesFocusBack = (): boolean => giving;

/** Runs `give`, which moves the focus, as the map's own doing. */
export function giveFocusBack(give: () => void): void {
  giving = true;
  try {
    give();
  } finally {
    giving = false;
  }
}
