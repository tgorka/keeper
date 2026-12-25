/**
 * What a page needs of its drive, over the Core API and the shell's reads of the device cache. The
 * answers are read here once, the refusals sorted here once; nothing else of Keeperbook knows how
 * `files.*` answers.
 */
import type { CoreClient } from "@/lib/core";
import { isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { filesReadonlyBytes, filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import { foldName } from "../page-name";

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
  /** This core does not know a word of the question. */
  | "not_understood"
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
  get(domain: string, entryId: string): Promise<unknown>;
  /** The newest version this device has, or the one with content `contentId`. */
  text(domain: string, entryId: string, contentId?: string): Promise<{ text: string }>;
  /** What the cache holds; rejects for what is not in it, and fetches nothing. */
  bytes(domain: string, entryId: string): Promise<ArrayBuffer>;
}

const SHELL_READS: CacheReads = {
  get: (domain, entryId) => filesReadonlyGet(domain, entryId),
  text: (domain, entryId, contentId) => filesReadonlyText(domain, entryId, contentId),
  bytes: (domain, entryId) => filesReadonlyBytes(domain, entryId),
};

export interface PageFiles {
  /** The entry as this device knows it, its body brought here. */
  stat(entryId: string): Promise<FileEntry>;
  text(entryId: string): Promise<string>;
  /** What the drive calls these bytes, reckoned here. */
  digest(bytes: Uint8Array<ArrayBuffer>): Promise<string>;
  /** Which of these contents the file ever had, as far as its history is told. */
  had(entryId: string, contentIds: readonly string[]): Promise<ReadonlySet<string>>;
  /** The file as it was at `revision`; `null` where nobody can tell any more, or not now. */
  textAt(entryId: string, revision: string): Promise<string | null>;
  /** The body as it is on this device; `gone` or another refusal where it is not. Never fetches. */
  bytes(entryId: string): Promise<ArrayBuffer>;
  /** Brings a file's body to this device. */
  bring(entryId: string): Promise<void>;
  drives(): Promise<{ name: string; rootId: string }[]>;
  /** Everything in a folder; `null` where there is no such folder. */
  list(at: { drive: string; path: string }): Promise<FileEntry[] | null>;
  /** Refused with `changed` or `exists` rather than written over anything the caller has not read. */
  put(at: PutPlace, bytes: Uint8Array): Promise<PutResult>;
  /** Makes the folder, and every one above it that is missing. */
  folder(drive: string, path: string): Promise<string>;
  move(entryId: string, drive: string, to: string): Promise<void>;
  /** To the drive's trash, as every file: its versions stay with the server. */
  remove(entryId: string): Promise<void>;
  /** The same of this very version only; `changed` where it is another, or the core cannot promise it. */
  removeVersion(entryId: string, revision: string): Promise<void>;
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
  const call = client.call as (operation: string, input: unknown) => Promise<unknown>;
  /** Whether the core takes `expected_revision` and `create`. */
  let relies = true;

  /**
   * With a core that writes over whatever is there: looks before and after, and puts back what it went
   * over, so that both versions stand in the file's history and the caller hears of the other one.
   */
  async function putAndLook(at: PutPlace, put: () => Promise<PutResult>): Promise<PutResult> {
    if ("entry" in at) {
      if ((await files.stat(at.entry)).revision !== at.expected) {
        throw new FileRefusal("changed", "the file has another version");
      }
    } else {
      const above = at.path.slice(0, Math.max(0, at.path.lastIndexOf("/")));
      const beside = (await files.list({ drive: at.drive, path: above })) ?? [];
      const name = foldName(at.path.slice(above === "" ? 0 : above.length + 1));
      if (beside.some((one) => foldName(one.name) === name)) {
        throw new FileRefusal("exists", "the name is taken");
      }
    }
    const result = await put();
    if (result.kind !== "saved") return result;
    const answer = await told(
      call("files.versions", { target, entry: result.entryId, limit: 2 }),
    ).catch((error: unknown) => {
      logFailure("keeperbook.versions")(error);
      return null;
    });
    // Not told: nobody can say what it went over, so nobody says that it is safe either.
    if (!isBag(answer) || !Array.isArray(answer.versions)) return { ...result, revision: null };
    const [mine, under] = answer.versions.map((one: unknown) => ({
      revision: isBag(one) ? textIn(one, "revision") : null,
      contentId: isBag(one) ? textIn(one, "content_id") : null,
    }));
    if (mine?.contentId == null || mine.contentId !== result.contentId) {
      return { ...result, revision: null };
    }
    // A version is named by the revision that gave the file its content; a rename since raises the file's own.
    const known = "entry" in at && under?.revision != null && !isLater(under.revision, at.expected);
    if (under?.revision == null || known) {
      return { ...result, revision: mine.revision };
    }
    await told(
      call("files.restore", {
        target,
        entry: result.entryId,
        revision: under.revision,
        over: mine.revision,
      }),
    );
    throw "entry" in at
      ? new FileRefusal("changed", "another version came first")
      : new FileRefusal("exists", "another file came first");
  }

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
      const versions = isBag(answer) && Array.isArray(answer.versions) ? answer.versions : [];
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
    async put(at, bytes) {
      // Keeper's own editor, at the person's hand: the file keeps the mark that its text is theirs.
      const written = { content: toBase64(bytes), written: true };
      const place = "entry" in at ? { entry: at.entry } : { drive: at.drive, path: at.path };
      const asked = { target, ...place, ...written };
      if (relies) {
        const only = "entry" in at ? { expected_revision: at.expected } : { create: true };
        try {
          return putResult(await told(call("files.put", { ...asked, ...only })));
        } catch (error: unknown) {
          if (refusalOf(error).kind !== "not_understood") throw error;
          relies = false;
        }
      }
      return putAndLook(at, async () => putResult(await told(call("files.put", asked))));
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
        if (relies) return done(await told(call("files.delete", asked)));
      } catch (error: unknown) {
        if (refusalOf(error).kind !== "not_understood") throw error;
        relies = false;
      }
      throw new FileRefusal("changed", "this core cannot delete one version only");
    },
  };
  return files;
}
