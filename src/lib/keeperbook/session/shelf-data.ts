/**
 * The shelf's data (KB/AD-13; K3-REQ-01, K3-REQ-02): notebooks are folders in `wiki/notebooks`, pages
 * files in them, and what this device has not sent yet stands among them. A new page is in this
 * device's drafts before anything is asked of the network, and its session makes the file.
 */
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { filesReadonlyRoots } from "@/lib/ipc/client";
import { foldName, isConflictCopy, isPageName, pageTitle, safeName } from "../page-name";
import {
  NOTEBOOKS_FOLDER,
  type Notebook,
  type OrdinaryNote,
  type PageEntry,
  type Shelf,
  ShelfFailure,
  type ShelfPlace,
} from "../shelf";
import { PAGE_SUFFIX, type PageModel, type PageSession, type PageTemplate } from "../types";
import { draftKey, type PageDraft, type PageDrafts, pageDrafts, WINDOW_ID } from "./drafts";
import {
  editedHere,
  onPagesChanged,
  openedText,
  openPageSession,
  pagesChanged,
  presentId,
} from "./open-page";
import {
  type CacheReads,
  type FileEntry,
  type PageFiles,
  pageFiles,
  refusalOf,
} from "./page-files";
import { type OpenedPage, orNull } from "./page-session";
import { pictureFile } from "./pictures";

export const FIRST_NOTEBOOK = "My notebook";
export const FIRST_TEMPLATE: PageTemplate = "dots";
/** The drive that holds keeper's own logs: nobody writes there. */
const RESERVED_DRIVE = "logs";
/** How often an open shelf reads again what others may have changed. */
export const SHELF_LOOK_MS = 30_000;
/** How long one draft is given to reach its drive before the next is tried. */
const SEND_MS = 30_000;
/** The most folders walked for ordinary notes where the device has no map. */
const MOST_FOLDERS = 300;

const logShelf = logFailure("keeperbook.shelf");

/** A drive of this device, and whether its owner may be written to. */
export interface DriveRoot {
  readonly domain: string;
  readonly drive: string;
  readonly writable: boolean;
}

export interface ShelfOptions {
  readonly drafts?: PageDrafts;
  readonly reads?: CacheReads;
  readonly roots?: () => Promise<readonly DriveRoot[]>;
  readonly createModel?: (text: string) => PageModel;
  readonly newText?: (page: { title: string; template: PageTemplate }) => string;
  /** Where the last notebook and ruling are remembered; `null` for nowhere. */
  readonly memory?: Pick<Storage, "getItem" | "setItem"> | null;
}

async function shellRoots(): Promise<readonly DriveRoot[]> {
  return (await filesReadonlyRoots()).map(({ domain, drive, write }) => ({
    domain,
    drive,
    writable: write.writable,
  }));
}

function localMemory(): Pick<Storage, "getItem" | "setItem"> | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

const PICTURE_TYPE: Readonly<Record<string, string>> = {
  png: "image/png",
  jpg: "image/jpeg",
  webp: "image/webp",
  gif: "image/gif",
};
/** What a picture is found by. */
type PictureOf = ShelfPlace & Pick<PageEntry, "id" | "path">;

/** The lowest free "Untitled {n}". */
function untitled(names: ReadonlySet<string>): string {
  let n = 1;
  while (names.has(foldName(`Untitled ${n}${PAGE_SUFFIX}`))) n += 1;
  return `Untitled ${n}`;
}

/** `title`, with a number where a page is called that. */
function numbered(title: string, names: ReadonlySet<string>): string {
  let name = title;
  for (let n = 2; names.has(foldName(`${name}${PAGE_SUFFIX}`)); n += 1) name = `${title} ${n}`;
  return name;
}

const parentOf = (path: string): string => path.slice(0, Math.max(0, path.lastIndexOf("/")));
const latestFirst = <T extends { changedMs: number; id: string }>(rows: T[]): T[] =>
  rows.sort((a, b) => b.changedMs - a.changedMs || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));

