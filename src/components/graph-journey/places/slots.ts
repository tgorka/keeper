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
}

/** What is left for the stones, in the map's own pixels. */
export interface Room {
  /** The current stone keeps between these. */
  river: { top: number; bottom: number };
  /** The right bank keeps between these, with at most `slots` stones. */
  right: { top: number; bottom: number; slots: number };
  /** The parent and the source stones keep between these. */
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
  /** What the open inspector takes at the foot. */
  bottomReserve: number;
}

/** Story 1 fills this in. */
export function placesLayout(_ask: PlacesAsk): PlacesLayout {
  return { flags: Array.from({ length: PIN_SLOTS }, () => null), room: null };
}
