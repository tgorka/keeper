/**
 * End-to-end UI tests for River Journey 0.14.4:
 * - always-visible bottom waterline inspector switching between current collection & selected file;
 * - main stone header controls (Order & Filter) above the full-width title;
 * - main stone listing all direct items (sub-collections + files) and filtering sub-stones too;
 * - right-bank sub-stone in-map scrolling (wheel + vertical scroll rail + pager beside stones);
 * - Spike easter egg petting without disturbing file selection.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { RIVER_DOMAIN, RIVER_IDS } from "../../../dev/river-fixture";
import { riverTransport } from "../../../dev/river-transport";
import RiverView from "./river-view";

function rig() {
  const transport = riverTransport();
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const stoneOf = (id: string) => document.querySelector<HTMLElement>(`[data-stone="${id}"]`);
const panel = () => screen.getByRole("complementary", { name: "Inspector" });

afterEach(() => {
  resetCoreClientForTest();
});

describe("0.14.4 bottom waterline inspector", () => {
  it("always shows current collection metadata and switches to clicked file metadata", async () => {
    rig();
    render(<RiverView focus={{ ...RIVER_DOMAIN, node: RIVER_IDS.y2026 }} />);

    // Initially shows the current collection (2026) in summary mode.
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
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter inside Notes" }), {
      target: { value: "Journal" },
    });
    await waitFor(() => {
      const rightStones = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')];
      expect(rightStones.map((el) => el.dataset.stone)).toEqual([RIVER_IDS.journal]);
    });

    // Filter for a file-only word ("Reading"): right bank reports no matching collections.
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter inside Notes" }), {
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

    // Pager lives inside .journey-plane beside right-bank stones, not in footer.journey-bottom.
    const pager = screen.getByTestId("journey-pager");
    expect(pager.closest(".journey-plane")).not.toBeNull();
    expect(pager.closest(".journey-bottom")).toBeNull();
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
