/**
 * What a page needs of its drive, over the Core API and the shell's reads of the device cache. The
 * answers are read here once, the refusals sorted here once; nothing else of Keeperbook knows how
 * `files.*` answers.
 */
import type { CoreClient } from "@/lib/core";
import { isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { toBase64 } from "@/lib/ipc/binary-body";
import { filesReadonlyBytes, filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";

export interface DomainTarget {
  readonly server: string;
  readonly domain: string;
}

/** An entry of a drive, as `files.ls` and `files.get` tell it. */
export interface FileEntry {
  readonly id: string;
  readonly name: string;
  readonly drive: string;
  /** Drive-relative. */
  readonly path: string;
  readonly dir: boolean;
  readonly revision: string;
  readonly contentId: string | null;
  readonly changedMs: number;
  /** In bytes, where the drive says. */
  readonly size: number | null;
  /** The node that stands for it on the map of its domain; `null` where it has none, or this device has no map. */
  readonly node: NodeOnMap | null;
}

export interface NodeOnMap {
  readonly id: string;
  readonly title: string;
  /** `active`, `archived`, `merged`. */
  readonly lifecycle: string;
}

/** Why the drive did not do what it was asked. */
export type RefusalKind =
  /** No connection: worth asking again. */
  | "offline"
  /** The device holds no such domain, or `files.*` is not bound on it. */
  | "not_held"
  | "gone"
  | "forbidden"
  | "too_large"
  | "not_text"
  /** The file has another version than the one named, or a put of it waits on this device: nothing was written. */
  | "changed"
  /** The name is taken: nothing was made. */
  | "exists"
  /** This core is older than the window: it cannot promise to write over nothing, so it is given nothing. */
  | "outdated"
  /** This core did not take the question. */
  | "not_understood"
  | "other";

export class FileRefusal extends Error {
  readonly kind: RefusalKind;
  /**
   * What the drive answered of a put: `refused` stays in this device's queue and is asked again by the next
   * flush, `dropped` is out of it. `null` where it was no answer of the drive's.
   */
  readonly outcome: "refused" | "dropped" | null;
  constructor(kind: RefusalKind, message: string, outcome: FileRefusal["outcome"] = null) {
    super(message);
    this.name = "FileRefusal";
    this.kind = kind;
    this.outcome = outcome;
  }
}

const FORBIDDEN =
  /not_editor|forbidden|outside_roots|propose_required|approval_required|scope_revoked|read_only/i;

/** The reason in `error`, whatever threw it. */
export function refusalOf(error: unknown): FileRefusal {
  if (error instanceof FileRefusal) return error;
  if (!isCoreError(error)) {
    const message =
      typeof error === "object" && error !== null && "message" in error
        ? String(error.message)
        : String(error);
    return new FileRefusal("other", message);
  }
  const { code, reason, message } = error;
  const kind = ((): RefusalKind => {
    if (reason === "files.changed") return "changed";
    if (reason === "files.exists") return "exists";
    if (code === "INVALID_ARGUMENT") return "not_understood";
    if (reason === "not_held" || reason === "unknown_operation") return "not_held";
    if (code === "UNAVAILABLE" || reason === "offline" || reason === "unanswered") return "offline";
    // The live file's own refusal is `files_live.too_large`.
    if (/\btoo_large$/.test(reason)) return "too_large";
    if (reason === "not_text") return "not_text";
    if (code === "NOT_FOUND") return "gone";
    if (code === "PERMISSION_DENIED" || code === "FORBIDDEN" || FORBIDDEN.test(reason)) {
      return "forbidden";
    }
    return "other";
  })();
  return new FileRefusal(kind, message);
}

/** The same of a question that a file's version, or that it is new, goes with: a core from before says it knows no such word. */
function guardedRefusal(error: unknown): FileRefusal {
  const refusal = refusalOf(error);
  if (refusal.kind !== "not_understood" || !isCoreError(error)) return refusal;
  const said = `${error.reason} ${error.message}`;
  return /does not take|expected_revision|\bcreate\b/.test(said)
    ? new FileRefusal("outdated", "keeper's service is older than this window")
    : refusal;
}

/** Whether revision `a` of a file came after `b`: the server counts them up. */
export function isLater(a: string, b: string): boolean {
  return a.length === b.length ? a > b : a.length > b.length;
}

type Bag = Record<string, unknown>;
const isBag = (value: unknown): value is Bag => typeof value === "object" && value !== null;
const textIn = (bag: Bag, key: string): string | null => {
  const value = bag[key];
  return typeof value === "string" && value !== "" ? value : null;
};

function nodeOf(raw: unknown): NodeOnMap | null {
  const id = isBag(raw) ? textIn(raw, "id") : null;
  if (!isBag(raw) || id === null) return null;
  return { id, title: textIn(raw, "title") ?? "", lifecycle: textIn(raw, "lifecycle") ?? "" };
}

function entryOf(raw: unknown): FileEntry | null {
  if (!isBag(raw)) return null;
  const [id, name, drive] = [textIn(raw, "id"), textIn(raw, "name"), textIn(raw, "drive")];
  if (id === null || drive === null || typeof raw.path !== "string") return null;
  return {
    id,
    name: name ?? "",
    drive,
    path: raw.path,
    dir: raw.kind === "dir",
    revision: textIn(raw, "revision") ?? "",
    contentId: textIn(raw, "content_id"),
    changedMs: typeof raw.mtime_ms === "number" ? raw.mtime_ms : 0,
    size: typeof raw.size === "number" ? raw.size : null,
    node: nodeOf(raw.node),
  };
}

/** What became of a put. */
export type PutResult =
  | {
      /** The drive took it. */
      readonly kind: "saved";
      readonly entryId: string;
      readonly contentId: string | null;
      /** Where the file holds exactly these bytes; `null` where nobody said that it does. */
      readonly revision: string | null;
    }
  | {
      /** This device sends it when it can, or somebody still has to say that it arrived. */
      readonly kind: "waiting";
      readonly entryId: string;
      readonly contentId: string | null;
      /** The server was not reached. */
      readonly queued: boolean;
      /** A person decides about it: sending it again would only ask them twice. */
      readonly proposed: boolean;
    }
  /** Another version was there first: these bytes lie in a file of their own beside it. */
  | { readonly kind: "copy"; readonly contentId: string | null };

/** Never "whatever is there": a new version of the one these bytes were made from, or a new file. */
export type PutPlace =
  | { readonly entry: string; readonly expected: string }
  | { readonly drive: string; readonly path: string };

/** The most bytes `files.put` takes inline (3 MiB less 64 KiB), and the most a page is read back of. */
export const PUT_MAX_BYTES = 3 * 1024 * 1024 - 64 * 1024;
export const PAGE_MAX_BYTES = 2 * 1024 * 1024;

function putResult(answer: unknown): PutResult {
  const bag = isBag(answer) ? answer : {};
  const outcome = textIn(bag, "outcome") ?? "accepted";
  const entryId = textIn(bag, "entry_id") ?? "";
  const contentId = textIn(bag, "content_id");
  if (outcome === "refused" || outcome === "dropped") {
    const why = textIn(bag, "refused") ?? textIn(bag, "dropped") ?? "";
    throw new FileRefusal(FORBIDDEN.test(why) ? "forbidden" : "other", why, outcome);
  }
  if (outcome === "conflict_copy") return { kind: "copy", contentId };
  const made = isBag(bag.recreated) ? textIn(bag.recreated, "entry_id") : null;
  if (outcome === "accepted" || made !== null) {
    const revision = textIn(bag, "revision");
    return { kind: "saved", entryId: made ?? entryId, contentId, revision };
  }
  // `queued`, `sent`, `proposed`, and whatever a later core says: none of them is "the drive has it".
  const [queued, proposed] = [outcome === "queued", outcome === "proposed"];
  return { kind: "waiting", entryId, contentId, queued, proposed };
}

/** The shell's reads of the device cache; a test gives its own. */
export interface CacheReads {
  /** What the drive calls these bytes; the browser's own SHA-256 where this is left out. */
  digest?(bytes: Uint8Array<ArrayBuffer>): Promise<string>;
  /** Brings the newest version this device has, or the drive's own at `revision`. */
  get(domain: string, entryId: string, revision?: string): Promise<unknown>;
  /** The newest version this device has, or the one with content `contentId`. */
  text(domain: string, entryId: string, contentId?: string): Promise<{ text: string }>;
  /** What the cache holds; rejects for what is not in it, and fetches nothing. */
  bytes(domain: string, entryId: string): Promise<ArrayBuffer>;
}

const SHELL_READS: CacheReads = {
  get: (domain, entryId, revision) => filesReadonlyGet(domain, entryId, revision),
  text: (domain, entryId, contentId) => filesReadonlyText(domain, entryId, contentId),
  bytes: (domain, entryId) => filesReadonlyBytes(domain, entryId),
};

export interface PageFiles {
  /** The entry as this device knows it, its body brought here. */
  stat(entryId: string): Promise<FileEntry>;
  /**
   * The text of the version the last {@link stat} told of. What waits on this device to be sent is not in it: the
   * page's own journal does it again, and would take it for arrived.
   */
  text(entryId: string): Promise<string>;
  /** What the drive calls these bytes, reckoned here. */
  digest(bytes: Uint8Array<ArrayBuffer>): Promise<string>;
  /** Which of these contents the file ever had; `null` when its history could not be read, which says nothing of any. */
  had(entryId: string, contentIds: readonly string[]): Promise<ReadonlySet<string> | null>;
  /** The file as it was at `revision`; `null` where nobody can tell any more, or not now. */
  textAt(entryId: string, revision: string): Promise<string | null>;
  /** The body as it is on this device; `gone` or another refusal where it is not. Never fetches. */
  bytes(entryId: string): Promise<ArrayBuffer>;
  /** Brings a file's body to this device. */
  bring(entryId: string): Promise<void>;
  drives(): Promise<{ name: string; rootId: string }[]>;
  /** Everything in a folder; `null` where there is no such folder. */
  list(at: { drive: string; path: string }): Promise<FileEntry[] | null>;
  /**
   * Refused with `changed` or `exists` rather than written over anything the caller has not read, and with `outdated`
   * by a core that cannot tell: never sent without that condition. `written: false` where the text is not the
   * person's own hand, as a saved panel's is not.
   */
  put(at: PutPlace, bytes: Uint8Array, by?: { readonly written: boolean }): Promise<PutResult>;
  /** Makes the folder, and every one above it that is missing. */
  folder(drive: string, path: string): Promise<string>;
  move(entryId: string, drive: string, to: string): Promise<void>;
  /** To the drive's trash, as every file: its versions stay with the server. */
  remove(entryId: string): Promise<void>;
  /** The same of this very version only: `changed` where it is another, `outdated` where the core cannot promise it. */
  removeVersion(entryId: string, revision: string): Promise<void>;
}

type Ask = (operation: string, input: unknown) => Promise<unknown>;

/** The most pages of one folder read: 100 of 500 entries. */
const MOST_PAGES = 100;

/**
 * `still`: whether whoever this is asked for is at work still. It is asked before every question and once more with its
 * answer, so that nothing is sent, and nothing made of an answer, for somebody who is not.
 */
export function pageFiles(
  core: Pick<CoreClient, "call">,
  target: DomainTarget,
  cache: CacheReads = SHELL_READS,
  still: () => boolean = () => true,
): PageFiles {
  const ours =
    <A extends unknown[], T>(ask: (...given: A) => Promise<T>) =>
    async (...given: A): Promise<T> => {
      if (!still()) throw new FileRefusal("other", "somebody else is at work");
      const answer = await ask(...given);
      if (!still()) throw new FileRefusal("other", "somebody else is at work");
      return answer;
    };
  const asked: Ask = (operation, input) => (core.call as Ask).call(core, operation, input);
  const client = { call: ours(asked) as CoreClient["call"] };
  const reads: CacheReads = {
    ...cache,
    get: ours(cache.get),
    text: ours(cache.text),
    bytes: ours(cache.bytes),
  };
  const told = async <T>(asked: Promise<T>): Promise<T> => {
    try {
      return await asked;
    } catch (error: unknown) {
      throw refusalOf(error);
    }
  };
  const done = (answer: unknown): void => {
    const outcome = isBag(answer) ? textIn(answer, "outcome") : null;
    if (outcome === "refused" || outcome === "dropped") putResult(answer);
  };
  const call = client.call as Ask;
  /** The content the drive has of files this device has a newer one of, by entry. */
  const sent = new Map<string, string>();

  const files: PageFiles = {
    async stat(entryId) {
      const answer: unknown = await told(client.call("files.get", { target, entry: entryId }));
      const entry = isBag(answer) ? entryOf(answer.entry) : null;
      if (entry === null) throw new FileRefusal("other", "the drive told nothing of this page");
      sent.delete(entryId);
      if (isBag(answer) && isBag(answer.unsent) && entry.contentId !== null) {
        await told(reads.get(target.domain, entryId, entry.revision));
        sent.set(entryId, entry.contentId);
      }
      return entry;
    },
    async text(entryId) {
      return (await told(reads.text(target.domain, entryId, sent.get(entryId)))).text;
    },
    async digest(bytes) {
      if (reads.digest !== undefined) return reads.digest(bytes);
      const sum = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
      return `sha256:${[...sum].map((byte) => byte.toString(16).padStart(2, "0")).join("")}`;
    },
    async had(entryId, contentIds) {
      if (contentIds.length === 0) return new Set();
      const answer = await told(
        call("files.versions", { target, entry: entryId, limit: 100 }),
      ).catch((error: unknown) => {
        logFailure("keeperbook.versions")(error);
        return null;
      });
      if (!isBag(answer) || !Array.isArray(answer.versions)) return null;
      const { versions } = answer;
      const theirs = versions.filter(isBag).map((version) => textIn(version, "content_id"));
      return new Set(contentIds.filter((one) => theirs.includes(one)));
    },
    async textAt(entryId, revision) {
      try {
        const answer = await told(call("files.versions", { target, entry: entryId, limit: 100 }));
        const versions = isBag(answer) && Array.isArray(answer.versions) ? answer.versions : [];
        // The newest first, each named by the revision that gave the file its content.
        const one = versions.filter(isBag).find((version) => {
          const its = textIn(version, "revision");
          return its !== null && !isLater(its, revision);
        });
        const contentId = one === undefined ? null : textIn(one, "content_id");
        if (contentId === null) return null;
        return (await told(reads.text(target.domain, entryId, contentId))).text;
      } catch (error: unknown) {
        logFailure("keeperbook.versions")(error);
        return null;
      }
    },
    bytes: (entryId) => told(reads.bytes(target.domain, entryId)),
    async bring(entryId) {
      await told(reads.get(target.domain, entryId));
    },
    async drives() {
      const { drives } = await told(client.call("files.drives", { target }));
      return drives.flatMap((raw) => {
        const [name, rootId] = isBag(raw) ? [textIn(raw, "name"), textIn(raw, "root_id")] : [];
        return name == null || rootId == null ? [] : [{ name, rootId }];
      });
    },
    async list({ drive, path }) {
      const found: FileEntry[] = [];
      let after: string | null = null;
      for (let page = 0; page < MOST_PAGES; page += 1) {
        let answer: unknown;
        try {
          answer = await told(
            client.call("files.ls", { target, drive, path, limit: 500, ...(after && { after }) }),
          );
        } catch (error: unknown) {
          if (refusalOf(error).kind === "gone") return null;
          throw error;
        }
        const bag = isBag(answer) ? answer : {};
        for (const raw of Array.isArray(bag.entries) ? bag.entries : []) {
          const entry = entryOf(raw);
          if (entry !== null) found.push(entry);
        }
        after = textIn(bag, "next");
        if (after === null) break;
      }
      return found;
    },
    async put(at, bytes, by = { written: true }) {
      // Keeper's own editor, at the person's hand: the file keeps the mark that its text is theirs.
      const written = { content: toBase64(bytes), ...(by.written && { written: true }) };
      const place = "entry" in at ? { entry: at.entry } : { drive: at.drive, path: at.path };
      const only = "entry" in at ? { expected_revision: at.expected } : { create: true };
      try {
        return putResult(await call("files.put", { target, ...place, ...written, ...only }));
      } catch (error: unknown) {
        throw guardedRefusal(error);
      }
    },
    async folder(drive, path) {
      const make = async (at: string): Promise<string> => {
        const made = await told(client.call("files.mkdir", { target, drive, path: at }));
        done(made);
        return made.id;
      };
      try {
        return await make(path);
      } catch (error: unknown) {
        // A folder above it is missing: all of them, from the top.
        const above = path.lastIndexOf("/");
        if (above === -1 || refusalOf(error).kind !== "gone") throw error;
        await files.folder(drive, path.slice(0, above));
        return make(path);
      }
    },
    async move(entryId, drive, to) {
      done(await told(client.call("files.move", { target, entry: entryId, to_drive: drive, to })));
    },
    async remove(entryId) {
      done(await told(client.call("files.delete", { target, entry: entryId })));
    },
    async removeVersion(entryId, revision) {
      const asked = { target, entry: entryId, expected_revision: revision };
      try {
        done(await call("files.delete", asked));
      } catch (error: unknown) {
        throw guardedRefusal(error);
      }
    },
  };
  return files;
}
