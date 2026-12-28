/**
 * What a room and the view in it say to each other: types, one context and one hook. It loads nothing else, so a view may ask for
 * its room wherever it stands. Without a room the hook answers with the window's size and with functions that do nothing.
 *
 * A room is the box a view stands in over the River's map (D-123): on the enlarged stone, or in full screen. The view is mounted
 * once, and only the box around it changes.
 */
import { createContext, useContext, useSyncExternalStore } from "react";

export interface Rect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** On the enlarged stone, with the river around it, or over all of the map. */
export type RoomSize = "stone" | "full";

/** A file of a drive, by its graph node and/or its drive entry id. */
export interface EntryRef {
  domain: string;
  node?: string;
  entryId?: string;
}

/** A note of a vault, by its ids. */
export interface NoteRef {
  vaultId: string;
  noteId: string;
}

/** Why a view is left. For `lock` nobody may be there: keep what can be kept and ask nothing. */
export type LeaveWhy = "leave" | "lock";

export interface RoomAct {
  id: string;
  label: string;
  icon: string;
  run(): void;
}

/** What a view would have in the room's bar: data, no components. */
export interface RoomBar {
  search?: {
    placeholder: string;
    value: string;
    onChange(value: string): void;
    /** Another number each time the field is to have the focus. */
    focus: number;
  };
  acts: readonly RoomAct[];
}

export interface Room {
  /** The box as measured, in CSS px. */
  readonly width: number;
  readonly height: number;
  readonly size: RoomSize;
  /** `true` while the room stands on the stone and makes way for something unfolded on the map. */
  readonly hidden?: boolean;
  /** Several stones in the one box, by name; `null` where the view has one face. */
  readonly faces: Readonly<Record<string, Rect>> | null;
  /**
   * One step back inside the view: Escape and Back ask it before they leave. `false`: there is none. Of several the one that came
   * last is asked first. Answers what takes it away again, as {@link Room.beforeLeave} and {@link Room.hold} do.
   */
  within(step: () => boolean): () => void;
  /** Asked before the view goes, by whatever way. `false` keeps it. */
  beforeLeave(guard: (why: LeaveWhy) => Promise<boolean>): () => void;
  /** How wide the view has to be now: a wider stone answers it, or full screen. */
  need(px: number): void;
  /** The size stands still while anyone holds it. */
  hold(): () => void;
  /** Not drawn yet: until it is, a view keeps its own controls. */
  bar(said: RoomBar | null): void;
  /** Where the view stands inside, as ids alone: kept in memory for Back and for the lock (`place-of-window.ts`). */
  place(ids: unknown): void;
  /** `true`: the file is open under the room, and the room leads there. It is not to be opened a second time. */
  leadToOpen(file: EntryRef | NoteRef): boolean;
}

/** `null` where no room is around. */
export const RoomContext = createContext<Room | null>(null);

const nothing = () => {};

const windowRoom = (width: number, height: number): Room => ({
  width,
  height,
  size: "full",
  hidden: false,
  faces: null,
  within: () => nothing,
  beforeLeave: () => nothing,
  need: nothing,
  hold: () => nothing,
  bar: nothing,
  place: nothing,
  leadToOpen: () => false,
});

let ofWindow = windowRoom(0, 0);

/** The same one for as long as the window has its size. */
function noRoom(): Room {
  const { innerWidth, innerHeight } = window;
  if (ofWindow.width !== innerWidth || ofWindow.height !== innerHeight) {
    ofWindow = windowRoom(innerWidth, innerHeight);
  }
  return ofWindow;
}

function followWindow(changed: () => void): () => void {
  window.addEventListener("resize", changed);
  return () => window.removeEventListener("resize", changed);
}

/** The room this view stands in. */
export function useRoom(): Room {
  const here = useContext(RoomContext);
  const without = useSyncExternalStore(followWindow, noRoom);
  return here ?? without;
}
