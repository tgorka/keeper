/**
 * What a page needs of its drive, over the Core API and the shell's reads of the device cache. The
 * answers are read here once, the refusals sorted here once; nothing else of Keeperbook knows how
 * `files.*` answers.
 */
import type { CoreClient } from "@/lib/core";
import { isCoreError } from "@/lib/core";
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
  | "other";

export class FileRefusal extends Error {
  readonly kind: RefusalKind;
  constructor(kind: RefusalKind, message: string) {
    super(message);
    this.name = "FileRefusal";
    this.kind = kind;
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
    if (reason === "not_held" || reason === "unknown_operation") return "not_held";
    if (code === "UNAVAILABLE" || reason === "offline" || reason === "unanswered") return "offline";
    if (reason === "too_large") return "too_large";
    if (reason === "not_text") return "not_text";
    if (code === "NOT_FOUND") return "gone";
    if (code === "PERMISSION_DENIED" || code === "FORBIDDEN" || FORBIDDEN.test(reason)) {
      return "forbidden";
    }
    return "other";
  })();
  return new FileRefusal(kind, message);
}

type Bag = Record<string, unknown>;
const isBag = (value: unknown): value is Bag => typeof value === "object" && value !== null;
const textIn = (bag: Bag, key: string): string | null => {
  const value = bag[key];
  return typeof value === "string" && value !== "" ? value : null;
};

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
  };
}

/** What became of a put. */
export type PutResult =
  /** The drive has it. */
  | { readonly kind: "saved"; readonly entryId: string; readonly contentId: string | null }
  /** This device sends it when it can. */
  | { readonly kind: "queued"; readonly entryId: string; readonly contentId: string | null }
  /** Another version was there first: these bytes lie beside it, at `copyId`. */
  | { readonly kind: "copy"; readonly copyId: string | null };

/** The most bytes `files.put` takes inline (3 MiB less 64 KiB), and the most a page is read back of. */
export const PUT_MAX_BYTES = 3 * 1024 * 1024 - 64 * 1024;
export const PAGE_MAX_BYTES = 2 * 1024 * 1024;

function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let at = 0; at < bytes.length; at += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  }
  return btoa(binary);
}

function putResult(answer: unknown): PutResult {
  const bag = isBag(answer) ? answer : {};
  const outcome = textIn(bag, "outcome") ?? "accepted";
  const entryId = textIn(bag, "entry_id") ?? "";
  const contentId = textIn(bag, "content_id");
  if (outcome === "refused" || outcome === "dropped") {
    const why = textIn(bag, "refused") ?? textIn(bag, "dropped") ?? "";
    throw new FileRefusal(FORBIDDEN.test(why) ? "forbidden" : "other", why);
  }
  if (outcome === "conflict_copy") {
    return { kind: "copy", copyId: isBag(bag.conflict) ? textIn(bag.conflict, "entry_id") : null };
  }
  if (outcome === "queued") return { kind: "queued", entryId, contentId };
  const made = isBag(bag.recreated) ? textIn(bag.recreated, "entry_id") : null;
  return { kind: "saved", entryId: made ?? entryId, contentId };
}

/** The shell's reads of the device cache; a test gives its own. */
export interface CacheReads {
  get(domain: string, entryId: string): Promise<unknown>;
  text(domain: string, entryId: string): Promise<{ text: string }>;
  /** What the cache holds; rejects for what is not in it, and fetches nothing. */
  bytes(domain: string, entryId: string): Promise<ArrayBuffer>;
}

const SHELL_READS: CacheReads = {
  get: (domain, entryId) => filesReadonlyGet(domain, entryId),
  text: (domain, entryId) => filesReadonlyText(domain, entryId),
  bytes: (domain, entryId) => filesReadonlyBytes(domain, entryId),
};

export interface PageFiles {
  /** The entry as this device knows it, its body brought here. */
  stat(entryId: string): Promise<FileEntry>;
  text(entryId: string): Promise<string>;
  /** The body as it is on this device; `gone` or another refusal where it is not. Never fetches. */
  bytes(entryId: string): Promise<ArrayBuffer>;
  /** Brings a file's body to this device. */
  bring(entryId: string): Promise<void>;
  drives(): Promise<{ name: string; rootId: string }[]>;
  /** Everything in a folder; `null` where there is no such folder. */
  list(at: { drive: string; path: string }): Promise<FileEntry[] | null>;
  put(
    at: { entry: string } | { drive: string; path: string },
    bytes: Uint8Array,
  ): Promise<PutResult>;
  /** Makes the folder, and every one above it that is missing. */
  folder(drive: string, path: string): Promise<string>;
  move(entryId: string, drive: string, to: string): Promise<void>;
  /** To the drive's trash, as every file: its versions stay with the server. */
  remove(entryId: string): Promise<void>;
}

/** The most pages of one folder read: 100 of 500 entries. */
const MOST_PAGES = 100;

export function pageFiles(
  client: CoreClient,
  target: DomainTarget,
  reads: CacheReads = SHELL_READS,
): PageFiles {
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
  const files: PageFiles = {
    async stat(entryId) {
      const answer = await told(client.call("files.get", { target, entry: entryId }));
      const entry = entryOf(answer.entry);
      if (entry === null) throw new FileRefusal("other", "the drive told nothing of this page");
      return entry;
    },
    async text(entryId) {
      return (await told(reads.text(target.domain, entryId))).text;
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
    async put(at, bytes) {
      // Keeper's own editor, at the person's hand: the file keeps the mark that its text is theirs.
      const written = { content: toBase64(bytes), written: true };
      return putResult(await told(client.call("files.put", { target, ...at, ...written })));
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
  };
  return files;
}
