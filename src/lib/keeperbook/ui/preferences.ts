import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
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
  /** Fingers do nothing on the paper. */
  readonly penOnly: boolean;
  /** Off with "Disable automatic scrolling". */
  readonly follow: boolean;
}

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

/** Small choices of this device lie in keeper's cookies, as every fold and column width does. */
const YEAR = 60 * 60 * 24 * 365;
const cookieName = (account: string) =>
  `keeper_keeperbook_${account.replace(/[^A-Za-z0-9]/g, (sign) => `.${sign.charCodeAt(0).toString(16)}`)}`;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null;

function penFrom(value: unknown, fallback: PenPreset): PenPreset {
  if (!isRecord(value)) return fallback;
  const ink = INKS.find((name) => name === value.ink) as InkName | undefined;
  const width = PEN_WIDTHS.find((one) => one === value.width);
  return ink === undefined || width === undefined ? fallback : { ink, width };
}

/** Whatever lies in the storage, the answer is a full set: an unknown value falls back alone. */
export function parsePreferences(text: string | null): PagePreferences {
  let value: unknown = null;
  try {
    value = text === null ? null : JSON.parse(text);
  } catch {
    value = null;
  }
  const base = DEFAULT_PREFERENCES;
  if (!isRecord(value)) return base;
  const pens: readonly unknown[] = Array.isArray(value.pens) ? value.pens : [];
  const flag = (name: "shapeHold" | "leftHanded" | "hideWhileWriting" | "penOnly" | "follow") =>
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
    penOnly: flag("penOnly"),
    follow: flag("follow"),
  };
}

export function readPreferences(account: string): PagePreferences {
  const begin = `${cookieName(account)}=`;
  const pair = readCookies()
    .split(";")
    .find((one) => one.trim().startsWith(begin));
  if (pair === undefined) return DEFAULT_PREFERENCES;
  try {
    return parsePreferences(decodeURIComponent(pair.trim().slice(begin.length)));
  } catch {
    return DEFAULT_PREFERENCES;
  }
}

export function writePreferences(account: string, preferences: PagePreferences): void {
  const value = encodeURIComponent(JSON.stringify(preferences));
  writeCookie(`${cookieName(account)}=${value}; path=/; max-age=${YEAR}; samesite=lax`);
}
