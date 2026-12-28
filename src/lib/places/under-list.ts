/**
 * What stands in the river while the list of all places lies over it, from the press that asks for that list on: mounted, as it was
 * left, and out of reach. A native view on it gives way at once (`agents-inside/slot.ts`), and not only when the list has been loaded.
 */
let asker: HTMLElement | null = null;

/** What had the focus when the list was asked for, before that went from under it. */
export const askedFrom = (): HTMLElement | null => asker;

/** Cover the river of `view`, also a stone that comes only now, until the answer is called. */
export function coverRiver(view: Element | null): () => void {
  const { activeElement, body } = document;
  asker = activeElement instanceof HTMLElement && activeElement !== body ? activeElement : null;
  const plane = view?.querySelector(".journey-plane");
  if (plane == null) return () => {};
  const under = new Set<Element>();
  const cover = () => {
    for (const stone of plane.querySelectorAll('[data-place="river"]:not([inert])')) {
      stone.setAttribute("inert", "");
      under.add(stone);
    }
  };
  cover();
  const drawn = new MutationObserver(cover);
  drawn.observe(plane, { childList: true, subtree: true });
  return () => {
    drawn.disconnect();
    for (const stone of under) stone.removeAttribute("inert");
  };
}
