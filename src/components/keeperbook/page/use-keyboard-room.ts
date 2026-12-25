import { useCallback, useEffect, useRef } from "react";

/** The line one writes on stays this far above the keys (design §4). */
const CLEAR = 48;
/** A window lower than it was by more than this has a keyboard under it, and not only a bar that slid in. */
const KEYBOARD = 100;

/**
 * Moves the page by pixels the way a wheel does, which is the one way the surface takes from outside.
 */
function scrollPage(root: HTMLElement, dy: number): void {
  const surface = root.querySelector('[aria-label="Writing area"]');
  surface?.dispatchEvent(new WheelEvent("wheel", { deltaY: dy, bubbles: true, cancelable: true }));
}

const height = () => window.visualViewport?.height ?? window.innerHeight;

export interface KeyboardRoom {
  /** The line with the caret stands between these heights of the window. */
  onCaretLine(top: number, bottom: number): void;
  /** The person moved the page: from here on the view is theirs. */
  onMoved(): void;
}

/** Keeps the line one writes on in sight, and gives the old view back when the on-screen keyboard closes. */
export function useKeyboardRoom(root: HTMLElement | null, clearTop: number): KeyboardRoom {
  const pushed = useRef(0);
  const tallest = useRef(0);
  const last = useRef({ root, clearTop });
  last.current = { root, clearTop };

  const open = useCallback(() => {
    tallest.current = Math.max(tallest.current, height());
    return tallest.current - height() > KEYBOARD;
  }, []);

  const move = useCallback((dy: number) => {
    const { root: page } = last.current;
    if (page !== null && Math.abs(dy) >= 1) scrollPage(page, dy);
  }, []);

  const onCaretLine = useCallback(
    (top: number, bottom: number) => {
      const { root: page, clearTop: bar } = last.current;
      if (page === null) return;
      const area = page.getBoundingClientRect();
      const seen = window.visualViewport;
      const end = seen ? seen.offsetTop + seen.height : window.innerHeight;
      const covered = open();
      const least = area.top + bar;
      // Without a keyboard the line only has to be on the page's own window.
      const most = Math.min(area.bottom, end) - (covered ? CLEAR : 0);
      let by = 0;
      if (bottom > most) by = Math.min(bottom - most, Math.max(0, top - least));
      else if (top < least) by = top - least;
      if (by === 0) return;
      if (covered) pushed.current += by;
      move(by);
    },
    [open, move],
  );

  useEffect(() => {
    if (root === null) return;
    open();
    const seen = window.visualViewport;
    const onResize = () => {
      if (open() || pushed.current === 0) return;
      const back = -pushed.current;
      pushed.current = 0;
      move(back);
    };
    seen?.addEventListener("resize", onResize);
    return () => seen?.removeEventListener("resize", onResize);
  }, [root, open, move]);

  const onMoved = useCallback(() => {
    pushed.current = 0;
  }, []);
  return { onCaretLine, onMoved };
}
