import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import {
  agentShowByBadge,
  agentShowByLabel,
  agentShowStore,
  agentShowSummary,
  isUserTyping,
  resetAgentShowForTest,
  type WindowShowEvent,
} from "@/lib/links/agent-show";
import { asking } from "@/lib/open-entry";
import {
  requestedNodeStore,
  requestRiverNode,
  resetRequestedPlaceForTest,
  useRequestedNode,
} from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { filesTargetStore } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/home";
import {
  COMPANION_VIEW,
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { registerRiverShowHost } from "./agent-show-river";
import { findInDrives } from "./open-link";

vi.mock("./open-link", async (original) => ({
  ...(await original<typeof import("./open-link")>()),
  findInDrives: vi.fn(),
}));

vi.mock("@/lib/files-list-all", () => ({ filesReadonlyListAll: vi.fn() }));

/** As Rust sends it for a file it knows: drive, folder and entry, never the node. */
const knownPath = (seq: number): WindowShowEvent => ({
  seq,
  server: "https://hq.example",
  domain: "alpha",
  by: "mcp",
  bringForward: true,
  kind: "path",
  path: "docs/plan.md",
  drive: "notes",
  folder: "docs",
  entryId: "e-1",
});
/** Its folder answers when told to. */
function slowFolder() {
  let answer = () => {};
  const entry = { id: "e-1", path: "docs/plan.md", node: { id: "n-1", lifecycle: "active" } };
  vi.mocked(filesReadonlyListAll).mockImplementation(
    () =>
      new Promise((resolve) => {
        answer = () => resolve({ path: "docs", entries: [entry] } as never);
      }),
  );
  return () => act(async () => answer());
}

function nodeEvent(
  overrides: Partial<Extract<WindowShowEvent, { kind: "node" }>> = {},
): WindowShowEvent {
  return {
    seq: 1,
    server: "https://hq.example",
    domain: "alpha",
    by: "mcp",
    bringForward: true,
    kind: "node",
    node: "n-1",
    ...overrides,
  };
}

describe("agentShowStore (CV/AD-7, C3-REQ-08)", () => {
  beforeEach(() => {
    resetAgentShowForTest();
    vi.mocked(filesReadonlyListAll).mockReset().mockRejectedValue(new Error("offline"));
    primaryViewStore.setState({ view: "inbox" });
    filesTargetStore.setState({ target: null });
    document.body.innerHTML = "";
  });

  afterEach(() => {
    resetAgentShowForTest();
    document.body.innerHTML = "";
  });

  it("labels who showed this strictly from keeper's WindowShowBy", () => {
    expect(agentShowByBadge("mcp")).toBe("Agent (MCP)");
    expect(agentShowByBadge("cli")).toBe("Program (CLI)");
    expect(agentShowByLabel("mcp")).toBe("an agent (MCP)");
    expect(agentShowByLabel("cli")).toBe("a local program (CLI)");
    expect(agentShowSummary(nodeEvent())).toBe("an item in alpha");
  });

  it("waits while the person may be writing in the companion's client, which has no focus here", () => {
    const vm = { state: "ready", place: "inside", threadId: "t-1", environmentId: "e" } as const;
    resetCompanionInsideForTest({ main: true, vm });
    primaryViewStore.setState({ view: COMPANION_VIEW });
    agentShowStore.getState().receive(nodeEvent());
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
    expect(agentShowStore.getState()).toMatchObject({ waiting: nodeEvent(), active: null });
    // In a window of its own nothing of keeper's takes the keyboard from it.
    resetCompanionInsideForTest({ main: true, vm: { ...vm, place: "window" } });
    agentShowStore.getState().receive(nodeEvent({ seq: 2 }));
    expect(primaryViewStore.getState().view).toBe("journey");
    resetCompanionInsideForTest();
  });

  it("keeps original place across several calls in a row and returns in one press", async () => {
    const snapshots: unknown[] = [];
    const restored: unknown[] = [];
    let currentRiver = { focus: "person-stone", selection: "row-42" };

    const unreg = registerRiverShowHost({
      snapshot: () => {
        snapshots.push(currentRiver);
        return currentRiver;
      },
      leave: (_, go) => go(),
      restore: (snap) => {
        restored.push(snap);
      },
    });

    primaryViewStore.setState({ view: "journey" as PrimaryView });
    agentShowStore.getState().receive(nodeEvent({ seq: 1, node: "n-1" }));
    expect(agentShowStore.getState().active).toMatchObject({ seq: 1, node: "n-1" });
    expect(snapshots).toHaveLength(1);

    // Second and third calls in a row: latest wins, original returnTo is preserved.
    currentRiver = { focus: "n-1", selection: "" };
    agentShowStore.getState().receive({
      seq: 2,
      server: "https://hq.example",
      domain: "alpha",
      by: "mcp",
      bringForward: true,
      kind: "search",
      query: "/help :: query",
    });
    agentShowStore.getState().receive({
      seq: 3,
      server: "https://hq.example",
      domain: "alpha",
      by: "cli",
      bringForward: true,
      kind: "path",
      path: "docs/plan.md",
      drive: "notes",
      folder: "docs",
      entryId: "e-1",
    });

    await vi.waitFor(() =>
      expect(agentShowStore.getState().active).toMatchObject({ seq: 3, kind: "path" }),
    );
    expect(primaryViewStore.getState().view).toBe("files");
    expect(filesTargetStore.getState().target).toMatchObject({
      domain: "alpha",
      drive: "notes",
      folder: "docs",
      entryId: "e-1",
      open: true,
    });
    // Original snapshot was taken only once, before the first agent show.
    expect(snapshots).toHaveLength(1);

    // One press on Back returns to the person's original view and river state.
    agentShowStore.getState().goBack();
    expect(primaryViewStore.getState().view).toBe("journey");
    expect(agentShowStore.getState().active).toBeNull();
    expect(restored).toEqual([{ focus: "person-stone", selection: "row-42" }]);
    unreg();
  });

  it("opens a file known only by its path, and gives back the one that was asked for before", async () => {
    const before = { domain: "alpha", drive: "notes", folder: "", entryId: "e-0", open: true };
    primaryViewStore.setState({ view: "files" });
    filesTargetStore.getState().show(before);
    const place = { domain: "alpha", drive: "notes", folder: "docs", entryId: "e-1" };
    vi.mocked(findInDrives).mockResolvedValueOnce({ ...place, node: null });
    agentShowStore.getState().receive({
      seq: 1,
      server: "https://hq.example",
      domain: "alpha",
      by: "mcp",
      bringForward: true,
      kind: "path",
      path: "docs/plan.md",
    });
    await vi.waitFor(() =>
      expect(filesTargetStore.getState().target).toMatchObject({ ...place, open: true }),
    );
    agentShowStore.getState().goBack();
    expect(filesTargetStore.getState().target).toMatchObject(before);
  });

  it("opens a file with a node over its stone, and Back gives the room and the river of before (E03-REQ-01)", async () => {
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
    homeStore.getState().applyHome(homeVm());
    const restored: unknown[] = [];
    const unreg = registerRiverShowHost({
      snapshot: () => "where they were",
      leave: (_, go) => go(),
      restore: (snap) => {
        restored.push(snap);
      },
    });
    const goNode = vi.fn(async () => ({
      server: "s",
      domain: "alpha",
      node: "n-1",
      title: "Plan",
    }));
    const { unmount } = renderHook(() => useRequestedNode(goNode, false));
    primaryViewStore.setState({ view: "notes" });
    try {
      const place = { domain: "alpha", drive: "notes", folder: "docs", entryId: "e-1" };
      vi.mocked(findInDrives).mockResolvedValueOnce({ ...place, node: "n-1" });
      await act(async () =>
        agentShowStore.getState().receive({
          seq: 1,
          server: "https://hq.example",
          domain: "alpha",
          by: "mcp",
          bringForward: true,
          kind: "path",
          path: "docs/plan.md",
        }),
      );
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(goNode).toHaveBeenCalledExactlyOnceWith(
        "keeper://d/alpha/node/n-1",
        expect.any(Function),
        expect.any(Function),
      );
      expect(agentShowStore.getState().active).toMatchObject({ seq: 1, kind: "path" });
      expect(filesTargetStore.getState().target).toBeNull();

      agentShowStore.getState().goBack();
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(restored).toEqual(["where they were"]);
    } finally {
      unmount();
      unreg();
      resetRequestedPlaceForTest();
      capabilitiesStore.setState({ hydrated: false });
    }
  });

  describe("a file whose folder is still being read", () => {
    beforeEach(() => {
      capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
      homeStore.getState().applyHome(homeVm());
      resetRequestedPlaceForTest();
      primaryViewStore.setState({ view: "notes" });
    });
    afterEach(() => {
      resetRequestedPlaceForTest();
      capabilitiesStore.setState({ hydrated: false });
    });

    it("opens by the node its folder lists", async () => {
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      expect(primaryViewStore.getState().view).toBe("notes");
      await answer();
      expect(filesReadonlyListAll).toHaveBeenLastCalledWith("alpha", "notes", "docs");
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(requestedNodeStore.getState().link).toBe("keeper://d/alpha/node/n-1");
    });

    it.each<[string, () => void]>([
      [
        "began to write",
        () => document.body.appendChild(document.createElement("textarea")).focus(),
      ],
      ["went elsewhere", () => primaryViewStore.setState({ view: "settings" })],
      ["asked for something themselves", () => void asking()],
    ])("waits for a person who %s meanwhile", async (_, meanwhile) => {
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      meanwhile();
      const { view } = primaryViewStore.getState();
      await answer();
      expect(primaryViewStore.getState().view).toBe(view);
      expect(agentShowStore.getState()).toMatchObject({ active: null, waiting: { seq: 1 } });
      expect(requestedNodeStore.getState().link).toBeNull();
    });

    it("asks the file before the view changes, and keeps the way back when it may not go", () => {
      let may = false;
      const seen: string[] = [];
      const unreg = registerRiverShowHost({
        snapshot: () => "where they were",
        leave: (_, go) => {
          seen.push(primaryViewStore.getState().view);
          if (may) go();
        },
        restore: () => {},
      });
      try {
        agentShowStore.getState().receive(nodeEvent({ seq: 1 }));
        expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
        agentShowStore.getState().goBack();
        expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
        expect(agentShowStore.getState()).toMatchObject({
          active: { seq: 1 },
          returnTo: { view: "notes", river: "where they were" },
        });
        may = true;
        agentShowStore.getState().goBack();
        expect(seen).toEqual([RIVER_VIEW, RIVER_VIEW]);
        expect(primaryViewStore.getState().view).toBe("notes");
        expect(agentShowStore.getState()).toMatchObject({ active: null, returnTo: null });
      } finally {
        unreg();
      }
    });

    it("gives way to a newer show, on the map too, and never takes the place of one that waits", async () => {
      const walk = { ticket: () => turn, press: () => ++turn };
      let turn = 1;
      const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>(() => new Promise(() => {}));
      const { unmount } = renderHook(() =>
        useRequestedNode(goNode, false, undefined, { current: walk }),
      );
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      await answer();
      const may = goNode.mock.calls[0][2];
      expect(may).toBeTypeOf("function");
      expect((may as () => boolean)()).toBe(true);

      // The first is on its way over the map: the second stops it, and is shown itself.
      const next = slowFolder();
      agentShowStore.getState().receive(knownPath(2));
      expect(turn).toBe(2);
      expect((may as () => boolean)()).toBe(false);

      // While its folder is read a third comes that may only wait, and the person begins to write.
      agentShowStore.getState().receive({ ...knownPath(3), bringForward: false });
      document.body.appendChild(document.createElement("textarea")).focus();
      await next();
      expect(agentShowStore.getState()).toMatchObject({ active: null, waiting: { seq: 3 } });
      expect(goNode).toHaveBeenCalledOnce();
      unmount();
    });

    it("drops nothing the person asked for since, however its own show ended", async () => {
      const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>(() => new Promise(() => {}));
      const walk = { ticket: () => turn, press: () => ++turn };
      let turn = 1;
      const { unmount } = renderHook(() =>
        useRequestedNode(goNode, false, undefined, { current: walk }),
      );
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      await answer();
      expect(goNode).toHaveBeenCalledOnce();

      // A link of theirs takes its place on the map. The next show leaves that alone.
      const onArrive = vi.fn();
      act(() => requestRiverNode("keeper://d/alpha/node/theirs", { onArrive }));
      const { seq } = requestedNodeStore.getState();
      slowFolder();
      agentShowStore.getState().receive(knownPath(2));
      expect(requestedNodeStore.getState().seq).toBe(seq);
      expect(turn).toBe(1);
      unmount();
    });

    it("leads back to where they were when it was let go on after it had stopped", async () => {
      const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>(() => new Promise(() => {}));
      const { unmount } = renderHook(() => useRequestedNode(goNode, false));
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      await answer();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      const field = document.body.appendChild(document.createElement("textarea"));
      field.focus();
      expect((goNode.mock.calls[0][2] as () => boolean)()).toBe(false);
      expect(agentShowStore.getState()).toMatchObject({
        waiting: { seq: 1 },
        returnTo: { view: "notes" },
      });

      // Done with it, they are where they are; let go on, it leads back to Notes.
      field.blur();
      const again = slowFolder();
      agentShowStore.getState().apply(knownPath(1));
      await again();
      expect(agentShowStore.getState().returnTo).toMatchObject({ view: "notes" });
      agentShowStore.getState().dismissWaiting();
      expect(agentShowStore.getState()).toMatchObject({ waiting: null, returnTo: null });
      expect((goNode.mock.lastCall?.[2] as () => boolean)()).toBe(false);
      unmount();
    });

    it("goes on when the show before it is put away", async () => {
      const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>(() => new Promise(() => {}));
      const { unmount } = renderHook(() => useRequestedNode(goNode, false));
      agentShowStore.getState().receive(nodeEvent({ seq: 1 }));
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(2));
      await answer();
      agentShowStore.getState().dismissActive();
      expect(agentShowStore.getState().active).toBeNull();
      expect((goNode.mock.calls[0][2] as () => boolean)()).toBe(true);
      unmount();
    });

    it("lets a person write who begins to on the way over the map", async () => {
      const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>(() => new Promise(() => {}));
      const { unmount } = renderHook(() => useRequestedNode(goNode, false));
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      await answer();
      const may = goNode.mock.calls[0][2] as () => boolean;
      document.body.appendChild(document.createElement("textarea")).focus();
      expect(may()).toBe(false);
      expect(agentShowStore.getState()).toMatchObject({ active: null, waiting: { seq: 1 } });
      unmount();
    });

    it("does not come after Back", async () => {
      const answer = slowFolder();
      agentShowStore.getState().receive(knownPath(1));
      await answer();
      expect(requestedNodeStore.getState().link).not.toBeNull();
      agentShowStore.getState().goBack();
      expect(requestedNodeStore.getState().link).toBeNull();
    });
  });

  it("never interrupts someone typing: waits quietly with a sign and keeps focus", () => {
    const input = document.createElement("input");
    input.value = "unsaved reply";
    document.body.appendChild(input);
    input.focus();
    expect(isUserTyping()).toBe(true);

    agentShowStore.getState().receive(nodeEvent({ seq: 1, bringForward: true }));

    expect(agentShowStore.getState().active).toBeNull();
    expect(agentShowStore.getState().waiting).toMatchObject({ seq: 1, node: "n-1" });
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe("unsaved reply");
  });

  it("waits quietly when bringForward is false (foreground rate reached)", () => {
    const onShow = vi.fn();
    const unsub = agentShowStore.subscribe((s) => {
      if (s.active !== null) onShow(s.active);
    });

    agentShowStore.getState().receive(nodeEvent({ seq: 1, bringForward: false }));
    expect(agentShowStore.getState().active).toBeNull();
    expect(agentShowStore.getState().waiting).toMatchObject({ seq: 1, bringForward: false });
    expect(onShow).not.toHaveBeenCalled();

    // Person chooses Show on the waiting sign: now it applies.
    const waiting = agentShowStore.getState().waiting;
    expect(waiting).not.toBeNull();
    if (waiting !== null) {
      agentShowStore.getState().apply(waiting);
    }
    expect(agentShowStore.getState().waiting).toBeNull();
    expect(agentShowStore.getState().active).toMatchObject({ seq: 1 });
    expect(primaryViewStore.getState().view).toBe("journey");
    unsub();
  });

  it("ignores stale or duplicate sequence numbers", () => {
    agentShowStore.getState().receive(nodeEvent({ seq: 5, node: "n-5" }));
    agentShowStore.getState().receive(nodeEvent({ seq: 4, node: "n-4" }));
    agentShowStore.getState().receive(nodeEvent({ seq: 5, node: "n-dup" }));
    expect(agentShowStore.getState().active).toMatchObject({ seq: 5, node: "n-5" });
  });

  it("closes an open room through holdViewDoor on window.show (node/search/cypher/path) and restores that exact room and River on Back (E01-REQ-09)", async () => {
    const riverSnap = { focus: "folder-alpha", selection: "doc-7" };
    const restored: unknown[] = [];
    const doorCalls: PrimaryView[] = [];
    const unregRiver = registerRiverShowHost({
      snapshot: () => riverSnap,
      leave: (_, go) => go(),
      restore: (snap) => {
        restored.push(snap);
      },
    });
    const releaseDoor = holdViewDoor((go, view) => {
      doorCalls.push(view);
      go();
    });
    try {
      // Person starts in the Notes room over the mounted River.
      primaryViewStore.setState({ view: "notes" });

      // Agent shows a node, then a cypher query, then a path — all while returning to Notes on Back.
      agentShowStore.getState().receive(nodeEvent({ seq: 1, node: "n-1" }));
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(doorCalls).toEqual([RIVER_VIEW]);

      agentShowStore.getState().receive({
        seq: 2,
        server: "https://hq.example",
        domain: "alpha",
        by: "mcp",
        bringForward: true,
        kind: "cypher",
        query: "MATCH (n) RETURN n",
      });
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);

      agentShowStore.getState().receive({
        seq: 3,
        server: "https://hq.example",
        domain: "alpha",
        by: "cli",
        bringForward: true,
        kind: "path",
        path: "docs/guide.md",
        drive: "notes",
        folder: "docs",
        entryId: "e-9",
      });
      await vi.waitFor(() => expect(primaryViewStore.getState().view).toBe("files"));
      expect(doorCalls).toEqual([RIVER_VIEW, "files"]);

      // One press on Back returns to the exact room that was open (Notes) and restores the River underneath.
      agentShowStore.getState().goBack();
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(doorCalls).toEqual([RIVER_VIEW, "files", "notes"]);
      expect(agentShowStore.getState().active).toBeNull();
      expect(restored).toEqual([riverSnap]);
    } finally {
      releaseDoor();
      unregRiver();
    }
  });

  it("defers active/returnTo/FilesTarget mutations and avoids premature blur until async holdViewDoor approves (R4/M8)", async () => {
    const riverSnap = { focus: "folder-beta", selection: "doc-2" };
    const restored: unknown[] = [];
    const unregRiver = registerRiverShowHost({
      snapshot: () => riverSnap,
      leave: (_, go) => go(),
      restore: (snap) => {
        restored.push(snap);
      },
    });

    let pendingCommit: (() => void) | null = null;
    const releaseDoor = holdViewDoor((go) => {
      pendingCommit = go;
    });
    const button = document.createElement("button");
    let blurs = 0;
    button.addEventListener("blur", () => {
      blurs += 1;
    });
    document.body.append(button);
    button.focus();

    try {
      primaryViewStore.setState({ view: "notes" });

      // 1. Node show while holdViewDoor holds/vetoes: no active, no returnTo, no blur.
      agentShowStore.getState().receive(nodeEvent({ seq: 1, node: "n-1" }));
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(agentShowStore.getState().active).toBeNull();
      expect(agentShowStore.getState().returnTo).toBeNull();
      expect(blurs).toBe(0);
      expect(document.activeElement).toBe(button);

      // 2. Path show while holdViewDoor holds/vetoes: no active, no FilesTarget, no blur.
      pendingCommit = null;
      agentShowStore.getState().receive({
        seq: 2,
        server: "https://hq.example",
        domain: "alpha",
        by: "cli",
        bringForward: true,
        kind: "path",
        path: "docs/veto.md",
        drive: "notes",
        folder: "docs",
        entryId: "e-veto",
      });
      // Its folder was asked for the node first.
      await vi.waitFor(() => expect(pendingCommit).not.toBeNull());
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(agentShowStore.getState().active).toBeNull();
      expect(filesTargetStore.getState().target).toBeNull();
      expect(blurs).toBe(0);

      // Approving the door commits view, active, returnTo, and FilesTarget together.
      (pendingCommit as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("files");
      expect(agentShowStore.getState().active).toMatchObject({ seq: 2, kind: "path" });
      expect(agentShowStore.getState().returnTo?.view).toBe("notes");
      expect(filesTargetStore.getState().target).toMatchObject({ entryId: "e-veto", open: true });

      // 3. Back while the Files room vetoes leaving: banner/returnTo/River stay intact!
      pendingCommit = null;
      agentShowStore.getState().goBack();
      expect(primaryViewStore.getState().view).toBe("files");
      expect(agentShowStore.getState().active).toMatchObject({ seq: 2 });
      expect(agentShowStore.getState().returnTo?.view).toBe("notes");
      expect(restored).toEqual([]);

      // Approving Back commits return to Notes and restores the River snapshot.
      expect(pendingCommit).not.toBeNull();
      (pendingCommit as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(agentShowStore.getState().active).toBeNull();
      expect(agentShowStore.getState().returnTo).toBeNull();
      expect(restored).toEqual([riverSnap]);
    } finally {
      button.remove();
      releaseDoor();
      unregRiver();
    }
  });

  it("ignores stale onCommit callbacks when dismissActive or a superseding apply lands while holdViewDoor is pending (R4)", () => {
    const riverSnap = { focus: "folder-gamma" };
    const restored: unknown[] = [];
    const unregRiver = registerRiverShowHost({
      snapshot: () => riverSnap,
      leave: (_, go) => go(),
      restore: (snap) => {
        restored.push(snap);
      },
    });

    const pending: Array<() => void> = [];
    const releaseDoor = holdViewDoor((go) => {
      pending.push(go);
    });

    try {
      // (a) dismissActive() while apply(node) and apply(direct path) are waiting on holdViewDoor.
      primaryViewStore.setState({ view: "notes" });
      agentShowStore.getState().apply(nodeEvent({ seq: 10, node: "n-10" }));
      agentShowStore.getState().dismissActive();
      // Even if the stale door callback resolves later, it must NOT resurrect active/returnTo.
      pending.shift()?.();
      expect(agentShowStore.getState().active).toBeNull();
      expect(agentShowStore.getState().returnTo).toBeNull();

      primaryViewStore.setState({ view: "notes" });
      agentShowStore.getState().apply({
        seq: 11,
        server: "https://hq.example",
        domain: "alpha",
        by: "cli",
        bringForward: true,
        kind: "path",
        path: "docs/stale.md",
        drive: "notes",
        folder: "docs",
        entryId: "e-stale",
      });
      agentShowStore.getState().dismissActive();
      pending.shift()?.();
      expect(agentShowStore.getState().active).toBeNull();
      expect(filesTargetStore.getState().target).toBeNull();

      // (b) A second apply() supersedes an in-flight apply() before approval.
      primaryViewStore.setState({ view: "notes" });
      agentShowStore.getState().apply(nodeEvent({ seq: 12, node: "n-first" }));
      const firstCommit = pending.shift();
      agentShowStore.getState().apply(nodeEvent({ seq: 13, node: "n-second" }));
      const secondCommit = pending.shift();
      // Even if the superseded callback runs first, token mismatch skips it; second wins cleanly.
      firstCommit?.();
      expect(agentShowStore.getState().active).toBeNull();
      secondCommit?.();
      expect(agentShowStore.getState().active).toMatchObject({ seq: 13, node: "n-second" });
      expect(agentShowStore.getState().returnTo?.view).toBe("notes");

      // (c1) dismissActive() supersedes an in-flight goBack(): stale goBack commit cannot restore riverSnap.
      primaryViewStore.setState({ view: "files" });
      agentShowStore.getState().goBack();
      const staleBackCommit = pending.shift();
      agentShowStore.getState().dismissActive();
      staleBackCommit?.();
      expect(restored).toEqual([]);

      // (c2) A new apply() supersedes an in-flight goBack(): stale goBack commit cannot clobber the new active show.
      primaryViewStore.setState({ view: "notes" });
      agentShowStore.setState({
        active: nodeEvent({ seq: 14, node: "n-14" }),
        returnTo: { view: "files", filesTarget: null, river: riverSnap },
      });
      agentShowStore.getState().goBack();
      const supersededBack = pending.shift();
      agentShowStore.getState().apply(nodeEvent({ seq: 15, node: "n-15" }));
      const newerShow = pending.shift();
      supersededBack?.();
      expect(restored).toEqual([]);
      expect(agentShowStore.getState().active).toMatchObject({ seq: 14 });
      newerShow?.();
      expect(agentShowStore.getState().active).toMatchObject({ seq: 15, node: "n-15" });
      expect(restored).toEqual([]);
    } finally {
      releaseDoor();
      unregRiver();
    }
  });
});
