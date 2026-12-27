/**
 * The place of one keeper window (AR/AD-4, D-118, D-123): one small pure value made strictly of
 * ids and numeric scroll positions — never titles, draft text, search query words, or secrets.
 *
 * Held strictly in memory (`windowPlaceStore`), never written to `localStorage` or `sessionStorage`,
 * and never logged. Cleared on lock (`clearWindowPlace`), and sanitized at serialization boundaries
 * (`sanitizeWindowPlace`) ready for D-118's encrypted Rust lock store once enabled.
 */
import { createStore } from "zustand/vanilla";
import { isRoomView, type RoomView } from "./rooms";

/** Primitive id / numeric / boolean / id-list value permitted inside `room.place(ids)`. */
export type RoomPlaceValue = string | number | boolean | null | readonly string[];

/** Id-only inner place reported by a view standing in a room. */
export type RoomPlaceIds = Readonly<Record<string, RoomPlaceValue>>;

/** What stands on the map beneath any room, as ids alone (never query text or titles). */
export type WindowMapStand =
  | { readonly at: "map" }
  | { readonly at: "place"; readonly id: string; readonly onlyFresh?: boolean }
  | { readonly at: "answer"; readonly savedId: string | null };

/** An open file on the map stone, by drive domain and node id alone. */
export interface WindowOpenFileRef {
  readonly domain: string;
  readonly node: string;
}

/** Numeric scroll positions of the current stone's lists. */
export interface WindowScrollTops {
  readonly entries: number;
  readonly matches: number;
}

/** Active room standing over the River, by view id and optional id-only inner place. */
export interface WindowRoomPlace {
  readonly view: RoomView;
  readonly place?: RoomPlaceIds;
}

/** The complete serializable place of one keeper window: ids and numeric scroll positions only. */
export interface WindowPlace {
  readonly version: 1;
  readonly focus: string | null;
  readonly stand: WindowMapStand;
  readonly openFile: WindowOpenFileRef | null;
  readonly tops: WindowScrollTops;
  readonly bankOffset: number;
  readonly room: WindowRoomPlace | null;
}

export type WindowMapPlaceInput = Pick<
  WindowPlace,
  "focus" | "stand" | "openFile" | "tops" | "bankOffset"
>;

export interface WindowPlaceState {
  readonly place: WindowPlace;
}

export const EMPTY_WINDOW_PLACE: WindowPlace = Object.freeze({
  version: 1,
  focus: null,
  stand: Object.freeze({ at: "map" as const }),
  openFile: null,
  tops: Object.freeze({ entries: 0, matches: 0 }),
  bankOffset: 0,
  room: null,
});

const MAX_ID_LENGTH = 256;
const MAX_ROOM_KEYS = 32;
const MAX_ARRAY_ITEMS = 64;
const VALID_KEY = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;
const SENSITIVE_KEY =
  /(title|draft|secret|token|password|passphrase|credential|apikey|api_key|private|cookie|auth|body|content|text|message|prompt|markdown|html|snippet|preview|summary|description|label|query|email)/i;
const EXACT_FORBIDDEN_KEYS = new Set(["key", "name", "subject", "note", "value"]);
const COMPOUND_NAME_KEY = /(?:^|_)name$|Name$/;
const SECRET_VALUE_PREFIX = /^(?:sk-|ghp_|github_pat_|syt_|ops_|bearer\s|-----begin\s)/i;

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function safeId(value: unknown): string | null {
  if (typeof value !== "string") return null;
  if (value.length === 0 || value.length > MAX_ID_LENGTH) return null;
  if (/[\r\n\0]/.test(value)) return null;
  if (SECRET_VALUE_PREFIX.test(value.trimStart())) return null;
  return value;
}

function nonNegativeNumber(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return 0;
  return value;
}

function isAllowedRoomKey(key: string): boolean {
  if (!VALID_KEY.test(key)) return false;
  if (key === "prototype" || key in Object.prototype) {
    return false;
  }
  if (EXACT_FORBIDDEN_KEYS.has(key.toLowerCase())) return false;
  if (COMPOUND_NAME_KEY.test(key)) return false;
  return !SENSITIVE_KEY.test(key);
}

/**
 * Validate and strip a view's `room.place(ids)` payload down to shallow id/numeric/boolean/string-list
 * entries, dropping titles, drafts, secrets, multiline text, and nested objects.
 */
