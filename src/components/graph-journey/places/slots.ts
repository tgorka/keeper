/**
 * Where the flags stand, and the room they leave the stones (epic-journey-places, JP/AD-4), pure.
 *
 * Five fixed slots: left above and below the parent, right above and below the children, and the
 * middle of the near bank. A slot is the pin's for good: nothing moves up when another empties. In a
 * wide map a flag is `full` (cloth, name and reading on their own ground); while the inspector is
 * open, incoming links are drawn or the map is tight it is `compact` (cloth and reading in one row),
 * in the same corner. On a phone all five stand in one row over the bottom bar.
 */
import type { Rect } from "../layout";
import { PIN_SLOTS } from "./contract";

export type FlagForm = "full" | "compact" | "phone";

export interface FlagBox extends Rect {
  form: FlagForm;
  /** The open inspector's shade falls on it: its words stand on a darker ground. */
  shaded?: boolean;
}

/** What is left for the stones, in the map's own pixels. */
export interface Room {
  /** The current stone keeps between these. */
  river: { top: number; bottom: number };
  /** The right bank keeps between these, with at most `slots` stones. */
  right: { top: number; bottom: number; slots: number };
  /**
   * The parent and the source stones beside it keep between these. A third source stands under the
   * search field, where no flag is.
   */
  left: { top: number; bottom: number };
}

export interface PlacesLayout {
  flags: (FlagBox | null)[];
  /** `null` with no flag up: the map lays itself out as it always did. */
  room: Room | null;
}

export interface PlacesAsk {
  width: number;
  height: number;
  /** Which slots hold a pin that is drawn. */
  filled: readonly boolean[];
  /** How many right-bank slots the landscape has. */
  rightSlots: number;
  /** Source stones are on the map (incoming links are shown). */
  sources: boolean;
  /**
   * What the open inspector covers at the foot: its own height as it stands (`useInspectorHeight`),
   * from 130 px on one line to 54 % of a low map, never a guess from the map's size.
   */
  bottomReserve: number;
}

/** Where the breadcrumb, the search field and Options end (`.journey-topline`). */
export const TOPLINE_BOTTOM = 48;
/** The same row at a phone's foot: its inset, its height and a little air. */
export const PHONE_BAR = 52;
const PHONE_FLAG = 48;

/** The least air between a flag and a stone. */
const GAP = 8;
/** The same when the inspector leaves the map half its height. */
const TIGHT_GAP = 6;
/** The right bank's pager, hung 8 px under its last stone (`river-view.tsx`), and air under it. */
const PAGER = 44;

/** A flag's centre in percent of the map, and its box in percent of the map's size (DESIGN.md). */
const FULL = [
  { x: 13.4, y: 18.6, w: 21 },
  { x: 86.4, y: 17.2, w: 21 },
  { x: 14.3, y: 83, w: 21 },
  { x: 85.4, y: 84, w: 21 },
  { x: 49, y: 89, w: 21.7 },
] as const;
const FULL_H = 17;

/**
 * How far over an inspector `tall` pixels high a flag stands. Its shade reaches up past its edge
 * (`.journey-water-inspector::before`), in shares of its height, so the further the lower it is: from
 * here the words keep their contrast (`journey-contrast.test.ts`).
 */
export const overInspector = (tall: number) => Math.max(20, 49 - tall * 0.14);

/** Under this the map has no room for two lines beside a cloth: a compact flag says its reading. */
const LOW_MAP = 420;
/** Under this every flag goes to the map's very edge, for the stones between them. */
const CRAMPED_MAP = 600;
/** What a child stone is drawn in, at least for its words and in percent of the map for its rock. */
const CHILD_MIN = 46;
const CHILD_MIN_SHARE = 11.5;

const between = (least: number, value: number, most: number) =>
  Math.max(least, Math.min(value, most));

/**
 * A full flag: DESIGN.md's box, never taller than its cloth and rock would fill in a tall narrow
 * map, nor wider than its words need in a low wide one.
 */
function fullBox(slot: number, width: number, height: number): FlagBox {
  const { x, y, w } = FULL[slot];
  const share = (width * w) / 100;
  const h = Math.min((height * FULL_H) / 100, share * 0.56);
  const box = Math.min(share, h * 2.5);
  return {
    form: "full",
    left: (width * x) / 100 - box / 2,
    top: between(TOPLINE_BOTTOM + GAP, (height * y) / 100 - h / 2, height - h - 4),
    width: box,
    height: h,
  };
}

