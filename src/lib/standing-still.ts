/**
 * What cannot be taken back is pressed only on a card that has stood still in sight for a moment (all-in-river story 4.5): on a
 * busy page a stone changes under the pointer while it loads, and the click falls on what has only just come.
 *
 * The moment runs from when the card last came, moved, changed its size or said something else, whatever the cause: a row above
 * it, a picture or a text that came late, a scroll, a resize, the stone itself. It is the card that is measured, not the cause,
 * so what changes somewhere on the page, or in the card without moving anything (a clock), never holds a person up. A click is asked when the hand made it.
 */
import { type RefObject, useCallback, useLayoutEffect, useRef, useState } from "react";
import { type Click, followPresses, heldSince, meantForAnother, RIPE_MS } from "@/lib/presses";

/** Between two looks at a card that has come to rest: what moves it without a word is seen then, and at the press itself. */
const LOOK_MS = 250;

/** Where a card stands and how large it is, in whole pixels: what nobody sees is no movement. */
function placeOf(card: Element): string {
  const { left, top, width, height } = card.getBoundingClientRect();
  return [left, top, width, height].map(Math.round).join(" ");
}

export interface Still {
  /** It has stood for its moment: what decides may look ready. */
  readonly ready: boolean;
  /** Whether `click` was made on the card as it stands now, after its moment. One that was not begins the moment anew. */
  counts(click: Click): boolean;
}

/** Whether the card in `ref` stands still. `says`: what a person reads on it; when that is another text the moment begins anew. */
export function useStandsStill(ref: RefObject<Element | null>, says: string): Still {
  const [ready, setReady] = useState(false);
  /** Where it was seen last, and since when it is there. */
  const seen = useRef<{ place: string; atMs: number } | null>(null);

  const look = useCallback((): number => {
    const place = ref.current === null ? "" : placeOf(ref.current);
    if (seen.current === null || seen.current.place !== place) {
      seen.current = { place, atMs: Date.now() };
      setReady(false);
    }
    return seen.current.atMs;
  }, [ref]);

  useLayoutEffect(followPresses, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `says` is what begins it anew.
  useLayoutEffect(() => {
    seen.current = null;
    let frame = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // While it settles it is looked at with every frame; at rest now and then, and when something says that it may have moved.
    const watch = () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      if (Date.now() - look() >= RIPE_MS) {
        setReady(true);
        timer = setTimeout(watch, LOOK_MS);
      } else frame = requestAnimationFrame(watch);
    };
    watch();
    const card = ref.current;
    const resized = new ResizeObserver(watch);
    if (card !== null) resized.observe(card);
    window.addEventListener("scroll", watch, true);
    window.addEventListener("resize", watch);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      resized.disconnect();
      window.removeEventListener("scroll", watch, true);
      window.removeEventListener("resize", watch);
    };
  }, [says, look, ref]);

  const counts = useCallback(
    (click: Click): boolean => {
      // The page may have been too busy to see it move: it is looked at once more, now.
      const atMs = look();
      if (meantForAnother(atMs, click)) return false;
      // A key that went down before the card had stood answers nothing, however late it is let go.
      return click.detail > 0 || !heldSince(atMs + RIPE_MS);
    },
    [look],
  );
  return { ready, counts };
}
