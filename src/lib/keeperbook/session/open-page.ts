/** The pages open in this window: one session for each, found again by whoever opens the page once more. */
import { parsePage } from "../format";
import { nextOrder, type Orphan, orphansOf } from "./journal";
import { type JournalHead, journalLocks, journalStore, ownerOf } from "./journal-store";
import {
  type DomainTarget,
  type FileEntry,
  type FileRefusal,
  pageFiles,
  refusalOf,
} from "./page-files";
import {
  logPage,
  type OpenedPage,
  type Opening,
  orNull,
  Page,
  type PageSessionOptions,
  type Trouble,
} from "./page-session";
import { onPrincipal, principalNow } from "./principal";
import { type FileText, goneSince, recovered, unlanded } from "./recover";
import { type OpenFailureKind, PageOpenFailure } from "./sentences";

/** A page is closed this long after its last user left: one that comes right back finds it open. */
export const LINGER_MS = 300;
/** How often a page that could be saved nowhere is asked again whether it may end. */
const HELD_MS = 5_000;

interface Shared {
  readonly principal: string;
  readonly target: DomainTarget;
  readonly opening: Promise<Page>;
  /** Once it is open. */
  page: Page | null;
  users: number;
  /** Set while it closes. */
  ending: Promise<void> | null;
  /** The close that waits for somebody who comes right back; called, it goes on. */
  linger: (() => void) | null;
}

/** The pages open here, by whose they are and what they are: a page opened twice is one session. */
const open = new Map<string, Shared>();
const changed = new Set<() => void>();
/** The entry the drive gave a page that began here, by the key it had: an older handle finds it. */
const became = new Map<string, string>();
/** When a page was last written on in this window's sight: a file's own date comes after its live text. */
const edited = new Map<string, number>();

const keyOf = (principal: string | null, target: DomainTarget, entryId: string): string =>
  ownerOf(principal ?? "", target.server, target.domain, entryId);

/** The entry a page has now: of one that began here, the one the drive gave it since. */
export const presentId = (
  target: DomainTarget,
  entryId: string,
  principal: string | null = principalNow(),
): string => became.get(keyOf(principal, target, entryId)) ?? entryId;

/** Tells the shelf that a page of this window changed what the shelf shows. */
export function pagesChanged(): void {
  for (const listener of [...changed]) listener();
}

export function onPagesChanged(listener: () => void): () => void {
  changed.add(listener);
  return () => changed.delete(listener);
}

const OPEN_FAILURE: Record<FileRefusal["kind"], OpenFailureKind> = {
  offline: "not_here",
  not_held: "not_held",
  gone: "gone",
  forbidden: "forbidden",
  too_large: "too_large",
  not_text: "not_text",
  changed: "failed",
  exists: "failed",
  not_understood: "failed",
  other: "failed",
};
/** What a page that only this device has says of its file. */
const TROUBLE: Partial<Record<FileRefusal["kind"], Trouble>> = {
  gone: "gone",
  forbidden: "lost",
  not_held: "not_held",
};

