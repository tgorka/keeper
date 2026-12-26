/**
 * The rectangle the shell lays T3's client over (AA/AD-5): where it is and whether the client shows, said
 * at most once a frame and only when it changed. While something of keeper's would stand over it the
 * client is hidden, and it returns once that is gone.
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

export interface SlotFollower {
  /** Whether there is a page of T3's to show. */
  wants(shown: boolean): void;
  /** The slot goes away: the view is hidden at once, not a frame later. */
  stop(): void;
}

/** Follow `slot`; `onPlace` hears each place as it is said. */
export function followSlot(
  slot: HTMLElement,
  say: (place: CompanionInsideRect) => void,
  onPlace: (place: CompanionInsideRect) => void = () => {},
): SlotFollower {
  const root = document.getElementById("root") ?? slot.closest("body > *");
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
    const shown = wanted && area.width >= 1 && area.height >= 1 && !stays && !covered(over, area);
    tell({
      x: px(area.left),
      y: px(area.top),
      width: px(area.width),
      height: px(area.height),
      shown,
    });
    // What floats may move without a word of the page's: a toast slides in, a menu grows.
    if (over.length + said.length > 0) ask();
  };
  const ask = () => {
    if (frame === 0) frame = requestAnimationFrame(measure);
  };
  const size = new ResizeObserver(ask);
  size.observe(slot);
  const page = new MutationObserver(ask);
  page.observe(document.body, { childList: true, subtree: true });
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

/** Hold the view in `slot` while `wanted`; answers whether it is on screen now. */
export function useCompanionSlot(slot: RefObject<HTMLElement | null>, wanted: boolean): boolean {
  const [shown, setShown] = useState(false);
  const follower = useRef<SlotFollower | null>(null);
  useEffect(() => {
    if (slot.current === null) return;
    const following = followSlot(slot.current, sayPlace, (place) => setShown(place.shown));
    follower.current = following;
    return () => {
      follower.current = null;
      following.stop();
    };
  }, [slot]);
  useEffect(() => follower.current?.wants(wanted), [wanted]);
  return shown;
}
