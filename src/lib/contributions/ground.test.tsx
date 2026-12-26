/** The shell's ground (D-123): one mount of the map under each view of `ROOMS`, every way to and off a view, and what is left without a map. */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { type ComponentType, useEffect, useLayoutEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/layout/app-shell";
import { PANEL_STRIP_LABEL } from "@/components/layout/panel-strip";
import { useKeptDraft } from "@/lib/kept-drafts";
import { openedLinkStore, openLinkTarget } from "@/lib/links/open-link";
import { isQuiet } from "@/lib/quiet";
import type { RoomOnRiver } from "@/lib/room/ground";
import { type Room, useRoom } from "@/lib/room/room";
import { ROOM_SIZE_COOKIE, readRoomSizesForTest } from "@/lib/room/rooms";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { Ground, VIEW_THINKS_MS } from "./ground";

const FACE = { left: 260, top: 160, width: 720, height: 540 };
const map = vi.hoisted(() => ({
  mounts: 0,
  room: null as RoomOnRiver | null,
  seenWidths: [] as Array<{ view: string; width: number }>,
  throws: false,
  failed: undefined as ((failed: boolean) => void) | undefined,
}));

/** A map that has a stone for whatever stands on it. */
vi.mock("@/lib/contributions/journey-shell", () => ({
  DesktopJourneyView: ({
    room,
    onFailed,
  }: {
    room: RoomOnRiver | null;
    onFailed(failed: boolean): void;
  }) => {
    map.room = room;
    if (room !== null) map.seenWidths.push({ view: room.view, width: room.width });
    map.failed = onFailed;
    useEffect(() => {
      map.mounts += 1;
    }, []);
    useLayoutEffect(() => room?.door.place(FACE), [room]);
    return (
      <section aria-label="River">
        <div data-place="river">
          <button type="button" data-place-row="open" onClick={() => go("sync")}>
            Open Sync
          </button>
        </div>
        <button type="button" onClick={() => room?.door.leave(() => went())}>
          A flag
        </button>
      </section>
    );
  },
}));

const pane = vi.hoisted(() => ({ View: (() => null) as ComponentType, mounts: 0 }));
vi.mock("@/components/sync/drives-sync-panel", async (original) => ({
  ...(await original<object>()),
  DrivesSyncPane: () => <pane.View />,
}));

let room: Room;
let kept: string[];
function Queue() {
  room = useRoom();
  useEffect(() => {
    pane.mounts += 1;
  }, []);
  useKeptDraft(() => {
    kept.push("the words");
    return null;
  });
  return (
    <section aria-label="Queue">
      <input aria-label="Words" />
    </section>
  );
}

const went = vi.fn();
const go = (view: string) => act(() => primaryViewStore.getState().setView(view as PrimaryView));
const view = () => primaryViewStore.getState().view;
const roomBox = () => document.querySelector<HTMLElement>(".room");
const inRoom = async () => {
  await screen.findByRole("group", { name: "Queue" });
  expect(roomBox()).not.toBeNull();
};
const opened = async () => {
  render(<AppShell />);
  go("journey");
  fireEvent.click(screen.getByRole("button", { name: "Open Sync" }));
  await inRoom();
};

beforeEach(() => {
  Object.assign(map, { mounts: 0, room: null, seenWidths: [] });
  Object.assign(pane, { View: Queue, mounts: 0 });
  kept = [];
  went.mockClear();
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
    hydrated: true,
  });
});
afterEach(() => {
  cleanup();
  homeStore.getState().reset();
  resetPanelsStoreForTest();
  primaryViewStore.setState({ view: "inbox" });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state is this test's subject
  document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
  readRoomSizesForTest();
});

