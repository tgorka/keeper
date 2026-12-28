/**
 * What the frame of an open file and its viewer know of each other, kept outside React: a word in the bar
 * draws the bar again and not the viewer, and the viewer hears of its room without its host being drawn.
 *
 * Two speak: the file's host (`leaf-viewer.tsx`: its name, saving, versions, comments) and the viewer in it
 * (`FileFrame` in `src/lib/viewers/file-frame.ts`). The viewer's word goes before the host's.
 */
import type {
  FileControl,
  FileFrame,
  FilePlace,
  FileRoom,
  FileSaid,
  FileStand,
} from "@/lib/viewers/file-frame";

/** What a file's host may say beside what any viewer may. */
export interface HostSaid extends FileSaid {
  /** The kind of file it is, in a few letters. */
  readonly badge?: string | null;
  /** The file's own name, where the title is not that. */
  readonly fileName?: string;
  /** A dialog of the host's is open: nothing else is to be reached. */
  readonly modal?: boolean;
  /** An interactive unsaved-changes leave confirmation dialog is currently open. */
  readonly leavePrompt?: boolean;
  /** This file has only the full room, as a page of Keeperbook until its tools stand on the rock. */
  readonly onlyFull?: boolean;
}

/** What the host of the viewer has to know beside what the viewer does. */
export interface HostStand extends FileStand {
  /** The frame's bar stands, so the host draws no head, no path and no foot. */
  readonly bar: boolean;
  /** Where the views of a text go in the bar: Preview, Source and Note. */
  readonly views: HTMLElement | null;
  /**
   * Another number each time a question of the host's is to take the focus: the person was asked once more, or the file has come out
   * from under what covered it. `0` while an answer, the list of places or a view does: a browser gives it to nothing under them.
   */
  readonly asks: number;
}

/** What the file's host is given (`LeafViewerProps.frame`). */
export interface HostFrame {
  stand(): HostStand;
  subscribe(changed: () => void): () => void;
  requestRoom(room: FileRoom): void;
  say(said: HostSaid | null): void;
  /** For the viewer in it. */
  readonly viewer: FileFrame;
  /**
   * Asks what is in the frame, as at any way out, and then goes, the file staying open: to read it anew, or to where its host
   * leads. Of all the ways that were pressed meanwhile, here and in the frame, the last one is taken.
   */
  ask(go: () => void): void;
  /** The person was asked and stays with the file: once the question is gone the focus goes back to where they were, `from`. */
  stays?(from: Element | null): void;
  /** Closes the window whose map this is, where that is the page's to do. */
  readonly closeWindow?: () => void;
  /** Signals that the viewer's editable content changed (advances the frame's edit version). */
  markEdited?(): void;
}

/** What the bar draws. */
export interface BarSaid extends Omit<HostSaid, "controls"> {
  readonly host: readonly FileControl[];
  readonly viewer: readonly FileControl[];
}

export interface FrameStore {
  readonly host: HostFrame;
  /** Whether the viewer itself says something: then the bar stands in the full room too. */
  speaks(): boolean;
  said(): BarSaid;
  subscribe(changed: () => void): () => void;
  put(stand: Partial<HostStand>): void;
  mayLeave(): Promise<boolean>;
}

const NOWHERE: HostStand = {
  room: "full",
  rooms: ["full"],
  tools: null,
  bar: false,
  views: null,
  asks: 1,
};

export function createFrameStore(on: {
  requestRoom(room: FileRoom): void;
  openFile(at: FilePlace): void;
  ask(go: () => void): void;
  stays?(from: Element | null): void;
  closeWindow?(): void;
  markEdited?(): void;
}): FrameStore {
  let stand = NOWHERE;
  let fromHost: HostSaid | null = null;
  let fromViewer: FileSaid | null = null;
  let said: BarSaid = { host: [], viewer: [] };
  const ofStand = new Set<() => void>();
  const ofSaid = new Set<() => void>();
  const heard = (set: Set<() => void>) => (changed: () => void) => {
    set.add(changed);
    return () => void set.delete(changed);
  };
  const told = () => {
    // What the viewer leaves out, its host says.
    const own = Object.entries(fromViewer ?? {}).filter(([, value]) => value !== undefined);
    said = {
      ...fromHost,
      ...Object.fromEntries(own),
      host: fromHost?.controls ?? [],
      viewer: fromViewer?.controls ?? [],
    };
    for (const one of ofSaid) one();
  };
  const requestRoom = (room: FileRoom) => {
    if (stand.rooms.includes(room) && stand.room !== room) on.requestRoom(room);
  };
  const viewer: FileFrame = {
    stand: () => stand,
    subscribe: heard(ofStand),
    requestRoom,
    say: (next) => {
      fromViewer = next;
      told();
    },
    openFile: on.openFile,
  };
  return {
    host: {
      stand: () => stand,
      subscribe: heard(ofStand),
      requestRoom,
      say: (next) => {
        fromHost = next;
        told();
      },
      viewer,
      ask: on.ask,
      stays: on.stays,
      closeWindow: on.closeWindow,
      markEdited: on.markEdited,
    },
    speaks: () => fromViewer !== null,
    said: () => said,
    subscribe: heard(ofSaid),
    put: (part) => {
      const next = { ...stand, ...part };
      const same = (Object.keys(next) as (keyof HostStand)[]).every((key) =>
        key === "rooms" ? next.rooms.join() === stand.rooms.join() : next[key] === stand[key],
      );
      if (same) return;
      stand = next;
      for (const one of ofStand) one();
    },
    mayLeave: async () =>
      (await (fromViewer?.canLeave?.() ?? true)) && (await (fromHost?.canLeave?.() ?? true)),
  };
}
