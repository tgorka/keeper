/**
 * The rectangle the shell lays T3's client over (AA/AD-5): where it is and whether the client shows, said
 * at most once a frame and only when it changed. While something of keeper's would stand over it the
 * client is hidden, and it returns once that is gone. So it is where the slot is out of reach, under an
 * open file or an unfolded search, and until what the slot stands on has come to rest: a native view
 * fades and moves with nothing. It goes at once, and comes only when what its place is free in is drawn.
 */

import { type RefObject, useCallback, useEffect, useRef, useState } from "react";
import { OUT_OF_REACH } from "@/lib/dialog-keys";
import type { CompanionInsideRect } from "@/lib/ipc/companion-inside";
import { inTurn, onInsideHidden, placeInside } from "@/lib/stores/companion-inside";
import { covered, floating, toasts } from "./covers";

export { inTurn };

const ZERO_RECT: CompanionInsideRect = { x: 0, y: 0, width: 0, height: 0, shown: false };

/**
 * How long a toast must stand on the client before that gives way. A host makes room for a toast once it
 * has seen it; to hide the client for the moment between would take the keyboard from whoever writes in it.
 */
const TOAST_STAYS_MS = 300;

/**
 * The client comes so many frames after its place is free. It is there as soon as the shell is told, and keeper's page is drawn later:
 * told in the frame that takes a list away, it lay on that list for one more, and on its way between the stone and the whole window for
 * two where neither was drawn yet (`scripts/companion-live/joint.py`, `over_places`). The page begins a frame once the one before it is
 * drawn, and the second of them is there by then on every screen.
 */
export const DRAWN_FRAMES = 2;
/** A window that is minimised, hidden or on another workspace gets no frames: then the clock ends the wait. */
export const DRAWN_BY_MS = 250;

const HUNDREDTH = 100;
const px = (value: number) => Math.round(value * HUNDREDTH) / HUNDREDTH;
const same = (a: CompanionInsideRect | null, b: CompanionInsideRect) =>
  a !== null &&
  a.x === b.x &&
  a.y === b.y &&
  a.width === b.width &&
  a.height === b.height &&
  a.shown === b.shown;

/** What of the elements around a slot may take it away or move it without its size changing. */
const AROUND = { attributes: true, attributeFilter: ["inert", "data-sunk", "style", "class"] };

const aroundOf = (slot: Element): Element[] => {
  const all: Element[] = [];
  // The body is followed whole already, and hears each element in one way.
  for (let at: Element | null = slot; at !== null && at !== document.body; at = at.parentElement) {
    all.push(at);
  }
  return all;
};

/** Whether something around the slot still fades in or slides: what goes on for ever is not waited for. */
const moves = (around: readonly Element[]): boolean =>
  around.some((one) =>
    (one.getAnimations?.() ?? []).some(
      ({ playState, effect }) =>
        playState === "running" && Number.isFinite(effect?.getComputedTiming().endTime),
    ),
  );

export interface Least {
  width: number;
  height: number;
}

export interface SlotFollower {
  /** Whether there is a page of T3's to show. */
  wants(shown: boolean): void;
  /** Whether its place is free now: the client is there, or on its way. */
  free(): boolean;
  /** Forget the cached placement after an out-of-band hide and re-measure on the next frame. */
  reset(): void;
  /** The slot goes away: the view is hidden at once, not a frame later. */
  stop(): void;
}

