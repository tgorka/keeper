/**
 * What the River's map and the room over it say to each other through the shell (D-123). Types, and what the shell's own parts ask:
 * neither the map nor the room imports the other.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { Rect } from "./room";

/** The room's side of it, the same one for as long as the map stands. */
export interface RoomDoor {
  /** Out of the room once its view may be left, and then `go`; `stays` when it did not go. */
  leave(go: () => void, stays?: () => void): void;
  /** What Escape does on the map while a room stands: a step inside the view, else out of it. */
  back(): void;
  /** The focus goes into the view, where it was last. */
  focus(): void;
  /** Whether a key or a paste is the room's: it has the focus, or the pointer. */
  owns(event: Event): boolean;
  /** Where the face for it is, from the map's own corner; `null` while the map has no stone for it. */
  place(face: Rect | null): void;
  /** Something of the map's unfolds over its stones: the room makes way until it is folded. */
  makeWay(unfolded: boolean): void;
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
  /** It has full screen: nothing of the map is seen or heard. */
  readonly covered: boolean;
  readonly door: RoomDoor;
}

/** A view stands on the map's stone, with the river around it: the shell beside it looks as it does beside the map. */
export const roomOnStoneStore = createStore<{ onStone: boolean }>()(() => ({ onStone: false }));

export const useRoomOnStone = (): boolean => useStore(roomOnStoneStore, (s) => s.onStone);
