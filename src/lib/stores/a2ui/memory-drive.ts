/**
 * An in-memory drive behind the Core API's `files.*`, `app.domains` and `accounts.domains` and the shell's
 * reads of its cache, for the tests of saved panels and the dev page only. It keeps names as a drive does
 * (one name once in a folder, whatever its case) and has the queue of `keeper-files`: a put is queued first,
 * may fail after that, holds its name while it waits, is in no listing then, and goes with the next flush; one
 * the server refuses is out of it again. A file is written over only by its revision. The nodes of its files are
 * `memory-graph.ts`'s.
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
  /** Whether the domain has a graph (`graphRoot` present); defaults to `true`. */
  readonly hasGraph?: boolean;
  /**
   * What the server answers every new file and folder with, as `keeper-files` hands it on: the put is out of the
   * queue again, and nothing the device lists says so beforehand.
   */
  readonly refuses?: "files.not_editor" | "files.too_large";
}

interface Entry {
  readonly id: string;
  readonly path: string;
  readonly dir: boolean;
  readonly text: string;
  readonly at: number;
  readonly revision: number;
}

/** What became of an entry, as `files.history` tells it. */
interface Happened {
  readonly id: string;
  readonly entry: Entry;
  readonly operation: "create" | "move" | "delete" | "restore";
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
  /** Those of them that are saved states: not the page beside them. */
  states(domain: string): Record<string, string>;
  /** How often a saved state was sent. */
  sent(): number;
  /** Puts a file there as another device would, its folders with it. */
  write(domain: string, path: string, text: string): string;
  setDomains(domains: readonly MemoryDomain[]): void;
  setState(state: DomainsAnswer["state"]): void;
  /** No server: folders cannot be made and bodies not fetched; a put waits in the queue. */
  setOffline(offline: boolean): void;
  /** Nothing is answered any more, whatever becomes of what was asked. */
  setSilent(silent: boolean): void;
  /**
   * What becomes of the next put. `lost`: it arrives, and its answer does not. `failed`: it is queued, and
   * fails then. `refused`: the server refuses it, and it stays queued, as a file whose folder was removed there
   * does; a plain refusal is `refuses` of the domain. `turned_away`: the connection is refused with the
   * same words, and the put stays queued. `dropped`: it is out of the queue again.
   * `silent`: it is queued, and nothing is answered from then on.
   */
  nextPut(end: NextPut): void;
  /** What waits goes to the drive; one whose name was taken meanwhile lies beside it. */
  flush(): void;
  /** What waited is gone, as if the service had stopped before it was written down. */
  emptyQueue(): void;
  /** The paths of what waits on this device. */
  waiting(): readonly string[];
  /** The next move, removal or reversal arrives, and its answer is lost; with `cut` the connection goes with it. */
  loseNextChange(cut?: "cut"): void;
  /** From now on this device hears of no change, though it is connected; `false`: of all of them at once. */
  setBehind(domain: string, behind: boolean): void;
  /** Gives everything on `domain` that has none its node, as the server's daily import does; `node-<entry>`. */
  import(domain: string): void;
  /** Moves or removes an entry as another device would. */
  change(domain: string, id: string, to: string | null): void;
  /** Where `id` lies, once the drive has it; `null` before that. */
  at(domain: string, id: string): { readonly path: string; readonly dir: boolean } | null;
  /** The entry at `path`. */
  idAt(domain: string, path: string): string | null;
  /** What a listing says of an entry's node. */
  showNodes(nodeOf: (id: string) => unknown): void;
}

export type NextPut =
  | "lost"
  | "failed"
  | "refused"
  | "turned_away"
  | "dropped"
  | "silent"
  | "copy"
  | "proposed";

const refusal = (code: string, reason: string): CoreError & Error =>
  Object.assign(new Error(`${code} ${reason}`), { code, reason, retryable: false }) as CoreError &
    Error;

const parentOf = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));
const fold = (path: string) => path.normalize("NFC").toLowerCase();

