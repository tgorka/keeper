/**
 * The one way to a file or a folder named by its place in a drive (all-in-river Epic 3, Story 3.1:
 * E03-REQ-01, E03-REQ-02): over its stone on the river, else in Files as before.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({ list: vi.fn(), nodeOfEntry: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyList: ipc.list,
  graphNodeOfEntry: ipc.nodeOfEntry,
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

import { bareLeaf } from "@/lib/bare-leaf";
import { openEntry } from "@/lib/open-entry";
import {
  type LocatedRiverNode,
  requestedNodeStore,
  requestRiverNode,
  resetRequestedPlaceForTest,
  useRequestedNode,
} from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { filesTargetStore } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/home";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { platformStore } from "@/lib/stores/platform";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";

const AT = { domain: "alpha", drive: "notes", folder: "docs", entryId: "e-1" };
const LINK = "keeper://d/alpha/node/n-1";
const BARE = { domain: "alpha", entryId: "e-1", path: "docs/guide.md" };
const LOCATED: LocatedRiverNode = {
  server: "https://hq.example",
  domain: "alpha",
  node: "n-1",
  title: "Guide",
};
const listing = (node: { id: string; lifecycle: string } | null, collection?: string) => ({
  path: "docs",
  collection,
  entries: [
    { id: "e-0", path: "docs/other.md", node: { id: "n-0", lifecycle: "active" } },
    { id: "e-1", path: "docs/guide.md", node },
  ],
});
/** The river's own side of it. */
const river = (goNode: Parameters<typeof useRequestedNode>[0]) =>
  renderHook(() => useRequestedNode(goNode, false));
const view = () => primaryViewStore.getState().view;
const target = () => filesTargetStore.getState().target;

beforeEach(() => {
  resetRequestedPlaceForTest();
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  homeStore.getState().applyHome(homeVm());
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: "sync" });
  filesTargetStore.setState({ target: null });
  ipc.list.mockReset().mockResolvedValue(listing({ id: "n-1", lifecycle: "active" }));
  // As it answers on every system but macOS.
  ipc.nodeOfEntry.mockReset().mockRejectedValue({ code: "unsupported", message: "not here" });
});

afterEach(() => {
  resetLeafDraftsForTest();
  resetRequestedPlaceForTest();
  riverFailureStore.getState().setFailed(false);
});

