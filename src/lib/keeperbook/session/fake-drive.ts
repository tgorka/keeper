/**
 * Test-only: a drive with its live files, as `files.*` answers over the Core API. One server, and one
 * `FakeDrive` for each device that holds it: a device has its own copy of the files, its own queue and its own part of a
 * live text, so it can be behind, offline or killed by itself. It holds what the tests need of the core's
 * rules: a put that names a version is refused over any other, one that waits is a conflict copy later, a live text runs
 * ahead of its file, and every refusal has its real code.
 */
import type { ChangeSet } from "@codemirror/state";
import { splicesToChangeSet } from "@/components/viewers/live/collab-state";
import type { CoreClient } from "@/lib/core";
import { pageSplices } from "../page-diff";
import { foldName } from "../page-naming";
import type { CacheReads } from "./page-files";
import { changeOf, pageChangeSet, splicesOf } from "./page-lines";

export const TARGET = { server: "https://hq.example", domain: "alpha" };

interface FakeFile {
  id: string;
  drive: string;
  path: string;
  text: string;
  revision: number;
  /** When somebody last wrote it; its revision stands for that until then. */
  writtenMs?: number;
  versions: { revision: number; text: string }[];
}

/** What a device's copy of the drive has of a file. */
interface Known {
  text: string;
  revision: number;
}

interface LiveRow {
  text: string;
  /** The version of the file it has taken in. */
  base: Known;
  /** Which of the pages' own acts it holds, kept with it; a new opening of the file knows of none. */
  readonly holds: Map<string, number>;
  readonly opening: string;
}

/** A live text on one device: with what is written here and not sent yet. */
interface LocalLive {
  row: LiveRow;
  text: string;
  /** The server's text this one goes back to. */
  synced: string;
  version: number;
  history: ChangeSet[];
  applied: Map<string, number>;
  /** {@link LiveRow.holds}, with what was not sent yet. */
  holds: Map<string, number>;
  watchers: Set<(event: unknown) => void>;
  /** Who is on it, as it was told last: every event says it again. */
  peers: unknown;
}

interface Waiting {
  id: string;
  path: string;
  text: string;
  /** `null` for a new file. */
  expected: number | null;
}

type Bag = Record<string, unknown>;

export const contentOf = (text: string): string => {
  let hash = 0;
  for (let at = 0; at < text.length; at += 1) hash = (hash * 31 + text.charCodeAt(at)) | 0;
  return `sha256:${hash}-${text.length}`;
};

const refusal = (code: string, reason: string, message = reason) => ({
  code,
  reason,
  message,
  retryable: code === "UNAVAILABLE",
});
const changedThere = () => refusal("CONFLICT", "files.changed", "The file changed.");
const nameTaken = () => refusal("CONFLICT", "files.exists", "The name is taken.");
const nameOf = (path: string) => path.slice(path.lastIndexOf("/") + 1);

/**
 * Both changes of one text, as the core brings two people's together: page lines are compared by their names, and
 * what arrived on both sides, by an outbox and a put perhaps, is taken once.
 */
function both(base: string, mine: string, theirs: string): string {
  if (mine === base || mine === theirs) return theirs;
  if (theirs === base) return mine;
  const others = pageSplices(base, theirs);
  const [there, before] = [theirs, base].map((text) => new Set(text.match(/.*\n/g)));
  const own = pageSplices(base, mine).flatMap(({ from, to, insert }) => {
    const same = others.some(
      (one) => one.from === from && one.to === to && one.insert.includes(insert),
    );
    if (same && !insert.includes("\n")) return [];
    const left = insert.replace(/.*\n/g, (line) =>
      line.includes(' id="') && there.has(line) && !before.has(line) ? "" : line,
    );
    return left === "" && from === to ? [] : [{ from, to, insert: left }];
  });
  const change = changeOf(own, base.length).map(changeOf(others, base.length));
  return splicesOf(change).reduceRight(
    (text, { from, to, insert }) => text.slice(0, from) + insert + text.slice(to),
    theirs,
  );
}

export class FakeServer {
  readonly files = new Map<string, FakeFile>();
  readonly folders = new Set([""]);
  /** What was put, byte for byte, by its content: a picture is no text. */
  readonly bodies = new Map<string, Uint8Array<ArrayBuffer>>();
  readonly live = new Map<string, LiveRow>();
  readonly devices = new Set<FakeDrive>();
  made = 0;
  /** The nodes of files, by entry: one active node each, whoever asks (`file-refs.ts` of the server). */
  readonly nodes = new Map<string, FakeNode>();
}

