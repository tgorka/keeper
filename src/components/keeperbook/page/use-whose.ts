/**
 * Whose a key or a paste is that nothing on the page has asked for. The page listens on the window, since an undo that went
 * past it would take back a letter somewhere else; but around a file on the map there is a map with keys of its own, and a
 * page can stand hidden under something else.
 */
import { useCallback, useEffect, useRef } from "react";

/** The box an opened file stands in, with its bar and its tools (`graph-journey/open-file/open-file.tsx`). */
const FILE_BOX = "[data-file-box]";

/**
 * Whether what came from `target` is the page's: from the page or its writing bar always, and with the focus nowhere only
 * while the page can be reached, and in a frame only while the pointer is in the file.
 */
export function useWhose(
  root: HTMLElement | null,
  rock: HTMLElement | null,
  framed: boolean,
): (target: EventTarget | null) => boolean {
  const pointing = useRef(false);
  useEffect(() => {
    if (!framed || root === null) return;
    const box = root.closest<HTMLElement>(FILE_BOX);
    const places = box === null ? [root, ...(rock === null ? [] : [rock])] : [box];
    const leave = new AbortController();
    const { signal } = leave;
    const within = () => {
      pointing.current = true;
    };
    const without = () => {
      pointing.current = false;
    };
    for (const place of places) {
      for (const name of ["pointerdown", "pointermove"] as const) {
        place.addEventListener(name, within, { signal, passive: true, capture: true });
      }
      place.addEventListener("pointerleave", without, { signal });
    }
    // Somebody who goes on by the keyboard has left it, wherever the pointer lies.
    document.addEventListener(
      "focusin",
      ({ target }) => {
        if (target instanceof Node && !places.some((place) => place.contains(target))) without();
      },
      { signal },
    );
    return () => leave.abort();
  }, [root, rock, framed]);
  return useCallback(
    (target) => {
      if (root === null) return false;
      if (target instanceof Node && (root.contains(target) || rock?.contains(target) === true)) {
        return true;
      }
      // Around the page and still in its box: the frame gives the focus there, and there is nothing else to press a key for.
      const box = framed ? root.closest(FILE_BOX) : null;
      if (target instanceof Node && target.contains(root) && box?.contains(target) === true) {
        return box.closest("[inert]") === null;
      }
      const nowhere =
        target === document.body || target === document.documentElement || target === document;
      return nowhere && root.closest("[inert]") === null && (!framed || pointing.current);
    },
    [root, rock, framed],
  );
}
