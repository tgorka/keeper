/**
 * The rectangle the shell lays T3's client over (AA/AD-5): where it is and whether the client shows, said
 * at most once a frame and only when it changed. While something of keeper's would stand over it the
 * client is hidden, and it returns once that is gone. So it is where the slot is out of reach, under an
 * open file or an unfolded search, and until what the slot stands on has come to rest: a native view
 * fades and moves with nothing.
 */
import { type RefObject, useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import { type CompanionInsideRect, companionInsidePlace } from "@/lib/ipc/companion-inside";
import { covered, floating, toasts } from "./covers";

type Say = (place: CompanionInsideRect) => Promise<void>;

/** One answer at a time and the newest place last: a late "shown" would leave the view over the map. */
export function inTurn(say: Say): (place: CompanionInsideRect) => void {
  let next: CompanionInsideRect | null = null;
  let saying = false;
  const run = async () => {
    saying = true;
    while (next !== null) {
      const place = next;
      next = null;
      try {
        await say(place);
      } catch (raw: unknown) {
        logFailure("companion.inside.place")(raw);
      }
    }
    saying = false;
  };
  return (place) => {
    next = place;
    if (!saying) void run();
  };
}

/**
 * How long a toast must stand on the client before that gives way. A host makes room for a toast once it
 * has seen it; to hide the client for the moment between would take the keyboard from whoever writes in it.
 */
const TOAST_STAYS_MS = 300;

const HUNDREDTH = 100;
const px = (value: number) => Math.round(value * HUNDREDTH) / HUNDREDTH;
const same = (a: CompanionInsideRect | null, b: CompanionInsideRect) =>
  a !== null &&
  a.x === b.x &&
  a.y === b.y &&
  a.width === b.width &&
  a.height === b.height &&
  a.shown === b.shown;

/** What puts a slot out of reach though nothing floats over it. */
export const OUT_OF_REACH = "[inert], [data-sunk]";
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
  let last: CompanionInsideRect | null = null;
  let frame = 0;
  let toastSince: number | null = null;
  const tell = (place: CompanionInsideRect) => {
    if (same(last, place)) return;
    last = place;
    say(place);
    onPlace(place);
  };
  const measure = () => {
    frame = 0;
    const area = slot.getBoundingClientRect();
    const over = wanted ? floating(root, slot) : [];
    const said = wanted ? toasts() : [];
    if (!covered(said, area)) toastSince = null;
    else toastSince ??= performance.now();
    const stays = toastSince !== null && performance.now() - toastSince >= TOAST_STAYS_MS;
    const moving = wanted && moves(around);
    const shown =
      wanted &&
      area.width >= least.width &&
      area.height >= least.height &&
      !stays &&
      !moving &&
      slot.closest(OUT_OF_REACH) === null &&
      !covered(over, area);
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
    if (frame === 0) frame = requestAnimationFrame(measure);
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
      ask();
    },
    stop() {
      cancelAnimationFrame(frame);
      size.disconnect();
      page.disconnect();
      window.removeEventListener("resize", ask);
      if (last?.shown) tell({ ...last, shown: false });
    },
  };
}

/** The one line to the shell, whichever slot speaks. */
const sayPlace = inTurn(companionInsidePlace);

const under = (place: Least, least: Least | undefined): boolean =>
  least !== undefined && (place.width < least.width || place.height < least.height);

/** Hold the view in `slot` while `wanted`; answers whether it is on screen now, and whether it has the room. */
export function useCompanionSlot(
  slot: RefObject<HTMLElement | null>,
  wanted: boolean,
  least?: Least,
): { shown: boolean; small: boolean } {
  const [shown, setShown] = useState(false);
  const [small, setSmall] = useState(false);
  const follower = useRef<SlotFollower | null>(null);
  useEffect(() => {
    if (slot.current === null) return;
    const onPlace = (place: CompanionInsideRect) => {
      setShown(place.shown);
      setSmall(under(place, least));
    };
    const following = followSlot(slot.current, sayPlace, onPlace, least);
    follower.current = following;
    return () => {
      follower.current = null;
      following.stop();
    };
  }, [slot, least]);
  useEffect(() => follower.current?.wants(wanted && !small), [wanted, small]);
  return { shown, small };
}