export interface FakeNode {
  readonly id: string;
  title: string;
  lifecycle: "active" | "archived";
}

export class FakeDrive {
  /** What windows threw when they were told something. */
  readonly failures: unknown[] = [];
  readonly calls: { operation: string; input: Bag }[] = [];
  knowsLive = true;
  /** Whether the core takes `expected_revision` and `create`, and a `writer`. */
  relies = true;
  knowsWriters = true;
  /** What every live edit is refused with. */
  refuses: string | null = null;
  /** Whether this device's core keeps with a live text which acts it holds. */
  knowsHolds = true;
  private openings = 0;
  /** It names no writer any more: others came after them. */
  forgetsWriters = false;
  liveStatus: string | null = null;
  liveMax = 512 * 1024;
  role: "editor" | "reader" = "editor";
  offline = false;
  held = true;
  mayWrite = true;
  noWriter = false;
  /** Whether this device has the graph: a computer has, a tablet has not. */
  graph = false;
  /** The tags of a file's node, by its entry. */
  readonly tags = new Map<string, string[]>();
  /** What this device's copy of the graph has; behind the server while it lags. */
  private readonly mapped = new Map<string, FakeNode>();
  /** This device's copy hears of nothing until {@link replicate}. */
  lagging = false;
  /** What a put is answered instead of being done at once: it waits in the queue. */
  answers: "sent" | "proposed" | null = null;
  /** Puts are done, and their answers lost. */
  losesAnswers = false;
  /** So many live answers more say that edits still wait to be sent. */
  outboxLag = 0;
  /** Called after each put was decided and before it is answered. */
  onPut: (() => void) | null = null;
  /** Called with every operation before it is done; what it throws is the answer. */
  onCall: ((operation: string, input: Bag) => void) | null = null;
  /** The same after it is done. */
  onAnswer: ((operation: string, input: Bag) => void) | null = null;
  private readonly copy = new Map<string, Known>();
  private readonly queue: Waiting[] = [];
  private readonly local = new Map<string, LocalLive>();
  private readonly looks = new Set<() => void>();
  private readonly gates = new Map<string, Promise<void>>();

  constructor(
    private readonly name = "main",
    private readonly server = new FakeServer(),
  ) {
    server.devices.add(this);
    for (const { id, text, revision } of server.files.values()) {
      this.copy.set(id, { text, revision });
    }
  }

  /** Another device that holds the same drive. */
  twin(): FakeDrive {
    return new FakeDrive(this.name, this.server);
  }

  get files(): Map<string, FakeFile> {
    return this.server.files;
  }
  get folders(): Set<string> {
    return this.server.folders;
  }
  /** What this device's part of a live text names of the pages' own acts. */
  localHolds(id: string): Iterable<[string, number]> {
    return this.local.get(id)?.holds ?? [];
  }

  get live(): Map<string, LiveRow> {
    return this.server.live;
  }
  /** How many puts of this device wait. */
  get waiting(): number {
    return this.queue.length;
  }

  // ---- What others do ------------------------------------------------------

  file(id: string, path: string, text: string): FakeFile {
    const versions = [{ revision: 1, text }];
    const file: FakeFile = { id, drive: this.name, path, text, revision: 1, versions };
    this.files.set(id, file);
    this.told(id);
    return file;
  }

  /** Somebody else writes the file; this device sees it at once unless `unseen`. */
  outside(id: string, text: string, { unseen = false } = {}): void {
    const { lagging } = this;
    this.lagging ||= unseen;
    this.write(id, text);
    this.lagging = lagging;
  }

  /** The file has another version, and no live text has heard of it. */
  write(id: string, text: string): void {
    const file = this.need(id);
    file.text = text;
    file.revision += 1;
    file.writtenMs = Date.now();
    file.versions.push({ revision: file.revision, text });
    this.told(id);
  }

  /** The file is at a new version: the devices that can hear it know. */
  private told(id: string): void {
    for (const device of this.server.devices) {
      if (!device.offline && !device.lagging) device.replicate(id);
    }
  }

  /** Brings this device's copy of a file, or of all, up to date. */
  replicate(id?: string): void {
    for (const one of id === undefined ? [...this.copy.keys(), ...this.files.keys()] : [id]) {
      const file = this.files.get(one);
      if (file === undefined) this.copy.delete(one);
      else this.copy.set(one, { text: file.text, revision: file.revision });
    }
  }

