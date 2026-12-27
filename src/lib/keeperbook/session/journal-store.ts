/**
 * Where a page's unsent work lies on this device: IndexedDB, since the app's one store of drafts
 * (`leaf-drafts.ts`) lives in memory and ends with the window, and `localStorage` is small. Every change is one
 * transaction with strict durability: all of it is on the disk, or none.
 */
import { logFailure } from "@/lib/failure";
import type { Erased, PageAct } from "../acts";
import { HEADS, JOURNAL_NAME, PICTURES } from "../waits";
import { inOrder } from "./journal-order";

/** Where a page lies on its drive, or is to be made. */
export interface PageLies {
  readonly drive: string;
  readonly path: string;
}

/** Bytes given away that nobody has confirmed yet: the acts after `since`, up to and with `g`, are in them. */
export interface Handed {
  readonly g: number;
  /** Not 0 where a journal took over another one: what its window gave away held nothing of the others. */
  readonly since: number;
  /** What the drive calls them; `null` while its answer is out, or was lost. */
  readonly contentId: string | null;
  /** What this device reckoned from the bytes before they went: it is found by that though the answer was lost. */
  readonly digest?: string | null;
  /** `sending`: no answer. `waiting`: this device or a person still has to let them go. */
  readonly how: "sending" | "waiting";
}

export interface Given {
  /** `null` stands for one nobody could name. */
  readonly opening: string | null;
  readonly since: number;
  readonly g: number;
}

/** One window's journal of one page of one account. */
export interface JournalHead {
  readonly id: string;
  readonly owner: string;
  readonly principal: string;
  readonly server: string;
  readonly domain: string;
  /** The page's entry, or the id this device gave a page the drive has not made yet. */
  readonly entryId: string;
  readonly writer: string;
  readonly title: string;
  /** The last place known; a deleted page keeps it. */
  readonly place: PageLies | null;
  /** The drive has no file of it yet. */
  readonly unborn: boolean;
  /** The file was deleted: the kept text is all there is of the page. */
  readonly gone: boolean;
  /** The first row the page was made with: how its own file is known, whoever wrote in it since. */
  readonly mark: string | null;
  readonly handed: readonly Handed[];
  /** Acts up to this one were given to a live file: they may be in any text that comes from now on. */
  readonly live: number;
  /** Which opening of the live file acts were given to: those after `since`, up to and with `g`. */
  readonly openings?: readonly Given[];
  /** Acts up to this one were seen to be with the server: whatever it makes of the live text has them. */
  readonly sure?: number;
  /** Acts up to this one are in the kept page itself. */
  readonly within: number;
  /** What went from the page since its kept text was written, by whoever: that text does not bring it back. */
  readonly erased: Erased;
  /** Contents that came back as a conflict copy, or may yet: known by exactly these bytes. */
  readonly strays: readonly string[];
  readonly changedMs: number;
  /**
   * Which journal this one is: one that was begun later has a higher number, whatever the clock says. The store gives it in the
   * step that writes the journal's first record, and keeps it; whoever writes a head need not name it.
   */
  readonly order?: number;
}

export interface JournalAct {
  readonly journal: string;
  /** The generation: acts are numbered as they were done. */
  readonly g: number;
  /** The writer that did it, whose journal it was at first. */
  readonly by: string;
  /** Its number with that writer: `by` and this name the act for good, whoever takes it over. */
  readonly n?: number;
  /** Set when it was said anew, because a live text that named it did not have it: a part of its name from then on. */
  readonly said?: string;
  readonly act: PageAct;
}

/** The whole page as it stood once, and what it stood on. */
export interface Stand {
  readonly text: string;
  /** The version of the file that is in it, `null` for none. */
  readonly revision: string | null;
  /** It ran ahead of that version, as a live text does: what the file lacks of it nobody deleted. */
  readonly ahead: boolean;
  /** What went from the page before the unsent acts: it does not come back out of an older text. */
  readonly erased: Erased;
}

