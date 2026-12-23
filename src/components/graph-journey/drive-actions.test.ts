/**
 * Unit tests for `drive-actions.ts`: UTF-8 base64 encoding, `okf:directory` parsing, file saving
 * via `files.put` (including `conflict_copy`, `recreated`, `sent`), creating files (with
 * case-insensitive overwrite protection) & folders (drive-backed + pure graph fallback), renaming
 * without downloading file bytes (`files.ls` on parent instead of `files.get`), proposal handling,
 * root protection, and delete planning / execution (recursive folder deletion via desktop shell +
 * non-empty folder refusal when shell is absent).
 */
import { describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { type InboxItem, inboxOf, workOn } from "@/lib/drive-inbox";
import {
  addDriveFiles,
  createDriveFile,
  createDriveFolder,
  deleteJourneyNode,
  normalizeSingleName,
  type PickedFile,
  planDeleteJourneyNode,
  renameJourneyNode,
  saveFileText,
  utf8ToBase64,
  withKeptExtension,
} from "./drive-actions";
import type { JourneyFilesShell } from "./shell-port";

const DOMAIN: DomainVm = {
  server: "https://hq.example",
  domain: "tgdrive",
};

function makeNode(overrides: Partial<GraphRiverNodeVm> = {}): GraphRiverNodeVm {
  return {
    id: "n-1",
    kind: "Resource",
    title: "Harbor walk.md",
    link: "keeper://d/tgdrive/node/n-1",
    priority: "normal",
    importance: null,
    date: null,
    ...overrides,
  };
}

function makeView(overrides: Partial<GraphViewNodeOutput> = {}): GraphViewNodeOutput {
  return {
    ok: true,
    domain: "tgdrive",
    revision: "1",
    node: makeNode(),
    editable: true,
    lifecycle: "active",
    description: null,
    parent: makeNode({
      id: "col-notes",
      title: "Notes",
      kind: "Collection",
      link: "keeper://d/tgdrive/node/col-notes",
    }),
    parent_lock: null,
    locator: null,
    tags: [],
    properties: [],
    incoming: [],
    incoming_total: 0,
    view: null,
    ...overrides,
  };
}

function stubClient(handler: (op: string, input: unknown) => unknown): CoreClient {
  return {
    call: vi.fn(async (op: string, input: unknown) => handler(op, input)),
    watch: vi.fn(),
    describe: vi.fn(),
  } as unknown as CoreClient;
}

describe("drive-actions helpers", () => {
  it("encodes UTF-8 strings (including Polish diacritics) to standard base64", () => {
    const sample = "# Notatka — żółć 🌊\n";
    const encoded = utf8ToBase64(sample);
    const decoded = new TextDecoder().decode(
      Uint8Array.from(atob(encoded), (ch) => ch.charCodeAt(0)),
    );
    expect(decoded).toBe(sample);
  });

  it("normalises names, defaults files to .md, and refuses slashes, dot-segments, NUL and oversize", () => {
    expect(normalizeSingleName("  daily log  ", "md")).toBe("daily log.md");
    expect(normalizeSingleName("notes.txt", "md")).toBe("notes.txt");
    expect(normalizeSingleName("Subfolder")).toBe("Subfolder");
    expect(() => normalizeSingleName("   ")).toThrow();
    expect(() => normalizeSingleName("../escape")).toThrow();
    expect(() => normalizeSingleName("a/b.md")).toThrow();
    expect(() => normalizeSingleName("bad\0name")).toThrow();
    expect(() => normalizeSingleName("bad\uFFFDname")).toThrow();
    expect(() => normalizeSingleName("a".repeat(256))).toThrow();
  });
});

describe("drive-actions operations", () => {
  it("saves edited markdown text via files.put and handles conflict_copy, recreated and sent", async () => {
    const calls: Array<{ op: string; input: unknown }> = [];
    const client = stubClient((op, input) => {
      calls.push({ op, input });
      if (op === "files.put") return { outcome: "accepted", entry_id: "e-md-1" };
      throw new Error(`unexpected ${op}`);
    });
    const res = await saveFileText(client, DOMAIN, "e-md-1", "# Updated\n");
    expect(res.outcome).toBe("accepted");
    expect(res.sentence).toBe("Saved.");
    expect(calls).toEqual([
      {
        op: "files.put",
        input: {
          target: { server: DOMAIN.server, domain: DOMAIN.domain },
          entry: "e-md-1",
          content: utf8ToBase64("# Updated\n"),
          written: true,
        },
      },
    ]);

    const conflictClient = stubClient(() => ({
      outcome: "conflict_copy",
      conflict: { name: "Harbor walk (conflict).md", entry_id: "e-conf" },
    }));
    const conf = await saveFileText(conflictClient, DOMAIN, "e-md-1", "hi");
    expect(conf.conflictCopy).toBe(true);
    expect(conf.sentence).toContain("Harbor walk (conflict).md");

    const recreatedClient = stubClient(() => ({
      outcome: "recreated",
      recreated: { entry_id: "e-md-new" },
    }));
    const rec = await saveFileText(recreatedClient, DOMAIN, "e-md-1", "hi");
    expect(rec.recreated).toBe(true);
    expect(rec.entryId).toBe("e-md-new");

    const sentClient = stubClient(() => ({ outcome: "sent", entry_id: "e-md-1" }));
    const sent = await saveFileText(sentClient, DOMAIN, "e-md-1", "hi");
    expect(sent.sentence).toContain("confirmation");
  });

  it("creates a new .md file in a drive-backed collection and refuses case-folded overwrites", async () => {
    const calls: Array<{ op: string; input: unknown }> = [];
    const client = stubClient((op, input) => {
      calls.push({ op, input });
      if (op === "graph.view_node") {
        return makeView({
          node: makeNode({ id: "col-notes", kind: "Collection", title: "Notes" }),
          properties: [
            {
              key: "okf:directory",
              display: "files:tgdrive/e-dir-notes",
              value: "files:tgdrive/e-dir-notes",
              kind: "text",
              editable: false,
              lock: "source",
            },
          ],
        });
      }
      if (op === "files.ls") {
        return {
          folder: {
            id: "e-dir-notes",
            drive: "main",
            name: "Notes",
            path: "Notes",
            kind: "dir",
            parent_id: "e-root",
          },
          entries: [
            {
              id: "e-existing",
              drive: "main",
              name: "readme.md",
              path: "Notes/readme.md",
              kind: "file",
              parent_id: "e-dir-notes",
            },
          ],
        };
      }
      if (op === "files.put") return { outcome: "accepted", entry_id: "e-new-file" };
      if (op === "graph.find") return { ok: true, count: 0, groups: [] };
      if (op === "graph.edit") return { ok: true, kept: true, sentence: "Saved." };
      throw new Error(`unexpected ${op}`);
    });

    // Refuses colliding name ("README" -> "README.md" matches existing "readme.md").
    await expect(createDriveFile(client, DOMAIN, "col-notes", "README")).rejects.toThrow(
      /already exists/,
    );
    expect(calls.some((c) => c.op === "files.put")).toBe(false);

    // Succeeds on a fresh name.
    const created = await createDriveFile(client, DOMAIN, "col-notes", "Field log");
    expect(created).toEqual({
      kind: "file",
      name: "Field log.md",
      entryId: "e-new-file",
      nodeId: null,
      path: "Notes/Field log.md",
      proposed: false,
    });
    expect(calls.find((c) => c.op === "files.put")?.input).toEqual({
      target: { server: DOMAIN.server, domain: DOMAIN.domain },
      drive: "main",
      path: "Notes/Field log.md",
      content: utf8ToBase64("# Field log\n\n"),
    });
    // The river map draws the graph: the new entry is placed on it, with what its text says.
    expect(calls.filter((c) => c.op === "graph.edit").map((c) => c.input)).toEqual([
      {
        target: { server: DOMAIN.server, domain: DOMAIN.domain },
        edit: {
          kind: "add_entry",
          entry_id: "e-new-file",
          text: "# Field log\n\n",
          written: true,
        },
      },
    ]);
  });

  it("creates a new folder on the drive and the map, and refuses one that is already there", async () => {
    const client = stubClient((op, input) => {
      if (op === "graph.view_node") {
        return makeView({
          node: makeNode({ id: "col-notes", kind: "Collection", title: "Notes" }),
          properties: [
            {
              key: "okf:directory",
              display: "files:tgdrive/e-dir-notes",
              value: "files:tgdrive/e-dir-notes",
              kind: "text",
              editable: false,
              lock: "source",
            },
          ],
        });
      }
      if (op === "files.ls") {
        return {
          folder: {
            id: "e-dir-notes",
            drive: "main",
            name: "Notes",
            path: "Notes",
            kind: "dir",
            parent_id: "e-root",
          },
          entries: [],
        };
      }
      if (op === "files.mkdir") {
        const { path } = input as { path: string };
        return path === "Notes/Archive"
          ? { outcome: "created", id: "e-dir-archive", path }
          : { outcome: "already_exists", id: "e-dup", path };
      }
      if (op === "graph.edit") return { ok: true, kept: true, sentence: "Saved." };
      throw new Error(`unexpected ${op}`);
    });
    const created = await createDriveFolder(client, DOMAIN, "col-notes", "Archive");
    expect(client.call).toHaveBeenCalledWith("graph.edit", {
      target: { server: DOMAIN.server, domain: DOMAIN.domain },
      edit: { kind: "add_entry", entry_id: "e-dir-archive", text: undefined },
    });
    expect(created).toEqual({
      kind: "folder",
      name: "Archive",
      entryId: "e-dir-archive",
      nodeId: null,
      path: "Notes/Archive",
    });

    await expect(createDriveFolder(client, DOMAIN, "col-notes", "Taken")).rejects.toThrow(
      /already exists/,
    );
  });

  it("renames a drive-backed file via parent files.ls (never calling files.get) and updates its graph title", async () => {
    const calls: Array<{ op: string; input: unknown }> = [];
    const client = stubClient((op, input) => {
      calls.push({ op, input });
      if (op === "graph.view_node") {
        const inp = input as { node: string };
        if (inp.node === "col-notes") {
          return makeView({
            node: makeNode({ id: "col-notes", kind: "Collection", title: "Notes" }),
            properties: [
              {
                key: "okf:directory",
                display: "files:tgdrive/e-dir-notes",
                value: "files:tgdrive/e-dir-notes",
                kind: "text",
                editable: false,
                lock: "source",
              },
            ],
          });
        }
        return makeView({
          locator: { entry_id: "e-file-1", format: "markdown" },
        });
      }
      if (op === "files.ls") {
        return {
          folder: {
            id: "e-dir-notes",
            drive: "main",
            name: "Notes",
            path: "Notes",
            kind: "dir",
            parent_id: "e-root",
          },
          entries: [
            {
              id: "e-file-1",
              drive: "main",
              name: "Harbor walk.md",
              path: "Notes/Harbor walk.md",
              kind: "file",
              parent_id: "e-dir-notes",
            },
          ],
        };
      }
      if (op === "graph.edit") return { ok: true, kept: true };
      throw new Error(`unexpected ${op}`);
    });
    const shell: JourneyFilesShell = {
      rename: vi.fn(async () => "Notes/Coast walk.md"),
      deletePlan: vi.fn(),
      delete: vi.fn(),
    };

    const renamed = await renameJourneyNode(client, DOMAIN, makeNode(), "Coast walk.md", shell);
    expect(renamed.name).toBe("Coast walk.md");
    expect(calls.some((c) => c.op === "files.get")).toBe(false);
    expect(shell.rename).toHaveBeenCalledWith(
      "tgdrive",
      "main",
      "Notes/Harbor walk.md",
      "Coast walk.md",
    );
    expect(calls.find((c) => c.op === "graph.edit")?.input).toEqual({
      target: { server: DOMAIN.server, domain: DOMAIN.domain },
      edit: { kind: "set_title", node_id: "n-1", title: "Coast walk" },
    });

    // The map's title typed without an extension never turns the document into an unknown file.
    const typed = await renameJourneyNode(client, DOMAIN, makeNode(), "2026 09 13 test", shell);
    expect(typed).toMatchObject({ name: "2026 09 13 test.md", title: "2026 09 13 test" });
    expect(shell.rename).toHaveBeenLastCalledWith(
      "tgdrive",
      "main",
      "Notes/Harbor walk.md",
      "2026 09 13 test.md",
    );
  });

  it("leaves the title alone when the file keeps its name", async () => {
    const client = stubClient((op, input) => {
      if (op === "graph.view_node") {
        const folder = (input as { node: string }).node === "col-notes";
        return makeView({
          node: makeNode({ title: "Quarterly Plan" }),
          locator: folder ? null : { entry_id: "e-1", format: null },
          properties: folder
            ? [
                {
                  key: "okf:directory",
                  display: "files:tgdrive/e-dir",
                  value: "files:tgdrive/e-dir",
                  kind: "text",
                  editable: false,
                  lock: "source",
                },
              ]
            : [],
        });
      }
      if (op === "files.ls") {
        const at = { drive: "main", parent_id: "e-dir" };
        return {
          folder: { ...at, id: "e-dir", name: "Notes", path: "Notes", kind: "dir" },
          entries: [{ ...at, id: "e-1", name: "plan.md", path: "Notes/plan.md", kind: "file" }],
        };
      }
      if (op === "files.move") return { outcome: "accepted" };
      if (op === "graph.edit") return { ok: true, kept: true };
      throw new Error(`unexpected ${op}`);
    });
    expect(await renameJourneyNode(client, DOMAIN, makeNode(), "plan.md")).toEqual({
      name: "plan.md",
      title: "Quarterly Plan",
    });
    expect(client.call).not.toHaveBeenCalledWith("graph.edit", expect.anything());
    // A document with no title of its own is its name as the import reads it.
    const moved = await renameJourneyNode(client, DOMAIN, makeNode(), "my-new_plan");
    expect(moved).toMatchObject({ name: "my-new_plan.md", title: "my new plan" });
  });

  it("places a file a save recreated on the map again", async () => {
    const client = stubClient((op) =>
      op === "files.put"
        ? { outcome: "recreated", recreated: { entry_id: "e-2" } }
        : { ok: true, kept: true, created_node: "n-2" },
    );
    const saved = await saveFileText(client, DOMAIN, "e-1", "# Back\n", {
      nodeId: "n-1",
      before: "",
    });
    expect(saved).toMatchObject({ entryId: "e-2", nodeId: "n-2" });
    expect(client.call).toHaveBeenLastCalledWith("graph.edit", {
      target: { server: DOMAIN.server, domain: DOMAIN.domain },
      edit: { kind: "add_entry", entry_id: "e-2", text: "# Back\n" },
    });
  });

  it("keeps the extension unless a new one is typed", () => {
    expect(withKeptExtension("plan", "old.md")).toBe("plan.md");
    expect(withKeptExtension("v1.2 notes", "old.md")).toBe("v1.2 notes.md");
    expect(withKeptExtension("plan.txt", "old.md")).toBe("plan.txt");
    expect(withKeptExtension("plan", "Makefile")).toBe("plan");
  });

  it("writes a saved document's new details onto its node, and says what the map refused", async () => {
    let answer: unknown = { ok: true, kept: false, sentence: "The map already says this." };
    const client = stubClient((op) =>
      op === "files.put" ? { outcome: "accepted", entry_id: "e-1" } : answer,
    );
    const document = { nodeId: "n-1", before: "# Old\n" };
    const same = await saveFileText(client, DOMAIN, "e-1", "# New\n", document);
    expect(same.notice).toBeUndefined();
    expect(client.call).toHaveBeenLastCalledWith("graph.edit", {
      target: { server: DOMAIN.server, domain: DOMAIN.domain },
      edit: { kind: "sync_document", node_id: "n-1", before: "# Old\n", text: "# New\n" },
    });
    answer = { ok: false, kept: false, sentence: "Changed elsewhere." };
    const refused = await saveFileText(client, DOMAIN, "e-1", "# New\n", document);
    expect(refused.outcome).toBe("accepted");
    expect(refused.notice).toContain("Changed elsewhere.");
  });

  it("plans and executes folder deletion via desktop shell, and refuses non-empty folders without shell", async () => {
    const calls: Array<{ op: string; input: unknown }> = [];
    const colNode = makeNode({ id: "col-notes", kind: "Collection", title: "Notes" });
    const client = stubClient((op, input) => {
      calls.push({ op, input });
      if (op === "graph.view_node") {
        return makeView({
          node: colNode,
          properties: [
            {
              key: "okf:directory",
              display: "files:tgdrive/e-dir-notes",
              value: "files:tgdrive/e-dir-notes",
              kind: "text",
              editable: false,
              lock: "source",
            },
          ],
        });
      }
      if (op === "files.ls") {
        return {
          folder: {
            id: "e-dir-notes",
            drive: "main",
            name: "Notes",
            path: "Notes",
            kind: "dir",
            parent_id: "e-root",
          },
          entries: [
            {
              id: "e-child",
              drive: "main",
              name: "a.md",
              path: "Notes/a.md",
              kind: "file",
              parent_id: "e-dir-notes",
            },
          ],
        };
      }
      if (op === "graph.edit") return { ok: true, kept: true };
      throw new Error(`unexpected ${op}`);
    });
    const shell: JourneyFilesShell = {
      rename: vi.fn(),
      deletePlan: vi.fn(async () => ({
        question: "Delete the folder “Notes” and everything in it?",
        detail: "It is deleted from the drive “main”.",
        confirm: "Delete folder",
        refusal: null,
        folder: true,
        inside: 3,
      })),
      delete: vi.fn(async () => undefined),
    };

    const plan = await planDeleteJourneyNode(client, DOMAIN, colNode, shell);
    expect(plan.question).toBe("Delete the folder “Notes” and everything in it?");
    expect(plan.refusal).toBeNull();
    await deleteJourneyNode(client, DOMAIN, colNode, plan, shell);
    expect(shell.delete).toHaveBeenCalledWith("tgdrive", "main", "Notes");
    expect(calls.find((c) => c.op === "graph.edit")?.input).toEqual({
      target: { server: DOMAIN.server, domain: DOMAIN.domain },
      edit: { kind: "archive_tree", node_id: "col-notes" },
    });

    // Without desktop shell, non-empty folders return a refusal instead of attempting single-entry delete.
    const webPlan = await planDeleteJourneyNode(client, DOMAIN, colNode);
    expect(webPlan.refusal).toMatch(/not empty/i);
  });

  it("surfaces graph.edit refusals and protects root collections from rename or delete", async () => {
    const rootNode = makeNode({ id: "col-root", kind: "Collection", title: "tgdrive" });
    const rootClient = stubClient(() => makeView({ node: rootNode, parent: null }));
    await expect(renameJourneyNode(rootClient, DOMAIN, rootNode, "other")).rejects.toThrow(
      /top folder/,
    );
    const rootPlan = await planDeleteJourneyNode(rootClient, DOMAIN, rootNode);
    expect(rootPlan.refusal).toMatch(/top folder/);

    const refusedClient = stubClient((op) => {
      if (op === "graph.view_node") return makeView();
      if (op === "graph.edit") return { ok: false, kept: false, sentence: "Node is locked." };
      throw new Error(`unexpected ${op}`);
    });
    await expect(renameJourneyNode(refusedClient, DOMAIN, makeNode(), "Renamed")).rejects.toThrow(
      "Node is locked.",
    );
  });
});

// ── inbox (graph-modules E04) ──────────────────────────────────────────────────────────────

/** A drive as `files.*` and `graph.*` answer it, shaped by modules unless it is told otherwise. */
function shapedDrive({ inbox = "inbox", declares = true, progress = true, taken = "" } = {}) {
  const calls: { op: string; input: Record<string, unknown> }[] = [];
  const dir = (id: string, path: string, parent: string) => ({
    id,
    drive: "main",
    name: path.slice(path.lastIndexOf("/") + 1),
    path,
    kind: "dir",
    parent_id: parent,
  });
  const folders = [
    dir("e-root", "", "e-root"),
    dir("e-notes", "Notes", "e-root"),
    dir("e-inbox", inbox, "e-root"),
    dir("e-new", `${inbox}/new`, "e-inbox"),
    ...(progress ? [dir("e-progress", `${inbox}/progress`, "e-inbox")] : []),
  ];
  const nodes: Record<string, string> = { drive: "e-root", notes: "e-notes", "m-inbox": "e-inbox" };
  let made = 0;
  const client = stubClient((op, raw) => {
    const input = raw as Record<string, unknown>;
    calls.push({ op, input });
    switch (op) {
      case "graph.view_node": {
        const node = String(input.node);
        const value = nodes[node] === undefined ? null : `files:tgdrive/${nodes[node]}`;
        const properties = value === null ? [] : [{ key: "okf:directory", display: value, value }];
        return makeView({
          node: makeNode({ id: node, kind: "Collection", title: node }),
          parent: node === "root" ? null : makeNode({ id: "root", kind: "Collection" }),
          properties: properties as unknown as GraphViewNodeOutput["properties"],
        });
      }
      case "graph.find": {
        const asked = input.kind === "Vocabulary" ? declares : inbox === "inbox";
        const node = makeNode({ id: "m-inbox", kind: "Collection" });
        const groups = [{ collection: null, path: [], hits: [{ node, incoming: 0 }] }];
        return { ok: true, count: asked ? 1 : 0, groups: asked ? groups : [] };
      }
      case "files.ls": {
        const folder = folders.find(({ id }) => id === input.entry);
        const inside = folders.filter(
          ({ id, parent_id }) => parent_id === input.entry && id !== parent_id,
        );
        const file = {
          ...dir("e-taken", `${folder?.path}/${taken}`, String(input.entry)),
          kind: "file",
        };
        return { folder, entries: taken === "" ? inside : [...inside, file] };
      }
      case "files.put":
        made += 1;
        return { outcome: "accepted", entry_id: `e-made-${made}` };
      case "files.move":
        return { outcome: "accepted" };
      case "graph.edit":
        return { ok: true, kept: true, created_node: `n-made-${made}` };
      default:
        throw new Error(`unexpected ${op}`);
    }
  });
  const inputs = (op: string) => calls.filter((call) => call.op === op).map(({ input }) => input);
  return {
    client,
    puts: () => inputs("files.put").map(({ path }) => path),
    edits: () => inputs("graph.edit").map(({ edit }) => edit),
    moves: () => inputs("files.move"),
  };
}

const picked = (name: string, text: string): PickedFile => ({
  name,
  arrayBuffer: async () => new TextEncoder().encode(text).buffer as ArrayBuffer,
});

describe("something new in a drive with an inbox", () => {
  it("begins a note in inbox/new, meant for its place and marked, in one change", async () => {
    const drive = shapedDrive();
    const made = await createDriveFile(drive.client, DOMAIN, "notes", "Idea");
    expect(made).toMatchObject({ path: "inbox/new/Idea.md", nodeId: "n-made-1" });
    expect(made.notice).toBeUndefined();
    expect(drive.puts()).toEqual(["inbox/new/Idea.md"]);
    expect(drive.edits()).toEqual([
      {
        kind: "add_entry",
        entry_id: "e-made-1",
        text: "# Idea\n\n",
        target: "notes",
        written: true,
      },
    ]);
  });

  it("gives an item no place where the person stood on none", async () => {
    // The drive's own top, the domain's own collection, and the inbox itself.
    for (const node of ["drive", "root", "m-inbox"]) {
      const drive = shapedDrive();
      await createDriveFile(drive.client, DOMAIN, node, "Idea");
      expect(drive.puts()).toEqual(["inbox/new/Idea.md"]);
      expect(drive.edits()[0]).not.toHaveProperty("target");
    }
  });

  it("adds three files as three items of one target, with a mark on none", async () => {
    const drive = shapedDrive();
    const files = [picked("a.md", "# A\n"), picked("b.png", "b"), picked("c.txt", "c")];
    const { items, refused } = await addDriveFiles(drive.client, DOMAIN, "notes", files);
    expect(items.map(({ path }) => path)).toEqual([
      "inbox/new/a.md",
      "inbox/new/b.png",
      "inbox/new/c.txt",
    ]);
    expect(refused).toEqual([]);
    const add = (n: number) => ({
      kind: "add_entry",
      entry_id: `e-made-${n}`,
      text: undefined,
      target: "notes",
    });
    expect(drive.edits()).toEqual([add(1), add(2), add(3)]);
  });

  it("adds what it can and says why of the rest", async () => {
    const drive = shapedDrive({ taken: "A.md" });
    const files = [picked("a.md", "x"), picked("b.md", "x"), picked("big.bin", "")];
    files[2].arrayBuffer = async () => new ArrayBuffer(4 * 1024 * 1024);
    const { items, refused } = await addDriveFiles(drive.client, DOMAIN, "notes", files);
    expect(items.map(({ name }) => name)).toEqual(["b.md"]);
    expect(refused.map(({ name }) => name)).toEqual(["a.md", "big.bin"]);
    expect(refused[0].why).toMatch(/already waits in the inbox/);
    expect(refused[1].why).toMatch(/too large/);
  });

  it("says that the place is lost where the map did not take the item", async () => {
    const drive = shapedDrive();
    const call = drive.client.call;
    drive.client.call = vi.fn(async (op: string, input: unknown) =>
      op === "graph.edit"
        ? { ok: false, kept: false, sentence: "Not here yet." }
        : call(op as never, input as never),
    ) as unknown as CoreClient["call"];
    const made = await createDriveFile(drive.client, DOMAIN, "notes", "Idea");
    expect(made.notice).toMatch(/Not here yet\. In the inbox it stands without its place then\.$/);
    const now = await createDriveFile(drive.client, DOMAIN, "notes", "Idea", { now: true });
    expect(now.notice).not.toMatch(/inbox/);
  });

  it("never writes over a name that is the same in another Unicode form", async () => {
    const drive = shapedDrive({ taken: "Cafe\u0301.md" });
    await expect(createDriveFile(drive.client, DOMAIN, "notes", "Caf\u00e9")).rejects.toThrow(
      /already waits/,
    );
    expect(drive.puts()).toEqual([]);
  });

  it("puts it there now, with no target, when that is chosen", async () => {
    const drive = shapedDrive();
    await createDriveFile(drive.client, DOMAIN, "notes", "Idea", { now: true });
    const files = [picked("a.md", "x")];
    await addDriveFiles(drive.client, DOMAIN, "notes", files, { now: true });
    expect(drive.puts()).toEqual(["Notes/Idea.md", "Notes/a.md"]);
    for (const edit of drive.edits()) expect(edit).not.toHaveProperty("target");
    expect(drive.edits()[0]).toHaveProperty("written", true);
    // Chosen for that one alone.
    await createDriveFile(drive.client, DOMAIN, "notes", "Next");
    expect(drive.puts()[2]).toBe("inbox/new/Next.md");
  });

  it.each([
    ["has an older 00-inbox and no inbox", { inbox: "00-inbox" }],
    ["does not declare where an item is meant to go", { declares: false }],
  ])("makes it in its place where the drive %s", async (_, shape) => {
    const drive = shapedDrive(shape);
    const made = await createDriveFile(drive.client, DOMAIN, "notes", "Idea");
    expect(made).toMatchObject({ path: "Notes/Idea.md", nodeId: "n-made-1" });
    expect(made.notice).toBeUndefined();
    expect(drive.edits()).toHaveLength(1);
    expect(drive.edits()[0]).not.toHaveProperty("target");
  });

  it("moves an item worked on to progress, the same entry, and leaves its target", async () => {
    const drive = shapedDrive();
    const inbox = await inboxOf(drive.client, DOMAIN, "main");
    if (inbox === null) throw new Error("no inbox");
    const item: InboxItem = {
      ...inbox.lists.new,
      ...DOMAIN,
      list: "new",
      entryId: "e-idea",
      path: "inbox/new/Idea.md",
      name: "Idea.md",
      nodeId: "n-idea",
      title: "Idea",
      folder: false,
      atMs: 1,
      target: { nodeId: "notes", title: "Notes" },
    };
    expect(await workOn(drive.client, inbox, item)).toBeNull();
    expect(drive.moves()).toEqual([
      {
        target: { server: DOMAIN.server, domain: DOMAIN.domain },
        entry: "e-idea",
        to_drive: "main",
        to: "inbox/progress/Idea.md",
      },
    ]);
    expect(drive.edits()).toEqual([{ kind: "hold_entry", node_id: "n-idea" }]);
    const none = shapedDrive({ progress: false });
    const without = await inboxOf(none.client, DOMAIN, "main");
    if (without === null) throw new Error("no inbox");
    await expect(workOn(none.client, without, item)).rejects.toThrow(/no “progress” folder/);
  });
});
