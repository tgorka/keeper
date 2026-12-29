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
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  GraphFindInput,
  GraphFindOutput,
  GraphRiverInput,
  ViewNode,
} from "@/lib/core/gen/operations";
import { journeyOpenWindow } from "@/lib/ipc/client";
import { openFilesPrefStore, resetOpenFilesPrefForTest } from "@/lib/stores/open-files-pref";
import { itsTurn } from "@/test/letter-turn";
import { findNodes, RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import { LeafViewer } from "./leaf-viewer";
import { FACE_FILTER } from "./pressed";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

beforeAll(() => FACE_FILTER.load());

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

function rig(options?: RiverTransportOptions): RiverTransport {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);

beforeEach(() => {
  resetOpenFilesPrefForTest();
  vi.mocked(journeyOpenWindow).mockReset().mockResolvedValue("opened");
});

afterEach(() => {
  resetCoreClientForTest();
  resetOpenFilesPrefForTest();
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
  it("renders all leaves inside the scrollable rock face and opens inside keeper by default, or standalone windows when preferred", async () => {
    rig();
    render(<RiverView shell={testShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.notes) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));

    const scroller = await screen.findByRole("list", { name: "2026 entries" });
    await waitFor(() => expect(within(scroller).getAllByRole("link").length).toBeGreaterThan(4));

    const firstRow = within(scroller).getAllByRole("link")[0];
    fireEvent.doubleClick(firstRow);
    const workspace = await screen.findByTestId("file-workspace");
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    fireEvent.click(within(workspace).getByRole("button", { name: "Close viewer" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());

    // When `ui.open_files_in_window` is on, double-click and the row open button launch standalone windows.
    act(() => openFilesPrefStore.getState().setOpenInWindow(true));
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
    expect(within(menu).getByRole("menuitem", { name: /^Light:/ })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("journey-context-menu")).toBeNull());

    // 4. Right-click inside the search input preserves the native menu (does NOT open custom menu)
    const searchInput = screen.getByRole("searchbox");
    fireEvent.contextMenu(searchInput, { clientX: 500, clientY: 24 });
    expect(screen.queryByTestId("journey-context-menu")).toBeNull();

    // 5. Right-click the expanded current stone itself (review M1: must NOT fall through to map menu)
    fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
    fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
    const scroller = await screen.findByRole("list", { name: "2026 entries" });
    fireEvent.contextMenu(stoneOf(RIVER_IDS.y2026) as HTMLElement, { clientX: 250, clientY: 220 });
    menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: "Inspect 2026" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: /^Light:/ })).toBeNull();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("journey-context-menu")).toBeNull());

    // 6. Right-click a leaf row offers Open in a window menu item
    const row = within(scroller).getAllByRole("link")[0];
    fireEvent.contextMenu(row, { clientX: 300, clientY: 260 });
    menu = await screen.findByTestId("journey-context-menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: /Open in a window/ }));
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
    await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));

    const scroller = await screen.findByRole("list", { name: "2026 entries" });
    const firstRow = within(scroller).getAllByRole("link")[0];
    fireEvent.doubleClick(firstRow);
    const dialog = await screen.findByTestId("mobile-leaf-dialog");
    expect(within(dialog).getByText("Harbor walk")).toBeInTheDocument();
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    expect(openedNodes).toContain("Harbor walk");

    // Modal guard (review H1-R): keys inside the dialog never open the inspector behind it, and the
    // map is inert while the dialog is open.
    fireEvent.keyDown(dialog, { key: "i" });
    await itsTurn();
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    expect(document.querySelector(".journey-body")?.hasAttribute("inert")).toBe(true);
  });
});

/** The current stone's own filter field, its filter opened first when it is closed. */
const filterField = () => {
  const toggle = document.querySelector<HTMLElement>('[data-filter-toggle][aria-expanded="false"]');
  if (toggle !== null) fireEvent.click(toggle);
  return screen.getByRole("textbox", { name: /^Filter (?!by )/ });
};

const notesFocus = { ...RIVER_DOMAIN, node: RIVER_IDS.notes };
const findCalls = (transport: RiverTransport) =>
  transport.calls
    .filter((call) => call.operation === "graph.find")
    .map((call) => call.input as GraphFindInput);