/** It may hold some of the unsent acts: they are done again on it. */
export interface JournalText extends Stand {
  readonly id: string;
}

/** A picture whose file is not known to be on the drive with these bytes. */
export interface JournalPicture {
  readonly owner: string;
  readonly src: string;
  readonly blob: Blob;
}

/** One change of the store: all of it or nothing. */
export interface JournalChange {
  readonly heads?: readonly JournalHead[];
  readonly texts?: readonly JournalText[];
  readonly acts?: readonly JournalAct[];
  readonly pictures?: readonly JournalPicture[];
  /** The acts after `since`, up to and with `g`, have arrived. */
  readonly arrived?: { readonly journal: string; readonly since: number; readonly g: number };
  /** Journals that go, with all they hold. */
  readonly gone?: readonly string[];
  readonly picturesGone?: readonly { readonly owner: string; readonly src: string }[];
  readonly picturesMove?: { readonly from: string; readonly to: string };
  /** Atomically re-key every legacy head and picture under `from` to `to` (`principal`); aborts if matching heads differ from `headIds`. */
  readonly adoptOwner?: {
    readonly from: string;
    readonly to: string;
    readonly principal: string;
    readonly headIds: readonly string[];
  };
  /** Atomically delete every legacy head, text, act and picture under `owner`; aborts if matching heads differ from `headIds`. */
  readonly discardOwner?: {
    readonly owner: string;
    readonly headIds: readonly string[];
  };
}

/** Error message emitted when `adoptOwner`/`discardOwner` aborts because the matching head set changed. */
export const LEGACY_HEADS_CHANGED = "legacy journal heads changed";

export interface KeptJournal {
  readonly head: JournalHead;
  readonly text: JournalText | null;
  readonly acts: readonly JournalAct[];
}

export interface JournalStore {
  /** Begins at once, in the task it is called in; resolves when it is on the disk. */
  write(change: JournalChange): Promise<void>;
  heads(principal: string): Promise<readonly JournalHead[]>;
  /** Every head on this device, used only to locate preserved pre-upgrade legacy records. */
  allHeads(): Promise<readonly JournalHead[]>;
  read(id: string): Promise<KeptJournal | null>;
  pictures(owner: string): Promise<readonly JournalPicture[]>;
  /** Under which names pictures of this account wait, whether their page has a journal still or not. */
  pictureOwners(principal: string): Promise<readonly string[]>;
  /** Every picture owner key on this device, used only to locate preserved pre-upgrade legacy records. */
  allPictureOwners(): Promise<readonly string[]>;
}

export const ownerOf = (
  principal: string,
  server: string,
  domain: string,
  entryId: string,
): string => [principal, server, domain, entryId].join("\n");

const [TEXTS, ACTS] = ["texts", "acts"];
const ALL = [HEADS, TEXTS, ACTS, PICTURES];

const settled = <T>(request: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error("the journal could not be read"));
  });

function create(database: IDBDatabase): void {
  database.createObjectStore(HEADS, { keyPath: "id" }).createIndex("principal", "principal");
  database.createObjectStore(TEXTS, { keyPath: "id" });
  database.createObjectStore(ACTS, { keyPath: ["journal", "g"] });
  database.createObjectStore(PICTURES, { keyPath: ["owner", "src"] });
}

/** The acts of a journal after `since`, up to and with `g`; without them, all. */
const actsOf = (journal: string, since = 0, g = Number.MAX_SAFE_INTEGER): IDBKeyRange =>
  IDBKeyRange.bound([journal, since], [journal, g], true);
const picturesOf = (owner: string): IDBKeyRange =>
  IDBKeyRange.bound([owner, ""], [owner, "\uffff"]);

/** What waits under any name of this account. */
const picturesFor = (principal: string): IDBKeyRange =>
  IDBKeyRange.bound([`${principal}\n`, ""], [`${principal}\n\uffff`, "\uffff"]);

