import { draftKey, pageDrafts } from "./drafts";
import {
  type DomainTarget,
  type FileEntry,
  type FileRefusal,
  pageFiles,
  refusalOf,
} from "./page-files";
import { mergePages } from "./page-lines";
import {
  logPage,
  type OpenedPage,
  orNull,
  Page,
  type PageSessionOptions,
  type Trouble,
} from "./page-session";
import { type OpenFailureKind, PageOpenFailure } from "./sentences";

/** A page is closed this long after its last user left: one that comes right back finds it open. */
export const LINGER_MS = 300;

interface Shared {
  readonly page: Promise<Page>;
  users: number;
  /** Set while it closes. */
  ending: Promise<void> | null;
  timer: ReturnType<typeof setTimeout> | null;
}

/** The pages open here, by their key: a page opened twice is one session, closed with its last user. */
const open = new Map<string, Shared>();
const changed = new Set<() => void>();
/** The entry the drive gave a page that began here, by the key it had: an older handle finds it. */
const became = new Map<string, string>();
/** When a page was last written on in this window's sight: a file's own date comes after its live text. */
const edited = new Map<string, number>();

function moved(from: string, to: string): void {
  const shared = open.get(from);
  if (shared === undefined) return;
  open.delete(from);
  open.set(to, shared);
  became.set(from, to.slice(to.lastIndexOf("\n") + 1));
  pagesChanged();
}

/** The entry a page has now: of one that began here, the one the drive gave it since. */
export const presentId = (target: DomainTarget, entryId: string): string =>
  became.get(draftKey(target.server, target.domain, entryId)) ?? entryId;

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
  other: "failed",
};

async function openPage(options: PageSessionOptions): Promise<Page> {
  const drafts = options.drafts ?? pageDrafts();
  const files = pageFiles(options.client, options.target, options.reads);
  const createModel = options.createModel ?? (await import("../page-model")).createPageModel;
  const key = draftKey(options.target.server, options.target.domain, options.entryId);
  const draft = await drafts.get(key).catch((error: unknown) => {
    logPage(error);
    return null;
  });
  const ready = { ...options, drafts, files };
  if (draft !== null && draft.birth !== null) {
    const { base, text, birth } = draft;
    const queued = draft.queued ?? null;
    const none = { draft, trouble: null, offline: queued !== null, stat: null, queued };
    return new Page(ready, { model: createModel(text), base, birth, ...none }, moved);
  }
  let read: { stat: FileEntry | null; text: string } | null = null;
  let refusal: FileRefusal | null = null;
  try {
    await files.bring(options.entryId);
    const stat = await files.stat(options.entryId).catch((error: unknown) => {
      logPage(error);
      return null;
    });
    read = { stat, text: await files.text(options.entryId) };
  } catch (error: unknown) {
    refusal = refusalOf(error);
  }
  if (read === null) {
    const kind = refusal?.kind ?? "other";
    // What was written here is shown whatever became of the file.
    if (draft === null) throw new PageOpenFailure(OPEN_FAILURE[kind]);
    const trouble: Trouble =
      kind === "gone"
        ? "gone"
        : kind === "forbidden"
          ? "lost"
          : kind === "not_held"
            ? "not_held"
            : null;
    return new Page(
      ready,
      {
        model: createModel(draft.text),
        base: draft.base,
        birth: null,
        draft,
        trouble,
        offline: trouble === null,
        stat: null,
        queued: draft.queued ?? null,
      },
      moved,
    );
  }
  const text = draft === null ? read.text : mergePages(draft.base, draft.text, read.text);
  return new Page(
    ready,
    {
      model: createModel(text),
      base: read.text,
      birth: null,
      draft,
      trouble: null,
      offline: false,
      stat: read.stat,
      queued: draft?.queued ?? null,
    },
    moved,
  );
}

/**
 * Opens the page `entryId`: from its file, with what this device kept of it unsent, live as soon as
 * the server answers. Resolves before that, and never waits for a connection a draft can do without.
 *
 * @throws {PageOpenFailure} with a sentence for the person, when there is nothing to show.
 */
export async function openPageSession(asked: PageSessionOptions): Promise<OpenedPage> {
  const options = { ...asked, entryId: presentId(asked.target, asked.entryId) };
  const key = draftKey(options.target.server, options.target.domain, options.entryId);
  let shared = open.get(key);
  while (shared?.ending != null) {
    // Its last strokes go to the draft first: two sessions never write one page at once.
    await shared.ending;
    shared = open.get(key);
  }
  if (shared === undefined) {
    shared = { page: openPage(options), users: 0, ending: null, timer: null };
    open.set(key, shared);
  }
  const mine = shared;
  mine.users += 1;
  if (mine.timer !== null) clearTimeout(mine.timer);
  mine.timer = null;
  const forget = () => {
    for (const [at, one] of open) if (one === mine) open.delete(at);
  };
  let page: Page;
  try {
    page = await mine.page;
  } catch (error: unknown) {
    mine.users -= 1;
    forget();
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
          mine.timer = setTimeout(resolve, LINGER_MS);
        });
        if (mine.users > 0 || mine.ending !== null) return;
        const at = draftKey(options.target.server, options.target.domain, page.entryId);
        edited.set(at, Math.max(page.editedMs, edited.get(at) ?? 0));
        mine.ending = page.close().finally(() => {
          forget();
          pagesChanged();
        });
        await mine.ending;
      })();
      return leaving;
    },
  };
}

/** The page, if it is open in this window: for whoever wants its text as it is now. */
export async function openedText(target: DomainTarget, entryId: string): Promise<string | null> {
  const shared = open.get(draftKey(target.server, target.domain, entryId));
  if (shared === undefined) return null;
  const page = await shared.page.catch(orNull(logPage));
  return page?.model.text ?? null;
}

/** When this window last saw the page written on; 0 for never. */
export const editedHere = (target: DomainTarget, entryId: string): number =>
  edited.get(draftKey(target.server, target.domain, entryId)) ?? 0;

/** Whether the page is open in this window. */
export const isPageOpen = (target: DomainTarget, entryId: string): boolean =>
  open.has(draftKey(target.server, target.domain, entryId));