export function sanitizeRoomPlace(raw: unknown): RoomPlaceIds | undefined {
  if (!isPlainRecord(raw)) return undefined;
  const out: Record<string, RoomPlaceValue> = {};
  let count = 0;
  for (const [key, value] of Object.entries(raw)) {
    if (count >= MAX_ROOM_KEYS) break;
    if (!isAllowedRoomKey(key)) continue;
    if (value === null || typeof value === "boolean") {
      out[key] = value;
      count += 1;
    } else if (typeof value === "number" && Number.isFinite(value)) {
      out[key] = value;
      count += 1;
    } else if (typeof value === "string") {
      const id = safeId(value);
      if (id !== null) {
        out[key] = id;
        count += 1;
      }
    } else if (Array.isArray(value)) {
      const ids: string[] = [];
      for (const item of value) {
        if (ids.length >= MAX_ARRAY_ITEMS) break;
        const id = safeId(item);
        if (id !== null) ids.push(id);
      }
      out[key] = ids;
      count += 1;
    }
  }
  return count === 0 ? undefined : out;
}

function sanitizeStand(raw: unknown): WindowMapStand {
  if (!isPlainRecord(raw)) return { at: "map" };
  if (raw.at === "place") {
    const id = safeId(raw.id);
    if (id === null) return { at: "map" };
    return raw.onlyFresh === true ? { at: "place", id, onlyFresh: true } : { at: "place", id };
  }
  if (raw.at === "answer") {
    return { at: "answer", savedId: safeId(raw.savedId) };
  }
  return { at: "map" };
}

function sanitizeOpenFile(raw: unknown): WindowOpenFileRef | null {
  if (!isPlainRecord(raw)) return null;
  const domain = safeId(raw.domain);
  const node = safeId(raw.node);
  if (domain === null || node === null) return null;
  return { domain, node };
}

function sanitizeTops(raw: unknown): WindowScrollTops {
  if (!isPlainRecord(raw)) return { entries: 0, matches: 0 };
  return {
    entries: nonNegativeNumber(raw.entries),
    matches: nonNegativeNumber(raw.matches),
  };
}

function sanitizeRoom(raw: unknown): WindowRoomPlace | null {
  if (!isPlainRecord(raw) || typeof raw.view !== "string" || !isRoomView(raw.view)) return null;
  const place = sanitizeRoomPlace(raw.place);
  return place === undefined ? { view: raw.view } : { view: raw.view, place };
}

/**
 * Pure validator across serialization boundaries: keeps only the allowlisted id and numeric scroll
 * fields of `WindowPlace`, stripping any titles, drafts, secrets, or unknown properties.
 * Returns `null` when `raw` is not a v1 `WindowPlace` object.
 */
export function sanitizeWindowPlace(raw: unknown): WindowPlace | null {
  if (!isPlainRecord(raw) || raw.version !== 1) return null;
  return {
    version: 1,
    focus: safeId(raw.focus),
    stand: sanitizeStand(raw.stand),
    openFile: sanitizeOpenFile(raw.openFile),
    tops: sanitizeTops(raw.tops),
    bankOffset: nonNegativeNumber(raw.bankOffset),
    room: sanitizeRoom(raw.room),
  };
}

/** Strictly in-memory store for this window's place. Never touches storage or logs. */
export const windowPlaceStore = createStore<WindowPlaceState>()(() => ({
  place: EMPTY_WINDOW_PLACE,
}));

/** Update the map portion of this window's in-memory place without disturbing any active room. */
export function setWindowMapPlace(input: WindowMapPlaceInput): void {
  const prev = windowPlaceStore.getState().place;
  const next: WindowPlace = {
    version: 1,
    focus: safeId(input.focus),
    stand: sanitizeStand(input.stand),
    openFile: sanitizeOpenFile(input.openFile),
    tops: sanitizeTops(input.tops),
    bankOffset: nonNegativeNumber(input.bankOffset),
    room: prev.room,
  };
  windowPlaceStore.setState({ place: next });
}

/** Set the active room (or `null` when standing on the River map) in memory. */
export function setWindowRoom(view: RoomView | null, ids?: unknown): void {
  const prev = windowPlaceStore.getState().place;
  const clean = view === null ? undefined : sanitizeRoomPlace(ids);
  const room: WindowRoomPlace | null =
    view === null ? null : clean === undefined ? { view } : { view, place: clean };
  windowPlaceStore.setState({ place: { ...prev, room } });
}

/** Update the active room's id-only inner place in memory (`room.place(ids)`). */
export function setWindowRoomPlace(view: RoomView, ids: unknown): void {
  const prev = windowPlaceStore.getState().place;
  const clean = sanitizeRoomPlace(ids);
  const room: WindowRoomPlace = clean === undefined ? { view } : { view, place: clean };
  windowPlaceStore.setState({ place: { ...prev, room } });
}

type WindowTopsReader = () => WindowScrollTops;
let topsReader: WindowTopsReader | null = null;

