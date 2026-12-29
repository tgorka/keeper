/**
 * Keeperbook's contract between its parts (KB/AD-1..12): the page model, the operations on it and
 * the session that holds its text. `docs/keeperbook.md` describes the file format.
 *
 * Units: a page is measured in page units. A band is {@link BAND_HEIGHT} units high. An element's
 * `x` counts from the page's left edge, its `y` from the top of the band it stands in. Points of a
 * stroke are whole tenths of a unit, counted from the element's own `x`/`y`.
 */

/** Height of one band in page units. Making room inserts whole bands. */
export const BAND_HEIGHT = 40;
/** Width of a paper page in page units. */
export const PAGE_WIDTH = 1200;
/** Width of a board in page units. */
export const BOARD_WIDTH = 2400;
/** Bands of a new page. */
export const NEW_PAGE_BANDS = 40;
/** Double suffix of a page file. */
export const PAGE_SUFFIX = ".page.html";
/** UTF-8 bytes from which keeper offers to continue on a new page (the live limit is 512 KiB). */
export const PAGE_ROOMY_BYTES = 350 * 1024;

export type PageTemplate =
  | "blank"
  | "ruled"
  | "narrow"
  | "grid"
  | "dots"
  | "board"
  | "cornell"
  | "meeting"
  | "day"
  | "todo"
  | "music";

/**
 * Named inks (KB/AD-5), in the order of the palette. The page's own style gives each a value on
 * light and on dark paper. A name this keeper does not know is kept in the file and drawn as `ink`.
 */
export const INKS = ["ink", "blue", "red", "green", "orange", "ochre", "teal", "grey"] as const;
export const MARKERS = ["mark"] as const;
export type InkName = (typeof INKS)[number] | (typeof MARKERS)[number];

export type StrokeKind = "pen" | "marker" | "shape";

interface ElementBase {
  /**
   * Unique in the page: 10 characters of `[a-z0-9]` starting with a letter, or `left-` followed by
   * 10 characters for words rescued from a concurrently removed text box.
   */
  readonly id: string;
  /** Raised by one with every change; the highest wins when a merge leaves two lines (KB/AD-2). */
  readonly rev: number;
  /** Id of the band the element stands in. */
  readonly band: string;
  readonly x: number;
  /** May be negative or larger than a band: an element may reach over its neighbours. */
  readonly y: number;
}

export interface StrokeElement extends ElementBase {
  readonly type: "stroke";
  readonly kind: StrokeKind;
  readonly ink: InkName;
  /** Nominal width in page units. */
  readonly width: number;
  /**
   * x0, y0, x1, y1, ... in tenths of a unit from the element's `x`/`y`, which is where the nib first
   * touched: the first point is 0, 0 and others may be negative. The stroke belongs to that band.
   */
  readonly points: readonly number[];
  /** One value 0..1 for each point; `null` for an even line (mouse, finger, shape). */
  readonly pressure: readonly number[] | null;
}

export interface TextElement extends ElementBase {
  readonly type: "text";
  /** Width of the box in units; its height follows the words. */
  readonly w: number;
  readonly ink: InkName;
  /** 20, 26 or 36 units, on lines of 40. */
  readonly size: "small" | "body" | "large";
  /** Allowlisted inline HTML without a line break character (KB/AD-10). */
  readonly html: string;
}

export interface ImageElement extends ElementBase {
  readonly type: "image";
  readonly w: number;
  readonly h: number;
  /** Relative path below the page's folder, `assets/<name>`. */
  readonly src: string;
  readonly alt: string;
}

export type PageElement = StrokeElement | TextElement | ImageElement;

export interface Band {
  readonly id: string;
}

export interface PageMeta {
  readonly title: string;
  readonly template: PageTemplate;
  readonly width: number;
}

/** What a page shows. Immutable: every change gives a new object that shares what did not change. */
export interface PageDoc {
  readonly meta: PageMeta;
  readonly bands: readonly Band[];
  /** In drawing order: highlights, pictures, text, ink; within each as they stand in the file. */
  readonly elements: ReadonlyMap<string, PageElement>;
  /**
   * Bands with something in them that keeper cannot read. It is kept, may be somebody's work, and is not shown: when
   * this is not empty, the page says "Some parts of this page can’t be shown."
   */
  readonly unread: ReadonlySet<string>;
}

/** An element without what the model fills in itself. */
export type NewElement =
  | Omit<StrokeElement, "id" | "rev">
  | Omit<TextElement, "id" | "rev">
  | Omit<ImageElement, "id" | "rev">;

/**
 * One act of a person; all its parts are applied and undone together. An element may be given with its last known band and a
 * `y` beyond it: it stands where that place is, also in rows that the same act puts at the end of the page.
 */
export type PageOp =
  | { readonly kind: "add"; readonly elements: readonly PageElement[] }
  | { readonly kind: "remove"; readonly ids: readonly string[] }
  /** Whole elements after the change; `rev` is raised by the model. */
  | { readonly kind: "replace"; readonly elements: readonly PageElement[] }
  /** Words of one text box, merged letter by letter with what others type. */
  | { readonly kind: "text"; readonly id: string; readonly html: string }
  /** `count` new bands before the band `before`, or at the end for `null`. */
  | { readonly kind: "room"; readonly before: string | null; readonly count: number }
  /** Takes out those of the named bands that hold no element. */
  | { readonly kind: "close"; readonly bands: readonly string[] }
  | { readonly kind: "meta"; readonly meta: Partial<PageMeta> };

