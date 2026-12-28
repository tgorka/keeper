/** Where each row of the list of all places leads, and what it says. */
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { roomSizeStore } from "@/lib/room/rooms";
import { bridgeHealthStore } from "@/lib/stores/bridge-health";
import { companionStore } from "@/lib/stores/companion";
import { leaveToAtlas, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { draftsStore } from "@/lib/stores/drafts";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import {
  enterRow,
  list,
  onAWideMap,
  openList,
  ownBack,
  press,
  row,
  standsOn,
} from "@/test/places-list-rig";
import { goToView, inTheShell, leaveRoom, mayLeave, roomBox } from "@/test/river-in-the-shell-rig";
import { back, goTo, settle } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";
import type { PlaceVm } from "./contract";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

onAWideMap();
const off = companionStore.getState();
afterEach(() => {
  companionStore.setState(off, true);
  resetCompanionInsideForTest();
});

describe("a row of the list", () => {
  /** Where each leads: its stone where it has one, else its room. */
  const LEADS: [string, { stone?: string; view?: string }][] = [
    ["view:home", { view: "home" }],
    ["view:inbox", { stone: "messages" }],
    ["view:archive", { view: "archive" }],
    ["view:agents", { view: "agents" }],
    ["view:approval", { view: "approval" }],
    ["view:bridges", { view: "bridges" }],
    ["view:sync", { stone: "sync" }],
    ["view:files", { view: "files" }],
    ["view:notes", { view: "notes" }],
    ["view:settings", { stone: "settings" }],
    ["place:recordings", { stone: "recordings" }],
    ["place:notifications", { stone: "notifications" }],
    ["place:pins", { stone: "pins" }],
    ["place:searches", { stone: "searches" }],
  ];

  it.each(
    LEADS,
  )("%s opens by the keyboard, and Back leads to where the person was", async (key, to) => {
    await inTheShell();
    fireEvent.click(document.querySelector(`[data-row="${RIVER_IDS.notes}"]`) as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    await openList();
    const on = () => (document.activeElement as HTMLElement).dataset.listed;
    for (let n = 0; n < 40 && on() !== key; n += 1) press("ArrowDown");
    expect(on()).toBe(key);
    enterRow();
    expect(list()).toBeNull();
    if (to.stone !== undefined) {
      await waitFor(() => expect(standsOn()).toBe(to.stone));
      expect(primaryViewStore.getState().view).toBe("journey");
    } else {
      await waitFor(() => expect(roomBox()?.dataset.room).toBe(to.view));
    }
    await settle();
    fireEvent.click(back());
    await waitFor(() => expect(standsOn()).toBeNull());
    expect(primaryViewStore.getState().view).toBe("journey");
    expect(screen.getByRole("list", { name: "Notes entries" })).toBeInTheDocument();
  });

  /** From the folder Notes, by the arrows alone. */
  const walkTo = async (key: string) => {
    fireEvent.click(document.querySelector(`[data-row="${RIVER_IDS.notes}"]`) as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    await openList();
    const on = () => (document.activeElement as HTMLElement).dataset.listed;
    for (let n = 0; n < 40 && on() !== key; n += 1) press("ArrowDown");
    expect(on()).toBe(key);
    enterRow();
    expect(list()).toBeNull();
  };
  const inNotes = () => screen.findByRole("list", { name: "Notes entries" });

  it.each([
    ["Recording", "recording", { recording: true }],
    ["Graph", "graph", { graphView: true }],
  ])("%s opens by the keyboard where this device has it, and Back leads back", async (_, view, can) => {
    await inTheShell({ can });
    await walkTo(`view:${view}`);
    await waitFor(() => expect(roomBox()?.dataset.room).toBe(view));
    await settle();
    fireEvent.click(back());
    await waitFor(() => expect(roomBox()).toBeNull());
    expect(await inNotes()).toBeInTheDocument();
  });

  it("Keeperbook opens by the keyboard in the map's place, and the way back leads to where the person was", async () => {
    await inTheShell();
    await walkTo("view:keeperbook");
    expect(await screen.findByRole("region", { name: "The view keeperbook" })).toBeInTheDocument();
    goToView("journey");
    expect(await inNotes()).toBeInTheDocument();
  });

  it("Companion opens by the keyboard, on its stone or in its own view, and its way back leads to where the person was", async () => {
    companionStore.setState({ on: true });
    resetCompanionInsideForTest({ main: true });
    const can = { companionInside: true };
    await inTheShell({ can });
    await walkTo("view:companion");
    expect(await screen.findByRole("region", { name: "The view companion" })).toBeInTheDocument();
    act(() => leaveToAtlas());
    expect(await inNotes()).toBeInTheDocument();
    cleanup();

    const [some, ...others] = placesFixture(0);
    const companion: PlaceVm = { ...some, id: "companion", title: "Companion", icon: "agent" };
    await inTheShell({ can, places: [companion, some, ...others] });
    await walkTo("view:companion");
    await waitFor(() => expect(standsOn()).toBe("companion"));
    fireEvent.click(back());
    expect(await inNotes()).toBeInTheDocument();
  });

  it("is not there for River, in which the list stands: Back to river is that way", async () => {
    await inTheShell();
    goTo("Messages");
    await waitFor(() => expect(standsOn()).toBe("messages"));
    await openList();
    expect(within(list() as HTMLElement).queryByRole("button", { name: /^River/ })).toBeNull();
    expect(ownBack()).toHaveTextContent("Back to river");
    fireEvent.click(ownBack());
    expect(list()).toBeNull();
    expect(standsOn()).toBe("messages");
  });

  it("opens the view of a thing with both in full screen this once, by Shift and by its second act", async () => {
    await inTheShell();
    const size = () => roomBox()?.dataset.size;
    await openList();
    row(/^Sync/).focus();
    press("Enter", { shiftKey: true });
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("sync"));
    expect(size()).toBe("full");
    // What the person chose for it is as it was, and so is the view the next time.
    expect(roomSizeStore.getState().full.sync).toBe(false);
    await leaveRoom();
    goToView("sync");
    await waitFor(() => expect(size()).toBe("stone"));

    // From the view itself it is the same view, larger.
    const words = await screen.findByRole("textbox", { name: "Words" });
    await openList();
    fireEvent.click(screen.getByRole("button", { name: "Full screen: Sync" }));
    await waitFor(() => expect(size()).toBe("full"));
    expect(screen.getByRole("textbox", { name: "Words" })).toBe(words);
    expect(roomSizeStore.getState().full.sync).toBe(false);
    await leaveRoom();
    await openList();
    // What has no stone has no second act: its row opens the view.
    expect(screen.queryByRole("button", { name: "Full screen: Files" })).toBeNull();
  });

  it("asks nothing for later when the person stays where they are", async () => {
    await inTheShell();
    goToView("files");
    await screen.findByRole("textbox", { name: "Words" });
    mayLeave.answer = async () => false;
    await openList();
    fireEvent.click(screen.getByRole("button", { name: "Full screen: Sync" }));
    await settle();
    expect(roomBox()?.dataset.room).toBe("files");
    mayLeave.answer = null;
    goToView("sync");
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("sync"));
    expect(roomBox()?.dataset.size).toBe("stone");
  });

  it("says what the menu says of drafts and bridges, and what a stone says of the rest", async () => {
    draftsStore.setState({ keys: new Set(["a r1", "a r2"]) } as never);
    bridgeHealthStore.getState().applySnapshot({
      sessions: [
        { accountId: "a", networkId: "n", bot: "b", networkName: "N", health: "disconnected" },
      ],
    } as never);
    const places = placesFixture(0).map(
      (place): PlaceVm =>
        place.id === "messages"
          ? { ...place, reading: { tone: "fresh", text: "3 unread" } }
          : place,
    );
    await inTheShell({ places });
    await openList();
    expect(row("Approvals, 2 pending")).toBeInTheDocument();
    expect(row("Bridges, Disconnected")).toBeInTheDocument();
    expect(row("Chats, 3 unread")).toBeInTheDocument();
  });

  it("is not there for a view this device's home hides", async () => {
    await inTheShell();
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["archive"] })));
    await openList();
    expect(within(list() as HTMLElement).queryByRole("button", { name: "Archive" })).toBeNull();
  });
});