describe("one current-stone file browser (E04-REQ-04..08)", () => {
  it("opens scoped filters from Options and restores focus on Escape", async () => {
    rig();
    render(<RiverView focus={notesFocus} />);
    const options = await screen.findByRole("button", { name: "Options" });
    const selection = window.getSelection();
    selection?.selectAllChildren(options);
    fireEvent.click(options);
    expect(options).toHaveAttribute("aria-expanded", "true");
    selection?.removeAllRanges();
    fireEvent.mouseDown(options);
    fireEvent.click(options);
    expect(options).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(options);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(options).toHaveFocus();
    fireEvent.click(options);
    fireEvent.click(screen.getByRole("menuitem", { name: /Filter in Notes/ }));
    expect(screen.getByRole("textbox", { name: "Filter Notes" })).toHaveFocus();
    expect(screen.getByTestId("journey-map-filter")).toBeInTheDocument();
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
  });

  it.each([
    "names",
    "title",
  ] as const)("lists direct files in %s mode beside the four child stones", async (mode) => {
    const transport = rig({
      answer(operation, input) {
        if (operation === "graph.river") return riverFrame({ ...(input as GraphRiverInput), mode });
      },
    });
    render(<RiverView focus={notesFocus} shell={testShell} />);
    const list = await screen.findByRole("list", { name: "Notes entries" });
    expect(stoneOf(RIVER_IDS.notes)).toContainElement(list);
    expect(document.querySelectorAll('[data-place="right"]')).toHaveLength(4);
    expect(within(list).getAllByRole("link")).toHaveLength(23);
    expect(within(list).getByText("Journal")).toBeInTheDocument();
    expect(document.querySelector('.journey-panel-right, [data-side="right"]')).toBeNull();
    expect(findCalls(transport)).toEqual([
      expect.objectContaining({
        collection: RIVER_IDS.notes,
        direct: true,
        limit: 100,
      }),
    ]);
    expect(findCalls(transport)[0]).not.toHaveProperty("text");
    const row = within(list).getByRole("link", { name: /Reading list/ });
    expect(row.closest("[data-tone]")).toHaveAttribute("data-tone", "markdown");
    expect(within(row).getByText("MD")).toBeInTheDocument();
    expect(within(list).getByText("Coastal atlas").closest("[data-tone]")).toHaveAttribute(
      "data-tone",
      "pdf",
    );
    expect(within(list).getByText("Trail markers").closest("[data-tone]")).toHaveAttribute(
      "data-tone",
      "image",
    );
    // Clicking the row selects it and opens the inspector, which asks of that file alone (D-111). A
    // double-click opens inside keeper over the map; Ctrl+Enter opens a standalone window.
    fireEvent.click(row);
    expect(row).toHaveAttribute("aria-current", "true");
    expect(row).toBeInTheDocument();
    const inspector = await screen.findByRole("complementary", { name: "Inspector" });
    await within(inspector).findByText("Reading list");
    const inspected = transport.calls.filter((call) => call.operation === "graph.view_node");
    expect(inspected.map(({ input }) => (input as ViewNode).node)).toEqual([row.dataset.row]);
    fireEvent.doubleClick(row);
    const workspace = await screen.findByTestId("file-workspace");
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    fireEvent.click(within(workspace).getByRole("button", { name: "Close viewer" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
    fireEvent.keyDown(within(list).getByRole("button", { name: "Open Coastal atlas" }), {
      key: "Enter",
      ctrlKey: true,
    });
    expect(journeyOpenWindow).toHaveBeenLastCalledWith(
      expect.stringContaining("f-notes-1"),
      "Coastal atlas",
      "file",
    );
    expect(journeyOpenWindow).toHaveBeenCalledTimes(1);
    row.focus();
    fireEvent.keyDown(row, { key: "F10", shiftKey: true });
    expect(await screen.findByRole("menu", { name: "Reading list actions" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(row).toHaveFocus();
    // The stone's own face: the first click lets the row go, the next inspects the stone.
    fireEvent.click(document.querySelector(".journey-face-location") as HTMLElement);
    fireEvent.click(document.querySelector(".journey-face-location") as HTMLElement);
    expect(await screen.findByRole("complementary", { name: "Inspector" })).toBeInTheDocument();
  });

  it("prefers a file reference, falls back to an explicit title extension, and leaves other files unknown", async () => {
    rig({
      answer(operation, input) {
        if (operation !== "graph.find") return;
        const page = findNodes(input as GraphFindInput);
        const hits = page.groups
          .flatMap((group) => group.hits)
          .filter((hit) => hit.node.kind !== "Collection");
        hits[0].node.title = "Misleading.pdf";
        hits[0].file_extension = "MD";
        hits[1].node.title = "Report.PDF";
        hits[1].file_extension = null;
        hits[2].node.title = "Release 0.14.2";
        hits[2].file_extension = null;
        return page;
      },
    });
    render(<RiverView focus={notesFocus} />);
    const list = await screen.findByRole("list", { name: "Notes entries" });
    const fileRows = within(list)
      .getAllByRole("link")
      .filter((row) => row.closest<HTMLElement>("[data-tone]")?.dataset.tone !== "collection");
    expect(
      fileRows.slice(0, 3).map((row) => row.closest<HTMLElement>("[data-tone]")?.dataset.tone),
    ).toEqual(["markdown", "pdf", "unknown"]);
    expect(within(fileRows[0]).getByText("MD")).toBeInTheDocument();
    expect(within(fileRows[1]).getByText("PDF")).toBeInTheDocument();
    expect(fileRows[2].querySelector(".journey-face-ext")).toBeNull();
    expect(within(list).queryByRole("button", { name: /Open/ })).toBeNull();
  });

  it("retries exactly the failed cursor without losing earlier items", async () => {
    let fail = true;
    const transport = rig({
      answer(operation, input) {
        if (operation !== "graph.find") return;
        const question = input as GraphFindInput;
        if (question.after === "9" && fail) {
          fail = false;
          throw {
            code: "UNAVAILABLE",
            reason: "storage_unavailable",
            message: "Page interrupted",
            retryable: true,
          };
        }
        return findNodes({ ...question, limit: 3 });
      },
    });
    render(<RiverView focus={notesFocus} />);
    const error = await screen.findByRole("alert");
    const list = screen.getByRole("list", { name: "Notes entries" });
    expect(within(list).getAllByRole("link")).toHaveLength(9);
    expect(findCalls(transport).map((call) => call.after)).toEqual([undefined, "3", "6", "9"]);
    expect(screen.getByTitle("Next files")).toBeInTheDocument();
    fireEvent.click(within(error).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(within(list).getAllByRole("link")).toHaveLength(23));
    expect(findCalls(transport).map((call) => call.after)).toEqual([
      undefined,
      "3",
      "6",
      "9",
      "9",
      "12",
      "15",
      "18",
      "21",
    ]);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText("23 items")).toBeInTheDocument();
  });

  it("exposes validated tag and property filters and restores all items on Clear", async () => {
    const transport = rig();
    render(<RiverView focus={notesFocus} />);
    const list = await screen.findByRole("list", { name: "Notes entries" });
    expect(within(list).getAllByRole("link")).toHaveLength(23);
    expect(filterField()).toHaveFocus();
    const add = (name: string, value: string) => {
      const input = screen.getByRole(name === "Filter by tag" ? "combobox" : "textbox", { name });
      fireEvent.change(input, { target: { value } });
      fireEvent.keyDown(input, { key: "Enter" });
    };
    add("Filter by property", "broken");
    expect(screen.getByText("Write a property filter as key=value.")).toBeInTheDocument();
    expect(findCalls(transport)).toHaveLength(1);
    add("Filter by tag", "#WORK");
    add("Filter by property", "okf:status=Draft");
    const matches = await screen.findByRole("list", { name: "Notes filter results" });
    expect(within(matches).getAllByRole("link")).toHaveLength(1);
    expect(within(matches).getByText("Reading list")).toBeInTheDocument();
    expect(findCalls(transport).pop()).toMatchObject({
      collection: RIVER_IDS.notes,
      direct: true,
      tags: ["work"],
      properties: ["okf:status=Draft"],
    });
    expect(findCalls(transport).pop()).not.toHaveProperty("text");
    expect(screen.queryByRole("complementary", { name: "Search & filters" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "In Notes" }));
    await waitFor(() => expect(findCalls(transport).pop()?.direct).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(screen.getByRole("button", { name: "Filter in Notes" })).toHaveFocus();
    expect(
      within(screen.getByRole("list", { name: "Notes entries" })).getAllByRole("link"),
    ).toHaveLength(23);
    expect(findCalls(transport).filter((call) => !call.tags)).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    expect(screen.getByRole("button", { name: "In Notes" })).toBeInTheDocument();
  });

  it("retargets the query on keyboard travel and ignores the old folder’s late answer", async () => {
    let release: (page: GraphFindOutput) => void = () => {};
    const late = new Promise<GraphFindOutput>((resolve) => {
      release = resolve;
    });
    const transport = rig({
      answer(operation, input) {
        const question = input as GraphFindInput;
        if (
          operation === "graph.find" &&
          question.collection === RIVER_IDS.notes &&
          question.text === "reading"
        )
          return late;
      },
    });
    render(<RiverView focus={notesFocus} />);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.change(filterField(), { target: { value: "reading" } });
    await waitFor(() => expect(findCalls(transport).pop()?.text).toBe("reading"));
    const stale = findCalls(transport).pop() as GraphFindInput;
    // Parent stone (tgdrive) remains navigable while right-bank sub-stones filter.
    const rootStone = within(stoneOf(RIVER_IDS.root) as HTMLElement).getByRole("button");
    rootStone.focus();
    fireEvent.keyDown(rootStone, { key: "Enter" });
    // The root is searched whole, whatever the folder left was asked.
    await waitFor(() => expect(findCalls(transport).pop()).not.toHaveProperty("collection"));
    expect(document.activeElement).toHaveAttribute("data-stone-button", RIVER_IDS.root);
    fireEvent.change(filterField(), { target: { value: "reading nothing" } });
    await screen.findByText("Nothing matches this filter.");
    await act(async () => release(findNodes(stale)));
    expect(screen.queryByText("Reading list")).toBeNull();
    expect(screen.getByText("Nothing matches this filter.")).toBeInTheDocument();
    fireEvent.keyDown(filterField(), { key: "Escape" });
    expect(screen.getByRole("list", { name: "tgdrive entries" })).toBeInTheDocument();
  });

  it.each([
    "Clear filter",
    "Close filters",
    "Escape",
  ])("closes the filter bar after %s in a folder with sub-collections", async (action) => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.journal }} />);
    await screen.findByRole("list", { name: "Journal entries" });
    const field = filterField();
    fireEvent.change(field, { target: { value: "harbor" } });
    fireEvent.click(screen.getByRole("button", { name: "In Journal" }));
    fireEvent.click(screen.getByRole("button", { name: "High" }));
    if (action === "Escape") fireEvent.keyDown(field, { key: "Escape" });
    else fireEvent.click(screen.getByRole("button", { name: action }));
    expect(screen.queryByTestId("journey-map-filter")).toBeNull();
    expect(screen.getByRole("list", { name: "Journal entries" })).toBeInTheDocument();
    expect(filterField()).toHaveValue("");
  });

  it("reaches a nested search result from the current stone and opens its own collection on web", async () => {
    const create = vi.fn();
    vi.stubGlobal("chrome", {
      tabs: { create },
      runtime: { getURL: (path: string) => `chrome-extension://test/${path}` },
    });
    try {
      rig();
      render(<RiverView focus={notesFocus} />);
      await screen.findByRole("list", { name: "Notes entries" });
      fireEvent.change(filterField(), { target: { value: "Harbor walk" } });
      fireEvent.click(screen.getByRole("button", { name: "In Notes" }));
      const matches = await screen.findByRole("list", { name: "Notes filter results" });
      const [match] = within(matches).getAllByRole("link");
      const button = within(stoneOf(RIVER_IDS.notes) as HTMLElement).getByRole("button", {
        name: "Notes",
      });
      fireEvent.keyDown(button, { key: "ArrowDown" });
      expect(match).toHaveFocus();
      fireEvent.keyDown(match, { key: "Enter", ctrlKey: true });
      expect(create).toHaveBeenCalledWith({ url: expect.stringContaining(RIVER_IDS.y2026) });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("keeps the loaded scroll offset across a text filter", async () => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.y2023 }} />);
    const before = await screen.findByTestId("journey-map-leaf-list");
    before.scrollTop = 1700;
    fireEvent.scroll(before);
    const first = within(before).getAllByRole("link")[0].dataset.row;
    fireEvent.change(filterField(), { target: { value: "absent" } });
    await screen.findByText("Nothing matches this filter.");
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    const after = screen.getByTestId("journey-map-leaf-list");
    expect(after.scrollTop).toBe(1700);
    expect(within(after).getAllByRole("link")[0].dataset.row).toBe(first);
    fireEvent.change(screen.getByRole("combobox", { name: "Sort files" }), {
      target: { value: "title" },
    });
    expect((await screen.findByTestId("journey-map-leaf-list")).scrollTop).toBe(0);
  });
});
