/**
 * Unit tests for `drive-actions.ts`: UTF-8 base64 encoding, `okf:directory` parsing, file saving
 * via `files.put` (including `conflict_copy`, `recreated`, `sent`), creating files (with
 * case-insensitive overwrite protection) & folders (drive-backed + pure graph fallback), renaming
 * without downloading file bytes (`files.ls` on parent instead of `files.get`), proposal handling,
 * root protection, and delete planning / execution (recursive folder deletion via desktop shell +
 * non-empty folder refusal when shell is absent).
 */
import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphViewNodeOutput } from "@/lib/core/gen/operations";
import {
  backInTheInbox,
  canUndo,
  type FiledItem,
  type Filing,
  fileItem,
  findPlaces,
  finishFiling,
  stillWaits,
  undoFiling,
} from "@/lib/drive-filing";
import { type Inbox, type InboxItem, inboxOf, workOn } from "@/lib/drive-inbox";
import {
  AsksAnew,
  addDriveFiles,
  CHANGED_MEANWHILE,
  createDriveFile,
  createDriveFolder,
  deleteJourneyNode,
  type FileToDelete,
  makeVariant,
  NO_REVISION,
  normalizeSingleName,
  type PickedFile,
  planDeleteJourneyNode,
  renameJourneyNode,
  STAYS_OTHER,
  saveFileText,
  utf8ToBase64,
  withKeptExtension,
} from "./drive-actions";
import { actionErrorSentence, nameWaits } from "./drive-save";
import {
  addAddressToInbox,
  finalizeUploadedPaths,
  resolveInboxDestination,
  topLevelUploadedEntries,
} from "./inbox-drop-actions";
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

