import type { PageSaveState, PageSession, PageTemplate } from "./types";

/** Folder of all notebooks in a drive (KB/AD-13). */
export const NOTEBOOKS_FOLDER = "wiki/notebooks";

/** How a page is called: by its title and by its file's name. `null` for one that was not seen. */
export interface PageNames {
  readonly title: string | null;
  readonly file: string | null;
}

/** Where a page, a notebook or a note lies. Nothing on the shelf crosses a domain. */
export interface ShelfPlace {
  readonly server: string;
  readonly domain: string;
  readonly drive: string;
}

export interface Notebook extends ShelfPlace {
  readonly id: string;
  readonly name: string;
  /** Path of the folder in its drive. */
  readonly path: string;
  readonly writable: boolean;
}

export interface PageEntry extends ShelfPlace {
  /** Entry id of the file; a page made offline has one of its own until the server answers. */
  readonly id: string;
  readonly title: string;
  readonly notebook: Notebook | null;
  readonly path: string;
  readonly changedMs: number;
  /** Changes with every version of the file: the key of its thumbnail. */
  readonly revision: string;
  readonly state: PageSaveState;
  /** A copy keeper kept because two versions of the page clashed. */
  readonly conflictCopy: boolean;
  /** Its node on the map of its domain; `null` or left out where it has none, or this device has no map. */
  readonly nodeId?: string | null;
}

export interface OrdinaryNote extends ShelfPlace {
  readonly id: string;
  readonly title: string;
  readonly path: string;
  readonly changedMs: number;
  /** As the map has them; left out where it has none of the note, or this device no map. */
  readonly tags?: readonly string[];
  /** Its node on the map; left out as `tags` is. */
  readonly nodeId?: string;
}

export type ShelfError = "name_taken" | "name_invalid" | "no_drive" | "offline" | "failed";

/** Unsent pre-upgrade Keeperbook work preserved on this device until the person chooses to keep or discard it. */
export interface LegacyWork {
  /** Legacy IndexedDB owner key (`legacyPrincipal\nserver\ndomain\nentryId`). */
  readonly owner: string;
  readonly legacyPrincipal: string;
  readonly server: string;
  readonly domain: string;
  readonly entryId: string;
  readonly title: string;
  readonly changedMs: number;
  readonly pictureCount: number;
  /** `true` for pre-upgrade `"device"` records where keeper cannot tell who wrote them. */
  readonly unattributed: boolean;
}

/** The shelf's data. Implemented in `session/`, drawn by `src/components/keeperbook/shelf/`. */
export interface Shelf {
  /** Drives of this device where the person may write, `[]` when none is held here. */
  drives(): Promise<readonly ShelfPlace[]>;
  notebooks(place: ShelfPlace): Promise<readonly Notebook[]>;
  /** Latest first; of one notebook, or of all in the drive for `null`. */
  pages(place: ShelfPlace, notebook: Notebook | null): Promise<readonly PageEntry[]>;
  /** Ordinary notes of the drive, latest first. */
  notes(place: ShelfPlace): Promise<readonly OrdinaryNote[]>;
  /** The page's text for a thumbnail, `null` while it is not on this device. */
  pageText(page: PageEntry): Promise<string | null>;
  /**
   * A picture of the page (`assets/<name>`) for its thumbnail, `null` when it is not on this device. Never fetches
   * one. Without this method thumbnails leave an empty place for pictures.
   */
  pageImage?(page: ShelfPlace & Pick<PageEntry, "id" | "path">, src: string): Promise<Blob | null>;
  /**
   * The page's text as this device has it: open in this window, with work that waits here, or the last copy. `null`
   * where there is none. Unlike {@link Shelf.pageText} it never brings the page here.
   */
  pageHere?(page: Pick<PageEntry, "server" | "domain" | "id">): Promise<string | null>;
  /** The note's Markdown, `null` while it is not on this device. */
  noteText(note: OrdinaryNote): Promise<string | null>;
  createNotebook(place: ShelfPlace, name: string): Promise<Notebook>;
  /**
   * Makes "Untitled {n}" at once on this device. Without a notebook: the one used last, else
   * "My notebook", made now. With a `title` it is called that, with a number where the name is taken.
   */
  createPage(
    place: ShelfPlace,
    notebook: Notebook | null,
    template?: PageTemplate,
    title?: string,
  ): Promise<PageEntry>;
  /**
   * "Save a copy": a new page with the text of `session`, unsent changes too, and its pictures. Beside
   * the page where that may be written, else in another drive of its domain; `null` where there is none.
   */
  saveCopy(session: PageSession, place: ShelfPlace, title: string): Promise<PageEntry | null>;
  /**
   * `seen`: what a page was called when the person decided. Where somebody has given it another name since, nothing is
   * overwritten and the answer is how it is called now; `null` when it is done.
   */
  rename(item: PageEntry | Notebook, name: string, seen?: PageNames): Promise<PageNames | null>;
  /** Moves the page to the drive's trash, as keeper does for every file. */
  remove(page: PageEntry): Promise<void>;
  open(page: PageEntry): Promise<PageSession>;
  /** Something on the shelf changed: read again. */
  subscribe(listener: () => void): () => void;
  /** Tells `false` while the drive's server does not answer, and again whenever that may have changed. */
  watchLink?(place: ShelfPlace, told: (answers: boolean) => void): () => void;
  /** Preserved pre-upgrade unsent pages/pictures eligible for explicit user-confirmed recovery. */
  legacyWork?(): Promise<readonly LegacyWork[]>;
  /** Explicitly bring one preserved pre-upgrade item into the current account/pairing. */
  adoptLegacy?(owner: string): Promise<boolean>;
  /** Permanently discard one preserved pre-upgrade item on explicit user confirmation. */
  discardLegacy?(owner: string): Promise<boolean>;
  /** Live Rust identity mirror state when backed by app mirrors; omitted on custom/fake shelves. */
  mirrorStatus?(): "pending" | "ready" | "failed";
  /** Restart failed or pending Rust identity mirrors. */
  retryMirrors?(): void;
}

/** Thrown by the shelf's acts. */
export class ShelfFailure extends Error {
  readonly reason: ShelfError;
  constructor(reason: ShelfError, message: string) {
    super(message);
    this.name = "ShelfFailure";
    this.reason = reason;
  }
}