function sameHeadIds(heads: readonly JournalHead[], expected: readonly string[]): boolean {
  if (heads.length !== expected.length) return false;
  const want = new Set(expected);
  return want.size === expected.length && heads.every((head) => want.has(head.id));
}

function change(
  transaction: IDBTransaction,
  what: JournalChange,
  abortWith: (reason: Error) => void,
): void {
  const [heads, texts, acts, pictures] = ALL.map((name) => transaction.objectStore(name));
  if (what.heads !== undefined) {
    // Asked before anything goes, and within the one transaction: no other window writes between the look and the number.
    const there = heads.getAll() as IDBRequest<JournalHead[]>;
    there.onsuccess = () => {
      for (const head of inOrder(what.heads ?? [], there.result)) heads.put(head);
    };
  }
  for (const id of what.gone ?? []) {
    heads.delete(id);
    texts.delete(id);
    acts.delete(actsOf(id));
  }
  for (const text of what.texts ?? []) texts.put(text);
  for (const act of what.acts ?? []) acts.put(act);
  // An act is found again by its journal's head alone. Where the storage was emptied under an open window that is gone,
  // and nothing is kept: its window hears of it, and writes everything.
  const told = new Set((what.heads ?? []).map(({ id }) => id));
  for (const journal of new Set((what.acts ?? []).map((act) => act.journal))) {
    if (told.has(journal)) continue;
    const there = heads.count(journal);
    there.onsuccess = () => {
      if (there.result === 0) transaction.abort();
    };
  }
  if (what.arrived !== undefined) {
    const { journal, since, g } = what.arrived;
    acts.delete(actsOf(journal, since, g));
  }
  for (const picture of what.pictures ?? []) pictures.put(picture);
  for (const { owner, src } of what.picturesGone ?? []) pictures.delete([owner, src]);
  if (what.picturesMove !== undefined) {
    const { from, to } = what.picturesMove;
    const all = pictures.getAll(picturesOf(from)) as IDBRequest<JournalPicture[]>;
    all.onsuccess = () => {
      for (const one of all.result) {
        pictures.put({ ...one, owner: to });
        pictures.delete([from, one.src]);
      }
    };
  }
  if (what.adoptOwner !== undefined) {
    const { from, to, principal, headIds } = what.adoptOwner;
    const allHeads = heads.getAll() as IDBRequest<JournalHead[]>;
    allHeads.onsuccess = () => {
      const matching = allHeads.result.filter((head) => head.owner === from);
      if (!sameHeadIds(matching, headIds)) {
        abortWith(new Error(LEGACY_HEADS_CHANGED));
        return;
      }
      for (const head of matching) {
        heads.put({ ...head, owner: to, principal });
      }
      const allPics = pictures.getAll(picturesOf(from)) as IDBRequest<JournalPicture[]>;
      allPics.onsuccess = () => {
        for (const one of allPics.result) {
          const dest = pictures.get([to, one.src]) as IDBRequest<JournalPicture | undefined>;
          dest.onsuccess = () => {
            if (dest.result === undefined) pictures.put({ ...one, owner: to });
            pictures.delete([from, one.src]);
          };
        }
      };
    };
  }
  if (what.discardOwner !== undefined) {
    const { owner, headIds } = what.discardOwner;
    const allHeads = heads.getAll() as IDBRequest<JournalHead[]>;
    allHeads.onsuccess = () => {
      const matching = allHeads.result.filter((head) => head.owner === owner);
      if (!sameHeadIds(matching, headIds)) {
        abortWith(new Error(LEGACY_HEADS_CHANGED));
        return;
      }
      for (const head of matching) {
        heads.delete(head.id);
        texts.delete(head.id);
        acts.delete(actsOf(head.id));
      }
      const allPics = pictures.getAll(picturesOf(owner)) as IDBRequest<JournalPicture[]>;
      allPics.onsuccess = () => {
        for (const one of allPics.result) pictures.delete([owner, one.src]);
      };
    };
  }
}

