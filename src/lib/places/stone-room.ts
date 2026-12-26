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
 * The free water right of a room's rock where the folded Ask bar and unfolded conversation stand
 * beside the room (capped at 418 px), or `null` when less than `OF_A_CONVERSATION.bank` (210 px)
 * remains between channels.
 */
export function roomAskWater(
  width: number,
  room: StoneRoom,
): { left: number; width: number } | null {
  const left = room.left + room.width + room.channel;
  const available = Math.min(418, width - left - room.channel);
  return available < OF_A_CONVERSATION.bank ? null : { left, width: available };
}