it("names the file that waits, where a new one is to get its name", () => {
  const taken = {
    code: "CONFLICT",
    reason: "files.exists",
    message: "there: 01X",
    retryable: false,
  };
  expect(actionErrorSentence(nameWaits(taken, "a.md"), "")).toBe(
    "“a.md” waits on this device to be sent already. Give this one another name.",
  );
  const other = { ...taken, reason: "files.changed" };
  expect(nameWaits(other, "a.md")).toBe(other);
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

  it("keeps a page of Keeperbook a page, and calls its node as the page", async () => {
    const calls: { op: string; input: unknown }[] = [];
    const client = stubClient((op, input) => {
      calls.push({ op, input });
      if (op === "graph.view_node") {
        const locator = { kind: "internal", entry_id: "e-1", locator: null, format: null };
        return makeView({ node: makeNode({ title: "North ridge" }), locator });
      }
      if (op === "files.drives") return { drives: [{ name: "main", root_id: "r" }] };
      if (op === "files.ls") {
        const path = "wiki/notebooks/Work/North ridge.page.html";
        const name = "North ridge.page.html";
        return { entries: [{ id: "e-1", name, drive: "main", path, kind: "file" }] };
      }
      return op === "files.move" ? { outcome: "accepted" } : { ok: true, kept: true };
    });
    const renamed = await renameJourneyNode(client, DOMAIN, makeNode(), "South ridge.html");
    expect(renamed).toMatchObject({ name: "South ridge.page.html", title: "South ridge" });
    expect(calls.find(({ op }) => op === "files.move")?.input).toMatchObject({
      to: "wiki/notebooks/Work/South ridge.page.html",
    });
    expect(calls.find(({ op }) => op === "graph.edit")?.input).toMatchObject({
      edit: { kind: "set_title", title: "South ridge" },
    });
  });

  it("gives a web page any title, for no drive has a file of that name", async () => {
    const edits: unknown[] = [];
    const source = "https";
    const client = stubClient((op, input) => {
      if (op === "graph.view_node") {
        return makeView({
          node: makeNode({ source, title: "Tides" }),
          locator: {
            kind: "https",
            locator: "https://example.org/a",
            entry_id: null,
            format: null,
          },
        });
      }
      edits.push((input as { edit: unknown }).edit);
      return { ok: true, kept: true, sentence: "Saved.", request_id: "r-1", created_node: null };
    });
    const page = makeNode({ source, title: "Tides" });
    const renamed = await renameJourneyNode(client, DOMAIN, page, " Tides: spring/neap ");
    expect(renamed.title).toBe("Tides: spring/neap");
    expect(edits).toEqual([{ kind: "set_title", node_id: "n-1", title: "Tides: spring/neap" }]);
    await expect(renameJourneyNode(client, DOMAIN, page, "  ")).rejects.toThrow("Enter a name.");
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
    // Two dots, and one extension: a page of Keeperbook stays a page.
    for (const typed of ["South ridge", "South ridge.html", "South ridge.PAGE.HTML"]) {
      expect(withKeptExtension(typed, "North ridge.page.html")).toBe("South ridge.page.html");
    }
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

  describe("of a file the person was shown", () => {
    const stays = "“week 1.md” stays.";
    const path = "plans/week 1.sync-conflict-20261221-101500-mac2.md";
    const question = "Delete “The version that was on mac2” of “week 1.md”?";
    /** As Rust really sends them, which its own tests hold against the same file. */
    const refusals: Record<string, { sentence: string; reason: string }> = JSON.parse(
      readFileSync("src-tauri/crates/keeper-files/tests/integration/refused_deletes.json", "utf8"),
    );
    const shellOf = (): JourneyFilesShell => ({
      rename: vi.fn(),
      deletePlan: vi.fn(async () => ({
        question: `Delete “${path}”?`,
        detail: "It is deleted from the drive “main”.",
        confirm: "Delete",
        refusal: null,
      })),
      delete: vi.fn(async () => undefined),
    });
    const fileOf = (more: { bare?: boolean; revision?: string } = {}) => ({
      entryId: "e-2",
      drive: "main",
      path,
      name: "week 1",
      revision: "3",
      bare: true,
      question,
      check: vi.fn<FileToDelete["check"]>(async () => ({ stays })),
      sent: vi.fn(),
      ...more,
    });
    const target = { server: DOMAIN.server, domain: DOMAIN.domain };
    /** What the core was asked, and answered with `answers` by operation; anything else is a fault. */
    const coreOf = (answers: Record<string, () => unknown>) => {
      const calls: { op: string; input: unknown }[] = [];
      const client = stubClient((op, input) => {
        calls.push({ op, input });
        if (!(op in answers)) throw new Error(`unexpected ${op}`);
        return answers[op]();
      });
      return { calls, client };
    };
    const theDelete = {
      op: "files.delete",
      input: { target, entry: "e-2", expected_revision: "3" },
    };

    it("takes that entry at that revision, and asks each time whether it may", async () => {
      const { calls, client } = coreOf({ "files.delete": () => ({ outcome: "accepted" }) });
      const [shell, file] = [shellOf(), fileOf()];
      const node = makeNode({ id: "entry tgdrive e-2" });

      const plan = await planDeleteJourneyNode(client, DOMAIN, node, shell, file);
      expect(plan).toMatchObject({ question, refusal: null });
      expect(plan.detail).toBe(`It is deleted from the drive “main”. ${stays}`);
      // The other version went while the question stood, or another one stays than was said.
      const answer = () => deleteJourneyNode(client, DOMAIN, node, plan, shell, file);
      file.check.mockResolvedValueOnce({ refusal: "It is the last." });
      await expect(answer()).rejects.toThrow("It is the last.");
      file.check.mockResolvedValueOnce({ stays: "“The version from this device” stays." });
      await expect(answer()).rejects.toThrow(new AsksAnew(STAYS_OTHER));
      expect(calls).toEqual([]);
      expect(await answer()).toMatchObject({ proposed: false });
      // There is nothing of it on the map to take away, and nothing to look up; by its path it is never deleted.
      expect(calls).toEqual([theDelete]);
      expect(shell.delete).not.toHaveBeenCalled();
      expect(file.sent.mock.calls).toEqual([["asked"], ["deleted"]]);

      file.check.mockResolvedValue({ refusal: "It is the last." });
      const refused = await planDeleteJourneyNode(client, DOMAIN, node, shell, file);
      expect(refused).toMatchObject({ question, refusal: "It is the last." });
    });

    it("never takes what its node stands for by now, and leaves that node on the map", async () => {
      const node = makeNode({ id: "n-2" });
      const answers = (entry_id: string) => ({
        "graph.view_node": () =>
          makeView({ node, locator: { entry_id } as never, incoming_total: 4 }),
        "files.delete": () => ({ outcome: "accepted" }),
        "graph.edit": () => ({ ok: true, kept: true }),
      });
      const run = async (entry: string) => {
        const { calls, client } = coreOf(answers(entry));
        const [shell, file] = [shellOf(), fileOf({ bare: false })];
        const plan = await planDeleteJourneyNode(client, DOMAIN, node, shell, file);
        const done = await deleteJourneyNode(client, DOMAIN, node, plan, shell, file);
        expect(done.isOtherNode ?? false).toBe(entry !== "e-2");
        expect(shell.delete).not.toHaveBeenCalled();
        expect(calls.find(({ op }) => op === "files.delete")).toEqual(theDelete);
        return { detail: plan.detail, asked: calls.map(({ op }) => op) };
      };
      const own = await run("e-2");
      expect(own.detail).toContain("4 other items link to it");
      expect(own.asked).toEqual(["graph.view_node", "files.delete", "graph.edit"]);
      const other = await run("e-1");
      expect(other.detail).not.toContain("link to it");
      expect(other.asked).toEqual(["graph.view_node", "files.delete"]);
    });

    /** The file asked about, and the answer to a yes, where the drive answers with `error`. */
    const refusedWith = async (error: unknown) => {
      const { client } = coreOf({
        "files.delete": () => {
          throw error;
        },
      });
      const file = fileOf();
      const node = makeNode({ id: "entry tgdrive e-2" });
      const plan = await planDeleteJourneyNode(client, DOMAIN, node, shellOf(), file);
      return { file, answer: () => deleteJourneyNode(client, DOMAIN, node, plan, shellOf(), file) };
    };

    it("says that it was changed where the file is at another revision by then", async () => {
      const { file, answer } = await refusedWith(refusals["a newer revision"]);
      // Only the server knows of it so far.
      await expect(answer()).rejects.toThrow(CHANGED_MEANWHILE);
      expect(file.sent.mock.calls).toEqual([["asked"], ["refused"]]);
      // The listing knows: it changed, or something of it waits here.
      file.check.mockResolvedValueOnce({ stays }).mockResolvedValueOnce({ refusal: "It waits." });
      await expect(answer()).rejects.toThrow("It waits.");
      file.check.mockResolvedValueOnce({ stays }).mockRejectedValueOnce(new Error("offline"));
      await expect(answer()).rejects.toThrow(CHANGED_MEANWHILE);
    });

    it.each([
      "offline",
      "forbidden",
      "under review",
      "changed in the drive's folder",
      "gone",
    ])("says in a person's words that nothing was done: %s", async (name) => {
      const { sentence, ...error } = refusals[name];
      const { file, answer } = await refusedWith(error);
      await expect(answer()).rejects.toThrow(new Error(sentence));
      expect(file.sent.mock.calls).toEqual([["asked"], ["refused"]]);
    });

    it.each([
      ["no answer came", refusals.unanswered],
      ["the window lost its service", new Error("the service went away")],
      ["nobody can read what came", { ...refusals.offline, code: "INTERNAL", reason: "row" }],
    ])("never says that nothing was done where %s", async (_, error) => {
      const { file, answer } = await refusedWith(error);
      await expect(answer()).rejects.toThrow(new Error(refusals.unanswered.sentence));
      // It stays owed.
      expect(file.sent.mock.calls).toEqual([["asked"]]);
    });

    it("asks nothing without a revision, and says what else keeps it", async () => {
      const node = makeNode({ id: "entry tgdrive e-2" });
      const { calls, client } = coreOf({
        "files.delete": () => ({ outcome: "refused", refused: "Only its owner may." }),
      });
      const old = fileOf({ revision: "" });
      const plan = await planDeleteJourneyNode(client, DOMAIN, node, undefined, old);
      expect(plan).toMatchObject({ question, refusal: NO_REVISION });
      await expect(deleteJourneyNode(client, DOMAIN, node, plan, undefined, old)).rejects.toThrow(
        NO_REVISION,
      );
      expect(calls).toEqual([]);
      const file = fileOf();
      const its = await planDeleteJourneyNode(client, DOMAIN, node, undefined, file);
      await expect(deleteJourneyNode(client, DOMAIN, node, its, undefined, file)).rejects.toThrow(
        "Only its owner may.",
      );
      expect(file.sent.mock.calls).toEqual([["asked"], ["refused"]]);
    });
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

describe("a variant of a file (E09-REQ-20)", () => {
  const at = { server: DOMAIN.server, domain: DOMAIN.domain };
  /** One folder with `offer.md`, and what copies and ties make of it, as Rust and the drive answer. */
  function drive(more: Record<string, (input: never) => unknown> = {}) {
    const files = new Map([["e-offer", { name: "offer.md", node: "n-offer" }]]);
    const ties: { from: string; to: string }[] = [];
    const calls: { op: string; input: Record<string, unknown> }[] = [];
    const mainOf = (node: string) => ties.find(({ from }) => from === node)?.to;
    const client = stubClient((op, raw) => {
      const input = raw as Record<string, unknown>;
      calls.push({ op, input });
      const stands = more[op];
      if (stands !== undefined) return stands(raw as never);
      if (op === "graph.view_node") {
        if (input.node === "col-notes") {
          return makeView({
            node: makeNode({ id: "col-notes", kind: "Collection", title: "Notes" }),
            properties: [
              {
                key: "okf:directory",
                value: "files:tgdrive/e-notes",
                display: "files:tgdrive/e-notes",
                kind: "text",
                lock: "source",
                reason: null,
                editable: false,
                pending: null,
              },
            ],
          });
        }
        const [entry, held] =
          [...files].find(([, { node }]) => node === input.node) ??
          (() => {
            throw new Error(`no node ${String(input.node)}`);
          })();
        const main = mainOf(held.node);
        return makeView({
          node: makeNode({ id: held.node, title: held.name }),
          locator: {
            kind: "internal",
            management: "managed",
            locator: `files:tgdrive/${entry}`,
            entry_id: entry,
            format: null,
          },
          ...(main === undefined ? {} : { variant_of: makeNode({ id: main }) }),
        });
      }
      if (op === "files.ls") {
        const entries = [...files].map(([id, { name }]) => ({
          id,
          drive: "main",
          name,
          path: `10-notes/${name}`,
          kind: "file",
          parent_id: "e-notes",
        }));
        return { folder: null, entries };
      }
      if (op === "files.copy") {
        const name = String(input.name);
        if ([...files.values()].some((one) => one.name === name)) return { outcome: "taken" };
        const id = `e-${files.size}`;
        files.set(id, { name, node: `n-${files.size}` });
        return { outcome: "copied", entry_id: id, path: `10-notes/${name}` };
      }
      if (op === "graph.edit_version") {
        const { entry_id, of } = input.edit as { entry_id: string; of: string };
        const node = files.get(entry_id)?.node ?? "";
        ties.push({ from: node, to: mainOf(of) ?? of });
        return { ok: true, kept: true, sentence: "Saved.", created_node: node };
      }
      throw new Error(`not in this test: ${op}`);
    });
    return { client, ties, calls, files };
  }

  it("ties a variant of a variant to the main file: two edges to one, and each beside it", async () => {
    const { client, ties, calls } = drive();
    const first = await makeVariant(client, DOMAIN, "n-offer", "offer Ana");
    expect(first).toEqual({
      kind: "file",
      name: "offer Ana.md",
      entryId: "e-1",
      nodeId: "n-1",
      path: "10-notes/offer Ana.md",
    });
    const second = await makeVariant(client, DOMAIN, "n-1", " offer Bea.md ");
    expect(second.name).toBe("offer Bea.md");
    expect(ties).toEqual([
      { from: "n-1", to: "n-offer" },
      { from: "n-2", to: "n-offer" },
    ]);
    // The second holds what the variant holds, and stands beside the main file.
    expect(calls.filter(({ op }) => op === "files.copy").map(({ input }) => input)).toEqual([
      { target: at, entry: "e-offer", beside: "e-offer", name: "offer Ana.md" },
      { target: at, entry: "e-1", beside: "e-offer", name: "offer Bea.md" },
    ]);
    expect(calls.some(({ op }) => op === "files.put" || op === "files.get")).toBe(false);
  });

  it("makes nothing over a file that is there, nor of text that was not sent", async () => {
    const { client, ties } = drive();
    await expect(makeVariant(client, DOMAIN, "n-offer", "offer")).rejects.toThrow(
      "“offer.md” already exists in this folder. Give the variant another name.",
    );
    const waits = drive({ "files.copy": () => ({ outcome: "unsent" }) });
    await expect(makeVariant(waits.client, DOMAIN, "n-offer", "offer Ana")).rejects.toThrow(
      /changes of “offer\.md” that were not sent yet/,
    );
    await expect(makeVariant(client, DOMAIN, "n-offer", "a/b")).rejects.toThrow("slashes");
    expect([...ties, ...waits.ties]).toEqual([]);
  });

  it("says that the copy stands untied where the map did not take the tie", async () => {
    const { client } = drive({
      "graph.edit_version": () => ({ ok: false, kept: false, sentence: "The graph is locked." }),
    });
    const made = await makeVariant(client, DOMAIN, "n-offer", "offer Ana");
    expect(made).toMatchObject({ entryId: "e-1", nodeId: null });
    expect(made.notice).toBe(
      "The copy is on the drive, but it is not tied to “offer.md” as its variant: The graph is locked.",
    );
  });

  it("says before a main file is deleted that its variants stay", async () => {
    const { client } = drive();
    const plain = client.call.bind(client);
    client.call = (async (op: string, input: never) => {
      const answer = (await plain(op as never, input)) as unknown as GraphViewNodeOutput;
      if (op !== "graph.view_node" || answer.node.id !== "n-offer") return answer;
      const variants = [makeNode({ id: "n-1" }), makeNode({ id: "n-2" })];
      return { ...answer, incoming_total: 3, variants };
    }) as unknown as CoreClient["call"];
    const plan = await planDeleteJourneyNode(client, DOMAIN, makeNode({ id: "n-offer" }));
    expect(plan.detail).toBe(
      "It will be removed from the drive on every device that holds it. One other item links to it: the link will lead nowhere. Its 2 variants stay, each as a file of its own.",
    );
  });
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

// ── filing (graph-modules E04 S4) ──────────────────────────────────────────────────────────

const FILED = {
  was: { title: "outside content", tags: [], properties: {} },
  gave: { title: "Plan", tags: ["sea"], properties: {} },
  targets: ["notes"],
  made: ["edge-place"],
  had: [],
};

/** A drive whose files move: `Plan.md` waits in `inbox/new`, meant for `Notes`. */
function filingDrive({ inNotes = [] as string[] } = {}) {
  const dirs: Record<string, { path: string; parent: string }> = {
    "e-root": { path: "", parent: "e-root" },
    "e-notes": { path: "Notes", parent: "e-root" },
    "e-ideas": { path: "Notes/Ideas", parent: "e-notes" },
    "e-inbox": { path: "inbox", parent: "e-root" },
    "e-new": { path: "inbox/new", parent: "e-inbox" },
  };
  const files = new Map<string, { name: string; folder: string }>([
    ["e-plan", { name: "Plan.md", folder: "e-new" }],
    ...inNotes.map((name): [string, { name: string; folder: string }] => [
      `e-${name}`,
      { name, folder: "e-notes" },
    ]),
  ]);
  const nodes: Record<string, string> = {
    main: "e-root",
    notes: "e-notes",
    ideas: "e-ideas",
    "m-inbox": "e-inbox",
  };
  const leaf = (path: string) => path.slice(path.lastIndexOf("/") + 1);
  const row = (id: string, path: string, kind: string) => ({
    id,
    drive: "main",
    name: leaf(path),
    path,
    kind,
    size: kind === "file" ? 12 : null,
  });
  const calls: { op: string; input: Record<string, unknown> }[] = [];
  /** What the next call of an operation does instead. */
  const instead = new Map<string, () => unknown>();
  const client = stubClient((op, raw) => {
    const input = raw as Record<string, unknown>;
    calls.push({ op, input });
    const other = instead.get(op);
    if (other !== undefined) return other();
    switch (op) {
      case "graph.view_node": {
        const node = String(input.node);
        const value = `files:tgdrive/${nodes[node]}`;
        const properties =
          nodes[node] === undefined ? [] : [{ key: "okf:directory", display: value, value }];
        return makeView({
          node: makeNode({ id: node, kind: "Collection", title: node }),
          properties: properties as unknown as GraphViewNodeOutput["properties"],
        });
      }
      case "files.ls": {
        const at = String(input.entry);
        const { path } = dirs[at];
        const inside = [
          ...Object.entries(dirs)
            .filter(([id, dir]) => dir.parent === at && id !== at)
            .map(([id, dir]) => row(id, dir.path, "dir")),
          ...[...files]
            .filter(([, file]) => file.folder === at)
            .map(([id, { name }]) => row(id, `${path}/${name}`, "file")),
        ];
        return { folder: row(at, path, "dir"), entries: inside };
      }
      case "files.get":
        return { file: "/cache/plan" };
      case "files.move": {
        const to = String(input.to);
        const folder = Object.entries(dirs).find(
          ([, dir]) => dir.path === to.slice(0, to.lastIndexOf("/")),
        );
        files.set(String(input.entry), { name: leaf(to), folder: folder?.[0] ?? "" });
        return { outcome: "accepted" };
      }
      case "graph.edit":
        return { ok: true, kept: true, request_id: "r", sentence: "Saved.", filed: FILED };
      default:
        throw new Error(`unexpected ${op}`);
    }
  });
  const inputs = (op: string) => calls.filter((call) => call.op === op).map(({ input }) => input);
  return {
    client,
    files,
    instead,
    ops: () => calls.map(({ op }) => op),
    edits: () => inputs("graph.edit").map(({ edit }) => edit),
    moves: () => inputs("files.move").map(({ entry, to }) => `${entry} ${to}`),
  };
}

const folderAt = (name: string, path: string) => ({ entryId: `e-${name}`, drive: "main", path });
const INBOX: Inbox = {
  ...folderAt("inbox", "inbox"),
  lists: { new: folderAt("new", "inbox/new") },
};
const PLAN: InboxItem = {
  ...folderAt("plan", "inbox/new/Plan.md"),
  ...DOMAIN,
  list: "new",
  name: "Plan.md",
  nodeId: "n-plan",
  title: "outside content",
  folder: false,
  atMs: 1,
  target: { nodeId: "notes", title: "Notes" },
};
const NOTES_PLACE = { nodeId: "notes", title: "Notes" };
const filedOf = (came: Filing): FiledItem => {
  if (came.kind !== "filed") throw new Error(`not filed: ${JSON.stringify(came)}`);
  return came.item;
};

describe("filing an item of the inbox", () => {
  it("moves the same entry, then sends one change of the graph, and nothing of its bytes", async () => {
    const drive = filingDrive();
    const came = await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE);
    expect(came).toMatchObject({ kind: "filed", said: null });
    expect(drive.moves()).toEqual(["e-plan Notes/Plan.md"]);
    expect(drive.edits()).toEqual([{ kind: "file_entry", entry_id: "e-plan", folder: "e-notes" }]);
    // Its words are on this device before it moves; nothing is ever written.
    const ops = drive.ops();
    expect(ops.indexOf("files.get")).toBeLessThan(ops.indexOf("files.move"));
    expect(ops.indexOf("files.move")).toBeLessThan(ops.indexOf("graph.edit"));
    expect(ops).not.toContain("files.put");
  });

  it("files it in another place when that is chosen", async () => {
    const drive = filingDrive();
    await fileItem(drive.client, INBOX, PLAN, { nodeId: "ideas", title: "Ideas" });
    expect(drive.moves()).toEqual(["e-plan Notes/Ideas/Plan.md"]);
    expect(drive.edits()).toEqual([{ kind: "file_entry", entry_id: "e-plan", folder: "e-ideas" }]);
  });

  it("asks for another name where the folder has it in another case, and moves nothing", async () => {
    const drive = filingDrive({ inNotes: ["plan.md", "Cafe\u0301.md"] });
    const came = await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE);
    expect(came).toEqual({ kind: "taken", name: "plan.md" });
    const cafe = await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE, "Caf\u00e9.md");
    expect(cafe).toEqual({ kind: "taken", name: "Cafe\u0301.md" });
    expect(drive.moves()).toEqual([]);
    expect(drive.edits()).toEqual([]);
    // Another name it is, and the map is told what it was called: that was nobody's title.
    await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE, " Plan 2.md ");
    expect(drive.moves()).toEqual(["e-plan Notes/Plan 2.md"]);
    expect(drive.edits()[0]).toMatchObject({ named: "Plan.md" });
    await expect(fileItem(drive.client, INBOX, PLAN, NOTES_PLACE, "a/b.md")).rejects.toThrow(
      /slashes/,
    );
  });

  it.each([
    [
      "throws",
      () => {
        throw { code: "CONFLICT", reason: "conflict", message: "It changed elsewhere first." };
      },
    ],
    ["answers so", () => ({ outcome: "conflict", refused: "It changed elsewhere first." })],
  ])("leaves the graph alone where the drive refuses the move and %s", async (_, answer) => {
    const drive = filingDrive();
    drive.instead.set("files.move", answer);
    await expect(fileItem(drive.client, INBOX, PLAN, NOTES_PLACE)).rejects.toMatchObject({
      message: "It changed elsewhere first.",
    });
    expect(drive.edits()).toEqual([]);
    expect(drive.files.get("e-plan")?.folder).toBe("e-new");
  });

  it("says that the map follows, or why it did not take it, once the file lies there", async () => {
    const drive = filingDrive();
    const note = "The map follows as soon as keeper reaches the server.";
    drive.instead.set("graph.edit", () => ({ ok: true, kept: true, note, filed: FILED }));
    expect(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE)).toMatchObject({ said: note });

    const refusing = filingDrive();
    refusing.instead.set("graph.edit", () => ({ ok: false, kept: false, sentence: "Not yours." }));
    const came = await fileItem(refusing.client, INBOX, PLAN, NOTES_PLACE);
    expect(came).toMatchObject({
      said: "It is in Notes on the drive, but the map did not take it: Not yours.",
      item: { filed: null },
    });
    // Taken back, the map is asked too: it may have followed by itself meanwhile.
    refusing.instead.clear();
    expect(await undoFiling(refusing.client, filedOf(came))).toEqual({ undone: true, said: null });
    expect(refusing.files.get("e-plan")?.folder).toBe("e-new");
    expect(refusing.edits()[1]).toEqual({
      kind: "unfile_entry",
      entry_id: "e-plan",
      folder: "e-new",
    });
  });

  it("files nothing in the inbox, a drive's top, or a collection without a folder", async () => {
    for (const nodeId of ["m-inbox", "main", "nowhere"]) {
      const drive = filingDrive();
      const place = { nodeId, title: "There" };
      await expect(fileItem(drive.client, INBOX, PLAN, place)).rejects.toThrow(/another place/);
      expect(drive.moves()).toEqual([]);
    }
  });

  it("asks for no graph change of a move that waits for a review", async () => {
    const drive = filingDrive();
    drive.instead.set("files.move", () => ({ outcome: "proposed" }));
    expect(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE)).toMatchObject({ kind: "waits" });
    expect(drive.edits()).toEqual([]);
  });

  it("takes it back under the name it had, with what the map changed for it", async () => {
    const drive = filingDrive();
    const item = filedOf(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE, "Plan 2.md"));
    expect(await canUndo(drive.client, item)).toBe(true);
    expect(await undoFiling(drive.client, item)).toEqual({ undone: true, said: null });
    expect(drive.moves()[1]).toBe("e-plan inbox/new/Plan.md");
    expect(drive.edits()[1]).toEqual({
      kind: "unfile_entry",
      entry_id: "e-plan",
      folder: "e-new",
      filed: FILED,
    });
    // Its words, a later save's among them, are here before it moves; nothing is written.
    const ops = drive.ops();
    expect(ops.lastIndexOf("files.get")).toBeLessThan(ops.lastIndexOf("files.move"));
    expect(ops).not.toContain("files.put");
  });

  it("takes back a file that was saved again meanwhile: the same entry, as it is now", async () => {
    const drive = filingDrive();
    const item = filedOf(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE));
    drive.instead.set("files.put", () => ({ outcome: "accepted", entry_id: "e-plan" }));
    await saveFileText(drive.client, DOMAIN, "e-plan", "# Later\n");
    expect(await canUndo(drive.client, item)).toBe(true);
    expect((await undoFiling(drive.client, item)).undone).toBe(true);
    expect(drive.files.get("e-plan")).toEqual({ name: "Plan.md", folder: "e-new" });
    // The one write is the save's own.
    expect(drive.ops().filter((op) => op === "files.put")).toHaveLength(1);
  });

  it("files nothing that another device moved or renamed since the list was read", async () => {
    for (const now of [
      { name: "Plan.md", folder: "e-ideas" },
      { name: "Renamed.md", folder: "e-new" },
    ]) {
      const drive = filingDrive();
      drive.files.set("e-plan", now);
      await expect(fileItem(drive.client, INBOX, PLAN, NOTES_PLACE)).rejects.toThrow(/meanwhile/);
      expect(drive.moves()).toEqual([]);
    }
  });

  it("lets the map follow a file that is back in the inbox, though nobody knows what changed", async () => {
    const drive = filingDrive();
    expect(await backInTheInbox(drive.client, INBOX, PLAN)).toBeNull();
    expect(drive.edits()).toEqual([{ kind: "unfile_entry", entry_id: "e-plan", folder: "e-new" }]);
    expect(drive.moves()).toEqual([]);
  });

  it("knows whether the map's change still waits on this device", async () => {
    const drive = filingDrive();
    const item = filedOf(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE));
    const states = async (state: string | null) => {
      const entries = state === null ? [] : [{ request_id: "r", state }];
      drive.instead.set("graph.pending", () => ({ ok: true, entries }));
      return stillWaits(drive.client, item);
    };
    expect(await states("queued")).toBe(true);
    expect(await states("conflict")).toBe(false);
    expect(await states(null)).toBe(false);
    drive.instead.set("graph.pending", () => {
      throw new Error("locked");
    });
    expect(await stillWaits(drive.client, item)).toBeNull();
    expect(await stillWaits(drive.client, { ...item, requestId: null })).toBe(false);
  });

  it("goes on where an undo stopped after the file was back", async () => {
    const drive = filingDrive();
    const item = filedOf(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE));
    drive.instead.set("graph.edit", () => ({ ok: false, kept: false, sentence: "Not now." }));
    expect(await undoFiling(drive.client, item)).toMatchObject({
      undone: false,
      said: expect.stringContaining("Not now."),
    });
    drive.instead.clear();
    expect(await canUndo(drive.client, item)).toBe(true);
    expect((await undoFiling(drive.client, item)).undone).toBe(true);
    expect(drive.moves()).toHaveLength(2);
  });

  it("undoes nothing of an item that was changed since, or whose name is taken there", async () => {
    const drive = filingDrive();
    const item = filedOf(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE));
    drive.files.set("e-other", { name: "PLAN.md", folder: "e-new" });
    await expect(undoFiling(drive.client, item)).rejects.toThrow(/Another “PLAN.md” waits/);
    drive.files.set("e-plan", { name: "Renamed.md", folder: "e-notes" });
    expect(await canUndo(drive.client, item)).toBe(false);
    await expect(undoFiling(drive.client, item)).rejects.toThrow(/since/);
    expect(drive.moves()).toHaveLength(1);
    expect(drive.edits()).toHaveLength(1);
  });

  it("lets the map follow a file by its entry alone, after keeper stopped in between", async () => {
    const drive = filingDrive();
    const locator = { entry_id: "e-plan" } as GraphViewNodeOutput["locator"];
    drive.instead.set("graph.view_node", () => makeView({ locator }));
    expect(await finishFiling(drive.client, DOMAIN, "n-plan")).toEqual({ item: null, said: null });
    expect(drive.edits()).toEqual([{ kind: "file_entry", entry_id: "e-plan" }]);
    expect(drive.moves()).toEqual([]);
  });

  it("adds what the map changes later to what a filing changed first", async () => {
    const drive = filingDrive();
    const first = { ...FILED, gave: { tags: [], properties: {} }, targets: ["notes"] };
    drive.instead.set("graph.edit", () => ({ ok: true, kept: true, unread: true, filed: first }));
    const was = filedOf(await fileItem(drive.client, INBOX, PLAN, NOTES_PLACE, "Plan 2.md"));
    expect(was.unread).toBe(true);
    const next = { ...FILED, was: FILED.gave, targets: [], made: ["edge-link"], had: ["x"] };
    drive.instead.set("graph.edit", () => ({ ok: true, kept: true, filed: next }));
    const { item } = await finishFiling(drive.client, DOMAIN, "n-plan", was);
    expect(drive.edits()[1]).toEqual({ kind: "file_entry", entry_id: "e-plan", named: "Plan.md" });
    expect(item).toMatchObject({
      unread: false,
      filed: { was: FILED.was, targets: ["notes"], made: ["edge-place", "edge-link"], had: [] },
    });
    expect(item?.filed?.gave.tags).toEqual(["sea"]);
  });

  it("finds places by their name, none of them in the inbox or the domain's own", async () => {
    const node = (id: string) => makeNode({ id, kind: "Collection", title: id });
    const group = (collection: string | null, path: string[], ...hits: string[]) => ({
      collection: collection === null ? null : node(collection),
      path: path.map(node),
      hits: hits.map((id) => ({ node: node(id), incoming: 0 })),
    });
    const client = stubClient(() => ({
      ok: true,
      groups: [
        group(null, [], "root"),
        group("root", ["root"], "notes", "m-inbox"),
        group("m-inbox", ["root", "m-inbox"], "new"),
        group("new", ["root", "m-inbox", "new"], "notes of an upload"),
      ],
    }));
    expect(await findPlaces(client, DOMAIN, "m-inbox", " no ")).toEqual([
      { nodeId: "notes", title: "notes", within: "root" },
    ]);
    expect(await findPlaces(client, DOMAIN, "m-inbox", "  ")).toEqual([]);
  });
});