/** `outrun`: told when a newer version of keeper has the journals now, and this window can write none any more. */
export function indexedDbStore(factory: IDBFactory, outrun: () => void = () => {}): JournalStore {
  let database: IDBDatabase | null = null;
  let opening: Promise<IDBDatabase> | null = null;
  const lost = () => {
    database = null;
    opening = null;
  };
  /** One question at a time: a second one would wait behind it without a word. */
  const ask = (): Promise<IDBDatabase> =>
    new Promise((resolve, reject) => {
      const request = factory.open(JOURNAL_NAME, 1);
      request.onupgradeneeded = () => create(request.result);
      request.onsuccess = () => {
        const opened = request.result;
        database = opened;
        opening = Promise.resolve(opened);
        // Closed under us (storage cleared): the next use opens it anew.
        opened.onclose = lost;
        // A window of another version of keeper waits for this one to let go.
        opened.onversionchange = ({ newVersion }) => {
          opened.close();
          lost();
          // Without a version it is deleted, and made anew at the next use.
          if (newVersion !== null) outrun();
        };
        resolve(opened);
      };
      request.onerror = () => {
        lost();
        if (request.error?.name === "VersionError") outrun();
        reject(request.error ?? new Error("the journal could not be opened"));
      };
      request.onblocked = () => {
        // Nobody waits for a window that may stay open for days. Once it is gone, the question is answered after all.
        reject(new Error("another window of keeper holds an older journal"));
      };
    });
  const open = (): Promise<IDBDatabase> => {
    opening ??= ask();
    return opening;
  };
  const writeTo = (opened: IDBDatabase, what: JournalChange): Promise<void> =>
    new Promise((resolve, reject) => {
      const transaction = opened.transaction(ALL, "readwrite", { durability: "strict" });
      let abortReason: Error | null = null;
      transaction.oncomplete = () => resolve();
      const failed = () =>
        reject(abortReason ?? transaction.error ?? new Error("the journal was not written"));
      transaction.onabort = failed;
      transaction.onerror = failed;
      change(transaction, what, (reason) => {
        abortReason = reason;
        transaction.abort();
      });
    });
  const reading = async (name: string) =>
    (await open()).transaction(name, "readonly").objectStore(name);
  // Opened before the first stroke; a failure is told by the write that meets it.
  void open().catch(logFailure("keeperbook.journal"));
  return {
    write(what) {
      if (database === null) return open().then((opened) => writeTo(opened, what));
      try {
        return writeTo(database, what);
      } catch (error: unknown) {
        return Promise.reject(error);
      }
    },
    async heads(principal) {
      const index = (await reading(HEADS)).index("principal");
      return settled(index.getAll(principal) as IDBRequest<JournalHead[]>);
    },
    async allHeads() {
      const store = await reading(HEADS);
      return settled(store.getAll() as IDBRequest<JournalHead[]>);
    },
    async read(id) {
      const transaction = (await open()).transaction(ALL, "readonly");
      const [heads, texts, acts] = ALL.map((name) => transaction.objectStore(name));
      const [head, text, all] = await Promise.all([
        settled(heads.get(id) as IDBRequest<JournalHead | undefined>),
        settled(texts.get(id) as IDBRequest<JournalText | undefined>),
        settled(acts.getAll(actsOf(id)) as IDBRequest<JournalAct[]>),
      ]);
      return head === undefined ? null : { head, text: text ?? null, acts: all };
    },
    async pictures(owner) {
      const store = await reading(PICTURES);
      return settled(store.getAll(picturesOf(owner)) as IDBRequest<JournalPicture[]>);
    },
    async pictureOwners(principal) {
      const store = await reading(PICTURES);
      const keys = await settled(store.getAllKeys(picturesFor(principal)));
      return [...new Set((keys as [string, string][]).map(([owner]) => owner))];
    },
    async allPictureOwners() {
      const store = await reading(PICTURES);
      const keys = await settled(store.getAllKeys());
      return [...new Set((keys as [string, string][]).map(([owner]) => owner))];
    },
  };
}