describe("openEntry", () => {
  it("opens a file over its stone by the node its folder lists, never by the command of macOS", async () => {
    const goNode = vi.fn(async () => LOCATED);
    const { unmount } = river(goNode);
    await act(async () => openEntry(AT));
    expect(view()).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenCalledExactlyOnceWith(LINK, expect.any(Function), true);
    expect(ipc.list).toHaveBeenCalledExactlyOnceWith("alpha", "notes", "docs");
    expect(ipc.nodeOfEntry).not.toHaveBeenCalled();
    expect(target()).toBeNull();
    unmount();
  });

  it.each([
    ["the entry has no node", listing(null), ""],
    ["its node is archived", listing({ id: "n-1", lifecycle: "archived" }), ""],
    ["it has none and its folder has", listing(null, "n-docs"), "keeper://d/alpha/node/n-docs"],
  ])("opens it as the entry it is where %s", async (_, listed, folder) => {
    ipc.list.mockResolvedValue(listed);
    const goNode = vi.fn(async () => LOCATED);
    const { unmount } = river(goNode);
    await act(async () => openEntry(AT));
    expect(view()).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenCalledExactlyOnceWith(folder, expect.any(Function), true, BARE);
    expect(target()).toBeNull();
    unmount();
  });

  it("asks for one that is open as an entry by that, though the map has its node by now", async () => {
    const drive = { server: "https://hq.example", domain: "alpha" };
    leafDraftsStore.getState().setOpenLeaf(bareLeaf(BARE, drive));
    const goNode = vi.fn(async () => LOCATED);
    const { unmount } = river(goNode);
    await act(async () => openEntry(AT));
    expect(goNode).toHaveBeenCalledExactlyOnceWith("", expect.any(Function), true, BARE);
    unmount();
  });

  it.each([
    [
      "it is a folder without a node",
      () =>
        ipc.list.mockResolvedValue({
          path: "docs",
          entries: [{ id: "e-1", path: "docs/plans", kind: "folder", node: null }],
        }),
    ],
    [
      "its folder does not list it",
      () => ipc.list.mockResolvedValue({ path: "docs", entries: [] }),
    ],
    ["its folder cannot be listed", () => ipc.list.mockRejectedValue(new Error("offline"))],
    ["the river failed", () => riverFailureStore.getState().setFailed(true)],
    [
      "this home hides the river",
      () => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })),
    ],
  ])("shows it in Files where %s", async (_, arrange) => {
    arrange();
    await openEntry(AT);
    expect(view()).toBe("files");
    expect(target()).toMatchObject(AT);
    expect(requestedNodeStore.getState().link).toBeNull();
  });

  it("stays in Files for whoever is there", async () => {
    primaryViewStore.setState({ view: "files" });
    await openEntry(AT);
    expect(ipc.list).not.toHaveBeenCalled();
    expect(view()).toBe("files");
    expect(target()).toMatchObject(AT);
  });

  it("opens as an entry when the map does not know the node, goes to Files when it has not the drive, and not once another was asked for", async () => {
    let miss = () => {};
    const goNode = vi.fn<Parameters<typeof useRequestedNode>[0]>((_, onMissing) => {
      miss = onMissing ?? miss;
      return new Promise(() => {});
    });
    const { unmount } = river(goNode);
    await act(async () => openEntry(AT));
    act(() => miss());
    expect(view()).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenLastCalledWith("", expect.any(Function), true, BARE);
    act(() => miss());
    expect(view()).toBe("files");
    expect(target()).toMatchObject(AT);

    primaryViewStore.setState({ view: "sync" });
    filesTargetStore.setState({ target: null });
    await act(async () => openEntry(AT));
    const stale = miss;
    act(() => requestRiverNode("keeper://d/alpha/node/n-9"));
    act(() => stale());
    expect(view()).toBe(RIVER_VIEW);
    expect(target()).toBeNull();
    unmount();
  });

  it("opens the later of two, and nothing for a person who went elsewhere", async () => {
    let answer = (_: unknown) => {};
    ipc.list.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const goNode = vi.fn(async () => LOCATED);
    const { unmount } = river(goNode);
    const slow = openEntry({ ...AT, entryId: "e-0" });
    await act(async () => openEntry(AT));
    answer(listing(null));
    await act(async () => slow);
    expect(goNode).toHaveBeenCalledExactlyOnceWith(LINK, expect.any(Function), true);

    primaryViewStore.setState({ view: "sync" });
    const left = openEntry(AT);
    primaryViewStore.setState({ view: "settings" });
    await act(async () => left);
    expect(view()).toBe("settings");
    expect(goNode).toHaveBeenCalledOnce();
    unmount();
  });

  it("moves nobody who took another step on the map while the folder was read", async () => {
    let turn = 1;
    const { unmount } = renderHook(() =>
      useRequestedNode(async () => LOCATED, false, undefined, {
        current: { ticket: () => turn },
      }),
    );
    primaryViewStore.setState({ view: RIVER_VIEW });
    const left = openEntry(AT);
    turn = 2;
    await act(async () => left);
    expect(requestedNodeStore.getState().link).toBeNull();
    expect(view()).toBe(RIVER_VIEW);
    expect(target()).toBeNull();
    unmount();
  });

  it("leaves nothing waiting when the person stays in a room", async () => {
    const release = holdViewDoor(() => {});
    try {
      await openEntry(AT);
      expect(view()).toBe("sync");
      expect(requestedNodeStore.getState().link).toBeNull();
      expect(target()).toBeNull();
    } finally {
      release();
    }
  });
});
