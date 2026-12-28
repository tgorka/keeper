/**
 * The saves of this window that did not come to their end, by the surface they were asked at (D-125): one that
 * still goes on, and one of which nobody knows what became. The next `Save state` there asks about it first,
 * so nothing is saved twice, or said to be nowhere while it may still arrive.
 *
 * In this window's memory alone, for it holds the whole text; and shown only to the person who saved it.
 */
import { principalNow } from "@/lib/keeperbook/session/principal";
import type { OpenSave, SaveEnd } from "@/lib/stores/a2ui/saved-files";

/** `null`: it came to nothing, and nothing was sent. */
export type Saving = Promise<SaveEnd | null>;

interface OnItsWay {
  readonly by: string | null;
  readonly save: Saving;
  /** Set once it ended and is not known. */
  open: OpenSave | null;
}

const held = new Map<string, OnItsWay>();

/** Follows `save` until its end is known. One it replaces is let go when this one arrives. */
export function followSave(surfaceId: string, save: Saving): void {
  const before = held.get(surfaceId);
  const mine: OnItsWay = { by: principalNow(), save, open: null };
  held.set(surfaceId, mine);
  const ended = (end: SaveEnd | null) => {
    if (held.get(surfaceId) !== mine) return;
    if (end?.kind === "unknown") mine.open = end.open;
    else if (end === null && before?.open) held.set(surfaceId, before);
    else held.delete(surfaceId);
  };
  save.then(ended, () => ended(null));
}

/** What of `surfaceId` is on its way: the save that goes on, or the one that is not known. */
export function saveOnItsWay(
  surfaceId: string,
): { readonly open: OpenSave } | { readonly save: Saving } | null {
  const mine = held.get(surfaceId);
  if (mine === undefined || mine.by !== principalNow()) return null;
  return mine.open === null ? { save: mine.save } : { open: mine.open };
}

/** Test-only: forget every one. */
export function forgetSavesForTest(): void {
  held.clear();
}
