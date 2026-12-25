/**
 * Test-only: a drive with its live files, as `files.*` answers over the Core API. It holds what the
 * tests need of the server's rules: a put over a version the device has not seen becomes a conflict
 * copy, a live text is ahead of its file until a checkpoint, and every refusal has its real code.
 */
import type { CoreClient } from "@/lib/core";
import type { DraftPicture, PageDraft, PageDrafts } from "./drafts";
import type { CacheReads } from "./page-files";

export const TARGET = { server: "https://hq.example", domain: "alpha" };

interface FakeFile {
  id: string;
  drive: string;
  path: string;
  text: string;
  revision: number;
  /** When somebody last wrote it; its revision stands for that until then. */
  writtenMs?: number;
  /** What this device's replica knows of it. */
  seen: { text: string; revision: number } | null;
}

interface LiveRow {
  text: string;
  version: number;
  watchers: Set<Record<string, unknown> & { emit(event: unknown): void }>;
}

const contentOf = (text: string): string => {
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

export class FakeDrive {
  readonly files = new Map<string, FakeFile>();
  /** What was put, byte for byte, by its content: a picture is no text. */
  readonly bodies = new Map<string, Uint8Array<ArrayBuffer>>();
  readonly folders = new Set([""]);
  readonly calls: { operation: string; input: Record<string, unknown> }[] = [];
  readonly live = new Map<string, LiveRow>();
  knowsLive = true;
  liveStatus: string | null = null;
  liveMax = 512 * 1024;
  role: "editor" | "reader" = "editor";
  offline = false;
  held = true;
  mayWrite = true;
  noWriter = false;
  /** Called after each put was decided and before it is answered. */
  onPut: (() => void) | null = null;
  private made = 0;

  constructor(private readonly name = "main") {}

  file(id: string, path: string, text: string): FakeFile {
    const file: FakeFile = {
      id,
      drive: this.name,
      path,
      text,
      revision: 1,
      seen: { text, revision: 1 },
    };
    this.files.set(id, file);
    return file;
  }

  /** Somebody else writes the file; this device sees it at once unless `unseen`. */
  outside(id: string, text: string, { unseen = false } = {}): void {
    const file = this.need(id);
    file.text = text;
    file.revision += 1;
    file.writtenMs = Date.now();
    if (!unseen) this.replicate(id);
  }

  replicate(id: string): void {
    const file = this.need(id);
    file.seen = { text: file.text, revision: file.revision };
  }

  /** Somebody else on the live file. */
  liveEdit(id: string, text: string): void {
    const row = this.live.get(id);
    if (row === undefined) throw new Error("not live");
    row.text = text;
    row.version += 1;
    this.follow(id, { text });
  }

  /** What the live file tells its followers. */
  follow(id: string, more: Record<string, unknown> = {}): void {
    const row = this.live.get(id);
    if (row === undefined) return;
    for (const watcher of [...row.watchers]) {
      watcher.emit({
        kind: "sync",
        doc_version: row.version,
        text: null,
        base_revision: "1",
        dirty: true,
        role: this.role,
        can_undo: false,
        can_redo: false,
        no_eligible_writer: this.noWriter,
        link_state: this.offline ? "offline" : "connected",
        outbox_pending: 0,
        peers: [],
        ...more,
      });
    }
  }

  private need(id: string): FakeFile {
    const file = this.files.get(id);
    if (file === undefined) throw refusal("NOT_FOUND", "not_found");
    return file;
  }

  private entry(file: FakeFile): Record<string, unknown> {
    const seen = file.seen ?? { text: file.text, revision: file.revision };
    return {
      id: file.id,
      name: file.path.slice(file.path.lastIndexOf("/") + 1),
      drive: file.drive,
      path: file.path,
      kind: "file",
      revision: String(seen.revision),
      content_id: contentOf(seen.text),
      mtime_ms: file.writtenMs ?? seen.revision,
    };
  }

  private answer(operation: string, input: Record<string, unknown>): unknown {
    if (!this.held) throw refusal("NOT_FOUND", "not_held", "This device holds no such domain.");
    const id = String(input.entry ?? input.entry_id ?? "");
    switch (operation) {
      case "files.get":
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
              name: at.slice(at.lastIndexOf("/") + 1),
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
      case "files.mkdir": {
        if (this.offline) throw refusal("UNAVAILABLE", "offline");
        const path = String(input.path);
        const above = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
        if (!this.folders.has(above)) throw refusal("NOT_FOUND", "not_found");
        const there = this.folders.has(path);
        this.folders.add(path);
        return { id: `dir:${path}`, path, outcome: there ? "already_exists" : "created" };
      }
      case "files.move": {
        const file = [...this.files.values()].find((one) => one.id === id);
        const to = String(input.to);
        if (file !== undefined) file.path = to;
        else if (id.startsWith("dir:")) {
          const from = id.slice(4);
          this.folders.delete(from);
          this.folders.add(to);
          for (const one of this.files.values()) {
            if (one.path.startsWith(`${from}/`)) one.path = to + one.path.slice(from.length);
          }
        }
        return { outcome: "accepted" };
      }
      case "files.delete":
        this.need(id);
        this.files.delete(id);
        return { outcome: "accepted" };
      case "files.put":
        return this.put(input, id);
      default:
        return this.liveCall(operation, id, input);
    }
  }

  private put(input: Record<string, unknown>, id: string): unknown {
    if (!this.mayWrite) throw refusal("REFUSED", "forbidden", "You may not write here.");
    const bytes = Uint8Array.from(atob(String(input.content)), (one) => one.charCodeAt(0));
    const text = new TextDecoder().decode(bytes);
    const content_id = contentOf(text);
    this.bodies.set(content_id, bytes);
    const add = (path: string): FakeFile => {
      this.made += 1;
      return this.file(`made-${this.made}`, path, text);
    };
    if (this.offline)
      return { outcome: "queued", entry_id: id || `queued-${text.length}`, content_id };
    try {
      if (id === "") {
        const there = [...this.files.values()].find((one) => one.path === input.path);
        if (there === undefined) {
          return { outcome: "accepted", entry_id: add(String(input.path)).id, content_id };
        }
        // As the drive plans a put by path: over the file that is there.
        this.outside(there.id, text);
        return { outcome: "accepted", entry_id: there.id, content_id };
      }
      const file = this.need(id);
      if (file.seen?.revision !== file.revision) {
        const copy = add(file.path.replace(/\.html$/, `.sync-conflict-${this.made}-test.html`));
        this.replicate(id);
        const conflict = { of: id, entry_id: copy.id, name: copy.path };
        return { outcome: "conflict_copy", entry_id: copy.id, content_id, conflict };
      }
      this.outside(id, text);
      return { outcome: "accepted", entry_id: id, content_id };
    } finally {
      this.onPut?.();
    }
  }

  private liveCall(operation: string, id: string, input: Record<string, unknown>): unknown {
    if (!this.knowsLive) throw refusal("NOT_FOUND", "unknown_operation", operation);
    const closed = { peers: [], doc_version: 0, dirty: false, can_undo: false, can_redo: false };
    if (operation === "files.live_join") {
      const file = this.need(id);
      const status =
        this.liveStatus ??
        (this.offline ? "offline" : file.text.length > this.liveMax ? "too_large" : "live");
      if (status !== "live") {
        const link_state = this.offline ? "offline" : "connected";
        return { ...closed, status, role: "none", no_eligible_writer: false, link_state };
      }
      const row = this.live.get(id) ?? { text: file.text, version: 1, watchers: new Set() };
      this.live.set(id, row);
      return {
        ...closed,
        status: this.role === "reader" ? "read_only" : "live",
        role: this.role,
        live_key: id,
        text: row.text,
        base_revision: "1",
        no_eligible_writer: this.noWriter,
        link_state: "connected",
        doc_version: row.version,
      };
    }
    const row = this.live.get(id);
    if (row === undefined) throw refusal("NOT_FOUND", "files_live.not_open");
    const told = () => ({
      doc_version: row.version,
      dirty: row.text !== this.files.get(id)?.text,
      can_undo: false,
      can_redo: false,
      outbox_pending: this.offline ? 1 : 0,
    });
    if (operation === "files.live_edit") {
      let next = row.text;
      const splices = input.splices as { from: number; to: number; insert: string }[];
      for (const { from, to, insert } of splices)
        next = next.slice(0, from) + insert + next.slice(to);
      if (next.length > this.liveMax) {
        const refused_code = "files_live.too_large";
        return { ...told(), accepted: false, text: row.text, flushed: false, refused_code };
      }
      if (splices.length > 0) row.version += 1;
      row.text = next;
      const last_applied_edit_id = input.client_edit_id;
      return {
        ...told(),
        doc_version: row.version,
        accepted: true,
        text: null,
        last_applied_edit_id,
      };
    }
    if (operation === "files.live_checkpoint") {
      if (this.offline) throw refusal("UNAVAILABLE", "offline");
      this.outside(id, row.text);
      return {
        ...told(),
        checkpointed: true,
        merged_outside: false,
        base_revision: "2",
        text: row.text,
        dirty: false,
        no_eligible_writer: false,
      };
    }
    if (operation === "files.live_leave") {
      const saved_text = this.files.get(id)?.text ?? "";
      return { text: row.text, saved_text, dirty: row.text !== saved_text, closed: true };
    }
    return { published: true };
  }

  get client(): CoreClient {
    return {
      call: async (operation: string, input: Record<string, unknown>) => {
        this.calls.push({ operation, input });
        await Promise.resolve();
        return structuredClone(this.answer(operation, input));
      },
      watch: (
        _operation: string,
        input: Record<string, unknown>,
        handlers: { onEvent(e: unknown): void },
      ) => {
        const row = this.live.get(String(input.entry_id));
        const watcher = { emit: (event: unknown) => handlers.onEvent(event) };
        row?.watchers.add(watcher);
        return { started: Promise.resolve(), stop: () => row?.watchers.delete(watcher) };
      },
      describe: async () => ({}),
    } as unknown as CoreClient;
  }

  get reads(): CacheReads {
    return {
      get: async (_domain, id) => {
        if (!this.held) throw refusal("NOT_FOUND", "not_held");
        const file = this.need(id);
        if (this.offline && file.seen === null) throw refusal("UNAVAILABLE", "offline");
      },
      text: async (_domain, id) => ({ text: this.need(id).seen?.text ?? "" }),
      bytes: async (_domain, id) => {
        const { seen } = this.need(id);
        if (seen === null) throw refusal("NOT_FOUND", "not_cached");
        return (
          this.bodies.get(contentOf(seen.text)) ?? new TextEncoder().encode(seen.text)
        ).slice().buffer;
      },
    };
  }

  /** How often `operation` was asked. */
  count(operation: string): number {
    return this.calls.filter((call) => call.operation === operation).length;
  }
}

export interface MemoryDrafts extends PageDrafts {
  readonly kept: Map<string, PageDraft>;
  readonly blobs: Map<string, DraftPicture>;
  broken: boolean;
}

export function memoryDrafts(): MemoryDrafts {
  const kept = new Map<string, PageDraft>();
  const blobs = new Map<string, DraftPicture>();
  const store: MemoryDrafts = {
    kept,
    blobs,
    broken: false,
    get: async (key) => kept.get(key) ?? null,
    list: async () => [...kept.values()],
    async put(draft) {
      if (store.broken) throw new Error("the disk is full");
      kept.set(draft.key, structuredClone(draft));
    },
    async remove(key, writers) {
      if (writers?.has(kept.get(key)?.writer ?? "") !== false) kept.delete(key);
    },
    pictures: async (page) => [...blobs.values()].filter((one) => one.page === page),
    async putPicture(picture) {
      if (store.broken) throw new Error("the disk is full");
      blobs.set(`${picture.page}|${picture.src}`, picture);
    },
    async removePicture(page, src) {
      blobs.delete(`${page}|${src}`);
    },
  };
  return store;
}
