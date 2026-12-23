/**
 * A session's rooms and people in the browser rig (Companion E05 S7): the edit of a README's text, and
 * drives with sessions in them for the tests. The edit knows the one form keeper writes, a list in
 * brackets; Rust's knows every form (`keeper/src/session_links_ipc.rs`).
 */
import type { Handlers } from "./shape";

type Key = "rooms" | "people" | "t3_projects";

const lineOf = (key: string) => new RegExp(`^${key}: \\[(.*)\\]$`, "m");

/** The list `key` of a README's `text`. */
export function listIn(text: string, key: Key): string[] {
  return JSON.parse(`[${lineOf(key).exec(text)?.[1] ?? ""}]`);
}

export function editFake(text: string, key: Key, value: string, remove: boolean): string {
  const held = listIn(text, key);
  if (held.includes(value) !== remove) return text;
  const list = remove ? held.filter((one) => one !== value) : [...held, value];
  const line = `${key}: [${list.map((one) => JSON.stringify(one)).join(", ")}]`;
  if (lineOf(key).test(text)) return text.replace(lineOf(key), () => line);
  return text.startsWith("---\n")
    ? text.replace(/\n---\n/, () => `\n${line}\n---\n`)
    : `---\n${line}\n---\n${text}`;
}

/** Who reads each drive of the rig, and whether the person said yes to them there. */
const READERS = [
  { id: "ana", name: "Ana", agent: false },
  { id: "bo", name: "Bo", agent: false },
  { id: "scribe", name: "Scribe", agent: true },
];
const said = new Set<string>();
const driveOf = ({ domain, drive }: Record<string, unknown>) => `${domain}/${drive}`;

export const sessionLinkHandlers: Handlers = {
  drive_readers: (at) => ({ readers: READERS, agreed: said.has(driveOf(at)) }),
  drive_readers_agree: (at) => {
    said.add(driveOf(at));
    return true;
  },
  session_links_edit: ({ text, key, value, remove }) =>
    editFake(String(text), key as Key, String(value), remove === true),
};

// ── Drives with sessions ─────────────────────────────────────────────────────────────────────

export interface FakeDocument {
  domain: string;
  /** The drive's name; the domain's where none is given. */
  drive?: string;
  /** From the drive's root: `60-sessions/active/2026-12-20-harbor/README.md`. */
  path: string;
  title?: string;
  text?: string;
  /** Whether the graph has no node for it. */
  unmapped?: boolean;
}

/** A session's README over `lists`, as keeper writes one. */
export function sessionReadme(
  domain: string,
  folder: string,
  lists: Partial<Record<Key, readonly string[]>>,
  more: Partial<FakeDocument> = {},
): FakeDocument {
  const keys = Object.entries(lists).map(([key, list]) => `${key}: ${JSON.stringify(list)}\n`);
  return {
    domain,
    path: `60-sessions/${folder}/README.md`,
    title: more.title ?? "README",
    text: `---\n${keys.join("")}---\n# A session\n`,
    ...more,
  };
}

const refused = (code: string, reason: string, words = "says the fake") => ({
  code,
  reason,
  message: `${reason}, ${words}`,
  retryable: code === "UNAVAILABLE",
});

/**
 * Drives in memory, answering what a session's links ask of the Core API and of the files cache. The
 * graph says what a document said when it was last synced to it (`sync_document`), as the real one
 * does: a text changed with {@link edit} is another device's, which the graph does not know yet.
 */
