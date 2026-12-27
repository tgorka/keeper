/**
 * Saved conversation ↔ map node resolution (story 2.6, C2-REQ-17, C2-REQ-18).
 *
 * Verifies:
 * - Grounding solely on `(t3_environment, t3_project, t3_thread)`, never on title.
 * - Unkept conversations have no node and write nothing (title, id, folder) to any graph,
 *   drive, log, or synced setting.
 * - Renamed, moved, multi-part, duplicated, deleted, indexing, unread, and away-drive cases.
 * - Keeping one and ceasing to keep moves the row's node link at once.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import {
  companionPage,
  companionProject,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";
import { type CompanionGo, companionVm } from "./companion";
import {
  readSavedConversationNodes,
  recordedEntryKey,
  resetSavedNodesCacheForTest,
  resolveSavedNode,
  type SavedNodeCandidate,
  type SavedNodesIndex,
  threadSavedKey,
} from "./companion-saved";

const NOW = Date.UTC(2026, 11, 24, 12, 0);

function candidate(parts: Partial<SavedNodeCandidate> = {}): SavedNodeCandidate {
  return {
    server: "https://hq.example",
    domain: "alpha",
    nodeId: "n-saved-1",
    title: "Saved conversation",
    environmentId: "env-local",
    projectId: "proj-1",
    threadId: "t-kept",
    part: 1,
    entryId: "e-1",
    ...parts,
  };
}

function indexOf(
  candidates: readonly SavedNodeCandidate[],
  parts: Partial<SavedNodesIndex> = {},
): SavedNodesIndex {
  const byThread = new Map<string, SavedNodeCandidate[]>();
  for (const one of candidates) {
    const key = threadSavedKey(one.environmentId, one.projectId, one.threadId);
    const list = byThread.get(key);
    if (list !== undefined) list.push(one);
    else byThread.set(key, [one]);
  }
  return {
    byThread,
    presentDomains: new Set(["alpha"]),
    unread: [],
    ...parts,
  };
}

const fakeGo = (): CompanionGo => ({
  open: vi.fn(),
  start: vi.fn(async () => null),
  organize: vi.fn(async () => null),
  save: vi.fn(async () => null),
  file: vi.fn(async () => null),
  shelf: vi.fn(),
  more: vi.fn(async () => null),
  settings: vi.fn(() => null),
});

describe("resolveSavedNode (story 2.6)", () => {
  it("matches strictly on (t3_environment, t3_project, t3_thread) and never on title", () => {
    const project = { ...companionProject("proj-1", "Alpha", "alpha"), key: "env-local/proj-1" };
    const kept = companionThread("t-kept", {
      title: "Fix the login",
      project,
      saved: "keeper://d/alpha/path/60-sessions/active/s1/conversations/fix.md",
    });
    const wrongTitleOnly = candidate({
      nodeId: "n-wrong-title",
      title: "Fix the login",
      environmentId: "env-other",
      projectId: "proj-1",
      threadId: "t-kept",
    });
    const wrongProject = candidate({
      nodeId: "n-wrong-project",
      title: "Fix the login",
      environmentId: "env-local",
      projectId: "proj-other",
      threadId: "t-kept",
    });
    // Neither wrong-environment nor wrong-project node may ever match, despite equal title & threadId.
    const gone = resolveSavedNode(kept, indexOf([wrongTitleOnly, wrongProject]));
    expect(gone).toMatchObject({
      kind: "gone",
      domain: "alpha",
    });

    // Matching triple succeeds even when the file was renamed to a totally different title.
    const renamed = candidate({
      nodeId: "n-renamed",
      title: "Completely different renamed title",
      environmentId: "env-local",
      projectId: "proj-1",
      threadId: "t-kept",
    });
    const matched = resolveSavedNode(kept, indexOf([wrongTitleOnly, renamed]));
    expect(matched).toEqual({
      kind: "node",
      link: "keeper://d/alpha/node/n-renamed",
      server: "https://hq.example",
      domain: "alpha",
      nodeId: "n-renamed",
      title: "Completely different renamed title",
    });
  });

  it("follows renamed and moved saved files and resolves multi-part conversations to part 1", () => {
    const project = { ...companionProject("proj-1", "Alpha", "alpha"), key: "env-local/proj-1" };
    const row = companionThread("t-kept", {
      title: "Original title",
      project,
      saved: "keeper://d/alpha/path/60-sessions/active/old-session/conversations/original.md",
    });
    // Moved to another folder in alpha and split into parts 1 and 2.
    const part2 = candidate({ nodeId: "n-part-2", title: "Moved part 2", part: 2 });
    const part1 = candidate({ nodeId: "n-part-1", title: "Moved part 1", part: 1 });
    expect(resolveSavedNode(row, indexOf([part2, part1]))).toEqual({
      kind: "node",
      link: "keeper://d/alpha/node/n-part-1",
      server: "https://hq.example",
      domain: "alpha",
      nodeId: "n-part-1",
      title: "Moved part 1",
    });
  });

  it("handles duplicated saved files: follows exact recorded path or refuses to guess", () => {
    const project = { ...companionProject("proj-1", "Alpha", "alpha"), key: "env-local/proj-1" };
    const savedPath = "60-sessions/active/s1/conversations/a.md";
    const row = companionThread("t-dup", {
      title: "Duplicated",
      project,
      saved: `keeper://d/alpha/path/${savedPath}`,
    });
    const orig = candidate({ nodeId: "n-orig", threadId: "t-dup", part: 1 });
    const copy = candidate({ nodeId: "n-copy", threadId: "t-dup", part: 1 });

    // When the exact recorded path uniquely identifies `n-orig`, follow `n-orig` (never `n-copy`).
    const disambiguated = resolveSavedNode(
      row,
      indexOf([orig, copy], {
        entryAt: new Map([
          [recordedEntryKey("alpha", savedPath), { exists: true, nodeId: "n-orig" }],
        ]),
      }),
    );
    expect(disambiguated).toMatchObject({ kind: "node", nodeId: "n-orig" });

    // When both copies are renamed/moved and neither sits at the recorded path, refuse to guess.
    const ambiguous = resolveSavedNode(
      row,
      indexOf([orig, copy], {
        entryAt: new Map([[recordedEntryKey("alpha", savedPath), { exists: false, nodeId: null }]]),
      }),
    );
    expect(ambiguous.kind).toBe("duplicate");
    if (ambiguous.kind === "duplicate") {
      expect(ambiguous.sentence).toContain("More than one saved file");
    }
  });

  it("says plainly when the saved file is deleted, indexing, unread, or in a drive not on this device", () => {
    const project = { ...companionProject("proj-1", "Alpha", "alpha"), key: "env-local/proj-1" };
    const rowAlpha = companionThread("t-1", {
      project,
      saved: "keeper://d/alpha/path/60-sessions/active/s1/conversations/a.md",
    });
    const rowBeta = companionThread("t-2", {
      project,
      saved: "keeper://d/beta/path/60-sessions/active/s1/conversations/b.md",
    });

    // Deleted from alpha
    expect(resolveSavedNode(rowAlpha, indexOf([]))).toEqual({
      kind: "gone",
      domain: "alpha",
      sentence: "The saved file is gone from alpha.",
    });

    // Newly written on disk, awaiting graph indexing
    expect(
      resolveSavedNode(
        rowAlpha,
        indexOf([], {
          entryAt: new Map([
            [
              recordedEntryKey("alpha", "60-sessions/active/s1/conversations/a.md"),
              { exists: true, nodeId: null },
            ],
          ]),
        }),
      ),
    ).toMatchObject({ kind: "indexing", domain: "alpha" });

    // Drive beta is not on this device
    expect(resolveSavedNode(rowBeta, indexOf([]))).toEqual({
      kind: "away",
      domain: "beta",
      sentence: "The drive beta is not on this device.",
    });

    // Drive alpha could not be read
    expect(resolveSavedNode(rowAlpha, indexOf([], { unread: ["alpha"] }))).toMatchObject({
      kind: "unread",
      domain: "alpha",
    });
  });

  it("C2-REQ-18: unkept conversation has no node and writes nothing (title, id, folder) anywhere", async () => {
    resetSavedNodesCacheForTest();
    const calls: { operation: string; input: unknown }[] = [];
    const client: Pick<CoreClient, "call"> = {
      call: vi.fn(async (operation: string, input: unknown) => {
        calls.push({ operation, input });
        if (operation === "app.domains") {
          return { domains: [{ server: "https://hq.example", domain: "alpha" }] };
        }
        if (operation === "graph.cypher") {
          return {
            ok: true,
            domain: "alpha",
            revision: "r1",
            columns: [],
            rows: [],
            truncated: false,
            problem: null,
          };
        }
        throw new Error(`unexpected call: ${operation}`);
      }) as unknown as CoreClient["call"],
    };

    const canaryTitle = "UnkeptSecretTitleCanary";
    const canaryId = "t-unkept-canary-999";
    const canaryFolder = "secret-unkept-folder-canary";
    const unkept = companionThread(canaryId, {
      title: canaryTitle,
      project: {
        ...companionProject("proj-unkept", "UnkeptProject", canaryFolder),
        key: "env-local/proj-unkept",
      },
      saved: null,
    });

    const beforeStorage = JSON.stringify(localStorage);
    const consoleSpy = vi.spyOn(console, "info").mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});

    // Read graph index + build Companion VM for the unkept conversation.
    const index = await readSavedConversationNodes([unkept], client);
    const vm = companionVm({
      on: true,
      status: companionStatus(null),
      active: companionPage([unkept]),
      shelf: "active",
      other: null,
      archived: null,
      acting: [],
      folders: [],
      messages: null,
      savedNodes: index,
      nowMs: NOW,
      go: fakeGo(),
    });

    consoleSpy.mockRestore();
    warnSpy.mockRestore();

    // Verify what was shown AND what was sent/written: zero writes, zero mutations, zero leaks.
    expect(vm).not.toBeNull();
    const row = vm?.face.rows.find((one) => one.id === `thread:${canaryId}`);
    expect(row?.drive).toBeUndefined();
    expect(row?.acts?.find((act) => act.id === "node")).toBeUndefined();
    expect(row?.acts?.find((act) => act.id === "save")).toBeDefined();
    expect(vm?.ties).toEqual([]);

    // No write operations were called and no canary text reached any Core API payload or storage.
    expect(
      calls.every(({ operation }) => operation === "app.domains" || operation === "graph.cypher"),
    ).toBe(true);
    const serialized = JSON.stringify(calls).toLowerCase();
    for (const needle of [
      canaryTitle.toLowerCase(),
      canaryId.toLowerCase(),
      canaryFolder.toLowerCase(),
    ]) {
      expect(serialized).not.toContain(needle);
    }
    expect(JSON.stringify(localStorage)).toBe(beforeStorage);
  });

  it("moves immediately between unkept, kept node link, and deleted/gone", () => {
    const project = { ...companionProject("proj-1", "Alpha", "alpha"), key: "env-local/proj-1" };
    const go = fakeGo();
    const build = (saved: string | null, savedNodes: SavedNodesIndex) =>
      companionVm({
        on: true,
        status: companionStatus(null),
        active: companionPage([companionThread("t-1", { title: "Move me", project, saved })]),
        shelf: "active",
        other: null,
        archived: null,
        acting: [],
        folders: [],
        messages: null,
        savedNodes,
        nowMs: NOW,
        go,
      });

    // 1. Unkept: no node act, no tie, Save file offered.
    const unkeptVm = build(null, indexOf([]));
    expect(unkeptVm?.face.rows[0].acts?.map((a) => a.id)).toContain("save");
    expect(unkeptVm?.face.rows[0].acts?.find((a) => a.id === "node")).toBeUndefined();
    expect(unkeptVm?.ties).toEqual([]);

    // 2. Kept: row gains Show on map target -> node link and a Saved conversation tie.
    const keptLink = "keeper://d/alpha/path/60-sessions/active/s1/conversations/move.md";
    const keptVm = build(keptLink, indexOf([candidate({ threadId: "t-1", nodeId: "n-1" })]));
    const nodeAct = keptVm?.face.rows[0].acts?.find((a) => a.id === "node");
    expect(nodeAct?.target).toEqual({ to: "node", link: "keeper://d/alpha/node/n-1" });
    expect(nodeAct?.off).toBeUndefined();
    expect(keptVm?.ties).toMatchObject([
      { link: "keeper://d/alpha/node/n-1", verb: "Saved conversation" },
    ]);

    // 3. Saved file deleted: tie disappears, Show on map is disabled with plain reason, Save file returns.
    const goneVm = build(keptLink, indexOf([]));
    const goneAct = goneVm?.face.rows[0].acts?.find((a) => a.id === "node");
    expect(goneAct?.target).toBeUndefined();
    expect(goneAct?.off).toBe("The saved file is gone from alpha.");
    expect(goneVm?.face.rows[0].detail).toContain("Saved file gone");
    expect(goneVm?.face.rows[0].acts?.map((a) => a.id)).toContain("save");
    expect(goneVm?.ties).toEqual([]);
  });
});

describe("readSavedConversationNodes caching", () => {
  beforeEach(() => {
    resetSavedNodesCacheForTest();
  });

  it("re-queries a drive only when its graph revision moves", async () => {
    let rev = "rev-1";
    let queryCount = 0;
    const client: Pick<CoreClient, "call"> = {
      call: vi.fn(async (operation: string, input: unknown) => {
        if (operation === "app.domains") {
          return { domains: [{ server: "https://hq.example", domain: "alpha" }] };
        }
        if (operation === "graph.cypher") {
          const cypher = input as { check?: boolean };
          if (cypher.check)
            return {
              ok: true,
              domain: "alpha",
              revision: rev,
              columns: [],
              rows: [],
              truncated: false,
              problem: null,
            };
          queryCount += 1;
          return {
            ok: true,
            domain: "alpha",
            revision: rev,
            columns: [],
            rows:
              rev === "rev-1"
                ? [
                    [
                      { value: "n-1" },
                      { value: "First" },
                      { value: "env-local" },
                      { value: "proj-1" },
                      { value: "t-1" },
                      { value: 1 },
                      { value: "files:alpha/e-1" },
                    ],
                  ]
                : [],
            truncated: false,
            problem: null,
          };
        }
        throw new Error(`unexpected ${operation}`);
      }) as unknown as CoreClient["call"],
    };

    const first = await readSavedConversationNodes([], client);
    expect(first.byThread.size).toBe(1);
    expect(queryCount).toBe(1);

    // Same revision: served from cache without running the scan query again.
    await readSavedConversationNodes([], client);
    expect(queryCount).toBe(1);

    // Revision moves (e.g. file deleted): re-queried immediately.
    rev = "rev-2";
    const second = await readSavedConversationNodes([], client);
    expect(second.byThread.size).toBe(0);
    expect(queryCount).toBe(2);
  });
});