/** What a refused act is told as. */
function failure(error: unknown): ShelfFailure {
  if (error instanceof ShelfFailure) return error;
  logShelf(error);
  const { kind, message } = refusalOf(error);
  if (kind === "offline") return new ShelfFailure("offline", "This needs a connection.");
  if (kind === "not_held") {
    return new ShelfFailure("no_drive", "Choose a drive to start writing.");
  }
  if (kind === "forbidden") return new ShelfFailure("failed", "You may not change this.");
  return new ShelfFailure("failed", message || "keeper could not do that.");
}

function named(typed: string): string {
  const name = safeName(typed);
  if (name === null) throw new ShelfFailure("name_invalid", "Enter a name.");
  return name;
}

const taken = (): ShelfFailure => new ShelfFailure("name_taken", "This name is already in use.");

export function createShelf(client: CoreClient, options: ShelfOptions = {}): Shelf {
  const drafts = options.drafts ?? pageDrafts();
  const roots = options.roots ?? shellRoots;
  const memory = options.memory === undefined ? localMemory() : options.memory;
  const filesOf = new Map<string, PageFiles>();
  const files = ({ server, domain }: Pick<ShelfPlace, "server" | "domain">): PageFiles => {
    const key = `${server}\n${domain}`;
    const known = filesOf.get(key) ?? pageFiles(client, { server, domain }, options.reads);
    filesOf.set(key, known);
    return known;
  };
  const open = (at: Pick<ShelfPlace, "server" | "domain">, entryId: string, title: string) =>
    openPageSession({
      client,
      target: { server: at.server, domain: at.domain },
      entryId,
      title,
      drafts,
      reads: options.reads,
      createModel: options.createModel,
    });

  const remember = (key: string, value: string): void => {
    try {
      memory?.setItem(`keeperbook.${key}`, value);
    } catch (error: unknown) {
      logShelf(error);
    }
  };
  const recall = (key: string): string | null => {
    try {
      return memory?.getItem(`keeperbook.${key}`) ?? null;
    } catch (error: unknown) {
      logShelf(error);
      return null;
    }
  };
  const placeKey = (at: ShelfPlace) => `${at.server}|${at.domain}|${at.drive}`;
  const usedIn = (place: ShelfPlace, folder: string) =>
    remember(`notebook.${placeKey(place)}`, folder);
  const ruledAs = (place: ShelfPlace, folder: string, template: PageTemplate) =>
    remember(`ruling.${placeKey(place)}|${folder}`, template);

  const draftsOf = async (place: ShelfPlace): Promise<readonly PageDraft[]> => {
    const all = await drafts.list().catch((error: unknown) => {
      logShelf(error);
      return [];
    });
    return all.filter((one) => one.server === place.server && one.domain === place.domain);
  };

  async function drives(): Promise<readonly ShelfPlace[]> {
    const { domains } = await client.call("app.domains", {});
    const serverOf = new Map(domains.map(({ domain, server }) => [domain, server]));
    return (await roots()).flatMap(({ domain, drive, writable }) => {
      const server = serverOf.get(domain);
      const held = writable && server !== undefined && drive !== RESERVED_DRIVE;
      return held ? [{ server, domain, drive }] : [];
    });
  }

  async function notebooks(place: ShelfPlace): Promise<readonly Notebook[]> {
    const { server, domain, drive } = place;
    try {
      const listed = await files(place).list({ drive, path: NOTEBOOKS_FOLDER });
      // A file's own window may not ask for the roots; the drive says no itself, if it must.
      const known = await roots().catch(orNull(logShelf));
      const writable =
        known === null ||
        known.some((root) => root.domain === domain && root.drive === drive && root.writable);
      const found = (listed ?? [])
        .filter((one) => one.dir && one.name !== "assets")
        .map(({ id, name, path }) => ({ server, domain, drive, id, name, path, writable }));
      // One that begins on this device with the first page in it.
      for (const { birth } of await draftsOf(place)) {
        if (birth === null || birth.drive !== drive) continue;
        const path = parentOf(birth.path);
        if (parentOf(path) !== NOTEBOOKS_FOLDER || found.some((one) => one.path === path)) continue;
        const name = path.slice(NOTEBOOKS_FOLDER.length + 1);
        found.push({ server, domain, drive, id: `new:${path}`, name, path, writable: true });
      }
      return found.sort((a, b) => a.name.localeCompare(b.name));
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  async function pages(place: ShelfPlace, only: Notebook | null): Promise<readonly PageEntry[]> {
    const { server, domain, drive } = place;
    const all = await notebooks(place);
    const [books, unsent] = [only === null ? all : [only], await draftsOf(place)];
    const unsentOf = new Map(unsent.map((draft) => [draft.entryId, draft]));
    const bookOf = (path: string) => all.find((one) => one.path === parentOf(path)) ?? null;
    const entry = (file: FileEntry): PageEntry => {
      const draft = unsentOf.get(file.id);
      const revision = file.contentId ?? file.revision;
      return {
        server,
        domain,
        drive,
        id: file.id,
        title: pageTitle(file.name),
        notebook: bookOf(file.path),
        path: file.path,
        changedMs: Math.max(file.changedMs, draft?.changedMs ?? 0, editedHere(place, file.id)),
        revision: draft === undefined ? revision : `${revision}+${draft.changedMs}`,
        state: draft === undefined ? "saved" : "unsaved",
        conflictCopy: isConflictCopy(file.name),
      };
    };
    try {
      const folders = books.map((one) => one.path);
      // A page laid beside the notebooks is found too.
      if (only === null) folders.push(NOTEBOOKS_FOLDER);
      const listed = await Promise.all(folders.map((path) => files(place).list({ drive, path })));
      const found = listed
        .flatMap((one) => one ?? [])
        .filter((one) => !one.dir && isPageName(one.name))
        .map(entry);
      const there = new Set(found.map((one) => one.path));
      for (const { birth, entryId, title, changedMs } of unsent) {
        if (birth === null || birth.drive !== drive || there.has(birth.path)) continue;
        if (only !== null && parentOf(birth.path) !== only.path) continue;
        const name = birth.path.slice(birth.path.lastIndexOf("/") + 1);
        found.push({
          server,
          domain,
          drive,
          id: entryId,
          title: pageTitle(name) || title,
          notebook: bookOf(birth.path),
          path: birth.path,
          changedMs,
          revision: `draft:${changedMs}`,
          state: "offline",
          conflictCopy: false,
        });
      }
      return latestFirst(found);
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  const noteOf = (place: ShelfPlace, id: string, path: string, changedMs: number): OrdinaryNote => {
    const { server, domain, drive } = place;
    const title = path.slice(path.lastIndexOf("/") + 1).replace(/\.md$/i, "");
    return { server, domain, drive, id, title, path, changedMs };
  };

  /** The domains this device has no map of (a phone, a tablet): asked once. */
  const unmapped = new Set<string>();

  /** The drive's Markdown from the device's map; `null` where this device has none. */
  async function mapped(place: ShelfPlace): Promise<OrdinaryNote[] | null> {
    if (unmapped.has(place.domain)) return null;
    const found: OrdinaryNote[] = [];
    const target = { server: place.server, domain: place.domain };
    let after: string | null = null;
    try {
      do {
        const {
          notes,
          next,
        }: {
          notes: { entry: string; path: string; changed_ms?: number | null }[];
          next?: string | null;
        } = await client.call("graph.notes", {
          target,
          drive: place.drive,
          limit: 2000,
          ...(after === null ? {} : { after }),
        });
        for (const one of notes) {
          found.push(noteOf(place, one.entry, one.path, one.changed_ms ?? 0));
        }
        after = next ?? null;
      } while (after !== null);
      return found;
    } catch (error: unknown) {
      const refusal = refusalOf(error);
      if (refusal.kind === "not_held") unmapped.add(place.domain);
      else logShelf(refusal);
      return null;
    }
  }

  async function walked(place: ShelfPlace): Promise<OrdinaryNote[]> {
    const found: OrdinaryNote[] = [];
    const folders = ["wiki"];
    for (let at = 0; at < folders.length && at < MOST_FOLDERS; at += 1) {
      const listed = await files(place).list({ drive: place.drive, path: folders[at] });
      for (const one of listed ?? []) {
        if (one.dir) folders.push(one.path);
        else if (/\.md$/i.test(one.name))
          found.push(noteOf(place, one.id, one.path, one.changedMs));
      }
    }
    return found;
  }

  async function notes(place: ShelfPlace): Promise<readonly OrdinaryNote[]> {
    try {
      return latestFirst((await mapped(place)) ?? (await walked(place)));
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  /** The file's text, fetched if need be; `null` while it cannot be had. */
  async function textOf(at: ShelfPlace, entryId: string): Promise<string | null> {
    try {
      await files(at).bring(entryId);
      return await files(at).text(entryId);
    } catch (error: unknown) {
      logShelf(refusalOf(error));
      return null;
    }
  }

  async function pageText(page: PageEntry): Promise<string | null> {
    const id = presentId(page, page.id);
    const here = await openedText(page, id);
    if (here !== null) return here;
    const draft = await drafts.get(draftKey(page.server, page.domain, id)).catch(orNull(logShelf));
    return draft?.text ?? textOf(page, id);
  }

  /** A picture of a page as this device has it: waiting in the drafts, or in the cache. */
  async function pageImage(page: PictureOf, src: string): Promise<Blob | null> {
    const name = pictureFile(src);
    if (name === null) return null;
    try {
      const key = draftKey(page.server, page.domain, presentId(page, page.id));
      const waiting = (await drafts.pictures(key)).find((one) => one.src === src);
      if (waiting !== undefined) return waiting.blob;
      const path = `${parentOf(page.path)}/assets`;
      const beside = await files(page).list({ drive: page.drive, path });
      const entry = beside?.find((one) => !one.dir && one.name === name);
      if (entry === undefined) return null;
      const bytes = await files(page).bytes(entry.id);
      return new Blob([bytes], { type: PICTURE_TYPE[name.slice(name.lastIndexOf(".") + 1)] ?? "" });
    } catch (error: unknown) {
      logShelf(refusalOf(error));
      return null;
    }
  }

  async function createNotebook(place: ShelfPlace, typed: string): Promise<Notebook> {
    const name = named(typed);
    const there = await notebooks(place);
    if (there.some((one) => foldName(one.name) === foldName(name))) throw taken();
    const path = `${NOTEBOOKS_FOLDER}/${name}`;
    try {
      const id = await files(place).folder(place.drive, path);
      usedIn(place, path);
      pagesChanged();
      const { server, domain, drive } = place;
      return { server, domain, drive, id, name, path, writable: true };
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  /** The names in `folder`, those that wait on this device too. */
  async function namesIn(place: ShelfPlace, folder: string): Promise<Set<string>> {
    const listed = await files(place).list({ drive: place.drive, path: folder });
    const waiting = (await draftsOf(place)).flatMap(({ birth }) =>
      birth !== null && birth.drive === place.drive && parentOf(birth.path) === folder
        ? [birth.path.slice(folder.length + 1)]
        : [],
    );
    return new Set([...(listed ?? []).map((one) => one.name), ...waiting].map(foldName));
  }

  /** Puts a new page on this device, and lets its session take it to the drive. */
  async function begin(
    place: ShelfPlace,
    folder: string,
    title: string,
    text: string,
    pictures: readonly { src: string; blob: Blob }[] = [],
  ): Promise<PageEntry> {
    const { server, domain, drive } = place;
    const id = `new-${crypto.randomUUID()}`;
    const path = `${folder}/${title}${PAGE_SUFFIX}`;
    const changedMs = Date.now();
    await drafts.put({
      key: draftKey(server, domain, id),
      server,
      domain,
      entryId: id,
      title,
      base: "",
      text,
      changedMs,
      birth: { drive, path },
      writer: WINDOW_ID,
    });
    // With the page, before its session looks for what is to be sent.
    for (const one of pictures)
      await drafts.putPicture({ page: draftKey(server, domain, id), ...one });
    usedIn(place, folder);
    // The session makes the file; nobody waits for it, and whoever opens the page has the same one.
    const session = await open(place, id, title);
    void session.made
      .then(() => {
        pagesChanged();
        return session.close();
      })
      .catch(logShelf);
    pagesChanged();
    const notebook = (await notebooks(place)).find((one) => one.path === folder) ?? null;
    const own = { server, domain, drive, id, title, notebook, path, changedMs };
    return { ...own, revision: `draft:${changedMs}`, state: "unsaved", conflictCopy: false };
  }

  /** The folder a new page goes to where none was chosen. */
  async function folderFor(place: ShelfPlace): Promise<string> {
    const books = (await notebooks(place)).filter((one) => one.writable);
    const last = recall(`notebook.${placeKey(place)}`);
    if (books.some((one) => one.path === last) && last !== null) return last;
    if (books.length === 0) return `${NOTEBOOKS_FOLDER}/${FIRST_NOTEBOOK}`;
    const latest = (await pages(place, null)).find((one) => one.notebook?.writable === true);
    return latest?.notebook?.path ?? books[0].path;
  }

  async function createPage(
    place: ShelfPlace,
    notebook: Notebook | null,
    template?: PageTemplate,
    called?: string,
  ): Promise<PageEntry> {
    try {
      const folder = notebook?.path ?? (await folderFor(place));
      const names = await namesIn(place, folder);
      const title = called === undefined ? untitled(names) : numbered(named(called), names);
      const ruling =
        template ??
        (recall(`ruling.${placeKey(place)}|${folder}`) as PageTemplate | null) ??
        FIRST_TEMPLATE;
      if (template !== undefined) ruledAs(place, folder, template);
      const newText = options.newText ?? (await import("../format")).newPageText;
      return await begin(place, folder, title, newText({ title, template: ruling }));
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  /** The pictures `text` names, as this device has them of `page`. */
  async function picturesOf(page: PictureOf, text: string): Promise<{ src: string; blob: Blob }[]> {
    const named = new Set([...text.matchAll(/<img\b[^>]*?\bsrc="([^"]+)"/g)].map((one) => one[1]));
    const found: { src: string; blob: Blob }[] = [];
    for (const src of named) {
      const blob = await pageImage(page, src);
      if (blob !== null) found.push({ src, blob });
    }
    return found;
  }

  async function saveCopy(
    session: PageSession,
    place: ShelfPlace,
    title: string,
  ): Promise<PageEntry | null> {
    try {
      const held = (await drives()).filter((one) => one.domain === place.domain);
      const to = held.find((one) => one.drive === place.drive) ?? held[0];
      if (to === undefined) return null;
      const opened = session as Partial<OpenedPage>;
      const lies = opened.place ?? null;
      const beside = lies !== null && lies.drive === to.drive;
      const folder = beside ? parentOf(lies.path) : await folderFor(to);
      const name = numbered(named(title), await namesIn(to, folder));
      // A page of its own: a file is known as the page's by its first band.
      const id = `c${crypto.randomUUID().replace(/-/g, "").slice(0, 9)}`;
      const text = session.model.text
        .replace(/(<section\b[^>]*?\bid=")[^"]+/, `$1${id}`)
        .replace(/<title>[^<]*<\/title>/, () => `<title>${escaped(name)}</title>`);
      const pictures =
        lies === null || opened.entryId === undefined
          ? []
          : await picturesOf(
              { ...place, drive: lies.drive, id: opened.entryId, path: lies.path },
              text,
            );
      return await begin(to, folder, name, text, pictures);
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  async function renameNotebook(book: Notebook, typed: string): Promise<void> {
    const name = named(typed);
    if (name === book.name) return;
    const others = (await notebooks(book)).filter((one) => one.path !== book.path);
    if (others.some((one) => foldName(one.name) === foldName(name))) throw taken();
    const path = `${NOTEBOOKS_FOLDER}/${name}`;
    await files(book).move(book.id, book.drive, path);
    if (recall(`notebook.${placeKey(book)}`) === book.path) usedIn(book, path);
    const ruling = recall(`ruling.${placeKey(book)}|${book.path}`) as PageTemplate | null;
    if (ruling !== null) ruledAs(book, path, ruling);
  }

  async function renamePage(page: PageEntry, typed: string): Promise<void> {
    const name = named(typed);
    const file = `${name}${PAGE_SUFFIX}`;
    const now = page.path.slice(page.path.lastIndexOf("/") + 1);
    if (file === now) return;
    const names = await namesIn(page, parentOf(page.path));
    names.delete(foldName(now));
    if (names.has(foldName(file))) throw taken();
    const session = await open(page, page.id, page.title);
    try {
      await session.rename(file, name);
    } finally {
      void session.close().catch(logShelf);
    }
  }

  async function remove(page: PageEntry): Promise<void> {
    try {
      const id = presentId(page, page.id);
      const waiting = await drafts
        .get(draftKey(page.server, page.domain, id))
        .catch(orNull(logShelf));
      // What the device's queue holds cannot be called back: the page would come again.
      if (waiting?.queued != null) throw new ShelfFailure("offline", "This needs a connection.");
      if (waiting?.birth == null) await files(page).remove(id);
      const session = await open(page, id, page.title).catch(orNull(logShelf));
      if (session !== null) {
        await session.discard();
        // Its file was being made just then.
        if (session.entryId !== id) await files(page).remove(session.entryId);
        void session.close().catch(logShelf);
      }
      await drafts.remove(draftKey(page.server, page.domain, id));
      pagesChanged();
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  let sending = false;
  /** Takes what an earlier start of the app left unsent to its drives, one page after another. */
  async function sendDrafts(): Promise<void> {
    if (sending) return;
    sending = true;
    try {
      for (const { server, domain, entryId, title } of await drafts.list()) {
        const session = await open({ server, domain }, entryId, title).catch(logShelf);
        if (session == null) continue;
        await new Promise<void>((resolve) => {
          const stop = () => {
            clearTimeout(timer);
            unsubscribe();
            resolve();
          };
          const timer = setTimeout(stop, SEND_MS);
          const unsubscribe = session.subscribe(({ save }) => {
            if (save === "saved" || save === "failed" || save === "read_only") stop();
          });
          // Nothing will send it: it was deleted, or may not be written any more.
          if (!session.state.writable) stop();
        });
        await session.close();
      }
    } catch (error: unknown) {
      logShelf(error);
    } finally {
      sending = false;
    }
  }

  return {
    drives: () =>
      drives().catch((error: unknown) => {
        logShelf(error);
        return [];
      }),
    notebooks,
    pages,
    notes,
    pageText,
    pageImage,
    noteText: (note) => textOf(note, note.id),
    createNotebook,
    createPage,
    saveCopy,
    async rename(item, name) {
      try {
        await ("title" in item ? renamePage(item, name) : renameNotebook(item, name));
        pagesChanged();
      } catch (error: unknown) {
        throw failure(error);
      }
    },
    remove,
    async open(page) {
      const session = await open(page, page.id, page.title);
      const folder = parentOf(page.path);
      if (page.notebook !== null) usedIn(page, folder);
      let ruling = session.model.doc.meta.template;
      session.model.subscribe(({ doc, origin }) => {
        if (doc.meta.template === ruling) return;
        ruling = doc.meta.template;
        if (origin === "local" && page.notebook !== null) ruledAs(page, folder, ruling);
      });
      return session;
    },
    subscribe(listener) {
      const look = () => {
        if (document.visibilityState !== "hidden") listener();
      };
      const timer = setInterval(look, SHELF_LOOK_MS);
      const stop = onPagesChanged(listener);
      document.addEventListener("visibilitychange", look);
      void sendDrafts();
      return () => {
        clearInterval(timer);
        stop();
        document.removeEventListener("visibilitychange", look);
      };
    },
  };
}

const escaped = (text: string): string =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
