/** The pages open in this window: one session for each, found again by whoever opens the page once more. */
import { writesWhenAsked } from "@/lib/draft-writes";
import { parsePage } from "../format";
import { finishAll } from "../in-hand";
import type { PageSessionState } from "../types";
import { type Orphan, orphansOf } from "./journal";
import { type JournalHead, journalLocks, journalStore, ownerOf } from "./journal-store";
import { type DomainTarget, type FileEntry, FileRefusal, pageFiles, refusalOf } from "./page-files";
import {
  logPage,
  type OpenedPage,
  type Opening,
  orNull,
  Page,
  type PageSessionOptions,
  type Trouble,
} from "./page-session";
import { onOwnerChange, ownerNow, principalEpoch, principalNow } from "./principal";
import { type FileText, goneSince, recovered, unlanded } from "./recover";
import { type OpenFailureKind, PageOpenFailure } from "./sentences";
import { readingModel } from "./watched-model";

/** A page is closed this long after its last user left: one that comes right back finds it open. */
export const LINGER_MS = 300;
/** How often a page that could be saved nowhere is asked again whether it may end. */
const HELD_MS = 5_000;

interface Shared {
  readonly principal: string;
  /** Ownership generation when opened with the app's own principal; `null` for explicit test overrides. */
  readonly epoch: number | null;
  /** Whether the owner that opened this shared session is still current. */
  readonly still: () => boolean;
  readonly target: DomainTarget;
  readonly opening: Promise<Page>;
  /** Once it is open. */
  page: Page | null;
  users: number;
  /** Set while it closes. */
  ending: Promise<void> | null;
  /** The close that waits for somebody who comes right back; called, it goes on. */
  linger: (() => void) | null;
  /** Retired because the principal changed or the HQ credential rotated. */
  retired: boolean;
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
  outdated: "failed",
  not_understood: "failed",
  other: "failed",
};
/** What a page that only this device has says of its file. */
const TROUBLE: Partial<Record<FileRefusal["kind"], Trouble>> = {
  gone: "gone",
  forbidden: "lost",
  not_held: "not_held",
};

/** How a page is asked for. */
export interface PageAsked extends PageSessionOptions {
  /** Whether `principal` is at work still, without having left meanwhile; the app's own account tells, unless given. */
  readonly still?: () => boolean;
  /** Ownership generation captured by the caller's `ownerNow()`, when passing `principal`/`still` explicitly. */
  readonly epoch?: number | null;
  /** Opened to send what waits, not to be looked at: it is closed at once, nobody comes right back to it. */
  readonly passing?: boolean;
}