async function openPage(
  options: PageSessionOptions,
  principal: string,
  onEntry: (entryId: string) => void,
): Promise<Page> {
  const { client, target, entryId } = options;
  const { store = journalStore(), locks = journalLocks() } = options;
  const files = pageFiles(client, target, options.reads);
  const createModel = options.createModel ?? (await import("../page-model")).createPageModel;
  // A name of its own for every time a page is opened: another window finds what this one left behind.
  const writer = crypto.randomUUID();
  const release = await locks.hold(writer);
  let orphans: Orphan[] = [];
  try {
    const owner = ownerOf(principal, target.server, target.domain, entryId);
    let unread = false;
    orphans = await orphansOf(store, locks, owner, principal).catch((error: unknown): Orphan[] => {
      logPage(error);
      // Shown without it, and said so; the page looks for it again by itself.
      unread = true;
      return [];
    });
    const order = await nextOrder(store, owner, principal);
    const begun = orphans.find(({ head }) => head.unborn)?.head;
    let file: FileText | null = null;
    let stat: FileEntry | null = null;
    let refusal: FileRefusal | null = null;
    // What this device named itself is on no drive.
    if (begun === undefined || !entryId.startsWith("new-")) {
      try {
        await files.bring(entryId);
        stat = await files.stat(entryId);
        const { revision, contentId } = stat;
        file = { revision, contentId, text: await files.text(entryId) };
        orphans = await unlanded(files, entryId, orphans);
      } catch (error: unknown) {
        refusal = refusalOf(error);
      }
    }
    const kind = refusal?.kind ?? "other";
    // The window reads a file by itself; the operations of its drive are the core's, and may not be there.
    const still =
      kind === "not_held" && orphans.length === 0
        ? await files.text(entryId).catch(orNull(logPage))
        : null;
    const gone =
      file === null
        ? {}
        : await goneSince(
            files,
            entryId,
            file,
            orphans.map(({ text }) => text),
          );
    const now =
      still === null
        ? recovered(file, orphans, gone)
        : { text: still, revision: null, ahead: false, erased: {} };
    // What was written here is shown whatever became of the file.
    if (now === null) throw new PageOpenFailure(OPEN_FAILURE[kind]);
    const unborn = begun !== undefined && file === null;
    const last = orphans[orphans.length - 1]?.head;
    const model = createModel(now.text);
    const opening: Opening = {
      ...now,
      model,
      file,
      unborn,
      mark: begun?.mark ?? parsePage(now.text).bands[0].id,
      place: stat ?? begun?.place ?? last?.place ?? null,
      trouble: file !== null || unborn || still !== null ? null : (TROUBLE[kind] ?? null),
      offline: file === null && kind === "offline",
      still: still !== null,
      unread,
      order,
      orphans,
    };
    const parts = { principal, store, locks, files, writer, release };
    return new Page(options, parts, opening, onEntry);
  } catch (error: unknown) {
    for (const one of orphans) one.release();
    release();
    throw error;
  }
}

let watching = false;
/** Nobody sees or sends another account's pages: whatever is open ends here, its journal stays. */
function watchPrincipal(): void {
  if (watching) return;
  watching = true;
  onPrincipal((principal) => {
    for (const [key, shared] of [...open]) {
      if (shared.principal === principal) continue;
      open.delete(key);
      void shared.opening.then((page) => page.suspend()).catch(logPage);
    }
    pagesChanged();
  });
}

function begin(options: PageSessionOptions, principal: string, key: string): Shared {
  const moved = (entryId: string) => {
    // A copy: what is put into the map while it is walked would be walked too.
    for (const [from, shared] of [...open]) {
      if (shared !== mine) continue;
      open.delete(from);
      open.set(keyOf(principal, options.target, entryId), mine);
      became.set(from, entryId);
    }
    pagesChanged();
  };
  const mine: Shared = {
    principal,
    target: options.target,
    opening: openPage(options, principal, moved),
    page: null,
    users: 0,
    ending: null,
    linger: null,
  };
  open.set(key, mine);
  mine.opening.then(
    (page) => {
      mine.page = page;
    },
    // Whoever asked for it is told.
    () => forget(mine),
  );
  return mine;
}

function forget(shared: Shared): void {
  for (const [at, one] of open) if (one === shared) open.delete(at);
}

/** Ends a page nobody uses. One whose work neither drive nor device took goes on, and is found on the shelf. */
async function end(shared: Shared): Promise<void> {
  const page = await shared.opening;
  const at = keyOf(shared.principal, shared.target, page.entryId);
  edited.set(at, Math.max(page.editedMs, edited.get(at) ?? 0));
  const over = await page.close();
  if (over) forget(shared);
  else {
    setTimeout(() => {
      if (shared.users === 0 && shared.ending === null) endSoon(shared);
    }, HELD_MS);
  }
  pagesChanged();
}

