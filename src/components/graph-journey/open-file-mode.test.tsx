/**
 * Component and unit tests for opening files inside keeper over the river map vs in a separate
 * window (epic-open-and-read, story 1.3; C1-REQ-11, C1-REQ-12, CV/AD-8).
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { filesReadonlyGet, filesReadonlyText, journeyOpenWindow } from "@/lib/ipc/client";
import { openFilesPrefStore, resetOpenFilesPrefForTest } from "@/lib/stores/open-files-pref";
import { RIVER_IDS, riverLeafText } from "../../../dev/river-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { LeafViewer } from "./leaf-viewer";
import { fileOpenMenuItems, resolveFileOpenMode } from "./open-file-mode";
import { FACE_FILTER, SEARCH_ANSWER } from "./pressed";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  journeyOpenWindow: vi.fn(),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
}));

const testShell: JourneyShell = {
  openWindow: journeyOpenWindow,
  LeafViewer,
};

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);

function rig() {
  const transport = riverTransport();
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

async function openYearStone() {
  rig();
  render(<RiverView shell={testShell} />);
  await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());
  fireEvent.click(stoneOf(RIVER_IDS.notes) as HTMLElement);
  await waitFor(() => expect(stoneOf(RIVER_IDS.journal)).not.toBeNull());
  fireEvent.click(stoneOf(RIVER_IDS.journal) as HTMLElement);
  await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)).not.toBeNull());
  fireEvent.click(stoneOf(RIVER_IDS.y2026) as HTMLElement);
  await waitFor(() => expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river"));
  return await screen.findByRole("list", { name: "2026 entries" });
}

// The first question loads the stone it is answered on (`pressed.test.tsx`): here it is there at once.
beforeAll(() => Promise.all([FACE_FILTER.load(), SEARCH_ANSWER.load()]));

beforeEach(() => {
  resetOpenFilesPrefForTest();
  vi.mocked(journeyOpenWindow).mockReset().mockResolvedValue("opened");
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText)
    .mockReset()
    .mockImplementation(async (_domain, entryId) => ({
      text: riverLeafText(entryId) ?? "Sample text",
      truncated: false,
    }));
});

afterEach(() => {
  resetCoreClientForTest();
  resetOpenFilesPrefForTest();
});

describe("resolveFileOpenMode & fileOpenMenuItems", () => {
  it("defaults to inside on desktop, switches to window when setting is on, and honours explicit overrides", () => {
    expect(resolveFileOpenMode(undefined, true, false)).toBe("inside");
    expect(resolveFileOpenMode("window", true, false)).toBe("window");
    expect(resolveFileOpenMode(undefined, true, true)).toBe("window");
    expect(resolveFileOpenMode("inside", true, true)).toBe("inside");
    // Hosts that cannot open OS windows always stay inside.
    expect(resolveFileOpenMode("window", false, true)).toBe("inside");
  });

  it("offers both inside and separate window in menus on desktop under either default", () => {
    const inside = vi.fn();
    const win = vi.fn();
    const defaultInside = fileOpenMenuItems({
      idPrefix: "row-",
      canOpenWindow: true,
      openInWindowDefault: false,
      insideIcon: null,
      windowIcon: null,
      onOpenInside: inside,
      onOpenWindow: win,
    });
    expect(defaultInside.map((e) => (e.kind === "item" ? e.label : ""))).toEqual([
      "Open",
      "Open in a window",
    ]);

    const defaultWindow = fileOpenMenuItems({
      idPrefix: "row-",
      canOpenWindow: true,
      openInWindowDefault: true,
      insideIcon: null,
      windowIcon: null,
      onOpenInside: inside,
      onOpenWindow: win,
    });
    expect(defaultWindow.map((e) => (e.kind === "item" ? e.label : ""))).toEqual([
      "Open in a window",
      "Open inside keeper",
    ]);
  });
});

describe("opening files inside keeper over the map (C1-REQ-11, C1-REQ-12)", () => {
  it("opens a file inside FileWorkspace over the map by default and returns to the same place on close", async () => {
    const scroller = await openYearStone();
    const rows = within(scroller).getAllByRole("link");
    fireEvent.click(rows[0]);
    expect(rows[0]).toHaveAttribute("aria-current", "true");

    fireEvent.doubleClick(rows[0]);
    const workspace = await screen.findByTestId("file-workspace");
    expect(workspace).toHaveAttribute("data-slot", "file-workspace");
    expect(within(workspace).getByTestId("journey-viewer")).toHaveAttribute(
      "data-embedded",
      "true",
    );
    expect(journeyOpenWindow).not.toHaveBeenCalled();
    expect(document.querySelector(".journey-body")?.hasAttribute("inert")).toBe(true);

    // Popping out to a separate window is offered inside the file workspace too.
    expect(within(workspace).getByRole("button", { name: "Open in a window" })).toBeInTheDocument();

    // Closing with Back to river returns to the exact same stone and selection.
    fireEvent.click(within(workspace).getByRole("button", { name: "Back to river" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
    expect(document.querySelector(".journey-body")?.hasAttribute("inert")).toBe(false);
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
    expect(within(scroller).getAllByRole("link")[0]).toHaveAttribute("aria-current", "true");
  });

  it("offers a separate window on row context menu, Ctrl+Enter, Options menu, and inside the file workspace", async () => {
    const scroller = await openYearStone();
    const firstRow = within(scroller).getAllByRole("link")[0];

    // 1. Row context menu has both Open and Open in a window.
    fireEvent.contextMenu(firstRow, { clientX: 200, clientY: 200 });
    const menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: /^Open\s*↵$/ })).toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: /Open in a window/ }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(journeyOpenWindow).toHaveBeenLastCalledWith(
      expect.stringContaining("keeper://view/journey?focus="),
      "Harbor walk",
      "file",
    );

    // 2. Ctrl+Enter opens a separate window directly.
    firstRow.focus();
    fireEvent.keyDown(firstRow, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(2));

    // 3. Options menu offers Open in a window for the selected file.
    fireEvent.click(firstRow);
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /Open Harbor walk in a window/ }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(3));

    // 4. Inside FileWorkspace, Open in window pops it out and closes the workspace.
    fireEvent.doubleClick(firstRow);
    const workspace = await screen.findByTestId("file-workspace");
    fireEvent.click(within(workspace).getByRole("button", { name: "Open in a window" }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(4));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
  });

  it("opens a file from search inside keeper over the map and returns to the same search on close, while offering a separate window", async () => {
    rig();
    render(<RiverView shell={testShell} />);
    await waitFor(() => expect(stoneOf(RIVER_IDS.notes)).not.toBeNull());

    const searchBox = screen.getByRole("searchbox");
    fireEvent.focus(searchBox);
    fireEvent.change(searchBox, { target: { value: "Harbor" } });

    const hitRow = await screen.findByRole("link", { name: /Harbor walk/ });
    // Right-click on a search result offers both Open and Open in a window.
    fireEvent.contextMenu(hitRow, { clientX: 250, clientY: 250 });
    const menu = await screen.findByTestId("journey-context-menu");
    expect(within(menu).getByRole("menuitem", { name: /Open in a window/ })).toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Open\s*↵$/ }));

    const workspace = await screen.findByTestId("file-workspace");
    expect(journeyOpenWindow).not.toHaveBeenCalled();

    // Closing returns to the exact same search results.
    fireEvent.click(within(workspace).getByRole("button", { name: "Close viewer" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
    expect(screen.getByRole("link", { name: /Harbor walk/ })).toBeInTheDocument();

    // And clicking Open in a window from the search result menu opens a separate window.
    fireEvent.contextMenu(screen.getByRole("link", { name: /Harbor walk/ }), {
      clientX: 250,
      clientY: 250,
    });
    const menu2 = await screen.findByTestId("journey-context-menu");
    fireEvent.click(within(menu2).getByRole("menuitem", { name: /Open in a window/ }));
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
  });

  it("makes separate window the default when ui.open_files_in_window is enabled, while keeping Open inside keeper", async () => {
    openFilesPrefStore.getState().setOpenInWindow(true);
    const scroller = await openYearStone();
    const firstRow = within(scroller).getAllByRole("link")[0];

    fireEvent.doubleClick(firstRow);
    await waitFor(() => expect(journeyOpenWindow).toHaveBeenCalledTimes(1));
    expect(screen.queryByTestId("file-workspace")).toBeNull();

    // Context menu still lets the person open inside keeper.
    fireEvent.contextMenu(firstRow, { clientX: 200, clientY: 200 });
    const menu = await screen.findByTestId("journey-context-menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Open inside keeper" }));
    expect(await screen.findByTestId("file-workspace")).toBeInTheDocument();
  });

  it("makes the map behind the open file inert and hidden from the accessibility tree, keeps scroll and place, and restores focus on close", async () => {
    const scroller = await openYearStone();
    scroller.scrollTop = 180;
    const rows = within(scroller).getAllByRole("link");
    rows[0].focus();
    fireEvent.click(rows[0]);
    expect(document.activeElement).toBe(rows[0]);

    // Open via context menu to verify focus still returns to the row (not the unmounted menu item).
    fireEvent.contextMenu(rows[0], { clientX: 200, clientY: 200 });
    const menu = await screen.findByTestId("journey-context-menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Open\s*↵$/ }));

    const workspace = await screen.findByTestId("file-workspace");
    const body = document.querySelector(".journey-body");
    expect(body?.hasAttribute("inert")).toBe(true);
    expect(body).toHaveAttribute("aria-hidden", "true");
    // The map navigation and its stones are out of the accessibility tree while the file stands over it.
    expect(screen.queryByRole("navigation", { name: /River map/ })).toBeNull();

    // Closing restores inert=false, removes aria-hidden, preserves scroll and place, and returns focus.
    fireEvent.click(within(workspace).getByRole("button", { name: "Close viewer" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
    expect(body?.hasAttribute("inert")).toBe(false);
    expect(body).not.toHaveAttribute("aria-hidden");
    expect(screen.getByRole("navigation", { name: /River map/ })).toBeInTheDocument();
    expect(scroller.scrollTop).toBe(180);
    expect(stoneOf(RIVER_IDS.y2026)?.dataset.place).toBe("river");
    await waitFor(() => expect(document.activeElement).toBe(rows[0]));
  });
});