  /** The body of a file is not on this device. */
  forget(id: string): void {
    this.copy.delete(id);
  }

  /** Somebody else on the live file. */
  liveEdit(id: string, text: string, more: Bag = {}): void {
    const row = this.live.get(id);
    if (row === undefined) throw new Error("not live");
    row.text = text;
    this.toldLive(id, more);
  }

  private toldLive(id: string, more: Bag = {}): void {
    for (const device of this.server.devices) device.pull(id, more);
  }

  /** Takes in what the server's live text has, over what waits here. */
  private pull(id: string, more: Bag = {}): void {
    const local = this.local.get(id);
    const row = this.live.get(id);
    if (local === undefined || row === undefined || local.row !== row || this.offline) return;
    if (local.synced === row.text) return;
    const next = both(local.synced, local.text, row.text);
    local.synced = row.text;
    for (const [by, last] of row.holds)
      local.holds.set(by, Math.max(last, local.holds.get(by) ?? 0));
    this.turn(id, local, next, more);
  }

  /** The live text on this device is `next` now, by what others did. */
  private turn(id: string, local: LocalLive, next: string, more: Bag = {}): void {
    if (next === local.text) return;
    local.history.push(pageChangeSet(local.text, next));
    local.text = next;
    local.version += 1;
    this.follow(id, { text: next, ...more });
  }

  /** Sends what was written here to the server's live text. */
  private push(id: string): void {
    const local = this.local.get(id);
    if (local === undefined || this.offline || local.row !== this.live.get(id)) return;
    if (local.text === local.synced) return;
    const { row } = local;
    for (const [by, last] of local.holds) row.holds.set(by, Math.max(last, row.holds.get(by) ?? 0));
    row.text = both(local.synced, local.text, row.text);
    local.synced = row.text;
    this.turn(id, local, row.text);
    this.toldLive(id);
  }

  /** What this device's live file tells its followers. */
  follow(id: string, more: Bag = {}): void {
    const local = this.local.get(id);
    if (local === undefined) return;
    local.peers = more.peers ?? local.peers;
    const event = {
      kind: "sync",
      text: null,
      role: this.role,
      no_eligible_writer: this.noWriter,
      link_state: this.offline ? "offline" : "connected",
      peers: local.peers,
      ...this.liveState(id, local),
      ...more,
    };
    for (const emit of [...local.watchers]) {
      // What a window makes of it is not the core's: its failure would be another window's lost answer.
      try {
        emit(event);
      } catch (error: unknown) {
        this.failures.push(error);
      }
    }
  }

  watched(id: string): boolean {
    return (this.local.get(id)?.watchers.size ?? 0) > 0;
  }

  /** The server saves a live text to its file, as it does by itself now and then. */
  checkpoint(id: string): void {
    const row = this.live.get(id);
    const file = this.files.get(id);
    if (row === undefined || file === undefined) return;
    this.takeFile(id);
    if (row.base.revision !== file.revision) {
      throw refusal("FAILED_PRECONDITION", "files_live.too_large");
    }
    if (row.text !== file.text) this.write(id, row.text);
    row.base = { text: file.text, revision: file.revision };
    // Everybody on it hears which version of the file it is at now.
    for (const device of this.server.devices) if (!device.offline) device.follow(id);
  }

  /** A live text takes in what was written to its file by other ways. */
  private takeFile(id: string): void {
    const row = this.live.get(id);
    const file = this.files.get(id);
    if (row === undefined || file === undefined || file.revision === row.base.revision) return;
    const next = both(row.base.text, file.text, row.text);
    // As the server does: what does not fit is not merged, now or ever, and nobody on the row is told.
    if (next.length > this.liveMax) return;
    row.base = { text: file.text, revision: file.revision };
    if (next === row.text) return;
    row.text = next;
    this.toldLive(id);
  }

  /** The server saves a live text, and has it no more. */
  closeLive(id: string): void {
    const row = this.live.get(id);
    if (row === undefined) return;
    const file = this.files.get(id);
    this.live.delete(id);
    if (file !== undefined && file.text !== row.text) this.write(id, row.text);
    for (const device of this.server.devices) device.follow(id, { kind: "closed" });
  }