describe("a view over the map", () => {
  it("is one mount of the map before, during and after, with the focus back on the row", async () => {
    render(<AppShell />);
    go("journey");
    const row = screen.getByRole("button", { name: "Open Sync" });
    row.focus();
    fireEvent.click(row);
    await inRoom();
    expect(view()).toBe("sync");
    expect(roomBox()).toHaveStyle({ width: "720px" });
    expect(screen.getByRole("heading", { name: "Sync" })).toHaveFocus();
    fireEvent.keyDown(screen.getByRole("heading", { name: "Sync" }), { key: "Escape" });
    expect(view()).toBe("journey");
    await waitFor(() => expect(row).toHaveFocus());
    expect(row.isConnected).toBe(true);
    expect(roomBox()).toBeNull();
    expect(map.mounts).toBe(1);
  });

  it("gives the focus back to what opened it by the menu's River as well", async () => {
    render(<AppShell />);
    go("journey");
    const row = screen.getByRole("button", { name: "Open Sync" });
    row.focus();
    fireEvent.click(row);
    await inRoom();
    const river = screen.getByRole("button", { name: "River" });
    river.focus();
    fireEvent.click(river);
    expect(view()).toBe("journey");
    await waitFor(() => expect(row).toHaveFocus());
  });

  it("is the same room by the menu, a link and whatever else sets the view", async () => {
    render(<AppShell />);
    fireEvent.click(screen.getByRole("button", { name: "Sync" }));
    await inRoom();
    go("journey");
    expect(roomBox()).toBeNull();
    act(() => void openLinkTarget({ kind: "view", view: "sync" } as never));
    await inRoom();
    expect(map.mounts).toBe(1);
  });

  it("tells the map the same object while nothing changed, and when full screen covers it", async () => {
    await opened();
    const told = map.room;
    expect(told).toMatchObject({ view: "sync", width: 640, covered: false });
    fireEvent.pointerMove(roomBox() as HTMLElement);
    expect(map.room).toBe(told);
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    expect(map.room).toMatchObject({ covered: true, door: told?.door });
    const covered = document.querySelector("[data-covered]");
    expect(covered).toHaveAttribute("inert");
    expect(covered).toHaveClass("invisible");
    expect(isQuiet()).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Back to the stone" }));
    expect(document.querySelector("[data-covered]")).toBeNull();
    expect(isQuiet()).toBe(false);
    expect([map.mounts, pane.mounts]).toEqual([1, 1]);
  });

  it("asks for a wider stone while the view needs one and clears stale need when leaving", async () => {
    await opened();
    act(() => room.need(840));
    expect(map.room?.width).toBe(840);
    act(() => room.need(300));
    expect(map.room?.width).toBe(640);

    // Leave while widened, then re-open the same view: it must never flash the stale 840 px width.
    act(() => room.need(840));
    expect(map.room?.width).toBe(840);
    go("journey");
    map.seenWidths = [];
    go("sync");
    await inRoom();
    expect(map.seenWidths.length).toBeGreaterThan(0);
    expect(map.seenWidths.every((entry) => entry.view === "sync" && entry.width === 640)).toBe(
      true,
    );
  });

  it("looks as beside the map while it stands on the stone, and as ever in full screen", async () => {
    await opened();
    const menu = screen.getByRole("navigation", { name: "Views" });
    expect(menu).toHaveAttribute("data-river-menu");
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    expect(menu).not.toHaveAttribute("data-river-menu");
  });

  it("mounts PanelStrip beside Files in Ground and widens the room when 2+ panels open", async () => {
    render(<AppShell />);
    go("journey");
    go("files");
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(screen.getByRole("group", { name: PANEL_STRIP_LABEL })).toBeInTheDocument();
    expect(map.room).toMatchObject({ view: "files", width: 648, height: 320 });

    act(() => {
      panelsStore.getState().setActiveTarget({
        kind: "file",
        profileId: "p1",
        relativePath: "a.md",
      });
      panelsStore.getState().openPanel({
        kind: "file",
        profileId: "p1",
        relativePath: "b.md",
      });
    });
    await waitFor(() => expect(map.room?.width).toBe(780));
    expect(map.mounts).toBe(1);
  });

  it("hides Graph where graphView is off and opens Graph in a 768x420 room where it is on", async () => {
    render(<AppShell />);
    go("journey");
    expect(screen.queryByRole("button", { name: "Graph" })).toBeNull();

    act(() =>
      capabilitiesStore.getState().applySnapshot({
        ...DEFAULT_CAPABILITIES,
        trayIcon: true,
        graphView: true,
      }),
    );
    const graphButton = screen.getByRole("button", { name: "Graph" });
    fireEvent.click(graphButton);
    expect(await screen.findByRole("region", { name: "Graph" })).toBeInTheDocument();
    expect(map.room).toMatchObject({ view: "graph", width: 768, prefer: 900, height: 420 });
    expect(map.mounts).toBe(1);
  });
});

