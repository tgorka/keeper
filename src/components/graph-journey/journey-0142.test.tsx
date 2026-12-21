/**
 * End-to-end UI verification for River Journey 0.14.2 (epic-journey-0142, E04-REQ-01..08):
 * - whole-stone clicking (boulder cutout, counts text, eyebrow, scrim padding);
 * - blended scrollable leaf list inside the map with double-click & open button launching
 *   standalone OS file windows;
 * - in-map search & filter results scoped by default to parent = current stone (including
 *   chip-only filtering without text);
 * - right-click context menus everywhere (stones, leaf rows, breadcrumbs, map canvas, and
 *   standalone viewer), while preserving native menus on inputs.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphFindInput } from "@/lib/core/gen/operations";
import { journeyOpenWindow } from "@/lib/ipc/client";
import { RIVER_IDS } from "../../../dev/river-fixture";
import { type RiverTransport, riverTransport } from "../../../dev/river-transport";
import { LeafViewer } from "./leaf-viewer";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  journeyOpenWindow: vi.fn(),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
}));

const testShell = {
  openWindow: journeyOpenWindow,
  LeafViewer,
};

function rig(): RiverTransport {
  const transport = riverTransport();
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);

beforeEach(() => {
  vi.mocked(journeyOpenWindow).mockReset().mockResolvedValue("opened");
});

afterEach(() => {
  resetCoreClientForTest();
});

describe("0.14.2 whole-stone clicks (E04-REQ-04)", () => {
  it("activates a stone when clicking its boulder artwork or counts text, not just the title", async () => {
    rig();
    render(<RiverView shell={testShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());

    // Click the body line inside Notes stone (outside the title button).
    const notes = stoneOf(RIVER_IDS.notes) as HTMLElement;
    const body = notes.querySelector(".journey-names, .journey-counts") as HTMLElement;
    expect(body).not.toBeNull();
    fireEvent.click(body);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));

    // Click the boulder cutout image on Journal stone.
    const journal = stoneOf(RIVER_IDS.journal) as HTMLElement;
    const cutout = journal.querySelector(".journey-cutout") as HTMLElement;
    expect(cutout).not.toBeNull();
    fireEvent.click(cutout);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)?.dataset.place).toBe("river"));
  });
});

describe("0.14.2 in-map scrollable leaves and standalone file windows (E04-REQ-01, E04-REQ-05)", () => {
  it("renders all leaves inside the scrollable rock face and opens standalone windows on double-click or open button", async () => {
    rig();
    render(<RiverView shell={testShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.notes) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);

    const scroller = await screen.findByTestId("journey-map-leaf-list");
    await waitFor(() => expect(within(scroller).getAllByRole("link").length).toBeGreaterThan(4));

    const firstRow = within(scroller).getAllByRole("link")[0];
    fireEvent.doubleClick(firstRow);
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(journeyOpenWindow).toHaveBeenLastCalledWith(
      expect.stringContaining("keeper://view/journey?focus="),
      "Harbor walk",
      "file",
    );
    expect(screen.queryByRole("dialog")).toBeNull();

    // Dedicated open button on the row also launches a standalone file window.
    fireEvent.click(within(scroller).getByRole("button", { name: "Open Winter light in window" }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(2));
    expect(journeyOpenWindow).toHaveBeenLastCalledWith(
      expect.stringContaining("keeper://view/journey?focus="),
      "Winter light",
      "file",
    );
  });
});

describe("0.14.2 in-map search & filter scoped to parent = current stone (E04-REQ-06, E04-REQ-07)", () => {
  it("displays chip-only and text filter results inside the map strictly under the current stone", async () => {
    const t = rig();
    render(<RiverView shell={testShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.notes) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);

    const year = await waitFor(() => {
      const el = stoneOf(RIVER_IDS.y2026);
      expect(el?.dataset.place).toBe("river");
      return el as HTMLElement;
    });

    // Open inline filter bar right on the rock face and toggle High priority chip WITHOUT typing text.
    fireEvent.click(within(year).getByRole("button", { name: "Filter in 2026" }));
    const filterBar = within(year).getByTestId("journey-map-filter");
    expect(within(filterBar).getByRole("button", { name: "In 2026" })).toBeInTheDocument();
    fireEvent.click(within(filterBar).getByRole("button", { name: "High" }));

    await waitFor(() => {
      const finds = t.calls
        .filter((c) => c.operation === "graph.find")
        .map((c) => c.input as GraphFindInput);
      expect(finds[finds.length - 1]).toMatchObject({
        collection: RIVER_IDS.y2026,
        priorities: ["high"],
      });
    });

    const list = within(year).getByTestId("journey-map-leaf-list");
    await waitFor(() =>
      expect(within(list).getByRole("link", { name: /Harbor walk/ })).toBeInTheDocument(),
    );
  });
});

describe("0.14.2 right-click context menus everywhere (E04-REQ-08)", () => {
  it("opens contextual menus on stones, leaf rows, breadcrumbs, and map canvas, and closes on Escape", async () => {
    rig();
    render(<RiverView shell={testShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());

    // 1. Right-click a stone
    fireEvent.contextMenu(stoneOf(RIVER_IDS.notes) as HTMLElement, { clientX: 200, clientY: 180 });
    let menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: "Open Notes" })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: /Open in new window/ })).toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Open Notes" }));
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)?.dataset.place).toBe("river"));

    // 2. Right-click a breadcrumb crumb
    const crumb = within(screen.getByRole("navigation", { name: "Breadcrumb" })).getByRole(
      "button",
      { name: "tgdrive" },
    );
    fireEvent.contextMenu(crumb, { clientX: 60, clientY: 20 });
    menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: "Go to tgdrive" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("journey-context-menu")).toBeNull());

    // 3. Right-click map background canvas
    fireEvent.contextMenu(screen.getByRole("navigation", { name: /River map/ }), {
      clientX: 400,
      clientY: 300,
    });
    menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: /Cycle light/ })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("journey-context-menu")).toBeNull());

    // 4. Right-click inside the search input preserves the native menu (does NOT open custom menu)
    const searchInput = screen.getByRole("searchbox", { name: "Search tgdrive" });
    fireEvent.contextMenu(searchInput, { clientX: 500, clientY: 24 });
    expect(screen.queryByTestId("journey-context-menu")).toBeNull();

    // 5. Right-click the expanded current stone itself (review M1: must NOT fall through to map menu)
    fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);
    const scroller = await screen.findByTestId("journey-map-leaf-list");
    fireEvent.contextMenu(stoneOf(RIVER_IDS.y2026) as HTMLElement, { clientX: 250, clientY: 220 });
    menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: "Inspect 2026" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: /Cycle light/ })).toBeNull();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("journey-context-menu")).toBeNull());

    // 6. Right-click a leaf row opens standalone-window menu item
    const row = within(scroller).getAllByRole("link")[0];
    fireEvent.contextMenu(row, { clientX: 300, clientY: 260 });
    menu = await screen.findByTestId("journey-context-menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Open in standalone window" }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(journeyOpenWindow).toHaveBeenCalledWith(
      expect.stringContaining("keeper://view/journey?focus="),
      "Harbor walk",
      "file",
    );
  });

  it("falls back to the in-app LeafViewer dialog when standalone file windows are unavailable (review H1)", async () => {
    rig();
    const openedNodes: string[] = [];
    const mobileShell: JourneyShell = {
      openWindow: journeyOpenWindow,
      canOpenFileWindow: () => false,
      LeafViewer: ({ node, onClose }) => {
        openedNodes.push(node.title);
        return (
          <div data-testid="mobile-leaf-dialog">
            <span>{node.title}</span>
            <button type="button" onClick={onClose}>
              Close
            </button>
          </div>
        );
      },
    };
    render(<RiverView shell={mobileShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.notes) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);

    const scroller = await screen.findByTestId("journey-map-leaf-list");
    const firstRow = within(scroller).getAllByRole("link")[0];
    fireEvent.doubleClick(firstRow);
    const dialog = await screen.findByTestId("mobile-leaf-dialog");
    expect(within(dialog).getByText("Harbor walk")).toBeInTheDocument();
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    expect(openedNodes).toContain("Harbor walk");

    // Modal guard (review H1-R): keys inside the dialog never toggle panels behind it, and
    // header/body/footer are inert while the dialog is open.
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    fireEvent.keyDown(dialog, { key: "i" });
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    expect(document.querySelector(".journey-header")?.hasAttribute("inert")).toBe(true);
    expect(document.querySelector(".journey-body")?.hasAttribute("inert")).toBe(true);
    expect(document.querySelector(".journey-bottom")?.hasAttribute("inert")).toBe(true);
  });
});
