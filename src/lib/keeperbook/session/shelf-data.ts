/**
 * The shelf's data (KB/AD-13; K3-REQ-01, K3-REQ-02): notebooks are folders in `wiki/notebooks`, pages
 * files in them, and what this device has not sent yet stands among them. A new page is in this
 * device's journals before anything is asked of the network, and its session makes the file. The journals read here are
 * those of the account at work: signed out there are none, and no drive.
 */
import type { CoreClient } from "@/lib/core";
import { onDomainsMoved } from "@/lib/domains-moved";
import { logFailure } from "@/lib/failure";
import { filesReadonlyRoots } from "@/lib/ipc/client";
import { newElementId, parsePage, readLines, writeTitle } from "../format";
import { foldName, isConflictCopy, isPageName, pageTitle, safeName } from "../page-name";
import {
  NOTEBOOKS_FOLDER,
  type Notebook,
  type OrdinaryNote,
  type PageEntry,
  type PageNames,
  type Shelf,
  ShelfFailure,
  type ShelfPlace,
} from "../shelf";
import { PAGE_SUFFIX, type PageModel, type PageSession, type PageTemplate } from "../types";
import { holdsWork } from "./journal";
import {
  type JournalHead,
  type JournalLocks,
  type JournalStore,
  journalLocks,
  journalStore,
  type KeptJournal,
  ownerOf,
} from "./journal-store";
import {
  editedHere,
  onPagesChanged,
  openedText,
  openPageSession,
  pagesChanged,
  presentId,
  sentHere,
  unsentHere,
} from "./open-page";
import {
  type CacheReads,
  type FileEntry,
  type PageFiles,
  pageFiles,
  refusalOf,
} from "./page-files";
import { newLocalId, type OpenedPage, orNull } from "./page-session";
import { pictureFile } from "./pictures";
import { onPrincipal, principalNow } from "./principal";
import { type FileText, recovered } from "./recover";

