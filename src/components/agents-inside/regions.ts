/** F6 and Shift+F6 go round what a room of the companion has: keeper's menu, what is keeper's in it, the client. */

export interface Region {
  holds(): boolean;
  /** Goes there; `false` where there is nothing to go to. */
  enter(): boolean;
}

const rail = () =>
  document.querySelector<HTMLElement>("nav[data-companion-menu], nav[data-river-menu]");

/** keeper's own menu, at the entry of what the person looks at. */
export const RAIL: Region = {
  holds: () => rail()?.contains(document.activeElement) === true,
  enter() {
    const entry =
      rail()?.querySelector<HTMLElement>("[aria-current='page']") ??
      rail()?.querySelector<HTMLElement>("[data-slot='companion-entry']");
    entry?.focus();
    return entry != null;
  },
};

/** From `from`, else from the one that holds the keyboard, to the next one there is. */
export function goRound(all: readonly Region[], back: boolean, from: number | null = null): void {
  const at = from ?? all.findIndex(({ holds }) => holds());
  for (let step = 1; step <= all.length; step += 1) {
    const next = (at + (back ? -step : step) + 2 * all.length) % all.length;
    if (all[next].enter()) return;
  }
}
