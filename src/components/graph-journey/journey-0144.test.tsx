/**
 * End-to-end UI tests for River Journey 0.14.4:
 * - waterline inspector switching between current collection & selected file while it is open;
 * - main stone header controls (Order & Filter) above the full-width title;
 * - main stone listing all direct items (sub-collections + files) and filtering sub-stones too;
 * - right-bank sub-stone in-map scrolling (wheel + vertical scroll rail + pager beside stones);
 * - Spike easter egg petting without disturbing file selection.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { ripe } from "@/test/ripe";
import { RIVER_DOMAIN, RIVER_IDS } from "../../../dev/river-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../dev/river-transport";
import { FACE_FILTER } from "./pressed";
import RiverView from "./river-view";
import { SPIKE } from "./spike-later";

// He comes after the map (`spike-later.test.tsx`): here he is there with it.
beforeAll(() => Promise.all([FACE_FILTER.load(), SPIKE.load()]));

function rig(options?: RiverTransportOptions) {
  const transport = riverTransport(options);
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const panel = () => screen.getByRole("complementary", { name: "Inspector" });

afterEach(() => {
  resetCoreClientForTest();
});

describe("0.14.4 bottom waterline inspector", () => {
  it("shows current collection metadata and switches to clicked file metadata", async () => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.y2026 }} />);

    // Closed until asked for: the map has the whole view. It opens as a summary of 2026.
    const stone = await screen.findByRole("button", { name: "2026" });
    expect(screen.queryByRole("complementary", { name: "Inspector" })).toBeNull();
    fireEvent.keyDown(stone, { key: "i" });
    await waitFor(() => expect(within(panel()).getByText("2026")).toBeInTheDocument());
    expect(panel()).toHaveAttribute("data-expanded", "false");
    expect(within(panel()).getByText("Current collection")).toBeInTheDocument();

    // Clicking a file switches the bottom inspector to Selected file metadata.
    const list = await screen.findByRole("list", { name: "2026 entries" });
    const harbor = within(list).getByRole("link", { name: /Harbor walk/ });
    fireEvent.click(harbor);
    await waitFor(() => expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument());
    expect(within(panel()).getByText("Selected file")).toBeInTheDocument();
    expect(within(panel()).getByText("Draft")).toBeInTheDocument();

    // Petting Spike does NOT deselect Harbor walk or clear the bottom inspector.
    const spike = document.querySelector<HTMLElement>(".journey-spike");
    expect(spike).not.toBeNull();
    fireEvent.pointerDown(spike as HTMLElement, { button: 0, pointerId: 1 });
    fireEvent.pointerUp(spike as HTMLElement, { button: 0, pointerId: 1 });
    expect(harbor).toHaveAttribute("aria-current", "true");
    expect(within(panel()).getByText("Harbor walk")).toBeInTheDocument();

    // Expanding All properties shows the full grid and Source; Summary collapses it back.
    fireEvent.click(within(panel()).getByTestId("journey-inspector-toggle"));
    expect(panel()).toHaveAttribute("data-expanded", "true");
    expect(within(panel()).getByRole("region", { name: "Source" })).toBeInTheDocument();
    fireEvent.click(within(panel()).getByTestId("journey-inspector-toggle"));
    expect(panel()).toHaveAttribute("data-expanded", "false");

    // Clicking empty map area returns selection to the current collection (2026).
    const stage = document.querySelector<HTMLElement>(".journey-plane") as HTMLElement;
    fireEvent.click(stage);
    await waitFor(() => expect(within(panel()).getByText("2026")).toBeInTheDocument());
    expect(within(panel()).getByText("Current collection")).toBeInTheDocument();
  });
});

describe("0.14.4 main stone header layout & unified item filtering", () => {
  it("places Order and Filter controls in the topbar above the full-width title", async () => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.notes }} />);
    await screen.findByRole("list", { name: "Notes entries" });

    const stone = stoneOf(RIVER_IDS.notes) as HTMLElement;
    const topbar = stone.querySelector(".journey-face-topbar");
    const location = stone.querySelector(".journey-face-location");
    expect(topbar).not.toBeNull();
    expect(location).not.toBeNull();
    expect(
      within(topbar as HTMLElement).getByRole("combobox", { name: "Sort files" }),
    ).toBeInTheDocument();
    expect(
      within(topbar as HTMLElement).getByRole("button", { name: "Filter in Notes" }),
    ).toBeInTheDocument();
    expect(within(location as HTMLElement).getByText("Notes")).toBeInTheDocument();
  });

  it("lists both sub-collections and files on the main stone and filters right-bank sub-stones too", async () => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.notes }} />);
    const list = await screen.findByRole("list", { name: "Notes entries" });
    const tones = within(list)
      .getAllByRole("link")
      .map((row) => row.closest<HTMLElement>("[data-tone]")?.dataset.tone);
    expect(tones).toContain("collection");
    expect(tones.some((t) => t !== "collection")).toBe(true);

    // Filter for a folder name ("Journal"): right-bank sub-stones narrow to Journal only.
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "Journal" },
    });
    await waitFor(() => {
      const rightStones = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')];
      expect(rightStones.map((el) => el.dataset.stone)).toEqual([RIVER_IDS.journal]);
    });

    // Filter for a file-only word ("Reading"): right bank reports no matching collections.
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "Reading" },
    });
    await waitFor(() => {
      expect(screen.getByText("No matching collections")).toBeInTheDocument();
      expect(document.querySelectorAll('[data-place="right"]')).toHaveLength(0);
    });
  });
});

describe("0.14.4 right-bank in-map scrolling and scroll indicator", () => {
  it("renders the pager and scroll rail beside right-bank stones (not in footer) and scrolls on wheel", async () => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.notes }} />);
    await screen.findByRole("list", { name: "Notes entries" });

    // Pager lives inside .journey-plane beside right-bank stones.
    const pager = screen.getByTestId("journey-pager");
    expect(pager.closest(".journey-plane")).not.toBeNull();
    expect(within(pager).getByText("1–4 of 11 collections")).toBeInTheDocument();

    // Vertical scroll track is visible when there are more collections than slots.
    expect(document.querySelector(".journey-bank-track")).not.toBeNull();

    // Mouse wheel over a right-bank stone smoothly advances the window by 1 stone (2–5 of 11).
    const firstRight = document.querySelector<HTMLElement>('[data-place="right"]') as HTMLElement;
    fireEvent.wheel(firstRight, { deltaY: 60 });
    await waitFor(() =>
      expect(within(pager).getByText("2–5 of 11 collections")).toBeInTheDocument(),
    );

    // Wheel back up on the currently mounted right-bank stone returns to 1–4 of 11.
    const currentRight = document.querySelector<HTMLElement>('[data-place="right"]') as HTMLElement;
    fireEvent.wheel(currentRight, { deltaY: -60 });
    await waitFor(() =>
      expect(within(pager).getByText("1–4 of 11 collections")).toBeInTheDocument(),
    );
  });
});

describe("0.14.4 create file, create folder (stone), rename and delete from River Journey", () => {
  it("opens New file and New folder dialogs from the main stone header and submits cleanly", async () => {
    const edits: unknown[] = [];
    rig({
      answer: (op, input) => {
        if (op === "graph.edit") {
          edits.push(input);
          return { ok: true, kept: true, created_node: "n-created" };
        }
        return undefined;
      },
    });
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.notes }} />);
    await screen.findByRole("list", { name: "Notes entries" });

    // Create new file via the main stone's New file button.
    fireEvent.click(screen.getByRole("button", { name: "New file in Notes" }));
    const fileDialog = await screen.findByTestId("journey-action-dialog");
    fireEvent.change(within(fileDialog).getByLabelText("File name (defaults to .md)"), {
      target: { value: "Trip notes" },
    });
    fireEvent.click(within(fileDialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(screen.queryByTestId("journey-action-dialog")).toBeNull());
    expect(edits).toContainEqual(
      expect.objectContaining({
        edit: expect.objectContaining({
          kind: "connect",
          node_id: RIVER_IDS.notes,
          target: { kind: "new", node_kind: "Resource", title: "Trip notes.md" },
        }),
      }),
    );

    // Create new folder (stone) via the main stone's New folder button.
    fireEvent.click(screen.getByRole("button", { name: "New folder in Notes" }));
    const folderDialog = await screen.findByTestId("journey-action-dialog");
    fireEvent.change(within(folderDialog).getByLabelText("Folder name"), {
      target: { value: "Experiments" },
    });
    fireEvent.click(within(folderDialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(screen.queryByTestId("journey-action-dialog")).toBeNull());
    expect(edits).toContainEqual(
      expect.objectContaining({
        edit: expect.objectContaining({
          kind: "connect",
          node_id: RIVER_IDS.notes,
          target: { kind: "new", node_kind: "Collection", title: "Experiments" },
        }),
      }),
    );

    // Rename & Delete are exposed right on the waterline inspector for non-root nodes.
    fireEvent.keyDown(screen.getByRole("button", { name: "Notes" }), { key: "i" });
    const inspector = await screen.findByRole("complementary", { name: "Inspector" });
    fireEvent.click(await within(inspector).findByRole("button", { name: "Rename" }));
    const renameDialog = await screen.findByTestId("journey-action-dialog");
    fireEvent.change(within(renameDialog).getByLabelText("New name"), {
      target: { value: "Field Notes" },
    });
    fireEvent.click(within(renameDialog).getByRole("button", { name: "Rename" }));
    await waitFor(() => expect(screen.queryByTestId("journey-action-dialog")).toBeNull());
    expect(edits).toContainEqual(
      expect.objectContaining({
        edit: { kind: "set_title", node_id: RIVER_IDS.notes, title: "Field Notes" },
      }),
    );

    // Delete via bottom inspector opens confirmation dialog and archives the node on confirm.
    fireEvent.click(within(inspector).getByRole("button", { name: "Delete" }));
    const deleteDialog = await screen.findByTestId("journey-action-dialog");
    const confirmDelete = await within(deleteDialog).findByRole("button", { name: "Delete" });
    await waitFor(() => expect(confirmDelete).toBeEnabled());
    await ripe();
    fireEvent.click(confirmDelete);
    await waitFor(() => expect(screen.queryByTestId("journey-action-dialog")).toBeNull());
    expect(edits).toContainEqual(
      expect.objectContaining({
        edit: { kind: "archive_node", node_id: RIVER_IDS.notes },
      }),
    );
  });
});