export function sessionDrives(documents: readonly FakeDocument[]) {
  const files = documents.map((document) => {
    const { domain, drive = domain, path, title, text = "", unmapped = false } = document;
    const at = path.lastIndexOf("/");
    return {
      domain,
      drive,
      path,
      name: path.slice(at + 1),
      folder: path.slice(0, Math.max(0, at)),
      title: title ?? path.slice(at + 1).replace(/\.md$/, ""),
      id: `file:${domain}:${drive}:${path}`,
      node: unmapped ? null : `n:${domain}:${path}`,
      text,
      known: text,
      revision: 1,
      /** The text this device's cache holds: one it brought here, while no other took its place. */
      cached: null as null | string,
    };
  });
  const change = (file: (typeof files)[number], text: string) => {
    file.text = text;
    file.revision += 1;
    file.cached = null;
  };
  const calls: { operation: string; input: Record<string, unknown> }[] = [];
  const away = new Set<string>();
  const state = {
    /** What the drive does with a text; by default it takes it. */
    put: null as null | (() => Record<string, unknown>),
    /** Runs right before a text is read, with how often it was. */
    beforeRead: null as null | ((times: number) => void),
    /** Whether the graph takes an edit. */
    maps: true,
    /** What waits in this device's queue for a folder, as `files_readonly_list` says it. */
    queued: null as null | string,
    /** The most rows of one answer. */
    page: 1000,
  };
  let reads = 0;
  /** Each graph's revision: it moves with whatever this device hears of its domain. */
  const revisions = new Map<string, number>();
  const move = (domain: string) => revisions.set(domain, (revisions.get(domain) ?? 0) + 1);
  const folderId = (domain: string, drive: string, path: string) =>
    `dir:${domain}:${drive}:${path}`;
  const folderNode = (domain: string, path: string) => `n:${domain}:${path}`;

  const list = (domain: string, input: Record<string, unknown>) => {
    const held = files.filter((file) => file.domain === domain);
    const all = held.flatMap(({ drive, folder }) => {
      const steps = folder === "" ? [] : folder.split("/");
      return ["", ...steps.map((_, at) => steps.slice(0, at + 1).join("/"))].map((path) => ({
        drive,
        path,
      }));
    });
    const found = all.find(({ drive, path }) =>
      input.entry === undefined
        ? drive === input.drive && path === input.path
        : folderId(domain, drive, path) === input.entry,
    );
    if (found === undefined) throw refused("NOT_FOUND", "not_found");
    const { drive, path } = found;
    const dir = (one: string) => ({
      id: folderId(domain, drive, one),
      drive,
      path: one,
      name: one.slice(one.lastIndexOf("/") + 1),
      kind: "dir",
      revision: "1",
      node: { id: folderNode(domain, one), title: one, kind: "Collection" },
    });
    const inside = new Set(
      all.flatMap((one) =>
        one.drive === drive && one.path !== "" && one.path.replace(/\/?[^/]*$/, "") === path
          ? [one.path]
          : [],
      ),
    );
    return {
      folder: dir(path),
      entries: [
        ...[...inside].map(dir),
        ...held
          .filter((file) => file.drive === drive && file.folder === path)
          .map(({ id, name, path, node, title, revision }) => ({
            id,
            drive,
            path,
            name,
            kind: "file",
            revision: String(revision),
            node: node && { id: node, title, kind: "Resource" },
          })),
      ],
    };
  };

  const held = (domain: string, entry: string) => {
    const file = files.find((one) => one.domain === domain && one.id === entry);
    if (file === undefined) throw refused("NOT_FOUND", "not_found");
    return file;
  };

  const cell = (value: unknown) => ({
    kind: value === null ? "null" : "text",
    text: "",
    value,
    nodes: [],
    relations: [],
  });
  /** The two questions a session's links ask: the documents with a key, and where one document is. */
  const query = (domain: string, input: Record<string, unknown>) => {
    const revision = String(revisions.get(domain) ?? 0);
    if (input.check === true) {
      return { ok: true, columns: [], rows: [], truncated: false, problem: null, revision };
    }
    const asked = String(input.query);
    const [, wanted = ""] = /WHERE file\.`okf:extra`\.(\w+)/.exec(asked) ?? [];
    const [, skip = "0"] = /SKIP (\d+)/.exec(asked) ?? [];
    const mapped = files.filter((file) => file.domain === domain && file.node !== null);
    const folderOf = ({ drive, folder }: (typeof files)[number]) =>
      cell(`files:${domain}/${folderId(domain, drive, folder)}`);
    const rows =
      input.params === undefined
        ? mapped
            .filter((file) => lineOf(wanted).test(file.known))
            .map((file) => [
              cell(file.node),
              cell(file.title),
              folderOf(file),
              ...(["rooms", "people", "t3_projects"] as const).map((key) =>
                cell(lineOf(key).test(file.known) ? listIn(file.known, key) : null),
              ),
            ])
        : mapped
            .filter(({ node }) => node === JSON.parse(String(input.params)).id)
            .map((file) => [folderOf(file)]);
    const [from, most] = [Number(skip), Math.min(state.page, Number(input.limit ?? 200))];
    return {
      ok: true,
      columns: [],
      rows: rows.slice(from, from + most),
      truncated: rows.length > from + most,
      problem: null,
      revision,
    };
  };

  const answer = (operation: string, input: Record<string, unknown>): unknown => {
    if (operation === "app.domains") {
      const domains = [...new Set([...files.map(({ domain }) => domain), ...away])];
      return { domains: domains.map((domain) => ({ server: "https://hq.example", domain })) };
    }
    const { domain } = input.target as { domain: string };
    if (away.has(domain)) throw refused("UNAVAILABLE", fake.says.reason, fake.says.words);
    switch (operation) {
      case "files.ls":
        return list(domain, input);
      case "graph.cypher":
        return query(domain, input);
      case "files.put": {
        const file = files.find(({ id }) => id === input.entry);
        if (file === undefined) throw refused("NOT_FOUND", "not_found");
        const outcome = state.put?.() ?? { outcome: "accepted" };
        // `late`: accepted, and the drive answers the old text for a while.
        if (outcome.outcome === "accepted" && outcome.late !== true) {
          const bytes = Uint8Array.from(atob(String(input.content)), (one) => one.charCodeAt(0));
          change(file, new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes));
        }
        return outcome;
      }
      case "graph.edit": {
        const edit = input.edit as { node_id: string; text: string };
        const file = files.find(({ node }) => node === edit.node_id);
        if (file === undefined || !state.maps) return { ok: false, kept: false, sentence: "No." };
        file.known = edit.text;
        move(domain);
        return { ok: true, kept: true, sentence: "" };
      }
      default:
        throw refused("NOT_FOUND", "unknown_operation");
    }
  };

  const fake = {
    calls,
    /** What a drive that does not answer says of itself. */
    says: { reason: "graph_unavailable", words: "says the fake" },
    /** How often a graph was asked for the documents with a list. */
    lists: () =>
      calls.filter(
        ({ operation, input }) =>
          operation === "graph.cypher" && String(input.query).includes("IS NOT NULL"),
      ).length,
    /** The person left `domain`: it is not on this device any more. */
    leave(domain: string) {
      for (let at = files.length - 1; at >= 0; at -= 1) {
        if (files[at].domain === domain) files.splice(at, 1);
      }
      revisions.delete(domain);
    },
    /** Domains that are held and do not answer now. */
    away,
    state,
    /** One operation as the core answers it; it rejects with a `CoreError`. */
    async call(operation: string, input: unknown): Promise<unknown> {
      const asked = (input ?? {}) as Record<string, unknown>;
      calls.push({ operation, input: asked });
      return answer(operation, asked);
    },
    /** `files_readonly_get`: the text comes to this device. */
    async get(domain: string, entry: string): Promise<undefined> {
      reads += 1;
      state.beforeRead?.(reads);
      const file = held(domain, entry);
      file.cached = file.text;
    },
    /** `files_readonly_text`: what this device holds of it, and nothing it did not bring here. */
    async text(domain: string, entry: string): Promise<{ text: string; truncated: boolean }> {
      const { cached } = held(domain, entry);
      if (cached === null) throw refused("UNAVAILABLE", "not_cached");
      return { text: cached, truncated: false };
    },
    /** The text at `path` now. */
    at: (path: string) => files.find((file) => file.path === path)?.text,
    /** Another device writes `path`. */
    edit(path: string, text: string) {
      for (const file of files) if (file.path === path) change(file, text);
    },
  };
  return fake;
}
