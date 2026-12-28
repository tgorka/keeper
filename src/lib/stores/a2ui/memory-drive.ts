/**
 * An in-memory drive behind the Core API's `files.*`, `app.domains` and `accounts.domains` and the shell's
 * reads of its cache, for the tests of saved panels and the dev page only. It keeps names as a drive does
 * (one name once in a folder, whatever its case) and knows nothing of rights, revisions or conflicts.
 */
import type { CoreClient } from "@/lib/core";
import type { DomainAnswer, DomainsAnswer } from "@/lib/core/gen/modules/accounts";
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import type { ReadOnlyRootVm } from "@/lib/ipc/gen/ReadOnlyRootVm";

export const MEMORY_SERVER = "https://hq.example.org";

export interface MemoryDomain {
  readonly name: string;
  readonly displayName: string;
  readonly kind: DomainAnswer["kind"];
  /** Who reads it, the person at work first; `null` while that is not known. */
  readonly readers: readonly string[] | null;
  /** What its server says of saved panels; left out where it says nothing. */
  readonly saidOutside?: boolean;
  readonly writable?: boolean;
}

interface Entry {
  readonly id: string;
  readonly path: string;
  readonly dir: boolean;
  readonly text: string;
  readonly at: number;
}

export interface MemoryDrive {
  readonly client: CoreClient;
  /** What the shell answers beside the Core API. */
  readonly shell: {
    filesReadonlyRoots(): Promise<ReadOnlyRootVm[]>;
    filesReadonlyGet(domain: string, entryId: string): Promise<undefined>;
    filesReadonlyText(domain: string, entryId: string): Promise<{ text: string }>;
  };
  /** The operations asked for, in order. */
  readonly calls: readonly { readonly operation: string; readonly input: unknown }[];
  /** The files of `domain`, by path. */
  files(domain: string): Record<string, string>;
  /** Puts a file there as another device would, its folders with it. */
  write(domain: string, path: string, text: string): string;
  setDomains(domains: readonly MemoryDomain[]): void;
  setState(state: DomainsAnswer["state"]): void;
  /** Every `files.*` and every read of a body is refused for want of a connection. */
  setOffline(offline: boolean): void;
  /** The next put arrives, and its answer is lost on the way. */
  loseNextAnswer(): void;
}

const refusal = (code: string, reason: string): CoreError & Error =>
  Object.assign(new Error(`${code} ${reason}`), { code, reason, retryable: false }) as CoreError &
    Error;

const parentOf = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));
const fold = (path: string) => path.normalize("NFC").toLowerCase();

