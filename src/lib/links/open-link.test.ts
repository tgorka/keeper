/**
 * Navigating to an opened link's target (E01-REQ-13): a view the registry presents is shown; any
 * other target changes no view; every target is kept for the view that reads it (J2.4).
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({ roots: vi.fn(), list: vi.fn(), call: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: ipc.roots,
  filesReadonlyList: ipc.list,
}));
vi.mock("@/lib/core", () => ({ coreClient: () => ({ call: ipc.call }) }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

import {
  COMPANION_PLACE_ID,
  requestedNodeStore,
  requestedPlaceStore,
  resetRequestedPlaceForTest,
} from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { filesTargetStore } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/home";
import {
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import { openedLinkStore, openKeeperLink, openLinkTarget } from "./open-link";

describe("openLinkTarget", () => {
  beforeEach(() => {
    resetRequestedPlaceForTest();
    primaryViewStore.setState({ view: "inbox" });
    openedLinkStore.setState({ latest: null, count: 0, held: null });
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, graphView: true });
  });

  it("redirects legacy keeper://view/sessions links to the Companion place on the river (C2-REQ-16)", () => {
    expect(openLinkTarget({ kind: "view", view: "sessions" })).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
  });

  it("shows a view the registry presents and keeps the target", () => {
    const target = {
      kind: "view" as const,
      view: "graph",
      focus: { kind: "node" as const, server: "https://hq.example", domain: "tgdrive", node: "x" },
    };
    expect(openLinkTarget(target)).toBe(true);
    expect(primaryViewStore.getState().view).toBe("graph");
    expect(openedLinkStore.getState()).toMatchObject({ latest: target, count: 1 });
  });

  it("lets the person's field save before another view takes its place, and only then", () => {
    const field = document.createElement("textarea");
    const at: string[] = [];
    field.addEventListener("blur", () => at.push(primaryViewStore.getState().view));
    document.body.append(field);
    field.focus();
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    openLinkTarget({ kind: "view", view: "nowhere" });
    info.mockRestore();
    openLinkTarget({ kind: "node", server: "https://hq.example", domain: "tgdrive", node: "x" });
    expect(at).toEqual([]);
    openLinkTarget({ kind: "view", view: "graph" });
    expect(at).toEqual(["inbox"]);
    // The view it is on already: the person types on.
    field.focus();
    openLinkTarget({ kind: "view", view: "graph" });
    expect(document.activeElement).toBe(field);
    field.remove();
  });

  it("only logs a view the registry does not present", () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    expect(openLinkTarget({ kind: "view", view: "nowhere" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(info).toHaveBeenCalledTimes(1);
    expect(String(info.mock.calls[0]?.[0])).not.toContain("nowhere");
    expect(openedLinkStore.getState().latest).toEqual({ kind: "view", view: "nowhere" });
    info.mockRestore();
  });

  it("routes keeper://view/graph to the River map when Graph is not linked on this build", () => {
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, graphView: false });
    expect(openLinkTarget({ kind: "view", view: "graph" })).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });

  it("only logs keeper://view/graph when neither Graph nor River is present", () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, graphView: false });
    homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] }));
    expect(openLinkTarget({ kind: "view", view: "graph" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(info).toHaveBeenCalledTimes(1);
    homeStore.getState().reset();
    info.mockRestore();
  });

  it("refuses keeper://view/graph without routing to River when Graph is linked (macOS) but hidden in home", () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, graphView: true });
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["graph"] }));
    expect(openLinkTarget({ kind: "view", view: "graph" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(info).toHaveBeenCalledTimes(1);
    homeStore.getState().reset();
    info.mockRestore();
  });

  it("only logs a view this device's home hides", () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["files"] }));
    expect(openLinkTarget({ kind: "view", view: "files" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(info).toHaveBeenCalledTimes(1);
    homeStore.getState().reset();
    info.mockRestore();
  });

  it("keeps a resource target without changing the view", () => {
    const target = {
      kind: "node" as const,
      server: "https://hq.example",
      domain: "tgdrive",
      node: "01JF0000000000000000000008",
    };
    expect(openLinkTarget(target)).toBe(false);
    expect(openLinkTarget(target)).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(openedLinkStore.getState()).toMatchObject({ latest: target, count: 2 });
  });

  it("holds a view that arrives before the registry, and shows it once the registry hydrates", () => {
    const registry = shellRegistryStore.getState().registry;
    shellRegistryStore.setState({ registry: null });
    try {
      expect(openLinkTarget({ kind: "view", view: "graph" })).toBe(false);
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(openedLinkStore.getState().held).toEqual({ kind: "view", view: "graph" });
      shellRegistryStore.setState({ registry });
      expect(primaryViewStore.getState().view).toBe("graph");
      expect(openedLinkStore.getState().held).toBeNull();
    } finally {
      shellRegistryStore.setState({ registry });
    }
  });

  it("holds a view until the capabilities hydrate too", () => {
    capabilitiesStore.setState({ hydrated: false });
    expect(openLinkTarget({ kind: "view", view: "settings" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    expect(primaryViewStore.getState().view).toBe("settings");
  });

  it("holds a view until the first home, which says whether Home is there", () => {
    homeStore.getState().reset();
    expect(openLinkTarget({ kind: "view", view: "home" })).toBe(false);
    expect(openedLinkStore.getState().held).toEqual({ kind: "view", view: "home" });
    homeStore.getState().applyHome(homeVm());
    expect(primaryViewStore.getState().view).toBe("home");
    expect(openedLinkStore.getState().held).toBeNull();
  });

  it("drops a held view when a newer target arrives", () => {
    const registry = shellRegistryStore.getState().registry;
    shellRegistryStore.setState({ registry: null });
    try {
      openLinkTarget({ kind: "view", view: "graph" });
      openLinkTarget({ kind: "node", server: "s", domain: "tgdrive", node: "x" });
      shellRegistryStore.setState({ registry });
      expect(primaryViewStore.getState().view).toBe("inbox");
    } finally {
      shellRegistryStore.setState({ registry });
    }
  });
});

describe("openKeeperLink", () => {
  const LINK = "keeper://d/tgdrive/path/reports/Q4%20report.md";
  const TARGET = { kind: "path", server: "s", domain: "tgdrive", path: "reports/Q4 report.md" };
  const listing = (path: string, entries: { id: string; path: string }[]) => ({ path, entries });

  beforeEach(() => {
    homeStore.getState().applyHome(homeVm());
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    primaryViewStore.setState({ view: "home" });
    filesTargetStore.setState({ target: null });
    openedLinkStore.setState({ latest: null, count: 0, held: null });
    ipc.call.mockReset().mockResolvedValue(TARGET);
    ipc.roots.mockReset().mockResolvedValue([
      { domain: "neuradrive", drive: "Projects" },
      { domain: "tgdrive", drive: "attic" },
      { domain: "tgdrive", drive: "tgdrive" },
    ]);
    ipc.list.mockReset().mockImplementation(async (_domain, drive, folder) => {
      if (drive === "attic") throw { code: "notFound", message: "no such folder" };
      return listing(folder, [{ id: "E1", path: "reports/Q4 report.md" }]);
    });
  });

  it("shows a path's folder in Files with its entry, from its own domain's drives only", async () => {
    expect(await openKeeperLink(LINK)).toBe(true);
    expect(ipc.call).toHaveBeenCalledExactlyOnceWith("link.resolve", { link: LINK });
    expect(ipc.list.mock.calls).toEqual([
      ["tgdrive", "attic", "reports"],
      ["tgdrive", "tgdrive", "reports"],
    ]);
    expect(primaryViewStore.getState().view).toBe("files");
    expect(filesTargetStore.getState().target).toMatchObject({
      domain: "tgdrive",
      drive: "tgdrive",
      folder: "reports",
      entryId: "E1",
      open: true,
    });
  });

  it("opens a path whose entry has a node over its stone, also where Files is hidden (E03-REQ-01)", async () => {
    resetRequestedPlaceForTest();
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["files"] }));
    ipc.list.mockResolvedValue({
      path: "reports",
      entries: [
        { id: "E1", path: "reports/Q4 report.md", node: { id: "n-4", lifecycle: "active" } },
      ],
    });
    expect(await openKeeperLink(LINK)).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedNodeStore.getState().link).toBe("keeper://d/tgdrive/node/n-4");
    expect(filesTargetStore.getState().target).toBeNull();
    resetRequestedPlaceForTest();
  });

  it("lists the drive's top for a path with no folder", async () => {
    ipc.call.mockResolvedValue({ ...TARGET, path: "plan.pdf" });
    ipc.list.mockResolvedValue(listing("", [{ id: "E2", path: "plan.pdf" }]));
    expect(await openKeeperLink("keeper://d/tgdrive/path/plan.pdf")).toBe(true);
    expect(ipc.list).toHaveBeenCalledExactlyOnceWith("tgdrive", "attic", "");
  });

  it.each<[string, () => void]>([
    ["no drive holds the path", () => ipc.list.mockResolvedValue(listing("reports", []))],
    ["the link is refused", () => ipc.call.mockRejectedValue({ code: "INVALID_ARGUMENT" })],
    ["the drives cannot be read", () => ipc.roots.mockRejectedValue(new Error("offline"))],
    ["Files is hidden", () => homeStore.getState().applyHome(homeVm({ hiddenViews: ["files"] }))],
  ])("changes no view when %s", async (_, arrange) => {
    arrange();
    expect(await openKeeperLink(LINK)).toBe(false);
    expect(primaryViewStore.getState().view).toBe("home");
    expect(filesTargetStore.getState().target).toBeNull();
  });

  it("does not pull back a person who went elsewhere meanwhile", async () => {
    ipc.roots.mockImplementation(async () => {
      primaryViewStore.getState().setView("settings");
      return [{ domain: "tgdrive", drive: "tgdrive" }];
    });
    expect(await openKeeperLink(LINK)).toBe(false);
    expect(primaryViewStore.getState().view).toBe("settings");
  });

  it("hands any other target to openLinkTarget", async () => {
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, graphView: true });
    ipc.call.mockResolvedValue({ kind: "view", view: "graph" });
    expect(await openKeeperLink("keeper://view/graph")).toBe(true);
    expect(primaryViewStore.getState().view).toBe("graph");
    expect(ipc.roots).not.toHaveBeenCalled();

    // Without Graph linked (Linux), keeper://view/graph lands on the River map.
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, graphView: false });
    expect(await openKeeperLink("keeper://view/graph")).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });

  it("opens keeper://view/<id> for every room, the River, and Settings through holdViewDoor (E01-REQ-09)", () => {
    homeStore.getState().applyHome(homeVm());
    capabilitiesStore.getState().applySnapshot({
      ...DEFAULT_CAPABILITIES,
      trayIcon: true,
      recording: true,
      notes: true,
      graphView: true,
    });
    const transitions: PrimaryView[] = [];
    const release = holdViewDoor((go, view) => {
      transitions.push(view);
      go();
    });
    try {
      const targets = [
        "home",
        "inbox",
        "archive",
        "agents",
        "approval",
        "bridges",
        "recording",
        "recordings",
        "sync",
        "files",
        "notes",
        "keeperbook",
        "graph",
        RIVER_VIEW,
        "settings",
      ] as const;
      primaryViewStore.setState({ view: "settings" });
      for (const target of targets) {
        expect(openLinkTarget({ kind: "view", view: target }), target).toBe(true);
        expect(primaryViewStore.getState().view).toBe(target);
      }
      expect(transitions).toEqual([...targets]);
    } finally {
      release();
    }
  });

  it("routes keeper://d/... path links through holdViewDoor and keeps drafts while a room is open", async () => {
    const pathLink = "keeper://d/alpha/path/docs/guide.md";
    ipc.call.mockResolvedValueOnce({
      kind: "path",
      server: "https://hq.example",
      domain: "alpha",
      path: "docs/guide.md",
    });
    ipc.roots.mockResolvedValueOnce([{ domain: "alpha", drive: "notes" }]);
    ipc.list.mockResolvedValueOnce(listing("docs", [{ id: "E9", path: "docs/guide.md" }]));

    primaryViewStore.setState({ view: "agents" });
    const doorTargets: PrimaryView[] = [];
    const { leaveKeepingDrafts } = await import("@/lib/kept-drafts");
    const release = holdViewDoor((go, view) => {
      doorTargets.push(view);
      leaveKeepingDrafts(go);
    });
    const field = document.createElement("textarea");
    const blurredAt: string[] = [];
    field.addEventListener("blur", () => blurredAt.push(primaryViewStore.getState().view));
    document.body.append(field);
    field.focus();
    try {
      expect(await openKeeperLink(pathLink)).toBe(true);
      expect(doorTargets).toEqual(["files"]);
      expect(blurredAt).toEqual(["agents"]);
      expect(primaryViewStore.getState().view).toBe("files");
      expect(filesTargetStore.getState().target).toMatchObject({
        domain: "alpha",
        drive: "notes",
        folder: "docs",
        entryId: "E9",
        open: true,
      });
    } finally {
      field.remove();
      release();
    }
  });

  it("neither blurs activeElement nor parks a stale FilesTarget when holdViewDoor vetoes leaving (R4/M8)", async () => {
    const pathLink = "keeper://d/alpha/path/docs/veto.md";
    ipc.call.mockResolvedValueOnce({
      kind: "path",
      server: "https://hq.example",
      domain: "alpha",
      path: "docs/veto.md",
    });
    ipc.roots.mockResolvedValueOnce([{ domain: "alpha", drive: "notes" }]);
    ipc.list.mockResolvedValueOnce(listing("docs", [{ id: "E10", path: "docs/veto.md" }]));

    primaryViewStore.setState({ view: "agents" });
    let pendingCommit: (() => void) | null = null;
    const release = holdViewDoor((go) => {
      pendingCommit = go;
    });
    const field = document.createElement("textarea");
    let blurs = 0;
    field.addEventListener("blur", () => {
      blurs += 1;
    });
    document.body.append(field);
    field.focus();
    try {
      // View link while door vetoes/holds: must NOT blur the active field prematurely.
      expect(openLinkTarget({ kind: "view", view: "sync" })).toBe(true);
      expect(primaryViewStore.getState().view).toBe("agents");
      expect(blurs).toBe(0);
      expect(document.activeElement).toBe(field);

      // Path link while door vetoes/holds: must NOT blur OR park a stale FilesTarget.
      pendingCommit = null;
      expect(await openKeeperLink(pathLink)).toBe(true);
      expect(primaryViewStore.getState().view).toBe("agents");
      expect(filesTargetStore.getState().target).toBeNull();
      expect(blurs).toBe(0);
      expect(document.activeElement).toBe(field);

      // Once the door approves, both view switch and FilesTarget commit together.
      expect(pendingCommit).not.toBeNull();
      (pendingCommit as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("files");
      expect(filesTargetStore.getState().target).toMatchObject({
        domain: "alpha",
        drive: "notes",
        folder: "docs",
        entryId: "E10",
        open: true,
      });
    } finally {
      field.remove();
      release();
    }
  });
});