  /** The connection is there again: this device hears everything, and its queue goes. */
  back(): void {
    this.offline = false;
    this.replicate();
    for (const id of this.local.keys()) {
      this.pull(id);
      this.push(id);
      this.follow(id);
    }
    this.letGo();
  }

  /** The queue goes, oldest first. It relies on nothing any more: what clashes is kept beside the file. */
  letGo(): void {
    for (const { id, path, text, expected } of this.queue.splice(0)) {
      const beside = (at: string) => {
        this.server.made += 1;
        const stamp = `20261225-101112-t${this.server.made}`;
        this.file(
          `copy-${this.server.made}`,
          at.replace(/\.html$/, `.sync-conflict-${stamp}.html`),
          text,
        );
      };
      const file = this.files.get(id);
      if (expected === null || file === undefined) {
        const other = this.named(path);
        if (other === undefined) this.file(id, path, text);
        else if (other.text !== text) beside(other.path);
      } else if (file.revision === expected) {
        this.write(id, text);
        this.takeFile(id);
      } else if (this.live.has(id)) {
        const under = file.versions.filter(({ revision }) => revision <= expected).pop();
        const base = under?.text ?? "";
        const row = this.live.get(id);
        if (row !== undefined) row.text = both(base, text, row.text);
        this.toldLive(id);
      } else if (file.text !== text) beside(file.path);
    }
  }

  /** This device's core ends; its queue is on the disk, what it had of live texts is not. */
  killCore(): void {
    this.local.clear();
  }

  /** Holds back the answers of `operation`, which is done at once, until the returned function is called. */
  hold(operation: string): () => void {
    let open = () => {};
    const gate = new Promise<void>((resolve) => {
      open = resolve;
    });
    this.gates.set(operation, gate);
    return () => {
      this.gates.delete(operation);
      open();
    };
  }

  /** Settles with the operation that makes `so` true, however long that takes. */
  until(so: () => boolean): Promise<void> {
    if (so()) return Promise.resolve();
    return new Promise((resolve) => {
      const look = () => {
        if (!so()) return;
        this.looks.delete(look);
        resolve();
      };
      this.looks.add(look);
    });
  }

  // ---- The Core API --------------------------------------------------------

  private need(id: string): FakeFile {
    const file = this.files.get(id);
    if (file === undefined) throw refusal("NOT_FOUND", "not_found");
    return file;
  }

  private named(path: string): FakeFile | undefined {
    const above = path.slice(0, path.lastIndexOf("/") + 1);
    return [...this.files.values()].find(
      (one) =>
        one.path.slice(0, one.path.lastIndexOf("/") + 1) === above &&
        foldName(nameOf(one.path)) === foldName(nameOf(path)),
    );
  }

  private known(id: string): Known {
    const file = this.need(id);
    return this.copy.get(id) ?? file;
  }

  private entry(file: FakeFile): Bag {
    const known = this.known(file.id);
    return {
      id: file.id,
      name: nameOf(file.path),
      drive: file.drive,
      path: file.path,
      kind: "file",
      revision: String(known.revision),
      content_id: contentOf(known.text),
      mtime_ms: file.writtenMs ?? known.revision,
      size: known.text.length,
      ...(this.graph ? { node: this.nodeHere(file.id) } : {}),
    };
  }

  private connected(): void {
    if (this.offline) throw refusal("UNAVAILABLE", "offline");
  }