describe("path-based inbox imports and addresses (Story 4.1)", () => {
  it("extracts only direct children of inbox/new (top-level folders and loose files) for keeper:target", () => {
    const entries = topLevelUploadedEntries("inbox/new", {
      folders: [
        { target: "inbox/new/Batch", entryId: "e-batch" },
        { target: "inbox/new/Batch/sub-01", entryId: "e-sub" },
      ],
      outcomes: [
        {
          target: "inbox/new/Batch/sub-01/file-001.txt",
          kind: "sent",
          sentence: "Sent.",
          entryId: "e-inner",
        },
        {
          target: "inbox/new/archive-50mb.bin",
          kind: "sent",
          sentence: "Sent.",
          entryId: "e-big",
        },
        {
          target: "inbox/new/bad-link",
          kind: "refused",
          sentence: "It is a link; pick the file it points to instead.",
        },
      ],
      sent: 2,
      waiting: 0,
      unconfirmed: 0,
      refused: 1,
      skipped: 0,
      cancelled: false,
      summary: "2 files sent, 1 not sent.",
    });
    expect(entries).toEqual([
      { kind: "folder", target: "inbox/new/Batch", name: "Batch", entryId: "e-batch" },
      {
        kind: "file",
        target: "inbox/new/archive-50mb.bin",
        name: "archive-50mb.bin",
        entryId: "e-big",
      },
    ]);
  });

  it("places top-level uploaded entries with keeper:target and lists every partial failure", async () => {
    const drive = shapedDrive();
    const destination = await resolveInboxDestination(drive.client, DOMAIN, "notes");
    expect(destination).toMatchObject({
      folder: { drive: "main", path: "inbox/new" },
      meantFor: "notes",
      waits: true,
    });
    const result = await finalizeUploadedPaths(drive.client, DOMAIN, destination, {
      folders: [{ target: "inbox/new/Batch", entryId: "e-batch" }],
      outcomes: [
        {
          target: "inbox/new/Batch/a.txt",
          kind: "sent",
          sentence: "Sent.",
          entryId: "e-a",
        },
        {
          target: "inbox/new/big.bin",
          kind: "sent",
          sentence: "Sent.",
          entryId: "e-big",
        },
        {
          target: "inbox/new/broken.link",
          kind: "refused",
          sentence: "It is a link; pick the file it points to instead.",
        },
      ],
      sent: 2,
      waiting: 0,
      unconfirmed: 0,
      refused: 1,
      skipped: 0,
      cancelled: false,
      summary: "2 files sent, 1 not sent.",
    });
    expect(result.items.map(({ kind, entryId }) => ({ kind, entryId }))).toEqual([
      { kind: "folder", entryId: "e-batch" },
      { kind: "file", entryId: "e-big" },
    ]);
    expect(result.refused).toEqual([
      {
        name: "inbox/new/broken.link",
        why: "It is a link; pick the file it points to instead.",
      },
    ]);
    expect(drive.edits()).toEqual([
      { kind: "add_entry", entry_id: "e-batch", text: undefined, target: "notes" },
      { kind: "add_entry", entry_id: "e-big", text: undefined, target: "notes" },
    ]);
  });

  it("puts a dropped web address (including Google Docs) into inbox/new and connects keeper:target", async () => {
    const drive = shapedDrive();
    const added = await addAddressToInbox(
      drive.client,
      DOMAIN,
      "https://docs.google.com/document/d/1abc/edit",
      "",
      { targetNodeId: "notes" },
    );
    expect(added?.inInbox).toBe(true);
    expect(added?.nodeId).toBe("n-made-0");
    expect(added?.title).toContain("docs.google.com");
    expect(drive.edits()).toEqual([
      {
        kind: "add_entry",
        entry_id: "e-new",
        text: undefined,
      },
      {
        kind: "connect",
        node_id: "n-made-0",
        relation: "contains",
        outgoing: true,
        target: {
          kind: "new",
          node_kind: "Resource",
          title: added?.title,
          address: "https://docs.google.com/document/d/1abc/edit",
        },
      },
      {
        kind: "connect",
        node_id: "n-made-0",
        relation: "keeper:target",
        outgoing: true,
        target: { kind: "existing", id: "notes" },
      },
    ]);
  });
});