export function createMemoryDrive(domains: readonly MemoryDomain[]): MemoryDrive {
  let held = domains;
  let state: DomainsAnswer["state"] = "current";
  let offline = false;
  let silent = false;
  let next: NextPut | null = null;
  let queue: {
    domain: string;
    path: string;
    text: string;
    entryId?: string;
    expectedRevision?: string;
    proposed?: boolean;
  }[] = [];
  let lose = false;
  let cut = false;
  /** What this device knows of a domain where that is not what the server has. */
  let known: { domain: string; entries: Map<string, Entry> } | null = null;
  let made = 0;
  const nodes = new Set<string>();
  let nodeOf: (id: string) => unknown = () => undefined;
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
    const at = 1_780_000_000_000 + made;
    const entry = { id: `entry-${made}`, path, dir, text, at, revision: 1 };
    of(domain).set(fold(path), entry);
    happen(entry, "create");
    return entry;
  };
  const happened: Happened[] = [];
  const happen = (entry: Entry, operation: Happened["operation"]): string => {
    const id = `event-${happened.length + 1}`;
    happened.push({ id, entry, operation });
    return id;
  };
  /** The same bytes are the same content, whichever file holds them. */
  const contentOf = (text: string) => {
    let sum = 0x811c9dc5;
    for (const char of text) sum = Math.imul(sum ^ (char.codePointAt(0) ?? 0), 0x01000193) >>> 0;
    return `content-${text.length}-${sum.toString(16)}`;
  };
  const nameOf = (path: string) => path.slice(path.lastIndexOf("/") + 1);
  /** `entry` as it is once it has another place, no place, or its place again. */
  const change = (domain: string, entry: Entry, path: string | null, back = false): string => {
    const next = { ...entry, path: path ?? entry.path, revision: entry.revision + 1 };
    if (lose && cut) known = { domain, entries: new Map(of(domain)) };
    of(domain).delete(fold(entry.path));
    if (path !== null) of(domain).set(fold(path), next);
    return happen(next, path === null ? "delete" : back ? "restore" : "move");
  };
  /** The answer of a change that was made, unless it is lost on its way. */
  const answered = <T>(answer: T): T => {
    if (!lose) return answer;
    lose = false;
    offline = offline || cut;
    throw refusal("UNAVAILABLE", "unanswered");
  };
  const folders = (domain: string, path: string) => {
    const above = parentOf(path);
    if (above === "" || of(domain).has(fold(above))) return;
    folders(domain, above);
    add(domain, above, true);
  };
  /** The server's entry; a change of it goes by the revision this device knows. */
  const relied = (domain: string, id: string): { entry: Entry; heard: Entry | undefined } => {
    const entry = byId(domain, id);
    if (known?.domain !== domain) return { entry, heard: entry };
    return { entry, heard: [...known.entries.values()].find((one) => one.id === id) };
  };
  const reached = () => {
    if (offline) throw refusal("UNAVAILABLE", "offline");
  };
  const refused = (domain: string) => {
    const why = held.find(({ name }) => name === domain)?.refuses;
    if (why !== undefined) throw refusal("REFUSED", why);
  };
  const shown = (domain: string, { id, path, dir, at, text, revision }: Entry) => ({
    id,
    name: nameOf(path),
    drive: domain,
    path,
    kind: dir ? "dir" : "file",
    revision: String(revision),
    content_id: dir ? undefined : contentOf(text),
    mtime_ms: at,
    size: text.length,
    node: nodes.has(id)
      ? { id: `node-${id}`, title: nameOf(path), lifecycle: "active" }
      : nodeOf(id),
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
      domains: held.map(({ name, displayName, kind, readers, saidOutside, hasGraph }) => ({
        name,
        displayName,
        kind,
        graphRoot: hasGraph === false ? null : "01JQGSH00T1EWR00T000000R00",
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
      const here = known?.domain === domain ? known.entries : of(domain);
      if (at !== "" && here.get(fold(at))?.dir !== true) throw refusal("NOT_FOUND", "no_entry");
      const inside = [...here.values()].filter((entry) => parentOf(entry.path) === at);
      return { entries: inside.map((entry) => shown(domain, entry)) };
    },
    "files.mkdir": ({ drive, path }) => {
      const [domain, at] = [String(drive), String(path)];
      if (new TextEncoder().encode(at.slice(at.lastIndexOf("/") + 1)).byteLength > 255) {
        throw refusal("INVALID_ARGUMENT", "bad_name");
      }
      const there = of(domain).get(fold(at));
      if (there?.dir === true) return { outcome: "already_exists", id: there.id, path: there.path };
      if (there !== undefined) throw refusal("CONFLICT", "files.exists");
      const above = parentOf(at);
      if (above !== "" && !of(domain).has(fold(above))) throw refusal("NOT_FOUND", "no_entry");
      // What the device has already it answers by itself; only a new one is the server's.
      reached();
      refused(domain);
      return { outcome: "created", id: add(domain, at, true).id, path: at };
    },
    "files.put": ({ target, entry: old, expected_revision: expected, ...input }) => {
      const { drive, path, content, create } = input;
      const written = Uint8Array.from(atob(String(content)), (char) => char.charCodeAt(0));
      if (old !== undefined) {
        const { domain } = target as { domain: string };
        const entry = byId(domain, String(old));
        const text = new TextDecoder().decode(written);
        const waits = queue.some(
          (one) => one.domain === domain && one.entryId === entry.id && !one.proposed,
        );
        if (waits) {
          throw Object.assign(refusal("CONFLICT", "files.changed"), {
            data: { entry_id: entry.id, revision: String(entry.revision), waiting: true },
          });
        }
        if (String(entry.revision) !== expected) {
          throw Object.assign(refusal("CONFLICT", "files.changed"), {
            data: { entry_id: entry.id, revision: String(entry.revision), waiting: false },
          });
        }
        if (!offline) refused(domain);
        const end = next;
        next = null;
        if (end === "dropped") return { outcome: "dropped", dropped: "source_gone" };
        if (end === "copy") {
          const copyPath = entry.path.replace(/(\.[^.]+)$/, " (copy)$1");
          add(domain, copyPath, false, text);
          return { outcome: "conflict_copy", content_id: contentOf(text) };
        }
        if (end === "proposed") {
          queue.push({
            domain,
            path: entry.path,
            text,
            entryId: entry.id,
            expectedRevision: String(expected),
            proposed: true,
          });
          return { outcome: "proposed", entry_id: entry.id, content_id: contentOf(text) };
        }
        if (offline) {
          queue.push({
            domain,
            path: entry.path,
            text,
            entryId: entry.id,
            expectedRevision: String(expected),
          });
          return { outcome: "queued", entry_id: entry.id };
        }
        const updated = {
          ...entry,
          text,
          revision: entry.revision + 1,
        };
        of(domain).set(fold(entry.path), updated);
        if (end === "lost") throw refusal("UNAVAILABLE", "unanswered");
        return { outcome: "accepted", entry_id: entry.id, revision: String(updated.revision) };
      }
      const [domain, at] = [String(drive), String(path)];
      if (create !== true) throw refusal("INVALID_ARGUMENT", "a file is never written over here");
      const name = at.slice(at.lastIndexOf("/") + 1);
      if (new TextEncoder().encode(name).byteLength > 255) {
        throw refusal("INVALID_ARGUMENT", "bad_name");
      }
      const waits = queue.some(
        (one) => one.domain === domain && fold(one.path) === fold(at) && !one.proposed,
      );
      if (waits || of(domain).has(fold(at))) throw refusal("CONFLICT", "files.exists");
      const text = new TextDecoder().decode(written);
      if (!offline) refused(domain);
      const end = next;
      next = null;
      if (end === "dropped") return { outcome: "dropped", dropped: "source_gone" };
      if (end === "copy") {
        const copyPath = at.replace(/(\.[^.]+)$/, " (copy)$1");
        add(domain, copyPath, false, text);
        return { outcome: "conflict_copy", content_id: contentOf(text) };
      }
      if (end === "proposed") {
        queue.push({ domain, path: at, text, proposed: true });
        made += 1;
        return { outcome: "proposed", entry_id: `entry-${made}`, content_id: contentOf(text) };
      }
      const stays: readonly (NextPut | null)[] = ["failed", "refused", "turned_away", "silent"];
      if (offline || stays.includes(end)) {
        queue.push({ domain, path: at, text });
        if (end === "silent") silent = true;
        if (end === "refused") return { outcome: "refused", refused: "files.not_editor" };
        if (end === "turned_away") throw refusal("REFUSED", "sync.forbidden");
        if (end !== null) throw refusal("INTERNAL", "store_uncertain");
        made += 1;
        return { outcome: "queued", entry_id: `entry-${made}` };
      }
      const entry = add(domain, at, false, text);
      if (end === "lost") throw refusal("UNAVAILABLE", "unanswered");
      return { outcome: "accepted", entry_id: entry.id, revision: "1" };
    },
    "files.move": ({ entry: id, to_drive, to }) => {
      reached();
      const [domain, path] = [String(to_drive), String(to)];
      const { entry, heard } = relied(domain, String(id));
      const there = of(domain).get(fold(path));
      const taken = there !== undefined && there.id !== entry.id;
      if (taken || heard?.revision !== entry.revision) throw refusal("REFUSED", "conflict");
      return answered({ outcome: "accepted", event_id: change(domain, entry, path) });
    },
    "files.delete": ({ target, entry: id, expected_revision: expected }) => {
      reached();
      const { domain } = target as { domain: string };
      const { entry, heard } = relied(domain, String(id));
      const same = [entry, heard].every((one) => String(one?.revision) === expected);
      if (!same) throw refusal("CONFLICT", "files.changed");
      return answered({ outcome: "accepted", event_id: change(domain, entry, null) });
    },
    "files.reverse": ({ target, event_id }) => {
      reached();
      const { domain } = target as { domain: string };
      const event = happened.find(({ id }) => id === event_id);
      if (event?.operation !== "delete") throw refusal("REFUSED", "invalid_change");
      if (of(domain).has(fold(event.entry.path))) throw refusal("REFUSED", "conflict");
      const event_ = change(domain, event.entry, event.entry.path, true);
      return answered({ outcome: "accepted", event_id: event_ });
    },
    "files.history": ({ entity }) => {
      reached();
      const events = happened.filter(({ entry }) => entry.id === entity);
      return {
        scanned_through: String(happened.length),
        events: events.map(({ id, entry, operation }) => ({
          event: { id },
          ops: [
            {
              entity_id: entry.id,
              operation,
              after_value: operation === "move" ? { name: nameOf(entry.path) } : {},
            },
          ],
        })),
      };
    },
  };
  const client = {
    async call(operation: string, input: unknown) {
      calls.push({ operation, input });
      if (silent) throw refusal("UNAVAILABLE", "unanswered");
      const answer = operations[operation];
      if (answer === undefined) throw refusal("NOT_FOUND", "unknown_operation");
      return answer((input ?? {}) as Record<string, unknown>);
    },
    watch() {
      throw refusal("NOT_FOUND", "unknown_operation");
    },
  } as unknown as CoreClient;

  const files = (domain: string, so: (path: string) => boolean = () => true) =>
    Object.fromEntries(
      [...of(domain).values()]
        .filter(({ dir, path }) => !dir && so(path))
        .map(({ path, text }) => [path, text]),
    );
  const isState = (path: string) => path.endsWith(".json");
  return {
    client,
    calls,
    states: (domain) => files(domain, isState),
    sent: () =>
      calls.filter(({ operation, input }) => {
        const { path } = (input ?? {}) as { path?: unknown };
        return operation === "files.put" && typeof path === "string" && isState(path);
      }).length,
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
    files: (domain) => files(domain),
    write(domain, path, text) {
      folders(domain, path);
      return add(domain, path, false, text).id;
    },
    setDomains(domains) {
      held = domains;
    },
    setState(of) {
      state = of;
    },
    setOffline(is) {
      offline = is;
      known = null;
    },
    setSilent(is) {
      silent = is;
    },
    loseNextChange(with_) {
      lose = true;
      cut = with_ === "cut";
    },
    setBehind(domain, behind) {
      known = behind ? { domain, entries: new Map(of(domain)) } : null;
    },
    import(domain) {
      for (const { id } of of(domain).values()) nodes.add(id);
    },
    change(domain, id, to) {
      change(domain, byId(domain, id), to);
    },
    nextPut(end) {
      next = end;
    },
    flush() {
      const gone = queue;
      queue = [];
      for (const { domain, path, text, entryId, expectedRevision } of gone) {
        if (entryId !== undefined) {
          const existing = [...of(domain).values()].find((one) => one.id === entryId);
          if (existing !== undefined && String(existing.revision) === expectedRevision) {
            of(domain).set(fold(existing.path), {
              ...existing,
              text,
              revision: existing.revision + 1,
            });
            continue;
          }
          add(domain, path.replace(/(\.[^.]+)$/, " (copy)$1"), false, text);
          continue;
        }
        const taken = of(domain).has(fold(path));
        add(domain, taken ? path.replace(/(\.[^.]+)$/i, " (copy)$1") : path, false, text);
      }
    },
    emptyQueue() {
      queue = [];
    },
    waiting: () => queue.map(({ path }) => path),
    at: (domain, id) => [...of(domain).values()].find((entry) => entry.id === id) ?? null,
    idAt: (domain, path) => of(domain).get(fold(path))?.id ?? null,
    showNodes(of) {
      nodeOf = of;
    },
  };
}