  private answer(operation: string, input: Bag): unknown {
    if (!this.held) throw refusal("NOT_FOUND", "not_held", "This device holds no such domain.");
    const id = String(input.entry ?? input.entry_id ?? "");
    switch (operation) {
      case "files.get":
        if (this.offline && this.files.has(id) && !this.copy.has(id)) {
          throw refusal("UNAVAILABLE", "offline");
        }
        return { entry: this.entry(this.need(id)), file: "/cache", fetched: false };
      case "files.drives":
        return { drives: [{ name: this.name, root_id: "root" }] };
      case "files.ls": {
        const path = String(input.path);
        if (!this.folders.has(path)) throw refusal("NOT_FOUND", "not_found");
        const inside = (at: string) =>
          (path === "" || at.startsWith(`${path}/`)) &&
          at !== path &&
          !at.slice(path === "" ? 0 : path.length + 1).includes("/");
        const folders = [...this.folders].filter((at) => at !== "" && inside(at));
        return {
          entries: [
            ...folders.map((at) => ({
              id: `dir:${at}`,
              name: nameOf(at),
              drive: this.name,
              path: at,
              kind: "dir",
              revision: "1",
            })),
            ...[...this.files.values()]
              .filter((file) => inside(file.path))
              .map((file) => this.entry(file)),
          ],
        };
      }
      case "graph.notes":
        return this.notesOnMap(input);
      case "graph.edit":
        return this.editGraph(input.edit as Bag);
      case "files.mkdir": {
        this.connected();
        const path = String(input.path);
        const above = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
        if (!this.folders.has(above)) throw refusal("NOT_FOUND", "not_found");
        const there = this.folders.has(path);
        this.folders.add(path);
        return { id: `dir:${path}`, path, outcome: there ? "already_exists" : "created" };
      }
      case "files.move":
        this.connected();
        this.move(id, String(input.to));
        return { outcome: "accepted" };
      case "files.delete": {
        this.relied(input, "expected_revision");
        this.connected();
        const file = this.need(id);
        if (input.expected_revision !== undefined) {
          const waits = this.queue.some((one) => one.id === id);
          const other = String(this.known(id).revision) !== input.expected_revision;
          if (waits || other || String(file.revision) !== input.expected_revision) {
            throw changedThere();
          }
        }
        this.files.delete(id);
        this.told(id);
        return { outcome: "accepted" };
      }
      case "files.versions": {
        const versions = [...this.need(id).versions].reverse().map(({ revision, text }) => ({
          revision: String(revision),
          content_id: contentOf(text),
        }));
        const newest = versions[0]?.revision ?? null;
        return { entry: { id }, versions: versions.slice(0, Number(input.limit)), newest };
      }
      case "files.restore": {
        this.connected();
        const file = this.need(id);
        const version = file.versions.find(({ revision }) => String(revision) === input.revision);
        if (version === undefined) throw refusal("NOT_FOUND", "not_found");
        if (String(file.revision) !== input.over) return { outcome: "changed" };
        this.write(id, version.text);
        return { outcome: "restored" };
      }
      case "files.put":
        return this.put(input, id);
      default:
        return this.liveCall(operation, id, input);
    }
  }

  private move(id: string, to: string): void {
    const file = this.files.get(id);
    if (file !== undefined) {
      file.path = to;
      file.revision += 1;
      this.told(id);
    } else if (id.startsWith("dir:")) {
      const from = id.slice(4);
      this.folders.delete(from);
      this.folders.add(to);
      for (const one of this.files.values()) {
        if (one.path.startsWith(`${from}/`)) one.path = to + one.path.slice(from.length);
      }
    }
  }

  /** An older core does not know the word, and says so of the whole question. */
  private relied(input: Bag, ...words: string[]): void {
    const asked = words.filter((word) => input[word] !== undefined && input[word] !== false);
    if (asked.length === 0) return;
    if (!this.relies || input.propose === true || asked.length > 1) {
      throw refusal("INVALID_ARGUMENT", "invalid_argument", asked.join(", "));
    }
  }

  private put(input: Bag, id: string): unknown {
    if (!this.mayWrite) throw refusal("REFUSED", "forbidden", "You may not write here.");
    this.relied(input, "expected_revision", "create");
    const bytes = Uint8Array.from(atob(String(input.content)), (one) => one.charCodeAt(0));
    const text = new TextDecoder().decode(bytes);
    const content_id = contentOf(text);
    this.server.bodies.set(content_id, bytes);
    const path = id === "" ? String(input.path) : (this.files.get(id)?.path ?? "");
    const queued = this.queue.find((one) => (id === "" ? one.path === path : one.id === id));
    const expected = input.expected_revision as string | undefined;
    if (expected !== undefined) {
      if (queued !== undefined || String(this.known(id).revision) !== expected) {
        throw changedThere();
      }
    }
    if (input.create === true && (queued !== undefined || this.namedHere(path) !== undefined)) {
      throw nameTaken();
    }
    if (this.offline || this.answers !== null) {
      this.server.made += 1;
      const entry_id = queued?.id ?? (id || `queued-${this.server.made}`);
      const outcome = this.offline ? "queued" : this.answers;
      if (outcome !== "proposed") {
        const at = id === "" ? null : this.known(id).revision;
        const one = { id: entry_id, path, text, expected: at };
        if (queued === undefined) this.queue.push(one);
        else queued.text = text;
      }
      return { outcome, entry_id, content_id };
    }
    const accepted = (entry_id: string) => {
      const known = this.copy.get(entry_id);
      const revision =
        this.relies && known?.text === text ? { revision: String(known.revision) } : {};
      if (this.losesAnswers) throw refusal("UNAVAILABLE", "unanswered");
      return { outcome: "accepted", entry_id, content_id, ...revision };
    };
    try {
      if (id === "") {
        const there = this.named(path);
        if (there === undefined) {
          this.server.made += 1;
          return accepted(this.file(`made-${this.server.made}`, path, text).id);
        }
        if (input.create === true) throw nameTaken();
        // As an older core plans a put by path: over the file that is there.
        this.write(there.id, text);
        return accepted(there.id);
      }
      const file = this.need(id);
      if (this.known(id).revision !== file.revision) {
        if (expected !== undefined) throw changedThere();
        this.queue.push({ id, path, text, expected: this.known(id).revision });
        this.letGo();
        this.replicate(id);
        const copy = [...this.files.values()].pop();
        const conflict = { of: id, entry_id: copy?.id, name: copy?.path };
        return { outcome: "conflict_copy", entry_id: copy?.id, content_id, conflict };
      }
      this.write(id, text);
      this.takeFile(id);
      return accepted(id);
    } finally {
      this.onPut?.();
    }
  }

