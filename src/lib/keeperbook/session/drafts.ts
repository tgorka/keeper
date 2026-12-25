/**
 * What a page holds that the drive does not have yet, on this device (INV-1). IndexedDB, since the
 * app's one store of drafts (`leaf-drafts.ts`) lives in memory and ends with the window, and
 * `localStorage` takes about 5 MB for everything keeper keeps there; a page alone may have 2.
 *
 * A draft is removed once the drive or the live file has it. Drafts are bounded, and a bound never
 * costs a stroke: one that does not fit is refused, and the page says that it must stay open.
 */

/** Where a page made on this device is to be made on its drive. */
export interface PageBirth {
  readonly drive: string;
  readonly path: string;
}

export interface PageDraft {
  readonly key: string;
  readonly server: string;
  readonly domain: string;
  /** The page's entry, or the id this device gave a page the drive has not made yet. */
  readonly entryId: string;
  readonly title: string;
  /** The text the drive or the live file held when the writing began: what a merge starts from. */
  readonly base: string;
  readonly text: string;
  readonly changedMs: number;
  /** Set while the drive has no file of it. */
  readonly birth: PageBirth | null;
  /**
   * The content id of an earlier text of it that this device's own queue still has to send: another
   * put before that one landed would become a conflict copy.
   */
  readonly queued?: string | null;
  /** The window that wrote it ({@link WINDOW_ID}). */
  readonly writer: string;
}

/** A picture that waits for its drive. */
export interface DraftPicture {
  /** The page's key. */
  readonly page: string;
  readonly src: string;
  readonly blob: Blob;
}

export interface PageDrafts {
  get(key: string): Promise<PageDraft | null>;
  list(): Promise<readonly PageDraft[]>;
  /** Resolves once it is on the disk; rejects when it is not. */
  put(draft: PageDraft): Promise<void>;
  /**
   * Takes the draft away, if one of `writers` wrote it: a page may be open in two windows, and what
   * the other has not sent is not this one's to forget. Without `writers`, whoever wrote it.
   */
  remove(key: string, writers?: ReadonlySet<string>): Promise<void>;
  pictures(page: string): Promise<readonly DraftPicture[]>;
  putPicture(picture: DraftPicture): Promise<void>;
  removePicture(page: string, src: string): Promise<void>;
}

/** This window, among those of keeper that have pages open. */
export const WINDOW_ID: string = crypto.randomUUID();

export const draftKey = (server: string, domain: string, entryId: string): string =>
  `${server}\n${domain}\n${entryId}`;

/** The most one draft holds (its text and the one it began from), and all of them, in characters. */
export const DRAFT_MAX = 8 * 1024 * 1024;
export const DRAFTS_MAX = 64 * 1024 * 1024;

const sizeOf = (draft: PageDraft): number => draft.base.length + draft.text.length;

const NAME = "keeperbook";
const PAGES = "drafts";
const PICTURES = "pictures";

const settled = <T>(request: IDBRequest<T>): Promise<T> =>
  new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error("the draft store failed"));
  });

/** The transaction's own end: only then is a write on the disk. */
const written = (transaction: IDBTransaction): Promise<void> =>
  new Promise((resolve, reject) => {
    transaction.oncomplete = () => resolve();
    const failed = () => reject(transaction.error ?? new Error("the draft was not written"));
    transaction.onabort = failed;
    transaction.onerror = failed;
  });

function openStore(factory: IDBFactory): Promise<IDBDatabase> {
  const request = factory.open(NAME, 1);
  request.onupgradeneeded = () => {
    request.result.createObjectStore(PAGES, { keyPath: "key" });
    request.result.createObjectStore(PICTURES, { keyPath: ["page", "src"] });
  };
  return settled(request);
}

export function indexedDbDrafts(factory: IDBFactory): PageDrafts {
  let opened: Promise<IDBDatabase> | null = null;
  const sizes = new Map<string, number>();
  let measured = false;
  const database = (): Promise<IDBDatabase> => {
    opened ??= openStore(factory).then(
      (db) => {
        // Closed under us (storage cleared, another version): the next call opens it anew.
        db.onclose = () => {
          opened = null;
        };
        return db;
      },
      (error: unknown) => {
        opened = null;
        throw error;
      },
    );
    return opened;
  };
  const store = async (name: string, mode: IDBTransactionMode) => {
    const transaction = (await database()).transaction(name, mode, { durability: "strict" });
    return { transaction, store: transaction.objectStore(name) };
  };
  const list = async (): Promise<PageDraft[]> => {
    const { store: pages } = await store(PAGES, "readonly");
    return settled(pages.getAll() as IDBRequest<PageDraft[]>);
  };
  return {
    async get(key) {
      const { store: pages } = await store(PAGES, "readonly");
      const found = await settled(pages.get(key) as IDBRequest<PageDraft | undefined>);
      return found ?? null;
    },
    list,
    async put(draft) {
      if (!measured) {
        for (const one of await list()) sizes.set(one.key, sizeOf(one));
        measured = true;
      }
      const own = sizeOf(draft);
      const rest = [...sizes].reduce((sum, [key, n]) => (key === draft.key ? sum : sum + n), 0);
      if (own > DRAFT_MAX || rest + own > DRAFTS_MAX) {
        throw new Error("the drafts of this device are full");
      }
      const { transaction, store: pages } = await store(PAGES, "readwrite");
      const done = written(transaction);
      pages.put(draft);
      await done;
      sizes.set(draft.key, own);
    },
    async remove(key, writers) {
      const { transaction, store: pages } = await store(PAGES, "readwrite");
      const done = written(transaction);
      const asked = pages.get(key) as IDBRequest<PageDraft | undefined>;
      asked.onsuccess = () => {
        const mine = asked.result === undefined || writers?.has(asked.result.writer) !== false;
        if (mine) pages.delete(key);
      };
      await done;
      sizes.delete(key);
    },
    async pictures(page) {
      const { store: pictures } = await store(PICTURES, "readonly");
      const all = await settled(pictures.getAll() as IDBRequest<DraftPicture[]>);
      return all.filter((one) => one.page === page);
    },
    async putPicture(picture) {
      const { transaction, store: pictures } = await store(PICTURES, "readwrite");
      const done = written(transaction);
      pictures.put(picture);
      await done;
    },
    async removePicture(page, src) {
      const { transaction, store: pictures } = await store(PICTURES, "readwrite");
      const done = written(transaction);
      pictures.delete([page, src]);
      await done;
    },
  };
}

/** Where the webview has no IndexedDB: nothing can be promised, and every write says so. */
const NO_DRAFTS: PageDrafts = {
  get: async () => null,
  list: async () => [],
  put: async () => {
    throw new Error("this device keeps no drafts");
  },
  remove: async () => {},
  pictures: async () => [],
  putPicture: async () => {
    throw new Error("this device keeps no drafts");
  },
  removePicture: async () => {},
};

let drafts: PageDrafts | null = null;

/** The device's drafts. */
export function pageDrafts(): PageDrafts {
  drafts ??= typeof indexedDB === "undefined" ? NO_DRAFTS : indexedDbDrafts(indexedDB);
  return drafts;
}