function endSoon(shared: Shared): Promise<void> {
  shared.ending = end(shared)
    .catch(logPage)
    .finally(() => {
      shared.ending = null;
    });
  return shared.ending;
}

/**
 * Opens the page `entryId`: from its file, with what this device kept of it unsent, live as soon as
 * the server answers. Resolves before that, and never waits for a connection a journal can do without.
 *
 * @throws {PageOpenFailure} with a sentence for the person, when there is nothing to show.
 */
export async function openPageSession(asked: PageSessionOptions): Promise<OpenedPage> {
  watchPrincipal();
  const principal = asked.principal === undefined ? principalNow() : asked.principal;
  // Nobody is signed in: nothing is read, shown or sent.
  if (principal === null) throw new PageOpenFailure("not_held");
  const options = { ...asked, entryId: presentId(asked.target, asked.entryId, principal) };
  const key = keyOf(principal, options.target, options.entryId);
  let shared = open.get(key);
  while (shared?.ending != null) {
    // Its last strokes go to the journal first: two sessions never write one page at once.
    await shared.ending;
    shared = open.get(key);
  }
  const mine = shared ?? begin(options, principal, key);
  mine.users += 1;
  // Whoever left it is not kept waiting for the end that does not come now.
  mine.linger?.();
  let page: Page;
  try {
    page = await mine.opening;
  } catch (error: unknown) {
    mine.users -= 1;
    throw error;
  }
  let leaving: Promise<void> | null = null;
  return {
    get entryId() {
      return page.entryId;
    },
    made: page.made,
    model: page.model,
    get state() {
      return page.state;
    },
    subscribe: (listener) => page.subscribe(listener),
    touch: (elementId) => page.touch(elementId),
    imageUrl: (src) => page.imageUrl(src),
    addImage: (file) => page.addImage(file),
    picture: (src) => page.picture(src),
    flush: () => page.flush(),
    retry: () => page.retry(),
    get place() {
      return page.place;
    },
    get isQueued() {
      return page.isQueued;
    },
    rename: (fileName, title) => page.rename(fileName, title),
    discard: () => page.discard(),
    close() {
      leaving ??= (async () => {
        mine.users -= 1;
        await page.flush();
        if (mine.users > 0) return;
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, LINGER_MS);
          const before = mine.linger;
          mine.linger = () => {
            clearTimeout(timer);
            before?.();
            resolve();
          };
        });
        if (mine.users > 0) return;
        await (mine.ending ?? endSoon(mine));
      })();
      return leaving;
    },
  };
}

/** The page, if it is open in this window: for whoever wants its text as it is now. */
export async function openedText(
  target: DomainTarget,
  entryId: string,
  principal: string | null = principalNow(),
): Promise<string | null> {
  const shared = open.get(keyOf(principal, target, entryId));
  if (shared === undefined) return null;
  const page = await shared.opening.catch(orNull(logPage));
  return page?.model.text ?? null;
}

/** The pages of this window with work the drive may lack, those too that this device could not keep. */
export function unsentHere(principal: string | null = principalNow()): JournalHead[] {
  return [...open.values()].flatMap(({ page, principal: whose }) =>
    page !== null && whose === principal && page.hasUnsent ? [page.journal.head] : [],
  );
}

/** The pages open here whose work is with the others, though a journal may still wait for the file to have it. */
export function sentHere(principal: string | null = principalNow()): Set<string> {
  const sent = [...open.values()].flatMap(({ page, principal: whose }) =>
    page !== null && whose === principal && !page.hasUnsent ? [page.journal.head.entryId] : [],
  );
  return new Set(sent);
}

/** When this window last saw the page written on; 0 for never. */
export const editedHere = (
  target: DomainTarget,
  entryId: string,
  principal: string | null = principalNow(),
): number => edited.get(keyOf(principal, target, entryId)) ?? 0;

/** Whether the page is open in this window. */
export const isPageOpen = (
  target: DomainTarget,
  entryId: string,
  principal: string | null = principalNow(),
): boolean => open.has(keyOf(principal, target, entryId));