  /** What this device knows to be at `path`. */
  private namedHere(path: string): FakeFile | undefined {
    const file = this.named(path);
    return file !== undefined && this.copy.has(file.id) ? file : undefined;
  }

  private liveState(id: string, local: LocalLive): Bag {
    const pending = local.text !== local.synced || this.offline || this.outboxLag > 0;
    return {
      doc_version: local.version,
      dirty: local.text !== this.files.get(id)?.text,
      can_undo: false,
      can_redo: false,
      base_revision: String(local.row.base.revision),
      outbox_pending: pending ? 1 : 0,
      ...(this.knowsWriters
        ? { applied: Object.fromEntries(this.forgetsWriters ? [] : local.applied) }
        : {}),
    };
  }

  /** `graph.notes` as `keeper-graph` answers it: every Markdown file of the drive, a page of them at a time. */
  private notesOnMap(input: Bag): unknown {
    if (!this.graph) throw refusal("NOT_FOUND", "not_held");
    const after = String(input.after ?? "");
    const files = [...this.files.values()]
      .filter(({ path, id }) => /\.md$/i.test(path) && id > after)
      .sort((a, b) => (a.id < b.id ? -1 : 1));
    const answer = files.slice(0, Number(input.limit ?? 1000)).map(({ id, path }) => ({
      entry: id,
      path,
      changed_ms: this.entry(this.need(id)).mtime_ms,
      here: true,
      node: this.tags.has(id) ? { id: `node-${id}`, title: path, tags: this.tags.get(id) } : null,
    }));
    const next = files.length > answer.length ? answer[answer.length - 1]?.entry : null;
    return { ok: true, mark: "", unchanged: false, placed: true, notes: answer, next };
  }

  get nodes(): Map<string, FakeNode> {
    return this.server.nodes;
  }

  private nodeHere(entry: string): FakeNode | undefined {
    const node = this.nodes.get(entry);
    if (!this.lagging && node !== undefined) this.mapped.set(entry, { ...node });
    return this.mapped.get(entry);
  }

  /** `graph.edit` as `keeper-graph` answers it in keeper's own window: what is refused is a sentence, no error. */
  private editGraph(edit: Bag): unknown {
    if (!this.graph) throw refusal("NOT_FOUND", "not_held");
    const refused = (sentence: string) => ({ ok: false, kept: false, sentence });
    const saved = (node: string | null) => ({
      ok: true,
      kept: true,
      sentence: "Saved.",
      created_node: node,
    });
    if (edit.kind === "add_entry") {
      const entry = String(edit.entry_id);
      const file = this.files.get(entry);
      if (file === undefined) {
        return refused(
          "This item is not in this device's copy of the drive yet: try again in a moment.",
        );
      }
      const said = (edit.said as Bag | undefined)?.title;
      const here = this.nodeHere(entry);
      if (here !== undefined) {
        const node = this.nodes.get(entry);
        if (here.lifecycle === "archived" && node !== undefined) {
          node.lifecycle = "active";
          return saved(null);
        }
        // Over the plain name of the file alone does it go; a title somebody gave stays.
        if (node === undefined || here.title !== nameOf(file.path) || typeof said !== "string") {
          return refused("The map already says what this file says.");
        }
        node.title = said;
        return saved(null);
      }
      if (this.nodes.has(entry)) {
        return refused("Changed elsewhere before this edit arrived: reload and make it again.");
      }
      const id = `node-${this.nodes.size + 1}`;
      const title = typeof said === "string" ? said : nameOf(file.path);
      this.nodes.set(entry, { id, title, lifecycle: "active" });
      return saved(id);
    }
    if (edit.kind === "set_title") {
      const node = [...this.nodes.values()].find(({ id }) => id === edit.node_id);
      if (node === undefined) return refused("This node is not in the graph on this device.");
      if (node.title === edit.title) return refused("That is already its title.");
      node.title = String(edit.title);
      return saved(null);
    }
    throw new Error(`the fake graph knows no ${String(edit.kind)}`);
  }

