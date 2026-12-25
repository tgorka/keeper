/**
 * What a viewer and the frame around it say to each other when a file is opened on the River's map.
 *
 * The frame (`src/components/graph-journey/open-file/`) gives a file one of two **rooms**: the `stone`, the
 * face of the big stone with the map alive around it, or `full`, the whole view. It draws the bar: the way
 * back, the title, the state, the people, the controls. The viewer draws the file and nothing else. It is
 * any viewer of the registry, and gets the frame as {@link ViewerProps.fileFrame}. Without one, in Files, in
 * a panel or for an older version, it draws what it always drew.
 *
 * What the frame promises:
 *
 * - **One viewer.** Between the rooms the box around the viewer changes and the viewer stays: the same
 *   element, never a second one, and it is not mounted again. Its scroll, cursor and undo are its own.
 * - **Its size is its element's.** The frame never scrolls or scales it, turns it, or puts a filter,
 *   opacity or blending over it, and no box of it is animated: what a `ResizeObserver` first says in a
 *   room is final, and `getBoundingClientRect` is where a pen is.
 * - **Pointers and keys are the viewer's** while the focus or the pointer is in it. The map's own keys,
 *   wheel, drag, paste and context menu are silent then. The frame prevents and captures no pointer.
 * - **Escape is the viewer's first.** One it used it marks with `preventDefault`; any other leads out of the
 *   full room to the stone the file came from, and off the stone to the list, through `canLeave`.
 * - **It is asked before it goes**, at every way out: the list, another file, a link, a flag, Back, and the
 *   window's own close where the page may hold that. Not when keeper shows another of its views: the viewer
 *   is unmounted then, as ever, and keeps what it has.
 *
 * Types alone: a viewer that knows the frame loads nothing for it.
 */
import type { ReactNode } from "react";
import type { LampState } from "@/components/ui/lamp";

/** Where an opened file stands. */
export type FileRoom = "stone" | "full";

/** An edge of the sheet on which a viewer's own tools may lie. */
export type FileEdge = "left" | "right" | "top" | "bottom";

/** How the frame holds the viewer now. A new object whenever any of it changes, and only then. */
export interface FileStand {
  readonly room: FileRoom;
  /** The rooms there are for it here: a map can be too small for the stone. */
  readonly rooms: readonly FileRoom[];
  /**
   * Where the tools the viewer asked for go ({@link FileSaid.tools}): draw them into it with
   * `createPortal`, so they keep the viewer's contexts, refs and key handlers. Upright it is on the rock
   * beside the sheet, 52 px wide and as high as the face, and scrolls when that is low. `null` while
   * none were asked for, in the full room, and where the rock has no room: then they are drawn inside.
   */
  readonly tools: HTMLElement | null;
}

/** What the frame is to its viewer. The same object for as long as the file is open. */
export interface FileFrame {
  /** For `useSyncExternalStore(frame.subscribe, frame.stand)`. */
  stand(): FileStand;
  subscribe(changed: () => void): () => void;
  /** Ask for another room. Nothing happens when it is not among {@link FileStand.rooms}. */
  requestRoom(room: FileRoom): void;
  /**
   * What the viewer says of itself, all of it each time; `null` takes it back. Say it in an effect, when
   * something of it changed: the bar draws again, the viewer does not.
   */
  say(said: FileSaid | null): void;
}

/** Everything a viewer may say. What it leaves out, the frame says of the file by itself or not at all. */
export interface FileSaid {
  /**
   * Whether the file may be left now. The frame waits for the answer, however long: the viewer may first
   * keep what it holds, for 3 seconds at most without a word, and may then ask the person itself. While it is
   * asked, the way out pressed last is the one that is taken. `false`, or a rejection, and it stays.
   * Without it the file may always be left.
   */
  canLeave?(): Promise<boolean>;
  readonly state?: FileState | null;
  /** Who else is in the file, nearest first. The bar shows as many as fit, and how many more there are. */
  readonly people?: readonly FilePerson[];
  /** A press on the people in the bar, with the button for what opens from it. */
  onPeople?(button: HTMLElement): void;
  readonly title?: FileTitle;
  /**
   * What else can be done, in the order it matters: the bar shows from the first on what fits beside the
   * title, and has the rest under More with those that ask to be there.
   */
  readonly controls?: readonly FileControl[];
  /** Tools of the viewer's own that want an edge of the sheet: the frame answers with a place for them. */
  readonly tools?: { readonly edge: FileEdge; readonly label: string } | null;
}

/** Whether what was written is kept, in the viewer's own few words, and the lamp's shape beside them. */
export interface FileState {
  readonly words: string;
  readonly lamp: LampState;
}

export interface FilePerson {
  readonly id: string;
  readonly name: string;
  /** Their colour, readable on the river's dark ground. */
  readonly ink: string;
  /** Their own sign; without one the bar draws a dot in their colour. */
  readonly sign?: ReactNode;
}

export interface FileTitle {
  readonly text: string;
  /** Rename it: the viewer or the file's host asks for the name, from the button when it likes. */
  rename?(button: HTMLElement): void;
}

export interface FileControl {
  readonly id: string;
  /** Its name, also where only its icon shows. */
  readonly label: string;
  readonly icon?: ReactNode;
  /** A word beside the icon in the bar, as the ruling of a page or its zoom. */
  readonly text?: string;
  /** The one thing to do now, as Save: it stands out. */
  readonly strong?: boolean;
  readonly disabled?: boolean;
  /** It stays pressed: a list that is open, say. */
  readonly pressed?: boolean;
  /** It opens something from its button. */
  readonly opens?: "menu" | "dialog";
  /** For `aria-keyshortcuts`. */
  readonly keys?: string;
  /** `"more"`: under More also where the bar has room. */
  readonly at?: "bar" | "more";
  /** `button` is what was pressed: in the bar the control itself, else More. */
  run(button: HTMLElement): void;
}
