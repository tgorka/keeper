/** The way back to a panel that is gone (D-125): the list of every panel, opened by keeper's command. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => [],
}));

import { Toaster } from "@/components/ui/sonner";
import { resetCoreClientForTest } from "@/lib/core";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { createMemoryDrive } from "@/lib/stores/a2ui/memory-drive";
import {
  a2uiApp,
  dismissA2uiSurface,
  resetA2uiAppForTest,
  startA2uiSurfaces,
} from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { AGENT_SURFACES_PLACE_ID } from "@/lib/stores/a2ui-stone";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { BIRDS_COMPONENTS, BIRDS_ID, BIRDS_TITLE, birds } from "../../../../dev/a2ui-saved-fixture";
import { savedStatesCommand } from "./commands";

let store: MemoryA2uiTransport;

beforeEach(async () => {
  resetPanelsStoreForTest();
  resetCoreClientForTest(createMemoryDrive([]).client);
  store = createMemoryA2uiTransport();
  store.agent.upsert(BIRDS_ID, {
    title: BIRDS_TITLE,
    components: BIRDS_COMPONENTS,
    state: birds(4, 2, 12),
  });
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  expect(await dismissA2uiSurface(BIRDS_ID)).toBe(true);
  render(<Toaster />);
});

afterEach(async () => {
  // The dialog stands outside what Testing Library takes down.
  const close = screen.queryByRole("button", { name: "Close" });
  if (close !== null) await act(async () => fireEvent.click(close));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  resetA2uiAppForTest();
  resetCoreClientForTest();
  resetRequestedPlaceForTest();
  riverFailureStore.getState().setFailed(false);
});

const open = async () => {
  await act(async () => savedStatesCommand());
  return screen.findByRole("dialog", { name: "Saved states of agent surfaces" });
};

describe("every saved state of this device", () => {
  it("names the panel each is of, and brings one back in its own place", async () => {
    const dialog = await open();
    const row = await within(dialog).findByRole("button", { name: /^When you dismissed it/ });
    expect(row).toHaveTextContent(`“${BIRDS_TITLE}”`);
    await act(async () => fireEvent.click(row));
    const here = await within(dialog).findByRole("button", { name: "Restore here" });
    expect(here).toHaveAccessibleDescription("Restore here brings the panel back that is gone.");
    // There is no panel to compare it with.
    expect(within(dialog).queryByText(/differ/)).toBeNull();
    await act(async () => fireEvent.click(here));
    await waitFor(() => expect(store.agent.peek(BIRDS_ID)?.state).toEqual(birds(4, 2, 12)));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(await screen.findByText("“When you dismissed it” is restored.")).toBeInTheDocument();
    // No view with panels is in front here.
    expect(await screen.findByRole("button", { name: "Show" })).toBeInTheDocument();
  });

  const besideFromTheList = async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    const dialog = await open();
    const row = await within(dialog).findByRole("button", { name: /^When you dismissed it/ });
    await act(async () => fireEvent.click(row));
    const beside = await within(dialog).findByRole("button", { name: "Restore beside" });
    await act(async () => fireEvent.click(beside));
    expect(
      await screen.findByText(
        "“When you dismissed it” is restored beside.",
        {},
        { timeout: 2_000 },
      ),
    ).toBeInTheDocument();
    const show = await screen.findByRole("button", { name: "Show" });
    await act(async () => fireEvent.click(show));
    return Object.keys(a2uiApp().store.getState().surfaces).find((id) => id !== BIRDS_ID);
  };

  it("shows the way to a copy on the river's stone, and leaves nobody's view", async () => {
    await besideFromTheList();
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(AGENT_SURFACES_PLACE_ID);
  });

  it("shows it in a view that has a place for panels where there is no river", async () => {
    riverFailureStore.getState().setFailed(true);
    const copy = await besideFromTheList();
    expect(primaryViewStore.getState().view).toBe("files");
    const { panels } = panelsStore.getState();
    expect(panels.map(({ target }) => target)).toContainEqual({ kind: "a2ui", surfaceId: copy });
  });

  it("shows a long title that turns the line around as one short line of its own", async () => {
    store.agent.upsert("hostile", {
      title: `a\u202Eb\n${"x".repeat(8000)}`,
      components: BIRDS_COMPONENTS,
      state: birds(1, 1, 1),
    });
    await act(async () => void (await dismissA2uiSurface("hostile")));
    const dialog = await open();
    const rows = await within(dialog).findAllByRole("button", { name: /^When you dismissed it/ });
    const title = rows
      .flatMap((row) => [...row.querySelectorAll("bdi")])
      .find((one) => {
        return one.textContent?.startsWith("“a b x");
      });
    expect(title?.textContent).toMatch(/^“a b x{75}…”$/);
  });

  it("goes from an open state to the list by Escape, and opens once at a time", async () => {
    const dialog = await open();
    await act(async () => savedStatesCommand());
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    const row = await within(dialog).findByRole("button", { name: /^When you dismissed it/ });
    await act(async () => fireEvent.click(row));
    await within(dialog).findByRole("button", { name: "Restore beside" });
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(row).toBeVisible());
    expect(within(dialog).queryByRole("button", { name: "Restore beside" })).toBeNull();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});