  private liveCall(operation: string, id: string, input: Bag): unknown {
    if (!this.knowsLive) throw refusal("NOT_FOUND", "unknown_operation", operation);
    if (operation === "files.live_join") return this.join(id);
    const local = this.local.get(id);
    if (local === undefined || local.row !== this.live.get(id)) {
      throw refusal("NOT_FOUND", "files_live.not_open");
    }
    if (operation === "files.live_edit") return this.edit(id, local, input);
    if (operation === "files.live_checkpoint") {
      this.connected();
      this.push(id);
      this.checkpoint(id);
      return {
        ...this.liveState(id, local),
        checkpointed: true,
        merged_outside: false,
        text: local.text,
        dirty: false,
        no_eligible_writer: false,
      };
    }
    if (operation === "files.live_leave") {
      this.push(id);
      const saved_text = this.files.get(id)?.text ?? "";
      return { text: local.text, saved_text, dirty: local.text !== saved_text, closed: true };
    }
    return { published: true };
  }

  private join(id: string): unknown {
    const file = this.need(id);
    const size = Math.max(this.live.get(id)?.text.length ?? 0, file.text.length);
    const status =
      this.liveStatus ?? (this.offline ? "offline" : size > this.liveMax ? "too_large" : "live");
    if (status !== "live") {
      return {
        status,
        role: status === "read_only" ? "reader" : "none",
        no_eligible_writer: false,
        link_state: this.offline ? "offline" : "connected",
        peers: [],
        doc_version: 0,
        dirty: false,
        can_undo: false,
        can_redo: false,
      };
    }
    let row = this.live.get(id);
    if (row === undefined) {
      this.openings += 1;
      row = {
        text: file.text,
        base: { text: file.text, revision: file.revision },
        holds: new Map(),
        opening: `${this.name}:${this.openings}:${file.revision}`,
      };
      this.live.set(id, row);
    }
    let local = this.local.get(id);
    if (local === undefined || local.row !== row) {
      const { text } = row;
      const none = {
        version: 1,
        history: [],
        applied: new Map(),
        holds: new Map(row.holds),
        watchers: new Set<never>(),
        peers: [],
      };
      local = { row, text, synced: text, ...none };
      this.local.set(id, local);
    }
    this.pull(id);
    return {
      ...this.liveState(id, local),
      status: this.role === "reader" ? "read_only" : "live",
      role: this.role,
      live_key: id,
      text: local.text,
      no_eligible_writer: this.noWriter,
      link_state: "connected",
      peers: [],
      ...(this.knowsHolds && this.knowsWriters
        ? { holds: Object.fromEntries(local.holds), opening: row.opening }
        : {}),
    };
  }