async function openPage(
  options: PageSessionOptions & { readonly still: () => boolean },
  principal: string,
  onEntry: (entryId: string) => void,
  /** Told in the very step in which the page takes over what was set aside. */
  onOpen: (page: Page) => void,
): Promise<Page> {
  const { client, target, entryId } = options;
  const { store = journalStore(), locks = journalLocks() } = options;
  const files = pageFiles(client, target, options.reads, options.still);
  const createModel = options.createModel ?? (await import("../page-model")).createPageModel;
  // A name of its own for every time a page is opened: another window finds what this one left behind.
  const writer = crypto.randomUUID();
  const release = await locks.hold(writer);
  let orphans: Orphan[] = [];
  /** Work of theirs that no disk took: it goes with the others, or is among them by now. */
  let left: Orphan | null = null;
  const owner = ownerOf(principal, target.server, target.domain, entryId);
  const waits = aside.get(owner);
  try {
    let unread = false;
    if (waits !== undefined) {
      takenUp.add(waits);
      if (await waits.keep()) isOver(owner, waits);
      else ({ left } = waits);
    }
    orphans = await orphansOf(store, locks, owner, principal).catch((error: unknown): Orphan[] => {
      logPage(error);
      // Shown without it, and said so; the page looks for it again by itself.
      unread = true;
      return [];
    });
    if (left !== null) orphans.push(left);
    const begun = orphans.find(({ head }) => head.unborn)?.head;
    let file: FileText | null = null;
    let stat: FileEntry | null = null;
    let refusal: FileRefusal | null = null;
    /** Read, and nobody can say whether it has what was put here: the page is shown as this device left it, and asks on. */
    let untold: FileText | null = null;
    // What this device named itself is on no drive.
    if (begun === undefined || !entryId.startsWith("new-")) {
      try {
        // Its refusal names no reason; the drive's own answer, which also needs the file here, does.
        await files.bring(entryId).catch(logPage);
        stat = await files.stat(entryId);
        const { revision, contentId } = stat;
        const text = await files.text(entryId);
        const left = await unlanded(files, entryId, orphans);
        if (left === null) untold = { revision, contentId, text };
        else [file, orphans] = [{ revision, contentId, text }, left];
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
        ? (recovered(file, orphans, gone) ?? recovered(untold, orphans, gone))
        : { text: still, revision: null, ahead: false, erased: {} };
    // What was written here is shown whatever became of the file.
    if (now === null) throw new PageOpenFailure(unread ? "unread" : OPEN_FAILURE[kind]);
    const unborn = begun !== undefined && file === null && untold === null;
    const last = orphans[orphans.length - 1]?.head;
    const model = createModel(now.text);
    const opening: Opening = {
      ...now,
      model,
      file,
      unborn,
      mark: begun?.mark ?? parsePage(now.text).bands[0].id,
      place: stat ?? begun?.place ?? last?.place ?? null,
      trouble: stat !== null || unborn || still !== null ? null : (TROUBLE[kind] ?? null),
      offline: file === null && kind === "offline",
      still: still !== null,
      unread,
      orphans,
    };
    // Somebody else is at work by now: nothing is shown, and what was found stays where it is.
    if (!options.still()) throw new PageOpenFailure("not_held");
    const parts = { principal, store, locks, files, writer, release };
    const page = new Page(options, parts, opening, onEntry);
    onOpen(page);
    if (waits !== undefined) isOver(owner, waits);
    return page;
  } catch (error: unknown) {
    // What waits in memory stays with its page there.
    for (const one of orphans) if (one.release !== left?.release) one.release();
    release();
    throw error;
  } finally {
    if (waits !== undefined) takenUp.delete(waits);
  }
}

/** Pages whose person left before any disk took their work: in memory, for the same person alone (INV-1, INV-2). */
const aside = new Map<string, Page>();
/**
 * Those of them that somebody opens this moment. Their work is in that one's hands: written down by itself now, its name would be
 * let go, and another window would take up the same work.
 */
const takenUp = new Set<Page>();
/** In-flight retirements by page key so a replacement opener waits for old orphan locks to release. */
const retiring = new Map<string, Promise<void>>();

function setAside(page: Page): void {
  const { owner } = page.journal.head;
  aside.set(owner, page);
  const look = async (): Promise<void> => {
    if (!(await isAsideNoMore(owner, page))) setTimeout(() => void look().catch(logPage), HELD_MS);
  };
  void look().catch(logPage);
}

/** The disk or an open page has all of `page`: it is set aside no more. */
function isOver(owner: string, page: Page): void {
  if (aside.get(owner) === page) aside.delete(owner);
}

/** Has the disk take a page that was set aside, unless somebody takes it up; whether it is over with it. */
async function isAsideNoMore(owner: string, page: Page): Promise<boolean> {
  if (aside.get(owner) !== page) return true;
  if (takenUp.has(page) || !(await page.keep())) return false;
  isOver(owner, page);
  return true;
}

function retireShared(key: string, shared: Shared): void {
  if (shared.retired) return;
  shared.retired = true;
  shared.linger?.();
  if (open.get(key) === shared) open.delete(key);
  else forget(shared);
  let done: Promise<void>;
  if (shared.page !== null) {
    const page = shared.page;
    // Put the suspended page in `aside` synchronously so an immediate reopen after credential
    // rotation always awaits `page.keep()` and releases its lock before `orphansOf`.
    const ended = page.suspend();
    setAside(page);
    done = ended.catch(logPage);
  } else {
    done = shared.opening
      .then(
        (page) => {
          const ended = page.suspend();
          setAside(page);
          return ended;
        },
        () => {
          // The superseded open threw and released its own writer and orphan locks.
        },
      )
      .catch(logPage);
  }
  const previous = retiring.get(key);
  const settled = (previous ? previous.then(() => done) : done).finally(() => {
    if (retiring.get(key) === settled) retiring.delete(key);
  });
  retiring.set(key, settled);
}

let watching = false;
/**
 * Nobody sees or sends another account's pages, and a credential rotation retires open sessions so
 * they reopen cleanly under the new `Owner` generation: whatever is open suspends here while its
 * journal stays intact under the same key.
 */
function watchPrincipal(): void {
  if (watching) return;
  watching = true;
  writesWhenAsked(keepAll, () => onlyHere().map(({ model }) => ({ key: model, kind: "page" })));
  onOwnerChange(() => {
    const principal = principalNow();
    const epoch = principalEpoch();
    for (const [key, shared] of [...open]) {
      const current =
        shared.principal === principal &&
        (shared.epoch === null || shared.epoch === epoch) &&
        shared.still();
      if (current) continue;
      retireShared(key, shared);
    }
    pagesChanged();
  });
}

function begin(
  options: PageSessionOptions & { still: () => boolean },
  principal: string,
  epoch: number | null,
  key: string,
): Shared {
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
    epoch,
    still: options.still,
    target: options.target,
    opening: openPage(options, principal, moved, (page) => {
      mine.page = page;
    }),
    page: null,
    users: 0,
    ending: null,
    linger: null,
    retired: false,
  };
  open.set(key, mine);
  // Whoever asked for it is told.
  mine.opening.catch(() => forget(mine));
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

/** The state as somebody hears it who may only read here, whatever others may on the same page. */
const asRead = (state: PageSessionState): PageSessionState =>
  state.writable
    ? { ...state, save: "read_only", writable: false, notice: null, message: null }
    : state;
const mayOnlyRead = () =>
  Promise.reject(new FileRefusal("forbidden", "this page is only read here"));

/**
 * Opens the page `entryId`: from its file, with what this device kept of it unsent, live as soon as
 * the server answers. Resolves before that, and never waits for a connection a journal can do without.
 *
 * @throws {PageOpenFailure} with a sentence for the person, when there is nothing to show.
 */
export async function openPageSession(asked: PageAsked): Promise<OpenedPage> {
  watchPrincipal();
  const owner = ownerNow();
  const principal = asked.principal === undefined ? owner.principal : asked.principal;
  const epoch =
    asked.epoch !== undefined ? asked.epoch : asked.principal === undefined ? owner.epoch : null;
  const still = asked.still ?? (asked.principal === undefined ? owner.still : () => true);
  // Nobody is signed in: nothing is read, shown or sent.
  if (principal === null || !still()) throw new PageOpenFailure("not_held");
  const entryId = presentId(asked.target, asked.entryId, principal);
  const options = { ...asked, entryId, still };
  const key = keyOf(principal, options.target, options.entryId);
  const isStale = (one: Shared): boolean =>
    !one.still() || (one.epoch !== null && epoch !== null && one.epoch !== epoch);
  let shared: Shared | undefined;
  for (;;) {
    const pendingRetirement = retiring.get(key);
    if (pendingRetirement !== undefined) {
      // Wait for any superseded in-flight opening to settle and release its orphan writer locks.
      await pendingRetirement;
      if (!still()) throw new PageOpenFailure("not_held");
      continue;
    }
    shared = open.get(key);
    if (shared !== undefined && isStale(shared)) {
      retireShared(key, shared);
      continue;
    }
    if (shared?.ending != null) {
      // Its last strokes go to the journal first: two sessions never write one page at once.
      await shared.ending;
      if (!still()) throw new PageOpenFailure("not_held");
      continue;
    }
    break;
  }
  const mine = shared ?? begin(options, principal, epoch, key);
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
  if (!still()) throw new PageOpenFailure("not_held");
  // What only passes by to send says nothing to anybody.
  if (asked.passing !== true) page.followLink(options.follow);
  const reads = asked.readOnly === true;
  if (!reads) page.admitWriter();
  let [told, read] = [page.state, asRead(page.state)];
  /** The same object as long as the page tells the same. */
  const readState = (): PageSessionState => {
    if (page.state !== told) [told, read] = [page.state, asRead(page.state)];
    return read;
  };
  let leaving: Promise<void> | null = null;
  return {
    still,
    get entryId() {
      return page.entryId;
    },
    made: page.made,
    model: reads ? readingModel(page.model) : page.model,
    get state() {
      return reads ? readState() : page.state;
    },
    subscribe: (listener) => page.subscribe(reads ? () => listener(readState()) : listener),
    touch: (elementId) => page.touch(elementId),
    imageUrl: (src) => page.imageUrl(src),
    addImage: reads ? mayOnlyRead : (file) => page.addImage(file),
    picture: (src) => page.picture(src),
    flush: () => page.flush(),
    retry: () => page.retry(),
    get place() {
      return page.place;
    },
    get isQueued() {
      return page.isQueued;
    },
    rename: reads ? mayOnlyRead : (fileName, title, seen) => page.rename(fileName, title, seen),
    discard: reads ? mayOnlyRead : () => page.discard(),
    close() {
      leaving ??= (async () => {
        mine.users -= 1;
        await page.flush();
        if (mine.users > 0 || mine.retired) return;
        if (asked.passing === true) return void (await (mine.ending ?? endSoon(mine)));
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
  const here = [...open.values()].flatMap(({ page, principal: whose }) =>
    page !== null && whose === principal && page.hasUnsent ? [page.journal.head] : [],
  );
  const left = [...aside.values()].map((page) => page.journal.head);
  return [...here, ...left.filter((head) => head.principal === principal)];
}

/** The pages with work that is neither on this device's disk nor with the others. */
const onlyHere = (): Page[] => [
  ...aside.values(),
  ...[...open.values()].flatMap(({ page }) =>
    page === null || !page.hasUnsent || page.journal.kept ? [] : [page],
  ),
];

/** Whether this window may go: all that was written in it is on this device's disk or with the others. */
export const mayGo = (): boolean => onlyHere().length === 0;

/**
 * keeper quits or locks: what is in hand goes on its page, and every page of this window on the device's disk, also what the disk
 * refused before. Whether nothing would be lost if the window went now.
 */
export async function keepAll(): Promise<boolean> {
  const finished = finishAll();
  const written = () =>
    Promise.all([
      ...[...open.values()].map(({ page }) => page?.written()),
      ...[...aside].map(([owner, page]) => isAsideNoMore(owner, page)),
    ]);
  // Not after what is in hand: a picture takes its time, and the ink is safe without it.
  await written();
  const had = await finished;
  await written();
  return had && mayGo();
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
