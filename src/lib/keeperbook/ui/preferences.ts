/**
 * How a person likes to write, one truth per account on this device: the open page, the map's panel and keeper's other windows
 * all ask here. Whoever changes something writes that alone, over what is kept by then, so nobody brings an old value back.
 */
import { useSyncExternalStore } from "react";
import {
  isPenOnly,
  keepChoices,
  keptChoices,
  NO_ACCOUNT,
  onPenOnly,
  readPenOnlyAnew,
} from "@/lib/pen-only";
import type { PenPreset, ToolState } from "../tools";
import { INKS, type InkName } from "../types";

/** Widths a pen can have, in page units. */
export const PEN_WIDTHS = [1.2, 1.8, 2.4, 3.2, 5, 8] as const;
export const MARKER_PRESET: PenPreset = { ink: "mark", width: 32 };

/** What this device remembers of how a person likes to write. Nothing of it is in the page. */
export interface PagePreferences {
  readonly pens: readonly [PenPreset, PenPreset, PenPreset];
  /** The pen used last, 0 to 2. */
  readonly pen: number;
  readonly eraser: ToolState["eraser"]["mode"];
  readonly shapeHold: boolean;
  readonly leftHanded: boolean;
  readonly hideWhileWriting: boolean;
  /** Fingers do nothing on the paper: `pen-only.ts` keeps it, for the map as well. */
  readonly penOnly: boolean;
  /** Off with "Disable automatic scrolling". */
  readonly follow: boolean;
}
/** What may be changed here: "Pen only" has its own hand (`setPenOnly`). */
export type PreferenceChange = Partial<Omit<PagePreferences, "penOnly">>;

export const DEFAULT_PREFERENCES: PagePreferences = {
  pens: [
    { ink: "ink", width: 2.4 },
    { ink: "blue", width: 3.2 },
    { ink: "red", width: 2.4 },
  ],
  pen: 0,
  eraser: "stroke",
  shapeHold: true,
  leftHanded: false,
  hideWhileWriting: true,
  penOnly: false,
  follow: true,
};

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null;

function penFrom(value: unknown, fallback: PenPreset): PenPreset {
  if (!isRecord(value)) return fallback;
  const ink = INKS.find((name) => name === value.ink) as InkName | undefined;
  const width = PEN_WIDTHS.find((one) => one === value.width);
  return ink === undefined || width === undefined ? fallback : { ink, width };
}

/** Whatever lies in the storage, the answer is a full set: an unknown value falls back alone. */
function preferencesFrom(value: Record<string, unknown>, penOnly: boolean): PagePreferences {
  const base = DEFAULT_PREFERENCES;
  const pens: readonly unknown[] = Array.isArray(value.pens) ? value.pens : [];
  const flag = (name: "shapeHold" | "leftHanded" | "hideWhileWriting" | "follow") =>
    typeof value[name] === "boolean" ? (value[name] as boolean) : base[name];
  return {
    pens: [
      penFrom(pens[0], base.pens[0]),
      penFrom(pens[1], base.pens[1]),
      penFrom(pens[2], base.pens[2]),
    ],
    pen: value.pen === 1 || value.pen === 2 ? value.pen : 0,
    eraser: value.eraser === "part" || value.eraser === "mark" ? value.eraser : "stroke",
    shapeHold: flag("shapeHold"),
    leftHanded: flag("leftHanded"),
    hideWhileWriting: flag("hideWhileWriting"),
    penOnly,
    follow: flag("follow"),
  };
}

const known = new Map<string, PagePreferences>();
const listeners = new Set<() => void>();
const tell = () => {
  for (const listener of [...listeners]) listener();
};

/** Takes over what is kept for `account`; whether that is anything new. Where nothing can be kept, what was chosen here holds. */
function take(account: string): boolean {
  const was = known.get(account);
  const now = preferencesFrom({ ...was, ...keptChoices(account) }, isPenOnly(account));
  if (was !== undefined && JSON.stringify(was) === JSON.stringify(now)) return false;
  known.set(account, now);
  return true;
}

/** Looks again at what is kept: another window of keeper may have changed it. */
function readAnew(): void {
  readPenOnlyAnew();
  let changed = false;
  for (const account of [...known.keys()]) changed = take(account) || changed;
  if (changed) tell();
}

/** As they were last heard of: the same object until one of them changes. */
export function preferencesOf(account: string = NO_ACCOUNT): PagePreferences {
  const now = known.get(account);
  if (now === undefined || now.penOnly !== isPenOnly(account)) take(account);
  return known.get(account) ?? DEFAULT_PREFERENCES;
}

/** As they are kept by now. */
export function readPreferences(account: string = NO_ACCOUNT): PagePreferences {
  readAnew();
  return preferencesOf(account);
}

/** Changes and remembers `change`, and nothing beside it. */
export function changePreferences(
  change: PreferenceChange,
  account: string = NO_ACCOUNT,
): PagePreferences {
  const now = { ...readPreferences(account), ...change };
  known.set(account, now);
  keepChoices(account, change);
  tell();
  return now;
}

/** Changes the pen of one slot; the other two stay as they are kept by now. */
export function changePen(
  slot: number,
  change: Partial<PenPreset>,
  account: string = NO_ACCOUNT,
): PagePreferences {
  const [one, two, three] = readPreferences(account).pens.map((pen, i) =>
    i === slot ? { ...pen, ...change } : pen,
  );
  return changePreferences({ pens: [one, two, three] }, account);
}

/** Hears every change of any of them; one of another window once this one has the focus again. */
export function onPreferences(listener: () => void): () => void {
  if (listeners.size === 0) window.addEventListener("focus", readAnew);
  listeners.add(listener);
  const stop = onPenOnly(listener);
  return () => {
    stop();
    listeners.delete(listener);
    if (listeners.size === 0) window.removeEventListener("focus", readAnew);
  };
}

export const usePreferences = (account: string = NO_ACCOUNT): PagePreferences =>
  useSyncExternalStore(onPreferences, () => preferencesOf(account));

/** Reads everything anew, as another start of keeper does. */
export function forgetPreferencesForTest(): void {
  known.clear();
}
