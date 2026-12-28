/**
 * What the River's map and the room over it say to each other through the shell (D-123). Types, and what the shell's own parts ask:
 * neither the map nor the room imports the other.
 */
import { createContext, type ReactNode } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { MultiStoneSpec } from "@/lib/places/stone-room";
import type { Rect } from "./room";

/** What stands at the right of a bar that covers the map's: the line and `Places`. A view with a bar of its own puts it there; `null` without a map. */
export const BarEnd = createContext<ReactNode>(null);

/** The room's side of it, the same one for as long as the map stands. */
export interface RoomDoor {
  /** Out of the room once its view may be left, and then `go`, else the focus back on what opened it; `stays` when it did not go. */
  leave(go?: () => void, stays?: () => void): void;
  /** Into another room `view` once the current view may be left; `stays` when it did not go. */
  open?(view: string, stays?: () => void): void;
  /** One step back inside the current view (`room.within`); `false` when there is none. */
  within?(): boolean;
  /** What Escape does on the map while a room stands: a step inside the view, else out of it. */
  back(): void;
  /** The focus goes into the view, where it was last. */
  focus(): void;
  /** Whether a key or a paste is the room's: it has the focus, or the pointer. */
  owns(event: Event): boolean;
  /** Where the face (and any multi-stone faces in bounding-box-local coords) is; `null` while no stone fits. */
  place(face: Rect | null, faces?: Readonly<Record<string, Rect>> | null): void;
  /** Something of the map's unfolds over its stones: the room makes way until it is folded. */
  makeWay(unfolded: boolean): void;
}

/** The map's Back and Forward steps that a Room delegates to once `room.within` returns `false`. */
export interface RoomWalkHandlers {
  /** Returns `true` when history had a visit behind and handled it; `false` falls back to leaving the room. */
  back(): boolean;
  forward(): void;
  /** Unfolds the search, with the cursor in it. */
  search?(): void;
  /** Opens the list of all places. */
  list?(): void;
  /** Read the live numeric scroll tops of the map stone's lists without re-rendering on scroll. */
  readTops?(): { readonly entries: number; readonly matches: number };
}

/** What stands on the map beneath any room, as ids alone (for `place-of-window.ts`). */
export type MapStandSnapshot =
  | { readonly at: "map" }
  | { readonly at: "place"; readonly id: string; readonly onlyFresh?: boolean }
  | { readonly at: "answer"; readonly savedId: string | null };

/** Id-only map state reported by the River to the shell for D-118's in-memory `windowPlaceStore`. */
export interface MapPlaceSnapshot {
  readonly focus: string | null;
  readonly stand: MapStandSnapshot;
  readonly openFile: { readonly domain: string; readonly node: string } | null;
  readonly tops: { readonly entries: number; readonly matches: number };
  readonly bankOffset: number;
}

/**
 * What the shell gives the map for stepping into and out of rooms, even while none stands over it
 * (D-123). Stable for the life of the Ground mount.
 */
export interface RoomGround {
  /** Whether `view` can stand in a room here right now (in `ROOMS`, capability on, not hidden). */
  isHere(view: string): boolean;
  /**
   * Ask the current room's `beforeLeave` guard (if one stands) before committing a history step.
   * Calls `commit` once approved (inside `leaveKeepingDrafts` when leaving a room); calls `stays`
   * without touching anything if refused or displaced.
   */
  mayLeave(commit: () => void, stays?: () => void): void;
  /** Switch `primaryViewStore` directly to `view` (a `RoomView` or `RIVER_VIEW`) once approved. */
  show(view: string): void;
  /** Latest id-only inner place reported by `view`, if any. */
  placeOf(view: string): unknown;
  /** A dialog that was left standing on the covered map asks before anything there opens: leads out to it, and says whether there is one. */
  asks?(): boolean;
  /** Connect the map's Back/Forward walk handlers so keys and mouse buttons inside a Room use them. */
  connect(handlers: RoomWalkHandlers | null): void;
  /** Report the map's current id-only place for D-118's in-memory `windowPlaceStore`. */
  reportMapPlace?(snapshot: MapPlaceSnapshot): void;
}

/** What the map is told of a room: the same object for as long as nothing of it changed. */
export interface RoomOnRiver {
  readonly view: string;
  readonly title: string;
  /** How wide its face has to be, in CSS px. */
  readonly width: number;
  /** Preferred face width where the map has room for it, in CSS px; falls back to `width`. */
  readonly prefer?: number;
  /** How high its pane under the bar has to be, in CSS px; `undefined` uses the single-column floor (320). */
  readonly height?: number;
  /** Multi-stone tiers when the view can stand across several rocks; omitted while dynamic `need` widens it. */
  readonly stones?: MultiStoneSpec;
  /** It has full screen: nothing of the map is seen or heard. */
  readonly covered: boolean;
  /** It is no step of Back and Forward: the conversation, which is only larger here than on its stone (D-122). */
  readonly apart?: true;
  readonly door: RoomDoor;
}

/** A view stands on the map's stone, with the river around it: the shell beside it looks as it does beside the map. */
export const roomOnStoneStore = createStore<{ onStone: boolean }>()(() => ({ onStone: false }));

export const useRoomOnStone = (): boolean => useStore(roomOnStoneStore, (s) => s.onStone);