export function createMemoryDrive(domains: readonly MemoryDomain[]): MemoryDrive {
  let held = domains;
  let state: DomainsAnswer["state"] = "current";
  let offline = false;
  let lose = false;
  let made = 0;
  const calls: { operation: string; input: unknown }[] = [];
  const entries = new Map<string, Map<string, Entry>>();
  const of = (domain: string) => {
    let map = entries.get(domain);
    if (map === undefined) {
      map = new Map();
      entries.set(domain, map);
    }
    return map;
  };
  const add = (domain: string, path: string, dir: boolean, text = ""): Entry => {
    made += 1;
    const entry = { id: `entry-${made}`, path, dir, text, at: 1_780_000_000_000 + made };
    of(domain).set(fold(path), entry);
    return entry;
  };
  const folders = (domain: string, path: string) => {
    const above = parentOf(path);
    if (above === "" || of(domain).has(fold(above))) return;
    folders(domain, above);
    add(domain, above, true);
  };
  const reached = () => {
    if (offline) throw refusal("UNAVAILABLE", "offline");
  };
  const shown = (domain: string, { id, path, dir, at, text }: Entry) => ({
    id,
    name: path.slice(path.lastIndexOf("/") + 1),
    drive: domain,
    path,
    kind: dir ? "dir" : "file",
    revision: "1",
    content_id: dir ? undefined : `content-${id}`,
    mtime_ms: at,
    size: text.length,
  });
  const byId = (domain: string, id: string): Entry => {
    const found = [...of(domain).values()].find((entry) => entry.id === id);
    if (found === undefined) throw refusal("NOT_FOUND", "no_entry");
    return found;
  };

  const operations: Record<string, (input: Record<string, unknown>) => unknown> = {
    "app.domains": () => ({
      domains: held.map(({ name }) => ({ server: MEMORY_SERVER, domain: name })),
    }),
    "accounts.domains": () => ({
      state,
      readAtMs: 1,
      left: [],
      domains: held.map(({ name, displayName, kind, readers, saidOutside }) => ({
        name,
        displayName,
        kind,
        ...(saidOutside === true ? { savedPanelsOutside: true } : {}),
        members:
          readers?.map((reader, index) => ({
            actorId: reader.toLowerCase(),
            name: reader,
            me: index === 0,
          })) ?? null,
      })),
    }),
    // From the replica, so offline as online.
    "files.ls": ({ drive, path }) => {
      const domain = String(drive);
      const at = String(path);
      if (at !== "" && of(domain).get(fold(at))?.dir !== true)
        throw refusal("NOT_FOUND", "no_entry");
      const inside = [...of(domain).values()].filter((entry) => parentOf(entry.path) === at);
      return { entries: inside.map((entry) => shown(domain, entry)) };
    },
    "files.mkdir": ({ drive, path }) => {
      reached();
      const [domain, at] = [String(drive), String(path)];
      const there = of(domain).get(fold(at));
      if (there?.dir === true) return { outcome: "already_exists", id: there.id, path: there.path };
      if (there !== undefined) throw refusal("CONFLICT", "files.exists");
      const above = parentOf(at);
      if (above !== "" && !of(domain).has(fold(above))) throw refusal("NOT_FOUND", "no_entry");
      return { outcome: "created", id: add(domain, at, true).id, path: at };
    },
    "files.put": ({ drive, path, content, create }) => {
      reached();
      const [domain, at] = [String(drive), String(path)];
      if (create !== true) throw refusal("INVALID_ARGUMENT", "a file is never written over here");
      if (of(domain).has(fold(at))) throw refusal("CONFLICT", "files.exists");
      const bytes = Uint8Array.from(atob(String(content)), (char) => char.charCodeAt(0));
      const entry = add(domain, at, false, new TextDecoder().decode(bytes));
      if (lose) {
        lose = false;
        throw refusal("UNAVAILABLE", "unanswered");
      }
      return { outcome: "accepted", entry_id: entry.id, revision: "1" };
    },
  };
  const client = {
    async call(operation: string, input: unknown) {
      calls.push({ operation, input });
      const answer = operations[operation];
      if (answer === undefined) throw refusal("NOT_FOUND", "unknown_operation");
      return answer((input ?? {}) as Record<string, unknown>);
    },
    watch() {
      throw refusal("NOT_FOUND", "unknown_operation");
    },
  } as unknown as CoreClient;

  return {
    client,
    calls,
    shell: {
      filesReadonlyRoots: async () =>
        held.map(({ name, writable = true }) => ({
          domain: name,
          drive: name,
          label: name,
          rootId: `root-${name}`,
          write: { writable, reason: writable ? null : "You read here." },
          freshness: { asOfMs: null, state: "current", sentence: null },
        })) as ReadOnlyRootVm[],
      filesReadonlyGet: async (domain, entryId) => {
        reached();
        byId(domain, entryId);
        return undefined;
      },
      filesReadonlyText: async (domain, entryId) => ({ text: byId(domain, entryId).text }),
    },
    files: (domain) =>
      Object.fromEntries(
        [...of(domain).values()].filter(({ dir }) => !dir).map(({ path, text }) => [path, text]),
      ),
    write(domain, path, text) {
      folders(domain, path);
      return add(domain, path, false, text).id;
    },
    setDomains(next) {
      held = next;
    },
    setState(next) {
      state = next;
    },
    setOffline(next) {
      offline = next;
    },
    loseNextAnswer() {
      lose = true;
    },
  };
}
