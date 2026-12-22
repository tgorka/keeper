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
import {
  createDriveFile,
  createDriveFolder,
  deleteJourneyNode,
  extractEntryIdFromDirRef,
  normalizeSingleName,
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

  it("parses entry ids from okf:directory values", () => {
    expect(extractEntryIdFromDirRef("files:tgdrive/01M9RN5F7VR4GNPFK957YK46VS")).toBe(
      "01M9RN5F7VR4GNPFK957YK46VS",
    );
    expect(extractEntryIdFromDirRef("not-a-ref")).toBeNull();
    expect(extractEntryIdFromDirRef(null)).toBeNull();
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
        edit: { kind: "add_entry", entry_id: "e-new-file", text: "# Field log\n\n" },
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
