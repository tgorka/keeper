/**
 * The shelf's data (KB/AD-13; K3-REQ-01, K3-REQ-02): notebooks are folders in `wiki/notebooks`, pages
 * files in them, and what this device has not sent yet stands among them. A new page is in this
 * device's journals before anything is asked of the network, and its session makes the file; what a closed
 * page left is sent by `send-waiting.ts`, whether the shelf is looked at or not. The journals read here are
 * those of the account at work: signed out there are none, and no drive.
 */
import { isWindowInFront, onWindowInFront } from "@/hooks/use-in-front";
import type { CoreClient } from "@/lib/core";
import type { GraphNoteVm } from "@/lib/core/gen/modules/graph";
import { onDomainsMoved } from "@/lib/domains-moved";
import { logFailure } from "@/lib/failure";
import { filesReadonlyRoots } from "@/lib/ipc/client";
import { latestFirst } from "@/lib/notes/one/latest";
import { newElementId, parsePage, readLines, writeTitle } from "../format";
import { isConflictCopy, isPageName, pageTitle } from "../page-name";
import { foldName, safeName } from "../page-naming";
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
import { adoptLegacyWork, discardLegacyWork, listLegacyWork } from "./legacy-work";
import { type FollowLink, followStatus } from "./link";
import { pageMap } from "./on-the-map";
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
import {
  type Owner,
  onPrincipal,
  onPrincipalMirrorStatus,
  ownerNow,
  principalMirrorStatus,
  retryPrincipalMirrors,
} from "./principal";
import { type FileText, recovered } from "./recover";

export const FIRST_NOTEBOOK = "My notebook";
export const FIRST_TEMPLATE: PageTemplate = "dots";
/** The drive that holds keeper's own logs: nobody writes there. */
const RESERVED_DRIVE = "logs";
/** How often an open shelf reads again what others may have changed. */
export const SHELF_LOOK_MS = 30_000;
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
  readonly follow?: FollowLink;
  /** Tags those of a drive's notes that the notes index knows to be private; the map does not know of all (`withPrivacy`). */
  readonly markPrivate?: (
    notes: readonly OrdinaryNote[],
    place: ShelfPlace,
  ) => Promise<readonly OrdinaryNote[]>;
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

/** What was begun for one person is not finished for another. */
const elseAtWork = (): ShelfFailure =>
  new ShelfFailure("failed", "Somebody else is signed in now. Nothing was changed.");

const taken = (): ShelfFailure => new ShelfFailure("name_taken", "This name is already in use.");

/** The person an act is done for. */
interface Own extends Owner {
  files(at: Pick<ShelfPlace, "server" | "domain">): PageFiles;
}