/** Follow `slot`; `onPlace` hears each place as it is said. In less than `least` the client never shows. */
export function followSlot(
  slot: HTMLElement,
  say: (place: CompanionInsideRect) => void,
  onPlace: (place: CompanionInsideRect) => void = () => {},
  least: Least = { width: 1, height: 1 },
): SlotFollower {
  const root = document.getElementById("root") ?? slot.closest("body > *");
  const around = aroundOf(slot);
  let wanted = false;
  let everWanted = false;
  let last: CompanionInsideRect | null = null;
  let frame = 0;
  let toastSince: number | null = null;
  /** The frames since the place is free, while the client is still on its way there. */
  let freeFor = 0;
  let drawnBy: ReturnType<typeof setTimeout> | undefined;
  const noWait = () => {
    freeFor = 0;
    clearTimeout(drawnBy);
    drawnBy = undefined;
  };
  const tell = (place: CompanionInsideRect) => {
    if (same(last, place)) return;
    last = place;
    say(place);
    onPlace(place);
  };
  const isFree = (area: DOMRect, over: ReturnType<typeof floating>) =>
    wanted &&
    area.width >= least.width &&
    area.height >= least.height &&
    (toastSince === null || performance.now() - toastSince < TOAST_STAYS_MS) &&
    slot.closest(OUT_OF_REACH) === null &&
    !covered(over, area);
  const measure = (byTheClock: boolean) => {
    frame = 0;
    const area = slot.getBoundingClientRect();
    const over = wanted ? floating(root, slot) : [];
    const said = wanted ? toasts() : [];
    if (!covered(said, area)) toastSince = null;
    else toastSince ??= performance.now();
    const moving = wanted && moves(around);
    const shown = !moving && isFree(area, over);
    if (shown && last?.shown !== true && !byTheClock && freeFor < DRAWN_FRAMES) {
      freeFor += 1;
      drawnBy ??= setTimeout(() => {
        cancelAnimationFrame(frame);
        measure(true);
      }, DRAWN_BY_MS);
      ask();
      return;
    }
    noWait();
    tell({
      x: px(area.left),
      y: px(area.top),
      width: px(area.width),
      height: px(area.height),
      shown,
    });
    // What floats may move without a word of the page's: a toast slides in, a menu grows.
    if (moving || over.length + said.length > 0) ask();
  };
  const ask = () => {
    if (frame === 0) frame = requestAnimationFrame(() => measure(false));
  };
  const size = new ResizeObserver(ask);
  size.observe(slot);
  const page = new MutationObserver(ask);
  page.observe(document.body, { childList: true, subtree: true });
  for (const one of around) page.observe(one, AROUND);
  window.addEventListener("resize", ask);
  ask();
  return {
    wants(shown) {
      wanted = shown;
      if (shown) everWanted = true;
      ask();
    },
    free: () => isFree(slot.getBoundingClientRect(), floating(root, slot)),
    reset() {
      last = ZERO_RECT;
      ask();
    },
    stop() {
      cancelAnimationFrame(frame);
      noWait();
      size.disconnect();
      page.disconnect();
      window.removeEventListener("resize", ask);
      if (last?.shown) tell({ ...last, shown: false });
      else if (last === null && everWanted) say(ZERO_RECT);
    },
  };
}

const under = (place: Least, least: Least | undefined): boolean =>
  least !== undefined && (place.width < least.width || place.height < least.height);

/** Hold the view in `slot` while `wanted`; answers whether it is on screen now, and whether it has the room. */
export function useCompanionSlot(
  slot: RefObject<HTMLElement | null>,
  wanted: boolean,
  least?: Least,
): { shown: boolean; small: boolean; comes(): boolean } {
  const [shown, setShown] = useState(false);
  const [small, setSmall] = useState(false);
  const follower = useRef<SlotFollower | null>(null);
  useEffect(() => {
    if (slot.current === null) return;
    const onPlace = (place: CompanionInsideRect) => {
      setShown(place.shown);
      setSmall(under(place, least));
    };
    const following = followSlot(slot.current, placeInside, onPlace, least);
    const offHidden = onInsideHidden(() => following.reset());
    follower.current = following;
    return () => {
      offHidden();
      follower.current = null;
      following.stop();
    };
  }, [slot, least]);
  useEffect(() => follower.current?.wants(wanted && !small), [wanted, small]);
  const comes = useCallback(() => follower.current?.free() === true, []);
  return { shown, small, comes };
}
