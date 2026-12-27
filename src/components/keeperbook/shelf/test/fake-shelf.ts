/** Test-only: a shelf in memory. */
import { writeElement } from "@/lib/keeperbook/format";
import {
  type Notebook,
  type OrdinaryNote,
  type PageEntry,
  type PageNames,
  type Shelf,
  ShelfFailure,
  type ShelfPlace,
} from "@/lib/keeperbook/shelf";
import type { PageElement, PageTemplate } from "@/lib/keeperbook/types";

export const HOME: ShelfPlace = { server: "s1", domain: "home", drive: "Personal" };
export const WORK: ShelfPlace = { server: "s1", domain: "work", drive: "Studio drive" };

export function notebook(name: string, more: Partial<Notebook> = {}): Notebook {
  const path = `wiki/notebooks/${name}`;
  return { ...HOME, id: `n-${name}`, name, path, writable: true, ...more };
}

export function page(title: string, changedMs: number, more: Partial<PageEntry> = {}): PageEntry {
  const book = more.notebook ?? null;
  return {
    ...HOME,
    id: `p-${title}`,
    title,
    notebook: null,
    path: `${book?.path ?? "wiki/notebooks"}/${title}.page.html`,
    changedMs,
    revision: "1",
    state: "saved",
    conflictCopy: false,
    ...more,
  };
}

export function note(title: string, path = `wiki/${title}.md`, changedMs = 1): OrdinaryNote {
  return { ...HOME, id: `o-${path}`, title, path, changedMs };
}

/** A page's file with the given elements, each in the band it names by number. */
export function pageText(
  template: PageTemplate,
  elements: readonly PageElement[],
  width = 1200,
): string {
  const bands = Array.from({ length: 40 }, (_, i) => {
    const id = `b${i}`;
    const lines = elements.filter((element) => element.band === id).map(writeElement);
    return [`<section id="${id}">\n`, ...lines, "</section>\n"].join("");
  });
  return [
    '<!doctype html>\n<html lang="en" data-keeper-page="1">\n<head>\n<title>Page</title>\n</head>\n<body>\n',
    `<main class="page ${template}" data-template="${template}" style="width:${width}px">\n`,
    ...bands,
    "</main>\n</body>\n</html>\n",
  ].join("");
}

export interface FakeContents {
  drives?: ShelfPlace[];
  notebooks?: Notebook[];
  pages?: PageEntry[];
  notes?: OrdinaryNote[];
  /** By id of the page or the note; what is not named is not on the device. */
  texts?: Record<string, string>;
}

/** Answers like the real one, at once; every member may be spied on or replaced. */
export class FakeShelf implements Shelf {
  drivesHere: ShelfPlace[];
  books: Notebook[];
  entries: PageEntry[];
  ordinary: OrdinaryNote[];
  texts: Record<string, string>;
  /** Thrown by every reading while it is set. */
  broken: Error | null = null;
  private listeners = new Set<() => void>();
  private watchers = new Set<(connected: boolean) => void>();

  constructor(contents: FakeContents = {}) {
    this.drivesHere = contents.drives ?? [HOME];
    this.books = contents.notebooks ?? [];
    this.entries = contents.pages ?? [];
    this.ordinary = contents.notes ?? [];
    this.texts = contents.texts ?? {};
  }

  private async at<T extends ShelfPlace>(place: ShelfPlace, items: readonly T[]): Promise<T[]> {
    if (this.broken !== null) throw this.broken;
    return items.filter((one) => one.domain === place.domain && one.drive === place.drive);
  }

  async drives() {
    if (this.broken !== null) throw this.broken;
    return this.drivesHere;
  }
  notebooks = (place: ShelfPlace) => this.at(place, this.books);
  pages = async (place: ShelfPlace, book: Notebook | null) =>
    (await this.at(place, this.entries)).filter(
      (one) => book === null || one.notebook?.id === book.id,
    );
  notes = (place: ShelfPlace) => this.at(place, this.ordinary);
  pageText = async (entry: PageEntry) => this.texts[entry.id] ?? null;
  pageImage: Shelf["pageImage"];
  legacyWork: Shelf["legacyWork"];
  adoptLegacy: Shelf["adoptLegacy"];
  discardLegacy: Shelf["discardLegacy"];
  noteText = async (entry: OrdinaryNote) => this.texts[entry.id] ?? null;

  async createNotebook(place: ShelfPlace, name: string) {
    if (this.books.some((one) => one.name === name)) {
      throw new ShelfFailure("name_taken", "taken");
    }
    const made = notebook(name, place);
    this.books = [...this.books, made];
    return made;
  }

  async createPage(place: ShelfPlace, book: Notebook | null) {
    const target = book ?? this.books[0] ?? (await this.createNotebook(place, "My notebook"));
    let n = 1;
    while (this.entries.some((one) => one.title === `Untitled ${n}`)) n += 1;
    const made = page(`Untitled ${n}`, Date.now(), { ...place, notebook: target });
    this.entries = [made, ...this.entries];
    return made;
  }

  saveCopy = (): never => {
    throw new Error("the shelf saves no copy by itself");
  };

  async rename(
    item: PageEntry | Notebook,
    name: string,
    _seen?: PageNames,
  ): Promise<PageNames | null> {
    if (this.entries.some((one) => one.title === name)) {
      throw new ShelfFailure("name_taken", "taken");
    }
    this.entries = this.entries.map((one) => (one.id === item.id ? { ...one, title: name } : one));
    this.books = this.books.map((one) => (one.id === item.id ? { ...one, name } : one));
    return null;
  }

  async remove(entry: PageEntry) {
    this.entries = this.entries.filter((one) => one.id !== entry.id);
  }

  open = (): never => {
    throw new Error("the shelf opens no page by itself");
  };

  watchLink(_place: ShelfPlace, told: (connected: boolean) => void) {
    this.watchers.add(told);
    return () => this.watchers.delete(told);
  }
  /** The server of its drives is there, or gone. */
  link(connected: boolean) {
    for (const told of this.watchers) told(connected);
  }

  subscribe(listener: () => void) {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  changed() {
    for (const listener of this.listeners) listener();
  }
}