  private edit(id: string, local: LocalLive, input: Bag): unknown {
    if (input.writer !== undefined && !this.knowsWriters) {
      throw refusal("INVALID_ARGUMENT", "invalid_argument", "writer");
    }
    // A core from before does not have the word: it would be refused, but no such core knew of writers.
    const named = this.knowsHolds
      ? Object.entries((input.holds ?? {}) as Record<string, number>)
      : [];
    const news = named.filter(([, last]) => last > 0);
    const splices = input.splices as { from: number; to: number; insert: string }[];
    if (this.refuses !== null) {
      const { text } = local;
      const refused_code = this.refuses;
      return { ...this.liveState(id, local), accepted: false, text, flushed: false, refused_code };
    }
    const editId = Number(input.client_edit_id);
    if (
      splices.length > 0 &&
      news.length > 0 &&
      news.every(([by, last]) => (local.holds.get(by) ?? 0) >= last)
    ) {
      const { text } = local;
      return { ...this.liveState(id, local), accepted: true, text, flushed: true };
    }
    if (splices.length > 0 && Number(input.base_version) < 1) {
      const refused_code = "files_live.resync";
      const { text } = local;
      return { ...this.liveState(id, local), accepted: false, text, flushed: false, refused_code };
    }
    if (splices.length > 0) {
      const since = local.history.slice(Number(input.base_version) - 1);
      const length = since.length === 0 ? local.text.length : since[0].length;
      // Counted one after another, each in the text the ones before it made.
      let change = splicesToChangeSet(length, splices);
      for (const one of since) change = change.map(one);
      let next = local.text;
      const parts: typeof splices = [];
      change.iterChanges((from, to, _a, _b, insert) => {
        parts.push({ from, to, insert: insert.toString() });
      });
      for (const { from, to, insert } of parts.reverse()) {
        next = next.slice(0, from) + insert + next.slice(to);
      }
      if (next.length > this.liveMax) {
        const refused_code = "files_live.too_large";
        const { text } = local;
        return {
          ...this.liveState(id, local),
          accepted: false,
          text,
          flushed: false,
          refused_code,
        };
      }
      local.history.push(change);
      local.text = next;
      local.version += 1;
      for (const [by, last] of news) local.holds.set(by, Math.max(last, local.holds.get(by) ?? 0));
      if (input.writer !== undefined) {
        const writer = String(input.writer);
        local.applied.delete(writer);
        local.applied.set(writer, editId);
        for (const old of [...local.applied.keys()].slice(0, -32)) local.applied.delete(old);
      }
    }
    for (const [by, last] of named) {
      if (last > 0) continue;
      local.holds.delete(by);
      local.row.holds.delete(by);
    }
    if (input.flush === true || !this.knowsWriters) this.push(id);
    // Only a text that is the sender's own with this edit in it goes without saying.
    const asSent = splices.length === 0 || local.version === Number(input.base_version) + 1;
    // Every window of this device hears it, the one that wrote it too.
    if (splices.length > 0) this.follow(id, { text: local.text });
    const state = this.liveState(id, local);
    this.outboxLag = Math.max(0, this.outboxLag - 1);
    return {
      ...state,
      accepted: true,
      text: asSent ? null : local.text,
      flushed: input.flush === true,
      last_applied_edit_id: editId,
    };
  }

  get client(): CoreClient {
    return {
      call: async (operation: string, input: Bag) => {
        this.calls.push({ operation, input });
        await Promise.resolve();
        this.onCall?.(operation, input);
        const answer = structuredClone(this.answer(operation, input));
        this.onAnswer?.(operation, input);
        for (const look of [...this.looks]) look();
        await this.gates.get(operation);
        return answer;
      },
      watch: (_operation: string, input: Bag, handlers: { onEvent(e: unknown): void }) => {
        const watchers = this.local.get(String(input.entry_id))?.watchers;
        const emit = (event: unknown) => handlers.onEvent(event);
        watchers?.add(emit);
        return { started: Promise.resolve(), stop: () => watchers?.delete(emit) };
      },
      describe: async () => ({}),
    } as unknown as CoreClient;
  }

  get reads(): CacheReads {
    return {
      digest: async (bytes) => contentOf(new TextDecoder().decode(bytes)),
      get: async (_domain, id) => {
        if (!this.held) throw refusal("NOT_FOUND", "not_held");
        this.need(id);
        // The shell's own refusal: words, and no reason a page could go by.
        if (this.offline && !this.copy.has(id)) {
          throw { code: "internal", message: "sha256:0 is not cached", accountId: null };
        }
      },
      text: async (_domain, id, contentId) => {
        if (contentId === undefined) return { text: this.known(id).text };
        const version = this.need(id).versions.find(({ text }) => contentOf(text) === contentId);
        if (this.offline || version === undefined) throw refusal("UNAVAILABLE", "offline");
        return { text: version.text };
      },
      bytes: async (_domain, id) => {
        this.need(id);
        const known = this.copy.get(id);
        if (known === undefined) throw refusal("NOT_FOUND", "not_cached");
        const body = this.server.bodies.get(contentOf(known.text));
        return (body ?? new TextEncoder().encode(known.text)).slice().buffer;
      },
    };
  }

  /** How often `operation` was asked. */
  count(operation: string): number {
    return this.calls.filter((call) => call.operation === operation).length;
  }
}
