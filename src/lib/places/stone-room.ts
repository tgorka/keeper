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
export const DRAWN_FACE = { left: 0.13, width: 0.77, height: 0.78 } as const;

/** A neighbour on the bank is written on a rock of this width at least. */
const LEAST_BANK_PX = 210;
/** Lower than this the rock leaves the client less than {@link LEAST_VIEW}. */
const LEAST_HEIGHT_PX = 780;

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
 * Where the rock of a conversation stands on a map of this size; `null` where there is no room for one.
 * `clear`: what stands left of the rock ends here, and the face begins no sooner, as far as the bank can
 * give the room up.
 */
export function stoneRoom(
  { width, height }: { width: number; height: number },
  clear = 0,
): StoneRoom | null {
  const rock = clamp(width * 0.65, 842, 1247);
  const channel = clamp(width * 0.013, 12, 24);
  const most = width - rock - 2 * channel - LEAST_BANK_PX;
  const left = Math.max(width * 0.125, Math.min(clear - rock * DRAWN_FACE.left, most));
  const bank = Math.min(418, width - left - rock - 2 * channel);
  return height < LEAST_HEIGHT_PX || bank < LEAST_BANK_PX
    ? null
    : { left, width: rock, channel, bank };
}
