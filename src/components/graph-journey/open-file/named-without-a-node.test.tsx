/**
 * A file the map has no node for, named by whoever really names one: a link a person presses, the lead of a conflict and
 * an agent's show, each through its own code to the real map (all-in-river Epic 3, Story 3.1 step 2: E03-REQ-01). And a
 * node's own window, which hears none of them.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { agentShowStore, resetAgentShowForTest } from "@/lib/links/agent-show";
import { openKeeperLink } from "@/lib/links/open-link";
import { leadTo } from "@/lib/places/leads";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { filesTargetStore } from "@/lib/stores/files-target";
import { homeStore } from "@/lib/stores/home";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { LeafViewerProps } from "../leaf-viewer";
import { FEATURE_STONE, OPEN_FILE } from "../pressed";
import RiverView from "../river-view";

const PATH = "wiki/notes/Week plan.md";
const PLAN = { domain: "tgdrive", drive: "main", folder: "wiki/notes", entryId: "e-plan" };
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyRoots: vi.fn(async () => [{ domain: "tgdrive", drive: "main" }]),
  filesReadonlyList: vi.fn(async () => ({
    path: "wiki/notes",
    collection: null,
    entries: [{ id: "e-plan", path: "wiki/notes/Week plan.md", kind: "file", node: null }],
  })),
  settingsPublication: vi.fn(async () => null),
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const Leaf = ({ entry, node }: LeafViewerProps) => (
  <p data-testid="leaf">{`${entry?.id} ${node.title}`}</p>
);
const leaf = () => screen.queryByTestId("leaf");
const shell = () => ({
  ...shellWith(placesPort(placesFixture(0), docFixture(0))),
  LeafViewer: Leaf,
});

beforeAll(() => Promise.all([FEATURE_STONE, OPEN_FILE].map((part) => part.load())));
beforeEach(() => {
  resetRequestedPlaceForTest();
  resetAgentShowForTest();
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  homeStore.getState().applyHome(homeVm());
  filesTargetStore.setState({ target: null });
  primaryViewStore.setState({ view: RIVER_VIEW });
  for (const [side, size] of [
    ["clientWidth", 1260],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, side, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
  rig({
    answer: (operation) =>
      operation === "link.resolve"
        ? { kind: "path", server: "https://hq.example.org", domain: "tgdrive", path: PATH }
        : undefined,
  });
});
afterEach(() => {
  resetRequestedPlaceForTest();
  resetAgentShowForTest();
  resetLeafDraftsForTest();
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

it.each<[string, () => unknown]>([
  ["a link", () => openKeeperLink(`keeper://d/tgdrive/path/${encodeURI(PATH)}`)],
  [
    "a conflict",
    () => {
      const lead = leadTo({ to: "files", ...PLAN });
      if (lead.to === "elsewhere") lead.run();
    },
  ],
  [
    "an agent",
    () =>
      agentShowStore.getState().receive({
        seq: 1,
        server: "https://hq.example.org",
        domain: "tgdrive",
        by: "mcp",
        bringForward: true,
        kind: "path",
        path: PATH,
        drive: PLAN.drive,
        folder: PLAN.folder,
        entryId: PLAN.entryId,
      }),
  ],
])("is opened over the map by %s, and not in Files", async (_, name) => {
  render(<RiverView shell={shell()} />);
  await screen.findByRole("list", { name: "All drives entries" });
  await act(async () => void (await name()));
  await waitFor(() => expect(leaf()).toHaveTextContent("e-plan Week plan.md"));
  expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  expect(filesTargetStore.getState().target).toBeNull();
  expect(leafDraftsStore.getState().openLeaf?.entryId).toBe("e-plan");
});

it("shows on what was pressed that it was heard, until the frame of the file stands", async () => {
  let load = () => {};
  let here = false;
  const frame = OPEN_FILE.get();
  const loaded = new Promise<void>((resolve) => {
    load = resolve;
  });
  const changed = new Set<() => void>();
  vi.spyOn(OPEN_FILE, "get").mockImplementation(() => (here ? frame : null));
  vi.spyOn(OPEN_FILE, "load").mockReturnValue(loaded);
  vi.spyOn(OPEN_FILE, "subscribe").mockImplementation((one) => {
    changed.add(one);
    return () => changed.delete(one);
  });
  render(<RiverView shell={shell()} />);
  await screen.findByRole("list", { name: "All drives entries" });
  // As the inspector's button does, which is beside the map and not on it.
  const button = document.createElement("button");
  document.querySelector(".journey-view")?.append(button);
  fireEvent.pointerDown(button);
  await act(async () => void (await openKeeperLink(`keeper://d/tgdrive/path/${encodeURI(PATH)}`)));
  await settle(50);
  // Where it lies is known by now, and nothing stands yet.
  expect(leaf()).toBeNull();
  expect(button).toHaveAttribute("data-going");
  await act(async () => {
    here = true;
    for (const one of changed) one();
    load();
  });
  await waitFor(() => expect(leaf()).toHaveTextContent("e-plan Week plan.md"));
  await waitFor(() => expect(button).not.toHaveAttribute("data-going"));
});

it("opens in no window of a node, which leaves alone what the app's map has open", async () => {
  const open = { node: { id: "n" }, place: { drive: { domain: "tgdrive" }, id: "n" }, path: [] };
  leafDraftsStore.setState({ openLeaf: open as never });
  render(<RiverView shell={shell()} detached />);
  await screen.findByRole("list", { name: "All drives entries" });
  act(() => {
    landOnRiverNodeNow("", { open: true, bare: { ...PLAN, path: PATH } });
  });
  await settle(200);
  expect(leaf()).toBeNull();
  expect(leafDraftsStore.getState().openLeaf).toBe(open);
});
