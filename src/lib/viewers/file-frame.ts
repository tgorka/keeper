/**
 * What a viewer and the frame around it say to each other when a file is opened on the River's map.
 *
 * The frame (`src/components/graph-journey/open-file/`) gives a file one of two **rooms**: the `stone`, the
 * face of the big stone with the map alive around it, or `full`, the whole view. It draws the bar: the way
 * back, the title, the state, the people, the controls. The viewer draws the file and nothing else. It is
 * any viewer of the registry, and gets the frame as {@link ViewerProps.fileFrame}. Without one, in Files, in
 * a panel or for an older version, it draws what it always drew. The bar is on the river's dark ground on
 * the stone and in keeper's own theme in the full room, where a viewer that says nothing has the head that
 * files always had there.
 *
 * What the frame promises:
 *
 * - **One viewer.** Between the rooms the box around the viewer changes and the viewer stays: the same
 *   element, never a second one, and it is not mounted again. Its scroll, cursor and undo are its own.
 * - **Its size is its element's.** The frame never scrolls or scales it, turns it, or puts a filter,
 *   opacity or blending over it, and no box of it is animated: what a `ResizeObserver` first says in a
 *   room is final, and `getBoundingClientRect` is where a pen is.
 * - **The room changes on an act**: the person's, or {@link FileFrame.requestRoom}. A window that became too
 *   small for the stone changes it too, but never while a pointer is down in the viewer or in its tools, or
 *   while the viewer says it is {@link FileSaid.busy}: the box is not touched then.
 * - **Pointers and keys are the viewer's** while the focus or the pointer is in it. The map's own keys,
 *   wheel, drag, paste and context menu are silent then. The frame prevents and captures no pointer.
 * - **Escape is the viewer's first.** One it used it marks with `preventDefault`; any other leads out of the
 *   full room to the stone the file came from, and off the stone to the list, through `canLeave`. What the
 *   viewer opens over the page, in `document.body` too, keeps it: nothing there is made inert.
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
   * `createPortal`, so they keep the viewer's contexts, refs and key handlers. It is a bare box that cuts
   * nothing off: the surface, the border and any scrolling are the viewer's. Upright it is on the rock
   * beside the sheet, 52 px wide and as high as the face. `null` while none were asked for, in the full
   * room, and where the rock has no room: then the viewer draws them inside. It comes and goes with the
   * room, and what was drawn into it is mounted again.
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
  /**
   * Another file takes this one's place, as if the person had opened it: the path, the Inspector and Back
   * are its own. For a viewer that made a file, or leads to one. It has made sure that this one may go:
   * `canLeave` is not asked again. One the map does not have yet opens as soon as it has.
   */
  openFile(at: FilePlace): void;
}

/** A file of a drive, as whoever made it knows it. */
export interface FilePlace {
  readonly server: string;
  readonly domain: string;
  readonly drive: string;
  readonly entryId: string;
  readonly name: string;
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
  /** Something is under way that nothing may move, as a stroke of the pen: what can wait, waits. */
  readonly busy?: boolean;
  /**
   * Nothing but the viewer, for showing it to a room of people: in the full room there is no bar while this
   * is true. On the stone it changes nothing. The way back out of it is the viewer's, by Escape too.
   */
  readonly bare?: boolean;
}

/** Whether what was written is kept, in the viewer's own few words, and the lamp's shape beside them. */
export interface FileState {
  readonly words: string;
  readonly lamp: LampState;
}

export interface FilePerson {
  readonly id: string;
  readonly name: string;
  /** Their colour on a light ground and on a dark one: the stone's is dark in either theme. */
  readonly ink: { readonly light: string; readonly dark: string };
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
  /** It is a switch, and on or off. Under More it has a check mark, and the menu stays open after it. */
  readonly pressed?: boolean;
  /** It opens something from its button. Under More the menu closes first, and the button is More. */
  readonly opens?: "menu" | "dialog";
  /** Neighbours of one group stay together: all of them in the bar, or all of them under More. */
  readonly group?: string;
  /** It goes under More rather than have the title cut, also out of its group. */
  readonly spare?: boolean;
  /** One sentence under its name, under More. */
  readonly hint?: string;
  /**
   * For `aria-keyshortcuts`, as `Control+S`, or several presses with a space between, as `= Plus`, where
   * `Plus` is the + key. The frame hears them for the viewer while the focus is in the bar; under More the
   * first one is shown.
   */
  readonly keys?: string;
  /** `"more"`: under More also where the bar has room. */
  readonly at?: "bar" | "more";
  /** `button` is what was pressed: in the bar the control itself, else More. */
  run(button: HTMLElement): void;
}
