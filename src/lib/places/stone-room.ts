/**
 * The room a conversation needs on the river's large stone, from the size of the map alone: the stone
 * itself (`wide` in `graph-journey/places/place-stone.tsx`) and whoever asks before there is one, whether
 * a conversation can be offered there, count with the same numbers.
 */

/** T3 Code's client becomes a page for a phone below this width; lower than this nobody can write in it. */
export const LEAST_VIEW = { width: 640, height: 420 } as const;
/** keeper's bar over the client on the stone. */
export const STONE_BAR_PX = 46;
/** What a drawn face takes of the rock, 13 % and 10 % at its sides, 12 % and 10 % over and under it (`places.css`). */
export const DRAWN_FACE = { left: 0.13, top: 0.12, width: 0.77, height: 0.78 } as const;
/** What each face takes of its rock in a multi-stone room: 8 % at each side, 12 % over and 10 % under it (`room-stone.css`). */
export const MULTI_STONE_FACE = { left: 0.08, top: 0.12, width: 0.84, height: 0.78 } as const;
/** Right rim of a multi-stone rock outside its face. */
const MULTI_STONE_RIGHT = 1 - MULTI_STONE_FACE.left - MULTI_STONE_FACE.width;
/** Minimum width of the unfolded Ask conversation (`talk-bounds.ts`), plus clearance from the rightmost face. */
const TALK_MIN_WIDTH = 300;
const TALK_CLEAR_RESERVE = 7;

/** One named stone face in a multi-stone tier, in CSS px of usable face width. */
export interface StoneFaceSpec {
  readonly id: string;
  readonly min: number;
  readonly prefer: number;
}

/** Ordered tiers (widest first) for a view that can stand on several rocks inside one room. */
export interface MultiStoneSpec {
  readonly tiers: readonly (readonly StoneFaceSpec[])[];
  /** Minimum usable pane height under the room bar, in CSS px. */
  readonly height: number;
  /** Minimum map height for any multi-stone arrangement, in CSS px. */
  readonly map: number;
}

/** One positioned rock in a multi-stone arrangement, horizontally in map CSS px. */
export interface MultiStoneSlot {
  readonly id: string;
  readonly left: number;
  readonly width: number;
}

/** Horizontal placement of a multi-stone room on the map. */
export interface MultiStoneRoom {
  readonly rocks: readonly MultiStoneSlot[];
  /** Outer water channel on the right edge (and beside Ask). */
  readonly channel: number;
  /** Water channel between neighbouring rocks. */
  readonly gap: number;
}

/** What has to have room, or there is no such stone. */
export interface StoneNeeds {
  /** What stands on the face, under the bar. */
  readonly width: number;
  /** Preferred face width where the map has room for it; falls back to `width` minimum. */
  readonly prefer?: number;
  readonly height: number;
  /** A map lower than this has none. */
  readonly map: number;
  /** The bank's rock; 0 folds the bank away. */
  readonly bank: number;
}

/** A neighbour on the bank is written on a rock of 210 px at least; on a map lower than 780 the client has less than it needs. */
export const OF_A_CONVERSATION: StoneNeeds = { ...LEAST_VIEW, map: 780, bank: 210 };

/** A view of keeper's own has no neighbours; lower than 700 px there is no writing stone at all. One column scrolls from 320 px; two columns need 420. */
export const ofAView = (width: number, height = 320, prefer?: number): StoneNeeds =>
  prefer === undefined
    ? { width, height, map: 700, bank: 0 }
    : { width, prefer, height, map: 700, bank: 0 };

const clamp = (n: number, min: number, max: number) => Math.max(min, Math.min(n, max));

export interface StoneRoom {
  left: number;
  width: number;
  /** The water on either side of the bank. */
  channel: number;
  /** The bank's width. */
  bank: number;
}

/**
 * Where the rock of a conversation stands on a map of this size, or of a view that needs something else; `null` where there is no
 * room for one.
 * `clear`: what stands left of the rock ends here, and the face begins no sooner, as far as the bank can
 * give the room up.
 */
export function stoneRoom(
  { width, height }: { width: number; height: number },
  clear = 0,
  needs: StoneNeeds = OF_A_CONVERSATION,
): StoneRoom | null {
  const sizeFor = (target: number): StoneRoom | null => {
    const asked = Math.ceil(target / DRAWN_FACE.width);
    const rock = clamp(Math.max(width * 0.65, asked), 842, 1247);
    const channel = clamp(width * 0.013, 12, 24);
    // With the bank its second channel goes: the water right of the rock is one.
    const beside = needs.bank === 0 ? channel : 2 * channel + needs.bank;
    const most = width - rock - beside;
    const left = Math.max(width * 0.125, Math.min(clear - rock * DRAWN_FACE.left, most));
    const bank = needs.bank === 0 ? 0 : Math.min(418, width - left - rock - 2 * channel);
    return height < needs.map || asked > rock || left > most || bank < needs.bank
      ? null
      : { left, width: rock, channel, bank };
  };
  if (needs.prefer !== undefined && needs.prefer > needs.width) {
    return sizeFor(needs.prefer) ?? sizeFor(needs.width);
  }
  return sizeFor(needs.width);
}