/** Register a live scroll-offset reader merged by `readWindowPlace()` so scrolling needs zero store writes. */
export function registerWindowTopsReader(reader: WindowTopsReader | null): void {
  topsReader = reader;
}

/** Read a freshly sanitized copy of this window's current in-memory place, including live scroll tops. */
export function readWindowPlace(): WindowPlace {
  const base = sanitizeWindowPlace(windowPlaceStore.getState().place) ?? EMPTY_WINDOW_PLACE;
  if (topsReader === null) return base;
  return { ...base, tops: sanitizeTops(topsReader()) };
}

/** Clear this window's in-memory place (called on lock and between tests). */
export function clearWindowPlace(): void {
  topsReader = null;
  windowPlaceStore.setState({ place: EMPTY_WINDOW_PLACE });
}

export interface WindowPlaceRestoreChecks {
  /** Whether the unlocked session belongs to the same person as when locked (defaults to `true`). */
  samePerson?: boolean;
  /** Whether a room view is currently available (in `ROOMS`, capability on, not hidden by home). */
  isRoomHere(view: RoomView): boolean;
  /** Whether a non-root map focus node still exists. */
  nodeExists(nodeId: string): boolean;
  /** Whether an open file ref `{ domain, node }` still exists (defaults to `nodeExists(ref.node)`). */
  fileExists?(file: WindowOpenFileRef): boolean;
  /** Whether a map feature place id still exists (defaults to `true`). */
  placeExists?(placeId: string): boolean;
  /** Whether a saved search id still exists (defaults to `true`). */
  savedSearchExists?(savedId: string): boolean;
}

export interface WindowPlaceRestorePlan {
  /** `true` when falling back to the map's start (root, no room, no open file, scroll 0). */
  readonly fallbackToStart: boolean;
  /** Primary view to restore (`"journey"` for the River map, or an available `RoomView`). */
  readonly view: RoomView | "journey";
  readonly focus: string | null;
  readonly stand: WindowMapStand;
  readonly openFile: WindowOpenFileRef | null;
  readonly tops: WindowScrollTops;
  readonly bankOffset: number;
  readonly roomPlace?: RoomPlaceIds;
}

const START_PLAN: WindowPlaceRestorePlan = Object.freeze({
  fallbackToStart: true,
  view: "journey",
  focus: null,
  stand: Object.freeze({ at: "map" as const }),
  openFile: null,
  tops: Object.freeze({ entries: 0, matches: 0 }),
  bankOffset: 0,
});

function restoreStand(stand: WindowMapStand, checks: WindowPlaceRestoreChecks): WindowMapStand {
  if (stand.at === "place") {
    return checks.placeExists?.(stand.id) === false ? { at: "map" } : stand;
  }
  if (stand.at === "answer") {
    if (stand.savedId === null || checks.savedSearchExists?.(stand.savedId) === false) {
      return { at: "map" };
    }
    return stand;
  }
  return stand;
}

/**
 * Pure restoration plan after unlock: verifies person identity, target room availability, and map
 * node existence, falling back cleanly to the map's start whenever the target is gone.
 */
export function planWindowPlaceRestore(
  raw: unknown,
  checks: WindowPlaceRestoreChecks,
): WindowPlaceRestorePlan {
  if (checks.samePerson === false) return START_PLAN;
  const place = sanitizeWindowPlace(raw);
  if (place === null) return START_PLAN;

  const focusOk = place.focus === null || checks.nodeExists(place.focus);
  const fileExists =
    checks.fileExists ?? ((file: WindowOpenFileRef) => checks.nodeExists(file.node));

  if (place.room !== null) {
    if (!checks.isRoomHere(place.room.view)) return START_PLAN;
    const openFile =
      focusOk && place.openFile !== null && fileExists(place.openFile) ? place.openFile : null;
    const stand: WindowMapStand = focusOk ? restoreStand(place.stand, checks) : { at: "map" };
    return {
      fallbackToStart: false,
      view: place.room.view,
      focus: focusOk ? place.focus : null,
      stand,
      openFile,
      tops: focusOk ? place.tops : { entries: 0, matches: 0 },
      bankOffset: focusOk ? place.bankOffset : 0,
      ...(place.room.place === undefined ? {} : { roomPlace: place.room.place }),
    };
  }

  if (!focusOk) return START_PLAN;
  const openFile = place.openFile !== null && fileExists(place.openFile) ? place.openFile : null;
  const stand = restoreStand(place.stand, checks);
  return {
    fallbackToStart: false,
    view: "journey",
    focus: place.focus,
    stand,
    openFile,
    tops: place.tops,
    bankOffset: place.bankOffset,
  };
}