/** One replacement in the page's text, in UTF-16 offsets of the text before the change. */
export interface TextSplice {
  readonly from: number;
  readonly to: number;
  readonly insert: string;
}

/** What changed for whoever draws. `null` sets mean "draw everything again". */
export interface PageChange {
  readonly doc: PageDoc;
  readonly touched: ReadonlySet<string> | null;
  readonly bandsChanged: boolean;
  readonly origin: "local" | "remote" | "undo" | "load";
  /** Letters that lay loose in the text and stand in a box now ({@link PageModel.takeIn}). */
  readonly moved?: readonly string[];
  /** Boxes that went while this window typed in them, mapped to the box holding their letters. */
  readonly taken?: ReadonlyMap<string, string>;
}

/**
 * The open page: its text and its model kept equal. Implemented in `page-model.ts`; it knows
 * nothing of React, the network or the screen.
 */
export interface PageModel {
  readonly doc: PageDoc;
  readonly text: string;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  /** Applies one act of this person. Returns the splices (sorted, not overlapping), `[]` for none. */
  apply(op: PageOp | readonly PageOp[]): readonly TextSplice[];
  /** Undoes this person's last act by element id; never another person's work (KB/AD-9). */
  /**
   * For what was begun while this person could still write, when `apply` takes nothing any more (INV-1): it stands on the
   * page here and in this device's draft, so "Save a copy" holds it, and goes to nobody. Absent where nothing is kept.
   */
  keep?(op: PageOp | readonly PageOp[]): readonly TextSplice[];
  /**
   * What this window typed into a box that somebody removed at that moment lies loose in the text. Puts it into a box of its own,
   * a line below where that one stood, in one change; `[]` for nothing.
   */
  takeIn?(): readonly TextSplice[];
  undo(): readonly TextSplice[];
  redo(): readonly TextSplice[];
  /** Takes the text as others changed it. Never fails: a line it cannot read is kept as it is. */
  acceptRemote(nextText: string, splices?: readonly TextSplice[]): void;
  subscribe(listener: (change: PageChange) => void): () => void;
}

export interface PagePeer {
  readonly actorId: string;
  readonly clientId: string;
  readonly name: string;
  /** Element the person touched last, when known. */
  readonly elementId: string | null;
}

export type PageSaveState =
  | "saved"
  | "saving"
  | "unsaved"
  | "offline"
  | "read_only"
  | "full"
  | "failed";

/** What the page must tell the person beside its lamp; `message` says it in words. */
export type PageNotice =
  /** Back after a lost connection, with changes on their way. */
  | "syncing"
  /** From {@link PAGE_ROOMY_BYTES} on: offer a new page. */
  | "nearly_full"
  /** Over the live limit: one person at a time. */
  | "full"
  /** Over the live limit, and somebody else wrote meanwhile. */
  | "busy"
  /** Too large for any save: only this device has the last changes. */
  | "too_large"
  | "role_lost"
  /** The core of this device is older than the window, and is given nothing that it might write over others with. */
  | "outdated"
  /** Nobody on the page may save it now. */
  | "no_writer"
  /** Two versions could not be brought together. */
  | "conflict"
  | "deleted"
  /** This device cannot save to this drive. */
  | "not_held"
  /** The page can be read on this device and nothing else, whoever this person is. */
  | "still"
  /** What this device keeps of the page cannot be read just now. */
  | "device_unread"
  /** Not even this device keeps the changes: the page must stay open. */
  | "device_failed"
  | "failed";

/** A page open in this window: the model plus where its text is kept (live or alone). */
export interface PageSession {
  readonly model: PageModel;
  readonly state: PageSessionState;
  subscribe(listener: (state: PageSessionState) => void): () => void;
  /** Says which element this person works on, for the others. */
  touch(elementId: string | null): void;
  /** Address to show a picture of this page, `null` while it is on its way. */
  imageUrl(src: string): Promise<string | null>;
  /** Stores a picture beside the page and returns its relative path. */
  addImage(file: Blob, name: string): Promise<string>;
  /** Sends what is waiting now: pen up, page hidden, page closed. */
  flush(): Promise<void>;
  /** "Try again" of a notice: saves on the device and on the drive once more. */
  retry(): Promise<void>;
  /** Leaves the page; what could not be sent stays on this device. */
  close(): Promise<void>;
}

export interface PageSessionState {
  readonly save: PageSaveState;
  /** Whether others can be on the page at the same time. */
  readonly live: boolean;
  readonly writable: boolean;
  readonly peers: readonly PagePeer[];
  readonly bytes: number;
  /** What there is to tell, `null` for nothing. */
  readonly notice: PageNotice | null;
  /** The sentence of `notice`. */
  readonly message: string | null;
  /** What others write comes a little later: this page has no live place, or the server has none. */
  readonly late?: boolean;
  /** With `offline`: no server is out of reach. This device still reads the drive, or is not linked with a server at all. */
  readonly waits?: boolean;
}