const refuse = () => Promise.reject(new Error("this device keeps no journal"));
/** Where the webview has no IndexedDB: nothing can be promised, and every write says so. */
const NO_STORE: JournalStore = {
  write: refuse,
  heads: async () => [],
  allHeads: async () => [],
  read: async () => null,
  pictures: async () => [],
  pictureOwners: async () => [],
  allPictureOwners: async () => [],
};

let store: JournalStore | null = null;
let isOutrun = false;
const outrunListeners = new Set<() => void>();

/** Told once, now or later, when this window is older than the one that has the device's journals. */
export function onOutrun(listener: () => void): () => void {
  if (isOutrun) listener();
  else outrunListeners.add(listener);
  return () => void outrunListeners.delete(listener);
}

function tellOutrun(): void {
  isOutrun = true;
  for (const listener of [...outrunListeners]) listener();
  outrunListeners.clear();
}

/** The device's journals. */
export function journalStore(): JournalStore {
  store ??= typeof indexedDB === "undefined" ? NO_STORE : indexedDbStore(indexedDB, tellOutrun);
  return store;
}

/**
 * Who has a journal in hand. A window holds its own as long as it lives, so another one never takes up work
 * whose window may still send it; the lock of a window that crashed or was killed goes by itself.
 */
export interface JournalLocks {
  hold(writer: string): Promise<() => void>;
  /** `null` while its window lives. */
  take(writer: string): Promise<(() => void) | null>;
}

const lockName = (writer: string) => `keeperbook:${writer}`;

function requested(name: string, options: LockOptions): Promise<(() => void) | null> {
  return new Promise((resolve, reject) => {
    navigator.locks
      .request(name, options, (lock) => {
        if (lock === null) return resolve(null);
        return new Promise<void>((release) => resolve(release));
      })
      .catch(reject);
  });
}

const WEB_LOCKS: JournalLocks = {
  hold: async (writer) => (await requested(lockName(writer), {})) ?? (() => {}),
  take: (writer) => requested(lockName(writer), { ifAvailable: true }),
};
/** How long a window is given to say that it lives. */
const ANSWER_MS = 1_000;

/** A webview without locks: the windows are asked, and one that lives answers for its writers. */
function askedLocks(channel: BroadcastChannel | null): JournalLocks {
  const held = new Set<string>();
  const heard = new Map<string, () => void>();
  channel?.addEventListener(
    "message",
    ({ data }: MessageEvent<{ ask?: string; here?: string }>) => {
      if (data.ask !== undefined && held.has(data.ask)) channel.postMessage({ here: data.ask });
      if (data.here !== undefined) heard.get(data.here)?.();
    },
  );
  const hold = (writer: string) => {
    held.add(writer);
    return () => void held.delete(writer);
  };
  return {
    hold: async (writer) => hold(writer),
    async take(writer) {
      if (held.has(writer)) return null;
      if (channel !== null) {
        const lives = await new Promise<boolean>((resolve) => {
          heard.set(writer, () => resolve(true));
          setTimeout(() => resolve(false), ANSWER_MS);
          channel.postMessage({ ask: writer });
        });
        heard.delete(writer);
        if (lives || held.has(writer)) return null;
      }
      return hold(writer);
    },
  };
}

let locks: JournalLocks | null = null;

/** The device's locks. */
export function journalLocks(): JournalLocks {
  const web = typeof navigator !== "undefined" && navigator.locks != null;
  const channel = () =>
    typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel("keeperbook-writers");
  locks ??= web ? WEB_LOCKS : askedLocks(channel());
  return locks;
}
