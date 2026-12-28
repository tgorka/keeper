/**
 * What cannot be taken back is pressed only on a card that has stood still in sight for a moment (all-in-river story 4.5): on a
 * busy page a stone changes under the pointer while it loads, and the click falls on what has only just come.
 *
 * The moment runs from when the card last came, moved, changed its size or said something else, whatever the cause: a row above
 * it, a picture or a text that came late, a scroll, a resize, the stone itself. It is the card that is measured, not the cause,
 * so what changes somewhere on the page, or in the card without moving anything (a clock), never holds a person up. A click is
 * asked when the hand made it.
 *
 * It does not run while nobody can see the card: under a list or a dialog, or in a window that is hidden. It begins anew when that
 * ends, for the click that closed what lay over the card may have a second one behind it. Nor does it run while the buttons are
 * out of sight, where a key and a voice still reach them.
 *
 * And a card may be longer than what shows of it. Whoever says yes to it has had all of it before their eyes, from its top to the
 * buttons (`in-sight.ts`); a press before that shows the next part instead, so that a key alone leads through it.
 */
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  areInSight,
  bringIntoSight,
  cutsOf,
  firstUnseen,
  joined,
  type Span,
  spanInSight,
} from "@/lib/in-sight";
import { type Click, followPresses, heldSince, meantForAnother, RIPE_MS } from "@/lib/presses";

/** Between two looks at a card that has come to rest: what moves it without a word is seen then, and at the press itself. */
const LOOK_MS = 250;

/** What takes a stone out of reach while something else stands over it: it stays where it stood, and nobody sees it. */
const COVERED = '[inert], [aria-hidden="true"], [data-covered], [data-sunk], [data-listing]';
const COVERS = ["inert", "aria-hidden", "data-covered", "data-sunk", "data-listing"];

/** Whether an active menu (`Options`, right-click, history) is open over the page. */
function hasActiveMenu(): boolean {
  for (const menu of document.querySelectorAll('[role="menu"]')) {
    if (menu.closest(COVERED) === null) return true;
  }
  return false;
}

/** Where a card stands and how large it is, in whole pixels: what nobody sees is no movement. `null`: nobody sees the card. */
function placeOf(card: Element): string | null {
  if (document.visibilityState === "hidden" || card.closest(COVERED) !== null || hasActiveMenu())
    return null;
  const { left, top, width, height } = card.getBoundingClientRect();
  return [left, top, width, height].map(Math.round).join(" ");
}

/** The card as it was seen last. */
interface Seen {
  place: string | null;
  /** Since when it stands there; `null`: nobody sees it. */
  standsMs: number | null;
  /** Since when it stands there with its buttons in sight; `null`: they are not. */
  readyMs: number | null;
}
const NOWHERE: Seen = { place: null, standsMs: null, readyMs: null };

/** What of it was in sight so far, of a card so wide and so long. */
interface Read {
  width: number;
  end: number;
  spans: readonly Span[];
  /** The first part that was not, in pixels from its top; `null`: all of it was. */
  unseen: number | null;
}
const UNREAD: Read = { width: 0, end: 0, spans: [], unseen: 0 };

/** What a press is worth: it counts, or the next part to read was brought into sight for it; `null`: nothing. */
export type Heard = "counts" | "rest" | null;

export interface Still {
  /** It has stood for its moment, and its buttons are in sight: what decides may look ready. */
  readonly ready: boolean;
  /** All that stands above the buttons has been in sight. */
  readonly whole: boolean;
  /** `click` on one of its buttons. `all`: only for a person who has had the whole card in sight. */
  hears(click: Click, all: boolean): Heard;
}

/**
 * Whether `card` stands still, with `buttons` on it, the box around them alone. `says`: what a person reads on it; when that is
 * another text all of this begins anew.
 */
