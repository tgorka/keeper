/** What a room was opened by, and where the focus goes as it closes: there, else to the row nearest to it, else to the stone. */

export interface Opener {
  readonly on: HTMLElement;
  /** A row of the map: which one, of what stone, and where in its list. */
  readonly row: {
    readonly name: "row" | "placeRow";
    readonly id: string;
    readonly at: number;
  } | null;
}

/** A press gives a button no focus in a Mac's web view: one this short a while ago is what opened it. */
const PRESSED_MS = 3_000;
const ATTRIBUTE = { row: "data-row", placeRow: "data-place-row" } as const;
const STONE =
  '[data-place="river"] [data-stone-button], [data-place-stone] [data-focus-home], [data-search-answer]';

const listOf = (on: Element, name: keyof typeof ATTRIBUTE): HTMLElement[] => [
  ...(on.closest('[data-place="river"]')?.querySelectorAll<HTMLElement>(`[${ATTRIBUTE[name]}]`) ??
    []),
];

export function openerNow(pressed: { on: Element; at: number } | null): Opener | null {
  const { activeElement, body } = document;
  const recent =
    pressed !== null && performance.now() - pressed.at < PRESSED_MS ? pressed.on : null;
  const on = activeElement === null || activeElement === body ? recent : activeElement;
  if (!(on instanceof HTMLElement)) return null;
  for (const name of ["placeRow", "row"] as const) {
    const row = on.closest<HTMLElement>(`[${ATTRIBUTE[name]}]`);
    const id = row?.dataset[name];
    if (row !== null && id !== undefined) {
      return { on, row: { name, id, at: listOf(row, name).indexOf(row) } };
    }
  }
  return { on, row: null };
}

/** `null`: there is nothing of the map to give it to, or a file stands open there, which takes it itself, with its caret. */
export function findOpener(opener: Opener | null, ground: Element | null): HTMLElement | null {
  const file = ground?.querySelector("[data-file-box]:not([data-hidden])") ?? null;
  if (file !== null && opener !== null && !file.contains(opener.on)) return null;
  if (opener?.on.isConnected === true) return opener.on;
  const stone = ground?.querySelector<HTMLElement>(STONE) ?? null;
  if (opener?.row != null && stone !== null) {
    const { name, id, at } = opener.row;
    const rows = listOf(stone, name);
    const row = rows.find((one) => one.dataset[name] === id) ?? rows[Math.min(at, rows.length - 1)];
    if (row !== undefined) return row;
  }
  return stone;
}
