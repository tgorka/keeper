/** One press on a page of a tablet's map: the file goes, and the page opens over the map once the row has the focus. */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { LeafViewerProps } from "@/components/graph-journey/leaf-viewer";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { useLeadToPage } from "@/lib/viewers/leads-to-pages";
import { phoneJourneyShell, tabletJourneyShell } from "./journey-shell";
import TabletLeafViewer from "./tablet-leaf-viewer";

const PAGE = { server: "s", domain: "alpha", entryId: "e1", title: "One" };
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/components/graph-journey/leaf-viewer", () => ({
  LeafViewer: () => {
    const lead = useLeadToPage();
    return (
      <button type="button" onClick={() => lead?.(PAGE)}>
        page
      </button>
    );
  },
}));
const frames = (ms = 60) => act(() => new Promise<void>((done) => setTimeout(done, ms)));
/** The row of the map the page was pressed on. */
const row = () => {
  const button = document.createElement("button");
  button.dataset.row = "n1";
  document.body.append(button);
  return button;
};

afterEach(() => {
  keeperbookStore.getState().closePage();
  primaryViewStore.getState().setView("inbox");
});

const press = () => {
  const onClose = vi.fn(() => expect(keeperbookStore.getState().page).toBeNull());
  render(<TabletLeafViewer {...({ onClose } as unknown as LeafViewerProps)} />);
  fireEvent.click(screen.getByRole("button", { name: "page" }));
  return onClose;
};

it("closes the file first, then opens the page over the map", async () => {
  primaryViewStore.getState().setView(RIVER_VIEW);
  const onClose = press();
  expect(onClose).toHaveBeenCalledTimes(1);
  // The map walks back first, which can take it a while.
  await frames();
  expect(keeperbookStore.getState().page).toBeNull();
  const pressed = row();
  pressed.focus();
  await frames();
  pressed.remove();
  expect(keeperbookStore.getState()).toMatchObject({ page: PAGE, overMap: true });
  expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
});

it("opens it all the same when no row had the focus", async () => {
  primaryViewStore.getState().setView(RIVER_VIEW);
  press();
  await frames(600);
  expect(keeperbookStore.getState().page).toEqual(PAGE);
});

it("opens nothing for whoever has left the map meanwhile", async () => {
  primaryViewStore.getState().setView(RIVER_VIEW);
  press();
  primaryViewStore.getState().setView("inbox");
  await frames(600);
  expect(keeperbookStore.getState().page).toBeNull();
});

it("is a tablet's alone: a phone shows the page on the map", () => {
  expect(tabletJourneyShell.LeafViewer).not.toBe(phoneJourneyShell.LeafViewer);
  expect(phoneJourneyShell.useCovered).toBeUndefined();
  expect(tabletJourneyShell.changes).toBe(false);
});
