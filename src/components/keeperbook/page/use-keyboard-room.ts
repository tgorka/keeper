import { useCallback, useEffect, useRef } from "react";
import type { PageView } from "@/lib/keeperbook/tools";
import type { PageDoc } from "@/lib/keeperbook/types";
import { placeAt, topOf } from "./page-geometry";

/** The line one writes on stays this far above the keys (design §4). */
const CLEAR = 48;
/** A window lower than it was by more than this has a keyboard under it, and not only a bar that slid in. */
const KEYBOARD = 100;

/** Moves the page by pixels the way a wheel does, which is the one way the surface takes from outside. */
function scrollPage(root: HTMLElement, dy: number): void {
  root
    .querySelector('[aria-label="Writing area"]')
    ?.dispatchEvent(new WheelEvent("wheel", { deltaY: dy, bubbles: true, cancelable: true }));
}

const height = () => window.visualViewport?.height ?? window.innerHeight;

/** The surface measures itself after the frame in which the window changed; what moves it has to come later. */
function onceMeasured(act: () => void): () => void {
  let frame = requestAnimationFrame(() => {
    frame = requestAnimationFrame(act);
  });
  return () => cancelAnimationFrame(frame);
}

export interface KeyboardRoom {
  /** The line with the caret stands between these heights of the window. */
  onCaretLine(top: number, bottom: number): void;
  /** The person moved the page: from here on the view is theirs. */
  onMoved(): void;
}

export interface KeyboardRoomOptions {
  readonly root: HTMLElement | null;
  /** Pixels of the page's window under its header. */
  readonly clearTop: number;
  readonly view: PageView | null;
  readonly doc: PageDoc;
  /** The window has another size, and the surface knows it: the box being written tells its line again. */
  onResized(): void;
}

/** Keeps the line one writes on in sight, and gives the old view back when the on-screen keyboard closes. */
export function useKeyboardRoom(options: KeyboardRoomOptions): KeyboardRoom {
  const { root } = options;
  const last = useRef(options);
  last.current = options;
  const tallest = useRef(0);
  /** What stood at the top before the keyboard pushed the page, by its row: others may make room above it. */
  const before = useRef<{ readonly band: string; readonly y: number } | null>(null);

  const isOpen = useCallback(() => {
    tallest.current = Math.max(tallest.current, height());
    return tallest.current - height() > KEYBOARD;
  }, []);

  const onCaretLine = useCallback(
    (top: number, bottom: number) => {
      const { root: page, clearTop, view, doc } = last.current;
      if (page === null) return;
      const area = page.getBoundingClientRect();
      const seen = window.visualViewport;
      const end = seen ? seen.offsetTop + seen.height : window.innerHeight;
      const covered = isOpen();
      const least = area.top + clearTop;
      // Without a keyboard the line only has to be on the page's own window.
      const most = Math.min(area.bottom, end) - (covered ? CLEAR : 0);
      let by = 0;
      if (bottom > most) by = Math.min(bottom - most, Math.max(0, top - least));
      else if (top < least) by = top - least;
      if (Math.abs(by) < 1) return;
      if (covered && view !== null) before.current ??= placeAt(doc, view.y);
      scrollPage(page, by);
    },
    [isOpen],
  );

  useEffect(() => {
    if (root === null) return;
    isOpen();
    let cancel = () => {};
    const onResize = () => {
      cancel();
      cancel = onceMeasured(() => {
        const { view, doc, onResized } = last.current;
        const place = before.current;
        if (!isOpen() && place !== null && view !== null) {
          before.current = null;
          scrollPage(root, (topOf(doc, place) - view.y) * view.scale);
        } else onResized();
      });
    };
    const targets = [window, ...(window.visualViewport ? [window.visualViewport] : [])];
    for (const target of targets) target.addEventListener("resize", onResize);
    return () => {
      cancel();
      for (const target of targets) target.removeEventListener("resize", onResize);
    };
  }, [root, isOpen]);

  const onMoved = useCallback(() => {
    before.current = null;
  }, []);
  return { onCaretLine, onMoved };
}