/**
 * The free water right of a room's rock (or rightmost rock of a multi-stone room) where the folded
 * Ask bar and unfolded conversation stand beside the room (capped at 418 px), or `null` when less
 * than `OF_A_CONVERSATION.bank` (210 px) remains between channels.
 */
export function roomAskWater(
  width: number,
  room: Pick<StoneRoom, "left" | "width" | "channel"> & { bank?: number },
): { left: number; width: number } | null {
  const left = room.left + room.width + room.channel;
  const available = Math.min(418, width - left - room.channel);
  return available < OF_A_CONVERSATION.bank ? null : { left, width: available };
}

/**
 * Horizontal placement of a multi-stone room: tries each tier widest first, scaling faces smoothly
 * from `min` toward `prefer` while keeping the leftmost face at or right of `clear`, all rocks
 * separated by a living-water channel, and Ask water right of the rightmost rock whenever the tier
 * fits with Ask beside. Returns `null` when no tier fits (caller falls back to a single stone).
 */
export function multiStoneRoom(
  { width, height }: { width: number; height: number },
  clear: number,
  spec: MultiStoneSpec,
): MultiStoneRoom | null {
  if (!(width > 0 && height >= spec.map && Number.isFinite(clear))) return null;
  const channel = clamp(width * 0.013, 12, 24);
  const gap = clamp(width * 0.011, 10, 16);
  const rightPlain = width - channel;
  const rightAskWater = width - 2 * channel - OF_A_CONVERSATION.bank;

  for (const tier of spec.tiers) {
    if (tier.length < 2) continue;
    const n = tier.length;
    const minRocks = tier.map((face) => face.min / MULTI_STONE_FACE.width);
    const deltaRocks = tier.map(
      (face) => Math.max(0, face.prefer - face.min) / MULTI_STONE_FACE.width,
    );
    const sumMin = minRocks.reduce((sum, rock) => sum + rock, 0);
    const sumDelta = deltaRocks.reduce((sum, delta) => sum + delta, 0);
    const gaps = (n - 1) * gap;

    const line1 = (t: number) =>
      clear +
      (sumMin + t * sumDelta) -
      (minRocks[0] + t * deltaRocks[0]) * MULTI_STONE_FACE.left +
      gaps;
    const line2 = (t: number) => width * 0.125 + (sumMin + t * sumDelta) + gaps;
    const rightEnd = (t: number) => Math.max(line1(t), line2(t));
    const talkBase =
      width - channel - TALK_MIN_WIDTH - TALK_CLEAR_RESERVE + minRocks[n - 1] * MULTI_STONE_RIGHT;

    if (rightEnd(0) > rightPlain) continue;

    // Reserve Ask water whenever the minimum tier leaves both 210 px of free water and clear room
    // for the unfolded 300 px conversation panel to clear the rightmost stone face.
    const askFits = rightEnd(0) <= rightAskWater && rightEnd(0) <= talkBase;

    let t = 1;
    if (sumDelta > 0) {
      const solve = (base: number, slope: number, limit: number) =>
        slope <= 0 ? 1 : (limit - base) / slope;
      const limit = askFits ? rightAskWater : rightPlain;
      const slope1 = sumDelta - deltaRocks[0] * MULTI_STONE_FACE.left;
      const slope2 = sumDelta;
      t = Math.min(t, solve(line1(0), slope1, limit), solve(line2(0), slope2, limit));
      if (askFits) {
        const talkSlope = deltaRocks[n - 1] * MULTI_STONE_RIGHT;
        t = Math.min(
          t,
          solve(line1(0) - talkBase, slope1 - talkSlope, 0),
          solve(line2(0) - talkBase, slope2 - talkSlope, 0),
        );
      }
      t = clamp(t, 0, 1);
    }

    const r0 = minRocks[0] + t * deltaRocks[0];
    let left = Math.max(width * 0.125, clear - r0 * MULTI_STONE_FACE.left);
    const rocks: MultiStoneSlot[] = [];
    for (let i = 0; i < n; i += 1) {
      const rockWidth = minRocks[i] + t * deltaRocks[i];
      rocks.push({ id: tier[i].id, left, width: rockWidth });
      left += rockWidth + gap;
    }
    return { rocks, channel, gap };
  }
  return null;
}