describe("leaving", () => {
  it("asks the view before a flag, the menu or a link takes the person elsewhere", async () => {
    await opened();
    let may = false;
    const guard = vi.fn(async () => may);
    act(() => void room.beforeLeave(guard));
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: "A flag" })));
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: "Chats" })));
    await act(async () => void openLinkTarget({ kind: "view", view: "settings" } as never));
    expect(guard).toHaveBeenCalledTimes(3);
    expect([view(), went.mock.calls.length]).toEqual(["sync", 0]);
    may = true;
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: "A flag" })));
    expect(view()).toBe("journey");
    expect(went).toHaveBeenCalledOnce();
  });

  it("still goes where it was led to when whoever leads asks for the River as well", async () => {
    await opened();
    let answer = (_: boolean) => {};
    const guard = () =>
      new Promise<boolean>((done) => {
        answer = done;
      });
    act(() => void room.beforeLeave(guard));
    // As an agent's show does: the map is told where to, and then the view is set.
    act(() => map.room?.door.leave(went));
    go("journey");
    await act(async () => answer(true));
    expect(view()).toBe("journey");
    expect(went).toHaveBeenCalledOnce();
  });

  it("does not lose the node of a link that asks for the River in the same breath", async () => {
    await opened();
    let answer = (_: boolean) => {};
    act(
      () =>
        void room.beforeLeave(
          () =>
            new Promise((done) => {
              answer = done;
            }),
        ),
    );
    // The map follows an opened link before the view is set.
    const off = openedLinkStore.subscribe(() => map.room?.door.leave(went));
    act(() => void openLinkTarget({ kind: "view", view: "journey", focus: "n" } as never));
    off();
    // Nor does a plain way to the map, pressed meanwhile.
    fireEvent.click(screen.getByRole("button", { name: "Back to river" }));
    await act(async () => answer(true));
    expect(view()).toBe("journey");
    expect(went).toHaveBeenCalledOnce();
  });

  it("stays with a view that cannot say whether it may go, and asks it again", async () => {
    await opened();
    const guard = vi.fn(async (): Promise<boolean> => {
      throw new Error("no answer");
    });
    act(() => void room.beforeLeave(guard));
    for (const times of [1, 2]) {
      await act(async () => void fireEvent.click(screen.getByRole("button", { name: "Chats" })));
      expect(guard).toHaveBeenCalledTimes(times);
      expect(view()).toBe("sync");
    }
  });

  it("lets nobody be shut in by a view that never answers", async () => {
    await opened();
    const guard = vi.fn(() => new Promise<boolean>(() => {}));
    act(() => void room.beforeLeave(guard));
    const now = vi.spyOn(performance, "now");
    const press = () => fireEvent.click(screen.getByRole("button", { name: "Chats" }));
    now.mockReturnValue(1_000);
    press();
    now.mockReturnValue(1_000 + VIEW_THINKS_MS - 1);
    press();
    expect(view()).toBe("sync");
    now.mockReturnValue(1_000 + VIEW_THINKS_MS);
    // A question of the view's that stands before the person is answered, not passed by.
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.append(dialog);
    press();
    expect(view()).toBe("sync");
    dialog.remove();
    press();
    expect(view()).toBe("inbox");
    expect(kept).toEqual(["the words"]);
    now.mockRestore();
    // The next one is asked for itself.
    go("sync");
    await inRoom();
    fireEvent.click(screen.getByRole("button", { name: "Back to river" }));
    expect(view()).toBe("journey");
  });

  it("keeps what was typed at every way out, and leaves the focus of the menu alone", async () => {
    await opened();
    const settings = screen.getByRole("button", { name: "Settings" });
    settings.focus();
    fireEvent.click(settings);
    expect(view()).toBe("settings");
    expect(kept).toEqual(["the words"]);
    expect(settings).toHaveFocus();
  });

  it("takes the last way that was pressed while the view thinks", async () => {
    await opened();
    let answer = (_: boolean) => {};
    act(
      () =>
        void room.beforeLeave(
          () =>
            new Promise((done) => {
              answer = done;
            }),
        ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Back to river" }));
    fireEvent.click(screen.getByRole("button", { name: "Chats" }));
    await act(async () => answer(true));
    expect(view()).toBe("inbox");
  });
});

describe("without a map", () => {
  it("draws the view as ever once the map failed, and tries the map again from the River", async () => {
    await opened();
    await act(async () => map.failed?.(true));
    expect(roomBox()).toBeNull();
    expect(screen.queryByRole("region", { name: "River" })).toBeNull();
    expect(screen.getByRole("region", { name: "Queue" })).toBeInTheDocument();
    expect(kept).toEqual(["the words"]);
    go("journey");
    expect(screen.getByRole("region", { name: "River" })).toBeInTheDocument();
    go("sync");
    await inRoom();
  });

  it("draws every view as ever where this device's home hides the River", () => {
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })));
    render(<AppShell />);
    go("sync");
    expect(screen.getByRole("region", { name: "Queue" })).toBeInTheDocument();
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();
    expect(map.mounts).toBe(0);
  });

  it("draws a view outside the table without the map", () => {
    render(<AppShell />);
    go("journey");
    go("settings");
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();
  });
});

it("can take the map away under full screen, and bring it back with the stone", async () => {
  primaryViewStore.setState({ view: "sync" });
  render(<Ground view={{ id: "sync", title: "Sync" }} pane={<Queue />} under="unmounted" />);
  await inRoom();
  fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
  expect(screen.queryByRole("region", { name: "River" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Back to the stone" }));
  expect(screen.getByRole("region", { name: "River" })).toBeInTheDocument();
  expect([map.mounts, pane.mounts]).toEqual([2, 1]);
});