export const FIRST_NOTEBOOK = "My notebook";
export const FIRST_TEMPLATE: PageTemplate = "dots";
/** The drive that holds keeper's own logs: nobody writes there. */
const RESERVED_DRIVE = "logs";
/** How often an open shelf reads again what others may have changed. */
export const SHELF_LOOK_MS = 30_000;
/** How long one page is given to reach its drive before the next is tried. */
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
  readonly store?: JournalStore;
  readonly locks?: JournalLocks;
  /** The account at work, `null` for nobody. */
  readonly principal?: () => string | null;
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
  const store = options.store ?? journalStore();
  const locks = options.locks ?? journalLocks();
  const whose = options.principal ?? principalNow;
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
      store,
      locks,
      principal: whose(),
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

  /**
   * The pages with work their drive may lack, each once, as this account's journals and this window's open pages
   * tell of them: a page that no disk took is known to its window alone.
   */
  const unsentOf = async (place: Pick<ShelfPlace, "server" | "domain">): Promise<JournalHead[]> => {
    const principal = whose();
    if (principal === null) return [];
    const kept = await store.heads(principal).catch((error: unknown) => {
      logShelf(error);
      return [];
    });
    const sent = sentHere(principal);
    const found = new Map<string, JournalHead>();
    for (const head of [...kept, ...unsentHere(principal)]) {
      if (head.server !== place.server || head.domain !== place.domain) continue;
      if (sent.has(head.entryId)) continue;
      const known = found.get(head.entryId);
      if (known === undefined || known.changedMs <= head.changedMs) found.set(head.entryId, head);
    }
    return [...found.values()];
  };
  /** The journals of one page. */
  const journalsOf = async (at: ShelfPlace, entryId: string): Promise<KeptJournal[]> => {
    const principal = whose();
    if (principal === null) return [];
    const owner = ownerOf(principal, at.server, at.domain, entryId);
    const heads = (await store.heads(principal)).filter((head) => head.owner === owner);
    const kept = await Promise.all(heads.map(({ id }) => store.read(id)));
    return kept.filter((one) => one !== null && holdsWork(one)) as KeptJournal[];
  };

  async function drives(): Promise<readonly ShelfPlace[]> {
    if (whose() === null) return [];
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
      for (const { unborn, place: lies } of await unsentOf(place)) {
        if (!unborn || lies?.drive !== drive) continue;
        const path = parentOf(lies.path);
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
    const [books, unsent] = [only === null ? all : [only], await unsentOf(place)];
    const headOf = new Map(unsent.map((head) => [head.entryId, head]));
    const bookOf = (path: string) => all.find((one) => one.path === parentOf(path)) ?? null;
    const entry = (file: FileEntry): PageEntry => {
      const head = headOf.get(file.id);
      const revision = file.contentId ?? file.revision;
      return {
        server,
        domain,
        drive,
        id: file.id,
        title: pageTitle(file.name),
        notebook: bookOf(file.path),
        path: file.path,
        changedMs: Math.max(
          file.changedMs,
          head?.changedMs ?? 0,
          editedHere(place, file.id, whose()),
        ),
        revision: head === undefined ? revision : `${revision}+${head.changedMs}`,
        state: head === undefined ? "saved" : "unsaved",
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
      const [paths, ids] = [found.map((one) => one.path), found.map((one) => one.id)];
      for (const { unborn, gone, place: lies, entryId, title, changedMs } of unsent) {
        // What no folder has: a page still to be made, or one that was deleted while work of it was here.
        if (lies === null || lies.drive !== drive || ids.includes(entryId)) continue;
        if (unborn && paths.includes(lies.path)) continue;
        const folder = parentOf(lies.path);
        const listedHere =
          only === null ? folder.startsWith(NOTEBOOKS_FOLDER) : folder === only.path;
        // A deleted one is shown wherever it lay: nothing else leads to it any more.
        if (!listedHere && !(gone && only === null)) continue;
        const name = lies.path.slice(lies.path.lastIndexOf("/") + 1);
        found.push({
          server,
          domain,
          drive,
          id: entryId,
          title: pageTitle(name) || title,
          notebook: bookOf(lies.path),
          path: lies.path,
          changedMs,
          revision: `journal:${changedMs}`,
          state: unborn ? "offline" : "unsaved",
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
    const id = presentId(page, page.id, whose());
    const here = await openedText(page, id, whose());
    if (here !== null) return here;
    const kept = await journalsOf(page, id).catch(orNull(logShelf));
    if (kept === null || kept.length === 0) return textOf(page, id);
    let file: FileText | null = null;
    if (!kept.some(({ head }) => head.unborn || head.gone)) {
      const stat = await files(page).stat(id).catch(orNull(logShelf));
      const text = await textOf(page, id);
      if (stat !== null && text !== null) file = { ...stat, text };
    }
    return recovered(file, kept)?.text ?? null;
  }

  /** A picture of a page as this device has it: waiting beside its journal, or in the cache. */
  async function pageImage(page: PictureOf, src: string): Promise<Blob | null> {
    const name = pictureFile(src);
    if (name === null) return null;
    try {
      const principal = whose();
      if (principal === null) return null;
      const id = presentId(page, page.id, principal);
      const owner = ownerOf(principal, page.server, page.domain, id);
      const waiting = (await store.pictures(owner)).find((one) => one.src === src);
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
    const waiting = (await unsentOf(place)).flatMap(({ unborn, place: lies }) =>
      unborn && lies?.drive === place.drive && parentOf(lies.path) === folder
        ? [lies.path.slice(folder.length + 1)]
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
    const principal = whose();
    if (principal === null) throw new ShelfFailure("no_drive", "Choose a drive to start writing.");
    const id = newLocalId();
    const path = `${folder}/${title}${PAGE_SUFFIX}`;
    const changedMs = Date.now();
    const owner = ownerOf(principal, server, domain, id);
    const writer = crypto.randomUUID();
    const head: JournalHead = {
      id: `${owner}\n${writer}`,
      owner,
      principal,
      server,
      domain,
      entryId: id,
      writer,
      title,
      place: { drive, path },
      unborn: true,
      gone: false,
      mark: parsePage(text).bands[0].id,
      handed: [],
      live: 0,
      within: 0,
      erased: {},
      strays: [],
      changedMs,
    };
    // With its pictures in one step, and nobody's yet: the session that opens it below takes it over.
    await store.write({
      heads: [head],
      texts: [{ id: head.id, text, revision: null, ahead: false, erased: {} }],
      pictures: pictures.map((one) => ({ owner, ...one })),
    });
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
    return { ...own, revision: `journal:${changedMs}`, state: "unsaved", conflictCopy: false };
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

  /** The pictures of a page, as this device has them of `page`. */
  async function picturesOf(page: PictureOf, model: PageModel) {
    const named = new Set(
      [...model.doc.elements.values()].flatMap((one) => (one.type === "image" ? [one.src] : [])),
    );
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
      const text = copyOf(session.model.text, name);
      const pictures =
        lies === null || opened.entryId === undefined
          ? []
          : await picturesOf(
              { ...place, drive: lies.drive, id: opened.entryId, path: lies.path },
              session.model,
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

  async function renamePage(
    page: PageEntry,
    typed: string,
    seen: PageNames | undefined,
  ): Promise<PageNames | null> {
    const name = named(typed);
    const file = `${name}${PAGE_SUFFIX}`;
    const now = page.path.slice(page.path.lastIndexOf("/") + 1);
    if (file === now && seen === undefined) return null;
    const names = await namesIn(page, parentOf(page.path));
    // Its own names are not taken by somebody else.
    names.delete(foldName(now));
    if (seen?.file != null) names.delete(foldName(seen.file));
    if (names.has(foldName(file))) throw taken();
    const session = await open(page, page.id, page.title);
    try {
      return await session.rename(file, name, seen ?? { title: null, file: now });
    } finally {
      void session.close().catch(logShelf);
    }
  }

  async function remove(page: PageEntry): Promise<void> {
    try {
      const id = presentId(page, page.id, whose());
      const heads = (await unsentOf(page)).filter((head) => head.entryId === id);
      // What the device's queue holds cannot be called back: the page would come again.
      if (heads.some((one) => !one.gone && one.handed.some(({ how }) => how === "waiting"))) {
        throw new ShelfFailure("offline", "This needs a connection.");
      }
      if (!heads.some(({ unborn, gone }) => unborn || gone)) await files(page).remove(id);
      const session = await open(page, id, page.title).catch(orNull(logShelf));
      if (session !== null) {
        await session.discard();
        // Its file was being made just then.
        if (session.entryId !== id) await files(page).remove(session.entryId);
        void session.close().catch(logShelf);
      }
      pagesChanged();
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  let sending = false;
  /** Takes what an earlier start of the app left unsent to its drives, one page after another. */
  async function sendUnsent(): Promise<void> {
    if (sending) return;
    sending = true;
    try {
      const principal = whose();
      const left = principal === null ? [] : await store.heads(principal);
      const seen = new Set<string>();
      for (const { server, domain, entryId, title, owner, writer } of left) {
        if (seen.has(owner) || whose() !== principal) continue;
        // A window that lives sends its own.
        const release = await locks.take(writer);
        if (release === null) continue;
        release();
        seen.add(owner);
        const session = await open({ server, domain }, entryId, title).catch(orNull(logShelf));
        if (session === null) continue;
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
          if (session.state.save === "saved") stop();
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
    async rename(item, name, seen) {
      try {
        let now: PageNames | null = null;
        if ("title" in item) now = await renamePage(item, name, seen);
        else await renameNotebook(item, name);
        pagesChanged();
        return now;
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
      // A device binds its domains a while after it starts, or when it is paired.
      const stopDomains = onDomainsMoved(() => {
        listener();
        void sendUnsent();
      });
      // Another account has another shelf, and what it left here goes to its drives now.
      const stopPrincipal = onPrincipal(() => {
        listener();
        void sendUnsent();
      });
      document.addEventListener("visibilitychange", look);
      void sendUnsent();
      return () => {
        clearInterval(timer);
        stop();
        stopPrincipal();
        stopDomains();
        document.removeEventListener("visibilitychange", look);
      };
    },
  };
}

/** `text` as a page of its own: a file is known as the page's by its first row, so the copy has another. */
function copyOf(text: string, title: string): string {
  let [named, begun] = [false, false];
  return readLines(text)
    .map((line) => {
      for (const { t, from, to } of line.tokens) {
        const put = (instead: string) => line.text.slice(0, from) + instead + line.text.slice(to);
        if (t === "title" && !named) {
          named = true;
          return put(writeTitle(title).trimEnd());
        }
        if (t === "open" && !begun) {
          begun = true;
          return put(`<section id="${newElementId()}">`);
        }
      }
      return line.text;
    })
    .join("");
}
