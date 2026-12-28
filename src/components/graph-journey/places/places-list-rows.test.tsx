/** Where each row of the list of all places leads, and what it says. */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { bridgeHealthStore } from "@/lib/stores/bridge-health";
import { draftsStore } from "@/lib/stores/drafts";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { enterRow, list, onAWideMap, openList, press, row, standsOn } from "@/test/places-list-rig";
import { inTheShell, leaveRoom, roomBox } from "@/test/river-in-the-shell-rig";
import { back, settle } from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";
import type { PlaceVm } from "./contract";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

onAWideMap();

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

  it("opens the room of a thing with both by Shift and by its second act", async () => {
    await inTheShell();
    await openList();
    row(/^Sync/).focus();
    press("Enter", { shiftKey: true });
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("sync"));
    await leaveRoom();
    await openList();
    fireEvent.click(screen.getByRole("button", { name: "Open the room of Sync" }));
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("sync"));
    await leaveRoom();
    await openList();
    expect(screen.queryByRole("button", { name: "Open the room of Files" })).toBeNull();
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
