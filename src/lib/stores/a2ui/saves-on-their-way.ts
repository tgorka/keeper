/**
 * The saves of this window that did not come to their end, by the surface they were asked at (D-125): one that
 * still goes on, and one of which nobody knows what became. The next `Save state` there asks about it first,
 * so nothing is saved twice, or said to be nowhere while it may still arrive. And those that wait on this device
 * until their drive takes them, for no listing has them and nobody can be asked which there are.
 *
 * In this window's memory alone, for it holds the whole text; and shown only to the person who saved it.
 */
import { principalNow } from "@/lib/keeperbook/session/principal";
import type { OpenSave, SaveEnd } from "@/lib/stores/a2ui/saved-files";

/** A save that lies in this device's queue. */
export type Waiting = Extract<SaveEnd, { kind: "waiting" }>;

/** `null`: it came to nothing, and nothing was sent. */
export type Saving = Promise<SaveEnd | null>;

interface OnItsWay {
  readonly by: string | null;
  readonly save: Saving;
  /** Set once it ended and is not known. */
  open: OpenSave | null;
  /** The person kept a state on this device since: that was their last word on where it goes. */
  kept: boolean;
}

const held = new Map<string, OnItsWay>();
/** Which form currently owns telling the outcome of an in-flight save; a reopened form takes over cleanly. */
const teller = new WeakMap<Saving, symbol>();
let queued: readonly {
  readonly by: string | null;
  readonly surfaceId: string;
  readonly end: Waiting;
}[] = [];

/**
 * Claims telling the resolved outcome of `save` for the calling form. Opening `Save state` again (in this bar
 * or in another host) calls `watchSave(way.save)` and takes over, so the earlier form stays quiet and the save
 * is told once.
 */
export function watchSave(save: Saving): () => boolean {
  const mine = Symbol();
  teller.set(save, mine);
  return () => teller.get(save) === mine;
}

/** Follows `save` until its end is known. One it replaces is let go when this one arrives. */
export function followSave(surfaceId: string, save: Saving): void {
  const before = held.get(surfaceId);
  const mine: OnItsWay = { by: principalNow(), save, open: null, kept: false };
  held.set(surfaceId, mine);
  const ended = (end: SaveEnd | null) => {
    if (end?.kind === "waiting") queued = [...queued, { by: mine.by, surfaceId, end }];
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
): { readonly open: OpenSave; readonly kept: boolean } | { readonly save: Saving } | null {
  const mine = held.get(surfaceId);
  if (mine === undefined || mine.by !== principalNow()) return null;
  return mine.open === null ? { save: mine.save } : { open: mine.open, kept: mine.kept };
}

/** The person kept a state of `surfaceId` on this device: their word on a save of their own, and on nobody else's. */
export function keptInstead(surfaceId: string): void {
  const mine = held.get(surfaceId);
  if (mine?.by === principalNow()) mine.kept = true;
}

/** Nobody asks any more about the save of `surfaceId`: it is known, or the person let it be. */
export function letSaveBe(surfaceId: string): void {
  held.delete(surfaceId);
}

/** The saves of `surfaceId` that wait, the last first. Which of them arrived since, a listing tells. */
export const savesThatWait = (surfaceId: string): readonly Waiting[] =>
  queued
    .filter((one) => one.surfaceId === surfaceId && one.by === principalNow())
    .map(({ end }) => end)
    .reverse();

/** `arrived` stand in a listing now. What becomes of them there, another name included, is no wait any more. */
export function letGoOfArrived(arrived: readonly Waiting[]): void {
  if (arrived.length > 0) queued = queued.filter(({ end }) => !arrived.includes(end));
}

/** Test-only: forget every one. */
export function forgetSavesForTest(): void {
  held.clear();
  queued = [];
}