/** A compact flag in its corner, `below` pixels over the foot at least; the near bank's stays in the
 * middle. */
function compactBox(slot: number, width: number, foot: number, below: number): FlagBox {
  const wide = width > 1020;
  const cramped = foot < CRAMPED_MAP;
  // As wide as the current stone's own column leaves it (`journeyBounds`: 25.3 % of a tight map).
  const w = Math.min(204, wide ? width * 0.21 : width * 0.253 - 10 - GAP);
  const h = foot < LOW_MAP ? 40 : 52;
  const edge = wide ? width * 0.029 : 10;
  const { y } = FULL[slot];
  const left = slot === 4 ? width * 0.49 - w / 2 : slot % 2 === 0 ? edge : width - edge - w;
  // The pole's top stays where the full flag's was, unless what is below needs the height.
  const top =
    slot < 2
      ? cramped
        ? TOPLINE_BOTTOM + TIGHT_GAP
        : Math.max(TOPLINE_BOTTOM + TIGHT_GAP, (foot * (y - FULL_H / 2)) / 100)
      : cramped
        ? foot - h - below
        : Math.min(foot - h - below, (foot * (y + FULL_H / 2)) / 100 - h);
  const shaded = below > 4 && slot > 1;
  return { form: "compact", left, top, width: w, height: h, ...(shaded && { shaded }) };
}

/** The five flags' boxes and what they leave for the stones; an empty slot reserves nothing. */
export function placesLayout(ask: PlacesAsk): PlacesLayout {
  const { width, height, rightSlots } = ask;
  const slots = Array.from({ length: PIN_SLOTS }, (_, slot) => ask.filled[slot] === true);
  if (!slots.includes(true) || width <= 0 || height <= 0) {
    return { flags: slots.map(() => null), room: null };
  }

  if (width <= 630) {
    const gap = Math.min(14, (width - PIN_SLOTS * PHONE_FLAG - 16) / (PIN_SLOTS - 1));
    const row = PIN_SLOTS * PHONE_FLAG + (PIN_SLOTS - 1) * gap;
    const top = height - PHONE_BAR - PHONE_FLAG;
    const bottom = top - GAP;
    return {
      flags: slots.map((filled, slot) =>
        filled
          ? {
              form: "phone",
              left: (width - row) / 2 + slot * (PHONE_FLAG + gap),
              top,
              width: PHONE_FLAG,
              height: PHONE_FLAG,
            }
          : null,
      ),
      // The bank and the parent stand at the head there: only the current stone gives way.
      room: {
        river: { top: TOPLINE_BOTTOM, bottom },
        right: { top: TOPLINE_BOTTOM, bottom, slots: rightSlots },
        left: { top: TOPLINE_BOTTOM, bottom },
      },
    };
  }

  const foot = Math.max(200, height - ask.bottomReserve);
  const below = ask.bottomReserve > 0 ? overInspector(ask.bottomReserve) : 4;
  const full = width > 1020 && !ask.sources && ask.bottomReserve <= 0;
  const gap = full ? GAP : TIGHT_GAP;
  const flags = slots.map((filled, slot) =>
    !filled ? null : full ? fullBox(slot, width, height) : compactBox(slot, width, foot, below),
  );
  const under = (slot: number) => {
    const box = flags[slot];
    return box === null ? TOPLINE_BOTTOM + gap : box.top + box.height + gap;
  };
  const over = (slot: number, otherwise: number) => {
    const box = flags[slot];
    return box === null ? otherwise : box.top - gap;
  };

  const right = { top: under(1), bottom: over(3, foot) - PAGER };
  const child = Math.max(CHILD_MIN, (foot * CHILD_MIN_SHARE) / 100) + gap;
  const fit = Math.floor((right.bottom - right.top + gap) / child);
  return {
    flags,
    room: {
      // Under the topline with room for the red pennant on it, and the sky and the hills over it
      // while there is height for them.
      river: {
        top: ask.bottomReserve > 0 ? TOPLINE_BOTTOM + 4 : Math.max(88, foot * 0.165),
        bottom: over(4, foot - 4),
      },
      right: { ...right, slots: between(1, fit, rightSlots) },
      left: { top: under(0), bottom: over(2, foot - 4) },
    },
  };
}