export function useStandsStill(
  card: RefObject<Element | null>,
  buttons: RefObject<Element | null>,
  says: string,
): Still {
  const [ready, setReady] = useState(false);
  const [whole, setWhole] = useState(false);
  const seen = useRef(NOWHERE);
  const read = useRef(UNREAD);
  const cuts = useRef<readonly Element[]>([]);
  // Until then what `bringIntoSight` has just jumped to does not count as read, so the person sees it and "Read the rest first."
  const holdReadUntil = useRef(0);

  const look = useCallback((): Seen => {
    const now = Date.now();
    const was = seen.current;
    const place = card.current === null ? null : placeOf(card.current);
    if (card.current === null || buttons.current === null || place === null) {
      seen.current = NOWHERE;
    } else {
      const stays = was.place === place;
      const isInSight = areInSight(buttons.current, cuts.current);
      seen.current = {
        place,
        standsMs: stays ? was.standsMs : now,
        readyMs: isInSight ? ((stays ? was.readyMs : null) ?? now) : null,
      };
      const { top, width } = card.current.getBoundingClientRect();
      const end = buttons.current.getBoundingClientRect().top - top;
      const roundedWidth = Math.round(width);
      const roundedEnd = Math.round(end);
      // Expanding content above the buttons at the same width (e.g. `Show all` in Settings) adds unread lines;
      // reflowing at another width after it was all read keeps it read.
      if (
        read.current.unseen === null &&
        read.current.width === roundedWidth &&
        roundedEnd > read.current.end + 2
      ) {
        read.current = UNREAD;
      }
      const span = spanInSight(card.current, cuts.current);
      if (read.current.unseen !== null && span !== null && now >= holdReadUntil.current) {
        const sameSize = read.current.width === roundedWidth && read.current.end === roundedEnd;
        const spans = joined(sameSize ? read.current.spans : [], span);
        read.current = {
          width: roundedWidth,
          end: roundedEnd,
          spans,
          unseen: firstUnseen(spans, end),
        };
      }
    }
    const { readyMs } = seen.current;
    setReady(readyMs !== null && now - readyMs >= RIPE_MS);
    setWhole(read.current.unseen === null);
    return seen.current;
  }, [card, buttons]);

  useLayoutEffect(followPresses, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `says` is what begins it anew.
  useLayoutEffect(() => {
    seen.current = NOWHERE;
    read.current = UNREAD;
    holdReadUntil.current = 0;
    setReady(false);
    setWhole(false);
  }, [says]);

  // After the layout: only then is there a `card`, which may be drawn around whoever asks here.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `says` is what begins it anew.
  useEffect(() => {
    let frame = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // While it settles it is looked at with every frame; at rest now and then, and when something says that it may have moved.
    const watch = () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      const { readyMs } = look();
      const now = Date.now();
      if ((readyMs !== null && now - readyMs < RIPE_MS) || now < holdReadUntil.current)
        frame = requestAnimationFrame(watch);
      else timer = setTimeout(watch, LOOK_MS);
    };
    const resize = () => {
      if (card.current !== null) cuts.current = cutsOf(card.current);
      watch();
    };
    resize();
    const resized = new ResizeObserver(resize);
    if (card.current !== null) resized.observe(card.current);
    // Something may come over it and go again between two looks, including a menu mounted anywhere in the document.
    const hasMenuNode = (nodes: NodeList): boolean => {
      for (const node of nodes) {
        if (
          node instanceof Element &&
          (node.matches('[role="menu"]') || node.querySelector('[role="menu"]') !== null)
        ) {
          return true;
        }
      }
      return false;
    };
    const covered = new MutationObserver((records) => {
      if (
        records.some(
          (record) =>
            record.type === "attributes" ||
            hasMenuNode(record.addedNodes) ||
            hasMenuNode(record.removedNodes),
        )
      ) {
        watch();
      }
    });
    covered.observe(document, {
      subtree: true,
      attributes: true,
      attributeFilter: COVERS,
      childList: true,
    });
    let downCovered = false;
    const onDown = (event: Event) => {
      watch();
      if (event.type === "pointerdown") downCovered = seen.current.place === null;
      else if (seen.current.place === null) downCovered = true;
    };
    const onUp = () => {
      if (!downCovered) return;
      downCovered = false;
      seen.current = NOWHERE;
      watch();
    };
    const clearDown = () => {
      downCovered = false;
    };
    window.addEventListener("pointerdown", onDown, true);
    window.addEventListener("mousedown", onDown, true);
    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("mouseup", onUp, true);
    window.addEventListener("pointercancel", clearDown, true);
    window.addEventListener("blur", clearDown);
    window.addEventListener("scroll", watch, true);
    window.addEventListener("resize", resize);
    document.addEventListener("visibilitychange", watch);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      resized.disconnect();
      covered.disconnect();
      window.removeEventListener("pointerdown", onDown, true);
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("mouseup", onUp, true);
      window.removeEventListener("pointercancel", clearDown, true);
      window.removeEventListener("blur", clearDown);
      window.removeEventListener("scroll", watch, true);
      window.removeEventListener("resize", resize);
      document.removeEventListener("visibilitychange", watch);
    };
  }, [says, look, card]);

  const hears = useCallback(
    (click: Click, all: boolean): Heard => {
      // The second click of two is of a hand that pressed twice what stood there before.
      if (click.detail > 1) return null;
      // Made after it had stood for its moment. A key that went down before that answers nothing, however late it is let go.
      const isAfter = (sinceMs: number | null) =>
        sinceMs !== null &&
        !meantForAnother(sinceMs, click) &&
        (click.detail > 0 || !heldSince(sinceMs + RIPE_MS));
      // The page may have been too busy to see it move: it is looked at once more, now.
      const { standsMs, readyMs } = look();
      if (card.current === null || !isAfter(standsMs)) return null;
      const { unseen } = read.current;
      if (all && unseen !== null) {
        bringIntoSight(card.current, unseen, cuts.current);
        holdReadUntil.current = Date.now() + RIPE_MS;
        return "rest";
      }
      if (isAfter(readyMs)) return "counts";
      // A key or a voice pressed what nobody saw: now it is seen, and the next press counts.
      if (readyMs === null) buttons.current?.scrollIntoView({ block: "center" });
      return null;
    },
    [look, card, buttons],
  );
  return { ready, whole, hears };
}