export function createShelf(client: CoreClient, options: ShelfOptions = {}): Shelf {
  const store = options.store ?? journalStore();
  const locks = options.locks ?? journalLocks();
  const roots = options.roots ?? shellRoots;
  const memory = options.memory === undefined ? localMemory() : options.memory;
  const map = pageMap(client, options.follow);
  /** For whom an act is done, from its beginning to its end, and the drive as it is asked for them alone. */
  const begun = (): Own => {
    const owner = ownerNow(options.principal);
    return {
      ...owner,
      files: ({ server, domain }) =>
        pageFiles(client, { server, domain }, options.reads, owner.still),
    };
  };
  /** An act of the person at work: whatever it took, its answer is for nobody else. */
  const act =
    <A extends unknown[], T>(what: (own: Own, ...given: A) => Promise<T>) =>
    async (...given: A): Promise<T> => {
      const own = begun();
      const answer = await what(own, ...given);
      if (!own.still()) throw elseAtWork();
      return answer;
    };
  const open = (
    own: Own,
    at: Pick<ShelfPlace, "server" | "domain">,
    entryId: string,
    title: string,
  ) =>
    openPageSession({
      client,
      target: { server: at.server, domain: at.domain },
      entryId,
      title,
      store,
      locks,
      principal: own.principal,
      epoch: options.principal === undefined ? own.epoch : null,
      still: own.still,
      reads: options.reads,
      createModel: options.createModel,
      follow: options.follow,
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
  const unsentOf = async (
    { principal }: Own,
    place: Pick<ShelfPlace, "server" | "domain">,
  ): Promise<JournalHead[]> => {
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
  /** The pages of a domain whose pictures are not on its drive yet. */
  const picturesWait = async (
    { principal }: Own,
    { server, domain }: Pick<ShelfPlace, "server" | "domain">,
  ): Promise<ReadonlySet<string>> => {
    if (principal === null) return new Set();
    const owners = await store.pictureOwners(principal).catch((error: unknown) => {
      logShelf(error);
      return [];
    });
    const here = ownerOf(principal, server, domain, "");
    return new Set(owners.flatMap((one) => (one.startsWith(here) ? [one.slice(here.length)] : [])));
  };
  /** The journals of one page. */
  const journalsOf = async (
    { principal }: Own,
    at: ShelfPlace,
    entryId: string,
  ): Promise<KeptJournal[]> => {
    if (principal === null) return [];
    const owner = ownerOf(principal, at.server, at.domain, entryId);
    const heads = (await store.heads(principal)).filter((head) => head.owner === owner);
    const kept = await Promise.all(heads.map(({ id }) => store.read(id)));
    return kept.filter((one) => one !== null && holdsWork(one)) as KeptJournal[];
  };

  async function drives(own: Own): Promise<readonly ShelfPlace[]> {
    if (own.principal === null) return [];
    const { domains } = await client.call("app.domains", {});
    const serverOf = new Map(domains.map(({ domain, server }) => [domain, server]));
    return (await roots()).flatMap(({ domain, drive, writable }) => {
      const server = serverOf.get(domain);
      const held = writable && server !== undefined && drive !== RESERVED_DRIVE;
      return held ? [{ server, domain, drive }] : [];
    });
  }

  async function notebooks(own: Own, place: ShelfPlace): Promise<readonly Notebook[]> {
    const { server, domain, drive } = place;
    try {
      const listed = await own.files(place).list({ drive, path: NOTEBOOKS_FOLDER });
      // A file's own window may not ask for the roots; the drive says no itself, if it must.
      const known = await roots().catch(orNull(logShelf));
      const writable =
        known === null ||
        known.some((root) => root.domain === domain && root.drive === drive && root.writable);
      const found = (listed ?? [])
        .filter((one) => one.dir && one.name !== "assets")
        .map(({ id, name, path }) => ({ server, domain, drive, id, name, path, writable }));
      // One that begins on this device with the first page in it.
      for (const { unborn, place: lies } of await unsentOf(own, place)) {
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

  async function pages(
    own: Own,
    place: ShelfPlace,
    only: Notebook | null,
  ): Promise<readonly PageEntry[]> {
    const { server, domain, drive } = place;
    const all = await notebooks(own, place);
    const [books, unsent] = [only === null ? all : [only], await unsentOf(own, place)];
    const waiting = await picturesWait(own, place);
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
          editedHere(place, file.id, own.principal),
        ),
        revision: head === undefined ? revision : `${revision}+${head.changedMs}`,
        state: head === undefined && !waiting.has(file.id) ? "saved" : "unsaved",
        conflictCopy: isConflictCopy(file.name),
        nodeId: file.node?.lifecycle === "active" ? file.node.id : null,
      };
    };
    try {
      const folders = books.map((one) => one.path);
      // A page laid beside the notebooks is found too.
      if (only === null) folders.push(NOTEBOOKS_FOLDER);
      const listed = await Promise.all(
        folders.map((path) => own.files(place).list({ drive, path })),
      );
      const files = listed
        .flatMap((one) => one ?? [])
        .filter((one) => !one.dir && isPageName(one.name));
      // The computer that meets a page without a node adds it: a tablet has no map to put it on.
      if (books.some((one) => one.writable)) void map.met(place, files);
      const found = files.map(entry);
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

  const noteOf = (
    { server, domain, drive }: ShelfPlace,
    id: string,
    path: string,
    changedMs: number,
    node?: GraphNoteVm["node"],
  ): OrdinaryNote => {
    const title = path.slice(path.lastIndexOf("/") + 1).replace(/\.md$/i, "");
    const note = { server, domain, drive, id, title, path, changedMs };
    return node == null ? note : { ...note, tags: node.tags, nodeId: node.id };
  };

  /** The domains this device has no map of (a phone, a tablet): asked once. */
  const unmapped = new Set<string>();
  /** Last `graph.notes` mark and notes per `(principal, server, domain, drive)` so unchanged polls short-circuit. */
  const mappedCache = new Map<string, { mark: string; notes: OrdinaryNote[] }>();

  /** The drive's Markdown from the device's map; `null` where this device has none. */
  async function mapped(own: Own, place: ShelfPlace): Promise<OrdinaryNote[] | null> {
    if (unmapped.has(place.domain)) return null;
    const cacheKey = `${own.principal}\0${place.server}\0${place.domain}\0${place.drive}`;
    const cached = mappedCache.get(cacheKey);
    const found: OrdinaryNote[] = [];
    const target = { server: place.server, domain: place.domain };
    let after: string | null = null;
    let firstMark: string | null = null;
    try {
      do {
        const known: string | null =
          after === null && cached !== undefined && cached.mark !== "" ? cached.mark : null;
        const page: {
          mark?: string;
          unchanged?: boolean;
          notes: Pick<GraphNoteVm, "entry" | "path" | "changed_ms" | "node">[];
          next?: string | null;
        } = await client.call("graph.notes", {
          target,
          drive: place.drive,
          limit: 2000,
          ...(known === null ? {} : { known }),
          ...(after === null ? {} : { after }),
        });
        const { mark, unchanged, notes, next } = page;
        if (after === null && unchanged === true && cached !== undefined) {
          if (typeof mark === "string" && mark !== "") cached.mark = mark;
          return [...cached.notes];
        }
        if (firstMark === null && typeof mark === "string" && mark !== "") firstMark = mark;
        for (const { entry, path, changed_ms, node } of notes) {
          found.push(noteOf(place, entry, path, changed_ms ?? 0, node));
        }
        after = next ?? null;
      } while (after !== null);
      if (firstMark !== null) {
        mappedCache.set(cacheKey, { mark: firstMark, notes: found });
      } else {
        mappedCache.delete(cacheKey);
      }
      return [...found];
    } catch (error: unknown) {
      const refusal = refusalOf(error);
      if (refusal.kind === "not_held") {
        unmapped.add(place.domain);
        mappedCache.delete(cacheKey);
      } else {
        logShelf(refusal);
      }
      return null;
    }
  }

  async function walked(own: Own, place: ShelfPlace): Promise<OrdinaryNote[]> {
    const found: OrdinaryNote[] = [];
    const folders = ["wiki"];
    for (let at = 0; at < folders.length && at < MOST_FOLDERS; at += 1) {
      const listed = await own.files(place).list({ drive: place.drive, path: folders[at] });
      for (const one of listed ?? []) {
        if (one.dir) folders.push(one.path);
        else if (/\.md$/i.test(one.name))
          found.push(noteOf(place, one.id, one.path, one.changedMs));
      }
    }
    return found;
  }

  async function notes(own: Own, place: ShelfPlace): Promise<readonly OrdinaryNote[]> {
    try {
      const found = (await mapped(own, place)) ?? (await walked(own, place));
      return latestFirst((await options.markPrivate?.(found, place)) ?? found);
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  /** The file's text, fetched if need be; `null` while it cannot be had. */
  async function textOf(own: Own, at: ShelfPlace, entryId: string): Promise<string | null> {
    try {
      await own.files(at).bring(entryId);
      return await own.files(at).text(entryId);
    } catch (error: unknown) {
      logShelf(refusalOf(error));
      return null;
    }
  }

  async function pageText(own: Own, page: PageEntry): Promise<string | null> {
    const id = presentId(page, page.id, own.principal);
    const here = await openedText(page, id, own.principal);
    if (here !== null) return here;
    const kept = await journalsOf(own, page, id).catch(orNull(logShelf));
    if (kept === null || kept.length === 0) return textOf(own, page, id);
    let file: FileText | null = null;
    if (!kept.some(({ head }) => head.unborn || head.gone)) {
      const stat = await own.files(page).stat(id).catch(orNull(logShelf));
      const text = await textOf(own, page, id);
      if (stat !== null && text !== null) file = { ...stat, text };
    }
    return recovered(file, kept)?.text ?? null;
  }

  /** The page without asking the network, not even for a newer one. */
  async function pageHere(
    own: Own,
    page: Pick<PageEntry, "server" | "domain" | "id">,
  ): Promise<string | null> {
    const id = presentId(page, page.id, own.principal);
    const open = await openedText(page, id, own.principal);
    if (open !== null) return open;
    const kept = await journalsOf(own, { ...page, drive: "" }, id).catch(orNull(logShelf));
    // With work that waits here, the page is as it was when that was done.
    const waiting = kept === null ? null : recovered(null, kept);
    if (waiting !== null) return waiting.text;
    try {
      return await own.files(page).text(id);
    } catch (error: unknown) {
      const refusal = refusalOf(error);
      // "Not cached" is an answer, not a failure.
      if (refusal.kind !== "offline") logShelf(refusal);
      return null;
    }
  }

  /** A picture of a page as this device has it: waiting beside its journal, or in the cache. */
  async function pageImage(own: Own, page: PictureOf, src: string): Promise<Blob | null> {
    const name = pictureFile(src);
    if (name === null) return null;
    try {
      const { principal } = own;
      if (principal === null) return null;
      const id = presentId(page, page.id, principal);
      const owner = ownerOf(principal, page.server, page.domain, id);
      const waiting = (await store.pictures(owner)).find((one) => one.src === src);
      if (waiting !== undefined) return waiting.blob;
      const path = `${parentOf(page.path)}/assets`;
      const beside = await own.files(page).list({ drive: page.drive, path });
      const entry = beside?.find((one) => !one.dir && one.name === name);
      if (entry === undefined) return null;
      const bytes = await own.files(page).bytes(entry.id);
      return new Blob([bytes], { type: PICTURE_TYPE[name.slice(name.lastIndexOf(".") + 1)] ?? "" });
    } catch (error: unknown) {
      logShelf(refusalOf(error));
      return null;
    }
  }

  async function createNotebook(own: Own, place: ShelfPlace, typed: string): Promise<Notebook> {
    const name = named(typed);
    const there = await notebooks(own, place);
    if (there.some((one) => foldName(one.name) === foldName(name))) throw taken();
    const path = `${NOTEBOOKS_FOLDER}/${name}`;
    try {
      const id = await own.files(place).folder(place.drive, path);
      usedIn(place, path);
      pagesChanged();
      const { server, domain, drive } = place;
      return { server, domain, drive, id, name, path, writable: true };
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  /** The names in `folder`, those that wait on this device too. */
  async function namesIn(own: Own, place: ShelfPlace, folder: string): Promise<Set<string>> {
    const listed = await own.files(place).list({ drive: place.drive, path: folder });
    const waiting = (await unsentOf(own, place)).flatMap(({ unborn, place: lies }) =>
      unborn && lies?.drive === place.drive && parentOf(lies.path) === folder
        ? [lies.path.slice(folder.length + 1)]
        : [],
    );
    return new Set([...(listed ?? []).map((one) => one.name), ...waiting].map(foldName));
  }

  /** Puts a new page on this device, and lets its session take it to the drive. */
  async function begin(
    own: Own,
    place: ShelfPlace,
    folder: string,
    title: string,
    text: string,
    pictures: readonly { src: string; blob: Blob }[] = [],
  ): Promise<PageEntry> {
    const { server, domain, drive } = place;
    const { principal } = own;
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
    if (!own.still()) throw elseAtWork();
    // With its pictures in one step, and nobody's yet: the session that opens it below takes it over.
    await store.write({
      heads: [head],
      texts: [{ id: head.id, text, revision: null, ahead: false, erased: {} }],
      pictures: pictures.map((one) => ({ owner, ...one })),
    });
    usedIn(place, folder);
    // The session makes the file; nobody waits for it, and whoever opens the page has the same one.
    const session = await open(own, place, id, title);
    void session.made
      .then(() => {
        pagesChanged();
        return session.close();
      })
      .catch(logShelf);
    pagesChanged();
    const notebook = (await notebooks(own, place)).find((one) => one.path === folder) ?? null;
    const made = { server, domain, drive, id, title, notebook, path, changedMs };
    return { ...made, revision: `journal:${changedMs}`, state: "unsaved", conflictCopy: false };
  }

  /** The folder a new page goes to where none was chosen. */
  async function folderFor(own: Own, place: ShelfPlace): Promise<string> {
    const books = (await notebooks(own, place)).filter((one) => one.writable);
    const last = recall(`notebook.${placeKey(place)}`);
    if (books.some((one) => one.path === last) && last !== null) return last;
    if (books.length === 0) return `${NOTEBOOKS_FOLDER}/${FIRST_NOTEBOOK}`;
    const latest = (await pages(own, place, null)).find((one) => one.notebook?.writable === true);
    return latest?.notebook?.path ?? books[0].path;
  }

  async function createPage(
    own: Own,
    place: ShelfPlace,
    notebook: Notebook | null,
    template?: PageTemplate,
    called?: string,
  ): Promise<PageEntry> {
    try {
      const folder = notebook?.path ?? (await folderFor(own, place));
      const names = await namesIn(own, place, folder);
      const title = called === undefined ? untitled(names) : numbered(named(called), names);
      const ruling =
        template ??
        (recall(`ruling.${placeKey(place)}|${folder}`) as PageTemplate | null) ??
        FIRST_TEMPLATE;
      if (template !== undefined) ruledAs(place, folder, template);
      const newText = options.newText ?? (await import("../format")).newPageText;
      return await begin(own, place, folder, title, newText({ title, template: ruling }));
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  /** The pictures of a page, as this device has them of `page`. */
  async function picturesOf(own: Own, page: PictureOf, model: PageModel) {
    const named = new Set(
      [...model.doc.elements.values()].flatMap((one) => (one.type === "image" ? [one.src] : [])),
    );
    const found: { src: string; blob: Blob }[] = [];
    for (const src of named) {
      const blob = await pageImage(own, page, src);
      if (blob !== null) found.push({ src, blob });
    }
    return found;
  }

  async function saveCopy(
    own: Own,
    session: PageSession,
    place: ShelfPlace,
    title: string,
  ): Promise<PageEntry | null> {
    try {
      const opened = session as Partial<OpenedPage>;
      // It is theirs whose page it is, and the dialog may outlive their stay.
      if (opened.still?.() === false) throw elseAtWork();
      const held = (await drives(own)).filter(
        ({ server, domain }) => server === place.server && domain === place.domain,
      );
      const to = held.find((one) => one.drive === place.drive) ?? held[0];
      if (to === undefined) return null;
      const lies = opened.place ?? null;
      const beside = lies !== null && lies.drive === to.drive;
      const folder = beside ? parentOf(lies.path) : await folderFor(own, to);
      const name = numbered(named(title), await namesIn(own, to, folder));
      const text = copyOf(session.model.text, name);
      const pictures =
        lies === null || opened.entryId === undefined
          ? []
          : await picturesOf(
              own,
              { ...place, drive: lies.drive, id: opened.entryId, path: lies.path },
              session.model,
            );
      return await begin(own, to, folder, name, text, pictures);
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  async function renameNotebook(own: Own, book: Notebook, typed: string): Promise<void> {
    const name = named(typed);
    if (name === book.name) return;
    const others = (await notebooks(own, book)).filter((one) => one.path !== book.path);
    if (others.some((one) => foldName(one.name) === foldName(name))) throw taken();
    const path = `${NOTEBOOKS_FOLDER}/${name}`;
    await own.files(book).move(book.id, book.drive, path);
    if (recall(`notebook.${placeKey(book)}`) === book.path) usedIn(book, path);
    const ruling = recall(`ruling.${placeKey(book)}|${book.path}`) as PageTemplate | null;
    if (ruling !== null) ruledAs(book, path, ruling);
  }

  async function renamePage(
    own: Own,
    page: PageEntry,
    typed: string,
    seen: PageNames | undefined,
  ): Promise<PageNames | null> {
    const name = named(typed);
    const file = `${name}${PAGE_SUFFIX}`;
    const now = page.path.slice(page.path.lastIndexOf("/") + 1);
    if (file === now && seen === undefined) return null;
    const names = await namesIn(own, page, parentOf(page.path));
    // Its own names are not taken by somebody else.
    names.delete(foldName(now));
    if (seen?.file != null) names.delete(foldName(seen.file));
    if (names.has(foldName(file))) throw taken();
    const session = await open(own, page, page.id, page.title);
    try {
      return await session.rename(file, name, seen ?? { title: null, file: now });
    } finally {
      void session.close().catch(logShelf);
    }
  }

  async function remove(own: Own, page: PageEntry): Promise<void> {
    try {
      const id = presentId(page, page.id, own.principal);
      const heads = (await unsentOf(own, page)).filter((head) => head.entryId === id);
      // What the device's queue holds cannot be called back: the page would come again.
      if (heads.some((one) => !one.gone && one.handed.some(({ how }) => how === "waiting"))) {
        throw new ShelfFailure("offline", "This needs a connection.");
      }
      if (!heads.some(({ unborn, gone }) => unborn || gone)) await own.files(page).remove(id);
      const session = await open(own, page, id, page.title).catch(orNull(logShelf));
      if (session !== null) {
        await session.discard();
        // Its file was being made just then.
        if (session.entryId !== id) await own.files(page).remove(session.entryId);
        void session.close().catch(logShelf);
      }
      pagesChanged();
    } catch (error: unknown) {
      throw failure(error);
    }
  }

  return {
    drives: () =>
      act(drives)().catch((error: unknown) => {
        logShelf(error);
        return [];
      }),
    notebooks: act(notebooks),
    pages: act(pages),
    notes: act(notes),
    pageText: act(pageText),
    pageImage: act(pageImage),
    pageHere: act(pageHere),
    noteText: act((own, note: OrdinaryNote) => textOf(own, note, note.id)),
    createNotebook: act(createNotebook),
    createPage: act(createPage),
    saveCopy: act(saveCopy),
    rename: act(async (own, item: PageEntry | Notebook, name: string, seen?: PageNames) => {
      try {
        let now: PageNames | null = null;
        if ("title" in item) now = await renamePage(own, item, name, seen);
        else await renameNotebook(own, item, name);
        pagesChanged();
        return now;
      } catch (error: unknown) {
        throw failure(error);
      }
    }),
    remove: act(remove),
    async open(page) {
      const session = await open(begun(), page, page.id, page.title);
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
    watchLink: ({ domain }, told) =>
      (options.follow ?? followStatus)((linked) => told(linked(domain) !== false)),
    legacyWork: () =>
      listLegacyWork(store, begun().principal).catch((error: unknown) => {
        logShelf(error);
        return [];
      }),
    adoptLegacy: (owner) => adoptLegacyWork(store, locks, owner, options.principal),
    discardLegacy: (owner) => discardLegacyWork(store, locks, owner, options.principal),
    ...(options.principal === undefined
      ? {
          mirrorStatus: principalMirrorStatus,
          retryMirrors: retryPrincipalMirrors,
        }
      : {}),
    subscribe(listener) {
      let wasInFront = isWindowInFront();
      const look = () => {
        if (!isWindowInFront()) return;
        listener();
      };
      const onFront = () => {
        const nowInFront = isWindowInFront();
        if (nowInFront === wasInFront) return;
        wasInFront = nowInFront;
        if (nowInFront) listener();
      };
      const timer = setInterval(look, SHELF_LOOK_MS);
      const stop = onPagesChanged(listener);
      // A device binds its domains a while after it starts, or when it is paired.
      const stopDomains = onDomainsMoved(listener);
      // Another account has another shelf.
      const stopPrincipal = onPrincipal(listener);
      const stopMirror =
        options.principal === undefined ? onPrincipalMirrorStatus(() => listener()) : () => {};
      const stopFront = onWindowInFront(onFront);
      return () => {
        clearInterval(timer);
        stop();
        stopPrincipal();
        stopMirror();
        stopDomains();
        stopFront();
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
